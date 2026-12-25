//! The window, driven headlessly against the real engine.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use confluence_api::{BusRef, Command, DeviceKind, Response, SoundPad};
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;

const LONG: Duration = Duration::from_secs(15);

/// Adds VASIO instance `n` (a slot with 2 inputs and 2 outputs) and returns
/// its (first input, first output).
fn add_vasio(c: &mut confluence_client::Client, n: u32) -> (u32, u32) {
    let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: n.to_string() }).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    let letter = char::from(b'A' + n as u8 - 1);
    let s = slots(c).into_iter().find(|s| s.name == format!("VASIO {letter}")).unwrap();
    (s.first_input, s.first_output)
}

/// The engine's routes as (input, output).
fn engine_points(c: &mut confluence_client::Client) -> Vec<(u32, u32)> {
    match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p.into_iter().map(|p| (p.input, p.output)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_engine_can_be_started_from_the_window() {
    let d = EngineDir::new("start");
    let _cleanup = ShutdownOnDrop(d.pipe.clone());
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the not-running banner", LONG, |h| h.query_by_label("Engine not running").is_some());
    h.get_by_label("Start engine").click();
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
}

#[test]
fn opening_the_window_starts_the_engine_once_if_none_runs() {
    let d = EngineDir::new("start-with");
    let _cleanup = ShutdownOnDrop(d.pipe.clone());
    let mut app = app_for(&d);
    app.start_engine_if_none();
    let mut h = harness(app);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let shown = h.state().notices();
    assert!(shown.is_empty(), "{shown:?}");
    // A second window finds it, and starts none.
    let mut app = app_for(&d);
    app.start_engine_if_none();
    let mut second = harness(app);
    pump_until(&mut second, "Live too", LONG, |h| h.query_by_label("Live").is_some());
    assert!(!second.state().started_an_engine());
    // Stopped by hand, it stays stopped.
    client(&d).call(Command::Shutdown).unwrap();
    pump_until(&mut h, "it to be gone", LONG, |h| h.query_by_label("Live").is_none());
    let until = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.query_by_label("Live").is_none(), "it came back by itself");
}

#[test]
fn a_click_selects_a_cell_and_space_or_a_double_click_toggles_its_route() {
    let d = EngineDir::new("click");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 2";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    // A click selects, and routes nothing.
    h.get_by_role_and_label(Role::Button, cell).click();
    settle(&mut h);
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::Cell { input: i, output: o + 1 });
    std::thread::sleep(Duration::from_millis(600));
    settle(&mut h);
    assert!(h.state().point(i, o + 1).is_none() && !engine_points(&mut c).contains(&(i, o + 1)), "a click routed");
    // Space routes the selected cell.
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the route in the engine", LONG, |h| {
        h.state().point(i, o + 1).is_some() && engine_points(&mut c).contains(&(i, o + 1))
    });
    // A double-click removes it again. The harness clock moves 1/60 s per
    // frame whatever the wall clock does: let it pass egui's double-click
    // window, or the first click below pairs with the selecting click above
    // whenever the engine answered in few frames.
    for _ in 0..40 {
        h.step();
    }
    let node = h.get_by_role_and_label(Role::Button, cell);
    node.click();
    node.click();
    pump_until(&mut h, "the route gone from the engine", LONG, |h| {
        h.state().point(i, o + 1).is_none() && !engine_points(&mut c).contains(&(i, o + 1))
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn another_clients_route_appears_without_interaction() {
    let d = EngineDir::new("other");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0, mute: true, invert: false }).unwrap();
    pump_until(&mut h, "the other client's route", LONG, |h| {
        h.state().point(i, o).is_some_and(|p| p.gain_db == -6.0 && p.mute)
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_restarted_engine_is_followed() {
    let d = EngineDir::new("restart");
    let mut engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    c.call(Command::SetPoint { input: i, output: o, gain_db: 0.0, mute: false, invert: false }).unwrap();
    drop(c);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    engine.kill();
    // Both the badge ("Reconnecting (N s)") and the banner ("Reconnecting…") say it.
    pump_until(&mut h, "Reconnecting", LONG, |h| h.query_all_by_label_contains("Reconnecting").next().is_some());
    let _engine2 = Engine::spawn(&d);
    pump_until(&mut h, "Live again", LONG, |h| h.query_by_label("Live").is_some());
    pump_until(&mut h, "the journaled route", LONG, |h| h.state().point(i, o).is_some());
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_skin_folder_is_applied() {
    let d = EngineDir::new("skin");
    let skin = tempfile::tempdir().unwrap();
    image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]))
        .save_with_format(skin.path().join("cell_on.png"), image::ImageFormat::Png)
        .unwrap();
    std::fs::write(
        skin.path().join("skin.toml"),
        "name = \"Test\"\n[colors]\naccent = \"#ff0000\"\n[images]\ncell_routed = \"cell_on.png\"\n",
    )
    .unwrap();
    let mut h = harness(app_with_skin(&d, Some(skin.path().to_path_buf())));
    settle(&mut h);
    assert_eq!(h.state().look().skin.name, "Test");
    assert!(h.state().look().has_image("cell_routed"));
    assert!(h.query_by_label_contains("Skin:").is_none(), "no warnings");
}

#[test]
fn a_broken_skin_warns_and_the_window_still_works() {
    let d = EngineDir::new("badskin");
    let skin = tempfile::tempdir().unwrap();
    std::fs::write(skin.path().join("skin.toml"), "name = ").unwrap();
    let mut h = harness(app_with_skin(&d, Some(skin.path().to_path_buf())));
    pump_until(&mut h, "the skin warning", LONG, |h| h.query_by_label_contains("Skin:").is_some());
    assert_eq!(h.state().look().skin.name, "Built-in");
    pump_until(&mut h, "the banner", LONG, |h| h.query_by_label("Engine not running").is_some());
}

#[test]
fn the_inspector_shows_a_vasio_slots_idle_note() {
    let d = EngineDir::new("idle");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the slot header", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    h.get_by_label("VASIO A inputs").click();
    pump_until(&mut h, "the idle note", LONG, |h| h.query_by_label_contains("no DAW attached").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_inspector_edits_the_selected_route() {
    let d = EngineDir::new("inspect");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0, mute: false, invert: false }).unwrap();
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the routed cell", LONG, |h| {
        h.state().point(i, o).is_some() && h.query_by_role_and_label(Role::Button, cell).is_some()
    });
    // A click selects the cell and Space removes its route: the inspector shows its point panel.
    h.get_by_role_and_label(Role::Button, cell).click();
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "unrouted in the engine", LONG, |_| !engine_points(&mut c).contains(&(i, o)));
    pump_until(&mut h, "the point panel", LONG, |h| h.query_by_label("Route at 0 dB").is_some());
    settle(&mut h); // let the panel's layout settle before clicking in it
    h.get_by_label("Route at 0 dB").click();
    pump_until(&mut h, "routed again in the engine", LONG, |_| engine_points(&mut c).contains(&(i, o)));
    pump_until(&mut h, "the Mute checkbox", LONG, |h| h.query_by_label("Mute").is_some());
    settle(&mut h);
    h.get_by_label("Mute").click();
    pump_until(&mut h, "muted in the engine", LONG, |_| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p.iter().any(|p| (p.input, p.output, p.mute) == (i, o, true)),
        _ => false,
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_slot_can_be_removed_after_confirming() {
    let d = EngineDir::new("remove");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the slot header", LONG, |h| h.query_by_label("VASIO A outputs").is_some());
    h.get_by_label("VASIO A outputs").click();
    pump_until(&mut h, "the slot panel", LONG, |h| h.query_by_label("Remove slot…").is_some());
    click_when_still(&mut h, "Remove slot…");
    pump_until(&mut h, "the confirmation", LONG, |h| h.query_by_label_contains("routes are removed too").is_some());
    click_when_still(&mut h, "Remove");
    pump_until(&mut h, "the slot gone", LONG, |_| slots(&mut client(&d)).is_empty());
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_selection_removed_elsewhere_is_cleared() {
    let d = EngineDir::new("gone");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let id = slots(&mut c)[0].id;
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the slot header", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    h.get_by_label("VASIO A inputs").click();
    pump_until(&mut h, "selected", LONG, |h| h.state().selection() == confluence_app::matrix::Selection::Slot(id));
    c.call(Command::RemoveSlot { id }).unwrap();
    pump_until(&mut h, "the selection cleared", LONG, |h| {
        h.state().selection() == confluence_app::matrix::Selection::None
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_vasio_is_turned_on_from_the_devices_screen() {
    let d = EngineDir::new("devices");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    // Every position has its tray: a switched-off one shows its OFF pill.
    pump_until(&mut h, "VASIO C's tray", LONG, |h| h.query_by_label("Turn on VASIO C").is_some());
    h.get_by_label("Turn on VASIO C").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Turn on VASIO C").click();
    pump_until(&mut h, "the new slot", LONG, |_| slots(&mut client(&d)).iter().any(|s| s.name == "VASIO C"));
    pump_until(&mut h, "the notification", LONG, |h| h.query_by_label_contains("Turned on VASIO C").is_some());
    pump_until(&mut h, "its Turn off", LONG, |h| h.query_by_label("Turn off VASIO C").is_some());
    client(&d).call(Command::Shutdown).unwrap();
}

/// Adds VASIO A with 16 channels each way (a grid larger than a small window).
fn add_big_vasio(c: &mut confluence_client::Client) -> (u32, u32) {
    let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "1:16x16".into() }).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    let s = slots(c).into_iter().find(|s| s.name == "VASIO A").unwrap();
    (s.first_input, s.first_output)
}

#[test]
fn the_wheel_on_a_route_changes_gain_without_scrolling() {
    let d = EngineDir::new("wheel");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_big_vasio(&mut c);
    c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0, mute: false, invert: false }).unwrap();
    let mut h = harness_sized(app_for(&d), 520.0, 314.0);
    let cell = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the routed cell", LONG, |h| {
        h.state().point(i, o).is_some() && h.query_by_role_and_label(Role::Button, cell).is_some()
    });
    settle(&mut h);
    let before = h.get_by_role_and_label(Role::Button, cell).rect();
    h.hover_at(before.center());
    h.step();
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Line,
        delta: eframe::egui::vec2(0.0, -1.0),
        modifiers: Default::default(),
        phase: eframe::egui::TouchPhase::Move,
    });
    for _ in 0..20 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let after = h.get_by_role_and_label(Role::Button, cell).rect();
    assert_eq!(before, after, "the grid did not scroll");
    pump_until(&mut h, "one step down in the engine", LONG, |_| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p.iter().any(|p| (p.input, p.output) == (i, o) && (p.gain_db - -7.0).abs() < 1e-4),
        _ => false,
    });
    c.call(Command::Shutdown).unwrap();
}

/// A cell scrolled partly under the sticky headers must not take clicks (or
/// hovers) there: the header's channel numbers would otherwise toggle a route
/// the user cannot see.
#[test]
fn cells_under_the_sticky_headers_cannot_be_hit() {
    let d = EngineDir::new("headers");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_big_vasio(&mut c);
    let mut h = harness_sized(app_for(&d), 520.0, 300.0);
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    settle(&mut h);
    // Scroll by a part of a cell, with the pointer on the row header (not a cell).
    h.hover_at(h.get_by_label("VASIO A inputs").rect().center());
    h.step();
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: eframe::egui::vec2(-25.0, -25.0),
        modifiers: Default::default(),
        phase: eframe::egui::TouchPhase::Move,
    });
    for _ in 0..20 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    // The minimap fills the corner where the headers meet.
    let corner = h.get_by_label("Matrix overview").rect();
    let (header_bottom, header_right) = (corner.max.y, corner.max.x);
    let cells: Vec<_> = h.query_all_by_label_contains(" → ").map(|n| n.rect()).collect();
    assert!(!cells.is_empty());
    for r in cells {
        assert!(
            r.min.y >= header_bottom - 0.5 && r.min.x >= header_right - 0.5,
            "a cell reaches under a header: {r:?}"
        );
    }
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_first_edit_after_an_engine_restart_works() {
    let d = EngineDir::new("restart-edit");
    let mut engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    drop(c);
    let mut h = harness(app_for(&d));
    let first = "VASIO A in 1 → VASIO A out 1";
    let second = "VASIO A in 2 → VASIO A out 2";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, first).is_some());
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, first).click();
    h.key_press(eframe::egui::Key::Space); // the worker now holds a connection
    pump_until(&mut h, "the first route", LONG, |_| engine_points(&mut client(&d)).contains(&(i, o)));
    engine.kill();
    pump_until(&mut h, "Reconnecting", LONG, |h| h.query_all_by_label_contains("Reconnecting").next().is_some());
    let _engine2 = Engine::spawn(&d);
    pump_until(&mut h, "Live again", LONG, |h| h.query_by_label("Live").is_some());
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, second).click();
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the edit's outcome", LONG, |h| {
        h.query_by_label_contains("lost the engine").is_some()
            || engine_points(&mut client(&d)).contains(&(i + 1, o + 1))
    });
    assert!(h.query_by_label_contains("lost the engine").is_none(), "the edit failed on the old connection");
    client(&d).call(Command::Shutdown).unwrap();
}

/// While the engine is away the grid is read-only, but cells can still be
/// selected to look at them in the inspector (as slot headers can).
#[test]
fn cells_can_be_selected_while_disconnected() {
    let d = EngineDir::new("offline-select");
    let mut engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    drop(c);
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    engine.kill();
    pump_until(&mut h, "Reconnecting", LONG, |h| h.query_all_by_label_contains("Reconnecting").next().is_some());
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, cell).click();
    settle(&mut h);
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::Cell { input: i, output: o });
    assert!(h.state().point(i, o).is_none(), "no edit while disconnected");
}

/// A press that moves more than 3 px before release is not a click (spec
/// §4.1), so a small wobble on a cell never toggles its route.
#[test]
fn a_press_that_moves_more_than_three_pixels_is_not_a_click() {
    use eframe::egui::{Event, PointerButton};
    let d = EngineDir::new("click-dist");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    settle(&mut h);
    let p = h.get_by_role_and_label(Role::Button, cell).rect().center();
    let q = p + eframe::egui::vec2(0.0, 4.0);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    h.event(Event::PointerMoved(p));
    h.event(button(p, true));
    h.step();
    h.event(Event::PointerMoved(q));
    h.step();
    h.event(button(q, false));
    for _ in 0..20 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().point(i, o).is_none(), "a 4 px wobble routed the cell");
    assert!(!engine_points(&mut c).contains(&(i, o)));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_insert_bus_is_added_routed_and_cannot_loop() {
    let d = EngineDir::new("bus");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, _) = add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the bus row", LONG, |h| h.query_by_label("Add insert bus").is_some());
    // The list also holds this PC's real devices: bring the row into view first.
    h.get_by_label("Add insert bus").scroll_to_me();
    settle(&mut h);
    h.get_by(|n| n.placeholder() == Some("Bus name")).click();
    settle(&mut h);
    h.get_by(|n| n.placeholder() == Some("Bus name")).type_text("Verb");
    settle(&mut h);
    let r = h.get_by_label("Add insert bus").rect();
    assert!(r.min.y >= 0.0 && r.max.y <= 800.0, "the button is on screen: {r:?}");
    h.get_by_label("Add insert bus").click();
    pump_until(&mut h, "the bus slot", LONG, |_| slots(&mut client(&d)).iter().any(|s| s.is_bus() && s.name == "Verb"));
    pump_until(&mut h, "the notification", LONG, |h| h.query_by_label_contains("Added insert bus Verb").is_some());
    let bus = slots(&mut c).into_iter().find(|s| s.is_bus()).unwrap();
    h.get_by_label("Matrix").click();

    let send = "VASIO A in 1 → Verb send 1";
    pump_until(&mut h, "the send cell", LONG, |h| h.query_by_role_and_label(Role::Button, send).is_some());
    h.get_by_role_and_label(Role::Button, send).click();
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the send route", LONG, |_| engine_points(&mut c).contains(&(i, bus.first_output)));
    settle(&mut h);
    let looped = "Verb return 1 → Verb send 1";
    h.get_by_role_and_label(Role::Button, looped).click();
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the loop error", LONG, |h| h.query_by_label_contains("back into itself").is_some());
    pump_until(&mut h, "no loop route", LONG, |h| h.state().point(bus.first_input, bus.first_output).is_none());
    assert!(!engine_points(&mut c).contains(&(bus.first_input, bus.first_output)));
    c.call(Command::Shutdown).unwrap();
}

