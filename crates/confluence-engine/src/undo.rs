//! Undo and redo. A step is found by comparing the desk before and after a
//! command, not by inverting the command: a ganged fader, a scene recall and a
//! pasted block of routes all come back whole, whatever they moved.
//!
//! The desk is taken as the journal's own records, one per thing that can
//! change, so putting a thing back is running its record. Devices are not part
//! of it: opening and closing drivers is not something to do on Ctrl+Z.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use confluence_api::{BusRef, Command};

use crate::engine::Engine;

/// Steps kept; the oldest falls off.
pub const MAX_STEPS: usize = 200;
/// Moves of the same things closer together than this are one step (a drag).
const RUN: Duration = Duration::from_millis(900);

/// One thing on the desk. The order is the order things are put back in: a bus
/// before its plugin, the plugin before its parameters, and what is recalled by
/// name before what refers to it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    /// An insert bus, by its first send column.
    Bus(u32),
    Plugin(u32),
    Param(u32, u32),
    Color(String),
    Label(String),
    Point(u32, u32),
    Scene(String),
    RecallSafe,
    Binding(String, u8, u8),
    Curve(String, u8, u8),
    Group(String),
    Rig(String),
    ActionList(String),
    Setlist,
    Script(String),
    Scriptlets,
    Tail,
    Pad(u32),
    Ducking,
}

/// The records that put one thing back as it was.
pub type Desk = BTreeMap<Item, Vec<Command>>;

/// What a command can change beyond the quick things, which are always
/// compared: a plugin's state takes a round trip to the plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Everything but the insides of plugins.
    Desk,
    /// One bus and its plugin, by first send column.
    Bus(u32),
}

/// True for commands whose effect can be taken back.
pub fn undoable(cmd: &Command) -> bool {
    match cmd {
        // Moving through a show, and what is played, is performance: not a change to the desk.
        Command::SetSongPart { .. } => false,
        Command::AddBus { .. } | Command::Batch { .. } => true,
        // A bus only (a device's channels are gone with it): see `forgets`.
        Command::RemoveSlot { .. } => true,
        c => c.is_mutation(),
    }
}

/// True for commands after which older steps make no sense: they name channels
/// that belong to something else now.
pub fn forgets(engine: &Engine, cmd: &Command) -> bool {
    match cmd {
        Command::AddDevice { .. }
        | Command::FillPosition { .. }
        | Command::ClearPosition { .. }
        | Command::SetVirtual { .. } => true,
        Command::RemoveSlot { id } => !engine.slots().iter().any(|s| s.id == *id && s.is_bus()),
        _ => false,
    }
}

/// How far `cmd` reaches.
pub fn reach(engine: &Engine, cmd: &Command) -> Reach {
    let bus = match cmd {
        Command::LoadPlugin { bus, .. }
        | Command::LoadBuiltin { bus, .. }
        | Command::UnloadPlugin { bus }
        | Command::SetPluginState { bus, .. } => *bus,
        Command::RemoveSlot { id } => BusRef::Id(*id),
        _ => return Reach::Desk,
    };
    engine.bus_column(&bus).map_or(Reach::Desk, Reach::Bus)
}

/// The desk now, as far as `reach` needs it.
pub fn capture(engine: &mut Engine, reach: Reach) -> Desk {
    let mut desk = Desk::new();
    let mut put = |item: Item, c: Command| desk.entry(item).or_default().push(c);
    for s in engine.slots().into_iter().filter(|s| s.is_bus()) {
        put(
            Item::Bus(s.first_output),
            Command::AddBus {
                name: s.name,
                channels: s.inputs,
                first_input: Some(s.first_input),
                first_output: Some(s.first_output),
            },
        );
    }
    for p in engine.settled_points() {
        put(
            Item::Point(p.input, p.output),
            Command::SetPoint { input: p.input, output: p.output, gain_db: p.gain_db, mute: p.mute, invert: p.invert },
        );
    }
    match reach {
        // The plugin's own record holds its parameters.
        Reach::Bus(at) => {
            for c in engine.plugin_commands_of(Some(at)) {
                put(Item::Plugin(at), c);
            }
        }
        Reach::Desk => {
            for c in engine.param_commands() {
                if let Command::SetParam { bus: BusRef::At(at), param, .. } = c {
                    put(Item::Param(at, param), c);
                }
            }
        }
    }
    let rest = [
        engine.scene_commands(),
        engine.midi_commands(),
        engine.widget_commands(),
        engine.rig_commands(),
        engine.action_commands(),
        engine.script_commands(),
        engine.scriptlet_commands(),
        engine.color_commands(),
        engine.label_commands(),
        engine.soundboard_commands(),
    ];
    for c in rest.into_iter().flatten() {
        if let Some(item) = item_of(&c) {
            put(item, c);
        }
    }
    let tail = engine.tail();
    put(Item::Tail, Command::SetTail { enabled: tail.enabled, timeout_ms: tail.timeout_ms });
    desk
}

