//! Action lists: declarative sequences run on a trigger (a scene recall, a
//! setlist part change, a named marker or MIDI), with waits, and the setlist that
//! drives part changes. Actions run one at a time per list; a failing step is
//! reported and the rest still run.
//!
//! A scene recalled *by an action* does not trigger action lists: only a
//! client's `RecallScene` does (a cascade could loop). Runs live in memory:
//! restarting the engine drops the waits and steps still pending.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use confluence_api::{
    Action, ActionList, BusRef, Command, MidiTrigger, MidiTriggerOn, Response, Setlist, SetlistState, Song, Trigger,
    MAX_ACTION_WAIT_MS,
};
use confluence_core::gain::PointParams;

use super::{Engine, EngineError};

/// Most MIDI messages queued for the engine process before the oldest go.
const MIDI_OUT_MAX: usize = 1024;

/// How long a failed step stays a notice in the published state.
const FAILURE_NOTICE: Duration = Duration::from_secs(10);

/// One action list run in progress.
struct Run {
    actions: Vec<Action>,
    next: usize,
    /// When the run may go on (after a wait).
    due: Option<Instant>,
}

/// A step that failed: the list went on with the next one.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub action: Action,
    pub reason: String,
}

/// Runs action lists in order, each independently: one list's wait does not
/// hold another's actions.
#[derive(Default)]
pub(super) struct Runner {
    runs: VecDeque<Run>,
}

impl Runner {
    /// Queues `actions` to start at `now`.
    pub(super) fn start(&mut self, actions: &[Action], now: Instant) {
        if !actions.is_empty() {
            self.runs.push_back(Run { actions: actions.to_vec(), next: 0, due: Some(now) });
        }
    }

    /// Runs every action due at `now` through `run`, in order; returns the
    /// failures. A wait pauses its own run until it elapses.
    pub(super) fn advance(&mut self, now: Instant, mut run: impl FnMut(&Action) -> Result<(), String>) -> Vec<Failure> {
        let mut failures = Vec::new();
        let mut queued = std::mem::take(&mut self.runs);
        let mut keep = VecDeque::with_capacity(queued.len());
        while let Some(mut r) = queued.pop_front() {
            loop {
                if r.due.is_some_and(|t| t > now) {
                    keep.push_back(r);
                    break;
                }
                r.due = None;
                let Some(action) = r.actions.get(r.next).cloned() else { break };
                r.next += 1;
                if let Action::Wait { ms } = action {
                    r.due = Some(now + Duration::from_millis(u64::from(ms.min(MAX_ACTION_WAIT_MS))));
                    continue;
                }
                if let Err(reason) = run(&action) {
                    failures.push(Failure { action, reason });
                }
            }
        }
        // Runs started while these ran (a trigger from an action) queue after.
        keep.append(&mut self.runs);
        self.runs = keep;
        failures
    }

    /// Whether any run is still waiting or has actions left.
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        !self.runs.is_empty()
    }
}

/// The engine's action lists, setlist position, running lists and what they
/// asked the outside world to do.
#[derive(Default)]
pub(super) struct Actions {
    lists: Vec<ActionList>,
    setlist: Setlist,
    current: Option<(String, String)>,
    runner: Runner,
    /// MIDI messages the actions sent, for the engine process's hub.
    midi_out: VecDeque<(String, Vec<u8>)>,
    /// Commands the actions made, for the journal.
    journal: Vec<Command>,
    /// Failures not reported yet.
    failures: Vec<Failure>,
    /// Failure notices and when each stops being shown.
    notices: Vec<(Instant, String)>,
    /// The list that waits for a MIDI message to start on, by name.
    learning: Option<String>,
    /// Where each controller was last, by (device, channel, number): one
    /// starts lists as it rises through the middle, not all the way up.
    controls: HashMap<(String, u8, u8), u8>,
}

fn same_trigger(a: &Trigger, b: &Trigger) -> bool {
    match (a, b) {
        (Trigger::Scene(x), Trigger::Scene(y)) => x == y,
        (Trigger::Marker(x), Trigger::Marker(y)) => x == y,
        (Trigger::SongPart { song: s1, part: p1 }, Trigger::SongPart { song: s2, part: p2 }) => s1 == s2 && p1 == p2,
        _ => false,
    }
}

