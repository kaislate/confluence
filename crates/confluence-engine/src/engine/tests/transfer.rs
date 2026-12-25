//! An effect goes to another bus and is the same effect there.

use confluence_api::{
    ControlBinding, ControlTarget, EffectSource, Macro, MacroLink, MidiControl, ModLink, ModSource, Modulator,
    NoteInput,
};

use super::notes::{synth, Stage};
use super::*;
use crate::midi::MidiEvent;

/// The drive of the limiter (0 to 24 dB).
const DRIVE: u32 = 0;

/// Adds a constant, and says when it is stopped.
struct Offset {
    by: f32,
    stopped: Arc<AtomicU64>,
}

impl Processor for Offset {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        io.passthrough();
        for c in 0..io.channels() {
            io.ret(c).iter_mut().for_each(|x| *x += self.by);
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.stopped.fetch_add(1, Ordering::Relaxed);
    }
}

/// A bus at 8 between input 15 and output 14 (a new bus takes the first free
/// channels, and there is no device on them here): a gain of a half (key 0), then
/// `x + 0.25` (key 1).
fn stage() -> (Stage, u32, Arc<AtomicU64>) {
    let mut s = Stage::new();
    let bus = s.e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    let stopped = Arc::new(AtomicU64::new(0));
    let offset = Box::new(Offset { by: 0.25, stopped: stopped.clone() });
    s.e.insert_effect(&BusRef::Id(bus), 0, None, (fake_latency(0), halves())).unwrap();
    s.e.insert_effect(&BusRef::Id(bus), 1, None, (fake_latency(0), offset)).unwrap();
    route(&mut s.e, 15, 8);
    route(&mut s.e, 8, 14);
    (s, bus, stopped)
}

/// What output 14 settles at with 1.0 going in.
fn heard(s: &mut Stage) -> f32 {
    for _ in 0..60 {
        s.e.tick();
        s.a.inputs_mut().channel_mut(15).fill(1.0);
        s.a.process_block(0.0);
    }
    s.a.outputs().channel(14)[0]
}

fn builtin(s: &mut Stage, bus: u32, name: &str) -> u32 {
    let source = EffectSource::Builtin { name: name.into() };
    let r = s.e.handle(&Command::InsertEffect { bus: BusRef::Id(bus), position: 9, source, key: None });
    let Response::EffectAdded { key, .. } = r else { panic!("{r:?}") };
    s.run(1);
    key
}

fn extract(s: &mut Stage, effect: BusRef, routes: &[(u32, u32)], from: &[u32], to: &[u32]) -> u32 {
    let (routes, from, to) = (routes.to_vec(), from.to_vec(), to.to_vec());
    let r = s.e.handle(&Command::ExtractEffect { effect, routes, from, to, name: "Own".into() });
    let Response::SlotsAdded(ids) = r else { panic!("{r:?}") };
    ids[0]
}

fn move_to(s: &mut Stage, effect: BusRef, to: u32, position: u32) -> u32 {
    let r = s.e.handle(&Command::MoveEffectTo { effect, to: BusRef::Id(to), position });
    let Response::EffectAdded { key, .. } = r else { panic!("{r:?}") };
    key
}

/// The keys of a bus's chain.
fn keys(s: &mut Stage, bus: u32) -> Vec<u32> {
    s.e.bus_chains().iter().filter(|c| c.bus == bus).flat_map(|c| c.effects.iter().map(|x| x.key)).collect()
}

fn param(s: &mut Stage, bus: u32, key: u32, id: u32) -> f64 {
    let chain = s.e.bus_chains().into_iter().find(|c| c.bus == bus).unwrap();
    let effect = chain.effect(key).unwrap();
    effect.plugin.params.iter().find(|q| q.id == id).unwrap().value
}

