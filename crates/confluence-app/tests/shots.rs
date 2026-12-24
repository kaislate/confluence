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
    // Global hotkeys: one held, one that another program has, one whose scene is gone.
    {
        use confluence_app::hotkeys::{Action, Binding, Bound, Chord};
        use confluence_app::tray::{Event, Link};
        let hotkey = |keys: &str, action| Binding { chord: Chord::parse(keys).unwrap(), action };
        let hotkeys = vec![
            hotkey("Ctrl+Alt+M", Action::ToggleWindow),
            hotkey("Ctrl+Alt+PageDown", Action::NextPart),
            hotkey("F9", Action::Scene("Verse".into())),
            hotkey("Ctrl+Alt+F9", Action::Scene("Encore".into())),
        ];
        let bound = hotkeys.iter().map(|b| (b.chord, Bound::Ours)).chain([(hotkeys[2].chord, Bound::Taken)]).collect();
        let mut app = app_for(&d);
        app.set_prefs(confluence_app::prefs::ViewPrefs { close_to_tray: true, hotkeys, ..Default::default() });
        let (link, windows) = Link::detached();
        app.set_tray(link);
        windows.send(Event::Icon(true)).unwrap();
        windows.send(Event::Bound(bound)).unwrap();
        let mut h = harness_sized(app, 1200.0, 800.0);
        pump_until(&mut h, "Live", std::time::Duration::from_secs(15), |h| h.query_by_label("Live").is_some());
        h.get_by_label("Settings").click();
        settle(&mut h);
        h.get_by_label("Add a hotkey").scroll_to_me();
        for _ in 0..30 {
            h.step();
        }
        h.snapshot("settings-hotkeys");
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
    // The river: a clip through a bus to two devices, a resting pair, a muted
    // route, in every finish. Then one end selected, which parts its ribbon.
    let _ = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "2:8x8".into() });
    let _ = c.call(Command::AddBus { name: "Echoes".into(), channels: 2, first_input: None, first_output: None });
    let all = slots(&mut c);
    let named = |n: &str| all.iter().find(|x| x.name == n).unwrap().clone();
    let (a, b, bus) = (named("VASIO A"), named("VASIO B"), named("Echoes"));
    let mut route = |input: u32, output: u32, gain_db: f32, mute: bool| {
        let _ = c.call(Command::SetPoint { input, output, gain_db, mute, invert: false });
    };
    for k in 0..2 {
        route(left + k, bus.first_output + k, -4.0, false);
        route(bus.first_input + k, b.first_output + k, 0.0, false);
        route(bus.first_input + k, a.first_output + k, -14.0, false);
        route(left + k, b.first_output + 4 + k, 3.0, false);
    }
    for k in 0..8 {
        route(b.first_input + k, b.first_output + k, 0.0, false);
    }
    route(b.first_input, bus.first_output, 0.0, true);
    let mut pad = state.soundboard.pads[0].clone();
    pad.mode = confluence_api::PlayMode::Loop;
    let _ = c.call(Command::EditSoundPad { pad: Box::new(pad.clone()) });
    let _ = c.call(Command::PlaySoundClip { id: pad.id });
    for (finish, tag) in [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Candy, "candy"),
        (Finish::Broadcast, "broadcast"),
    ] {
        let mut app = app_for(&d);
        app.set_finish(finish);
        let mut h = harness_sized(app, 1500.0, 900.0);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Flow").click();
        settle(&mut h);
        pump_until(&mut h, "signal", LONG, |h| h.state().river_flowing());
        settle(&mut h);
        h.snapshot(format!("flow-live-{tag}"));
        if finish == Finish::Graphite {
            h.get_by_label("Flow output VASIO B").click();
            settle(&mut h);
            settle(&mut h);
            h.snapshot("flow-selected");
        }
        let _errors = h.take_snapshot_results().into_inner();
    }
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
fn the_matrix_in_pictures() {
    let d = EngineDir::new("shots-matrix");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["1:8x8", "2:4x4"] {
        let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: name.into() }).unwrap();
        assert!(matches!(r, Response::Added { .. }), "{r:?}");
    }
    let _ = c.call(Command::AddBus { name: "Voice".into(), channels: 2, first_input: None, first_output: None });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("horn.wav");
    write_wav(&path, 48_000, 480_000);
    let _ = c.call(Command::LoadSoundClip {
        pad: Box::new(confluence_api::SoundPad::new("Airhorn", path.to_str().unwrap())),
    });
    let all = slots(&mut c);
    let named = |n: &str| all.iter().find(|x| x.name == n).unwrap().clone();
    let (a, b, bus, sb) = (named("VASIO A"), named("VASIO B"), named("Voice"), named("Soundboard"));
    let mut route = |input: u32, output: u32, gain_db: f32, mute: bool, invert: bool| {
        let _ = c.call(Command::SetPoint { input, output, gain_db, mute, invert });
    };
    for k in 0..8 {
        route(a.first_input + k, a.first_output + k, 0.0, k == 5, false);
    }
    for k in 0..2 {
        route(sb.first_input + k, a.first_output + k, 0.0, false, false);
        route(sb.first_input + k, b.first_output + 2 + k, -18.0, false, k == 1);
        route(sb.first_input + k, bus.first_output + k, -6.0, false, false);
        route(bus.first_input + k, b.first_output + k, 3.0, false, false);
        route(a.first_input + 2 + k, bus.first_output + k, -48.0, false, false);
    }
    let state = {
        let mut h = harness(app_for(&d));
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.state().state().unwrap().clone()
    };
    for (finish, tag, size) in [
        (Finish::Graphite, "graphite", (1600.0, 960.0)),
        (Finish::Silver, "silver", (1600.0, 960.0)),
        (Finish::Candy, "candy", (1280.0, 800.0)),
        (Finish::Broadcast, "broadcast", (1100.0, 700.0)),
        (Finish::Graphite, "smallest", (720.0, 420.0)),
    ] {
        let mut app = app_for(&d);
        app.set_finish(finish);
        let mut h = harness_sized(app, size.0, size.1);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        let _ = c.call(Command::PlaySoundClip { id: state.soundboard.pads[0].id });
        std::thread::sleep(std::time::Duration::from_millis(400));
        // One route selected, and the pointer where another could go.
        h.get_by_label("VASIO A in 3 \u{2192} VASIO A out 3").click();
        settle(&mut h);
        h.get_by_label("VASIO A in 5 \u{2192} VASIO A out 3").hover();
        settle(&mut h);
        h.snapshot(format!("matrix-lit-{tag}"));
        let _errors = h.take_snapshot_results().into_inner();
    }
}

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

