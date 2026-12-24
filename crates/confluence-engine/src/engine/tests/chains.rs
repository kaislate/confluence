//! Chains of effects on insert buses.

use confluence_api::{BusChain, EffectSource, Scene, SceneParam};

use super::*;

/// Adds a constant: with a gain next to it, the order can be heard.
struct Offset(f32);

impl Processor for Offset {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        io.passthrough();
        for c in 0..io.channels() {
            io.ret(c).iter_mut().for_each(|x| *x += self.0);
        }
        Ok(())
    }
}

fn gain(gain: f32) -> PluginParts {
    (fake_latency(0), Box::new(Counter { gain, ..Counter::default() }))
}

fn offset(x: f32) -> PluginParts {
    (fake_latency(0), Box::new(Offset(x)))
}

fn delay(frames: usize) -> PluginParts {
    (fake_latency(frames as u32), Box::new(Delaying::new(1, frames)))
}

/// A bus at channel 8 fed by input 0 and heard on output 3, its routes settled.
fn chain_bus() -> (Engine, AudioEngine, u32) {
    let (mut e, mut a) = small();
    let b = e.add_bus(&bus_at("Chain", 1, 8)).unwrap();
    route(&mut e, 0, 8);
    route(&mut e, 8, 3);
    run(&mut e, &mut a, 30, |_| 0.0);
    (e, a, b)
}

/// Runs `blocks` with `x(frame)` on input 0; every frame of output 3.
fn run(e: &mut Engine, a: &mut AudioEngine, blocks: usize, x: impl Fn(usize) -> f32) -> Vec<f32> {
    let mut out = Vec::new();
    for b in 0..blocks {
        e.tick();
        let input = a.inputs_mut().channel_mut(0);
        input.iter_mut().enumerate().for_each(|(i, s)| *s = x(b * 64 + i));
        a.process_block(0.0);
        out.extend_from_slice(a.outputs().channel(3));
    }
    out
}

fn insert(e: &mut Engine, bus: u32, position: u32, parts: PluginParts) -> u32 {
    e.insert_effect(&BusRef::Id(bus), position, None, parts).unwrap()
}

fn builtin_effect(e: &mut Engine, bus: u32, position: u32, name: &str) -> u32 {
    let source = EffectSource::Builtin { name: name.into() };
    let r = e.handle(&Command::InsertEffect { bus: BusRef::Id(bus), position, source, key: None });
    let Response::EffectAdded { key, .. } = r else { panic!("{r:?}") };
    key
}

fn keys(e: &mut Engine) -> Vec<u32> {
    e.bus_chains().iter().flat_map(|c| c.effects.iter().map(|x| x.key)).collect()
}

/// The largest step between two neighbouring samples.
fn jump(out: &[f32]) -> f32 {
    out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

/// The most a 10 ms fade over a level of 1 moves in one frame.
const FADE_STEP: f32 = 1.0 / 480.0 + 1e-6;

#[test]
fn effects_run_in_the_order_of_the_chain() {
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, gain(0.5));
    insert(&mut e, b, 1, offset(0.5));
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert_eq!(*out.last().unwrap(), 1.0, "1 x 0.5 + 0.5");
    e.handle(&Command::MoveEffect { bus: BusRef::IdFx(b, 1), position: 0 });
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert_eq!(*out.last().unwrap(), 0.75, "(1 + 0.5) x 0.5");
}

#[test]
fn each_effect_of_a_chain_has_its_own_level() {
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, gain(0.5));
    run(&mut e, &mut a, 4, |_| 1.0);
    assert!(e.effect_levels().is_empty(), "one effect puts out what the bus does");
    insert(&mut e, b, 1, gain(0.25));
    run(&mut e, &mut a, 60, |_| 1.0);
    e.effect_levels();
    run(&mut e, &mut a, 4, |_| 1.0);
    let db: Vec<f32> = e.effect_levels().iter().map(|l| confluence_api::byte_db(l.peak)).collect();
    assert!((db[0] + 6.0).abs() < 0.4 && (db[1] + 18.1).abs() < 0.4, "{db:?}");
    assert!(e.effect_levels().iter().all(|l| l.peak == 0), "read once");
}

