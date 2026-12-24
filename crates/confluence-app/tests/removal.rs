//! Taking devices off the Devices screen, against the real engine.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use confluence_api::{Command, DeviceKind, PosId, Response, SlotState};
use confluence_app::app::{ConfluenceApp, Screen};
use confluence_app::gear::skins::Finish;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, PointerButton, Pos2, Rect};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use support::*;

const LONG: Duration = Duration::from_secs(15);

type Desk = Harness<'static, ConfluenceApp>;

/// A desk that was last used with two playback devices, `names`, which this PC
/// does not have.
fn with_offline(d: &EngineDir, names: [&str; 2]) {
    let of = |(k, name): (usize, &str)| {
        serde_json::json!({ "pos": format!("win-out:{}", k + 1), "binding": {
            "kind": DeviceKind::WasapiRender, "name": name,
            "first_input": 0, "inputs": 0, "first_output": 8 + 2 * k, "outputs": 2,
        } })
    };
    let places: Vec<_> = names.into_iter().enumerate().map(of).collect();
    let saved = serde_json::json!({ "version": 2, "positions": places });
    std::fs::write(d.dir.path().join("devices.json"), saved.to_string()).unwrap();
}

/// Fills net-out:1 with a stream to nowhere, and routes VASIO A to it `routes`
/// times.
fn desk(tag: &str, routes: u32) -> (EngineDir, Engine, confluence_client::Client) {
    let d = EngineDir::new(tag);
    with_offline(&d, ["Old headset", "Studio monitors"]);
    let engine = Engine::spawn(&d);
    let mut c = client(&d);
    c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "1".into() }).unwrap();
    fill(&mut c, "net-out:1", DeviceKind::NetSend, "127.0.0.1:9/Main:2");
    let (a, net) = (slots(&mut c).into_iter().find(|s| s.name == "VASIO A").unwrap(), stream(&mut c).unwrap());
    for k in 0..routes {
        let (input, output) = (a.first_input + k, net.first_output + k);
        c.call(Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false }).unwrap();
    }
    (d, engine, c)
}

fn fill(c: &mut confluence_client::Client, pos: &str, kind: DeviceKind, name: &str) {
    let pos: PosId = pos.parse().unwrap();
    let r = c.call(Command::FillPosition { pos, kind, name: name.into() }).unwrap();
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
}

fn stream(c: &mut confluence_client::Client) -> Option<SlotState> {
    slots(c).into_iter().find(|s| s.device.starts_with("net-out:"))
}

fn has(h: &Desk, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn open(d: &EngineDir, finish: Finish, w: f32, h: f32) -> Desk {
    let mut app = app_for(d);
    app.set_finish(finish);
    app.inspector_open = false;
    app.set_screen(Screen::Devices);
    let mut h = harness_sized(app, w, h);
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    settle(&mut h);
    h
}

/// The Devices screen with the network's cards at their smallest.
fn compact(d: &EngineDir) -> ConfluenceApp {
    let mut app = app_for(d);
    app.inspector_open = false;
    app.set_screen(Screen::Devices);
    let mut prefs = app.prefs().clone();
    prefs.layout.section_sizes.insert("Network".into(), confluence_app::rack::SectionSize::Compact);
    app.set_prefs(prefs);
    app
}

/// The devices with NET OUT 1 in view, its routes counted.
fn at_the_stream(d: &EngineDir) -> Desk {
    let mut h = open(d, Finish::Graphite, 1600.0, 1000.0);
    pump_until(&mut h, "its remove key", LONG, |h| has(h, "Remove NET OUT 1"));
    h.get_by_label("Remove NET OUT 1").scroll_to_me();
    settle(&mut h);
    settle(&mut h);
    h
}

fn card(h: &Desk, tag: &str) -> Rect {
    let prefix = format!("{tag} \u{b7} ");
    h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(&prefix))).rect()
}

fn click_at(h: &mut Desk, at: Pos2, button: PointerButton) {
    h.event(Event::PointerMoved(at));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button, pressed, modifiers: Default::default() });
        h.step();
    }
}

fn press(h: &mut Desk, label: &str) {
    let at = h.get_by_label(label).rect().center();
    click_at(h, at, PointerButton::Primary);
}

fn gone(h: &mut Desk, c: &mut confluence_client::Client) {
    pump_until(h, "the stream gone", LONG, |_| stream(c).is_none());
}

#[test]
fn a_device_without_routes_goes_with_one_press_of_its_key() {
    let (d, _engine, mut c) = desk("remove-key", 0);
    let mut h = at_the_stream(&d);
    press(&mut h, "Remove NET OUT 1");
    assert!(!has(&h, "Keep the device"), "there is nothing to ask");
    gone(&mut h, &mut c);
    pump_until(&mut h, "a word of it", LONG, |h| h.query_all_by_label_contains("Removed Main").next().is_some());
    c.call(Command::Shutdown).unwrap();
}

