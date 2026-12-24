//! Instruments: which keys they get, and that nothing is left ringing.

use confluence_api::{
    Action, ActionList, ControlBinding, ControlTarget, HeldNotes, MidiControl, MidiTrigger, MidiTriggerOn, NoteInput,
    Trigger,
};

use super::*;
use crate::midi::MidiEvent;

type Heard = Arc<Mutex<Vec<[u8; 3]>>>;

/// Lets through what comes in and adds 0.25 for every key held.
struct Synth {
    heard: Heard,
    held: Vec<u8>,
}

impl Processor for Synth {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        io.passthrough();
        for c in 0..io.channels() {
            io.ret(c).iter_mut().for_each(|x| *x += 0.25 * self.held.len() as f32);
        }
        Ok(())
    }

    fn midi(&mut self, msg: &[u8]) {
        let msg = [msg[0], msg[1], msg.get(2).copied().unwrap_or(0)];
        match msg[0] & 0xF0 {
            0x90 => self.held.push(msg[1]),
            0x80 => self.held.retain(|k| *k != msg[1]),
            _ => {}
        }
        self.heard.lock().unwrap().push(msg);
    }
}

/// The fake plugin, saying that it is an instrument.
struct FakeInstrument(FakePlugin);

impl PluginControl for FakeInstrument {
    fn info(&self) -> PluginInfo {
        self.0.info()
    }
    fn latency(&self) -> u32 {
        0
    }
    fn params(&self) -> Vec<ParamState> {
        self.0.params()
    }
    fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
        self.0.set_param(id, value)
    }
    fn poll(&mut self) -> bool {
        false
    }
    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.0.save_state()
    }
    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.0.load_state(state)
    }
    fn is_instrument(&self) -> bool {
        true
    }
}

pub(super) fn synth() -> (PluginParts, Heard) {
    let heard = Heard::default();
    let control = FakeInstrument(FakePlugin { gain: 0.0, state: Arc::default(), latency: 0 });
    ((Box::new(control), Box::new(Synth { heard: heard.clone(), held: Vec::new() })), heard)
}

pub(super) struct Stage {
    pub e: Engine,
    pub a: AudioEngine,
}

impl Stage {
    pub fn new() -> Stage {
        let (e, a) = small();
        Stage { e, a }
    }

    /// A bus of one channel at `at` with an instrument, heard on output 3.
    pub fn instrument(&mut self, name: &str, at: u32) -> (u32, Heard) {
        let bus = self.e.add_bus(&bus_at(name, 1, at)).unwrap();
        let (parts, heard) = synth();
        self.e.insert_effect(&BusRef::Id(bus), 0, None, parts).unwrap();
        route(&mut self.e, at, 3);
        self.run(1);
        (bus, heard)
    }

    pub fn run(&mut self, blocks: usize) -> f32 {
        (0..blocks).fold(0.0, |_, _| block(&mut self.e, &mut self.a, 0.0, 3))
    }

    pub fn play(&mut self, bytes: &[u8]) -> Vec<Command> {
        self.from("Keys", bytes)
    }

    pub fn from(&mut self, device: &str, bytes: &[u8]) -> Vec<Command> {
        let records = self.e.midi_event(&MidiEvent { device: device.into(), bytes: bytes.to_vec() });
        self.run(1);
        records
    }

    pub fn ok(&mut self, c: Command) {
        let r = self.e.handle(&c);
        assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
        self.run(1);
    }

    pub fn input(&mut self, bus: u32, input: NoteInput) {
        self.ok(Command::SetNoteInput { bus: BusRef::Id(bus), input: Some(input) });
    }

    fn mute(&mut self, input: u32, output: u32, mute: bool) {
        self.ok(Command::SetPoint { input, output, gain_db: 0.0, mute, invert: false });
    }

    /// Scene "a" with the bus at 8 heard, scene "b" with the one at 10.
    fn two_scenes(&mut self) {
        self.mute(10, 3, true);
        self.e.save_scene("a", 0).unwrap();
        self.mute(8, 3, true);
        self.mute(10, 3, false);
        self.e.save_scene("b", 0).unwrap();
        self.recall("a");
    }

    fn recall(&mut self, name: &str) {
        self.e.recall_scene_at(name, Instant::now(), true).unwrap();
        self.run(1);
    }
}

fn take(heard: &Heard) -> Vec<[u8; 3]> {
    std::mem::take(&mut *heard.lock().unwrap())
}