#[test]
fn an_extracted_effect_goes_on_running_on_its_own_bus_in_the_route() {
    let (mut s, bus, stopped) = stage();
    assert_eq!(heard(&mut s), 0.75);
    let own = extract(&mut s, BusRef::IdFx(bus, 1), &[(8, 14)], &[], &[]);
    assert_eq!(heard(&mut s), 0.75, "the same sound by way of two buses");
    assert_eq!((keys(&mut s, bus), keys(&mut s, own)), (vec![0], vec![0]));
    assert_eq!(stopped.load(Ordering::Relaxed), 0, "it was never stopped");
    assert!(s.e.take_returned_processors().is_empty());
    let (at, _) = s.e.bus_place(own).unwrap();
    let Response::Points(p) = s.e.handle(&Command::ListPoints) else { panic!() };
    let mut routes: Vec<_> = p.iter().map(|p| (p.input, p.output)).collect();
    routes.sort_unstable();
    let mut want = [(15, 8), (8, at), (at, 14)];
    want.sort_unstable();
    assert_eq!(routes, want);
}

#[test]
fn an_extracted_effect_may_stand_unconnected_and_its_old_bus_stays() {
    let (mut s, bus, stopped) = stage();
    let first = extract(&mut s, BusRef::IdFx(bus, 0), &[], &[], &[]);
    assert_eq!(heard(&mut s), 1.25);
    let second = extract(&mut s, BusRef::IdFx(bus, 1), &[], &[], &[]);
    assert_eq!(heard(&mut s), 1.0, "an empty bus lets through");
    assert!(keys(&mut s, bus).is_empty() && s.e.bus_place(bus).is_some());
    assert_eq!((keys(&mut s, first).len(), keys(&mut s, second).len()), (1, 1));
    assert_eq!(stopped.load(Ordering::Relaxed), 0);
}

#[test]
fn an_effect_moves_into_another_chain_at_a_place() {
    let (mut s, bus, stopped) = stage();
    let other = s.e.add_bus(&bus_at("Other", 1, 10)).unwrap();
    s.e.insert_effect(&BusRef::Id(other), 0, None, (fake_latency(0), halves())).unwrap();
    route(&mut s.e, 8, 10);
    s.ok(Command::RemovePoint { input: 8, output: 14 });
    route(&mut s.e, 10, 14);
    assert_eq!(heard(&mut s), 0.375, "(1 x 0.5 + 0.25) x 0.5");
    assert_eq!(move_to(&mut s, BusRef::IdFx(bus, 1), other, 1), 1);
    assert_eq!(heard(&mut s), 0.5, "1 x 0.5 x 0.5 + 0.25");
    assert_eq!((keys(&mut s, bus), keys(&mut s, other)), (vec![0], vec![0, 1]));
    // Back to the front of the first, then along its own chain.
    let key = move_to(&mut s, BusRef::IdFx(other, 1), bus, 0);
    assert_eq!(heard(&mut s), 0.3125, "(1 + 0.25) x 0.5 x 0.5");
    assert_eq!(keys(&mut s, bus), [key, 0]);
    assert_eq!(move_to(&mut s, BusRef::IdFx(bus, key), bus, 9), key, "on its own bus it keeps its key");
    assert_eq!(heard(&mut s), 0.375);
    assert_eq!(stopped.load(Ordering::Relaxed), 0);
}

#[test]
fn an_effect_on_its_way_does_not_leave_again_before_it_arrives() {
    let (mut s, bus, _) = stage();
    heard(&mut s);
    let own = extract(&mut s, BusRef::IdFx(bus, 1), &[], &[], &[]);
    let again = BusRef::IdFx(own, 0);
    assert!(s.e.is_arriving(&again));
    let r = s.e.handle(&Command::MoveEffectTo { effect: again, to: BusRef::Id(bus), position: 0 });
    assert!(matches!(r, Response::Error(_)));
    assert_eq!((keys(&mut s, bus), keys(&mut s, own)), (vec![0], vec![0]), "nothing changed");
    heard(&mut s);
    assert!(!s.e.is_arriving(&again));
    move_to(&mut s, again, bus, 0);
}