/// A list as stored: name trimmed and steps checked.
fn checked(mut list: ActionList) -> Result<ActionList, EngineError> {
    list.name = list.name.trim().to_string();
    if list.name.is_empty() {
        return Err(EngineError::ActionName);
    }
    list.trigger = match list.trigger {
        Trigger::Scene(s) => Trigger::Scene(s.trim().to_string()),
        Trigger::Marker(m) => Trigger::Marker(m.trim().to_string()),
        Trigger::SongPart { song, part } => {
            Trigger::SongPart { song: song.trim().to_string(), part: part.trim().to_string() }
        }
        Trigger::Midi(m) => {
            m.check().map_err(EngineError::MidiTrigger)?;
            Trigger::Midi(m)
        }
    };
    let trigger_ok = match &list.trigger {
        Trigger::Scene(s) | Trigger::Marker(s) => !s.is_empty(),
        Trigger::SongPart { song, part } => !song.is_empty() && !part.is_empty(),
        Trigger::Midi(_) => true,
    };
    if !trigger_ok {
        return Err(EngineError::ActionTrigger);
    }
    for a in &list.actions {
        match a {
            Action::Midi { bytes, .. } if bytes.is_empty() || bytes.len() > 3 => return Err(EngineError::MidiLength),
            Action::Wait { ms } if *ms > MAX_ACTION_WAIT_MS => return Err(EngineError::ActionWait),
            // A non-finite value would poison the gain conversion or the plugin.
            Action::RouteGain { gain_db, .. } if !gain_db.is_finite() => return Err(EngineError::ActionNotFinite),
            Action::SetParam { value, .. } if !value.is_finite() => return Err(EngineError::ActionNotFinite),
            _ => {}
        }
    }
    Ok(list)
}

impl Engine {
    /// Stores an action list (replacing one with the same name).
    pub fn put_action_list(&mut self, list: ActionList) -> Result<(), EngineError> {
        let list = checked(list)?;
        match self.actions.lists.iter_mut().find(|l| l.name == list.name) {
            Some(l) => *l = list,
            None => self.actions.lists.push(list),
        }
        Ok(())
    }

    pub fn delete_action_list(&mut self, name: &str) -> Result<(), EngineError> {
        let name = name.trim();
        let before = self.actions.lists.len();
        self.actions.lists.retain(|l| l.name != name);
        self.actions.learning.take_if(|l| l == name);
        if self.actions.lists.len() == before {
            return Err(EngineError::NoActionList(name.to_string()));
        }
        Ok(())
    }

    pub fn action_lists(&self) -> &[ActionList] {
        &self.actions.lists
    }

    /// Stores the setlist; the current part stays if both still exist.
    pub fn put_setlist(&mut self, setlist: Setlist) -> Result<(), EngineError> {
        let mut songs: Vec<Song> = Vec::new();
        for s in setlist.songs {
            let name = s.name.trim().to_string();
            if name.is_empty() {
                return Err(EngineError::SetlistName);
            }
            if songs.iter().any(|x| x.name == name) {
                return Err(EngineError::SetlistSong(name));
            }
            let mut parts: Vec<String> = Vec::new();
            for p in s.parts {
                let p = p.trim().to_string();
                if p.is_empty() {
                    continue;
                }
                if !parts.contains(&p) {
                    parts.push(p);
                }
            }
            if parts.is_empty() {
                return Err(EngineError::SetlistPart(name));
            }
            songs.push(Song { name, parts });
        }
        self.actions.setlist.songs = songs;
        if let Some((song, part)) = self.actions.current.clone() {
            if !self.has_part(&song, &part) {
                self.actions.current = None;
            }
        }
        Ok(())
    }

    fn has_part(&self, song: &str, part: &str) -> bool {
        self.actions.setlist.songs.iter().any(|s| s.name == song && s.parts.iter().any(|p| p == part))
    }

    pub fn setlist_state(&self) -> SetlistState {
        SetlistState {
            songs: self.actions.setlist.songs.clone(),
            song: self.actions.current.as_ref().map(|(s, _)| s.clone()),
            part: self.actions.current.as_ref().map(|(_, p)| p.clone()),
        }
    }

    /// Moves to a song's part and runs what that triggers.
    pub fn set_song_part(&mut self, song: &str, part: &str, now: Instant) -> Result<(), EngineError> {
        self.set_song_part_at(song, part, now, true)
    }