#[test]
fn an_instrument_plays_on_top_of_what_comes_into_it() {
    let mut s = Stage::new();
    let (_, _) = s.instrument("Synth", 8);
    route(&mut s.e, 0, 8);
    s.run(40);
    assert_eq!(block(&mut s.e, &mut s.a, 0.5, 3), 0.5);
    s.play(&[0x90, 60, 100]);
    assert_eq!(block(&mut s.e, &mut s.a, 0.5, 3), 0.75);
}

#[test]
fn a_split_gives_each_bus_its_half_of_the_keys() {
    let mut s = Stage::new();
    let ((low, l), (high, h)) = (s.instrument("Bass", 8), s.instrument("Lead", 10));
    s.input(low, NoteInput { high: 59, ..Default::default() });
    s.input(high, NoteInput { low: 60, ..Default::default() });
    s.play(&[0x90, 59, 90]);
    s.play(&[0x90, 60, 90]);
    s.play(&[0x80, 59, 0]);
    s.play(&[0x80, 60, 0]);
    assert_eq!(take(&l), [[0x90, 59, 90], [0x80, 59, 0]]);
    assert_eq!(take(&h), [[0x90, 60, 90], [0x80, 60, 0]]);
}

#[test]
fn a_layer_is_played_by_the_same_key_each_bus_at_its_own_pitch() {
    let mut s = Stage::new();
    let ((_, one), (two, other)) = (s.instrument("Piano", 8), s.instrument("Strings", 10));
    s.input(two, NoteInput { transpose: 12, ..Default::default() });
    s.play(&[0x90, 60, 90]);
    s.play(&[0x80, 60, 0]);
    s.play(&[0x90, 120, 90]); // 132 is no key
    s.play(&[0x80, 120, 0]);
    assert_eq!(take(&one).len(), 4);
    assert_eq!(take(&other), [[0x90, 72, 90], [0x80, 72, 0]]);
}

#[test]
fn a_bus_may_hear_only_one_keyboard_one_channel_or_nothing() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    s.input(bus, NoteInput { device: Some("Keys".into()), channel: Some(2), ..Default::default() });
    s.from("Pads", &[0x91, 60, 90]);
    s.from("Keys", &[0x90, 60, 90]);
    s.from("Keys", &[0xB0, 1, 90]); // the wheel of the wrong channel
    assert!(take(&heard).is_empty());
    s.from("Keys", &[0x91, 60, 90]);
    s.from("Keys", &[0xB1, 1, 90]);
    assert_eq!(take(&heard), [[0x91, 60, 90], [0xB1, 1, 90]]);
    s.input(bus, NoteInput { off: true, ..Default::default() });
    take(&heard);
    s.from("Keys", &[0x91, 60, 90]);
    assert!(take(&heard).is_empty());
}

#[test]
fn changing_the_note_input_lets_go_of_what_the_bus_holds() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    s.play(&[0x90, 60, 90]);
    s.play(&[0xB0, 64, 127]);
    s.play(&[0xE0, 0, 100]);
    take(&heard);
    s.input(bus, NoteInput { transpose: 1, ..Default::default() });
    let mut off = take(&heard);
    off.sort_unstable();
    assert_eq!(off, [[0x80, 60, 0], [0xB0, 64, 0], [0xE0, 0, 64]]);
    s.play(&[0x80, 60, 0]);
    assert!(take(&heard).is_empty(), "it is up already");
    // The same input again changes nothing.
    s.play(&[0x90, 60, 90]);
    take(&heard);
    s.input(bus, NoteInput { transpose: 1, ..Default::default() });
    assert!(take(&heard).is_empty());
}

#[test]
fn a_wrong_note_input_is_refused() {
    let mut s = Stage::new();
    let (bus, _) = s.instrument("Synth", 8);
    for input in [
        NoteInput { low: 61, high: 60, ..Default::default() },
        NoteInput { high: 128, ..Default::default() },
        NoteInput { channel: Some(0), ..Default::default() },
        NoteInput { transpose: 49, ..Default::default() },
    ] {
        let r = s.e.handle(&Command::SetNoteInput { bus: BusRef::Id(bus), input: Some(input.clone()) });
        assert!(matches!(r, Response::Error(_)), "{input:?}");
    }
    assert!(matches!(s.e.handle(&Command::SetNoteInput { bus: BusRef::Id(99), input: None }), Response::Error(_)));
    assert!(s.e.playing().inputs.is_empty());
}

