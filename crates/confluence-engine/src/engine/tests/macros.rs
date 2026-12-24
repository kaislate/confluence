//! Macros, modulators, and MIDI controls on what is not a route.

use std::time::{Duration, Instant};

use confluence_api::{
    BusControls, ControlBinding, ControlTarget, EffectSource, LfoShape, Macro, MacroLink, MidiControl, ModLink,
    ModSource, Modulator, ScaleCurve,
};

use super::*;
use crate::midi::MidiEvent;

/// The limiter's drive (0 to 24 dB) and the tremolo's depth (0 to 100 %) and
/// shape (a choice, 0 to 3).
const DRIVE: u32 = 0;
const DEPTH: u32 = 1;
const SHAPE: u32 = 2;

struct Desk {
    e: Engine,
    a: AudioEngine,
    bus: u32,
    now: Instant,
}

/// A bus at channel 8 with a limiter (key 0) and a tremolo (key 1).
fn desk() -> Desk {
    let (mut e, a) = small();
    let bus = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    route(&mut e, 0, 8);
    route(&mut e, 8, 3);
    let mut d = Desk { e, a, bus, now: Instant::now() };
    d.effect("limiter");
    d.effect("tremolo");
    assert_eq!(d.param(1, SHAPE).max, 3.0);
    d
}

impl Desk {
    fn r(&self) -> BusRef {
        BusRef::Id(self.bus)
    }

    fn fx(&self, key: u32) -> BusRef {
        BusRef::IdFx(self.bus, key)
    }

    fn effect(&mut self, name: &str) {
        let source = EffectSource::Builtin { name: name.into() };
        self.ok(Command::InsertEffect { bus: self.r(), position: 9, source, key: None });
    }

    fn ok(&mut self, c: Command) {
        let r = self.e.handle(&c);
        assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
        self.a.drain_messages();
    }

    fn refused(&mut self, c: Command) {
        assert!(matches!(self.e.handle(&c), Response::Error(_)), "{c:?} must be refused");
    }

    /// What the state shows for a parameter.
    fn param(&mut self, key: u32, id: u32) -> ParamState {
        let chain = self.e.bus_chains().into_iter().find(|c| c.bus == self.bus).unwrap();
        chain.effect(key).unwrap().plugin.params.iter().find(|q| q.id == id).unwrap().clone()
    }

    fn value(&mut self, key: u32, id: u32) -> f64 {
        self.param(key, id).value
    }

    fn set(&mut self, key: u32, param: u32, value: f64) {
        self.ok(Command::SetParam { bus: self.fx(key), param, value });
    }

    fn controls(&self) -> BusControls {
        self.e.bus_controls().into_iter().find(|c| c.bus == self.bus).unwrap_or(BusControls::new(self.bus))
    }

    fn turn(&mut self, index: u8, value: f32) {
        self.ok(Command::SetMacro { bus: self.r(), index, value });
    }

    fn link(&mut self, index: u8, links: &[MacroLink]) {
        self.ok(Command::EditMacro { bus: self.r(), index, name: None, links: links.to_vec() });
    }

    fn modulate(&mut self, index: u8, source: ModSource, links: &[ModLink]) {
        let to = Some(Modulator { on: true, source, links: links.to_vec() });
        self.ok(Command::PutModulator { bus: self.r(), index, to });
    }

    /// The modulators `ms` later.
    fn later(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        self.e.advance_modulators(self.now);
    }

    /// Where the modulators have a parameter.
    fn moved(&self, key: u32, param: u32) -> Option<f64> {
        let all = self.e.modulated_params();
        all.iter().find(|m| (m.bus, m.key, m.param) == (self.bus, key, param)).map(|m| m.value)
    }

    fn cc(&mut self, cc: u8, value: u8) -> Vec<Command> {
        self.e.midi_event(&MidiEvent { device: "Pad".into(), bytes: vec![0xB0, cc, value] })
    }

    fn bind(&mut self, cc: u8, target: ControlTarget) {
        self.ok(Command::SetControlBinding { binding: ControlBinding { control: control(cc), target } });
    }

    /// Everything about the bus, as the journal keeps it.
    fn records(&mut self) -> Vec<Command> {
        let mut out = self.e.plugin_commands();
        out.extend(self.e.scene_commands());
        out.extend(self.e.macro_commands());
        out.extend(self.e.midi_commands());
        out.extend(self.e.control_commands());
        out
    }
}

fn control(cc: u8) -> MidiControl {
    MidiControl { device: "Pad".into(), channel: 1, cc }
}

