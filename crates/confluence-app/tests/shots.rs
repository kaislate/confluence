//! The desk in pictures: renders each screen and finish to
//! `tests/snapshots/*.png`, a visual record of the look.
//!
//! Needs a GPU, so it is `#[ignore]`d by default and run on a workstation:
//!     $env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test shots -- --ignored
//!
//! It is a picture RECORD, not a gate: live meters and motion make two runs
//! differ by pixels, so it never asserts. The committed images are what the
//! desk looked like when they were last generated.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use confluence_api::{BusRef, Command, DeviceKind, Response};
use confluence_app::gear::skins::Finish;
use egui_kittest::kittest::Queryable;
use support::*;

const LONG: std::time::Duration = std::time::Duration::from_secs(15);

#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_desk_in_pictures() {
    let d = EngineDir::new("shots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    // Something to look at: a VASIO device and a few routes.
    let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "1".into() }).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    for (i, o) in [(0u32, 1u32), (1, 0), (0, 0), (1, 1)] {
        let _ = c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0 * o as f32, mute: false, invert: false });
    }

    for name in ["Verse", "Chorus"] {
        let _ = c.call(Command::SaveScene { name: name.into(), morph_ms: 1500 });
    }
    let safe = confluence_api::RecallSafe { inputs: vec![1], outputs: vec![1] };
    let _ = c.call(Command::SetRecallSafe { safe });

    for (finish, tag) in [(Finish::Graphite, "graphite"), (Finish::Silver, "silver"), (Finish::Broadcast, "broadcast")]
    {
        let mut app = app_for(&d);
        app.set_finish(finish);
        let mut h = harness(app);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        // The desk animates, so a frame at a time: `run()` never settles.
        settle(&mut h);
        h.snapshot(format!("matrix-{tag}"));
        h.get_by_label("Devices").click();
        settle(&mut h);
        h.snapshot(format!("devices-{tag}"));
        h.get_by_label("Settings").click();
        settle(&mut h);
        h.snapshot(format!("settings-{tag}"));
        h.get_by_label("Flow").click();
        settle(&mut h);
        h.snapshot(format!("flow-{tag}"));
        // A record, not a gate: mismatches (live meters, motion) are expected,
        // so the collected errors are drained, never asserted.
        let _errors = h.take_snapshot_results().into_inner();
    }
    // The window as it first opens, with the soundboard up.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("horn.wav");
    write_wav(&path, 48_000, 96_000);
    for name in ["Airhorn", "Applause", "Intro"] {
        let mut pad = confluence_api::SoundPad::new(name, path.to_str().unwrap());
        (pad.start_frame, pad.end_frame) = (9_600, Some(76_800));
        (pad.fade_in_ms, pad.fade_out_ms) = (300, 500);
        let _ = c.call(Command::LoadSoundClip { pad: Box::new(pad) });
    }
    let mut h = harness_sized(app_for(&d), 1100.0, 700.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    settle(&mut h);
    h.snapshot("matrix-small");
    open_tool(&mut h, "Soundboard…");
    pump_until(&mut h, "the pads", LONG, |h| h.query_by_label("Pad Airhorn").is_some());
    h.get_by_label("Pad Airhorn").click();
    settle(&mut h);
    settle(&mut h);
    h.snapshot("soundboard");
    let _errors = h.take_snapshot_results().into_inner();
    // A clip playing: the cells it passes fill with its level.
    let mut h = harness_sized(app_for(&d), 1100.0, 700.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let state = h.state().state().unwrap().clone();
    let left = state.slots.iter().find(|x| x.name == "Soundboard").unwrap().first_input;
    for (i, o, gain_db) in [(left, 0, 0.0), (left + 1, 1, -12.0), (left, 1, -30.0)] {
        let _ = c.call(Command::SetPoint { input: i, output: o, gain_db, mute: false, invert: false });
    }
    let _ = c.call(Command::PlaySoundClip { id: state.soundboard.pads[0].id });
    std::thread::sleep(std::time::Duration::from_millis(400));
    settle(&mut h);
    h.snapshot("matrix-live");
    let _errors = h.take_snapshot_results().into_inner();
    // The palette over the matrix, and a zone selected.
    let mut h = harness_sized(app_for(&d), 1100.0, 700.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    settle(&mut h);
    let at = "VASIO A in 1 \u{2192} VASIO A out 1";
    h.get_by_label(at).click();
    settle(&mut h);
    for key in [eframe::egui::Key::ArrowRight, eframe::egui::Key::ArrowDown] {
        h.key_press_modifiers(eframe::egui::Modifiers::SHIFT, key);
        settle(&mut h);
    }
    h.snapshot("matrix-zone");
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::K);
    settle(&mut h);
    h.get_by_label("Find or route").type_text("vasio 1 to vas -6");
    settle(&mut h);
    settle(&mut h);
    h.snapshot("palette");
    let _errors = h.take_snapshot_results().into_inner();
    let _ = c.call(Command::Shutdown);
}

/// A chain of effects on one bus: one bypassed, and the menu of presets open.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn a_chain_in_pictures() {
    let d = EngineDir::new("chain-shots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["Voice", "Echoes"] {
        let add = Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None };
        let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!("{name}") };
        if name == "Voice" {
            for (i, effect) in ["noise-gate", "compressor", "tremolo"].into_iter().enumerate() {
                let source = confluence_api::EffectSource::Builtin { name: effect.into() };
                let bus = BusRef::Id(ids[0]);
                let r = c.call(Command::InsertEffect { bus, position: 9, source, key: None }).unwrap();
                assert!(matches!(r, Response::EffectAdded { .. }), "{r:?}");
                if i == 1 {
                    let bus = BusRef::IdFx(ids[0], 0);
                    c.call(Command::SetEffectBypass { bus, bypass: true }).unwrap();
                }
            }
        }
    }
    for (w, h_, tag) in [(1280.0, 860.0, "rack-chain"), (720.0, 560.0, "rack-chain-small")] {
        let mut app = app_for(&d);
        app.inspector_open = false;
        let mut h = harness_sized(app, w, h_);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Rack").click();
        settle(&mut h);
        settle(&mut h);
        h.snapshot(tag);
        // The second unit is out of sight in the small window.
        let unit = if w > 1000.0 { "Compressor" } else { "Noise Gate" };
        h.get_by_label(&format!("Presets for {unit}")).click();
        settle(&mut h);
        settle(&mut h);
        h.snapshot(format!("{tag}-presets"));
        let _errors = h.take_snapshot_results().into_inner();
    }
    let _ = c.call(Command::Shutdown);
}

