//! The engine's real-time entry point never allocates, even while it
//! adopts a newly added slot and a new routing snapshot.
#![cfg(debug_assertions)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use confluence_api::{Command, TapSource};
use confluence_core::asrc::AsrcQuality;
use confluence_engine::{BusSpec, Engine, EngineConfig, SoftSlotSpec};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[test]
fn process_block_does_not_allocate() {
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let spec = |name: &str| SoftSlotSpec {
        name: name.into(),
        channels: 2,
        device_rate: 44_100.0,
        device_block: 441,
        quality: AsrcQuality::Sinc64,
        device: String::new(),
        first_channel: None,
        margin_frames: None,
        max_growth_frames: None,
    };
    let (_, mut dev_in) = engine.add_soft_input(&spec("in")).unwrap();
    let (_, mut dev_out) = engine.add_soft_output(&spec("out")).unwrap();
    engine.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
    engine.tick(); // routing snapshot and both slot messages are now pending
    let block = vec![0.1f32; 441 * 2];
    let mut out = vec![0.0f32; 441 * 2];
    for n in 0..6 {
        dev_in.write_interleaved(&block, n as f64 * 0.01);
    }
    assert_no_alloc(|| {
        for n in 0..8 {
            let now = 0.06 + n as f64 * (256.0 / 48_000.0);
            audio.process_block(now);
            dev_out.read_interleaved(&mut out, now);
        }
    });
}

#[test]
fn bus_blocks_do_not_allocate() {
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let spec = |n: &str| BusSpec { name: n.into(), channels: 2, first_input: None, first_output: None };
    engine.add_bus(&spec("a")).unwrap();
    engine.add_bus(&spec("b")).unwrap();
    let slots = engine.slots();
    let (a, b) = (&slots[0], &slots[1]);
    let set = |input, output| Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false };
    engine.handle(&set(15, a.first_output));
    engine.handle(&set(a.first_input, b.first_output));
    engine.handle(&set(b.first_input, 15));
    engine.tick(); // two bus messages, a plan and a routing snapshot are pending
    assert_no_alloc(|| {
        for n in 0..8 {
            audio.process_block(n as f64 * 0.005);
        }
    });
}

/// A tap's block path: an atomic bump and a ring copy, dropped (never waited
/// on) when the client is behind.
#[cfg(windows)]
#[test]
fn tap_blocks_do_not_allocate() {
    use std::sync::atomic::Ordering;

    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    // One block of ring: every block after the first is dropped on the audio thread.
    let info = engine.create_tap_sized(TapSource::Inputs, 0, 2, confluence_api::TapCapacity::Frames(256)).unwrap();
    let client = confluence_shm::Client::connect(&info.name).unwrap().unwrap();
    client.header().client_active.store(1, Ordering::Release);
    // SAFETY: `client` outlives the ends, which are dropped first.
    let (_reader, _writer) = unsafe { client.ends() };
    engine.tick(); // the AddTap message is pending
    assert_no_alloc(|| {
        for n in 0..8 {
            audio.process_block(n as f64 * 0.005);
        }
    });
    assert!(engine.tap_stats()[0].dropped >= 7, "the full ring counted every later block");
}

#[test]
fn process_block_with_meters_does_not_allocate() {
    // Metering is always on: the block path, now measuring every slot channel, still never allocates.
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let spec = |name: &str| SoftSlotSpec {
        name: name.into(),
        channels: 2,
        device_rate: 44_100.0,
        device_block: 441,
        quality: AsrcQuality::Sinc64,
        device: String::new(),
        first_channel: None,
        margin_frames: None,
        max_growth_frames: None,
    };
    let (_, mut dev_in) = engine.add_soft_input(&spec("in")).unwrap();
    let (_, mut dev_out) = engine.add_soft_output(&spec("out")).unwrap();
    engine.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
    engine.tick(); // routing snapshot and both slot messages are now pending
    let block = vec![0.1f32; 441 * 2];
    let mut out = vec![0.0f32; 441 * 2];
    for n in 0..6 {
        dev_in.write_interleaved(&block, n as f64 * 0.01);
    }
    assert_no_alloc(|| {
        for n in 0..100 {
            let now = 0.06 + n as f64 * (256.0 / 48_000.0);
            audio.process_block(now);
            dev_out.read_interleaved(&mut out, now);
        }
    });
}