fn item_of(c: &Command) -> Option<Item> {
    Some(match c {
        Command::PutScene { scene } | Command::PutFullScene { scene } => Item::Scene(scene.name.clone()),
        Command::SetRecallSafe { .. } => Item::RecallSafe,
        Command::SetMidiBinding { binding: b } => Item::Binding(b.device.clone(), b.channel, b.cc),
        Command::SetMidiCurve { device, channel, cc, .. } => Item::Curve(device.clone(), *channel, *cc),
        Command::SetWidgetGroup { group } => Item::Group(group.name.clone()),
        Command::PutRig { rig } => Item::Rig(rig.name.clone()),
        Command::PutActionList { list } => Item::ActionList(list.name.clone()),
        Command::PutSetlist { .. } => Item::Setlist,
        Command::SetScript { name, .. } => Item::Script(name.clone()),
        Command::SetScriptletChain { .. } => Item::Scriptlets,
        Command::SetColor { key, .. } => Item::Color(key.clone()),
        Command::SetLabel { key, .. } => Item::Label(key.clone()),
        Command::PutSoundPad { pad } => Item::Pad(pad.id),
        Command::SetDucking { .. } => Item::Ducking,
        // Where the show is, and which rig is in force, follow from the rest.
        _ => return None,
    })
}

/// The command that removes `item`; `None` if it is never absent on its own.
fn removal(item: &Item) -> Option<Command> {
    Some(match item.clone() {
        // Bus ids change: the engine process turns this into its id.
        Item::Bus(_) => return None,
        Item::Plugin(at) => Command::UnloadPlugin { bus: BusRef::At(at) },
        // It went with its plugin.
        Item::Param(..) => return None,
        Item::Color(key) => Command::SetColor { key, color: None },
        Item::Label(key) => Command::SetLabel { key, name: None },
        Item::Point(input, output) => Command::RemovePoint { input, output },
        Item::Scene(name) => Command::DeleteScene { name },
        Item::RecallSafe => Command::SetRecallSafe { safe: Default::default() },
        Item::Binding(device, channel, cc) => Command::RemoveMidiBinding { device, channel, cc },
        Item::Curve(device, channel, cc) => Command::RemoveMidiCurve { device, channel, cc },
        Item::Group(name) => Command::RemoveWidgetGroup { name },
        Item::Rig(name) => Command::DeleteRig { name },
        Item::ActionList(name) => Command::DeleteActionList { name },
        Item::Setlist => Command::PutSetlist { setlist: Default::default() },
        Item::Script(name) => Command::DeleteScript { name },
        Item::Scriptlets => Command::SetScriptletChain { chain: Vec::new() },
        Item::Tail => return None,
        Item::Pad(id) => Command::RemoveSoundClip { id },
        Item::Ducking => Command::SetDucking { ducking: Default::default() },
    })
}

/// One change to a thing: its records before and after (none: it was not there).
#[derive(Clone, Debug, PartialEq)]
struct Move {
    before: Option<Vec<Command>>,
    after: Option<Vec<Command>>,
}

/// One undoable step.
#[derive(Clone, Debug)]
pub struct Step {
    label: String,
    moves: BTreeMap<Item, Move>,
    at: Instant,
}

/// One thing to do to put a step's side back.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    /// Remove the insert bus at this first send column.
    RemoveBus(u32),
    Run(Command),
}

impl Step {
    fn new(label: String, mut before: Desk, mut after: Desk, reach: Reach, at: Instant) -> Option<Step> {
        // Another client, a MIDI controller or a morph may move other things
        // while a plugin loads: a step about one bus takes only what is its own.
        if let Reach::Bus(at) = reach {
            let bus_gone = before.contains_key(&Item::Bus(at)) != after.contains_key(&Item::Bus(at));
            let own = |i: &Item| match i {
                Item::Bus(b) | Item::Plugin(b) => *b == at,
                Item::Point(..) | Item::Pad(_) => bus_gone,
                _ => false,
            };
            before.retain(|i, _| own(i));
            after.retain(|i, _| own(i));
        }
        let mut moves = BTreeMap::new();
        for (item, b) in before {
            let a = after.remove(&item);
            if a.as_ref() != Some(&b) {
                moves.insert(item, Move { before: Some(b), after: a });
            }
        }
        moves.extend(after.into_iter().map(|(item, a)| (item, Move { before: None, after: Some(a) })));
        (!moves.is_empty()).then_some(Step { label, moves, at })
    }