/// The Rack screen with an effect on each bus, in two finishes.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_rack_in_pictures() {
    let d = EngineDir::new("rack-shots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let racks = [("Voice", "equalizer"), ("Drums", "compressor"), ("Space", "membrane-reverb"), ("Guitar", "amp")];
    for (bus, effect) in racks {
        let add = Command::AddBus { name: bus.into(), channels: 2, first_input: None, first_output: None };
        let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!("{bus}") };
        let r = c.call(Command::LoadBuiltin { bus: BusRef::Id(ids[0]), name: effect.into() }).unwrap();
        assert!(!matches!(r, Response::Error { .. }), "{effect}: {r:?}");
        let turn: &[(u32, f64)] = match effect {
            "equalizer" => &[(0, 45.0), (2, 4.0), (4, -5.5), (7, 3.0), (10, 6.0), (13, -4.0)],
            "compressor" => &[(0, -28.0), (5, 6.0)],
            _ => &[],
        };
        for (param, value) in turn {
            let _ = c.call(Command::SetParam { bus: BusRef::Id(ids[0]), param: *param, value: *value });
        }
    }
    let add = Command::AddBus { name: "Spare".into(), channels: 2, first_input: None, first_output: None };
    let _ = c.call(add);
    for (finish, tag) in [(Finish::Graphite, "graphite"), (Finish::Silver, "silver")] {
        let mut app = app_for(&d);
        app.set_finish(finish);
        app.inspector_open = false;
        let mut h = harness(app);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Rack").click();
        for bus in ["Voice", "Drums", "Space", "Guitar", "Spare"] {
            settle(&mut h);
            h.get_by_label(&format!("Bus {bus}")).click();
            settle(&mut h);
            h.snapshot(format!("rack-{}-{tag}", bus.to_lowercase()));
        }
        let _errors = h.take_snapshot_results().into_inner();
    }
    // The smallest window the app allows.
    let mut app = app_for(&d);
    app.inspector_open = false;
    let mut h = harness_sized(app, 720.0, 420.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Rack").click();
    settle(&mut h);
    settle(&mut h);
    h.snapshot("rack-small");
    let _errors = h.take_snapshot_results().into_inner();
    let _ = c.call(Command::Shutdown);
}