    /// As [`Engine::set_song_part`], without running the trigger (journal
    /// replay, which runs the actions' own records instead).
    pub fn restore_song_part(&mut self, song: &str, part: &str) -> Result<(), EngineError> {
        self.set_song_part_at(song, part, Instant::now(), false)
    }

    fn set_song_part_at(&mut self, song: &str, part: &str, now: Instant, fire: bool) -> Result<(), EngineError> {
        if !self.has_part(song, part) {
            return Err(EngineError::NoSongPart(song.to_string(), part.to_string()));
        }
        self.actions.current = Some((song.to_string(), part.to_string()));
        if fire {
            self.fire_trigger(Trigger::SongPart { song: song.to_string(), part: part.to_string() }, now);
        }
        Ok(())
    }

    /// Runs the lists triggered by marker `name`.
    pub fn fire_marker(&mut self, name: &str, now: Instant) {
        self.fire_trigger(Trigger::Marker(name.to_string()), now);
    }

    /// Starts every list that matches `what`, then runs what is due.
    pub(super) fn fire_trigger(&mut self, what: Trigger, now: Instant) {
        self.start_lists(|t| same_trigger(t, &what), now);
    }

    fn start_lists(&mut self, matches: impl Fn(&Trigger) -> bool, now: Instant) {
        let runs: Vec<Vec<Action>> =
            self.actions.lists.iter().filter(|l| matches(&l.trigger)).map(|l| l.actions.clone()).collect();
        for actions in runs {
            self.actions.runner.start(&actions, now);
        }
        self.advance_actions(now);
    }

    /// Waits for a MIDI message to start the list `list` on (`None`: no longer).
    pub fn learn_trigger(&mut self, list: Option<&str>) -> Result<(), EngineError> {
        let list = list.map(str::trim);
        if let Some(name) = list {
            if !self.actions.lists.iter().any(|l| l.name == name) {
                return Err(EngineError::NoActionList(name.to_string()));
            }
            self.midi.stop_learning();
            self.soundboard.cancel_learn();
        }
        self.actions.learning = list.map(String::from);
        Ok(())
    }

    /// The list that waits for its trigger.
    pub fn trigger_learning(&self) -> Option<&str> {
        self.actions.learning.as_deref()
    }

    pub(super) fn cancel_trigger_learn(&mut self) {
        self.actions.learning = None;
    }

    /// A message from `device` on `channel` (1 to 16), `kind` being its status
    /// without the channel, as far as action lists care: the list that waits
    /// for a trigger takes it, or the lists it is the trigger of start.
    /// Returns whether it is spoken for: then nothing plays it.
    pub(super) fn trigger_midi(
        &mut self,
        device: &str,
        channel: u8,
        [kind, number, value]: [u8; 3],
        out: &mut Vec<Command>,
    ) -> bool {
        let (on, starts) = match kind {
            0x90 => (MidiTriggerOn::Note(number), value > 0),
            0x80 => (MidiTriggerOn::Note(number), false),
            0xB0 => {
                let was = self.actions.controls.insert((device.to_string(), channel, number), value).unwrap_or(0);
                (MidiTriggerOn::Control(number), was < 64 && value >= 64)
            }
            0xC0 => (MidiTriggerOn::Program(number), true),
            _ => return false,
        };
        if starts {
            if let Some(name) = self.actions.learning.take() {
                let trigger = MidiTrigger { device: Some(device.to_string()), channel: Some(channel), on };
                if let Some(l) = self.actions.lists.iter_mut().find(|l| l.name == name) {
                    l.trigger = Trigger::Midi(trigger);
                    out.push(Command::PutActionList { list: l.clone() });
                }
                return true;
            }
        }
        let mine = |t: &Trigger| matches!(t, Trigger::Midi(m) if m.on == on && m.hears(device, channel));
        if !self.actions.lists.iter().any(|l| mine(&l.trigger)) {
            return false;
        }
        if starts {
            self.start_lists(mine, Instant::now());
        }
        true
    }

    /// Runs the actions due at `now` (waits are resumed by later calls).
    pub fn advance_actions(&mut self, now: Instant) {
        let mut runner = std::mem::take(&mut self.actions.runner);
        let failures = runner.advance(now, |a| self.run_action(a, now));
        self.actions.runner = runner;
        for f in &failures {
            let text = format!("action {:?} failed: {}", f.action, f.reason);
            // One notice per failure: a repeated one is refreshed, not piled up.
            self.actions.notices.retain(|(_, n)| n != &text);
            self.actions.notices.push((now + FAILURE_NOTICE, text));
        }
        self.actions.failures.extend(failures);
    }