#[test]
fn the_note_input_goes_with_its_bus_and_to_its_copy() {
    let mut s = Stage::new();
    let (bus, _) = s.instrument("Synth", 8);
    let input = NoteInput { low: 48, ..Default::default() };
    s.input(bus, input.clone());
    let saved = Command::SetNoteInput { bus: BusRef::At(8), input: Some(input.clone()) };
    assert_eq!(s.e.note_commands(), [saved]);
    let copy = s.e.clone_bus_shell(&BusRef::Id(bus), "Copy").unwrap();
    assert_eq!(s.e.note_input(copy), Some(&input));
    s.e.remove_slot(bus).unwrap();
    assert_eq!(s.e.note_input(bus), None);
    assert_eq!(s.e.note_commands().len(), 1);
}

#[test]
fn an_instrument_hears_every_playing_message_and_an_effect_only_notes() {
    let mut s = Stage::new();
    let (_, heard) = s.instrument("Synth", 8);
    let plain = Heard::default();
    s.e.add_bus_with(&bus_at("Gate", 1, 10), Some(Box::new(NoteSink { notes: plain.clone() }))).unwrap();
    route(&mut s.e, 0, 10);
    let messages: [&[u8]; 7] =
        [&[0x90, 60, 90], &[0xA0, 60, 50], &[0xB0, 74, 20], &[0xC0, 5], &[0xD0, 33], &[0xE0, 1, 70], &[0x80, 60, 0]];
    for m in messages {
        s.play(m);
    }
    let want = messages.map(|m| [m[0], m[1], m.get(2).copied().unwrap_or(0)]);
    assert_eq!(take(&heard), want);
    assert_eq!(take(&plain), [[0x90, 60, 90], [0x80, 60, 0]]);
}

#[test]
fn a_key_a_wheel_and_a_pedal_held_through_a_recall_come_up_on_the_old_bus() {
    let mut s = Stage::new();
    let ((_, old), (_, new)) = (s.instrument("Old", 8), s.instrument("New", 10));
    s.two_scenes();
    take(&old);
    take(&new);
    s.play(&[0xB0, 64, 127]);
    s.play(&[0x90, 60, 90]);
    s.play(&[0xB0, 1, 80]);
    s.recall("b");
    take(&old);
    // The pedal still down holds what is played on the new bus as well.
    s.play(&[0x90, 62, 90]);
    assert_eq!(take(&new), [[0xB0, 64, 127], [0x90, 62, 90]]);
    s.play(&[0x80, 60, 0]);
    s.play(&[0x80, 62, 0]);
    s.play(&[0xB0, 1, 0]);
    s.play(&[0xB0, 64, 0]);
    assert_eq!(take(&old), [[0x80, 60, 0], [0xB0, 1, 0], [0xB0, 64, 0]]);
    assert_eq!(take(&new), [[0x80, 62, 0], [0xB0, 1, 0], [0xB0, 64, 0]]);
    // Nothing leans there any more.
    s.play(&[0xB0, 64, 127]);
    assert!(take(&old).is_empty());
}

#[test]
fn an_unplugged_keyboard_leaves_nothing_down() {
    let mut s = Stage::new();
    let (_, heard) = s.instrument("Synth", 8);
    s.e.set_midi_inputs(vec!["Keys".into(), "Pads".into()]);
    s.play(&[0xB0, 64, 127]);
    s.play(&[0x90, 60, 90]);
    s.from("Pads", &[0x91, 40, 90]);
    take(&heard);
    s.e.set_midi_inputs(vec!["Pads".into()]);
    s.run(1);
    assert_eq!(take(&heard), [[0x80, 60, 0], [0xB0, 64, 0]]);
    s.play(&[0x90, 60, 90]);
    assert_eq!(take(&heard), [[0x90, 60, 90]], "its pedal is not remembered as down");
}

#[test]
fn a_control_that_moves_something_here_is_not_played_but_the_pedal_is() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    let effect = BusRef::IdFx(bus, 0);
    for cc in [1, 64] {
        let control = MidiControl { device: "Keys".into(), channel: 1, cc };
        s.ok(Command::SetControlBinding {
            binding: ControlBinding { control, target: ControlTarget::Param { effect, param: 1 } },
        });
    }
    s.play(&[0xB0, 1, 127]);
    s.play(&[0xB0, 2, 127]);
    s.play(&[0xB0, 64, 127]);
    assert_eq!(take(&heard), [[0xB0, 2, 127], [0xB0, 64, 127]]);
    assert_eq!(s.e.bus_plugins()[0].params[0].value, 12.0, "and it moves what it is bound to");
}