/// A minimal 16-bit PCM WAV file.
fn write_wav(path: &std::path::Path, rate: u32, frames: usize) {
    let samples: Vec<i16> = (0..frames).map(|i| (i as f32 / frames as f32 * 12_000.0) as i16).collect();
    let data = (samples.len() * 2) as u32;
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in &samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

/// Starting, mixing, queueing and ending clips, and taking a removed clip
/// back, is lock-free and allocation-free bookkeeping.
#[test]
fn soundboard_blocks_do_not_allocate() {
    use confluence_api::{DuckSettings, PlayMode, SoundPad};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.wav");
    write_wav(&path, 48_000, 32);
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let mut p1 = SoundPad::new("One", path.to_str().unwrap());
    p1.mode = PlayMode::Queue;
    let mut p2 = SoundPad::new("Two", path.to_str().unwrap());
    p2.mode = PlayMode::Queue;
    engine.handle(&Command::LoadSoundClip { pad: Box::new(p1) });
    engine.handle(&Command::LoadSoundClip { pad: Box::new(p2) });
    let ids: Vec<u32> = engine.soundboard_pads().iter().map(|p| p.id).collect();
    engine.handle(&Command::SetPoint { input: 16, output: 0, gain_db: 0.0, mute: false, invert: false });
    engine.handle(&Command::SetDucking {
        ducking: DuckSettings {
            enabled: true,
            first_input: 0,
            channels: 2,
            depth_db: -12.0,
            attack_ms: 20,
            release_ms: 200,
        },
    });
    engine.tick();
    engine.handle(&Command::PlaySoundClip { id: ids[0] });
    engine.handle(&Command::PlaySoundClip { id: ids[1] });
    // Applying the messages, mixing, the queue taking over and voices ending.
    assert_no_alloc(|| {
        for n in 0..100 {
            audio.process_block(n as f64 * 0.005);
        }
    });
    // Removing a clip hands its PCM back through the return mailbox.
    engine.handle(&Command::LoadSoundClip { pad: Box::new(SoundPad::new("Three", path.to_str().unwrap())) });
    let id = engine.soundboard_pads()[2].id;
    engine.handle(&Command::RemoveSoundClip { id });
    assert_no_alloc(|| {
        for n in 0..8 {
            audio.process_block(0.5 + n as f64 * 0.005);
        }
    });

    // An edit in place (UpdateSoundClip), a reload that replaces the PCM
    // (SetSoundClip's replace branch), all 64 voices, and a looping clip that
    // wraps its short PCM over and over.
    let mut overlap = engine.soundboard_pads()[1].clone();
    overlap.mode = PlayMode::Overlap;
    engine.handle(&Command::EditSoundPad { pad: Box::new(overlap) });
    for _ in 0..64 {
        engine.handle(&Command::PlaySoundClip { id: ids[1] });
    }
    let mut looping = engine.soundboard_pads()[0].clone();
    looping.mode = PlayMode::Loop;
    engine.handle(&Command::EditSoundPad { pad: Box::new(looping) });
    engine.handle(&Command::PlaySoundClip { id: ids[0] });
    let mut edited = engine.soundboard_pads()[0].clone();
    edited.gain_db = -9.0;
    engine.handle(&Command::EditSoundPad { pad: Box::new(edited) });
    let mut replaced = engine.soundboard_pads()[1].clone();
    replaced.gain_db = -3.0;
    engine.handle(&Command::LoadSoundClip { pad: Box::new(replaced) });
    assert_no_alloc(|| {
        for n in 0..100 {
            audio.process_block(1.0 + n as f64 * 0.005);
        }
    });
}

/// A return mailbox with no room left leaks the clip instead of freeing it on
/// the audio thread; that path allocates nothing either.
#[test]
fn a_full_return_mailbox_does_not_allocate() {
    use confluence_api::SoundPad;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.wav");
    write_wav(&path, 48_000, 32);
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    engine.handle(&Command::LoadSoundClip { pad: Box::new(SoundPad::new("One", path.to_str().unwrap())) });
    let pad = engine.soundboard_pads()[0].clone();
    // Reloading the same pad returns the old PCM every block; the returns are
    // never taken (no tick), so the queue fills and further ones are forgotten.
    for n in 0..1200 {
        engine.handle(&Command::LoadSoundClip { pad: Box::new(pad.clone()) });
        audio.process_block(n as f64 * 0.005);
    }
    for n in 0..10 {
        engine.handle(&Command::LoadSoundClip { pad: Box::new(pad.clone()) });
        assert_no_alloc(|| audio.process_block(6.0 + n as f64 * 0.005));
    }
}

/// A processor that writes silence and holds no allocation: a drain ends
/// after its silence window with nothing to free or move on the audio thread.
struct Silent;

impl confluence_core::processor::Processor for Silent {
    fn process(
        &mut self,
        mut io: confluence_core::processor::BusIo<'_>,
    ) -> Result<(), confluence_core::processor::ProcessError> {
        for c in 0..io.channels() {
            io.ret(c).fill(0.0);
        }
        Ok(())
    }
}

/// Starting and ending a drain (and taking a held note's off on a draining
/// rack) is lock-free, allocation-free bookkeeping.
#[test]
fn drain_bookkeeping_does_not_allocate() {
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let spec = BusSpec { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
    engine.add_bus_with(&spec, Some(Box::new(Silent))).unwrap();
    let bus = engine.slots()[0].clone();
    let point =
        |mute: bool| Command::SetPoint { input: 15, output: bus.first_output, gain_db: 0.0, mute, invert: false };
    engine.handle(&point(false));
    engine.save_scene("on", 0).unwrap();
    engine.handle(&point(true));
    engine.save_scene("off", 0).unwrap();
    let note = |bytes: Vec<u8>| confluence_engine::midi::MidiEvent { device: "Keys".into(), bytes };
    engine.recall_scene_at("on", std::time::Instant::now(), true).unwrap();
    engine.midi_event(&note(vec![0x90, 60, 100]));
    engine.recall_scene_at("off", std::time::Instant::now(), true).unwrap();
    engine.midi_event(&note(vec![0x80, 60, 0]));
    engine.tick();
    assert_no_alloc(|| {
        for n in 0..300 {
            audio.process_block(n as f64 * 0.005);
        }
    });
}

/// Everything that can happen to a chain while it plays: effects joining,
/// moving, bypassed, replaced and leaving, all of them real built-ins, and a
/// rack drained with changes still waiting.
/// Macros and modulators move parameters between blocks; the audio side
/// measures what the envelope follower follows.
#[test]
fn modulation_does_not_allocate_on_the_audio_side() {
    use confluence_api::{BusRef, LfoShape, MacroLink, ModLink, ModSource, Modulator, Response};

    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let spec = BusSpec { name: "FX".into(), channels: 2, first_input: Some(8), first_output: Some(8) };
    let bus = BusRef::Id(engine.add_bus(&spec).unwrap());
    let sources = [
        ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 5.0, phase: 0.0 },
        ModSource::Envelope { attack_ms: 5.0, release_ms: 50.0, sensitivity_db: 6.0 },
        ModSource::Steps { steps: vec![0.0, 1.0], rate_hz: 8.0, smoothing: 0.2 },
    ];
    let mut setup = vec![
        Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: false, invert: false },
        Command::LoadBuiltin { bus, name: "equalizer".into() },
        Command::EditMacro {
            bus,
            index: 0,
            name: None,
            links: vec![MacroLink { key: 0, param: 0, from: 0.0, to: 1.0 }],
        },
    ];
    setup.extend(sources.into_iter().enumerate().map(|(i, source)| {
        let links = vec![ModLink { key: 0, param: 1 + i as u32, depth: 0.5 }];
        Command::PutModulator { bus, index: i as u8, to: Some(Modulator { on: true, source, links }) }
    }));
    for c in &setup {
        let r = engine.handle(c);
        assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
    }
    for n in 0..100 {
        engine.handle(&Command::SetMacro { bus, index: 0, value: n as f32 / 100.0 });
        engine.tick();
        assert_no_alloc(|| {
            audio.inputs_mut().channel_mut(0).fill(0.5);
            audio.process_block(n as f64 * 0.005);
        });
    }
    assert_eq!(engine.modulated_params().len(), 3);
}

