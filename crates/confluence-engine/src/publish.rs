//! Versioned state publishing: the engine's published state is diffed after
//! every change and every 100 ms; each non-empty diff is one versioned event
//! for every subscriber. A subscriber whose queue is full is dropped: the
//! engine never waits for a client.

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

use std::sync::mpsc::TrySendError;

use confluence_api::{
    diff, Command, DeviceInfo, EffectLevel, EffectLoad, EngineStatus, Event, HeldNotes, MeterFrame, ModulatedParam,
    Response, SlotHealth, State,
};

use crate::devices::DeviceManager;
use crate::Engine;

/// Events queued per subscriber before it counts as stalled and is dropped.
pub const SUBSCRIBER_QUEUE: usize = 256;

/// One meter frame: the channels, inside the chains, the moved parameters.
type Levels = (MeterFrame, Vec<EffectLevel>, Vec<ModulatedParam>);
struct Subscriber {
    queue: SyncSender<Event>,
    /// It asked for meters.
    meters: bool,
    /// The notes it was last told.
    notes: Vec<HeldNotes>,
}

pub struct Publisher {
    last: State,
    version: u64,
    subscribers: Vec<Subscriber>,
    /// The last meters came with modulated parameters.
    modulating: bool,
    /// The meters last sent: the same again is not sent. Forgotten when
    /// somebody new asks for them.
    levels: Option<Levels>,
    /// The loads last sent, as above.
    loads: Option<Vec<EffectLoad>>,
}