    /// What puts back the state before (`undo`) or after the step.
    fn puts(&self, undo: bool) -> Vec<Put> {
        let side = |m: &Move| if undo { m.before.clone() } else { m.after.clone() };
        // First what goes, in reverse: a route before the bus it feeds.
        let gone = self.moves.iter().rev().filter(|(_, m)| side(m).is_none()).filter_map(|(item, _)| match item {
            Item::Bus(at) => Some(Put::RemoveBus(*at)),
            item => removal(item).map(Put::Run),
        });
        let back = self.moves.values().filter_map(side).flatten().map(Put::Run);
        gone.chain(back).collect()
    }

    /// Only values moved (faders, knobs, colours): nothing appeared, went, or
    /// was switched. Such steps in quick succession are one drag.
    fn is_travel(&self) -> bool {
        self.moves.iter().all(|(item, m)| {
            let (Some(b), Some(a)) = (&m.before, &m.after) else { return matches!(item, Item::Color(_)) };
            match (&b[..], &a[..]) {
                (
                    [Command::SetPoint { mute, invert, .. }],
                    [Command::SetPoint { mute: mute2, invert: invert2, .. }],
                ) => (mute, invert) == (mute2, invert2),
                _ => matches!(item, Item::Param(..) | Item::Color(_) | Item::Pad(_) | Item::Ducking | Item::Tail),
            }
        })
    }
}

/// The steps taken and taken back.
#[derive(Default)]
pub struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
}

impl History {
    /// Remembers what changed between `before` and `after`.
    pub fn record(&mut self, label: String, before: Desk, after: Desk, reach: Reach, now: Instant) {
        let Some(step) = Step::new(label, before, after, reach, now) else { return };
        let redone = !self.undone.is_empty();
        self.undone.clear();
        if let Some(last) = self.done.last_mut().filter(|_| !redone) {
            let same = last.label == step.label && last.moves.keys().eq(step.moves.keys());
            if same && now.saturating_duration_since(last.at) < RUN && last.is_travel() && step.is_travel() {
                last.at = now;
                for (item, m) in step.moves {
                    if let Some(l) = last.moves.get_mut(&item) {
                        l.after = m.after;
                    }
                }
                return;
            }
        }
        if self.done.len() == MAX_STEPS {
            self.done.remove(0);
        }
        self.done.push(step);
    }

    /// Takes the step to undo (or redo) and what to run for it. It counts as
    /// done: call [`History::undo_label`] afterwards for what is next.
    pub fn take(&mut self, undo: bool) -> Option<(String, Vec<Put>)> {
        let step = if undo { self.done.pop() } else { self.undone.pop() }?;
        let out = (step.label.clone(), step.puts(undo));
        // Not joined by the next drag: taking back starts afresh.
        if undo { &mut self.undone } else { &mut self.done }.push(step);
        Some(out)
    }

    /// Forgets everything: channels now belong to something else.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
    }

    /// What undo would take back.
    pub fn undo_label(&self) -> Option<String> {
        self.done.last().map(|s| s.label.clone())
    }

    /// What redo would make again.
    pub fn redo_label(&self) -> Option<String> {
        self.undone.last().map(|s| s.label.clone())
    }
}