#[test]
fn the_light_of_a_bus_counts_its_keys() {
    let mut s = Stage::new();
    let (bus, _) = s.instrument("Synth", 8);
    s.input(bus, NoteInput { transpose: -12, ..Default::default() });
    assert!(s.e.held_notes().is_empty());
    s.play(&[0x90, 60, 90]);
    s.play(&[0x90, 64, 90]);
    let light = |held, last, played| vec![HeldNotes { bus, held, last, played }];
    assert_eq!(s.e.held_notes(), light(2, 52, 2));
    s.play(&[0x80, 60, 0]);
    s.play(&[0x80, 64, 0]);
    assert_eq!(s.e.held_notes(), light(0, 52, 2));
}

#[test]
fn an_instrument_without_routes_runs_until_a_scene_says_where_it_belongs() {
    let mut s = Stage::new();
    let bus = s.e.add_bus(&bus_at("Synth", 1, 8)).unwrap();
    let (parts, heard) = synth();
    s.e.insert_effect(&BusRef::Id(bus), 0, None, parts).unwrap();
    s.run(1);
    assert_eq!(s.e.rack_state(bus), Some(RackState::Active));
    s.play(&[0x90, 60, 90]);
    assert_eq!(take(&heard), [[0x90, 60, 90]]);
    s.play(&[0x80, 60, 0]);
    // A scene that has it connected; then one that takes its route away.
    s.e.add_bus(&bus_at("Out", 1, 12)).unwrap();
    route(&mut s.e, 8, 12);
    save_full(&mut s.e, "with", 0);
    s.ok(Command::RemovePoint { input: 8, output: 12 });
    save_full(&mut s.e, "without", 0);
    s.recall("without");
    s.run(1);
    assert_ne!(s.e.rack_state(bus), Some(RackState::Active), "it belongs to the other scene");
    s.recall("with");
    s.run(1);
    assert_eq!(s.e.rack_state(bus), Some(RackState::Active));
    // An effect without routes is out of the mix, as ever.
    let plain = s.e.add_bus(&bus_at("Verb", 1, 10)).unwrap();
    s.e.insert_effect(&BusRef::Id(plain), 0, None, (fake(), halves())).unwrap();
    s.run(1);
    assert_ne!(s.e.rack_state(plain), Some(RackState::Active));
}

#[test]
fn panic_lets_go_of_everything_and_leaves_the_routes() {
    let mut s = Stage::new();
    let ((_, one), (_, two)) = (s.instrument("One", 8), s.instrument("Two", 10));
    s.play(&[0xB0, 64, 127]);
    s.play(&[0x92, 60, 90]);
    let routes = s.e.handle(&Command::ListPoints);
    take(&one);
    take(&two);
    s.ok(Command::Panic);
    for heard in [one, two] {
        let heard = take(&heard);
        for m in [[0x82, 60, 0], [0xB0, 64, 0], [0xB0, 123, 0], [0xB2, 123, 0], [0xB2, 120, 0]] {
            assert!(heard.contains(&m), "{m:x?} in {heard:x?}");
        }
    }
    assert_eq!(s.e.handle(&Command::ListPoints), routes);
    assert!(s.e.held_notes().iter().all(|n| n.held == 0));
    assert!(!Command::Panic.is_mutation(), "nothing of it is saved");
}

#[test]
fn a_note_off_is_not_lost_when_the_audio_side_is_behind() {
    let mut s = Stage::new();
    let (_, heard) = s.instrument("Synth", 8);
    let send = |s: &mut Stage, bytes: &[u8]| {
        s.e.midi_event(&MidiEvent { device: "Keys".into(), bytes: bytes.to_vec() });
    };
    send(&mut s, &[0x90, 60, 90]);
    send(&mut s, &[0xB0, 64, 127]);
    for i in 0..4000u32 {
        send(&mut s, &[0xE0, (i % 128) as u8, 70]); // nobody takes these out
    }
    send(&mut s, &[0x80, 60, 0]);
    send(&mut s, &[0xB0, 64, 0]);
    s.run(8);
    let heard = take(&heard);
    assert!(heard.ends_with(&[[0x80, 60, 0], [0xB0, 64, 0]]), "{:x?}", &heard[heard.len() - 3..]);
}

fn list(name: &str, trigger: Trigger) -> ActionList {
    ActionList { name: name.into(), trigger, actions: vec![Action::RouteGain { input: 0, output: 1, gain_db: -20.0 }] }
}

fn on(on: MidiTriggerOn) -> Trigger {
    Trigger::Midi(MidiTrigger { device: Some("Pads".into()), channel: Some(10), on })
}