impl Publisher {
    pub fn new(initial: State) -> Self {
        Publisher {
            last: State { version: 0, ..initial },
            version: 0,
            subscribers: Vec::new(),
            modulating: false,
            levels: None,
            loads: None,
        }
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    /// Publishes `now`: returns the version after it (unchanged if nothing changed).
    pub fn publish(&mut self, now: State) -> u64 {
        let changes = diff(&self.last, &now);
        if !changes.is_empty() {
            self.version += 1;
            self.send(&Event::Changed { version: self.version, changes });
        }
        self.last = State { version: self.version, ..now };
        self.version
    }

    /// As [`publish`](Self::publish) for a state whose plugin lists were left
    /// out because they are the ones published last: they can hold a thousand
    /// plugins, and this runs ten times a second.
    pub fn publish_same_plugins(&mut self, mut now: State) -> u64 {
        let (plugins, bad) = (std::mem::take(&mut self.last.plugins), std::mem::take(&mut self.last.bad_plugins));
        now.plugins.clear();
        now.bad_plugins.clear();
        let version = self.publish(now);
        (self.last.plugins, self.last.bad_plugins) = (plugins, bad);
        version
    }

    pub fn state(&self) -> &State {
        &self.last
    }

    /// The current state and a queue that receives every event after it
    /// (with meter frames if `meters`).
    pub fn subscribe(&mut self, meters: bool) -> (State, Receiver<Event>) {
        let (tx, rx) = sync_channel(SUBSCRIBER_QUEUE);
        (self.levels, self.loads) = (None, None);
        self.subscribers.push(Subscriber { queue: tx, meters, notes: Vec::new() });
        (self.last.clone(), rx)
    }

    /// Whether anyone asked for meters (only then are they measured out).
    pub fn has_meter_subscribers(&self) -> bool {
        self.subscribers.iter().any(|s| s.meters)
    }

    /// Sends a meter frame to the subscribers that asked for meters. A full
    /// queue skips this frame for that subscriber; it is not dropped for it.
    /// Levels that did not change (silence, mostly) are not sent again, and the
    /// notes of the buses only go to one that was told others last.
    pub fn meters(
        &mut self,
        frame: MeterFrame,
        effects: Vec<EffectLevel>,
        modulated: Vec<ModulatedParam>,
        notes: &[HeldNotes],
    ) {
        let now = (frame, effects, modulated);
        if self.levels.as_ref() != Some(&now) {
            let (frame, effects, modulated) = now.clone();
            let all = self.levels(frame, effects, modulated);
            self.levels = all.then_some(now);
        }
        for s in self.subscribers.iter_mut().filter(|s| s.meters && s.notes != notes) {
            // No room: with the next frame.
            if s.queue.try_send(Event::Notes(notes.to_vec())).is_ok() {
                s.notes = notes.to_vec();
            }
        }
    }

    /// Whether everybody who asked for meters had room for these.
    fn levels(&mut self, frame: MeterFrame, effects: Vec<EffectLevel>, modulated: Vec<ModulatedParam>) -> bool {
        let chains = (!effects.is_empty()).then_some(Event::EffectMeters(effects));
        // Once more when it stops, so nobody goes on drawing it.
        let was = std::mem::replace(&mut self.modulating, !modulated.is_empty());
        let modulated = (was || self.modulating).then_some(Event::Modulated(modulated));
        let mut missed = false;
        for event in std::iter::once(Event::Meters(frame)).chain(chains).chain(modulated) {
            self.subscribers.retain(|s| match if s.meters { s.queue.try_send(event.clone()) } else { Ok(()) } {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    missed = true;
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            });
        }
        !missed
    }

    /// What the effects cost, to those who asked for meters, when it changed.
    pub fn loads(&mut self, loads: Vec<EffectLoad>) {
        if self.loads.as_ref() == Some(&loads) {
            return;
        }
        let event = Event::EffectLoads(loads.clone());
        self.loads = Some(loads);
        self.subscribers
            .retain(|s| !s.meters || !matches!(s.queue.try_send(event.clone()), Err(TrySendError::Disconnected(_))));
    }

    /// Ends every subscription (at shutdown).
    pub fn close(&mut self) {
        self.subscribers.clear();
    }

    pub fn telemetry(&mut self, status: EngineStatus, health: Vec<SlotHealth>) {
        self.send(&Event::Telemetry { status, health });
    }

    /// Sends to every subscriber; a full queue or a vanished receiver drops it.
    fn send(&mut self, event: &Event) {
        self.subscribers.retain(|s| s.queue.try_send(event.clone()).is_ok());
    }
}

/// The engine's current published state (version 0; the publisher sets it).
pub fn published_state(
    engine: &mut Engine,
    devices: &DeviceManager,
    device_list: &[DeviceInfo],
    status: EngineStatus,
) -> State {
    let mut slots = engine.slots();
    slots.sort_by_key(|s| s.id);
    let mut points = match engine.handle(&Command::ListPoints) {
        Response::Points(p) => p,
        _ => Vec::new(),
    };
    points.sort_by_key(|p| (p.input, p.output));
    State {
        version: 0,
        status,
        slots,
        points,
        devices: device_list.to_vec(),
        notices: devices.notices(),
        plugins: Vec::new(),
        bad_plugins: Vec::new(),
        bus_plugins: Vec::new(),
        scenes: Vec::new(),
        current_scene: None,
        morphing: false,
        midi_inputs: Vec::new(),
        midi_bindings: Vec::new(),
        midi_learning: None,
        scripts: Vec::new(),
        peers: devices.peers(),
        positions: devices.positions(engine),
        midi_curves: Vec::new(),
        widget_groups: Vec::new(),
        action_lists: Vec::new(),
        setlist: confluence_api::SetlistState::default(),
        midi_monitor: Vec::new(),
        rigs: Vec::new(),
        current_rig: None,
        scriptlets: Vec::new(),
        scriptlet_chain: Vec::new(),
        tail: engine.tail(),
        soundboard: engine.soundboard_state(),
        scene_routes: Default::default(),
        recall_safe: Default::default(),
        undo: Default::default(),
        redo: Default::default(),
        bus_chains: Vec::new(),
        bus_controls: Vec::new(),
        control_bindings: Vec::new(),
        control_learning: None,
        library: Default::default(),
        playing: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{PluginInfo, PointState, State};

    fn status() -> EngineStatus {
        EngineStatus {
            master: "internal".into(),
            sample_rate: 48_000.0,
            block: 256,
            blocks: 0,
            dsp_load: 0.0,
            xruns: 0,
        }
    }

    fn state(points: Vec<(u32, u32, f32)>) -> State {
        State {
            version: 0,
            status: status(),
            slots: Vec::new(),
            points: points
                .into_iter()
                .map(|(input, output, gain_db)| PointState { input, output, gain_db, mute: false, invert: false })
                .collect(),
            devices: Vec::new(),
            notices: Vec::new(),
            plugins: Vec::new(),
            bad_plugins: Vec::new(),
            bus_plugins: Vec::new(),
            scenes: Vec::new(),
            current_scene: None,
            morphing: false,
            midi_inputs: Vec::new(),
            midi_bindings: Vec::new(),
            midi_learning: None,
            scripts: Vec::new(),
            peers: Vec::new(),
            positions: Vec::new(),
            midi_curves: Vec::new(),
            widget_groups: Vec::new(),
            action_lists: Vec::new(),
            setlist: confluence_api::SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: confluence_api::TailState::default(),
            soundboard: confluence_api::SoundboardState::default(),
            scene_routes: Default::default(),
            recall_safe: Default::default(),
            undo: Default::default(),
            redo: Default::default(),
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
            playing: Default::default(),
        }
    }

    #[test]
    fn a_subscriber_gets_the_snapshot_then_contiguous_versions() {
        let mut p = Publisher::new(state(vec![]));
        let (snap, rx) = p.subscribe(false);
        assert_eq!(snap.version, 0);
        assert_eq!(p.publish(state(vec![(0, 0, 0.0)])), 1);
        assert_eq!(p.publish(state(vec![(0, 0, -6.0), (1, 1, 0.0)])), 2);
        let versions: Vec<u64> = rx
            .try_iter()
            .filter_map(|e| match e {
                Event::Changed { version, .. } => Some(version),
                Event::Telemetry { .. }
                | Event::Meters(_)
                | Event::EffectMeters(_)
                | Event::Modulated(_)
                | Event::EffectLoads(_)
                | Event::Notes(_) => None,
            })
            .collect();
        assert_eq!(versions, vec![1, 2]);
    }

    #[test]
    fn one_publish_is_one_event_however_many_changes() {
        let mut p = Publisher::new(state(vec![]));
        let (_, rx) = p.subscribe(false);
        p.publish(state(vec![(0, 0, 0.0), (1, 1, 0.0), (2, 2, 0.0)]));
        let events: Vec<Event> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], Event::Changed { version: 1, changes } if changes.len() == 3));
    }

    #[test]
    fn modulated_parameters_are_sent_while_there_are_any_and_once_more() {
        let mut p = Publisher::new(state(vec![]));
        let (_, plain) = p.subscribe(false);
        let (_, rx) = p.subscribe(true);
        let at = |value| vec![ModulatedParam { bus: 1, key: 0, param: 2, value }];
        for modulated in [vec![], at(0.5), at(0.6), vec![], vec![]] {
            p.meters(MeterFrame::default(), Vec::new(), modulated, &[]);
        }
        let sent: Vec<_> = rx.try_iter().filter(|e| !matches!(e, Event::Meters(_))).collect();
        assert_eq!(sent, [at(0.5), at(0.6), vec![]].map(Event::Modulated));
        assert!(plain.try_iter().next().is_none(), "only for those who asked for meters");
    }

    #[test]
    fn levels_are_sent_when_they_change_and_to_whoever_comes_new() {
        let mut p = Publisher::new(state(vec![]));
        let (_, rx) = p.subscribe(true);
        let at = |x| MeterFrame { inputs: vec![[x, x]], ..MeterFrame::default() };
        for x in [0, 0, 9, 9, 0] {
            p.meters(at(x), Vec::new(), Vec::new(), &[]);
        }
        let sent: Vec<Event> = rx.try_iter().collect();
        assert_eq!(sent, [at(0), at(9), at(0)].map(Event::Meters));
        let (_, new) = p.subscribe(true);
        p.meters(at(0), Vec::new(), Vec::new(), &[]);
        assert_eq!(new.try_iter().count(), 1, "the new one has not seen it");
    }

    #[test]
    fn levels_a_full_queue_missed_are_sent_again() {
        let mut p = Publisher::new(state(vec![]));
        let (_, rx) = p.subscribe(true);
        let at = |x| MeterFrame { inputs: vec![[x, x]], ..MeterFrame::default() };
        for i in 0..=SUBSCRIBER_QUEUE {
            p.meters(at((i % 2) as u8 + 1), Vec::new(), Vec::new(), &[]);
        }
        p.meters(at(7), Vec::new(), Vec::new(), &[]);
        assert!(!rx.try_iter().any(|e| e == Event::Meters(at(7))), "there was no room for it");
        p.meters(at(7), Vec::new(), Vec::new(), &[]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Event::Meters(at(7))]);
    }

    #[test]
    fn plugins_left_out_because_they_are_the_same_stay_published() {
        let mut p = Publisher::new(state(vec![]));
        let plugin = PluginInfo {
            path: "Echo.clap".into(),
            id: "echo".into(),
            name: "Echo".into(),
            vendor: String::new(),
            version: String::new(),
        };
        p.publish(State { plugins: vec![plugin.clone()], ..state(vec![]) });
        let (_, rx) = p.subscribe(false);
        assert_eq!(p.publish_same_plugins(state(vec![])), 1, "nothing changed");
        assert_eq!(p.publish_same_plugins(state(vec![(0, 0, 0.0)])), 2);
        let events: Vec<Event> = rx.try_iter().collect();
        assert!(matches!(&events[..], [Event::Changed { changes, .. }] if changes.len() == 1), "{events:?}");
        assert_eq!(p.state().plugins, [plugin]);
    }

    #[test]
    fn notes_are_sent_when_they_change_and_to_whoever_comes_later() {
        let mut p = Publisher::new(state(vec![]));
        let (_, plain) = p.subscribe(false);
        let (_, rx) = p.subscribe(true);
        let at = |held| vec![HeldNotes { bus: 1, held, last: 60, played: 1 }];
        let notes = |rx: &Receiver<Event>| -> Vec<Vec<HeldNotes>> {
            let only = |e| if let Event::Notes(n) = e { Some(n) } else { None };
            rx.try_iter().filter_map(only).collect()
        };
        for held in [vec![], at(1), at(1), at(0), at(0)] {
            p.meters(MeterFrame::default(), Vec::new(), Vec::new(), &held);
        }
        assert_eq!(notes(&rx), [at(1), at(0)]);
        let (_, late) = p.subscribe(true);
        p.meters(MeterFrame::default(), Vec::new(), Vec::new(), &at(0));
        assert_eq!((notes(&rx), notes(&late)), (vec![], vec![at(0)]));
        assert!(plain.try_iter().next().is_none(), "only for those who asked for meters");
    }

    #[test]
    fn a_no_op_command_publishes_nothing() {
        let mut p = Publisher::new(state(vec![(0, 0, 0.0)]));
        let (_, rx) = p.subscribe(false);
        assert_eq!(p.publish(state(vec![(0, 0, 0.0)])), 0, "nothing changed: same version");
        assert!(rx.try_iter().next().is_none());
    }

    #[test]
    fn a_late_subscriber_snapshot_includes_everything_so_far() {
        let mut p = Publisher::new(state(vec![]));
        p.publish(state(vec![(3, 4, -1.0)]));
        let (snap, _rx) = p.subscribe(false);
        assert_eq!(snap.version, 1);
        assert_eq!(snap.points.len(), 1);
    }

    #[test]
    fn a_full_queue_drops_only_that_subscriber() {
        let mut p = Publisher::new(state(vec![]));
        let (_, stalled) = p.subscribe(false); // never read
        let (_, live) = p.subscribe(false);
        for i in 0..(SUBSCRIBER_QUEUE as u32 + 10) {
            p.publish(state(vec![(i, 0, 0.0)]));
            while live.try_recv().is_ok() {}
        }
        assert_eq!(p.subscriber_count(), 1, "the stalled one was dropped");
        drop(stalled);
        p.publish(state(vec![]));
        assert!(live.try_recv().is_ok(), "the live one still gets events");
    }

    #[test]
    fn closing_ends_every_subscription() {
        let mut p = Publisher::new(state(vec![]));
        let (_, rx) = p.subscribe(false);
        p.close();
        assert_eq!(p.subscriber_count(), 0);
        assert!(rx.recv().is_err(), "the stream ended");
    }

    #[test]
    fn vanished_subscribers_are_removed() {
        let mut p = Publisher::new(state(vec![]));
        for _ in 0..20 {
            let (_, rx) = p.subscribe(false);
            drop(rx);
        }
        let (_, keep) = p.subscribe(false);
        p.telemetry(status(), Vec::new());
        assert_eq!(p.subscriber_count(), 1);
        assert!(matches!(keep.try_recv(), Ok(Event::Telemetry { .. })));
    }
}
