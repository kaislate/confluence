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
use egui_kittest::kittest::{NodeT, Queryable};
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

    for (finish, tag) in [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Broadcast, "broadcast"),
        (Finish::Slate, "slate"),
    ] {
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
    // Playing a looped pad that still sounds stops it: let the first play end.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let _ = c.call(Command::PlaySoundClip { id: pad.id });
    for (finish, tag) in [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Candy, "candy"),
        (Finish::Broadcast, "broadcast"),
        (Finish::Slate, "slate"),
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

/// The Flow screen: a desk in use in every finish, a cable and a bus at hand,
/// what slides over it, the smallest and a large window, and forty modules.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_flow_in_pictures() {
    use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
    let only = std::env::var("FLOW_SHOTS").unwrap_or_default();
    let wanted = |tag: &str| only.is_empty() || only.split(',').any(|t| tag.starts_with(t));
    let d = EngineDir::new("flow-shots");
    d.add_test_plugin();
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["1:8x8", "2:4x4"] {
        c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: name.into() }).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    write_wav(&path, 48_000, 96_000);
    let mut pad = confluence_api::SoundPad::new("Loop", path.to_str().unwrap());
    pad.mode = confluence_api::PlayMode::Loop;
    let _ = c.call(Command::LoadSoundClip { pad: Box::new(pad) });
    let bus = |c: &mut confluence_client::Client, name: &str, effects: &[&str]| {
        let add = Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None };
        let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!("{name}") };
        for effect in effects {
            let source = confluence_api::EffectSource::Builtin { name: (*effect).into() };
            let to = BusRef::Id(ids[0]);
            let r = c.call(Command::InsertEffect { bus: to, position: 9, source, key: None }).unwrap();
            assert!(matches!(r, Response::EffectAdded { .. }), "{r:?}");
        }
    };
    bus(&mut c, "Voice", &["noise-gate", "equalizer", "compressor"]);
    bus(&mut c, "Echoes", &["tesseract-delay", "membrane-reverb"]);
    let all = slots(&mut c);
    let named = |n: &str| all.iter().find(|x| x.name == n).unwrap_or_else(|| panic!("{n}")).clone();
    let (a, b, voice, echoes) = (named("VASIO A"), named("VASIO B"), named("Voice"), named("Echoes"));
    let left = named("Soundboard").first_input;
    let mut route = |input: u32, output: u32, gain_db: f32, mute: bool, invert: bool| {
        let _ = c.call(Command::SetPoint { input, output, gain_db, mute, invert });
    };
    for k in 0..2 {
        route(left + k, voice.first_output + k, 0.0, false, false);
        route(voice.first_input + k, a.first_output + k, -3.0, false, false);
        route(voice.first_input + k, echoes.first_output + k, -9.0, false, false);
        route(echoes.first_input + k, b.first_output + k, 0.0, false, false);
        route(a.first_input + k, b.first_output + 2 + k, 0.0, true, false);
        route(left + k, b.first_output + 2 + k, -12.0, false, false);
    }
    route(a.first_input + 4, a.first_output + 5, 0.0, false, true);
    let id = c_state(&d).soundboard.pads[0].id;
    let _ = c.call(Command::PlaySoundClip { id });
    let open = |finish: Finish, w: f32, h_: f32| {
        let mut app = app_for(&d);
        app.set_finish(finish);
        app.inspector_open = false;
        let mut h = harness_sized(app, w, h_);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Flow").click();
        settle(&mut h);
        for _ in 0..40 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        h
    };
    for (finish, tag) in [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Candy, "candy"),
        (Finish::Broadcast, "broadcast"),
        (Finish::Slate, "slate"),
    ] {
        if wanted(tag) {
            let mut h = open(finish, 1500.0, 900.0);
            h.snapshot(format!("bench-{tag}"));
            let _errors = h.take_snapshot_results().into_inner();
        }
    }
    let shot = |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, tag: &str| {
        for _ in 0..8 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        h.snapshot(format!("bench-{tag}"));
        let _errors = h.take_snapshot_results().into_inner();
    };
    if wanted("cable") {
        let mut h = open(Finish::Graphite, 1500.0, 900.0);
        let at = h
            .query_all_by_label_contains("stereo route")
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Soundboard") && l.contains("VASIO B")))
            .map(|n| n.rect().center())
            .expect("the cable");
        h.event(Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
        shot(&mut h, "cable");
        h.key_press(Key::Enter);
        shot(&mut h, "cable-between");
    }
    if wanted("wire") {
        let mut h = open(Finish::Graphite, 1500.0, 900.0);
        let at = |h: &egui_kittest::Harness<'static, _>, part: &str| -> Pos2 {
            h.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("{part}")).rect().center()
        };
        let (p, q) = (at(&h, "Flow pair VASIO B"), at(&h, "Flow bus Echoes"));
        h.event(Event::PointerMoved(p));
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        h.step();
        for k in 1..=6 {
            h.event(Event::PointerMoved(p + (q - p) * (k as f32 / 6.0)));
            h.step();
        }
        shot(&mut h, "wire");
    }
    if wanted("moment") {
        // Frame by frame: arriving, a cable plugged in, one cut, a tile at hand.
        let mut h = harness_fast(app_for(&d));
        h.state_mut().inspector_open = false;
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        h.get_by_label("Flow").click();
        let still =
            |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, n: usize, tag: &str| {
                for _ in 0..n {
                    h.step();
                }
                h.snapshot(format!("bench-moment-{tag}"));
                let _errors = h.take_snapshot_results().into_inner();
            };
        still(&mut h, 22, "arrive");
        still(&mut h, 80, "rest");
        let at = |h: &egui_kittest::Harness<'static, _>, part: &str| -> Pos2 {
            h.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("{part}")).rect().center()
        };
        let (p, q) = (at(&h, "Flow pair VASIO B"), at(&h, "Flow pair Echoes"));
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        h.event(Event::PointerMoved(p));
        h.event(press(p, true));
        h.step();
        h.event(Event::PointerMoved(p + (q - p) * 0.5));
        h.step();
        h.event(Event::PointerMoved(q));
        h.step();
        h.event(press(q, false));
        still(&mut h, 9, "plug");
        still(&mut h, 60, "plugged");
        h.key_press(Key::Delete);
        still(&mut h, 8, "cut");
        let tile = at(&h, "Flow effect Compressor");
        h.event(Event::PointerMoved(tile - Vec2::new(60.0, 0.0)));
        still(&mut h, 7, "hover");
    }
    if wanted("help") {
        let mut h = open(Finish::Graphite, 1500.0, 900.0);
        h.get_by_label("Shortcuts").click();
        shot(&mut h, "help");
        h.key_press(Key::Escape);
        settle(&mut h);
        h.query_all_by_label_contains("Health").next().unwrap().click();
        shot(&mut h, "help-health");
    }
    if wanted("list") {
        // The list beside the bench, an instrument and what plays it, a
        // device in the tray and the stubs of its cables.
        let until = std::time::Instant::now() + LONG;
        let plugin = loop {
            if let Some(p) = c_state(&d).plugins.into_iter().find(|p| p.name == "Confluence Test Synth") {
                break p;
            }
            assert!(std::time::Instant::now() < until, "the scan");
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let source = confluence_api::EffectSource::Plugin { path: plugin.path, plugin_id: plugin.id };
        let to = vec![a.first_output + 2, a.first_output + 3];
        let add = Command::SpliceEffect { routes: vec![], from: vec![], to, source, name: "Lead".into() };
        assert!(matches!(c.call(add).unwrap(), Response::Added { .. }));
        for (finish, tag) in
            [(Finish::Graphite, "list"), (Finish::Slate, "list-slate"), (Finish::Silver, "list-silver")]
        {
            let mut h = open(finish, 1700.0, 950.0);
            h.get_by_label("List of things to add").click();
            settle(&mut h);
            h.query_all_by_label_contains("Flow output VASIO B").next().unwrap().click();
            settle(&mut h);
            h.key_press(Key::Delete);
            settle(&mut h);
            h.get_by_label("Fit all").click();
            settle(&mut h);
            h.get_by_label("Hidden devices").click();
            shot(&mut h, tag);
            h.get_by_label("Hidden devices").click();
            settle(&mut h);
            h.get_by_label_contains("Lead is played by").click();
            shot(&mut h, &format!("{tag}-keys"));
        }
    }
    if wanted("small") {
        let mut h = open(Finish::Graphite, 1100.0, 700.0);
        shot(&mut h, "small");
    }
    if wanted("large") {
        let mut h = open(Finish::Graphite, 1920.0, 1080.0);
        shot(&mut h, "large");
    }
    if wanted("many") {
        for n in 0..36u32 {
            bus(&mut c, &format!("Bus {n}"), if n % 3 == 0 { &["compressor"] } else { &[] });
        }
        let all = slots(&mut c);
        let buses: Vec<_> = all.iter().filter(|s| s.is_bus()).cloned().collect();
        for (n, b) in buses.iter().enumerate().skip(2) {
            let from = if n < 14 { left } else { buses[n - 12].first_input };
            for k in 0..2 {
                let (input, output) = (from + k, b.first_output + k);
                let _ = c.call(Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false });
            }
        }
        let mut h = open(Finish::Graphite, 1500.0, 900.0);
        shot(&mut h, "many");
    }
    // Eight buses of 16 with 36 routes from each to each after it: over 1,000.
    if wanted("thousand") {
        for n in 0..8 {
            let name = format!("Wide {n}");
            let add = Command::AddBus { name, channels: 16, first_input: None, first_output: None };
            assert!(matches!(c.call(add).unwrap(), Response::Added { .. }));
        }
        let wide: Vec<_> = slots(&mut c).into_iter().filter(|s| s.name.starts_with("Wide")).collect();
        for (n, from) in wide.iter().enumerate() {
            for k in 0..16 {
                let (input, output) = (left + k % 2, from.first_output + k);
                let _ = c.call(Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false });
            }
            for to in &wide[n + 1..] {
                let edits = (0..36).map(|k| {
                    let (input, output) = (from.first_input + k * 7 % 16, to.first_output + (k + k / 16) % 16);
                    Command::SetPoint { input, output, gain_db: -20.0, mute: false, invert: false }
                });
                let batch = Command::Batch { label: "many".into(), commands: edits.collect() };
                assert!(!matches!(c.call(batch).unwrap(), Response::Error { .. }));
            }
        }
        let mut h = open(Finish::Graphite, 1500.0, 900.0);
        shot(&mut h, "thousand");
    }
    let _ = c.call(Command::Shutdown);
}