#[test]
fn chain_changes_do_not_allocate() {
    use confluence_api::{BusRef, EffectSource, Response};

    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let bus = engine
        .add_bus(&BusSpec { name: "Chain".into(), channels: 2, first_input: Some(8), first_output: Some(8) })
        .unwrap();
    engine.handle(&Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: false, invert: false });
    let id = BusRef::Id(bus);
    let insert = |position, name: &str| Command::InsertEffect {
        bus: id,
        position,
        source: EffectSource::Builtin { name: name.into() },
        key: None,
    };
    let fx = |key| BusRef::IdFx(bus, key);
    let steps: Vec<Vec<Command>> = vec![
        vec![insert(0, "limiter"), insert(1, "equalizer"), insert(2, "prism-shifter"), insert(3, "drive")],
        vec![Command::MoveEffect { bus: fx(0), position: 3 }],
        vec![Command::SetEffectBypass { bus: fx(0), bypass: true }],
        vec![Command::LoadBuiltin { bus: fx(1), name: "compressor".into() }],
        vec![Command::SetEffectBypass { bus: fx(0), bypass: false }, Command::UnloadPlugin { bus: fx(2) }],
        // Muted: the rack drains while a change waits for its fade.
        vec![
            Command::MoveEffect { bus: fx(3), position: 0 },
            Command::SetPoint { input: 0, output: 8, gain_db: 0.0, mute: true, invert: false },
        ],
        vec![Command::ClearChain { bus: id }, insert(0, "tremolo"), insert(1, "chorus")],
    ];
    let mut n = 0;
    for step in steps {
        for c in &step {
            let r = engine.handle(c);
            assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
        }
        engine.tick();
        assert_no_alloc(|| {
            for _ in 0..60 {
                audio.process_block(n as f64 * 0.005);
                n += 1;
            }
        });
    }
    engine.tick();
    // Compressor's predecessor, the shifter, and the four cleared or replaced.
    assert_eq!(engine.take_returned_processors().len(), 5);
}