    /// Failure notices still current, for the published state's notices.
    pub fn action_notices(&mut self) -> Vec<String> {
        let now = Instant::now();
        self.actions.notices.retain(|(until, _)| *until > now);
        self.actions.notices.iter().map(|(_, n)| n.clone()).collect()
    }

    /// One step of a list. What it changes is queued for the journal.
    fn run_action(&mut self, action: &Action, now: Instant) -> Result<(), String> {
        match action {
            Action::RecallScene { name } => {
                self.recall_scene_at(name, now, false).map_err(|e| e.to_string())?;
                self.actions.journal.push(Command::RecallScene { name: name.clone() });
                Ok(())
            }
            Action::Midi { device, bytes } => {
                if self.actions.midi_out.len() == MIDI_OUT_MAX {
                    self.actions.midi_out.pop_front();
                }
                self.actions.midi_out.push_back((device.clone(), bytes.clone()));
                Ok(())
            }
            Action::SetParam { bus_at, param, value } => {
                let bus = self.resolve_bus(&BusRef::At(*bus_at)).map_err(|e| e.to_string())?;
                // The effect the action was made for, wherever it is in the chain now.
                let key = self.plain_effect(bus).unwrap_or(0);
                let Some(control) = self.control_mut(bus, key) else {
                    return Err(format!("no plugin on the bus at {bus_at}"));
                };
                control.set_param(*param, *value)?;
                self.scenes.param_changed(bus, key, *param);
                if let Some(bus) = self.saved_ref(&BusRef::IdFx(bus, key)) {
                    self.actions.journal.push(Command::SetParam { bus, param: *param, value: *value });
                }
                Ok(())
            }
            Action::RouteGain { input, output, gain_db } => {
                let Some(cur) = self.matrix.point(*input, *output) else {
                    return Err(format!("no route from input {input} to output {output}"));
                };
                let p = PointParams { gain_db: *gain_db, mute: cur.mute, invert: cur.invert };
                self.matrix.set_point(*input, *output, p).map_err(|_| "point outside the matrix".to_string())?;
                self.scenes.route_changed(*input, *output);
                self.actions.journal.push(Command::SetPoint {
                    input: *input,
                    output: *output,
                    gain_db: p.gain_db,
                    mute: p.mute,
                    invert: p.invert,
                });
                Ok(())
            }
            Action::Wait { .. } => Ok(()), // the runner holds the run
        }
    }