#[test]
fn removing_either_bus_while_an_effect_moves_gives_the_effect_back() {
    for old_goes in [true, false] {
        let (mut s, bus, stopped) = stage();
        heard(&mut s);
        let own = extract(&mut s, BusRef::IdFx(bus, 1), &[(8, 14)], &[], &[]);
        s.e.remove_slot(if old_goes { bus } else { own }).unwrap();
        s.run(60);
        s.e.tick();
        let back = s.e.take_returned_processors().len();
        // The bus's other effect comes back with the old bus; the one that
        // moved only when the place it was bound for is gone.
        assert_eq!(back, 1, "old_goes: {old_goes}");
        assert_eq!(stopped.load(Ordering::Relaxed), u64::from(!old_goes));
    }
}

#[test]
fn a_bypassed_effect_arrives_bypassed() {
    let (mut s, bus, _) = stage();
    s.ok(Command::SetEffectBypass { bus: BusRef::IdFx(bus, 1), bypass: true });
    assert_eq!(heard(&mut s), 0.5);
    let own = extract(&mut s, BusRef::IdFx(bus, 1), &[(8, 14)], &[], &[]);
    assert_eq!(heard(&mut s), 0.5);
    assert!(s.e.bus_chains().iter().find(|c| c.bus == own).unwrap().effects[0].bypassed);
    s.ok(Command::SetEffectBypass { bus: BusRef::IdFx(own, 0), bypass: false });
    assert_eq!(heard(&mut s), 0.75);
}

#[test]
fn an_effect_for_a_bus_of_another_width_is_made_again_with_its_settings() {
    let mut s = Stage::new();
    let bus = s.e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    let wide = s.e.add_bus(&bus_at("Wide", 2, 10)).unwrap();
    let key = builtin(&mut s, bus, "limiter");
    s.ok(Command::SetParam { bus: BusRef::IdFx(bus, key), param: DRIVE, value: 6.0 });
    s.ok(Command::SetEffectBypass { bus: BusRef::IdFx(bus, key), bypass: true });
    assert!(!s.e.moves_as_is(&BusRef::IdFx(bus, key), 2).unwrap());
    let key = move_to(&mut s, BusRef::IdFx(bus, key), wide, 0);
    assert_eq!(param(&mut s, wide, key, DRIVE), 6.0);
    assert!(s.e.bus_chains()[0].effects[0].bypassed);
    assert!(keys(&mut s, bus).is_empty());
    s.run(20);
    assert_eq!(s.e.take_returned_processors().len(), 1, "the old one");
}