fn link(key: u32, param: u32, from: f32, to: f32) -> MacroLink {
    MacroLink { key, param, from, to }
}

fn to(key: u32, param: u32, depth: f32) -> ModLink {
    ModLink { key, param, depth }
}

/// A square LFO that starts high and stays there for the test.
fn high() -> ModSource {
    ModSource::Lfo { shape: LfoShape::Square, rate_hz: 0.01, phase: 0.0 }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn a_macro_moves_what_is_linked_to_it_within_its_ends() {
    let mut d = desk();
    d.set(0, DRIVE, 6.0);
    d.link(2, &[link(0, DRIVE, 0.25, 0.75), link(1, DEPTH, 1.0, 0.0), link(1, SHAPE, 0.0, 1.0)]);
    assert_eq!(d.value(0, DRIVE), 6.0, "linking moves nothing");
    d.turn(2, 0.5);
    assert_eq!((d.value(0, DRIVE), d.value(1, DEPTH), d.value(1, SHAPE)), (12.0, 50.0, 2.0));
    d.turn(2, 1.0);
    assert_eq!((d.value(0, DRIVE), d.value(1, DEPTH), d.value(1, SHAPE)), (18.0, 0.0, 3.0));
    d.turn(2, 7.0);
    assert_eq!(d.controls().macros[2].value, 1.0, "clamped");
    // A knob turned by hand moves that parameter only.
    d.set(0, DRIVE, 1.0);
    assert_eq!((d.controls().macros[2].value, d.value(1, DEPTH)), (1.0, 0.0));
}

#[test]
fn a_parameter_has_one_macro_and_bad_macros_are_refused() {
    let mut d = desk();
    let l = link(0, DRIVE, 0.0, 1.0);
    d.link(0, &[l, link(1, DEPTH, 0.0, 1.0)]);
    d.link(1, &[l]);
    let c = d.controls();
    assert_eq!((c.macros[0].links.len(), c.macros[1].links.len()), (1, 1), "the later link takes it");
    // Links to what is not there are left out: an effect, a parameter, a reading.
    let reading = d.e.bus_chains()[0].effects[0].plugin.params.iter().find(|q| q.read_only).map(|q| q.id);
    d.link(3, &[link(9, 0, 0.0, 1.0), link(0, 999, 0.0, 1.0), link(0, reading.unwrap_or(998), 0.0, 1.0)]);
    assert!(d.controls().macros[3].links.is_empty());

    let bus = d.r();
    d.refused(Command::SetMacro { bus, index: 8, value: 0.0 });
    d.refused(Command::SetMacro { bus, index: 0, value: f32::NAN });
    d.refused(Command::SetMacro { bus: BusRef::Id(999), index: 0, value: 0.0 });
    d.refused(Command::EditMacro { bus, index: 0, name: None, links: vec![l, l] });
    d.refused(Command::PutMacro { bus, index: 0, to: Macro { value: 2.0, ..Macro::default() } });
    d.refused(Command::PutModulator { bus, index: 4, to: None });
    let bad = ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 0.0, phase: 0.0 };
    d.refused(Command::PutModulator { bus, index: 0, to: Some(Modulator { on: true, source: bad, links: vec![] }) });

    let name = |n: &str| Command::EditMacro { bus, index: 5, name: Some(n.into()), links: vec![] };
    d.ok(name("  Air\n "));
    assert_eq!(d.controls().macros[5].name.as_deref(), Some("Air"));
    d.ok(name(" "));
    assert_eq!(d.controls().macros[5].name, None);
}