/// An effect goes from bus to bus on the audio thread itself.
#[test]
fn taking_an_effect_to_another_bus_does_not_allocate() {
    use confluence_api::{BusRef, EffectSource, Response};

    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let mut bus = |name: &str, at| {
        let spec = BusSpec { name: name.into(), channels: 2, first_input: Some(at), first_output: Some(at) };
        engine.add_bus(&spec).unwrap()
    };
    let (one, two) = (bus("One", 8), bus("Two", 10));
    for (input, output) in [(0, 8), (8, 10), (10, 1)] {
        engine.handle(&Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false });
    }
    let insert = |bus, name: &str| Command::InsertEffect {
        bus: BusRef::Id(bus),
        position: 9,
        source: EffectSource::Builtin { name: name.into() },
        key: None,
    };
    let go = |bus, key, to| Command::MoveEffectTo { effect: BusRef::IdFx(bus, key), to: BusRef::Id(to), position: 0 };
    let steps: Vec<Vec<Command>> = vec![
        vec![insert(one, "limiter"), insert(one, "equalizer"), insert(two, "drive")],
        vec![go(one, 0, two)],
        vec![go(one, 1, two)],
        vec![go(two, 1, one), Command::SetEffectBypass { bus: BusRef::IdFx(one, 0), bypass: true }],
        // The bus it leaves goes at once.
        vec![go(two, 2, one), Command::RemoveSlot { id: two }],
    ];
    let mut n = 0;
    for step in steps {
        for c in &step {
            let r = engine.handle(c);
            assert!(!matches!(r, Response::Error(_)), "{c:?}: {r:?}");
        }
        // Played while it is on its way.
        for key in 0..100 {
            let bytes = vec![0x90, key, 100];
            engine.midi_event(&confluence_engine::midi::MidiEvent { device: "Keys".into(), bytes });
        }
        engine.tick();
        assert_no_alloc(|| {
            for _ in 0..60 {
                audio.process_block(n as f64 * 0.005);
                n += 1;
            }
        });
    }
    engine.tick();
    assert_eq!(engine.bus_chains()[0].effects.len(), 2);
    assert_eq!(engine.take_returned_processors().len(), 1, "only the removed bus's own");
}

/// Panic stops a clip that would go on for ever, and drops nothing on the way.
#[test]
fn panic_silences_the_soundboard_without_allocating() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.wav");
    write_wav(&path, 48_000, 4096);
    let mut cfg = EngineConfig::new(48_000.0, 256);
    cfg.max_inputs = 16;
    cfg.max_outputs = 16;
    let (mut engine, mut audio) = Engine::new(cfg);
    let mut pad = confluence_api::SoundPad::new("Loop", path.to_str().unwrap());
    pad.mode = confluence_api::PlayMode::Loop;
    engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) });
    engine.handle(&Command::SetPoint { input: 16, output: 0, gain_db: 0.0, mute: false, invert: false });
    let id = engine.soundboard_pads()[0].id;
    engine.handle(&Command::PlaySoundClip { id });
    engine.tick();
    let peak = |audio: &mut confluence_engine::AudioEngine| {
        let mut peak = 0.0f32;
        assert_no_alloc(|| {
            for _ in 0..40 {
                audio.process_block(0.0);
                peak = audio.outputs().channel(0).iter().fold(0.0, |m, x| m.max(x.abs()));
            }
        });
        peak
    };
    assert!(peak(&mut audio) > 0.0, "it plays");
    assert_eq!(engine.handle(&Command::Panic), confluence_api::Response::Ok);
    engine.tick();
    assert_eq!(peak(&mut audio), 0.0);
}