#[test]
fn what_moves_an_effect_goes_along_with_it() {
    let mut s = Stage::new();
    let bus = s.e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    route(&mut s.e, 0, 8);
    route(&mut s.e, 8, 3);
    let (stays, goes) = (builtin(&mut s, bus, "limiter"), builtin(&mut s, bus, "limiter"));
    // A parameter has one macro.
    let link = |key, param| MacroLink { key, param, from: 0.0, to: 1.0 };
    let b = BusRef::Id(bus);
    let edit = |index, links| Command::EditMacro { bus: b, index, name: Some(format!("M{index}")), links };
    s.ok(edit(1, vec![link(goes, DRIVE)]));
    s.ok(edit(2, vec![link(stays, DRIVE), link(goes, 1)]));
    let source = ModSource::Lfo { shape: confluence_api::LfoShape::Sine, rate_hz: 1.0, phase: 0.0 };
    let modulator = Modulator { on: false, source, links: vec![ModLink { key: goes, param: DRIVE, depth: 0.5 }] };
    s.ok(Command::PutModulator { bus: b, index: 0, to: Some(modulator) });
    let control = |cc| MidiControl { device: "Keys".into(), channel: 1, cc };
    let bind = |cc, target| Command::SetControlBinding { binding: ControlBinding { control: control(cc), target } };
    let effect = BusRef::IdFx(bus, goes);
    s.ok(bind(20, ControlTarget::Param { effect, param: DRIVE }));
    s.ok(bind(21, ControlTarget::Bypass { effect }));
    s.ok(bind(22, ControlTarget::Macro { bus: b, index: 1 }));
    s.ok(Command::SetParam { bus: effect, param: DRIVE, value: 12.0 });
    save_full(&mut s.e, "Loud", 0);
    s.ok(Command::SetParam { bus: effect, param: DRIVE, value: 0.0 });

    let own = extract(&mut s, effect, &[(8, 3)], &[], &[]);
    s.run(60);
    let controls = s.e.bus_controls();
    let of = |id: u32| controls.iter().find(|c| c.bus == id).unwrap();
    assert_eq!(of(own).macros[1].links, [link(0, DRIVE)]);
    assert_eq!(of(own).macros[1].name.as_deref(), Some("M1"));
    assert_eq!(of(own).macros[2].links, [link(0, 1)]);
    assert_eq!((&of(bus).macros[1], &of(bus).macros[2].links), (&Macro::default(), &vec![link(stays, DRIVE)]));
    assert_eq!(of(own).modulators.iter().flatten().count(), 1);
    assert_eq!(of(bus).modulators.iter().flatten().count(), 0);

    let gain = |s: &mut Stage| param(s, own, 0, DRIVE);
    s.play(&[0xB0, 20, 127]);
    assert_eq!(gain(&mut s), 24.0, "its MIDI control");
    s.play(&[0xB0, 22, 0]);
    assert_eq!(gain(&mut s), 0.0, "its macro's");
    s.play(&[0xB0, 21, 127]);
    assert!(s.e.bus_chains().iter().find(|c| c.bus == own).unwrap().effects[0].bypassed);
    s.e.recall_scene_at("Loud", Instant::now(), true).unwrap();
    assert_eq!(gain(&mut s), 12.0, "its value in a scene");
}

#[test]
fn a_move_with_no_macro_free_for_it_is_refused_and_changes_nothing() {
    let mut s = Stage::new();
    let (bus, full) = (s.e.add_bus(&bus_at("A", 1, 8)).unwrap(), s.e.add_bus(&bus_at("B", 1, 10)).unwrap());
    let (key, other) = (builtin(&mut s, bus, "limiter"), builtin(&mut s, full, "equalizer"));
    let edit = |bus, index: u8, key| Command::EditMacro {
        bus: BusRef::Id(bus),
        index,
        name: None,
        links: vec![MacroLink { key, param: index.into(), from: 0.0, to: 1.0 }],
    };
    s.ok(edit(bus, 0, key));
    for i in 0..confluence_api::MACROS as u8 {
        s.ok(edit(full, i, other));
    }
    let (chains, controls) = (s.e.bus_chains(), s.e.bus_controls());
    let c = Command::MoveEffectTo { effect: BusRef::IdFx(bus, key), to: BusRef::Id(full), position: 0 };
    assert!(matches!(s.e.handle(&c), Response::Error(_)));
    assert_eq!((s.e.bus_chains(), s.e.bus_controls()), (chains, controls));
}

#[test]
fn an_instrument_takes_its_keys_along_and_leaves_none_down() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    let input = NoteInput { high: 60, transpose: 12, ..Default::default() };
    s.input(bus, input.clone());
    s.play(&[0x90, 48, 90]);
    s.play(&[0xB0, 64, 127]);
    heard.lock().unwrap().clear();
    let own = extract(&mut s, BusRef::IdFx(bus, 0), &[(8, 3)], &[], &[]);
    s.run(60);
    assert_eq!(*heard.lock().unwrap(), [[0x80, 60, 0], [0xB0, 64, 0]], "let go before it left");
    assert_eq!(s.e.note_input(own), Some(&input));
    heard.lock().unwrap().clear();
    s.play(&[0x80, 48, 0]);
    s.play(&[0x90, 50, 90]);
    assert_eq!(*heard.lock().unwrap(), [[0xB0, 64, 127], [0x90, 62, 90]], "the pedal is still down");
    assert_eq!(s.e.playing().instruments, [(own, 0)]);
}