/// What a step made by `cmd` is called.
pub fn label(cmd: &Command) -> String {
    let named = |what: &str, name: &str| format!("{what} {name}");
    match cmd {
        Command::Batch { label, .. } => label.clone(),
        Command::SetPoint { .. } => "route change".into(),
        Command::RemovePoint { .. } => "route removal".into(),
        Command::AddBus { name, .. } => named("new bus", name),
        Command::RemoveSlot { .. } => "bus removal".into(),
        Command::LoadPlugin { .. } | Command::LoadBuiltin { .. } => "effect load".into(),
        Command::UnloadPlugin { .. } => "effect removal".into(),
        Command::SetParam { .. } => "effect setting".into(),
        Command::SetPluginState { .. } => "effect state".into(),
        Command::SaveScene { name, .. } => named("save of scene", name),
        Command::RecallScene { name } => named("recall of scene", name),
        Command::DeleteScene { name } => named("removal of scene", name),
        Command::SetSceneMorph { name, .. } | Command::SetSceneRoutes { name, .. } => named("scene", name),
        Command::PutScene { scene } | Command::PutFullScene { scene } => named("scene", &scene.name),
        Command::SetRecallSafe { .. } => "recall-safe channels".into(),
        Command::SetSlotColor { .. } | Command::SetColor { .. } => "colour".into(),
        Command::SetSlotLabel { .. } | Command::SetLabel { .. } => "rename".into(),
        Command::SetMidiBinding { .. } | Command::RemoveMidiBinding { .. } => "MIDI binding".into(),
        Command::SetMidiCurve { .. } | Command::RemoveMidiCurve { .. } => "MIDI curve".into(),
        Command::SetWidgetGroup { .. } | Command::RemoveWidgetGroup { .. } => "fader group".into(),
        Command::RecallRig { name } => named("recall of rig", name),
        Command::SaveRig { name } | Command::DeleteRig { name } => named("rig", name),
        Command::SetScript { name, .. } | Command::DeleteScript { name } => named("script", name),
        Command::SetScriptletChain { .. } => "scriptlet chain".into(),
        Command::PutActionList { .. } | Command::DeleteActionList { .. } => "action list".into(),
        Command::PutSetlist { .. } => "setlist".into(),
        Command::LoadSoundClip { .. } => "new sound".into(),
        Command::PutSoundPad { .. } | Command::EditSoundPad { .. } => "sound pad".into(),
        Command::RemoveSoundClip { .. } => "sound removal".into(),
        Command::SetDucking { .. } => "ducking".into(),
        Command::SetTail { .. } => "tail setting".into(),
        _ => "change".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineConfig;
    use confluence_api::Response;

    /// An engine with its history, run the way the engine process does it.
    struct Bench {
        engine: Engine,
        _audio: crate::audio::AudioEngine,
        history: History,
        now: Instant,
    }

    impl Bench {
        fn new() -> Bench {
            let (engine, _audio) = Engine::new(EngineConfig::new(48_000.0, 64));
            Bench { engine, _audio, history: History::default(), now: Instant::now() }
        }

        /// Runs `cmd` a while after the one before it.
        fn run(&mut self, cmd: Command) {
            self.run_after(cmd, 5_000);
        }

        fn run_after(&mut self, cmd: Command, ms: u64) {
            self.now += Duration::from_millis(ms);
            let reach = reach(&self.engine, &cmd);
            let before = capture(&mut self.engine, reach);
            let r = self.engine.handle(&cmd);
            assert!(matches!(r, Response::Ok | Response::SlotsAdded(_)), "{cmd:?}: {r:?}");
            let after = capture(&mut self.engine, reach);
            self.history.record(label(&cmd), before, after, reach, self.now);
        }

        fn step(&mut self, undo: bool) -> bool {
            let Some((_, puts)) = self.history.take(undo) else { return false };
            for p in puts {
                let cmd = match p {
                    Put::Run(c) => c,
                    Put::RemoveBus(at) => Command::RemoveSlot { id: self.engine.resolve_bus(&BusRef::At(at)).unwrap() },
                };
                let r = self.engine.handle(&cmd);
                assert!(matches!(r, Response::Ok | Response::SlotsAdded(_)), "{cmd:?}: {r:?}");
            }
            true
        }

        fn desk(&mut self) -> Desk {
            let mut d = capture(&mut self.engine, Reach::Desk);
            for c in self.engine.plugin_commands() {
                if let Command::LoadBuiltin { bus: BusRef::At(at), .. } = c {
                    d.entry(Item::Plugin(at)).or_default().push(c);
                }
            }
            d
        }
    }

    fn point(input: u32, output: u32, gain_db: f32, mute: bool) -> Command {
        Command::SetPoint { input, output, gain_db, mute, invert: false }
    }

    #[test]
    fn every_step_goes_back_and_forth_exactly() {
        let mut b = Bench::new();
        let mut desks = vec![b.desk()];
        let bus = BusRef::At(0);
        let steps = [
            point(0, 1, -6.0, false),
            point(0, 1, -6.0, true),
            Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(0), first_output: Some(0) },
            Command::AddBus { name: "Out".into(), channels: 2, first_input: Some(4), first_output: Some(4) },
            Command::LoadBuiltin { bus, name: "prism-shifter".into() },
            Command::SetParam { bus, param: 0, value: 1.0 },
            point(0, 5, 0.0, false),
            Command::SaveScene { name: "Verse".into(), morph_ms: 0 },
            Command::RemovePoint { input: 0, output: 5 },
            Command::SetLabel { key: "pos:asio:1".into(), name: Some("Desk".into()) },
            Command::SetColor { key: "pos:asio:1".into(), color: Some([1, 2, 3]) },
            Command::RecallScene { name: "Verse".into() },
            Command::DeleteScene { name: "Verse".into() },
            Command::UnloadPlugin { bus },
            Command::LoadBuiltin { bus, name: "orbit-spatial".into() },
        ];
        for c in steps {
            b.run(c);
            desks.push(b.desk());
        }
        // The bus goes with its effect and its routes, and comes back with them.
        let id = b.engine.resolve_bus(&bus).unwrap();
        b.run(Command::RemoveSlot { id });
        assert!(!b.desk().contains_key(&Item::Bus(0)));
        desks.push(b.desk());
        for want in desks.iter().rev().skip(1) {
            assert!(b.step(true));
            assert_eq!(&b.desk(), want);
        }
        assert!(!b.step(true), "nothing is left");
        for want in &desks[1..] {
            assert!(b.step(false));
            assert_eq!(&b.desk(), want);
        }
        assert!(!b.step(false));
    }

    #[test]
    fn a_drag_is_one_step_and_a_switch_is_its_own() {
        let mut b = Bench::new();
        b.run(point(0, 1, 0.0, false));
        for g in 1..20 {
            b.run_after(point(0, 1, -(g as f32), false), 30);
        }
        b.run_after(point(0, 1, -19.0, true), 30);
        b.run_after(point(0, 1, -19.0, false), 30);
        assert_eq!(b.history.done.len(), 4, "made, dragged, muted, unmuted");
        for want in [Some(true), Some(false), None] {
            b.step(true);
            let p = b.engine.settled_points()[0].clone();
            assert_eq!(p.mute, want == Some(true));
            assert_eq!(p.gain_db, if want.is_none() { 0.0 } else { -19.0 });
        }
        b.step(true);
        assert!(b.engine.settled_points().is_empty());
        // A new change after undoing forgets what was undone.
        b.run(point(2, 3, 0.0, false));
        assert_eq!(b.history.redo_label(), None);
    }

    #[test]
    fn a_step_on_one_bus_leaves_what_moved_meanwhile_alone() {
        let mut b = Bench::new();
        b.run(Command::AddBus { name: "FX".into(), channels: 1, first_input: Some(0), first_output: Some(0) });
        let load = Command::LoadBuiltin { bus: BusRef::At(0), name: "orbit-spatial".into() };
        let r = reach(&b.engine, &load);
        assert_eq!(r, Reach::Bus(0));
        let before = capture(&mut b.engine, r);
        // A controller moves a fader while the effect loads.
        b.engine.handle(&point(3, 4, -9.0, false));
        b.engine.handle(&load);
        let after = capture(&mut b.engine, r);
        b.history.record("effect load".into(), before, after, r, b.now);
        b.step(true);
        assert!(b.engine.plugin_commands().is_empty());
        assert_eq!(b.engine.settled_points().len(), 1, "not this step's");
    }

    #[test]
    fn nothing_changed_is_no_step_and_old_steps_fall_off() {
        let mut b = Bench::new();
        b.run(point(0, 1, 0.0, false));
        b.run(point(0, 1, 0.0, false));
        assert_eq!(b.history.done.len(), 1);
        for g in 0..MAX_STEPS as u32 {
            b.run(point(0, 1, -1.0 - g as f32 / 4.0, false));
        }
        assert_eq!(b.history.done.len(), MAX_STEPS);
    }

    #[test]
    fn a_devices_going_forgets_and_a_buss_does_not() {
        let mut b = Bench::new();
        b.run(Command::AddBus { name: "FX".into(), channels: 1, first_input: None, first_output: None });
        let id = b.engine.slots()[0].id;
        assert!(!forgets(&b.engine, &Command::RemoveSlot { id }));
        assert!(forgets(&b.engine, &Command::RemoveSlot { id: 999 }));
        assert!(!undoable(&Command::SetSongPart { song: "a".into(), part: "b".into() }));
        assert!(!undoable(&Command::Status));
    }
}