/// From the menu of a knob to the engine and back: a macro moves it, a
/// modulator goes round it, and one undo takes the modulator away.
#[test]
fn a_knob_is_linked_to_a_macro_and_a_modulator_on_the_rack() {
    let d = EngineDir::new("macros");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "Voice".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = ids[0];
    c.call(Command::LoadBuiltin { bus: BusRef::Id(bus), name: "limiter".into() }).unwrap();
    let state = || match client(&d).call(Command::Subscribe).unwrap() {
        Response::Snapshot(s) => s,
        other => panic!("{other:?}"),
    };
    let ceiling = || state().bus_chains[0].effects[0].plugin.params[1].clone();
    let before = ceiling();
    let mut h = harness_sized(app_for(&d), 1_280.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Rack").click();
    pump_until(&mut h, "the macros", LONG, |h| h.query_by_label("Macro 1").is_some());
    let pick = |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, menu: &str, item: &str| {
        settle(h);
        h.get_by_label("Ceiling").click_secondary();
        settle(h);
        h.get_by_label_contains(menu).click();
        settle(h);
        h.get_by_role_and_label(Role::Button, item).click();
        settle(h);
    };
    pick(&mut h, "Macro \u{23f5}", "Macro 2");
    pump_until(&mut h, "the link", LONG, |_| {
        state().bus_controls.first().is_some_and(|b| b.macros[1].links.len() == 1)
    });
    assert_eq!(ceiling().value, before.value, "linking moves nothing");
    h.get_by_label("Macro 2").focus();
    settle(&mut h);
    for _ in 0..5 {
        h.key_press(eframe::egui::Key::ArrowDown);
        settle(&mut h);
    }
    pump_until(&mut h, "the parameter to follow", LONG, |_| ceiling().value < before.value);
    pick(&mut h, "Modulate \u{23f5}", "New LFO");
    pump_until(&mut h, "the modulator", LONG, |_| state().bus_controls[0].modulators[0].is_some());
    pump_until(&mut h, "its tile", LONG, |h| h.query_by_label("Modulator 1: LFO").is_some());
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::Z);
    pump_until(&mut h, "one undo", LONG, |_| state().bus_controls[0].modulators[0].is_none());
    assert_eq!(state().bus_controls[0].macros[1].links.len(), 1, "the macro stays");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_plugin_is_loaded_from_the_picker_and_its_gain_set() {
    use eframe::egui::accesskit::{Action as AkAction, ActionData, ActionRequest};
    let d = EngineDir::new("plugin");
    d.add_test_plugin();
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = ids[0];
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the bus header", LONG, |h| h.query_by_label("FX outputs").is_some());
    h.get_by_label("FX outputs").click();
    pump_until(&mut h, "the bus panel", LONG, |h| h.query_by_label("Load plugin…").is_some());
    h.get_by_label("Load plugin…").click();
    settle(&mut h);
    // The picker follows the engine's scan, which may still be running.
    pump_until(&mut h, "the plugin in the picker", LONG, |h| h.query_by_label("Load Confluence Test Gain").is_some());
    settle(&mut h);
    // Every built-in effect is listed above the scanned plugins, so the
    // plugin's row can sit below the picker's scroll view: filter to it (its
    // own name, not its vendor, which every built-in shares).
    h.get_by(|n| n.placeholder() == Some("Filter")).click();
    h.get_by(|n| n.placeholder() == Some("Filter")).type_text("Test Gain");
    settle(&mut h);
    h.get_by_label("Load Confluence Test Gain").click();
    pump_until(&mut h, "the plugin on the bus", LONG, |h| h.query_by_label("Confluence Test Gain").is_some());
    pump_until(&mut h, "the Gain slider", LONG, |h| h.query_by_label("Gain").is_some());
    let (target_node, target_tree) = h.get_by_label("Gain").accesskit_node().locate();
    h.event(eframe::egui::Event::AccessKitActionRequest(ActionRequest {
        action: AkAction::SetValue,
        target_node,
        target_tree,
        data: Some(ActionData::NumericValue(-6.0)),
    }));
    pump_until(&mut h, "the engine's new gain", LONG, |_| {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.bus_plugins.iter().any(|p| p.bus == bus && p.params.first().is_some_and(|q| q.value == -6.0))
    });
    pump_until(&mut h, "the plugin's text", LONG, |h| h.query_by_label("-6.0 dB").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_plugins_editor_is_opened_and_closed_from_the_window() {
    let d = EngineDir::new("editor");
    d.add_test_plugin();
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let path = d.clap_dir().join("ConfluenceTest.clap").display().to_string();
    let load = Command::LoadPlugin {
        bus: confluence_api::BusRef::Id(ids[0]),
        path,
        plugin_id: "dev.confluence.test.gain".into(),
    };
    assert!(matches!(c.call(load).unwrap(), Response::Applied { .. }));
    let open = |want: bool| {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.bus_plugins.first().is_some_and(|p| p.editor_open == want)
    };
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the bus header", LONG, |h| h.query_by_label("FX outputs").is_some());
    h.get_by_label("FX outputs").click();
    pump_until(&mut h, "the Show editor button", LONG, |h| h.query_by_label("Show editor").is_some());
    settle(&mut h); // the plugin section is laid out on its first frame; click once it has settled
    h.get_by_label("Show editor").click();
    let deadline = std::time::Instant::now() + LONG;
    while !open(true) {
        if std::time::Instant::now() > deadline {
            // Say why: what the engine answers when asked directly.
            let direct = c.call(Command::ShowEditor { bus: confluence_api::BusRef::Id(ids[0]) });
            panic!("the editor did not open from the window; asked directly the engine says {direct:?}");
        }
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    pump_until(&mut h, "the Close editor button", LONG, |h| h.query_by_label("Close editor").is_some());
    settle(&mut h);
    h.get_by_label("Close editor").click();
    pump_until(&mut h, "the editor closed", LONG, |_| open(false));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_scene_saved_from_the_bar_brings_a_route_back() {
    let d = EngineDir::new("scenes");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let set = |gain_db| Command::SetPoint { input: i, output: o, gain_db, mute: false, invert: false };
    assert!(matches!(c.call(set(-6.0)).unwrap(), Response::Applied { .. }));
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the scene bar", LONG, |h| h.query_by_label("+ Scene").is_some());
    h.get_by_label("+ Scene").click();
    pump_until(&mut h, "the scene form", LONG, |h| h.query_by_label("Save scene").is_some());
    h.get_by(|n| n.placeholder() == Some("Scene name")).click();
    settle(&mut h);
    h.get_by(|n| n.placeholder() == Some("Scene name")).type_text("Verse");
    settle(&mut h);
    h.get_by_label("Save scene").click();
    pump_until(&mut h, "the scene button", LONG, |h| h.query_by_label("Scene Verse").is_some());
    assert!(matches!(c.call(set(-30.0)).unwrap(), Response::Applied { .. }));
    settle(&mut h);
    h.get_by_label("Scene Verse").click();
    pump_until(&mut h, "the route back at −6 dB", LONG, |_| {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.points.iter().any(|p| (p.input, p.output) == (i, o) && p.gain_db == -6.0)
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_route_learns_a_midi_control_from_the_window() {
    let d = EngineDir::new("midi");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the cell", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    // A click selects the empty cell and Space routes it.
    h.get_by_role_and_label(Role::Button, cell).click();
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the route in the engine", LONG, |_| engine_points(&mut c).contains(&(i, o)));
    pump_until(&mut h, "the MIDI Learn button", LONG, |h| h.query_by_label("MIDI Learn").is_some());
    settle(&mut h);
    h.get_by_label("MIDI Learn").click();
    pump_until(&mut h, "learning", LONG, |h| h.query_by_label_contains("Move a control").is_some());
    // A control is moved (injected: no MIDI hardware in tests).
    let moved = Command::InjectMidi { device: "Test Controller".into(), bytes: vec![0xB0, 21, 64] };
    assert!(matches!(c.call(moved).unwrap(), Response::Applied { .. }));
    pump_until(&mut h, "the binding", LONG, |h| h.query_by_label("CC 21 · ch 1 · Test Controller").is_some());
    settle(&mut h);
    h.get_by_label("Forget").click();
    pump_until(&mut h, "no binding in the engine", LONG, |_| {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.midi_bindings.is_empty()
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_script_is_written_in_the_window_and_runs_in_the_engine() {
    let d = EngineDir::new("scripts");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the Scripts button", LONG, |h| h.query_by_label("Tools").is_some());
    settle(&mut h);
    open_tool(&mut h, "Scripts…");
    pump_until(&mut h, "the scripts window", LONG, |h| h.query_by_label("New script").is_some());
    h.get_by_label("New script").click();
    pump_until(&mut h, "the editor", LONG, |h| h.query_by_label("Save script").is_some());
    h.get_by_label("Save script").click();
    let scripts = |d: &EngineDir| {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.scripts
    };
    pump_until(&mut h, "the script in the engine", LONG, |_| !scripts(&d).is_empty());
    let saved = &scripts(&d)[0];
    assert_eq!((saved.name.as_str(), &saved.status), ("Script 1", &confluence_api::ScriptStatus::Running));
    // The example toggles route 0 → 1 on note 36.
    let route = Command::SetPoint { input: 0, output: 1, gain_db: -6.0, mute: false, invert: false };
    assert!(matches!(c.call(route).unwrap(), Response::Applied { .. }));
    let pad = Command::InjectMidi { device: "Test Pad".into(), bytes: vec![0x90, 36, 100] };
    assert!(matches!(c.call(pad).unwrap(), Response::Applied { .. }));
    let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
    assert!(state.points.iter().any(|p| (p.input, p.output, p.mute) == (0, 1, true)), "{:?}", state.points);
    pump_until(&mut h, "running in the list", LONG, |h| h.query_by_label("running").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_stream_from_another_engine_is_received_from_its_net_in_picker() {
    use confluence_net::host::{NetHost, SendSpec};
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let d = EngineDir::new("net");
    let _engine = Engine::spawn_with(&d, &["--net-port", &port.to_string()]);
    let mut c = client(&d);
    // Another engine, played by this test: a stream to ours on loopback.
    let other = NetHost::start("127.0.0.1:0".parse().unwrap(), 77).unwrap();
    let dest = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let (mut side, _tx) = other.add_sender(SendSpec { dest, stream: "Guest".into(), channels: 2, rate: 48_000 });
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let block = confluence_core::buffer::PlanarBuffer::new(2, 256);
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                side.write(&block, 0);
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "NET IN 1", LONG, |h| h.query_by_label_contains("NET IN 1 · click").is_some());
    h.get_by_label_contains("NET IN 1 · click").scroll_to_me();
    settle(&mut h);
    h.get_by_label_contains("NET IN 1 · click").click();
    let add = "Receive 127.0.0.1/Guest";
    pump_until(&mut h, "the heard stream", LONG, |h| h.query_by_label(add).is_some());
    settle(&mut h);
    h.get_by_label(add).click();
    pump_until(&mut h, "the receive slot in the engine", LONG, |_| {
        slots(&mut c).iter().any(|s| s.device == "net-in:127.0.0.1/Guest" && s.inputs == 2)
    });
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    feeder.join().unwrap();
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_devices_colour_is_picked_in_the_inspector() {
    let d = EngineDir::new("colour");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the slot header", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    h.get_by_label("VASIO A inputs").click();
    let first = confluence_app::skin::Look::builtin().skin.slot_colors[0];
    let rgb = [first.r(), first.g(), first.b()];
    let swatch = format!("Colour #{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
    pump_until(&mut h, "the colour swatches", LONG, |h| h.query_by_label(&swatch).is_some());
    // The rack panel animates into place: click once the swatch stops moving.
    click_when_still(&mut h, &swatch);
    pump_until(&mut h, "the device coloured in the engine", LONG, |_| {
        slots(&mut c).iter().any(|s| s.name == "VASIO A" && s.color == Some(rgb))
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_skin_is_chosen_in_settings() {
    let d = EngineDir::new("skin");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the Settings screen", LONG, |h| h.query_by_label("Silver").is_some());
    h.get_by_label("Silver").click();
    settle(&mut h);
    assert_eq!(h.state().finish(), confluence_app::gear::skins::Finish::Silver);
    h.get_by_label("Slate").click();
    settle(&mut h);
    assert_eq!(h.state().finish(), confluence_app::gear::skins::Finish::Slate);
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_pairing_screen_shows_this_engines_fingerprint() {
    let d = EngineDir::new("pair");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Pairing").click();
    // The engine reports its identity over the same pipe the screen uses.
    let mut c = client(&d);
    let Response::Identity(info) = c.call(Command::Identity).unwrap() else { panic!() };
    pump_until(&mut h, "the fingerprint", LONG, |h| h.query_by_label(&info.fingerprint).is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_pairing_request_from_another_engine_appears_without_user_input() {
    let (da, db) = (EngineDir::new("peer-a"), EngineDir::new("peer-b"));
    let _ea = Engine::spawn(&da);
    let _eb = Engine::spawn(&db);
    let (mut ca, mut cb) = (client(&da), client(&db));
    let Response::Identity(ia) = ca.call(Command::Identity).unwrap() else { panic!() };
    let Response::Identity(ib) = cb.call(Command::Identity).unwrap() else { panic!() };
    // b starts pairing with a (a answers first contact while its window is
    // open); a's screen must show it on its own.
    ca.call(Command::OpenPairingWindow { seconds: 60 }).unwrap();
    cb.call(Command::StartPairing { address: ia.net.unwrap() }).unwrap();

    let mut h = harness(app_for(&da));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Pairing").click();
    pump_until(&mut h, "the request card", LONG, |h| h.query_by_label(&ib.fingerprint).is_some());
    ca.call(Command::Shutdown).unwrap();
    cb.call(Command::Shutdown).unwrap();
}

#[test]
fn the_devices_screen_shows_positions_and_vasio_a_is_on() {
    let d = EngineDir::new("screen");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    // The card's own label (its pills say "Turn off VASIO A" and so on).
    pump_until(&mut h, "the VASIO A card", LONG, |h| h.query_by_label_contains("VASIO A · ").is_some());
    assert!(h.query_by_label_contains("ASIO 1 · click to choose a device").is_some());
    assert!(h.query_by_label_contains("NO DAW").is_some());
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn turning_a_vasio_on_from_its_card_reaches_the_engine() {
    let d = EngineDir::new("vasio-on");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO B's Turn on", LONG, |h| h.query_by_label("Turn on VASIO B").is_some());
    h.get_by_label("Turn on VASIO B").click();
    pump_until(&mut h, "VASIO B in the engine", LONG, |_| slots(&mut c).iter().any(|s| s.name == "VASIO B"));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_empty_network_slot_is_filled_from_its_picker() {
    let d = EngineDir::new("fill");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "NET OUT 1", LONG, |h| h.query_by_label_contains("NET OUT 1 · click").is_some());
    // The network rows are at the bottom of the screen: bring the card into view.
    h.get_by_label_contains("NET OUT 1 · click").scroll_to_me();
    settle(&mut h);
    h.get_by_label_contains("NET OUT 1 · click").click();
    pump_until(&mut h, "the send picker", LONG, |h| {
        h.query_by(|n| n.placeholder() == Some("Address (ip:port)")).is_some()
    });
    h.get_by(|n| n.placeholder() == Some("Address (ip:port)")).click();
    h.get_by(|n| n.placeholder() == Some("Address (ip:port)")).type_text("127.0.0.1:9");
    h.get_by_label("Send here").click();
    pump_until(&mut h, "a send slot", LONG, |_| slots(&mut c).iter().any(|s| s.device.starts_with("net-out:")));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_vban_stream_is_added_from_the_network_section_and_shown_as_not_encrypted() {
    let d = EngineDir::new("vban");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VBAN OUT 1", LONG, |h| h.query_by_label_contains("VBAN OUT 1 · click").is_some());
    h.get_by_label_contains("VBAN OUT 1 · click").scroll_to_me();
    settle(&mut h);
    h.get_by_label_contains("VBAN OUT 1 · click").click();
    pump_until(&mut h, "the form", LONG, |h| h.query_by_label("Send as 24-bit").is_some());
    h.get_by_label("Send as 24-bit").click();
    settle(&mut h);
    assert!(h.query_by_label_contains("Not encrypted").is_some());
    h.get_by(|n| n.placeholder() == Some("Send to (IP address)")).click();
    settle(&mut h);
    h.get_by(|n| n.placeholder() == Some("Send to (IP address)")).type_text("127.0.0.1");
    settle(&mut h);
    h.get_by_label("Send stream").click();
    let device = "vban-out:127.0.0.1:6980/Stream1:2:s24";
    pump_until(&mut h, "the slot", LONG, |_| slots(&mut c).iter().any(|s| s.device == device && s.outputs == 2));
    pump_until(&mut h, "its card", LONG, |h| h.query_by_label("Turn off VBAN OUT 1").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn turning_a_vasio_off_asks_first() {
    let d = EngineDir::new("vasio-off");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO A's Turn off", LONG, |h| h.query_by_label("Turn off VASIO A").is_some());
    h.get_by_label("Turn off VASIO A").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Turn off VASIO A").click();
    pump_until(&mut h, "the question", LONG, |h| h.query_by_label_contains("Its routes are removed").is_some());
    assert!(slots(&mut c).iter().any(|s| s.name == "VASIO A"), "nothing happens before the answer");
    hover_click(&mut h, "Turn off");
    pump_until(&mut h, "VASIO A off", LONG, |_| !slots(&mut c).iter().any(|s| s.name == "VASIO A"));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_meter_style_is_chosen_in_settings() {
    let d = EngineDir::new("meter-style");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the meter choices", LONG, |h| h.query_by_label("Dot-matrix").is_some());
    for label in ["Dot-matrix", "Double line", "Show only custom names"] {
        h.get_by_label(label).scroll_to_me();
        click_when_still(&mut h, label);
    }
    settle(&mut h);
    let p = h.state().prefs();
    assert_eq!(p.meter.style, confluence_app::gear::oled_meter::MeterStyle::DotMatrix);
    assert!(p.meter.double_peak && p.only_custom_names);
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn devices_sit_in_sections_with_every_position_shown() {
    let d = EngineDir::new("bays");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the sections", LONG, |h| h.query_by_label("Hardware section: full").is_some());
    for sec in ["Windows", "Virtual", "Network", "Apps"] {
        assert!(h.query_by_label(&format!("{sec} section: full")).is_some(), "{sec}");
    }
    // No "+N more": the last position of each group has its tray.
    for tag in ["ASIO 8", "WIN IN 8", "WIN OUT 8", "NET OUT 4", "APP 4"] {
        assert!(h.query_by_label(&format!("{tag} \u{b7} click to choose a device")).is_some(), "{tag}");
    }
    assert!(h.query_by_label_contains("more").is_none(), "no expanders");
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_device_is_renamed_on_its_card() {
    let d = EngineDir::new("rename");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO A's name", LONG, |h| h.query_by_label("Rename VASIO A").is_some());
    h.get_by_label("Rename VASIO A").scroll_to_me();
    settle(&mut h);
    let name = h.get_by_label("Rename VASIO A");
    name.click();
    name.click();
    pump_until(&mut h, "the name field", LONG, |h| h.query_by(|n| n.placeholder() == Some("Custom name")).is_some());
    h.get_by(|n| n.placeholder() == Some("Custom name")).type_text("Ableton");
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "the name in the engine", LONG, |_| {
        slots(&mut c).iter().any(|s| s.name == "VASIO A" && s.label.as_deref() == Some("Ableton"))
    });
    pump_until(&mut h, "the name on the card", LONG, |h| h.query_by_label_contains("VASIO A · Ableton").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_channel_is_renamed_from_the_cards_meter() {
    let d = EngineDir::new("rename-ch");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO A's meter", LONG, |h| h.query_by_label("Channels of VASIO A").is_some());
    click_when_still(&mut h, "Channels of VASIO A");
    pump_until(&mut h, "the channel list", LONG, |h| h.query_by(|n| n.placeholder() == Some("DAW out 1")).is_some());
    h.get_by(|n| n.placeholder() == Some("DAW out 1")).click();
    h.get_by(|n| n.placeholder() == Some("DAW out 1")).type_text("Kick");
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "the channel name in the engine", LONG, |_| {
        slots(&mut c)
            .iter()
            .any(|s| s.name == "VASIO A" && s.input_labels.first().cloned().flatten().as_deref() == Some("Kick"))
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_device_is_hidden_from_the_meter_bridge_but_keeps_its_card() {
    let d = EngineDir::new("bridge-hide");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the bridge", LONG, |h| h.query_by_label("Meter bridge").is_some());
    assert!(h.query_by_label_contains("Bridge: VASIO A").is_some(), "VASIO A is on the bridge");
    h.get_by_label("Bridge channels").click();
    pump_until(&mut h, "the bridge menu", LONG, |h| h.query_by_label_contains("Show VASIO A").is_some());
    h.get_by_label_contains("Show VASIO A").click();
    pump_until(&mut h, "VASIO A off the bridge", LONG, |h| h.query_by_label_contains("Bridge: VASIO A").is_none());
    assert!(h.state().prefs().bridge.hidden_devices.contains("pos:vasio:A"));
    assert!(h.query_by_label_contains("VASIO A \u{b7} ").is_some(), "the card stays");
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_meter_bridge_pops_out_and_docks_back() {
    let d = EngineDir::new("popout");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the bridge", LONG, |h| h.query_by_label("Pop out meters").is_some());
    h.get_by_label("Pop out meters").click();
    pump_until(&mut h, "the meters window", LONG, |h| h.query_by_label("Dock meters").is_some());
    assert!(h.state().prefs().bridge.popped);
    settle(&mut h); // the frame it popped out on still drew the docked bridge
    assert!(h.query_by_label("Pop out meters").is_none(), "the docked bridge is hidden");
    h.get_by_label("Keep meters on top").click();
    settle(&mut h);
    assert!(h.state().prefs().bridge.pinned);
    h.get_by_label("Dock meters").click();
    pump_until(&mut h, "the docked bridge", LONG, |h| h.query_by_label("Pop out meters").is_some());
    assert!(!h.state().prefs().bridge.popped);
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_sixteen_channel_vasio_gets_a_double_card() {
    let d = EngineDir::new("double");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let on = |pos: &str, shape| Command::SetVirtual { pos: pos.parse().unwrap(), on: true, shape: Some(shape) };
    let r = c.call(on("vasio:B", (16, 16))).unwrap();
    assert!(matches!(r, Response::Applied { .. }), "VASIO B 16x16: {r:?}");
    assert!(matches!(c.call(on("vasio:A", (8, 8))).unwrap(), Response::Applied { .. }), "VASIO A 8x8");
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the meters", LONG, |h| h.query_by_label("Channels of VASIO B").is_some());
    settle(&mut h);
    let wide = h.get_by_label("Channels of VASIO B").rect().width();
    let narrow = h.get_by_label("Channels of VASIO A").rect().width();
    assert!(wide > narrow + 150.0, "16x16 takes a wider tray than 8x8: {wide} vs {narrow}");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn its_number_opens_settings_and_advanced_options_start_off() {
    let d = EngineDir::new("settings-screen");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1400.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    assert!(h.query_by_label("Settings…").is_none(), "no Settings window button any more");
    // Ctrl and its place among the tabs.
    let place = confluence_app::shell::TABS.iter().position(|(_, name)| *name == "Settings").unwrap() + 1;
    let key = eframe::egui::Key::from_name(&place.to_string()).unwrap();
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, key);
    pump_until(&mut h, "the Settings screen", LONG, |h| h.query_by_label("Enable advanced options").is_some());
    assert_eq!(h.state().screen(), confluence_app::app::Screen::Settings);
    assert!(!h.state().prefs().advanced);
    // The section list scrolls the pane into view (off-screen widgets take no clicks).
    h.get_by_label("Advanced section").click();
    for _ in 0..30 {
        h.step();
    }
    h.get_by_label("Enable advanced options").click();
    settle(&mut h);
    assert!(h.state().prefs().advanced);
    for label in [
        "Graphite",
        "Candy",
        "Silver",
        "Segments",
        "Solid",
        "Single line",
        "White",
        "Red",
        "Reduce motion",
        "Short bay titles",
        "Keep tails on scene changes",
    ] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn settings_work_without_an_engine() {
    let d = EngineDir::new("settings-offline");
    let mut h = harness(app_for(&d));
    for _ in 0..10 {
        h.step();
    }
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the Settings screen", LONG, |h| h.query_by_label("Candy").is_some());
    h.get_by_label("Candy").click();
    settle(&mut h);
    assert_eq!(h.state().finish(), confluence_app::gear::skins::Finish::Candy);
}

#[test]
fn the_app_picker_lists_apps_and_keeps_pid_entry_behind_advanced_options() {
    let d = EngineDir::new("app-picker");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let open_picker = |h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        h.get_by_label("Devices").click();
        pump_until(h, "APP 1", LONG, |h| h.query_by_label_contains("APP 1 \u{b7} click").is_some());
        h.get_by_label_contains("APP 1 \u{b7} click").scroll_to_me();
        settle(h);
        h.get_by_label_contains("APP 1 \u{b7} click").click();
        pump_until(h, "the app list", LONG, |h| {
            h.query_by(|n| n.placeholder() == Some("Filter apps\u{2026}")).is_some()
        });
    };
    open_picker(&mut h);
    // This test process has no window, but the list fills from what is running.
    pump_until(&mut h, "a running app", LONG, |h| h.query_all_by_label_contains("Capture ").next().is_some());
    assert!(h.query_by(|n| n.placeholder() == Some("process name or PID")).is_none(), "PID entry is advanced");
    assert!(h.query_by_label("Advanced: capture by process name or PID").is_none());
    h.key_press(eframe::egui::Key::Escape);
    settle(&mut h);
    // Switch advanced options on, and the PID entry is there.
    h.get_by_label("Settings").click();
    pump_until(&mut h, "Settings", LONG, |h| h.query_by_label("Advanced section").is_some());
    h.get_by_label("Advanced section").click();
    for _ in 0..30 {
        h.step();
    }
    h.get_by_label("Enable advanced options").click();
    settle(&mut h);
    open_picker(&mut h);
    // The popover settles once its list is in (it opens upward here).
    pump_until(&mut h, "the list again", LONG, |h| h.query_all_by_label_contains("Capture ").next().is_some());
    settle(&mut h);
    h.get_by_label("Advanced: capture by process name or PID").click();
    pump_until(&mut h, "the PID entry", LONG, |h| {
        h.query_by(|n| n.placeholder() == Some("process name or PID")).is_some()
    });
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn leaving_the_devices_screen_stops_the_app_list() {
    let d = EngineDir::new("app-list-stop");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "APP 1", LONG, |h| h.query_by_label_contains("APP 1 \u{b7} click").is_some());
    h.get_by_label_contains("APP 1 \u{b7} click").scroll_to_me();
    settle(&mut h);
    h.get_by_label_contains("APP 1 \u{b7} click").click();
    pump_until(&mut h, "the app list", LONG, |h| h.state().app_list_running());
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::Num1);
    settle(&mut h);
    assert!(!h.state().app_list_running(), "the reader stops when the Devices screen is left");
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn clicking_the_minimap_moves_the_grid_there() {
    let d = EngineDir::new("minimap");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_big_vasio(&mut c);
    let mut h = harness_sized(app_for(&d), 520.0, 300.0);
    pump_until(&mut h, "the minimap", LONG, |h| h.query_by_label("Matrix overview").is_some());
    settle(&mut h);
    assert_eq!(h.state().matrix_scroll(), eframe::egui::Vec2::ZERO);
    // Bottom-right of the map: the end of the matrix.
    let at = h.get_by_label("Matrix overview").rect().max - eframe::egui::vec2(10.0, 10.0);
    h.hover_at(at);
    h.step();
    for pressed in [true, false] {
        h.event(eframe::egui::Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    pump_until(&mut h, "the grid to scroll", LONG, |h| {
        let o = h.state().matrix_scroll();
        o.x > 0.0 && o.y > 0.0
    });
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_wheel_scrolls_while_the_mouse_is_held_in_the_minimap() {
    let d = EngineDir::new("minimap-wheel");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_big_vasio(&mut c);
    let mut h = harness_sized(app_for(&d), 520.0, 360.0);
    pump_until(&mut h, "the minimap", LONG, |h| h.query_by_label("Matrix overview").is_some());
    settle(&mut h);
    // Press in the map's middle and keep holding: the view jumps there once.
    let at = h.get_by_label("Matrix overview").rect().center();
    h.hover_at(at);
    h.step();
    h.event(eframe::egui::Event::PointerButton {
        pos: at,
        button: eframe::egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    pump_until(&mut h, "the jump", LONG, |h| h.state().matrix_scroll().y > 0.0);
    for _ in 0..5 {
        h.step();
    }
    let jumped = h.state().matrix_scroll();
    // The wheel, still holding: the grid scrolls and stays scrolled.
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: eframe::egui::vec2(0.0, -60.0),
        modifiers: Default::default(),
        phase: eframe::egui::TouchPhase::Move,
    });
    for _ in 0..30 {
        h.step();
    }
    let after = h.state().matrix_scroll();
    assert!(after.y > jumped.y + 20.0, "the wheel was undone: {jumped:?} -> {after:?}");
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_press_and_the_wheel_in_one_frame_still_jump_the_view() {
    let d = EngineDir::new("minimap-press-wheel");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_big_vasio(&mut c);
    let mut h = harness_sized(app_for(&d), 520.0, 360.0);
    pump_until(&mut h, "the minimap", LONG, |h| h.query_by_label("Matrix overview").is_some());
    settle(&mut h);
    let at = h.get_by_label("Matrix overview").rect().center();
    h.hover_at(at);
    h.step();
    h.event(eframe::egui::Event::PointerButton {
        pos: at,
        button: eframe::egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: eframe::egui::vec2(0.0, -60.0),
        modifiers: Default::default(),
        phase: eframe::egui::TouchPhase::Move,
    });
    for _ in 0..10 {
        h.step();
    }
    // The wheel only moves down; the jump to the map's middle moves across too.
    assert!(h.state().matrix_scroll().x > 0.0, "the press was lost: {:?}", h.state().matrix_scroll());
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_minimap_rebuilds_its_dots_only_when_the_routes_change() {
    let d = EngineDir::new("minimap-dots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_big_vasio(&mut c);
    let mut h = harness_sized(app_for(&d), 520.0, 360.0);
    pump_until(&mut h, "the minimap", LONG, |h| h.query_by_label("Matrix overview").is_some());
    settle(&mut h);
    let built = h.state().minimap_builds();
    for _ in 0..20 {
        h.step();
    }
    assert_eq!(h.state().minimap_builds(), built, "idle frames reuse the dots");
    c.call(Command::SetPoint { input: 0, output: 0, gain_db: 0.0, mute: false, invert: false }).unwrap();
    pump_until(&mut h, "the new route's dot", LONG, |h| h.state().minimap_builds() > built);
    let after = h.state().minimap_builds();
    for _ in 0..20 {
        h.step();
    }
    assert_eq!(h.state().minimap_builds(), after);
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_window_buttons_sit_by_the_tools_and_work() {
    let d = EngineDir::new("chrome");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1400.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let (tools, min, max, close) = (
        h.get_by_label("Tools").rect(),
        h.get_by_label("Minimize").rect(),
        h.get_by_label("Maximize").rect(),
        h.get_by_label("Close").rect(),
    );
    assert!(tools.right() < min.left() && min.right() <= max.left() && max.right() <= close.left(), "in order");
    // Only the rail's controls block a window drag; the empty rail between them moves it.
    let blocked: Vec<eframe::egui::Rect> =
        h.ctx.data(|d| d.get_temp(eframe::egui::Id::new("title-blocked"))).unwrap_or_default();
    let inspector = h.get_by_label("Inspector").rect();
    let gap = eframe::egui::pos2(tools.left() - 30.0, tools.center().y);
    assert!(blocked.iter().any(|r| r.contains(inspector.center())), "{blocked:?}");
    assert!(!blocked.iter().any(|r| r.contains(gap)), "empty rail stays draggable: {blocked:?}");
    h.get_by_label("Maximize").click();
    h.step();
    let cmds = &h.output().viewport_output[&eframe::egui::ViewportId::ROOT].commands;
    assert!(cmds.contains(&eframe::egui::ViewportCommand::Maximized(true)), "{cmds:?}");
    client(&d).call(Command::Shutdown).unwrap();
}

/// Folds VASIO A's inputs by the chevron on its strip, once the given cell shows.
fn fold_vasio_a_inputs(h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>) {
    pump_until(h, "the fold chevron", LONG, |h| h.query_by_label("Fold VASIO A inputs").is_some());
    h.get_by_label("Fold VASIO A inputs").click();
    pump_until(h, "the folded line", LONG, |h| {
        h.query_by_role_and_label(Role::Button, "VASIO A, all inputs → VASIO A out 1").is_some()
    });
}

#[test]
fn a_band_folds_to_one_line_and_its_cell_shows_the_routes_behind_it() {
    let d = EngineDir::new("fold");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    c.call(Command::SetPoint { input: i + 1, output: o, gain_db: 0.0, mute: false, invert: false }).unwrap();
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "the route", LONG, |h| h.state().point(i + 1, o).is_some());
    fold_vasio_a_inputs(&mut h);
    assert!(h.query_by_role_and_label(Role::Button, "VASIO A in 2 → VASIO A out 1").is_none(), "its rows are gone");
    assert_eq!(h.state().prefs().layout.folded_inputs.len(), 1, "the fold is saved");
    assert!(h.query_by_label("Unfold VASIO A inputs").is_some());
    assert!(h.query_by_label("2 channels").is_some(), "the folded margin says what is inside");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_folded_cell_selects_its_block_and_routes_nothing_and_a_double_click_unfolds() {
    let d = EngineDir::new("fold-click");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    fold_vasio_a_inputs(&mut h);
    let cell = "VASIO A, all inputs → VASIO A out 1";
    h.get_by_role_and_label(Role::Button, cell).click();
    settle(&mut h);
    assert_eq!(
        h.state().selection(),
        confluence_app::matrix::Selection::Block { inputs: (i, i + 2), outputs: (o, o + 1) }
    );
    h.key_press(eframe::egui::Key::Space);
    std::thread::sleep(Duration::from_millis(600));
    settle(&mut h);
    assert!(engine_points(&mut c).is_empty(), "a folded cell routes nothing");
    for _ in 0..40 {
        h.step();
    }
    let node = h.get_by_role_and_label(Role::Button, cell);
    node.click();
    node.click();
    pump_until(&mut h, "the unfolded rows", LONG, |h| {
        h.query_by_role_and_label(Role::Button, "VASIO A in 2 → VASIO A out 1").is_some()
    });
    assert!(h.state().prefs().layout.folded_inputs.is_empty());
    assert_eq!(
        h.state().selection(),
        confluence_app::matrix::Selection::Cell { input: i, output: o },
        "unfolded, the block's selection is a plain cell again"
    );
    assert!(engine_points(&mut c).is_empty(), "unfolding routes nothing");
    c.call(Command::Shutdown).unwrap();
}

/// Presses at `from`, moves to `to` in steps and lets go.
fn drag(
    h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>,
    from: eframe::egui::Pos2,
    to: eframe::egui::Pos2,
) {
    drag_with(h, from, to, Default::default());
}

/// A drag with modifier keys held.
fn drag_with(
    h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>,
    from: eframe::egui::Pos2,
    to: eframe::egui::Pos2,
    modifiers: eframe::egui::Modifiers,
) {
    use eframe::egui::{Event, PointerButton};
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
    h.event(Event::ModifiersChanged(modifiers));
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    for k in 1..=8 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 8.0)));
        h.step();
    }
    h.event(button(to, false));
    h.step();
    h.event(Event::ModifiersChanged(Default::default()));
    h.step();
}

#[test]
fn a_band_is_dragged_to_a_new_place_and_the_order_is_saved() {
    let d = EngineDir::new("move-band");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    add_vasio(&mut c, 2);
    let mut h = harness(app_for(&d));
    let (a, b) = ("VASIO A in 1 → VASIO A out 1", "VASIO B in 1 → VASIO A out 1");
    pump_until(&mut h, "both devices", LONG, |h| h.query_by_role_and_label(Role::Button, b).is_some());
    settle(&mut h);
    let y =
        |h: &egui_kittest::Harness<'static, _>, cell: &str| h.get_by_role_and_label(Role::Button, cell).rect().top();
    assert!(y(&h, a) < y(&h, b), "VASIO A comes first by default");
    // Drag VASIO B's input strip above VASIO A's.
    let from = h.get_by_label("VASIO B inputs").rect().center();
    let to = h.get_by_label("VASIO A inputs").rect().center_top() - eframe::egui::vec2(0.0, 2.0);
    drag(&mut h, from, to);
    settle(&mut h);
    assert!(y(&h, b) < y(&h, a), "VASIO B moved above VASIO A");
    let order = &h.state().prefs().layout.matrix_inputs;
    assert_eq!(order.len(), 2, "the whole order is saved: {order:?}");
    assert!(order[0].contains('B') || order[0].ends_with(":2"), "{order:?}");
    // The strip's menu moves the outputs too.
    let (ao, bo) = ("VASIO A in 1 → VASIO A out 1", "VASIO A in 1 → VASIO B out 1");
    let x =
        |h: &egui_kittest::Harness<'static, _>, cell: &str| h.get_by_role_and_label(Role::Button, cell).rect().left();
    assert!(x(&h, ao) < x(&h, bo));
    h.get_by_label("VASIO A outputs").click_secondary();
    pump_until(&mut h, "the strip's menu", LONG, |h| h.query_by_label("Move to end").is_some());
    h.get_by_label("Move to end").click();
    settle(&mut h);
    assert!(x(&h, bo) < x(&h, ao), "VASIO A's outputs went to the end");
    c.call(Command::Shutdown).unwrap();
}

/// Double-clicks the node labelled `label`, past egui's double-click window
/// from any click before.
fn double_click(h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, label: &str) {
    for _ in 0..40 {
        h.step();
    }
    let node = h.get_by_label(label);
    node.click();
    node.click();
}

#[test]
fn a_device_is_renamed_from_its_matrix_strip() {
    let d = EngineDir::new("rename-strip");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "the strip", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    double_click(&mut h, "VASIO A inputs");
    pump_until(&mut h, "the name box", LONG, |h| h.query_by(|n| n.placeholder() == Some("VASIO A")).is_some());
    h.get_by(|n| n.placeholder() == Some("VASIO A")).type_text("Ableton");
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "the name in the engine", LONG, |_| {
        slots(&mut c).iter().any(|s| s.name == "VASIO A" && s.label.as_deref() == Some("Ableton"))
    });
    pump_until(&mut h, "the name on the strip", LONG, |h| h.query_by_label("Ableton inputs").is_some());
    // An empty name puts the device's own back.
    double_click(&mut h, "Ableton inputs");
    pump_until(&mut h, "the name box with the name in it", LONG, |h| {
        h.query_by(|n| n.role() == Role::TextInput && n.value().as_deref() == Some("Ableton")).is_some()
    });
    for _ in 0.."Ableton".len() {
        h.key_press(eframe::egui::Key::Backspace);
    }
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "the name cleared", LONG, |_| {
        slots(&mut c).iter().any(|s| s.name == "VASIO A" && s.label.is_none())
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_channel_is_renamed_from_the_matrix_margin() {
    let d = EngineDir::new("rename-margin");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "the channel's name", LONG, |h| h.query_by_label("VASIO A in 1").is_some());
    double_click(&mut h, "VASIO A in 1");
    pump_until(&mut h, "the name box", LONG, |h| h.query_by(|n| n.placeholder() == Some("DAW out 1")).is_some());
    h.get_by(|n| n.placeholder() == Some("DAW out 1")).type_text("Kick");
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "the channel name in the engine", LONG, |_| {
        slots(&mut c)
            .iter()
            .any(|s| s.name == "VASIO A" && s.input_labels.first().cloned().flatten().as_deref() == Some("Kick"))
    });
    // Esc leaves a name as it was.
    double_click(&mut h, "VASIO A out 2");
    pump_until(&mut h, "the output's name box", LONG, |h| {
        h.query_by(|n| n.placeholder() == Some("DAW in 2")).is_some()
    });
    h.get_by(|n| n.placeholder() == Some("DAW in 2")).type_text("Nope");
    h.key_press(eframe::egui::Key::Escape);
    settle(&mut h);
    assert!(h.query_by(|n| n.placeholder() == Some("DAW in 2")).is_none(), "the box closed");
    std::thread::sleep(Duration::from_millis(400));
    assert!(slots(&mut c).iter().all(|s| s.output_labels.iter().all(|l| l.is_none())), "nothing sent");
    c.call(Command::Shutdown).unwrap();
}

/// The Devices screen's card for `tag` ("VASIO A").
fn card_of(h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, tag: &str) -> eframe::egui::Rect {
    let prefix = format!("{tag} \u{b7} ");
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(&prefix))).rect()
}

#[test]
fn a_rename_box_closes_when_the_matrix_is_left() {
    let d = EngineDir::new("rename-leave");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "the strip", LONG, |h| h.query_by_label("VASIO A inputs").is_some());
    double_click(&mut h, "VASIO A inputs");
    pump_until(&mut h, "the name box", LONG, |h| h.query_by(|n| n.placeholder() == Some("VASIO A")).is_some());
    h.get_by_label("Devices").click();
    settle(&mut h);
    h.get_by_label("Matrix").click();
    settle(&mut h);
    assert!(h.query_by(|n| n.placeholder() == Some("VASIO A")).is_none(), "the box closed with the matrix");
    std::thread::sleep(Duration::from_millis(300));
    assert!(slots(&mut c).iter().all(|s| s.label.is_none()), "nothing was sent");
    c.call(Command::Shutdown).unwrap();
}

/// Opens the right-click menu of the tray tagged `tag` and clicks `item`.
fn menu_item(h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, tag: &str, item: &str) {
    let prefix = format!("{tag} \u{b7} ");
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(&prefix))).click_secondary();
    pump_until(h, "the tray's menu", LONG, |h| h.query_by_label(item).is_some());
    // A real pointer reaches the item before it presses it.
    let at = h.get_by_label(item).rect().center();
    h.event(eframe::egui::Event::PointerMoved(at));
    h.step();
    h.get_by_label(item).click();
}

/// Moves the pointer onto `label`, then clicks it (as a real mouse does).
fn hover_click(h: &mut egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, label: &str) {
    let at = h.get_by_label(label).rect().center();
    h.event(eframe::egui::Event::PointerMoved(at));
    h.step();
    h.get_by_label(label).click();
}

#[test]
fn a_section_cycles_full_compact_collapsed_and_is_saved() {
    use confluence_app::rack::SectionSize;
    let d = EngineDir::new("section-size");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the Apps rail", LONG, |h| h.query_by_label("Apps section: full").is_some());
    h.get_by_label("Apps section: full").scroll_to_me();
    settle(&mut h);
    let full = card_of(&h, "APP 1").height();
    h.get_by_label("Apps section: full").click();
    pump_until(&mut h, "compact", LONG, |h| h.query_by_label("Apps section: compact").is_some());
    settle(&mut h);
    assert!(card_of(&h, "APP 1").height() < full * 0.7, "compact trays are slimmer");
    assert_eq!(h.state().prefs().layout.section_sizes.get("Apps"), Some(&SectionSize::Compact));
    h.get_by_label("Apps section: compact").click();
    pump_until(&mut h, "collapsed", LONG, |h| h.query_by_label("Apps section: collapsed").is_some());
    settle(&mut h);
    assert!(h.query_by_label_contains("APP 1 \u{b7} ").is_none(), "no trays while collapsed");
    h.get_by_label("Apps section: collapsed").click();
    pump_until(&mut h, "full again", LONG, |h| h.query_by_label("Apps section: full").is_some());
    assert!(h.query_by_label("Windows section: full").is_some(), "other sections keep their size");
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_tray_is_picked_up_and_the_others_make_room_before_it_drops() {
    use eframe::egui::{pos2, Event, PointerButton};
    let d = EngineDir::new("drag-tray");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 2);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO B's tray", LONG, |h| h.query_by_label("Turn off VASIO B").is_some());
    h.get_by_label("Turn off VASIO B").scroll_to_me();
    settle(&mut h);
    let (a, b) = (card_of(&h, "VASIO A"), card_of(&h, "VASIO B"));
    assert!(a.left() < b.left());
    let before = slots(&mut c);
    // Pick VASIO B up by its sub-line and carry it over VASIO A's left half.
    let from = pos2(b.left() + 30.0, b.bottom() - 8.0);
    let to = pos2(a.left() + 30.0, a.bottom() - 8.0);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    for k in 1..=10 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 10.0)));
        h.step();
    }
    for _ in 0..30 {
        h.step();
    }
    // Held: VASIO A has slid aside to make room, nothing is saved yet.
    assert!(card_of(&h, "VASIO A").left() > a.left() + 50.0, "the others make room while it is held");
    assert!(!h.state().prefs().layout.cards.contains_key("vasio"), "nothing saved while held");
    h.event(button(to, false));
    settle(&mut h);
    assert!(card_of(&h, "VASIO B").left() < card_of(&h, "VASIO A").left(), "dropped before VASIO A");
    let order = h.state().prefs().layout.cards.get("vasio").cloned().unwrap_or_default();
    assert_eq!(order.first().map(String::as_str), Some("vasio:B"), "{order:?}");
    assert_eq!(slots(&mut c), before, "the engine is untouched");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_network_tray_is_switched_off_and_on_and_keeps_its_route() {
    let d = EngineDir::new("tray-off");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let pos: confluence_api::PosId = "net-out:1".parse().unwrap();
    let fill = Command::FillPosition { pos, kind: DeviceKind::NetSend, name: "127.0.0.1:9/Main:2".into() };
    assert!(matches!(c.call(fill).unwrap(), Response::Added { .. }));
    let net =
        |c: &mut confluence_client::Client| slots(c).into_iter().find(|s| s.device.starts_with("net-out:")).unwrap();
    let (i, o) = (add_vasio(&mut c, 2).0, net(&mut c).first_output);
    c.call(Command::SetPoint { input: i, output: o, gain_db: 0.0, mute: false, invert: false }).unwrap();
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "NET OUT 1's pill", LONG, |h| h.query_by_label("Turn off NET OUT 1").is_some());
    h.get_by_label("Turn off NET OUT 1").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Turn off NET OUT 1").click();
    pump_until(&mut h, "the stream off", LONG, |_| !net(&mut c).online);
    assert!(engine_points(&mut c).contains(&(i, o)), "its route is kept while off");
    assert_eq!(net(&mut c).first_output, o, "and its channels");
    pump_until(&mut h, "its Turn on", LONG, |h| h.query_by_label("Turn on NET OUT 1").is_some());
    hover_click(&mut h, "Turn on NET OUT 1");
    pump_until(&mut h, "the stream back", LONG, |_| net(&mut c).online);
    assert!(engine_points(&mut c).contains(&(i, o)), "its route is back with it");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_trays_led_is_its_power_switch_and_clips_clear_from_its_menu() {
    let d = EngineDir::new("led-switch");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Devices").click();
    pump_until(&mut h, "VASIO C's LED", LONG, |h| h.query_by_label("Turn on VASIO C").is_some());
    h.get_by_label("Turn on VASIO C").scroll_to_me();
    settle(&mut h);
    let led = h.get_by_label("Turn on VASIO C").rect();
    assert!(led.width() <= 16.0 && led.height() <= 16.0, "the switch is the LED, not a pill: {led:?}");
    let tray = card_of(&h, "VASIO C");
    assert!(led.left() < tray.left() + 24.0 && led.top() < tray.top() + 24.0, "top left of its tray");
    h.get_by_label("Turn on VASIO C").click();
    pump_until(&mut h, "VASIO C on", LONG, |_| slots(&mut c).iter().any(|s| s.name == "VASIO C"));
    pump_until(&mut h, "its LED turns it off", LONG, |h| h.query_by_label("Turn off VASIO C").is_some());
    menu_item(&mut h, "VASIO A", "Clear clips");
    settle(&mut h);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn sections_are_shown_and_hidden_from_settings() {
    let d = EngineDir::new("hide-sections");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the Devices switches", LONG, |h| h.query_by_label("Show Apps").is_some());
    h.get_by_label("Show Apps").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Show Apps").click();
    settle(&mut h);
    assert!(h.state().prefs().layout.hidden_sections.contains("Apps"));
    h.get_by_label("Devices").click();
    pump_until(&mut h, "the sections", LONG, |h| h.query_by_label("Windows section: full").is_some());
    assert!(h.query_by_label("Apps section: full").is_none(), "Apps is hidden");
    assert!(h.query_by_label_contains("APP 1 \u{b7} ").is_none());
    client(&d).call(Command::Shutdown).unwrap();
}

/// The rail's hierarchy: the current screen is the one lit choice, and the
/// Inspector and Scripts toggles latch (they report on/off) without being tabs.
#[test]
fn the_rails_toggles_latch_and_the_current_screen_is_the_selected_tab() {
    use eframe::egui::accesskit::Toggled;
    let d = EngineDir::new("latch");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let toggled = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, label: &str| {
        h.get_by_label(label).accesskit_node().toggled()
    };
    assert_eq!(toggled(&h, "Matrix"), Some(Toggled::True), "the current screen");
    assert_eq!(toggled(&h, "Devices"), Some(Toggled::False));
    assert_eq!(toggled(&h, "Inspector"), Some(Toggled::True), "open by default");
    assert_eq!(toggled(&h, "Tools"), Some(Toggled::False));
    h.get_by_label("Inspector").click();
    settle(&mut h);
    assert!(!h.state().inspector_open);
    assert_eq!(toggled(&h, "Inspector"), Some(Toggled::False));
    assert_eq!(toggled(&h, "Matrix"), Some(Toggled::True), "closing a panel changes no screen");
    h.get_by_label("Inspector").click();
    settle(&mut h);
    assert!(h.state().inspector_open);
    client(&d).call(Command::Shutdown).unwrap();
}

/// The selection is stated, not only drawn: the selected crosspoint and the
/// two channel names its sight line runs from report it, and nothing else does.
#[test]
fn a_selected_crosspoint_and_its_two_channels_report_the_selection() {
    use eframe::egui::accesskit::Toggled;
    let d = EngineDir::new("sight");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 2 \u{2192} VASIO A out 1";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    let toggled = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, label: &str| {
        h.get_by_role_and_label(Role::Button, label).accesskit_node().toggled()
    };
    assert_eq!(toggled(&h, cell), Some(Toggled::False));
    assert_eq!(toggled(&h, "VASIO A in 2"), Some(Toggled::False));
    h.get_by_role_and_label(Role::Button, cell).click();
    settle(&mut h);
    assert_eq!(toggled(&h, cell), Some(Toggled::True));
    assert_eq!(toggled(&h, "VASIO A in 2"), Some(Toggled::True), "its input's name");
    assert_eq!(toggled(&h, "VASIO A out 1"), Some(Toggled::True), "its output's name");
    assert_eq!(toggled(&h, "VASIO A in 1"), Some(Toggled::False));
    assert_eq!(toggled(&h, "VASIO A out 2"), Some(Toggled::False));
    assert_eq!(toggled(&h, "VASIO A in 1 \u{2192} VASIO A out 1"), Some(Toggled::False));
    // Esc clears it everywhere.
    h.key_press(eframe::egui::Key::Escape);
    settle(&mut h);
    assert_eq!(toggled(&h, cell), Some(Toggled::False));
    assert_eq!(toggled(&h, "VASIO A in 2"), Some(Toggled::False));
    c.call(Command::Shutdown).unwrap();
}

/// The inspector's route controls are a fader and two latches: the fader
/// sets the gain along its taper, and Invert latches the phase.
#[test]
fn the_flow_screen_shows_the_path_its_issues_and_ranked_outputs() {
    let d = EngineDir::new("flow");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let add = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus_id = ids[0];
    c.call(Command::SetPoint { input: i, output: o, gain_db: 0.0, mute: false, invert: false }).unwrap();
    let vasio_id = slots(&mut c).into_iter().find(|s| s.name == "VASIO A").unwrap().id;
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Flow").click();
    pump_until(&mut h, "the flow nodes", LONG, |h| h.query_by_label("Flow input VASIO A").is_some());
    assert!(h.query_by_label("Flow bus Verb").is_some());
    assert!(h.query_by_label("Flow output VASIO A").is_some());
    // What is wrong is on the module it is about, and all of it in the drawer.
    pump_until(&mut h, "the badge", LONG, |h| h.query_by_label_contains("Show bus: Verb: ").is_some());
    h.key_press(eframe::egui::Key::H);
    // The bus's two issues, each with the action that shows it.
    pump_until(&mut h, "the bus issues", LONG, |h| {
        h.query_all_by_label_contains("nothing sends to it").next().is_some()
    });
    assert!(h.query_all_by_label_contains("its return goes nowhere").next().is_some());
    // The outputs are ranked and the clock choice is stated.
    assert!(h.query_by_label_contains("Ranked output 1").is_some());
    assert!(h.query_by_label("MASTER CLOCK \u{b7} INTERNAL").is_some());
    // Clicking a node selects its slot.
    h.get_by_label("Flow input VASIO A").click();
    settle(&mut h);
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::Slot(vasio_id));
    // The issue's action focuses the bus.
    h.get_by_label("Show bus (Verb: nothing sends to it)").click();
    settle(&mut h);
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::Slot(bus_id));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_route_is_dragged_between_flow_ports() {
    let d = EngineDir::new("flow-drag");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "the rail", LONG, |h| h.query_by_label("Flow").is_some());
    h.get_by_label("Flow").click();
    let from = "Flow port VASIO A \u{b7} 1  DAW out 1";
    let to = "Flow port VASIO A \u{b7} 1  DAW in 1";
    pump_until(&mut h, "both ports", LONG, |h| h.query_by_label(from).is_some() && h.query_by_label(to).is_some());
    settle(&mut h);
    let (a, b) = (h.get_by_label(from).rect().center(), h.get_by_label(to).rect().center());
    drag(&mut h, a, b);
    pump_until(&mut h, "the route in the engine", LONG, |_| engine_points(&mut c).contains(&(i, o)));
    c.call(Command::Shutdown).unwrap();
}

type Desk = egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>;

/// The Flow screen of `d`'s engine, everything on it at rest.
fn flow_desk(d: &EngineDir) -> Desk {
    let mut h = harness_fast(app_for(d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Flow").click();
    pump_until(&mut h, "the modules", LONG, |h| h.query_by_label("Flow output VASIO A").is_some());
    flow_rest(&mut h);
    h
}

/// Until what arrived or moved stands still.
fn flow_rest(h: &mut Desk) {
    for _ in 0..70 {
        h.step();
    }
}

fn flow_at(h: &Desk, label: &str) -> eframe::egui::Pos2 {
    h.get_by_label(label).rect().center()
}

fn points_are(h: &mut Desk, c: &mut confluence_client::Client, what: &str, mut want: Vec<(u32, u32)>) {
    want.sort_unstable();
    let mut last = Vec::new();
    let t = std::time::Instant::now();
    loop {
        h.step();
        let mut now = engine_points(c);
        now.sort_unstable();
        if now == want {
            return;
        }
        last = if last == now { last } else { now };
        assert!(t.elapsed() < LONG, "{what}: {last:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn route(c: &mut confluence_client::Client, input: u32, output: u32) {
    let r = c.call(Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false }).unwrap();
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
}

/// The only cable's button.
fn the_cable(h: &Desk) -> eframe::egui::Pos2 {
    h.get_by_label_contains("stereo route").rect().center()
}

fn named(c: &mut confluence_client::Client, name: &str) -> Option<confluence_api::SlotState> {
    slots(c).into_iter().find(|s| s.name == name)
}

const OUT_1: &str = "Flow port VASIO A \u{b7} 1  DAW out 1";
const IN_1: &str = "Flow port VASIO A \u{b7} 1  DAW in 1";
const OUT_PAIR: &str = "Flow pair VASIO A \u{b7} 1  DAW out 1 + 2  DAW out 2";
const IN_PAIR: &str = "Flow pair VASIO A \u{b7} 1  DAW in 1 + 2  DAW in 2";

#[test]
fn shift_connects_the_stereo_pair_in_one_step_and_parts_it_again() {
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("flow-shift");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = flow_desk(&d);
    let (a, b) = (flow_at(&h, OUT_1), flow_at(&h, IN_1));
    drag_with(&mut h, a, b, Modifiers::SHIFT);
    points_are(&mut h, &mut c, "both channels", vec![(i, o), (i + 1, o + 1)]);
    // One step back takes both, one forward brings both.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    points_are(&mut h, &mut c, "undone", vec![]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    points_are(&mut h, &mut c, "redone", vec![(i, o), (i + 1, o + 1)]);
    flow_rest(&mut h);
    let (a, b) = (flow_at(&h, OUT_1), flow_at(&h, IN_1));
    drag_with(&mut h, a, b, Modifiers::SHIFT);
    points_are(&mut h, &mut c, "disconnected", vec![]);
    // The pair's own jacks need no key, and either end can be the first.
    flow_rest(&mut h);
    let (a, b) = (flow_at(&h, IN_PAIR), flow_at(&h, OUT_PAIR));
    drag(&mut h, a, b);
    points_are(&mut h, &mut c, "the pair", vec![(i, o), (i + 1, o + 1)]);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn keys_work_on_the_selected_cable_and_delete_removes_it() {
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("flow-delete");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    route(&mut c, i, o);
    route(&mut c, i + 1, o + 1);
    let mut h = flow_desk(&d);
    let at = the_cable(&h);
    h.event(eframe::egui::Event::PointerMoved(at));
    settle(&mut h);
    h.get_by_label_contains("stereo route").click();
    settle(&mut h);
    let state = |c: &mut confluence_client::Client| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p,
        other => panic!("{other:?}"),
    };
    h.key_press(Key::M);
    pump_until(&mut h, "both muted", LONG, |_| state(&mut c).iter().all(|p| p.mute));
    h.key_press(Key::I);
    pump_until(&mut h, "both inverted", LONG, |_| state(&mut c).iter().all(|p| p.invert));
    h.key_press(Key::ArrowDown);
    pump_until(&mut h, "both quieter", LONG, |_| state(&mut c).iter().all(|p| p.gain_db == -1.0));
    h.key_press(Key::Delete);
    points_are(&mut h, &mut c, "deleted", vec![]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    points_are(&mut h, &mut c, "back", vec![(i, o), (i + 1, o + 1)]);
    assert!(state(&mut c).iter().all(|p| p.mute && p.invert && p.gain_db == -1.0), "as it was");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_effect_goes_into_a_cable_and_deleting_the_bus_closes_it() {
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("flow-between");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    route(&mut c, i, o);
    route(&mut c, i + 1, o + 1);
    let mut h = flow_desk(&d);
    let at = the_cable(&h);
    h.event(eframe::egui::Event::PointerMoved(at));
    settle(&mut h);
    h.get_by_label_contains("stereo route").click();
    settle(&mut h);
    h.key_press(Key::Enter);
    pump_until(&mut h, "the picker", LONG, |h| h.query_by_label("Search to add").is_some());
    settle(&mut h);
    h.get_by_label("Search to add").type_text("compressor");
    settle(&mut h);
    h.key_press(Key::Enter);
    pump_until(&mut h, "the bus", LONG, |h| h.query_by_label("Flow bus Compressor").is_some());
    let bus = named(&mut c, "Compressor").expect("a bus");
    let (send, back) = (bus.first_output, bus.first_input);
    let through = vec![(i, send), (i + 1, send + 1), (back, o), (back + 1, o + 1)];
    points_are(&mut h, &mut c, "through the bus", through.clone());
    assert!(h.query_by_label("Flow effect Compressor on Compressor").is_some());
    // One step.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    points_are(&mut h, &mut c, "undone", vec![(i, o), (i + 1, o + 1)]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    points_are(&mut h, &mut c, "redone", through.clone());
    // Taken out, its path closes; that is one step too.
    pump_until(&mut h, "the bus again", LONG, |h| h.query_by_label("Flow bus Compressor").is_some());
    flow_rest(&mut h);
    h.get_by_label("Flow bus Compressor").click();
    settle(&mut h);
    h.key_press(Key::Delete);
    points_are(&mut h, &mut c, "healed", vec![(i, o), (i + 1, o + 1)]);
    assert!(named(&mut c, "Compressor").is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    points_are(&mut h, &mut c, "the bus is back", through);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_plug_is_moved_to_another_jack_and_dropped_on_the_bench_to_cut_the_cable() {
    let d = EngineDir::new("flow-plug");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "1:4x4".into() }).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    let vasio = named(&mut c, "VASIO A").unwrap();
    let (i, o) = (vasio.first_input, vasio.first_output);
    route(&mut c, i, o);
    let r = c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0, mute: false, invert: true }).unwrap();
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
    let mut h = flow_desk(&d);
    let at = flow_at(&h, "Cable into VASIO A, channel 1");
    let to = flow_at(&h, "Flow port VASIO A \u{b7} 3  DAW in 3");
    drag(&mut h, at, to);
    points_are(&mut h, &mut c, "moved", vec![(i, o + 2)]);
    let Response::Points(p) = c.call(Command::ListPoints).unwrap() else { panic!() };
    assert_eq!((p[0].gain_db, p[0].invert), (-6.0, true), "with its gain and polarity");
    flow_rest(&mut h);
    let at = flow_at(&h, "Cable into VASIO A, channel 3");
    drag(&mut h, at, eframe::egui::Pos2::new(600.0, 640.0));
    points_are(&mut h, &mut c, "cut", vec![]);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_effect_is_added_with_the_keyboard_and_typing_does_nothing_to_the_bench() {
    use eframe::egui::Key;
    let d = EngineDir::new("flow-keys");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    route(&mut c, i, o);
    route(&mut c, i + 1, o + 1);
    let mut h = flow_desk(&d);
    let at = the_cable(&h);
    h.event(eframe::egui::Event::PointerMoved(at));
    settle(&mut h);
    h.get_by_label_contains("stereo route").click();
    settle(&mut h);
    h.key_press(Key::A);
    pump_until(&mut h, "the picker", LONG, |h| h.query_by_label("Search to add").is_some());
    settle(&mut h);
    // Every one of these is a shortcut, but not in a text field.
    for key in [Key::M, Key::I, Key::B, Key::L, Key::Delete, Key::Backspace] {
        h.key_press(key);
        settle(&mut h);
    }
    h.get_by_label("Search to add").type_text("limiter");
    settle(&mut h);
    let Response::Points(p) = c.call(Command::ListPoints).unwrap() else { panic!() };
    assert_eq!(p.len(), 2);
    assert!(p.iter().all(|p| !p.mute && !p.invert), "{p:?}");
    h.key_press(Key::Enter);
    pump_until(&mut h, "the bus", LONG, |h| h.query_by_label("Flow bus Limiter").is_some());
    let bus = named(&mut c, "Limiter").unwrap();
    let (send, back) = (bus.first_output, bus.first_input);
    let through = vec![(i, send), (i + 1, send + 1), (back, o), (back + 1, o + 1)];
    points_are(&mut h, &mut c, "in the selected cable", through);
    // It is selected; Escape lets go of it, F1 shows the keys.
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::Slot(named(&mut c, "Limiter").unwrap().id));
    h.key_press(Key::Escape);
    settle(&mut h);
    assert_eq!(h.state().selection(), confluence_app::matrix::Selection::None);
    h.key_press(Key::F1);
    pump_until(&mut h, "the keys", LONG, |h| h.query_by_label("Close shortcuts").is_some());
    c.call(Command::Shutdown).unwrap();
}

/// The names of the effects on a bus, first to last.
fn chain_of(d: &EngineDir, bus: u32) -> Vec<String> {
    let Response::Snapshot(s) = client(d).call(Command::Subscribe).unwrap() else { panic!() };
    let chain = s.bus_chains.iter().find(|x| x.bus == bus);
    chain.map(|x| x.effects.iter().map(|e| e.plugin.info.name.clone()).collect()).unwrap_or_default()
}

#[test]
fn what_is_dragged_out_of_the_list_lands_where_it_is_let_go() {
    use eframe::egui::{Key, Pos2};
    let d = EngineDir::new("flow-drag-out");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = flow_desk(&d);
    let find = |h: &mut Desk, what: &str| {
        pump_until(h, "the list", LONG, |h| h.query_by_label("Search to add").is_some());
        settle(h);
        h.get_by_label("Search to add").type_text(what);
        settle(h);
    };
    // Onto the empty bench: a bus of its own.
    h.key_press(Key::A);
    find(&mut h, "compressor");
    let from = flow_at(&h, "Add Compressor");
    drag(&mut h, from, Pos2::new(640.0, 600.0));
    pump_until(&mut h, "its bus", LONG, |h| h.query_by_label("Flow bus Compressor").is_some());
    flow_rest(&mut h);
    let bus = named(&mut c, "Compressor").expect("a bus").id;
    // Onto that bus: behind what is there.
    h.key_press(Key::Escape);
    settle(&mut h);
    h.key_press(Key::A);
    find(&mut h, "limiter");
    let (from, to) = (flow_at(&h, "Add Limiter"), flow_at(&h, "Add an effect to Compressor"));
    drag(&mut h, from, to);
    pump_until(&mut h, "in the chain", LONG, |_| chain_of(&d, bus) == ["Compressor", "Limiter"]);
    // What is no effect can be dragged as well.
    flow_rest(&mut h);
    h.key_press(Key::A);
    find(&mut h, "new bus");
    let from = flow_at(&h, "Add New bus");
    drag(&mut h, from, Pos2::new(640.0, 640.0));
    pump_until(&mut h, "the empty bus", LONG, |h| h.query_by_label("Flow bus Bus 2").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_effect_is_dragged_out_of_its_chain_and_into_another() {
    use confluence_api::{BusRef, EffectSource};
    use eframe::egui::Pos2;
    let d = EngineDir::new("flow-extract");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let add = Command::AddBus { name: "Voice".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let voice = ids[0];
    for (k, name) in ["compressor", "limiter"].into_iter().enumerate() {
        let source = EffectSource::Builtin { name: name.into() };
        let c1 = Command::InsertEffect { bus: BusRef::Id(voice), position: k as u32, source, key: None };
        assert!(!matches!(c.call(c1).unwrap(), Response::Error { .. }));
    }
    let mut h = flow_desk(&d);
    pump_until(&mut h, "both", LONG, |h| h.query_by_label("Flow effect Limiter on Voice").is_some());
    flow_rest(&mut h);
    let from = flow_at(&h, "Flow effect Limiter on Voice");
    drag(&mut h, from, Pos2::new(900.0, 640.0));
    pump_until(&mut h, "its own bus", LONG, |h| h.query_by_label("Flow bus Limiter").is_some());
    let own = named(&mut c, "Limiter").expect("a bus").id;
    assert_eq!((chain_of(&d, voice), chain_of(&d, own)), (vec!["Compressor".to_string()], vec!["Limiter".to_string()]));
    // And back, into the other's chain.
    flow_rest(&mut h);
    let (from, to) = (flow_at(&h, "Flow effect Limiter on Limiter"), flow_at(&h, "Add an effect to Voice"));
    drag(&mut h, from, to);
    pump_until(&mut h, "moved", LONG, |_| chain_of(&d, voice) == ["Compressor", "Limiter"]);
    assert_eq!(chain_of(&d, own), Vec::<String>::new());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn an_instrument_added_to_the_bench_is_connected_and_played() {
    use eframe::egui::{Event, Key, PointerButton};
    let d = EngineDir::new("flow-synth");
    d.add_test_plugin();
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, _) = add_vasio(&mut c, 1);
    let pos = "net-out:1".parse().unwrap();
    let send = Command::FillPosition { pos, kind: DeviceKind::NetSend, name: "127.0.0.1:9/Main:2".into() };
    assert!(!matches!(c.call(send).unwrap(), Response::Error { .. }));
    let net = slots(&mut c).into_iter().find(|s| s.device.starts_with("net-out:")).unwrap().first_output;
    route(&mut c, i, net);
    let snapshot = |d: &EngineDir| {
        let Response::Snapshot(s) = client(d).call(Command::Subscribe).unwrap() else { panic!() };
        s
    };
    let t = std::time::Instant::now();
    while !snapshot(&d).plugins.iter().any(|p| p.name == "Confluence Test Synth") {
        assert!(t.elapsed() < LONG, "the scan");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut h = flow_desk(&d);
    h.key_press(Key::A);
    pump_until(&mut h, "the picker", LONG, |h| h.query_by_label("Search to add").is_some());
    settle(&mut h);
    h.get_by_label("Search to add").type_text("Test Synth");
    pump_until(&mut h, "it in the list", LONG, |h| h.query_by_label("Add Confluence Test Synth").is_some());
    h.get_by_label("Add Confluence Test Synth").click();
    const STRIP: &str = "Confluence Test Synth is played by: Any keyboard";
    pump_until(&mut h, "its keyboard", LONG, |h| h.query_by_label(STRIP).is_some());
    let bus = named(&mut c, "Confluence Test Synth").expect("a bus");
    // It is heard without another step.
    let back = bus.first_input;
    points_are(&mut h, &mut c, "connected", vec![(i, net), (back, net), (back + 1, net + 1)]);
    // A key of the screen plays it for as long as it is held.
    flow_rest(&mut h);
    h.get_by_label(STRIP).click();
    pump_until(&mut h, "the keys", LONG, |h| h.query_by_label("Keys to try the instrument with").is_some());
    flow_rest(&mut h);
    let at = h.get_by_label("Keys to try the instrument with").rect().center_bottom() - eframe::egui::vec2(0.0, 5.0);
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let voices = |d: &EngineDir| {
        let s = snapshot(d);
        let chain = s.bus_chains.iter().find(|x| x.bus == bus.id).unwrap();
        chain.effects[0].plugin.params.iter().find(|p| p.name == "Voices").unwrap().value
    };
    h.event(Event::PointerMoved(at));
    h.step();
    h.event(button(true));
    pump_until(&mut h, "a note", LONG, |_| voices(&d) == 1.0);
    h.event(button(false));
    pump_until(&mut h, "silence", LONG, |_| voices(&d) == 0.0);
    // Nothing plays it any more.
    h.get_by_label("Nothing").click();
    pump_until(&mut h, "off", LONG, |_| snapshot(&d).playing.input(bus.id).is_some_and(|i| i.off));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_scene_waits_for_a_midi_button_which_then_recalls_it() {
    let d = EngineDir::new("scene-button");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    for name in ["Verse", "Chorus"] {
        c.call(Command::SaveScene { name: name.into(), morph_ms: 0 }).unwrap();
    }
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the scenes", LONG, |h| h.query_by_label("Scene Verse").is_some());
    h.get_by_label("Scene Verse").click_secondary();
    settle(&mut h);
    h.get_by_label("Learn a MIDI button").click();
    pump_until(&mut h, "it waits", LONG, |h| h.query_by_label("Waiting for a MIDI button").is_some());
    let press = Command::InjectMidi { device: "Pads".into(), bytes: vec![0x99, 36, 100] };
    c.call(press.clone()).unwrap();
    pump_until(&mut h, "learned", LONG, |h| h.query_by_label("Waiting for a MIDI button").is_none());
    let current = |d: &EngineDir| {
        let Response::Snapshot(s) = client(d).call(Command::Subscribe).unwrap() else { panic!() };
        s.current_scene
    };
    c.call(Command::RecallScene { name: "Chorus".into() }).unwrap();
    c.call(press).unwrap();
    pump_until(&mut h, "recalled", LONG, |_| current(&d).as_deref() == Some("Verse"));
    h.get_by_label("Scene Verse").click_secondary();
    settle(&mut h);
    h.get_by_label("Forget Key C2 of Pads").click();
    pump_until(&mut h, "forgotten", LONG, |_| {
        let Response::Snapshot(s) = client(&d).call(Command::Subscribe).unwrap() else { panic!() };
        s.action_lists.is_empty()
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_device_is_hidden_and_shown_again_and_its_routes_stay() {
    use eframe::egui::Key;
    let d = EngineDir::new("flow-hide");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, _) = add_vasio(&mut c, 1);
    let (_, o) = add_vasio(&mut c, 2);
    route(&mut c, i, o);
    let mut h = flow_desk(&d);
    pump_until(&mut h, "both", LONG, |h| h.query_by_label("Flow output VASIO B").is_some());
    flow_rest(&mut h);
    h.get_by_label("Flow output VASIO B").click();
    settle(&mut h);
    h.key_press(Key::Delete);
    pump_until(&mut h, "gone", LONG, |h| h.query_by_label("Flow output VASIO B").is_none());
    assert!(h.query_by_label("Flow input VASIO B").is_none(), "the device is one");
    assert!(h.query_by_label("Flow output VASIO A").is_some());
    assert_eq!(engine_points(&mut c), [(i, o)], "it goes on working");
    assert!(named(&mut c, "VASIO B").is_some());
    // Its cable is a stub that names it, and brings it back.
    flow_rest(&mut h);
    h.get_by_label("Cable to hidden VASIO B").click();
    pump_until(&mut h, "back", LONG, |h| h.query_by_label("Flow output VASIO B").is_some());
    assert!(h.state().prefs().layout.hidden.is_empty());
    // From its menu, and back from the tray.
    flow_rest(&mut h);
    h.get_by_label("Flow input VASIO B").click_secondary();
    settle(&mut h);
    h.get_by_label_contains("Hide from the bench").click();
    pump_until(&mut h, "gone again", LONG, |h| h.query_by_label("Flow input VASIO B").is_none());
    h.get_by_label("Hidden devices").click();
    flow_rest(&mut h);
    h.get_by_label("Show VASIO B on the bench").click();
    pump_until(&mut h, "back again", LONG, |h| h.query_by_label("Flow input VASIO B").is_some());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_list_stays_open_beside_the_bench_and_an_effect_is_replaced() {
    let d = EngineDir::new("flow-shelf");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    route(&mut c, i, o);
    route(&mut c, i + 1, o + 1);
    let mut h = flow_desk(&d);
    h.get_by_label("List of things to add").click();
    pump_until(&mut h, "the list", LONG, |h| h.query_by_label("Put the list away").is_some());
    assert!(h.state().prefs().layout.flow_shelf);
    flow_rest(&mut h);
    // Dragged into the cable.
    h.get_by_label("Search to add").click();
    settle(&mut h);
    h.get_by_label("Search to add").type_text("compressor");
    settle(&mut h);
    let (from, to) = (flow_at(&h, "Add Compressor"), the_cable(&h));
    drag(&mut h, from, to);
    pump_until(&mut h, "its bus", LONG, |h| h.query_by_label("Flow bus Compressor").is_some());
    let bus = named(&mut c, "Compressor").unwrap();
    let (send, back) = (bus.first_output, bus.first_input);
    let through = vec![(i, send), (i + 1, send + 1), (back, o), (back + 1, o + 1)];
    points_are(&mut h, &mut c, "through it", through);
    assert!(h.query_by_label("Put the list away").is_some(), "still open");
    // Something else in its place.
    flow_rest(&mut h);
    h.get_by_label("Flow effect Compressor on Compressor").click_secondary();
    settle(&mut h);
    h.get_by_label("Replace the effect\u{2026}").click();
    settle(&mut h);
    let label = |h: &Desk| h.query_all_by_label("Search to add").count();
    pump_until(&mut h, "the picker", LONG, |h| label(h) == 2);
    settle(&mut h);
    h.event(eframe::egui::Event::Text("limiter".into()));
    settle(&mut h);
    h.key_press(eframe::egui::Key::Enter);
    pump_until(&mut h, "replaced", LONG, |_| chain_of(&d, bus.id) == ["Limiter"]);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_bus_dropped_on_a_cable_with_shift_goes_in_between_and_its_place_is_kept() {
    use eframe::egui::{Modifiers, Pos2};
    let d = EngineDir::new("flow-insert");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    route(&mut c, i, o);
    route(&mut c, i + 1, o + 1);
    let add = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
    assert!(matches!(c.call(add).unwrap(), Response::Added { .. }));
    let bus = named(&mut c, "Verb").unwrap();
    let mut h = flow_desk(&d);
    // Out of the way first: that alone changes no route.
    let name = |h: &Desk| h.get_by_label("Flow bus Verb").rect().center();
    let from = name(&h);
    drag(&mut h, from, Pos2::new(from.x, 640.0));
    flow_rest(&mut h);
    points_are(&mut h, &mut c, "moved only", vec![(i, o), (i + 1, o + 1)]);
    let kept = h.state().prefs().layout.flow.clone();
    assert!(kept.keys().any(|k| k.ends_with("/bus")), "{kept:?}");
    let (at, wire) = (name(&h), the_cable(&h));
    drag_with(&mut h, at, wire, Modifiers::SHIFT);
    let (send, back) = (bus.first_output, bus.first_input);
    let through = vec![(i, send), (i + 1, send + 1), (back, o), (back + 1, o + 1)];
    points_are(&mut h, &mut c, "in between", through);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_flow_master_choice_can_be_handed_back_to_the_internal_clock() {
    let d = EngineDir::new("flow-master");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let asio: confluence_api::PosId = "asio:1".parse().unwrap();
    assert!(matches!(c.call(Command::SetMaster { pos: Some(asio) }).unwrap(), Response::Applied { .. }));
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Flow").click();
    pump_until(&mut h, "the bench", LONG, |h| h.query_by_label("Flow input VASIO A").is_some());
    h.key_press(eframe::egui::Key::H);
    pump_until(&mut h, "the master clock", LONG, |h| h.query_by_label("MASTER CLOCK \u{b7} ASIO 1").is_some());
    click_when_still(&mut h, "Use internal clock");
    let master = || {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.positions.iter().find(|p| p.master).map(|p| p.pos)
    };
    pump_until(&mut h, "the internal clock", LONG, |_| master().is_none());
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_inspectors_fader_and_latches_edit_the_route() {
    use eframe::egui::accesskit::{Action as AkAction, ActionData, ActionRequest, Toggled};
    let d = EngineDir::new("fader");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    c.call(Command::SetPoint { input: i, output: o, gain_db: -20.0, mute: false, invert: false }).unwrap();
    let mut h = harness(app_for(&d));
    let cell = "VASIO A in 1 \u{2192} VASIO A out 1";
    pump_until(&mut h, "the routed cell", LONG, |h| {
        h.state().point(i, o).is_some() && h.query_by_role_and_label(Role::Button, cell).is_some()
    });
    h.get_by_role_and_label(Role::Button, cell).click();
    pump_until(&mut h, "the fader", LONG, |h| h.query_by_label("Gain (dB)").is_some());
    settle(&mut h);
    let fader = h.get_by_label("Gain (dB)");
    assert_eq!(fader.accesskit_node().role(), Role::Slider);
    assert!(fader.rect().width() > 150.0, "the fader runs the panel's width: {:?}", fader.rect());
    assert_eq!(h.get_by_label("Invert").accesskit_node().toggled(), Some(Toggled::False));
    // Unity, by the fader's own taper.
    let (target_node, target_tree) = fader.accesskit_node().locate();
    h.event(eframe::egui::Event::AccessKitActionRequest(ActionRequest {
        action: AkAction::SetValue,
        target_node,
        target_tree,
        data: Some(ActionData::NumericValue(f64::from(confluence_app::theme::fader_pos(0.0)))),
    }));
    let point = |c: &mut confluence_client::Client| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p.into_iter().find(|p| (p.input, p.output) == (i, o)),
        other => panic!("{other:?}"),
    };
    pump_until(&mut h, "0 dB in the engine", LONG, |_| point(&mut c).is_some_and(|p| p.gain_db.abs() < 0.11));
    settle(&mut h);
    h.get_by_label("Invert").click();
    pump_until(&mut h, "inverted in the engine", LONG, |_| point(&mut c).is_some_and(|p| p.invert && !p.mute));
    pump_until(&mut h, "the latch lit", LONG, |h| {
        h.get_by_label("Invert").accesskit_node().toggled() == Some(Toggled::True)
    });
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_soundboard_pad_shows_on_the_grid_and_opens_in_the_editor() {
    let d = EngineDir::new("soundboard");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("air-horn.wav");
    write_wav(&path, 48_000, 480);
    let r =
        c.call(Command::LoadSoundClip { pad: Box::new(SoundPad::new("Air horn", path.to_str().unwrap())) }).unwrap();
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    open_tool(&mut h, "Soundboard…");
    pump_until(&mut h, "the pad", LONG, |h| h.query_by_label("Pad Air horn").is_some());
    h.get_by_label("Pad Air horn").click();
    pump_until(&mut h, "the editor", LONG, |h| h.query_by_label("Play pad").is_some());
    // The editor shows the waveform, trim, fades, mode and routing controls.
    for field in ["Gain", "Fade in", "Fade out", "Mode", "Routing", "Shortcut", "MIDI", "Duck"] {
        assert!(h.query_by_label(field).is_some(), "the editor has {field}");
    }
    h.get_by_label("Remove pad").click();
    let pads = |c: &mut confluence_client::Client| match c.call(Command::ListSoundPads).unwrap() {
        Response::SoundPads(p) => p,
        other => panic!("{other:?}"),
    };
    pump_until(&mut h, "the pad gone from the engine", LONG, |_| pads(&mut c).is_empty());
    c.call(Command::Shutdown).unwrap();
}

/// Rows that share a column stand under each other, inside the window.
fn assert_stacked(rects: &[eframe::egui::Rect], size: (f32, f32)) {
    for r in rects {
        assert!(r.left() >= 0.0 && r.right() <= size.0 && r.width() > 100.0, "{r:?} is off the window");
    }
    for w in rects.windows(2) {
        assert!(w[1].top() >= w[0].bottom() - 1.0, "{:?} is beside {:?}, not under it", w[1], w[0]);
    }
}

#[test]
fn the_flow_lists_are_columns_of_readable_rows() {
    let d = EngineDir::new("flow-rows");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for n in 1..=3 {
        add_vasio(&mut c, n);
    }
    for name in ["Verb", "Echo"] {
        let add = Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None };
        assert!(matches!(c.call(add).unwrap(), Response::Added { .. }));
    }
    let mut h = harness_sized(app_for(&d), 1600.0, 1000.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Flow").click();
    pump_until(&mut h, "the bench", LONG, |h| h.query_by_label("Flow bus Echo").is_some());
    h.key_press(eframe::egui::Key::H);
    pump_until(&mut h, "the bus issues", LONG, |h| h.query_all_by_label_contains("nothing sends to it").count() >= 4);
    settle(&mut h);
    let issues: Vec<_> = h
        .query_all_by_label_contains("nothing sends to it")
        .filter(|n| n.accesskit_node().role() == Role::Label)
        .map(|n| n.rect())
        .collect();
    assert_eq!(issues.len(), 2);
    assert_stacked(&issues, (1600.0, 1000.0));
    let ranked: Vec<_> = h.query_all_by_label_contains("Ranked output").map(|n| n.rect()).collect();
    assert!(ranked.len() >= 2);
    assert_stacked(&ranked, (1600.0, 1000.0));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_rail_never_prints_over_itself() {
    let d = EngineDir::new("rail-fit");
    let _engine = Engine::spawn(&d);
    for width in [720.0, 800.0, 1100.0, 1440.0, 1920.0] {
        let mut h = harness_sized(app_for(&d), width, 700.0);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        settle(&mut h);
        let mut parts: Vec<eframe::egui::Rect> = ["Matrix", "Settings", "Live", "Tools", "Inspector", "Close"]
            .iter()
            .map(|l| h.get_by_role_and_label(if *l == "Live" { Role::Label } else { Role::Button }, l).rect())
            .collect();
        parts.extend(h.query_all_by_label_contains("DSP ").map(|n| n.rect()));
        parts.extend(h.query_all_by_label_contains("Xruns ").map(|n| n.rect()));
        parts.sort_by(|a, b| a.left().total_cmp(&b.left()));
        for w in parts.windows(2) {
            assert!(w[1].left() >= w[0].right() - 0.5, "{width}: {:?} over {:?}", w[1], w[0]);
        }
        assert!(parts.last().unwrap().right() <= width, "{width}: the last part is cut");
    }
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn the_trimmer_is_on_screen_in_the_window_the_app_opens_with() {
    let d = EngineDir::new("sound-small");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("horn.wav");
    write_wav(&path, 48_000, 48_000);
    c.call(Command::LoadSoundClip { pad: Box::new(SoundPad::new("Horn", path.to_str().unwrap())) }).unwrap();
    let mut h = harness_sized(app_for(&d), 1100.0, 700.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    open_tool(&mut h, "Soundboard…");
    pump_until(&mut h, "the pad", LONG, |h| h.query_by_label("Pad Horn").is_some());
    h.get_by_label("Pad Horn").click();
    pump_until(&mut h, "the waveform", LONG, |h| h.query_by_label("Clip waveform").is_some());
    settle(&mut h);
    let r = h.get_by_label("Clip waveform").rect();
    assert!(r.bottom() <= 700.0 && r.right() <= 1100.0 && r.width() > 200.0, "{r:?}");
    // The window keeps its size: nothing in it asks for more room each frame.
    for _ in 0..20 {
        h.step();
    }
    assert_eq!(h.get_by_label("Clip waveform").rect(), r);
    // Dragging its left end trims the clip's start in the engine.
    let y = r.center().y;
    let (a, b) = (eframe::egui::pos2(r.left() + 3.0, y), eframe::egui::pos2(r.left() + r.width() * 0.25, y));
    drag(&mut h, a, b);
    let start = |c: &mut confluence_client::Client| match c.call(Command::ListSoundPads).unwrap() {
        Response::SoundPads(p) => p[0].start_frame,
        other => panic!("{other:?}"),
    };
    pump_until(&mut h, "the trim in the engine", LONG, |_| (10_000..14_000).contains(&start(&mut c)));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn engine_settings_are_kept_and_offer_the_restart_that_applies_them() {
    let d = EngineDir::new("engine-settings");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1300.0, 2100.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the buffer choices", LONG, |h| h.query_by_label("Buffer 128").is_some());
    h.get_by_label("Buffer 128").scroll_to_me();
    click_when_still(&mut h, "Buffer 128");
    pump_until(&mut h, "the restart", LONG, |h| h.query_by_label("Restart the engine to apply").is_some());
    let saved = std::fs::read_to_string(d.dir.path().join("engine.json")).unwrap();
    assert!(saved.contains("128"), "{saved}");
    settle(&mut h);
    // This engine was not started by the window: it is brought back all the same.
    let _stop = ShutdownOnDrop(d.pipe.clone());
    h.get_by_label("Restart the engine to apply").scroll_to_me();
    click_when_still(&mut h, "Restart the engine to apply");
    pump_until(&mut h, "the engine back at 128", Duration::from_secs(30), |_| {
        let Ok(mut c) = confluence_client::Client::connect(&d.pipe, Duration::from_millis(200)) else { return false };
        matches!(c.call(Command::Status), Ok(Response::Status(s)) if s.block == 128)
    });
}

#[test]
fn stopping_the_engine_takes_two_presses() {
    let d = EngineDir::new("engine-stop");
    let mut engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1300.0, 1900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the button", LONG, |h| h.query_by_label("Stop the engine").is_some());
    h.get_by_label("Stop the engine").scroll_to_me();
    click_when_still(&mut h, "Stop the engine");
    pump_until(&mut h, "the question", LONG, |h| h.query_by_label("Press again to stop the engine").is_some());
    let mut c = confluence_client::Client::connect(&d.pipe, Duration::from_secs(2)).unwrap();
    assert!(matches!(c.call(Command::Status), Ok(Response::Status(_))), "one press changes nothing");
    h.get_by_label("Press again to stop the engine").click();
    pump_until(&mut h, "the engine gone", LONG, |_| engine.ended());
    pump_until(&mut h, "no more Live", LONG, |h| h.query_by_label("Live").is_none());
}

#[test]
fn the_tray_can_stop_the_engine_on_the_way_out() {
    let d = EngineDir::new("tray-stop");
    let mut engine = Engine::spawn(&d);
    let mut app = app_for(&d);
    let (link, windows) = confluence_app::tray::Link::detached();
    app.set_tray(link);
    let mut h = harness_sized(app, 1300.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    windows.send(confluence_app::tray::Event::StopAndQuit).unwrap();
    pump_until(&mut h, "the engine gone", LONG, |_| engine.ended());
}

/// The value of parameter `id` of the effect on `bus`, as the engine has it.
fn engine_param(d: &EngineDir, bus: u32, id: u32) -> Option<f64> {
    let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
    let p = state.bus_plugins.iter().find(|p| p.bus == bus)?;
    p.params.iter().find(|q| q.id == id).map(|q| q.value)
}

#[test]
fn an_effect_is_loaded_from_the_rack_and_its_knob_turns_the_engine() {
    let d = EngineDir::new("rack-load");
    let _engine = Engine::spawn(&d);
    let mut app = app_for(&d);
    app.inspector_open = false;
    let mut h = harness_fast(app);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Rack").click();
    pump_until(&mut h, "the empty screen", LONG, |h| h.query_by_label("Add the first bus").is_some());
    click_when_still(&mut h, "Add the first bus");
    pump_until(&mut h, "the empty rack", LONG, |h| h.query_by_label("This rack is empty").is_some());
    let bus = {
        let (state, _sub) = confluence_client::Subscription::connect(&d.pipe, Duration::from_secs(5)).unwrap();
        state.slots.iter().find(|s| s.is_bus()).unwrap().id
    };
    // The search brings its row to the top of the browser.
    h.get_by(|n| n.placeholder() == Some("Search effects")).click();
    h.step();
    h.get_by(|n| n.placeholder() == Some("Search effects")).type_text("compressor");
    settle(&mut h);
    double_click(&mut h, "Load Compressor");
    pump_until(&mut h, "the faceplate", LONG, |h| h.query_by_label("Compressor faceplate").is_some());
    settle(&mut h);
    let before = engine_param(&d, bus, 0).unwrap();
    let knob = h.get_by_label("Threshold").rect().center();
    drag(&mut h, knob, knob - eframe::egui::Vec2::new(0.0, 40.0));
    pump_until(&mut h, "the engine's new threshold", LONG, |_| engine_param(&d, bus, 0).unwrap() > before + 1.0);
    // And it comes off again.
    h.get_by_label("Unload Compressor").click();
    pump_until(&mut h, "the rack empty again", LONG, |h| h.query_by_label("This rack is empty").is_some());
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_chain_is_built_bypassed_given_a_preset_and_undone_from_the_rack() {
    let d = EngineDir::new("rack-chain");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let mut app = app_for(&d);
    app.inspector_open = false;
    let mut h = harness_fast(app);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Rack").click();
    pump_until(&mut h, "the empty rack", LONG, |h| h.query_by_label("This rack is empty").is_some());
    let chain = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        let chains = &h.state().state().unwrap().bus_chains;
        chains.iter().filter(|c| c.bus == ids[0]).flat_map(|c| c.effects.clone()).collect::<Vec<_>>()
    };
    for (n, (search, name)) in [("compressor", "Compressor"), ("noise gate", "Noise Gate")].into_iter().enumerate() {
        h.get_by_role(Role::TextInput).click();
        h.step();
        h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::A);
        h.step();
        h.get_by_role(Role::TextInput).type_text(search);
        settle(&mut h);
        double_click(&mut h, &format!("Load {name}"));
        pump_until(&mut h, "the effect", LONG, |h| chain(h).len() == n + 1);
        settle(&mut h);
    }
    let first = chain(&h)[0].clone();
    assert_eq!(first.plugin.info.name, "Compressor", "the second went after it");
    h.get_by_label("Compressor on").click();
    pump_until(&mut h, "the bypass", LONG, |h| chain(h)[0].bypassed);
    // Its presets came with the engine.
    pump_until(&mut h, "still", LONG, |h| h.query_by_label("Presets for Compressor").is_some());
    settle(&mut h);
    h.get_by_label("Presets for Compressor").click();
    settle(&mut h);
    let Response::EffectPresets(all) =
        c.call(Command::ListEffectPresets { effect: Some("compressor".into()) }).unwrap()
    else {
        panic!()
    };
    h.get_by_label(&all[0].name).click();
    pump_until(&mut h, "the preset's values", LONG, |h| chain(h)[0].plugin.params != first.plugin.params);
    h.get_by_label("Clear the rack").click();
    pump_until(&mut h, "an empty rack", LONG, |h| h.query_by_label("This rack is empty").is_some());
    h.get_by_label("Undo").click();
    pump_until(&mut h, "both back", LONG, |h| chain(h).len() == 2 && chain(h)[0].bypassed);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_rack_is_worked_with_the_keyboard_and_remembers_what_was_used() {
    use eframe::egui::{Event, Key, Modifiers};
    let d = EngineDir::new("rack-keys");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let mut app = app_for(&d);
    app.inspector_open = false;
    let mut h = harness_fast(app);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Rack").click();
    pump_until(&mut h, "the empty rack", LONG, |h| h.query_by_label("This rack is empty").is_some());
    let chain = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        let chains = &h.state().state().unwrap().bus_chains;
        let of = chains.iter().filter(|c| c.bus == ids[0]).flat_map(|c| &c.effects);
        of.map(|e| e.plugin.info.name.clone()).collect::<Vec<_>>()
    };
    // The gallery's search, and Enter.
    h.key_press(Key::Slash);
    settle(&mut h);
    h.event(Event::Text("limiter".into()));
    settle(&mut h);
    h.key_press(Key::Enter);
    pump_until(&mut h, "the limiter", LONG, |h| chain(h) == ["Limiter"]);
    settle(&mut h);
    assert!(h.query_by_label("Close the gallery").is_none());
    // Another in its place, then a second one of it, and one away.
    h.key_press(Key::ArrowDown);
    settle(&mut h);
    h.key_press(Key::R);
    settle(&mut h);
    h.key_press(Key::Slash);
    settle(&mut h);
    h.event(Event::Text("chorus".into()));
    settle(&mut h);
    h.key_press(Key::Enter);
    pump_until(&mut h, "the chorus instead", LONG, |h| chain(h) == ["Chorus"]);
    settle(&mut h);
    h.key_press(Key::ArrowDown);
    settle(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    pump_until(&mut h, "its twin", LONG, |h| chain(h) == ["Chorus", "Chorus"]);
    h.key_press(Key::Delete);
    pump_until(&mut h, "one of them gone", LONG, |h| chain(h) == ["Chorus"]);
    assert_eq!(h.state().prefs().rack.recents, ["chorus", "limiter"]);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn the_inspector_opens_a_bus_in_the_rack() {
    let d = EngineDir::new("rack-open");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["Verb", "Echo"] {
        let add = Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None };
        assert!(matches!(c.call(add).unwrap(), Response::Added { .. }));
    }
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the bus header", LONG, |h| h.query_by_label("Echo outputs").is_some());
    h.get_by_label("Echo outputs").click();
    pump_until(&mut h, "the bus panel", LONG, |h| h.query_by_label("Open in Rack").is_some());
    click_when_still(&mut h, "Open in Rack");
    pump_until(&mut h, "the rack", LONG, |h| h.query_by_label("Bus Echo").is_some());
    assert_eq!(h.state().screen(), confluence_app::app::Screen::Rack);
    let on = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>, l: &str| {
        h.get_by_label(l).accesskit_node().toggled() == Some(eframe::egui::accesskit::Toggled::True)
    };
    assert!(on(&h, "Bus Echo") && !on(&h, "Bus Verb"), "the inspector's bus is the one shown");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn ctrl_and_a_number_open_the_screens_in_the_order_of_their_tabs() {
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("tab-keys");
    let _engine = Engine::spawn(&d);
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7];
    for (key, (screen, name)) in keys.into_iter().zip(confluence_app::shell::TABS).rev() {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.step();
        h.step();
        assert_eq!(h.state().screen(), screen, "{name}");
    }
    client(&d).call(Command::Shutdown).unwrap();
}

#[test]
fn a_route_is_undone_and_redone_and_a_safe_channel_survives_a_scene() {
    let d = EngineDir::new("undo");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let mut h = harness_fast(app_for(&d));
    let cell = "VASIO A in 1 → VASIO A out 2";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, cell).is_some());
    let routed = |c: &mut confluence_client::Client| engine_points(c).contains(&(i, o + 1));
    h.get_by_role_and_label(Role::Button, cell).click();
    settle(&mut h);
    h.key_press(eframe::egui::Key::Space);
    pump_until(&mut h, "the route", LONG, |_| routed(&mut c));
    let undone = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        let s = h.state().state().unwrap();
        (s.undo.is_some(), s.redo.is_some())
    };
    pump_until(&mut h, "something to undo", LONG, |h| undone(h) == (true, false));
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, eframe::egui::Key::Z);
    pump_until(&mut h, "the route undone", LONG, |h| !routed(&mut c) && undone(h).1);
    h.get_by_label("Redo").click();
    pump_until(&mut h, "the route redone", LONG, |h| routed(&mut c) && undone(h) == (true, false));

    // A scene without the route takes it away, unless its channel is safe.
    let empty = confluence_api::Scene { name: "Bare".into(), morph_ms: 0, points: vec![], params: vec![] };
    c.call(Command::PutFullScene { scene: empty }).unwrap();
    pump_until(&mut h, "the channel", LONG, |h| h.query_by_label("VASIO A out 2").is_some());
    h.get_by_label("VASIO A out 2").click_secondary();
    pump_until(&mut h, "its menu", LONG, |h| h.query_by_label("Safe from scenes").is_some());
    settle(&mut h);
    h.get_by_label("Safe from scenes").click();
    pump_until(&mut h, "the safe channel", LONG, |h| h.state().state().unwrap().recall_safe.outputs == [o + 1]);
    c.call(Command::RecallScene { name: "Bare".into() }).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(routed(&mut c), "safe");
    c.call(Command::SetRecallSafe { safe: Default::default() }).unwrap();
    c.call(Command::RecallScene { name: "Bare".into() }).unwrap();
    pump_until(&mut h, "the route gone", LONG, |_| !routed(&mut c));
}

#[test]
fn a_zone_is_patched_copied_and_pasted_as_single_undo_steps() {
    use eframe::egui::{Event, Key, Modifiers};
    let d = EngineDir::new("zone");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let (i2, o2) = add_vasio(&mut c, 2);
    let mut h = harness_fast(app_for(&d));
    let first = "VASIO A in 1 → VASIO A out 1";
    pump_until(&mut h, "the grid", LONG, |h| h.query_by_role_and_label(Role::Button, first).is_some());
    h.get_by_role_and_label(Role::Button, first).click();
    settle(&mut h);
    // Shift and the arrows stretch the selection to 2 by 2; Space patches it.
    for key in [Key::ArrowRight, Key::ArrowDown] {
        h.key_press_modifiers(Modifiers::SHIFT, key);
        settle(&mut h);
    }
    let zone = confluence_app::matrix::Selection::Zone { from: (i, o), to: (i + 1, o + 1) };
    assert_eq!(h.state().selection(), zone);
    h.key_press(Key::Space);
    let sorted = |c: &mut confluence_client::Client| {
        let mut p = engine_points(c);
        p.sort_unstable();
        p
    };
    let patched = vec![(i, o), (i + 1, o + 1)];
    pump_until(&mut h, "the diagonal", LONG, |_| sorted(&mut c) == patched);
    // Copied onto the other device.
    h.event(Event::Copy);
    settle(&mut h);
    h.get_by_role_and_label(Role::Button, "VASIO B in 1 → VASIO B out 1").click();
    settle(&mut h);
    h.event(Event::Paste("anything".into()));
    let both = vec![(i, o), (i + 1, o + 1), (i2, o2), (i2 + 1, o2 + 1)];
    pump_until(&mut h, "the copy", LONG, |_| sorted(&mut c) == both);
    let undo = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| h.state().state()?.undo.clone();
    pump_until(&mut h, "the step", LONG, |h| undo(h).as_deref() == Some("Paste 2 routes"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    pump_until(&mut h, "the paste undone at once", LONG, |_| sorted(&mut c) == patched);
}

#[test]
fn the_palette_makes_a_route_from_its_two_names() {
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("palette");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    let slot = slots(&mut c)[0].id;
    let channel = Some(confluence_api::ChannelRef { input: true, index: 0 });
    c.call(Command::SetSlotLabel { id: slot, channel, name: Some("Mic".into()) }).unwrap();
    let mut h = harness_fast(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Find or route").type_text("mic to vas 2 -6");
    pump_until(&mut h, "the suggestion", LONG, |h| h.query_by_label("Route VASIO A Mic to VASIO A DAW in 2").is_some());
    h.key_press(Key::Enter);
    pump_until(&mut h, "the route", LONG, |h| h.state().point(i, o + 1).is_some_and(|p| p.gain_db == -6.0));
    assert!(h.query_by_label("Find or route").is_none(), "closed");
    // Screens too, and Escape leaves it.
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Find or route").type_text("devi");
    settle(&mut h);
    h.key_press(Key::Enter);
    pump_until(&mut h, "the Devices screen", LONG, |h| h.query_by_label("Find or route").is_none());
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.key_press(Key::Escape);
    pump_until(&mut h, "it to close", LONG, |h| h.query_by_label("Find or route").is_none());
}

/// The Stage screen plays a setlist: keys, clicks and the engine's own word.
#[test]
fn the_stage_plays_a_setlist_from_keys_and_clicks() {
    use confluence_api::{Action, ActionList, Setlist, Song, Trigger};
    use eframe::egui::{Key, Modifiers, ViewportCommand, ViewportId};
    let d = EngineDir::new("stage");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness_sized(app_for(&d), 1100.0, 700.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Stage").click();
    // No songs: it says so, and opens where they are made.
    pump_until(&mut h, "the empty stage", LONG, |h| h.query_by_label("No setlist yet").is_some());
    h.get_by_label("Open Actions").click();
    pump_until(&mut h, "the Actions window", LONG, |h| h.query_by_label("Add song").is_some());
    let song =
        |name: &str, parts: &[&str]| Song { name: name.into(), parts: parts.iter().map(|p| p.to_string()).collect() };
    let songs = vec![song("Glass Harbour", &["Verse", "Chorus"]), song("Low Tide", &["Intro", "Outro"])];
    c.call(Command::PutSetlist { setlist: Setlist { songs } }).unwrap();
    c.call(Command::SaveScene { name: "Loud".into(), morph_ms: 1500 }).unwrap();
    let list = ActionList {
        name: "Into the chorus".into(),
        trigger: Trigger::SongPart { song: "Glass Harbour".into(), part: "Chorus".into() },
        actions: vec![Action::RecallScene { name: "Loud".into() }],
    };
    c.call(Command::PutActionList { list }).unwrap();
    pump_until(&mut h, "the setlist", LONG, |h| h.query_by_label("Ready to start").is_some());
    let at = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        let s = &h.state().state().unwrap().setlist;
        (s.song.clone().unwrap_or_default(), s.part.clone().unwrap_or_default())
    };
    let is = |song: &str, part: &str| (song.to_string(), part.to_string());
    // The new list has moved the window's fields: only now do they stay put.
    pump_until(&mut h, "the list in the window", LONG, |h| h.query_by_label("Open Into the chorus").is_some());
    settle(&mut h);
    h.get_all_by_role(Role::TextInput).next().unwrap().focus();
    settle(&mut h);
    assert!(h.ctx.text_edit_focused());
    h.key_press(Key::Space);
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(300));
    settle(&mut h);
    assert_eq!(at(&h), is("", ""), "a space typed in a field moved the show");
    h.key_press(Key::Escape); // out of the field
    settle(&mut h);
    // Out of the way of the parts it stands over.
    click_when_still(&mut h, "Close Actions");
    pump_until(&mut h, "the window gone", LONG, |h| h.query_by_label("Add song").is_none());

    h.key_press(Key::Space);
    pump_until(&mut h, "the first part", LONG, |h| at(h) == is("Glass Harbour", "Verse"));
    pump_until(&mut h, "it on the display", LONG, |h| h.query_by_label("Now: Glass Harbour, Verse").is_some());
    assert!(h.query_by_label_contains("In this part for 0:0").is_some(), "the clock starts with the part");
    // Two presses before the engine answers are two parts, across the song's end.
    h.key_press(Key::PageDown);
    h.key_press(Key::ArrowRight);
    pump_until(&mut h, "the next song", LONG, |h| at(h) == is("Low Tide", "Intro"));
    pump_until(&mut h, "what the engine ran", LONG, |h| {
        h.state().state().unwrap().current_scene.as_deref() == Some("Loud")
    });
    h.key_press(Key::Num2);
    pump_until(&mut h, "the last part", LONG, |h| at(h) == is("Low Tide", "Outro"));
    pump_until(&mut h, "no more to come", LONG, |h| h.query_by_label("Next").is_some());
    h.key_press(Key::ArrowLeft);
    pump_until(&mut h, "one back", LONG, |h| at(h) == is("Low Tide", "Intro"));
    h.get_by_label("Song 1: Glass Harbour").click();
    pump_until(&mut h, "the first song", LONG, |h| at(h) == is("Glass Harbour", "Verse"));
    pump_until(&mut h, "its parts", LONG, |h| h.query_by_label("Part 2: Chorus").is_some());
    h.get_by_label("Part 2: Chorus").click();
    pump_until(&mut h, "its chorus", LONG, |h| at(h) == is("Glass Harbour", "Chorus"));
    pump_until(&mut h, "Next naming the song it opens", LONG, |h| h.query_by_label("Next: Low Tide, Intro").is_some());
    // Another client moves the show: the screen follows.
    c.call(Command::SetSongPart { song: "Low Tide".into(), part: "Outro".into() }).unwrap();
    pump_until(&mut h, "the other client's move", LONG, |h| h.query_by_label("Now: Low Tide, Outro").is_some());

    // F11 fills the screen; the rails go, and Esc leaves it.
    let cmds = |h: &egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>| {
        h.output().viewport_output[&ViewportId::ROOT].commands.clone()
    };
    h.key_down(Key::F11);
    h.step();
    assert!(cmds(&h).contains(&ViewportCommand::Fullscreen(true)), "{:?}", cmds(&h));
    h.key_up(Key::F11);
    assert!(h.query_by_label("Devices").is_some());
    h.input_mut().viewports.get_mut(&ViewportId::ROOT).unwrap().fullscreen = Some(true);
    settle(&mut h);
    assert!(h.query_by_label("Devices").is_none() && h.query_by_label("+ Scene").is_none(), "the rails are gone");
    h.key_down(Key::Escape);
    h.step();
    assert!(cmds(&h).contains(&ViewportCommand::Fullscreen(false)), "{:?}", cmds(&h));
    h.key_up(Key::Escape);
    h.input_mut().viewports.get_mut(&ViewportId::ROOT).unwrap().fullscreen = Some(false);
    settle(&mut h);
    // Elsewhere the keys are not the show's.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
    settle(&mut h);
    assert_eq!(h.state().screen(), confluence_app::app::Screen::Matrix);
    h.key_press(Key::PageUp);
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(300));
    settle(&mut h);
    assert_eq!(at(&h), is("Low Tide", "Outro"));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_hotkey_is_bound_in_settings_and_recalls_its_scene() {
    use confluence_app::hotkeys::{Action, Bound, Chord};
    use confluence_app::tray::{Event, Link};
    use eframe::egui::{Key, Modifiers};
    let d = EngineDir::new("hotkeys");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let (i, o) = add_vasio(&mut c, 1);
    c.call(Command::SetPoint { input: i, output: o, gain_db: 0.0, mute: false, invert: false }).unwrap();
    let bare = confluence_api::Scene { name: "Bare".into(), morph_ms: 0, points: vec![], params: vec![] };
    c.call(Command::PutFullScene { scene: bare }).unwrap();
    let mut app = app_for(&d);
    let (link, windows) = Link::detached();
    app.set_tray(link);
    let mut h = harness_sized(app, 1600.0, 1000.0);
    pump_until(&mut h, "the scene in the tray's menu", LONG, |h| {
        h.state().tray_wanted().is_some_and(|w| w.live && w.scenes == [("Bare".to_string(), false)])
    });
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the hotkeys", LONG, |h| h.query_by_label("Add a hotkey").is_some());
    h.get_by_label("Add a hotkey").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Add a hotkey").click();
    pump_until(&mut h, "the choices", LONG, |h| h.query_by_label("Recall Bare").is_some());
    settle(&mut h);
    h.get_by_label("Recall Bare").click();
    pump_until(&mut h, "it to listen", LONG, |h| h.query_by_label("Keys for Recall Bare").is_some());
    // A key alone is needed for typing; the undo of the window itself is a fine hotkey, and undoes nothing here.
    h.key_press(Key::Z);
    pump_until(&mut h, "the reason", LONG, |h| h.query_by_label_contains("Add Ctrl or Alt").is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    let chord = Chord::parse("Ctrl+Z").unwrap();
    pump_until(&mut h, "the binding", LONG, |h| {
        h.state().tray_wanted().is_some_and(|w| w.bindings.iter().any(|b| b.chord == chord))
    });
    assert_eq!(h.state().prefs().hotkeys.len(), 1);
    assert!(engine_points(&mut c).contains(&(i, o)), "the keys went to the pane");
    // Windows says another program has it.
    windows.send(Event::Bound([(chord, Bound::Taken)].into())).unwrap();
    pump_until(&mut h, "the clash", LONG, |h| h.query_by_label_contains("Another program has these keys").is_some());
    // Pressed, it recalls; while its keys are changed, none are held.
    windows.send(Event::Do(Action::Scene("Bare".into()))).unwrap();
    pump_until(&mut h, "the recall", LONG, |_| !engine_points(&mut c).contains(&(i, o)));
    h.get_by_label("Keys for Recall Bare").click();
    pump_until(&mut h, "nothing held", LONG, |h| h.state().tray_wanted().is_some_and(|w| w.bindings.is_empty()));
    h.key_press(Key::Escape);
    pump_until(&mut h, "it held again", LONG, |h| h.state().tray_wanted().is_some_and(|w| w.bindings.len() == 1));
    h.get_by_label("Remove hotkey Ctrl+Z").click();
    pump_until(&mut h, "it gone", LONG, |h| h.state().tray_wanted().is_some_and(|w| w.bindings.is_empty()));
}

#[test]
fn closing_hides_to_the_tray_only_when_asked_and_only_with_an_icon() {
    use confluence_app::hotkeys::Action;
    use confluence_app::tray::{Event, Link};
    use eframe::egui::{ViewportEvent, ViewportId};
    type Window = egui_kittest::Harness<'static, confluence_app::app::ConfluenceApp>;
    fn close(h: &mut Window) {
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
        h.step();
        h.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.clear();
        settle(h);
    }
    let d = EngineDir::new("tray");
    let mut app = app_for(&d);
    let (link, windows) = Link::detached();
    app.set_tray(link);
    let mut h = harness_sized(app, 1600.0, 1000.0);
    windows.send(Event::Icon(true)).unwrap();
    settle(&mut h);
    close(&mut h);
    assert!(!h.state().hidden(), "closing closes unless Settings says otherwise");
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the switch", LONG, |h| h.query_by_label("Close to the tray").is_some());
    h.get_by_label("Close to the tray").scroll_to_me();
    settle(&mut h);
    h.get_by_label("Close to the tray").click();
    settle(&mut h);
    assert!(h.state().prefs().close_to_tray);
    close(&mut h);
    assert!(h.state().hidden());
    assert!(h.query_by_label("Settings").is_none(), "nothing is drawn in the tray");
    windows.send(Event::Show).unwrap();
    settle(&mut h);
    assert!(!h.state().hidden() && h.query_by_label("Settings").is_some());
    // The hotkey hides and shows.
    for hidden in [true, false] {
        windows.send(Event::Do(Action::ToggleWindow)).unwrap();
        settle(&mut h);
        assert_eq!(h.state().hidden(), hidden);
    }
    // An icon lost while hidden brings the window back; without one, closing closes.
    close(&mut h);
    assert!(h.state().hidden());
    windows.send(Event::Icon(false)).unwrap();
    settle(&mut h);
    assert!(!h.state().hidden());
    close(&mut h);
    assert!(!h.state().hidden());
    // Quit closes even so.
    windows.send(Event::Icon(true)).unwrap();
    windows.send(Event::Quit).unwrap();
    settle(&mut h);
    close(&mut h);
    assert!(!h.state().hidden());
}

/// Lighting is chosen in Settings, and simple drawing shows and does the same.
#[test]
fn the_lighting_is_chosen_in_settings_and_kept() {
    use eframe::egui::accesskit::Toggled;
    let d = EngineDir::new("lighting");
    let _engine = Engine::spawn(&d);
    let mut h = harness_sized(app_for(&d), 1400.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the choice", LONG, |h| h.query_by_label("Simple").is_some());
    assert!(h.state().prefs().lighting, "full by default");
    h.get_by_label("Simple").scroll_to_me();
    click_when_still(&mut h, "Simple");
    settle(&mut h);
    assert!(!h.state().prefs().lighting);
    assert_eq!(h.get_by_label("Simple").accesskit_node().toggled(), Some(Toggled::True));
    h.get_by_label("Full").click();
    settle(&mut h);
    assert!(h.state().prefs().lighting);
    client(&d).call(Command::Shutdown).unwrap();
}

/// The MIDI monitor stays out of the way until it is asked for, and stands as
/// it was left.
#[test]
fn the_midi_monitor_is_folded_until_opened_and_remembers_it() {
    let d = EngineDir::new("folded");
    let _engine = Engine::spawn(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "the section", LONG, |h| h.query_by_label("MIDI monitor").is_some());
    settle(&mut h);
    assert!(h.query_by_label("Pause the MIDI monitor").is_none(), "folded by default");
    click_when_still(&mut h, "MIDI monitor");
    pump_until(&mut h, "the monitor", LONG, |h| h.query_by_label("Pause the MIDI monitor").is_some());
    settle(&mut h);
    assert_eq!(h.state().prefs().sections.get("MIDI monitor"), Some(&true), "saved with the preferences");
    client(&d).call(Command::Shutdown).unwrap();
}

/// Movement means signal: a screen that has come in, with the pointer resting
/// on a control, asks for no frames of its own.
#[test]
fn a_screen_at_rest_asks_for_no_frames() {
    let d = EngineDir::new("at-rest");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    add_vasio(&mut c, 1);
    let mut h = harness_sized(app_for(&d), 1400.0, 900.0);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    for screen in ["Devices", "Pairing", "Settings"] {
        click_when_still(&mut h, screen);
        settle(&mut h);
        // Telemetry goes on waking the window (and the DSP figure rolls to what
        // it says): once a frame asks for nothing of its own, nothing on the
        // screen is moving by itself.
        pump_until(&mut h, screen, LONG, |h| h.ctx.repaint_causes().iter().all(|c| !c.file.contains("gear")));
    }
    c.call(Command::Shutdown).unwrap();
}