/// The bus it leaves fades out first: what is played meanwhile is not lost.
#[test]
fn what_is_played_while_an_instrument_moves_reaches_it() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    let own = extract(&mut s, BusRef::IdFx(bus, 0), &[(8, 3)], &[], &[]);
    s.play(&[0x90, 50, 90]);
    s.play(&[0xE0, 0, 100]);
    s.play(&[0x90, 52, 90]);
    s.play(&[0x80, 50, 0]);
    assert!(heard.lock().unwrap().is_empty() && s.e.is_arriving(&BusRef::IdFx(own, 0)), "still on its way");
    s.run(60);
    assert_eq!(*heard.lock().unwrap(), [[0x90, 50, 90], [0xE0, 0, 100], [0x90, 52, 90], [0x80, 50, 0]]);
    assert_eq!(s.run(1), 0.25, "one key is down");
}

/// Far more keys than anyone plays in that time: some are left out, but none
/// that is pressed stays down.
#[test]
fn a_flood_while_an_instrument_moves_leaves_no_key_down() {
    let mut s = Stage::new();
    let (bus, heard) = s.instrument("Synth", 8);
    extract(&mut s, BusRef::IdFx(bus, 0), &[(8, 3)], &[], &[]);
    let event = |bytes: [u8; 3]| MidiEvent { device: "Keys".into(), bytes: bytes.to_vec() };
    for round in 0..4 {
        for key in 0..128 {
            s.e.midi_event(&event([0x90 | round, key, 90]));
        }
    }
    for round in 0..4 {
        for key in 0..128 {
            s.e.midi_event(&event([0x80 | round, key, 0]));
        }
    }
    s.run(60);
    assert!(heard.lock().unwrap().len() > 100);
    assert_eq!(s.run(1), 0.0);
}

#[test]
fn an_instrument_is_added_and_connected_in_one_go() {
    let mut s = Stage::new();
    let (parts, _) = synth();
    let to = [3u32];
    let id = s.e.splice(Ends { routes: &[], from: &[], to: &to }, "Synth", parts).unwrap();
    s.run(40);
    s.play(&[0x90, 60, 90]);
    assert_eq!(s.run(2), 0.25);
    assert_eq!(s.e.rack_state(id), Some(RackState::Active));
    let (at, channels) = s.e.bus_place(id).unwrap();
    assert_eq!(channels, 1);
    let Response::Points(p) = s.e.handle(&Command::ListPoints) else { panic!() };
    assert_eq!(p.iter().map(|p| (p.input, p.output)).collect::<Vec<_>>(), [(at, 3)]);
}

#[test]
fn a_transfer_that_cannot_be_made_is_refused() {
    let (mut s, bus, _) = stage();
    let before = s.e.bus_chains();
    let points = s.e.handle(&Command::ListPoints);
    let extract = |effect, routes: &[(u32, u32)]| Command::ExtractEffect {
        effect,
        routes: routes.to_vec(),
        from: Vec::new(),
        to: Vec::new(),
        name: "Own".into(),
    };
    for c in [
        extract(BusRef::IdFx(bus, 7), &[]),
        extract(BusRef::IdFx(99, 0), &[]),
        extract(BusRef::IdFx(bus, 0), &[(5, 5)]),
        Command::MoveEffectTo { effect: BusRef::IdFx(bus, 0), to: BusRef::Id(99), position: 0 },
    ] {
        assert!(matches!(s.e.handle(&c), Response::Error(_)), "{c:?}");
    }
    assert_eq!((s.e.bus_chains(), s.e.handle(&Command::ListPoints)), (before, points));
    assert_eq!(s.e.slots().len(), 1);
}
