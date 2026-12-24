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

use confluence_api::{Command, DeviceKind, Response};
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