#[test]
fn a_move_an_insert_and_a_removal_are_faded() {
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, gain(0.5));
    insert(&mut e, b, 1, offset(0.5));
    run(&mut e, &mut a, 60, |_| 1.0);
    let changes = [
        Command::MoveEffect { bus: BusRef::IdFx(b, 0), position: 7 },
        Command::InsertEffect {
            bus: BusRef::Id(b),
            position: 1,
            source: EffectSource::Builtin { name: "limiter".into() },
            key: None,
        },
        Command::UnloadPlugin { bus: BusRef::IdFx(b, 1) },
    ];
    for c in changes {
        let r = e.handle(&c);
        assert!(!matches!(r, Response::Error(_)), "{r:?}");
        let out = run(&mut e, &mut a, 60, |_| 1.0);
        assert!(jump(&out) <= FADE_STEP, "{c:?} clicks: {}", jump(&out));
        assert!(out.contains(&0.0), "changed in silence");
        assert!(*out.last().unwrap() > 0.3, "{c:?} faded back in: {}", out.last().unwrap());
    }
    e.tick();
    assert_eq!(e.take_returned_processors().len(), 1, "the removed effect comes back");
}

#[test]
fn bypass_crossfades_and_keeps_the_time() {
    const N: usize = 37;
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, delay(N));
    insert(&mut e, b, 1, gain(0.5));
    run(&mut e, &mut a, 40, |_| 0.0);
    let bypass = |key, bypass| Command::SetEffectBypass { bus: BusRef::IdFx(b, key), bypass };
    // The gain: from half to all of it, without a step.
    assert_eq!(e.handle(&bypass(1, true)), Response::Ok);
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert!(jump(&out[N + 1..]) <= FADE_STEP, "{}", jump(&out[N + 1..]));
    assert_eq!(*out.last().unwrap(), 1.0);
    // The delay does nothing but delay, so bypassed or not must sound the
    // same at every moment of a moving signal, crossfades included.
    run(&mut e, &mut a, 40, |_| 0.0);
    let x = |n: usize| (n as f32 * 0.02).sin() * 0.5;
    let mut want = vec![0.0; N];
    want.extend((0..64 * 60).map(x));
    let mut got = Vec::new();
    for (i, on) in [(0, true), (1, false), (2, true)] {
        e.handle(&bypass(0, on));
        got.extend(run(&mut e, &mut a, 20, |n| x(n + i * 64 * 20)));
    }
    let off = got.iter().zip(&want).map(|(g, w)| (g - w).abs()).fold(0.0, f32::max);
    assert!(off < 1e-5, "off by {off}");
}

#[test]
fn a_bypassed_effect_keeps_running() {
    let (mut e, mut a, b) = chain_bus();
    let calls = Arc::new(AtomicU64::new(0));
    let p = Counter { calls: calls.clone(), gain: 0.5, ..Counter::default() };
    insert(&mut e, b, 0, (fake_latency(0), Box::new(p)));
    e.handle(&Command::SetEffectBypass { bus: BusRef::Id(b), bypass: true });
    run(&mut e, &mut a, 20, |_| 1.0);
    let before = calls.load(Ordering::Relaxed);
    let out = run(&mut e, &mut a, 5, |_| 1.0);
    assert_eq!(calls.load(Ordering::Relaxed), before + 5);
    assert_eq!(*out.last().unwrap(), 1.0, "and is not heard");
}

#[test]
fn the_bus_latency_is_the_sum_of_its_chain_and_is_compensated() {
    let (mut e, mut a) = small();
    let input = OfflineSlotSpec {
        name: "in".into(),
        device: String::new(),
        role: ClockRole::Soft,
        first_input: 0,
        inputs: 1,
        first_output: 0,
        outputs: 0,
    };
    e.add_offline_slot(&input).unwrap();
    let b = e.add_bus(&bus_at("Chain", 1, 8)).unwrap();
    insert(&mut e, b, 0, delay(5));
    insert(&mut e, b, 1, delay(7));
    insert(&mut e, b, 2, gain(1.0));
    // One bypassed: its delay stays.
    e.handle(&Command::SetEffectBypass { bus: BusRef::IdFx(b, 1), bypass: true });
    assert_eq!(e.bus_chains()[0].latency, 12);
    assert_eq!(e.delay_bank().max_frames(), 12);
    for (i, o) in [(0, 3), (0, 8), (8, 3)] {
        route(&mut e, i, o);
    }
    run(&mut e, &mut a, 60, |_| 0.0);
    let out = run(&mut e, &mut a, 2, |n| if n == 0 { 1.0 } else { 0.0 });
    let peaks: Vec<_> = out.iter().enumerate().filter(|(_, x)| x.abs() > 1e-6).collect();
    assert_eq!(peaks, [(12, &2.0)], "dry and wet arrive together");
    e.handle(&Command::UnloadPlugin { bus: BusRef::IdFx(b, 0) });
    assert_eq!(e.delay_bank().max_frames(), 7);
}