#[test]
fn links_and_bindings_go_with_their_effect_and_their_bus() {
    let mut d = desk();
    let param = |d: &Desk, key| ControlTarget::Param { effect: d.fx(key), param: DRIVE };
    let fill = |d: &mut Desk| {
        d.link(0, &[link(0, DRIVE, 0.0, 1.0), link(1, DEPTH, 0.0, 1.0)]);
        d.modulate(0, high(), &[to(0, DRIVE, 0.5), to(1, DEPTH, 0.5)]);
        let targets = [param(d, 0), param(d, 1), ControlTarget::Bypass { effect: d.fx(0) }];
        for (i, t) in targets.into_iter().chain([ControlTarget::Macro { bus: d.r(), index: 0 }]).enumerate() {
            d.bind(i as u8, t);
        }
        d.later(10);
    };
    fill(&mut d);
    let left = |d: &Desk| {
        let c = d.controls();
        let keys = |links: &[ModLink]| links.iter().map(|l| l.key).collect::<Vec<_>>();
        let m = c.modulators[0].as_ref().map(|m| keys(&m.links)).unwrap_or_default();
        (c.macros[0].links.iter().map(|l| l.key).collect::<Vec<_>>(), m, d.e.control_bindings().len())
    };
    assert_eq!(left(&d), (vec![0, 1], vec![0, 1], 4));
    // A copy brings no links along.
    d.ok(Command::CopyEffect { from: d.fx(0), to: d.r(), position: 9 });
    assert_eq!(left(&d), (vec![0, 1], vec![0, 1], 4));
    // Another effect in its place has its key, not its links.
    d.ok(Command::LearnControl { target: Some(param(&d, 0)) });
    d.ok(Command::LoadBuiltin { bus: d.fx(0), name: "limiter".into() });
    assert_eq!(left(&d), (vec![1], vec![1], 2));
    assert_eq!(d.e.control_learning(), None);
    d.later(10);
    assert_eq!((d.value(0, DRIVE), d.moved(0, DRIVE)), (0.0, None));
    d.ok(Command::UnloadPlugin { bus: d.fx(1) });
    assert_eq!(left(&d), (vec![], vec![], 1), "the macro is still there, and its control");
    d.ok(Command::RemoveSlot { id: d.bus });
    assert!(d.e.bus_controls().is_empty() && d.e.control_bindings().is_empty());
    assert!(d.e.macro_commands().is_empty() && d.e.modulated_params().is_empty());
}