    /// What the actions changed, for the journal.
    pub fn take_action_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.actions.journal)
    }

    /// The effect that actions name by the bus at `from` is on the one at `to`.
    pub(super) fn rename_action_bus(&mut self, from: u32, to: u32) {
        for a in self.actions.lists.iter_mut().flat_map(|l| &mut l.actions) {
            if let Action::SetParam { bus_at, .. } = a {
                if *bus_at == from {
                    *bus_at = to;
                }
            }
        }
    }

    /// Queues commands a command made besides itself, for the journal.
    pub(super) fn journal_commands(&mut self, commands: Vec<Command>) {
        self.actions.journal.extend(commands);
    }

    /// MIDI messages the actions sent, for the engine process's hub.
    pub fn take_action_midi(&mut self) -> Vec<(String, Vec<u8>)> {
        self.actions.midi_out.drain(..).collect()
    }

    /// Failures of the steps that ran since the last call.
    pub fn take_action_failures(&mut self) -> Vec<Failure> {
        std::mem::take(&mut self.actions.failures)
    }

    /// Every action list and the setlist, as journal records.
    pub fn action_commands(&self) -> Vec<Command> {
        let mut out: Vec<Command> =
            self.actions.lists.iter().cloned().map(|list| Command::PutActionList { list }).collect();
        out.push(Command::PutSetlist { setlist: self.actions.setlist.clone() });
        if let Some((song, part)) = &self.actions.current {
            out.push(Command::SetSongPart { song: song.clone(), part: part.clone() });
        }
        out
    }

    pub(super) fn action_command(&mut self, cmd: &Command) -> Response {
        let now = Instant::now();
        let r = match cmd {
            Command::PutActionList { list } => self.put_action_list(list.clone()),
            Command::DeleteActionList { name } => self.delete_action_list(name),
            Command::LearnTrigger { list } => self.learn_trigger(list.as_deref()),
            Command::PutSetlist { setlist } => self.put_setlist(setlist.clone()),
            Command::SetSongPart { song, part } => self.set_song_part(song, part, now),
            Command::FireMarker { name } => {
                self.fire_marker(name, now);
                Ok(())
            }
            _ => return Response::Error("not an action command".into()),
        };
        match r {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(_: &Action) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn actions_run_in_order() {
        let mut r = Runner::default();
        let now = Instant::now();
        let actions = [
            Action::Midi { device: "a".into(), bytes: vec![1] },
            Action::RouteGain { input: 0, output: 1, gain_db: 0.0 },
        ];
        r.start(&actions, now);
        let mut ran: Vec<Action> = Vec::new();
        let failures = r.advance(now, |a| {
            ran.push(a.clone());
            Ok(())
        });
        assert!(failures.is_empty());
        assert_eq!(ran, actions);
        assert!(!r.busy());
    }

    #[test]
    fn a_failing_action_is_reported_and_the_rest_still_run() {
        let mut r = Runner::default();
        let now = Instant::now();
        let bad = Action::RouteGain { input: 9, output: 9, gain_db: 0.0 };
        let good = Action::Midi { device: "a".into(), bytes: vec![1] };
        r.start(&[bad.clone(), good.clone(), good.clone()], now);
        let mut ran = Vec::new();
        let failures = r.advance(now, |a| {
            ran.push(a.clone());
            if *a == bad {
                Err("no route".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(ran, [bad.clone(), good.clone(), good]);
        assert_eq!(failures, vec![Failure { action: bad, reason: "no route".into() }]);
    }

    #[test]
    fn a_wait_pauses_its_list_but_not_others() {
        let mut r = Runner::default();
        let t0 = Instant::now();
        let first = Action::Midi { device: "1".into(), bytes: vec![1] };
        let second = Action::Midi { device: "2".into(), bytes: vec![2] };
        r.start(&[first.clone(), Action::Wait { ms: 100 }, second.clone()], t0);
        r.start(&[Action::Midi { device: "other".into(), bytes: vec![3] }], t0);
        let mut ran = Vec::new();
        r.advance(t0, |a| {
            ran.push(a.clone());
            ok(a)
        });
        assert_eq!(
            ran,
            [first, Action::Midi { device: "other".into(), bytes: vec![3] }],
            "the wait holds only its list"
        );
        assert!(r.busy());
        ran.clear();
        r.advance(t0 + Duration::from_millis(50), |a| {
            ran.push(a.clone());
            Ok(())
        });
        assert!(ran.is_empty(), "not yet");
        r.advance(t0 + Duration::from_millis(100), |a| {
            ran.push(a.clone());
            Ok(())
        });
        assert_eq!(ran, [second]);
        assert!(!r.busy());
    }

    #[test]
    fn a_zero_wait_does_not_stop_the_list() {
        let mut r = Runner::default();
        let now = Instant::now();
        let a = Action::Midi { device: "a".into(), bytes: vec![1] };
        r.start(&[Action::Wait { ms: 0 }, a.clone()], now);
        let mut ran = Vec::new();
        r.advance(now, |x| {
            ran.push(x.clone());
            Ok(())
        });
        assert_eq!(ran, [a]);
        assert!(!r.busy());
    }

    #[test]
    fn lists_run_independently_and_are_kept_until_done() {
        let mut r = Runner::default();
        let t0 = Instant::now();
        let a = Action::Midi { device: "a".into(), bytes: vec![1] };
        let b = Action::Midi { device: "b".into(), bytes: vec![2] };
        r.start(&[a.clone(), Action::Wait { ms: 10 }], t0);
        r.start(std::slice::from_ref(&b), t0);
        let mut ran = Vec::new();
        r.advance(t0, |x| {
            ran.push(x.clone());
            Ok(())
        });
        assert_eq!(ran, [a, b]);
        ran.clear();
        r.advance(t0 + Duration::from_millis(10), |x| {
            ran.push(x.clone());
            Ok(())
        });
        assert!(ran.is_empty(), "the second action of the first list was a wait, now over");
        assert!(!r.busy());
    }
}