#[test]
fn a_bad_effect_silences_the_bus_until_it_is_bypassed() {
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, gain(0.5));
    let bad = Counter { fail: 1, gain: 1.0, ..Counter::default() };
    let faulty = insert(&mut e, b, 1, (fake_latency(0), Box::new(bad)));
    let info = fake().info();
    let missing = e.insert_failed_effect(&BusRef::Id(b), 2, None, info, "gone".into()).unwrap();
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert_eq!(*out.last().unwrap(), 0.0, "never the untreated signal");
    let status = |e: &mut Engine| -> Vec<PluginStatus> {
        e.bus_chains()[0].effects.iter().map(|x| x.plugin.status.clone()).collect()
    };
    let bad = [PluginStatus::Running, PluginStatus::Faulted, PluginStatus::Failed("gone".into())];
    assert_eq!(status(&mut e), bad, "each effect has its own");
    for key in [faulty, missing] {
        e.handle(&Command::SetEffectBypass { bus: BusRef::IdFx(b, key), bypass: true });
    }
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert_eq!(*out.last().unwrap(), 0.5, "the rest of the chain plays");
    e.load_effect(&BusRef::IdFx(b, faulty), gain(0.5)).unwrap();
    let out = run(&mut e, &mut a, 40, |_| 1.0);
    assert_eq!(*out.last().unwrap(), 0.25, "loaded again: running, and not bypassed");
    assert_eq!(status(&mut e)[1], PluginStatus::Running);
}

#[test]
fn a_key_stays_with_its_effect_and_plain_refs_mean_the_first() {
    let (mut e, _a, b) = chain_bus();
    for i in 0..3 {
        assert_eq!(insert(&mut e, b, i, gain(1.0)), i);
    }
    let set = |bus, value| Command::SetParam { bus, param: 1, value };
    e.handle(&Command::MoveEffect { bus: BusRef::IdFx(b, 0), position: 2 });
    assert_eq!(keys(&mut e), [1, 2, 0]);
    e.handle(&set(BusRef::AtFx(8, 0), -6.0));
    e.handle(&set(BusRef::At(8), -3.0));
    let values: Vec<f64> = e.bus_chains()[0].effects.iter().map(|x| x.plugin.params[0].value).collect();
    assert_eq!(values, [-3.0, 0.0, -6.0]);
    assert_eq!(e.bus_plugins()[0].params[0].value, -3.0, "older clients see the first effect");
    assert_eq!(e.saved_ref(&BusRef::Id(b)), Some(BusRef::AtFx(8, 1)), "saved by key once it is not the plain one");
    let gone = e.handle(&set(BusRef::IdFx(b, 9), 0.0));
    assert_eq!(gone, Response::Error(format!("insert bus {b} has no effect 9")));

    e.handle(&Command::UnloadPlugin { bus: BusRef::IdFx(b, 2) });
    assert_eq!(insert(&mut e, b, 9, gain(1.0)), 3, "a key is not given twice");
    assert_eq!(keys(&mut e), [1, 0, 3]);
    e.handle(&Command::ClearChain { bus: BusRef::Id(b) });
    assert!(e.bus_chains().is_empty() && e.bus_plugins().is_empty());
    assert_eq!(e.rack_state(b), None, "a plain sum again");
    assert_eq!(insert(&mut e, b, 0, gain(1.0)), 0);
}

#[test]
fn a_chain_holds_eight_effects_and_no_key_twice() {
    let (mut e, mut a, b) = chain_bus();
    for i in 0..8 {
        insert(&mut e, b, i, gain(1.0));
    }
    let more = e.insert_effect(&BusRef::Id(b), 0, None, gain(1.0));
    assert!(matches!(more, Err(EngineError::ChainFull)));
    run(&mut e, &mut a, 40, |_| 1.0);
    // A whole chain replaced within one fade.
    e.clear_chain(&BusRef::Id(b)).unwrap();
    for i in 0..8 {
        insert(&mut e, b, i, gain(0.5));
    }
    let same = e.insert_effect(&BusRef::Id(b), 0, Some(3), gain(1.0));
    assert!(same.is_err());
    let out = run(&mut e, &mut a, 60, |_| 1.0);
    assert!(jump(&out) <= FADE_STEP);
    assert_eq!(*out.last().unwrap(), 0.5f32.powi(8));
    e.tick();
    assert_eq!(e.take_returned_processors().len(), 8);
}