/// The engine gives the channels of a cleared device away, so its Undo cannot
/// bring one back: that is why routes are asked about, and no Undo is offered.
#[test]
fn a_device_with_routes_is_asked_about_on_its_card_since_undo_cannot_bring_it_back() {
    let (d, _engine, mut c) = desk("remove-asks", 2);
    let mut h = at_the_stream(&d);
    press(&mut h, "Remove NET OUT 1");
    settle(&mut h);
    assert!(has(&h, "Remove? 2 routes go too."), "how many go with it");
    assert!(stream(&mut c).is_some(), "nothing happens before the answer");
    press(&mut h, "Keep the device");
    settle(&mut h);
    assert!(!has(&h, "Remove? 2 routes go too.") && stream(&mut c).is_some());
    press(&mut h, "Remove NET OUT 1");
    settle(&mut h);
    press(&mut h, "Remove it and its routes");
    gone(&mut h, &mut c);
    let _ = c.call(Command::Undo);
    std::thread::sleep(Duration::from_millis(300));
    assert!(stream(&mut c).is_none(), "Undo brings it back now: offer it instead of the question");
    c.call(Command::Shutdown).unwrap();
}

/// On a compact card the question comes up under the pointer.
#[test]
fn a_double_click_on_the_key_only_asks() {
    let (d, _engine, mut c) = desk("remove-double", 1);
    let mut h = harness_fast(compact(&d));
    pump_until(&mut h, "the key", LONG, |h| has(h, "Remove NET OUT 1"));
    h.get_by_label("Remove NET OUT 1").scroll_to_me();
    for _ in 0..60 {
        h.step();
    }
    let at = h.get_by_label("Remove NET OUT 1").rect().center();
    click_at(&mut h, at, PointerButton::Primary);
    assert!(has(&h, "Remove? 1 route goes too."));
    let yes = h.get_by_label("Remove it and its routes").rect();
    assert!(!yes.contains(at), "Remove is not where the key was");
    click_at(&mut h, yes.center(), PointerButton::Primary);
    std::thread::sleep(Duration::from_millis(300));
    settle(&mut h);
    assert!(has(&h, "Remove? 1 route goes too.") && stream(&mut c).is_some(), "too soon to be an answer");
    for _ in 0..30 {
        h.step();
    }
    click_at(&mut h, yes.center(), PointerButton::Primary);
    gone(&mut h, &mut c);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn delete_removes_the_card_that_was_clicked_and_escape_keeps_it() {
    let (d, _engine, mut c) = desk("remove-delete", 1);
    let mut h = at_the_stream(&d);
    h.key_press(Key::Delete);
    settle(&mut h);
    assert!(!has(&h, "Remove? 1 route goes too."), "nothing is chosen yet");
    let r = card(&h, "NET OUT 1");
    click_at(&mut h, Pos2::new(r.left() + 30.0, r.bottom() - 8.0), PointerButton::Primary);
    settle(&mut h);
    h.key_press(Key::Delete);
    settle(&mut h);
    assert!(has(&h, "Remove? 1 route goes too."));
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!has(&h, "Remove? 1 route goes too.") && stream(&mut c).is_some(), "Escape keeps it");
    h.key_press(Key::Delete);
    settle(&mut h);
    h.key_press(Key::Enter);
    gone(&mut h, &mut c);
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_cards_menu_removes_it() {
    let (d, _engine, mut c) = desk("remove-menu", 0);
    let mut h = at_the_stream(&d);
    let r = card(&h, "NET OUT 1");
    click_at(&mut h, Pos2::new(r.left() + 30.0, r.bottom() - 8.0), PointerButton::Secondary);
    pump_until(&mut h, "the menu", LONG, |h| has(h, "Remove"));
    settle(&mut h);
    press(&mut h, "Remove");
    gone(&mut h, &mut c);
    c.call(Command::Shutdown).unwrap();
}

/// Opens the menu of the Windows section, from its header.
fn section_menu(h: &mut Desk) {
    pump_until(h, "the section", LONG, |h| has(h, "Windows section: full"));
    h.get_by_label("Windows section: full").scroll_to_me();
    settle(h);
    let r = h.get_by_label("Windows section: full").rect();
    click_at(h, r.left_center() + eframe::egui::vec2(60.0, 0.0), PointerButton::Secondary);
}

/// Picks the card of `tag` up and holds it over the bin.
fn carry_to_the_bin(h: &mut Desk, tag: &str) -> Pos2 {
    let r = card(h, tag);
    let from = Pos2::new(r.left() + 30.0, r.bottom() - 8.0);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    h.event(Event::PointerMoved(from + eframe::egui::vec2(40.0, 10.0)));
    h.step();
    h.step();
    let bin = h.get_by_label_contains("to remove").rect().center();
    for k in 1..=10 {
        h.event(Event::PointerMoved(from + (bin - from) * (k as f32 / 10.0)));
        h.step();
    }
    for _ in 0..4 {
        h.step();
    }
    bin
}

#[test]
fn a_card_dropped_in_the_bin_is_removed() {
    let (d, _engine, mut c) = desk("remove-bin", 0);
    let mut h = at_the_stream(&d);
    assert!(h.query_by_label_contains("Drop here to remove").is_none(), "no bin until a card is carried");
    let bin = carry_to_the_bin(&mut h, "NET OUT 1");
    assert!(has(&h, "Let go to remove NET OUT 1"));
    h.event(Event::PointerButton {
        pos: bin,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    gone(&mut h, &mut c);
    settle(&mut h);
    assert!(h.query_by_label_contains("to remove").is_none(), "and the bin goes away");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn a_built_in_device_has_no_remove_key_and_is_switched_off_instead() {
    let (d, _engine, mut c) = desk("remove-virtual", 0);
    let mut h = at_the_stream(&d);
    assert!(!has(&h, "Remove VASIO A"));
    h.get_by_label("Turn off VASIO A").scroll_to_me();
    settle(&mut h);
    press(&mut h, "Switch off VASIO A");
    settle(&mut h);
    press(&mut h, "Turn off");
    pump_until(&mut h, "VASIO A off", LONG, |_| !slots(&mut c).iter().any(|s| s.name == "VASIO A"));
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn every_offline_device_of_a_section_goes_at_once_after_one_question() {
    let (d, _engine, mut c) = desk("remove-offline", 0);
    let away = |c: &mut confluence_client::Client| slots(c).iter().filter(|s| !s.online).count();
    assert_eq!(away(&mut c), 2);
    let mut h = open(&d, Finish::Graphite, 1600.0, 1000.0);
    section_menu(&mut h);
    pump_until(&mut h, "its item", LONG, |h| has(h, "Remove all offline devices\u{2026}"));
    settle(&mut h);
    press(&mut h, "Remove all offline devices\u{2026}");
    pump_until(&mut h, "the question", LONG, |h| {
        h.query_all_by_label_contains("Remove 2 offline devices from Windows?").next().is_some()
    });
    assert_eq!(away(&mut c), 2, "nothing happens before the answer");
    settle(&mut h);
    press(&mut h, "Remove the offline devices");
    pump_until(&mut h, "both gone", LONG, |_| away(&mut c) == 0);
    assert!(stream(&mut c).is_some(), "other sections are left alone");
    c.call(Command::Shutdown).unwrap();
}

/// Pictures of the keys, the question on a card, the bin and the offline ones.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn removal_in_pictures() {
    let (d, _engine, mut c) = desk("remove-shots", 2);
    fill(&mut c, "net-out:2", DeviceKind::NetSend, "127.0.0.1:9/Talkback:2");
    fill(&mut c, "vban-out:1", DeviceKind::VbanSend, "127.0.0.1:6980/Stream1:2:s24");
    for (finish, tag) in [(Finish::Graphite, ""), (Finish::Slate, "-slate"), (Finish::Silver, "-silver")] {
        let shot = |h: &mut Desk, name: &str| {
            for _ in 0..8 {
                h.step();
            }
            h.snapshot(format!("{name}{tag}"));
            let _errors = h.take_snapshot_results().into_inner();
        };
        let mut h = open(&d, finish, 1400.0, 900.0);
        h.get_by_label("Remove NET OUT 1").scroll_to_me();
        settle(&mut h);
        settle(&mut h);
        press(&mut h, "Remove NET OUT 1");
        shot(&mut h, "remove-asks");
        press(&mut h, "Keep the device");
        settle(&mut h);
        carry_to_the_bin(&mut h, "NET OUT 2");
        shot(&mut h, "remove-bin");
        h.event(Event::PointerGone);
    }
    let mut h = open(&d, Finish::Graphite, 1400.0, 900.0);
    section_menu(&mut h);
    settle(&mut h);
    press(&mut h, "Remove all offline devices\u{2026}");
    for _ in 0..8 {
        h.step();
    }
    h.snapshot("remove-offline");
    // Compact cards have the same key and the same question.
    let mut h = harness_sized(compact(&d), 1100.0, 700.0);
    pump_until(&mut h, "the key", LONG, |h| has(h, "Remove NET OUT 1"));
    h.get_by_label("Remove NET OUT 1").scroll_to_me();
    settle(&mut h);
    settle(&mut h);
    press(&mut h, "Remove NET OUT 1");
    for _ in 0..8 {
        h.step();
    }
    h.snapshot("remove-asks-compact");
    let _errors = h.take_snapshot_results().into_inner();
    c.call(Command::Shutdown).unwrap();
}