#[test]
fn a_modulator_moves_around_the_users_value_and_leaves_it_alone() {
    let mut d = desk();
    d.set(0, DRIVE, 6.0);
    d.set(1, DEPTH, 30.0);
    d.ok(Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
    let before = (d.e.plugin_commands(), d.e.bus_chains(), d.e.scene("Verse").cloned());
    d.modulate(0, high(), &[to(0, DRIVE, 0.25), to(1, SHAPE, 1.0)]);
    d.modulate(1, high(), &[to(0, DRIVE, 0.125)]);
    d.later(10);
    assert_eq!(d.moved(0, DRIVE), Some(15.0), "6 + (0.25 + 0.125) x 24");
    assert_eq!(d.moved(1, SHAPE), Some(3.0));
    d.ok(Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
    assert_eq!((d.e.plugin_commands(), d.e.bus_chains(), d.e.scene("Verse").cloned()), before);
    assert!(d.e.take_edited_values(d.now).is_empty(), "nothing to save");
    // The user moves it meanwhile: it moves around the new value, within its range.
    d.set(0, DRIVE, 20.0);
    d.later(10);
    assert_eq!((d.value(0, DRIVE), d.moved(0, DRIVE)), (20.0, Some(24.0)));
    // Off, unlinked or gone: its own value again.
    let to_off = |on, links| Some(Modulator { on, source: high(), links });
    d.ok(Command::PutModulator { bus: d.r(), index: 1, to: None });
    d.ok(Command::PutModulator { bus: d.r(), index: 0, to: to_off(false, vec![to(0, DRIVE, -0.5)]) });
    d.later(10);
    assert!(d.e.modulated_params().is_empty());
    d.ok(Command::PutModulator { bus: d.r(), index: 0, to: to_off(true, vec![to(0, DRIVE, -0.5)]) });
    d.later(10);
    assert_eq!(d.value(0, DRIVE), 20.0);
    assert!((d.moved(0, DRIVE).unwrap() - 8.0).abs() < 1e-5);
    d.modulate(0, high(), &[]);
    d.later(10);
    assert_eq!((d.value(0, DRIVE), d.moved(0, DRIVE)), (20.0, None));
}

/// What the audio side hears: the modulated value, then the user's exactly.
#[test]
fn modulation_reaches_the_sound_and_ends_without_a_trace() {
    // An effect that is a plain gain, as its parameter says.
    struct Knob {
        own: f64,
        at: Arc<Mutex<f64>>,
        moved: bool,
    }
    impl PluginControl for Knob {
        fn info(&self) -> PluginInfo {
            fake().info()
        }
        fn latency(&self) -> u32 {
            0
        }
        fn params(&self) -> Vec<ParamState> {
            let mut p = fake().params();
            (p[0].min, p[0].max, p[0].value) = (0.0, 1.0, self.own);
            p
        }
        fn set_param(&mut self, _: u32, value: f64) -> Result<(), String> {
            self.own = value;
            if !self.moved {
                *self.at.lock().unwrap() = value;
            }
            Ok(())
        }
        fn modulate(&mut self, _: u32, value: Option<f64>) -> Result<(), String> {
            self.moved = value.is_some();
            *self.at.lock().unwrap() = value.unwrap_or(self.own);
            Ok(())
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn save_state(&mut self) -> Result<Vec<u8>, String> {
            Err("none".into())
        }
        fn load_state(&mut self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }
    struct Gain(Arc<Mutex<f64>>);
    impl Processor for Gain {
        fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
            io.passthrough();
            let g = *self.0.lock().unwrap() as f32;
            (0..io.channels()).for_each(|c| io.ret(c).iter_mut().for_each(|x| *x *= g));
            Ok(())
        }
    }
    let (mut e, mut a) = small();
    let b = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    route(&mut e, 0, 8);
    route(&mut e, 8, 3);
    let at = Arc::new(Mutex::new(0.3));
    let knob = Knob { own: 0.3, at: at.clone(), moved: false };
    e.set_plugin(b, Some((Box::new(knob), Box::new(Gain(at))))).unwrap();
    let hear = |e: &mut Engine, a: &mut AudioEngine| (0..30).map(|_| block(e, a, 1.0, 3)).last().unwrap();
    assert_eq!(hear(&mut e, &mut a), 0.3);
    let bus = BusRef::Id(b);
    let to = Some(Modulator { on: true, source: high(), links: vec![to(0, 1, 0.5)] });
    e.handle(&Command::PutModulator { bus, index: 0, to });
    assert_eq!(hear(&mut e, &mut a), 0.8);
    e.handle(&Command::PutModulator { bus, index: 0, to: None });
    assert_eq!(hear(&mut e, &mut a), 0.3);
}

#[test]
fn every_lfo_shape_swings_from_end_to_end_at_its_rate() {
    for shape in LfoShape::ALL {
        let mut d = desk();
        d.set(0, DRIVE, 12.0);
        // 1 Hz, the whole range.
        d.modulate(0, ModSource::Lfo { shape, rate_hz: 1.0, phase: 0.0 }, &[to(0, DRIVE, 0.5)]);
        d.later(0);
        let mut seen = Vec::new();
        for _ in 0..450 {
            d.later(5);
            seen.push(d.moved(0, DRIVE).unwrap());
        }
        let (low, high) = seen.iter().fold((24.0f64, 0.0f64), |(l, h), v| (l.min(*v), h.max(*v)));
        if shape == LfoShape::RandomHold {
            let steps = seen.windows(2).filter(|w| w[0] != w[1]).count();
            assert_eq!(steps, 2, "a new level each cycle, held in between");
            continue;
        }
        assert!(low < 0.3 && high > 23.7, "{shape:?}: {low} to {high}");
        // A cycle later it is where it was.
        assert!((20..180).all(|i| near(seen[i], seen[i + 200])), "{shape:?} repeats every second");
        if matches!(shape, LfoShape::Sine | LfoShape::Triangle) {
            assert!(seen[0] > 12.0 && seen[0] < 13.0, "starts at the middle, going up");
        }
    }
}

#[test]
fn two_lfos_of_one_rate_go_together_and_a_phase_sets_them_apart() {
    let mut d = desk();
    let lfo = |phase| ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 3.0, phase };
    d.set(0, DRIVE, 12.0);
    d.set(1, DEPTH, 50.0);
    d.later(0);
    d.modulate(0, lfo(0.0), &[to(0, DRIVE, 0.5)]);
    d.later(130);
    d.modulate(1, lfo(0.0), &[to(1, DEPTH, 0.5)]);
    d.later(70);
    let place = |d: &Desk| (d.moved(0, DRIVE).unwrap() / 24.0, d.moved(1, DEPTH).unwrap() / 100.0);
    let (a, b) = place(&d);
    assert!(near(a, b), "{a} and {b}");
    d.modulate(1, lfo(0.5), &[to(1, DEPTH, 0.5)]);
    d.later(0);
    let (a, b) = place(&d);
    assert!(near(a, 1.0 - b), "half a cycle apart: {a} and {b}");
}

#[test]
fn a_sequencer_goes_through_its_steps_and_glides_if_told_to() {
    let mut d = desk();
    let steps = |smoothing| ModSource::Steps { steps: vec![0.0, 1.0, 0.5], rate_hz: 10.0, smoothing };
    let run = |d: &mut Desk| {
        // In the middle of each step, then at a quarter of the second.
        let mut at = |ms| {
            d.later(ms);
            d.moved(0, DRIVE).unwrap()
        };
        (at(50), at(75), at(25), at(100), at(100))
    };
    d.later(0);
    d.modulate(0, steps(0.0), &[to(0, DRIVE, 1.0)]);
    let (a, quarter, b, c, again) = run(&mut d);
    assert_eq!((a, quarter, b, c, again), (0.0, 24.0, 24.0, 12.0, 0.0));
    let mut d = desk();
    d.later(0);
    d.modulate(0, steps(0.5), &[to(0, DRIVE, 1.0)]);
    let (a, quarter, b, ..) = run(&mut d);
    assert!(near(a, 0.0) && near(quarter, 12.0) && near(b, 24.0), "{a} {quarter} {b}");
}

#[test]
fn an_envelope_follower_follows_what_the_bus_receives() {
    let mut d = desk();
    let source = ModSource::Envelope { attack_ms: 1.0, release_ms: 100.0, sensitivity_db: 0.0 };
    d.modulate(0, source.clone(), &[to(0, DRIVE, 1.0)]);
    let hear = |d: &mut Desk, x: f32, blocks: usize| {
        for _ in 0..blocks {
            d.a.inputs_mut().channel_mut(0).fill(x);
            d.a.process_block(0.0);
            d.later(10);
        }
        d.moved(0, DRIVE).unwrap()
    };
    d.e.tick();
    d.now = Instant::now();
    assert!(hear(&mut d, 0.0, 5) < 0.01);
    let loud = hear(&mut d, 0.5, 30);
    assert!((loud - 12.0).abs() < 0.1, "half of full scale: {loud}");
    let falling = hear(&mut d, 0.0, 6);
    assert!(falling > 3.0 && falling < 9.0, "it lets go slowly: {falling}");
    assert!(hear(&mut d, 0.0, 100) < 0.05);
    let ModSource::Envelope { attack_ms, release_ms, .. } = source else { panic!() };
    d.modulate(0, ModSource::Envelope { attack_ms, release_ms, sensitivity_db: 6.0 }, &[to(0, DRIVE, 1.0)]);
    let loud = hear(&mut d, 0.25, 30);
    assert!((loud - 12.0).abs() < 0.1, "a quarter, turned up by 6 dB: {loud}");
    // Blocks longer than a tick leave ticks without one: the level is held, not dropped.
    d.later(10);
    assert!((d.moved(0, DRIVE).unwrap() - loud).abs() < 0.1);
    (0..40).for_each(|_| d.later(50));
    assert!(d.moved(0, DRIVE).unwrap() < 0.05, "a clock that stopped is silence");
}

#[test]
fn a_recall_turns_the_macros_to_match_and_a_morph_yields_to_a_macro() {
    let mut d = desk();
    d.link(0, &[link(0, DRIVE, 0.5, 1.0), link(1, DEPTH, 1.0, 0.0)]);
    d.link(1, &[link(1, SHAPE, 0.0, 1.0)]);
    d.turn(0, 0.25);
    d.ok(Command::SaveScene { name: "Quiet".into(), morph_ms: 0 });
    d.turn(0, 1.0);
    d.turn(1, 0.7); // shape 2.1, so 2
    d.ok(Command::SaveScene { name: "Loud".into(), morph_ms: 1_000 });
    d.ok(Command::RecallScene { name: "Quiet".into() });
    assert!((d.controls().macros[0].value - 0.25).abs() < 1e-3);
    assert_eq!(d.controls().macros[1].value, 0.0);
    d.turn(1, 0.6); // also shape 2
    d.ok(Command::RecallScene { name: "Loud".into() });
    assert!((d.controls().macros[0].value - 1.0).abs() < 1e-3, "at once: where the morph is going");
    assert_eq!(d.controls().macros[1].value, 0.6, "it agrees with the scene already");
    // Turning it mid-morph takes its parameters out of the morph.
    d.turn(0, 0.5);
    d.e.advance_morph(Instant::now() + Duration::from_secs(5));
    assert_eq!((d.value(0, DRIVE), d.value(1, DEPTH)), (18.0, 50.0));
    // Links that disagree: the first decides. No link in the scene: it stays.
    d.set(1, DEPTH, 100.0);
    d.ok(Command::SaveScene { name: "Mixed".into(), morph_ms: 0 });
    d.turn(0, 0.1);
    d.ok(Command::RecallScene { name: "Mixed".into() });
    assert!((d.controls().macros[0].value - 0.5).abs() < 1e-3);
}

#[test]
fn the_journal_brings_all_of_it_back() {
    let mut d = desk();
    d.ok(Command::EditMacro {
        bus: d.r(),
        index: 7,
        name: Some("Air".into()),
        links: vec![link(1, DEPTH, 0.2, 0.9), link(0, DRIVE, 1.0, 0.0)],
    });
    d.turn(7, 0.3);
    d.set(0, DRIVE, 3.0); // moved off its macro: that is kept too
    d.modulate(3, high(), &[to(1, DEPTH, 0.1)]);
    d.later(10);
    d.bind(1, ControlTarget::Macro { bus: d.r(), index: 7 });
    d.bind(2, ControlTarget::Param { effect: d.fx(1), param: DEPTH });
    d.bind(3, ControlTarget::Bypass { effect: d.fx(0) });
    let records = d.records();
    let named = |c: &Command| match c {
        Command::PutMacro { bus, .. } | Command::PutModulator { bus, .. } => *bus == BusRef::At(8),
        Command::SetControlBinding { binding } => binding.target.place().bus() == BusRef::At(8),
        _ => true,
    };
    assert!(records.iter().all(named), "by send column: {records:?}");
    // Another run gives the bus another id.
    let (mut e, a) = small();
    e.add_bus(&bus_at("Other", 1, 12)).unwrap();
    let bus = e.add_bus(&bus_at("FX", 1, 8)).unwrap();
    assert_ne!(bus, d.bus);
    let mut back = Desk { e, a, bus, now: Instant::now() };
    records.iter().for_each(|c| back.ok(c.clone()));
    assert_eq!(back.records(), records);
    assert_eq!(BusControls { bus: d.bus, ..back.controls() }, d.controls());
    assert_eq!((back.value(0, DRIVE), back.value(1, DEPTH)), (3.0, d.value(1, DEPTH)));
    let targets: Vec<_> = back.e.control_bindings().iter().map(|b| b.target).collect();
    assert_eq!(targets[1], ControlTarget::Param { effect: BusRef::IdFx(bus, 1), param: DEPTH });
    back.later(10);
    assert!(back.moved(1, DEPTH).is_some());
}

#[test]
fn what_an_effect_that_did_not_load_had_is_kept() {
    let mut d = desk();
    d.link(0, &[link(0, DRIVE, 0.0, 1.0)]);
    d.modulate(0, high(), &[to(0, DRIVE, 0.5)]);
    d.bind(1, ControlTarget::Param { effect: d.fx(0), param: DRIVE });
    let tail: Vec<Command> = [d.e.macro_commands(), d.e.control_commands()].concat();
    d.e.set_failed_effect(&d.fx(0), fake().info(), "gone".into()).unwrap();
    assert!(d.e.control_bindings().is_empty(), "another effect took its place");
    tail.iter().for_each(|c| d.ok(c.clone()));
    d.turn(0, 0.5);
    d.later(10);
    assert!(d.cc(1, 64).is_empty());
    assert_eq!([d.e.macro_commands().len(), d.e.control_commands().len()], [2, 1]);
    assert!(d.e.modulated_params().is_empty() && d.e.midi_feedback().is_empty());
}

#[test]
fn a_bus_that_moves_keeps_its_macros_and_controls() {
    let mut d = desk();
    d.link(0, &[link(0, DRIVE, 0.0, 1.0)]);
    d.bind(1, ControlTarget::Macro { bus: d.r(), index: 0 });
    let slot = d.e.slots.iter_mut().find(|s| s.state.id == d.bus).unwrap();
    slot.state.first_output = 12;
    d.e.remap_channels(&ChannelMove { inputs: None, outputs: Some((8, 12, 1)) });
    assert!(matches!(d.e.macro_commands()[0], Command::PutMacro { bus: BusRef::At(12), .. }));
    assert_eq!(d.cc(1, 127), [Command::SetMacro { bus: BusRef::At(12), index: 0, value: 1.0 }]);
    assert_eq!(d.value(0, DRIVE), 24.0);
}

#[test]
fn a_learned_control_moves_a_parameter_a_macro_and_a_bypass() {
    let mut d = desk();
    let learn = |d: &mut Desk, target, cc| {
        d.ok(Command::LearnControl { target: Some(target) });
        assert_eq!(d.e.control_learning(), Some(target));
        let journal = d.cc(cc, 1);
        assert_eq!(d.e.control_learning(), None);
        journal
    };
    // Named without a key: the first effect, by its key from now on.
    d.ok(Command::LearnControl { target: Some(ControlTarget::Param { effect: d.r(), param: DRIVE }) });
    assert_eq!(d.e.control_learning(), Some(ControlTarget::Param { effect: d.fx(0), param: DRIVE }));
    let param = ControlTarget::Param { effect: BusRef::AtFx(8, 0), param: DRIVE };
    let binding = ControlBinding { control: control(1), target: param };
    assert_eq!(d.cc(1, 1), [Command::SetControlBinding { binding }]);
    let macro_ = ControlTarget::Macro { bus: d.r(), index: 0 };
    learn(&mut d, macro_, 2);
    let bypass = ControlTarget::Bypass { effect: d.fx(1) };
    learn(&mut d, bypass, 3);
    assert_eq!(d.value(0, DRIVE), 0.0, "the control that binds moves nothing yet");

    assert_eq!(d.cc(1, 127), [Command::SetParam { bus: BusRef::At(8), param: DRIVE, value: 24.0 }]);
    assert!(d.cc(1, 127).is_empty(), "there already");
    d.link(0, &[link(1, DEPTH, 0.0, 1.0)]);
    d.cc(2, 127);
    assert_eq!((d.controls().macros[0].value, d.value(1, DEPTH)), (1.0, 100.0));
    let bypassed = |d: &mut Desk| d.e.bus_chains()[0].effects[1].bypassed;
    let on = Command::SetEffectBypass { bus: BusRef::AtFx(8, 1), bypass: true };
    assert!(d.cc(3, 63).is_empty() && !bypassed(&mut d));
    assert_eq!((d.cc(3, 64), bypassed(&mut d)), (vec![on], true));
    assert!(d.cc(3, 100).is_empty());
    d.cc(3, 63);
    assert!(!bypassed(&mut d));
    // The control's curve shapes its travel, but not where a switch turns.
    for cc in [1, 3] {
        d.e.set_midi_curve(control(cc), ScaleCurve::Exponential);
    }
    d.cc(1, 64);
    assert!((d.value(0, DRIVE) - 24.0 * (64.0f64 / 127.0).powi(2)).abs() < 1e-3);
    d.cc(3, 64);
    assert!(bypassed(&mut d));

    d.ok(Command::RemoveControlBinding { control: control(1) });
    assert!(d.cc(1, 0).is_empty());
    d.refused(Command::RemoveControlBinding { control: control(1) });
}

#[test]
fn one_thing_learns_at_a_time_and_a_control_moves_one_thing() {
    let mut d = desk();
    let pad = confluence_api::SoundPad { id: 1, name: "Horn".into(), ..Default::default() };
    d.e.handle(&Command::PutSoundPad { pad: Box::new(pad) });
    let pad = d.e.soundboard.pads().first().map(|p| p.id);
    let target = ControlTarget::Param { effect: d.fx(0), param: DRIVE };
    let route = Command::LearnMidi { input: 0, output: 8 };
    d.ok(route.clone());
    d.ok(Command::LearnControl { target: Some(target) });
    assert_eq!(d.e.midi_learning(), None);
    d.ok(route.clone());
    assert_eq!((d.e.midi_learning(), d.e.control_learning()), (Some((0, 8)), None));
    if let Some(id) = pad {
        let sounds = |d: &Desk| d.e.soundboard.learning();
        d.ok(Command::LearnSoundMidi { id });
        assert_eq!((d.e.midi_learning(), sounds(&d)), (None, Some(id)));
        d.ok(Command::LearnControl { target: Some(target) });
        assert_eq!(sounds(&d), None);
        d.ok(Command::LearnSoundMidi { id });
        assert_eq!(d.e.control_learning(), None);
        d.ok(Command::CancelSoundMidiLearn);
    }
    d.ok(Command::LearnControl { target: Some(target) });
    d.ok(Command::LearnControl { target: None });
    assert_eq!(d.e.control_learning(), None);
    d.refused(Command::LearnControl { target: Some(ControlTarget::Bypass { effect: d.fx(9) }) });

    // The same control: from a route to a parameter and back.
    d.ok(route);
    d.cc(5, 1);
    assert_eq!(d.e.midi_bindings().len(), 1);
    d.bind(5, target);
    assert_eq!((d.e.midi_bindings().len(), d.e.control_bindings().len()), (0, 1));
    let binding = confluence_api::MidiBinding { device: "Pad".into(), channel: 1, cc: 5, input: 0, output: 8 };
    d.ok(Command::SetMidiBinding { binding });
    assert_eq!((d.e.midi_bindings().len(), d.e.control_bindings().len()), (1, 0));

    let bad = |device: &str, channel, cc| Command::SetControlBinding {
        binding: ControlBinding { control: MidiControl { device: device.into(), channel, cc }, target },
    };
    for c in [bad("", 1, 1), bad("Pad", 0, 1), bad("Pad", 17, 1), bad("Pad", 1, 128)] {
        d.refused(c);
    }
    let nowhere = ControlTarget::Param { effect: d.fx(0), param: 999 };
    d.refused(Command::SetControlBinding { binding: ControlBinding { control: control(1), target: nowhere } });
}

#[test]
fn a_control_is_shown_where_things_are_but_not_its_own_move() {
    let mut d = desk();
    d.bind(1, ControlTarget::Param { effect: d.fx(0), param: DRIVE });
    d.bind(2, ControlTarget::Macro { bus: d.r(), index: 0 });
    d.bind(3, ControlTarget::Bypass { effect: d.fx(0) });
    d.bind(4, ControlTarget::Param { effect: d.fx(1), param: SHAPE });
    d.link(0, &[link(0, DRIVE, 0.0, 1.0)]);
    let shown = |d: &mut Desk| d.e.midi_feedback().into_iter().map(|(_, b)| (b[1], b[2])).collect::<Vec<_>>();
    assert_eq!(shown(&mut d), [(1, 0), (2, 0), (3, 0), (4, 0)], "brought in line");
    assert!(shown(&mut d).is_empty());
    for (cc, v) in [(1, 77), (3, 90), (4, 50)] {
        d.cc(cc, v);
        assert!(shown(&mut d).is_empty(), "CC {cc} does not hear its own move");
    }
    d.cc(2, 127);
    assert_eq!(shown(&mut d), [(1, 127)], "what the macro moved is shown");
    d.set(0, DRIVE, 12.0);
    d.ok(Command::SetEffectBypass { bus: d.fx(0), bypass: false });
    assert_eq!(shown(&mut d), [(1, 64), (3, 0)]);
    // Modulation is not shown: the control stands for the user's value.
    d.modulate(0, high(), &[to(0, DRIVE, 0.5)]);
    d.later(10);
    assert!(d.moved(0, DRIVE).is_some() && shown(&mut d).is_empty());
}

#[test]
fn a_gang_and_a_rig_take_the_new_bindings_into_account() {
    use confluence_api::{WidgetGroup, WidgetKind, WidgetMember};
    let mut d = desk();
    d.bind(1, ControlTarget::Param { effect: d.fx(0), param: DRIVE });
    d.bind(2, ControlTarget::Param { effect: d.fx(1), param: DEPTH });
    let mut group = WidgetGroup::new("G", WidgetKind::Gang, WidgetMember::direct(control(1)));
    group.members.push(WidgetMember::direct(control(2)));
    d.ok(Command::SetWidgetGroup { group });
    d.cc(1, 127);
    assert_eq!((d.value(0, DRIVE), d.value(1, DEPTH)), (24.0, 100.0));
    // A rig does not hold them; recalling one leaves those it has no use for.
    let binding = confluence_api::MidiBinding { device: "Pad".into(), channel: 1, cc: 3, input: 0, output: 8 };
    d.ok(Command::SetMidiBinding { binding });
    d.ok(Command::SaveRig { name: "Main".into() });
    d.bind(3, ControlTarget::Bypass { effect: d.fx(0) });
    d.ok(Command::RecallRig { name: "Main".into() });
    assert_eq!(d.e.control_bindings().iter().map(|b| b.control.cc).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(d.e.midi_bindings().len(), 1);
}

#[test]
fn a_chain_presets_controls_follow_the_places_of_its_effects() {
    let mut d = desk();
    d.link(4, &[link(1, DEPTH, 0.0, 1.0)]);
    d.modulate(2, high(), &[to(0, DRIVE, 0.5)]);
    let saved = d.e.chain_controls(&d.r()).unwrap();
    let mut other = desk();
    other.ok(Command::UnloadPlugin { bus: other.fx(0) });
    other.effect("tremolo"); // keys 1 and 2
    other.link(0, &[link(1, DEPTH, 0.0, 1.0)]);
    let records = other.e.apply_chain_controls(&other.r(), &saved).unwrap();
    assert_eq!(records.len(), 12, "every macro and modulator is replaced");
    let c = other.controls();
    assert!(c.macros[0].links.is_empty());
    assert_eq!(c.macros[4].links, [link(2, DEPTH, 0.0, 1.0)]);
    assert_eq!(c.modulators[2].as_ref().unwrap().links, [to(1, DRIVE, 0.5)]);
}