#[test]
fn removing_a_bus_gives_every_effect_back() {
    let (mut e, mut a, b) = chain_bus();
    insert(&mut e, b, 0, gain(1.0));
    insert(&mut e, b, 1, gain(1.0));
    run(&mut e, &mut a, 1, |_| 0.0); // the changes still wait for their fade
    e.remove_slot(b).unwrap();
    run(&mut e, &mut a, 1, |_| 0.0);
    e.tick();
    assert_eq!(e.take_returned_processors().len(), 2);
    assert!(e.bus_chains().is_empty());
}

/// A fresh engine with one stereo bus at channel 8, and `cmds` replayed on it.
fn replayed(cmds: &[Command]) -> (Engine, AudioEngine) {
    let (mut e, mut a) = small();
    e.add_bus(&bus_at("Chain", 2, 8)).unwrap();
    for c in crate::journal::collapse_params(cmds.to_vec()) {
        let r = e.handle(&c);
        assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
        a.drain_messages();
        e.drain_returns();
    }
    (e, a)
}

fn chain(e: &mut Engine) -> BusChain {
    e.bus_chains().remove(0)
}

#[test]
fn a_chain_comes_back_from_its_journal_records() {
    let (mut e, _a) = replayed(&[]);
    let b = e.slots()[0].id;
    for (i, name) in ["noise-gate", "equalizer", "compressor", "limiter"].iter().enumerate() {
        builtin_effect(&mut e, b, i as u32, name);
    }
    let set = |key, param, value| Command::SetParam { bus: BusRef::IdFx(b, key), param, value };
    for c in [
        set(0, 0, -30.0),
        set(1, 4, 6.0),
        set(3, 0, 12.0),
        Command::MoveEffect { bus: BusRef::IdFx(b, 0), position: 3 },
        Command::SetEffectBypass { bus: BusRef::IdFx(b, 2), bypass: true },
        Command::CopyEffect { from: BusRef::IdFx(b, 2), to: BusRef::At(8), position: 0 },
    ] {
        let r = e.handle(&c);
        assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
    }
    assert_eq!(keys(&mut e), [4, 1, 2, 3, 0]);
    let want = chain(&mut e);
    assert!(want.effects[0].bypassed && want.effects[2].bypassed, "a copy brings its bypass");
    let cmds = e.plugin_commands();
    let (mut e2, _a2) = replayed(&cmds);
    let mut got = chain(&mut e2);
    assert_eq!(e2.plugin_commands(), cmds, "compacting again changes nothing");
    got.bus = want.bus;
    got.effects.iter_mut().for_each(|x| x.plugin.bus = want.bus);
    assert_eq!(got, want);
}

#[test]
fn a_journal_from_before_chains_replays_to_the_same_bus() {
    let bus = BusRef::At(8);
    let old = [
        Command::LoadBuiltin { bus, name: "drive".into() },
        Command::UnloadPlugin { bus },
        Command::LoadBuiltin { bus, name: "limiter".into() },
        Command::SetParam { bus, param: 0, value: 3.0 },
        Command::LoadBuiltin { bus, name: "limiter".into() },
        Command::SetParam { bus, param: 0, value: 9.0 },
        Command::PutScene {
            scene: Scene {
                name: "Loud".into(),
                morph_ms: 0,
                points: Vec::new(),
                params: vec![SceneParam { bus_at: 8, param: 0, value: 12.0 }],
            },
        },
    ];
    let (mut e, _a) = replayed(&old);
    let c = chain(&mut e);
    assert_eq!((c.effects.len(), c.effects[0].key), (1, 0));
    assert_eq!(c.effects[0].plugin.params[0].value, 9.0);
    let saved = e.plugin_commands();
    assert!(matches!(&saved[0], Command::LoadBuiltin { bus: BusRef::At(8), .. }), "one effect is saved as before");
    // The scene still means that effect once another is put in front of it.
    let b = c.bus;
    builtin_effect(&mut e, b, 0, "limiter");
    e.recall_scene_at("Loud", std::time::Instant::now(), true).unwrap();
    let c = chain(&mut e);
    let values: Vec<(u32, f64)> = c.effects.iter().map(|x| (x.key, x.plugin.params[0].value)).collect();
    assert_eq!(values, [(1, 0.0), (0, 12.0)]);
}