/// A bus's macros, modulators and MIDI marks, with each kind of modulator open
/// and the menu a knob is linked from.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_macros_in_pictures() {
    use confluence_api::{LfoShape, Macro, MacroLink, ModLink, ModSource, Modulator};
    let d = EngineDir::new("macro-shots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "Voice".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = BusRef::Id(ids[0]);
    for effect in ["compressor", "morphing-ladder"] {
        let source = confluence_api::EffectSource::Builtin { name: effect.into() };
        c.call(Command::InsertEffect { bus, position: 9, source, key: None }).unwrap();
    }
    let link = |key, param| MacroLink { key, param, from: 0.0, to: 1.0 };
    let mut ok = |command: Command| {
        let r = c.call(command).unwrap();
        assert!(!matches!(r, Response::Error { .. }), "{r:?}");
    };
    let to = Macro { name: Some("Squash".into()), value: 0.6, links: vec![link(0, 0), link(0, 1), link(1, 0)] };
    ok(Command::PutMacro { bus, index: 0, to });
    let to = Macro { name: Some("Air".into()), value: 0.25, links: vec![link(1, 1)] };
    ok(Command::PutMacro { bus, index: 1, to });
    let tie = |key, param, depth| ModLink { key, param, depth };
    let sources = [
        ModSource::Lfo { shape: LfoShape::Triangle, rate_hz: 0.05, phase: 0.2 },
        ModSource::Envelope { attack_ms: 30.0, release_ms: 250.0, sensitivity_db: 6.0 },
        ModSource::Steps { steps: vec![0.1, 0.8, 0.4, 1.0, 0.2, 0.6, 0.9, 0.3], rate_hz: 0.1, smoothing: 0.3 },
    ];
    for (i, source) in sources.into_iter().enumerate() {
        let links = vec![tie(1, i as u32, 0.3), tie(0, 2 + i as u32, -0.4)];
        ok(Command::PutModulator { bus, index: i as u8, to: Some(Modulator { on: i != 1, source, links }) });
    }
    let control = confluence_api::MidiControl { device: "Keys".into(), channel: 1, cc: 21 };
    let target = confluence_api::ControlTarget::Macro { bus, index: 0 };
    ok(Command::SetControlBinding { binding: confluence_api::ControlBinding { control, target } });
    for (finish, w, h_, tag) in [
        (Finish::Graphite, 1280.0, 860.0, "macros-graphite"),
        (Finish::Silver, 1280.0, 860.0, "macros-silver"),
        (Finish::Graphite, 760.0, 720.0, "macros-narrow"),
    ] {
        let mut app = app_for(&d);
        app.set_finish(finish);
        app.inspector_open = false;
        let mut h = harness_sized(app, w, h_);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Rack").click();
        settle(&mut h);
        settle(&mut h);
        h.snapshot(tag);
        for (i, kind) in ["LFO", "Envelope", "Steps"].into_iter().enumerate() {
            h.get_by_label(&format!("Modulator {}: {kind}", i + 1)).click();
            settle(&mut h);
            settle(&mut h);
            h.snapshot(format!("{tag}-{}", kind.to_lowercase()));
        }
        if tag == "macros-graphite" {
            h.get_by_label("Squash").click_secondary();
            settle(&mut h);
            h.snapshot(format!("{tag}-menu"));
        }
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

/// The Stage screen mid-show on every finish, and what it says with no setlist.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_stage_in_pictures() {
    use confluence_api::{Action, ActionList, Setlist, Song, SoundPad, Trigger};
    let d = EngineDir::new("shots-stage");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["1", "2"] {
        c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: name.into() }).unwrap();
    }
    let open = |finish: Finish, w: f32, h: f32| {
        let mut app = app_for(&d);
        app.set_finish(finish);
        let mut h = harness_sized(app, w, h);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Stage").click();
        settle(&mut h);
        h
    };
    let mut h = open(Finish::Graphite, 1100.0, 700.0);
    h.snapshot("stage-empty");
    let _errors = h.take_snapshot_results().into_inner();
    let song =
        |name: &str, parts: &[&str]| Song { name: name.into(), parts: parts.iter().map(|p| p.to_string()).collect() };
    let songs = vec![
        song("Paper Lanterns", &["Intro", "Verse", "Chorus", "Outro"]),
        song("Low Tide", &["Intro", "Verse", "Chorus"]),
        song("Glass Harbour", &["Intro", "Verse", "Chorus", "Bridge", "Outro"]),
        song("Slow Machinery", &["Drone", "Build", "Drop"]),
        song("The Long Way Round to Morning", &["Verse", "Chorus"]),
        song("Encore", &["All"]),
    ];
    c.call(Command::PutSetlist { setlist: Setlist { songs } }).unwrap();
    c.call(Command::SaveScene { name: "Wide".into(), morph_ms: 1500 }).unwrap();
    let list = ActionList {
        name: "Bridge".into(),
        trigger: Trigger::SongPart { song: "Glass Harbour".into(), part: "Bridge".into() },
        actions: vec![Action::RecallScene { name: "Wide".into() }],
    };
    c.call(Command::PutActionList { list }).unwrap();
    // A long tone, playing out of four channels at different levels.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    write_wav(&path, 48_000, 48_000 * 60);
    c.call(Command::LoadSoundClip { pad: Box::new(SoundPad::new("Tone", path.to_str().unwrap())) }).unwrap();
    let slots = slots(&mut c);
    let from = slots.iter().find(|s| s.name == "Soundboard").unwrap().first_input;
    let out = |name: &str| slots.iter().find(|s| s.name == name).unwrap().first_output;
    let (a, b) = (out("VASIO A"), out("VASIO B"));
    for (i, o, gain_db) in [(0, a, 6.0), (1, a + 1, 3.0), (0, b, -12.0), (1, b + 1, -20.0)] {
        c.call(Command::SetPoint { input: from + i, output: o, gain_db, mute: false, invert: false }).unwrap();
    }
    let Response::SoundPads(pads) = c.call(Command::ListSoundPads).unwrap() else { panic!("no pads") };
    c.call(Command::PlaySoundClip { id: pads[0].id }).unwrap();
    let small = (1100.0, 700.0);
    for (name, finish, (w, h)) in [
        ("stage", Finish::Graphite, small),
        ("stage-silver", Finish::Silver, small),
        ("stage-candy", Finish::Candy, small),
        ("stage-broadcast", Finish::Broadcast, small),
        ("stage-smallest", Finish::Graphite, (720.0, 420.0)),
        ("stage-full", Finish::Graphite, (1920.0, 1080.0)),
    ] {
        c.call(Command::SetSongPart { song: "Glass Harbour".into(), part: "Verse".into() }).unwrap();
        let mut h = open(finish, w, h);
        if name == "stage-full" {
            let root = eframe::egui::ViewportId::ROOT;
            h.input_mut().viewports.get_mut(&root).unwrap().fullscreen = Some(true);
            settle(&mut h);
        }
        h.key_press(eframe::egui::Key::Space);
        pump_until(&mut h, "the chorus", LONG, |h| h.query_by_label("Now: Glass Harbour, Chorus").is_some());
        for _ in 0..20 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        h.snapshot(name);
        let _errors = h.take_snapshot_results().into_inner();
    }
    let _ = c.call(Command::Shutdown);
}