fn c_state(d: &EngineDir) -> confluence_api::State {
    confluence_client::Subscription::connect(&d.pipe, LONG).unwrap().0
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
        (Finish::Slate, "slate", (1600.0, 960.0)),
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
    for (finish, tag) in [(Finish::Graphite, "graphite"), (Finish::Silver, "silver"), (Finish::Slate, "slate")] {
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
        ("stage-slate", Finish::Slate, small),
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

/// Whether the picture `name` is asked for: all are, unless `SHOTS` lists
/// parts of the names wanted (`SHOTS=desk-devices,settings`).
fn wanted(name: &str) -> bool {
    std::env::var("SHOTS").map_or(true, |s| s.split(',').any(|part| name.contains(part)))
}

/// A desk in use, screen by screen: every kind of device the test may open
/// (none of this PC's own), sound on its meters, the tool windows, and the
/// desk switched off and coming up.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_shell_in_pictures() {
    use confluence_api::{Action, ActionList, Setlist, Song, SoundPad, Trigger};
    use confluence_app::app::Screen;
    const EVERY: [(Finish, &str); 5] = [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Broadcast, "broadcast"),
        (Finish::Candy, "candy"),
        (Finish::Slate, "slate"),
    ];
    let shot = |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, name: &str| {
        h.snapshot(name);
        let _errors = h.take_snapshot_results().into_inner();
    };
    let d = EngineDir::new("shell-shots");
    // Off: every finish, and the smallest window.
    for (finish, tag) in EVERY {
        for (w, h_, size) in [(1200.0, 800.0, ""), (720.0, 420.0, "-smallest")] {
            let name = format!("off-{tag}{size}");
            if !wanted(&name) || (!size.is_empty() && finish != Finish::Graphite) {
                continue;
            }
            let mut app = app_for(&d);
            app.set_finish(finish);
            let mut h = harness_sized(app, w, h_);
            pump_until(&mut h, "Start engine", LONG, |h| h.query_by_label("Start engine").is_some());
            settle(&mut h);
            shot(&mut h, &name);
        }
    }
    let mut waiting = harness_sized(app_for(&d), 1200.0, 800.0);
    pump_until(&mut waiting, "Start engine", LONG, |h| h.query_by_label("Start engine").is_some());

    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut ok = |command: Command| {
        let r = c.call(command).unwrap();
        assert!(!matches!(r, Response::Error { .. }), "{r:?}");
        r
    };
    for name in ["1", "2:16x16", "3"] {
        ok(Command::AddDevice { kind: DeviceKind::Vasio, name: name.into() });
    }
    for (pos, kind, name) in [
        ("net-out:1", DeviceKind::NetSend, "127.0.0.1:9/Main:2"),
        ("vban-out:1", DeviceKind::VbanSend, "127.0.0.1:6980/Stream1:2:s24"),
    ] {
        ok(Command::FillPosition { pos: pos.parse().unwrap(), kind, name: name.into() });
    }
    ok(Command::AddBus { name: "Voice".into(), channels: 2, first_input: None, first_output: None });
    for name in ["Intro", "Verse", "Chorus", "Quiet end"] {
        ok(Command::SaveScene { name: name.into(), morph_ms: 1500 });
    }
    let songs = vec![Song { name: "Low Tide".into(), parts: vec!["Verse".into(), "Chorus".into()] }];
    ok(Command::PutSetlist { setlist: Setlist { songs } });
    let list = ActionList {
        name: "Bridge".into(),
        trigger: Trigger::SongPart { song: "Low Tide".into(), part: "Chorus".into() },
        actions: vec![Action::RecallScene { name: "Chorus".into() }],
    };
    ok(Command::PutActionList { list });
    // A tone at several levels.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    write_wav(&path, 48_000, 48_000 * 120);
    for (name, color) in [
        ("Tone", None),
        ("Airhorn", Some([0xff, 0x6b, 0x4a])),
        ("Applause", Some([0x9b, 0x6b, 0xff])),
        ("Rimshot", None),
    ] {
        let mut pad = SoundPad::new(name, path.to_str().unwrap());
        pad.color = color;
        ok(Command::LoadSoundClip { pad: Box::new(pad) });
    }
    let Response::SoundPads(pads) = ok(Command::ListSoundPads) else { panic!("no pads") };
    let Response::Slots(all) = ok(Command::ListSlots) else { panic!("no slots") };
    let named = |n: &str| all.iter().find(|s| s.name == n).unwrap().clone();
    let from = named("Soundboard").first_input;
    let (a, b) = (named("VASIO A"), named("VASIO B"));
    for k in 0..8u32 {
        let gain_db = 6.0 - 5.0 * k as f32;
        ok(Command::SetPoint {
            input: from + k % 2,
            output: a.first_output + k % 8,
            gain_db,
            mute: false,
            invert: false,
        });
        ok(Command::SetPoint { input: from + k % 2, output: b.first_output + k, gain_db, mute: false, invert: false });
    }
    ok(Command::PlaySoundClip { id: pads[0].id });

    if wanted("power-up") {
        pump_until(&mut waiting, "Live", LONG, |h| h.query_by_label("Live").is_some());
        for k in 1..=4 {
            shot(&mut waiting, &format!("power-up-{k}"));
            waiting.step();
        }
    }
    drop(waiting);

    let open = |finish: Finish, w: f32, h_: f32, screen: Screen, inspector: bool| {
        let mut app = app_for(&d);
        app.set_finish(finish);
        app.inspector_open = inspector;
        app.set_screen(screen);
        let mut h = harness_sized(app, w, h_);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        for _ in 0..8 {
            h.step();
        }
        h
    };
    let sizes = [(1100.0, 700.0, "-small"), (720.0, 420.0, "-smallest"), (1920.0, 1080.0, "-large")];
    for (screen, what) in [(Screen::Devices, "devices"), (Screen::Settings, "settings"), (Screen::Pairing, "pairing")] {
        let shots = EVERY
            .into_iter()
            .map(|(f, tag)| (f, 1400.0, 900.0, format!("desk-{what}-{tag}")))
            .chain(sizes.map(|(w, h, tag)| (Finish::Graphite, w, h, format!("desk-{what}{tag}"))));
        for (finish, w, h_, name) in shots {
            if wanted(&name) {
                let mut h = open(finish, w, h_, screen, false);
                shot(&mut h, &name);
            }
        }
    }
    // The inspector: a route, a device, nothing.
    for (finish, tag) in EVERY {
        for (what, label) in [("route", Some("Soundboard in 1 \u{2192} VASIO A out 1")), ("device", None)] {
            let name = format!("inspector-{what}-{tag}");
            if !wanted(&name) {
                continue;
            }
            let mut h = open(finish, 1200.0, 1100.0, Screen::Matrix, true);
            match label {
                Some(label) => h.get_by_label(label).click(),
                None => {
                    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::K);
                    settle(&mut h);
                    h.get_by_label("Find or route").type_text("VASIO B");
                    settle(&mut h);
                    h.key_press(eframe::egui::Key::Enter);
                }
            }
            for _ in 0..8 {
                h.step();
            }
            shot(&mut h, &name);
        }
    }
    // The tool windows, the picker and the palette.
    for (finish, tag) in EVERY {
        for (tool, what) in [
            ("Soundboard\u{2026}", "soundboard"),
            ("Actions\u{2026}", "actions"),
            ("Scripts\u{2026}", "scripts"),
            ("Scriptlets\u{2026}", "scriptlets"),
        ] {
            let name = format!("tool-{what}-{tag}");
            if wanted(&name) && (finish != Finish::Broadcast) {
                let mut h = open(finish, 1200.0, 800.0, Screen::Matrix, false);
                open_tool(&mut h, tool);
                for _ in 0..4 {
                    h.step();
                }
                shot(&mut h, &name);
            }
        }
        let name = format!("picker-{tag}");
        if wanted(&name) {
            let mut h = open(finish, 1200.0, 800.0, Screen::Devices, false);
            let bay = "WIN OUT 3 \u{b7} click to choose a device";
            h.get_by_label(bay).scroll_to_me();
            settle(&mut h);
            h.get_by_label(bay).click();
            for _ in 0..4 {
                h.step();
            }
            shot(&mut h, &name);
        }
        // What the pointer does: a unit's menu, and each kind of thing hovered.
        let name = format!("touch-menu-{tag}");
        if wanted(&name) {
            let mut h = open(finish, 1200.0, 800.0, Screen::Devices, false);
            h.get_by_label("Menu of VASIO A").click();
            for _ in 0..4 {
                h.step();
            }
            h.get_by_label("Rename channels\u{2026}").hover();
            settle(&mut h);
            shot(&mut h, &name);
        }
        for (what, label) in [("unit", "Channels of VASIO A"), ("tab", "Flow"), ("scene", "Scene Verse")] {
            let name = format!("touch-{what}-{tag}");
            if wanted(&name) && finish == Finish::Graphite {
                let mut h = open(finish, 1200.0, 800.0, Screen::Devices, false);
                h.get_by_label(label).hover();
                settle(&mut h);
                shot(&mut h, &name);
            }
        }
        let name = format!("palette-{tag}");
        if wanted(&name) {
            let mut h = open(finish, 1200.0, 800.0, Screen::Matrix, false);
            h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::K);
            settle(&mut h);
            settle(&mut h);
            shot(&mut h, &name);
        }
    }
    let _ = c.call(Command::Shutdown);
}