#[test]
fn a_scene_holds_every_effect_and_survives_a_move_and_a_restart() {
    let (mut e, _a) = replayed(&[]);
    let b = e.slots()[0].id;
    builtin_effect(&mut e, b, 0, "limiter");
    builtin_effect(&mut e, b, 1, "limiter");
    let drive = |e: &mut Engine, key, value| {
        assert_eq!(e.handle(&Command::SetParam { bus: BusRef::IdFx(b, key), param: 0, value }), Response::Ok);
    };
    drive(&mut e, 0, 3.0);
    drive(&mut e, 1, 6.0);
    e.save_scene("A", 0).unwrap();
    assert_eq!(e.scene_infos()[0].params, 6, "both limiters' three");
    drive(&mut e, 0, 1.0);
    drive(&mut e, 1, 1.0);
    e.handle(&Command::MoveEffect { bus: BusRef::IdFx(b, 1), position: 0 });
    let mut cmds = e.plugin_commands();
    cmds.extend(e.scene_commands());
    let (mut e2, _a2) = replayed(&cmds);
    for e in [&mut e, &mut e2] {
        e.recall_scene_at("A", std::time::Instant::now(), true).unwrap();
        let values: Vec<_> = chain(e).effects.iter().map(|x| (x.key, x.plugin.params[0].value)).collect();
        assert_eq!(values, [(1, 6.0), (0, 3.0)]);
    }
    // An effect that joins later does not get another's saved values.
    e.handle(&Command::ClearChain { bus: BusRef::Id(b) });
    assert_eq!((builtin_effect(&mut e, b, 0, "limiter"), builtin_effect(&mut e, b, 1, "limiter")), (0, 2));
    // Saved again without them, a scene drops the old values.
    e.handle(&Command::ClearChain { bus: BusRef::Id(b) });
    e.save_scene("A", 0).unwrap();
    assert_eq!(e.scene_infos()[0].params, 0);
}

#[test]
fn an_actions_parameter_follows_the_effect_it_was_made_for() {
    use confluence_api::{Action, ActionList, Trigger};
    let (mut e, _a) = replayed(&[]);
    let b = e.slots()[0].id;
    builtin_effect(&mut e, b, 0, "limiter");
    builtin_effect(&mut e, b, 0, "limiter");
    let list = ActionList {
        name: "Up".into(),
        trigger: Trigger::Marker("m".into()),
        actions: vec![Action::SetParam { bus_at: 8, param: 0, value: 9.0 }],
    };
    assert_eq!(e.handle(&Command::PutActionList { list }), Response::Ok);
    e.handle(&Command::FireMarker { name: "m".into() });
    e.tick();
    let values: Vec<_> = chain(&mut e).effects.iter().map(|x| (x.key, x.plugin.params[0].value)).collect();
    assert_eq!(values, [(1, 0.0), (0, 9.0)]);
    let saved = Command::SetParam { bus: BusRef::AtFx(8, 0), param: 0, value: 9.0 };
    assert_eq!(e.take_action_commands(), [saved]);
}

#[test]
fn a_bus_safe_from_recall_keeps_every_effect_as_it_is() {
    let (mut e, _a, bus) = chain_bus();
    let at = e.bus_column(&BusRef::Id(bus)).unwrap();
    builtin_effect(&mut e, bus, 0, "equalizer");
    let second = builtin_effect(&mut e, bus, 1, "equalizer");
    let fx = BusRef::IdFx(bus, second);
    let value = |e: &mut Engine| e.effect_setup(&fx).unwrap().values[0];
    let (param, saved) = value(&mut e);
    let low = e.bus_chains()[0].effects[1].plugin.params.iter().find(|q| q.id == param).unwrap().min;
    let other = if saved == low { saved + 1.0 } else { low };
    e.save_scene("A", 0).unwrap();
    e.handle(&Command::SetParam { bus: fx, param, value: other });
    let changed = value(&mut e).1;
    assert_ne!(changed, saved);
    e.set_recall_safe(confluence_api::RecallSafe { inputs: vec![], outputs: vec![at] }).unwrap();
    e.recall_scene_at("A", std::time::Instant::now(), true).unwrap();
    assert_eq!(value(&mut e).1, changed, "safe");
    e.set_recall_safe(Default::default()).unwrap();
    e.recall_scene_at("A", std::time::Instant::now(), true).unwrap();
    assert_eq!(value(&mut e).1, saved);
}