fn points(e: &mut Engine) -> Vec<confluence_api::PointState> {
    let Response::Points(p) = e.handle(&Command::ListPoints) else { panic!() };
    p
}

/// Whether the list ran since the last look: it turns a route down.
fn ran(s: &mut Stage) -> bool {
    s.e.advance_actions(Instant::now());
    let ran = points(&mut s.e).iter().any(|p| (p.input, p.output, p.gain_db) == (0, 1, -20.0));
    route(&mut s.e, 0, 1);
    ran
}

#[test]
fn a_pad_a_pedal_or_a_program_starts_a_list_and_is_not_played() {
    let mut s = Stage::new();
    let (_, heard) = s.instrument("Synth", 8);
    route(&mut s.e, 0, 1);
    let runs = |s: &mut Stage, bytes: &[u8]| {
        s.from("Pads", bytes);
        ran(s)
    };
    s.ok(Command::PutActionList { list: list("L", on(MidiTriggerOn::Note(36))) });
    assert!(runs(&mut s, &[0x99, 36, 100]));
    assert!(!runs(&mut s, &[0x89, 36, 0]));
    assert!(!runs(&mut s, &[0x99, 36, 0]), "a note-on of 0 is a note-off");
    assert!(take(&heard).is_empty(), "it is not played");
    assert!(!runs(&mut s, &[0x99, 37, 100]), "another pad");
    assert!(!runs(&mut s, &[0x90, 36, 100]), "another channel");
    s.from("Keys", &[0x99, 36, 100]);
    assert!(!ran(&mut s), "another device");
    assert_eq!(take(&heard).len(), 3, "those are played");

    s.ok(Command::PutActionList { list: list("L", on(MidiTriggerOn::Control(20))) });
    assert!(!runs(&mut s, &[0xB9, 20, 63]));
    assert!(runs(&mut s, &[0xB9, 20, 64]));
    assert!(!runs(&mut s, &[0xB9, 20, 127]), "it is up already");
    assert!(!runs(&mut s, &[0xB9, 20, 0]));
    assert!(runs(&mut s, &[0xB9, 20, 127]));

    s.ok(Command::PutActionList { list: list("L", on(MidiTriggerOn::Program(3))) });
    assert!(runs(&mut s, &[0xC9, 3]));
    assert!(!runs(&mut s, &[0xC9, 4]));
    assert_eq!(take(&heard), [[0xC9, 4, 0]]);
}

#[test]
fn a_pad_recalls_a_scene() {
    let mut s = Stage::new();
    route(&mut s.e, 0, 1);
    s.e.save_scene("Verse", 0).unwrap();
    s.mute(0, 1, true);
    let mut l = list("L", on(MidiTriggerOn::Note(36)));
    l.actions = vec![Action::RecallScene { name: "Verse".into() }];
    s.ok(Command::PutActionList { list: l });
    s.from("Pads", &[0x99, 36, 100]);
    s.e.advance_actions(Instant::now());
    assert_eq!(s.e.current_scene(), Some("Verse"));
}

#[test]
fn a_list_learns_its_trigger_from_the_next_pad() {
    let mut s = Stage::new();
    let (_, heard) = s.instrument("Synth", 8);
    route(&mut s.e, 0, 1);
    s.ok(Command::PutActionList { list: list("L", Trigger::Marker("none".into())) });
    let missing = s.e.handle(&Command::LearnTrigger { list: Some("None such".into()) });
    assert!(matches!(missing, Response::Error(_)));
    s.ok(Command::LearnTrigger { list: Some("L".into()) });
    assert_eq!(s.e.playing().learning.as_deref(), Some("L"));
    assert!(s.from("Pads", &[0x89, 36, 0]).is_empty(), "a key coming up is not a trigger");
    let learned = list("L", on(MidiTriggerOn::Note(36)));
    assert_eq!(s.from("Pads", &[0x99, 36, 100]), [Command::PutActionList { list: learned }]);
    assert_eq!(s.e.playing().learning, None);
    assert!(!ran(&mut s), "it only learns");
    s.from("Pads", &[0x99, 36, 100]);
    assert!(ran(&mut s));
    assert!(take(&heard).is_empty());
    // One thing waits at a time, and it can be called off.
    s.ok(Command::LearnTrigger { list: Some("L".into()) });
    s.ok(Command::LearnMidi { input: 0, output: 1 });
    assert_eq!(s.e.playing().learning, None);
    s.ok(Command::LearnTrigger { list: Some("L".into()) });
    s.ok(Command::LearnTrigger { list: None });
    assert_eq!(s.e.playing().learning, None);
}