/// A plugin that was photographed, on the Flow bench and in its picker.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn a_photographed_plugin_in_flow() {
    let d = EngineDir::new("flow-photo");
    d.add_test_plugin();
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let until = |what: &str, done: &mut dyn FnMut() -> bool| {
        let from = std::time::Instant::now();
        while !done() {
            assert!(from.elapsed() < std::time::Duration::from_secs(60), "{what}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    until("the scan", &mut || !c_state(&d).plugins.is_empty());
    c.call(Command::TakePhotos { paths: Vec::new() }).unwrap();
    until("the photos", &mut || c_state(&d).library.photographing.is_none());
    let plugin = c_state(&d).plugins.into_iter().find(|p| p.id.ends_with("gain")).unwrap();
    let source = confluence_api::EffectSource::Plugin { path: plugin.path, plugin_id: plugin.id };
    let r = c.call(Command::SpliceEffect { routes: vec![], from: vec![], to: vec![], source, name: "Voice".into() });
    assert!(matches!(r, Ok(Response::Added { .. })), "{r:?}");
    let mut app = app_for(&d);
    app.inspector_open = false;
    let mut h = harness_sized(app, 1200.0, 800.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Flow").click();
    let wait = |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        for _ in 0..80 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    };
    wait(&mut h);
    h.snapshot("bench-photo");
    h.key_press(eframe::egui::Key::A);
    wait(&mut h);
    h.event(eframe::egui::Event::Text("test".into()));
    wait(&mut h);
    h.snapshot("bench-photo-picker");
    let _errors = h.take_snapshot_results().into_inner();
}
