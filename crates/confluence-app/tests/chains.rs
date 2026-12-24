//! Buses in series shown by their ends, and devices hidden on Flow left out of
//! the matrix, against the real engine.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use confluence_api::{Command, DeviceKind, Response, SlotState};
use confluence_app::app::ConfluenceApp;
use confluence_app::gear::skins::Finish;
use confluence_app::matrix::Selection;
use eframe::egui::accesskit::Role;
use eframe::egui::Key;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use support::*;

const LONG: Duration = Duration::from_secs(15);
const RUN: &str = "Voice \u{203a} Warmth \u{203a} Space";

type Desk = Harness<'static, ConfluenceApp>;

/// A desk with one chain of three buses, fed by VASIO A and heard on VASIO B,
/// and a bus of its own beside it.
struct Rig {
    d: EngineDir,
    engine: Engine,
    c: confluence_client::Client,
}

fn slot(c: &mut confluence_client::Client, name: &str) -> SlotState {
    slots(c).into_iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn route(c: &mut confluence_client::Client, input: u32, output: u32) {
    let r = c.call(Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false }).unwrap();
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
}

fn rig(tag: &str) -> Rig {
    let d = EngineDir::new(tag);
    let engine = Engine::spawn(&d);
    let mut c = client(&d);
    for name in ["1:4x4", "2:4x4"] {
        c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: name.into() }).unwrap();
    }
    for name in ["Voice", "Warmth", "Space", "Drums"] {
        c.call(Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None }).unwrap();
    }
    let at = |c: &mut confluence_client::Client, n| slot(c, n);
    let (a, b) = (at(&mut c, "VASIO A"), at(&mut c, "VASIO B"));
    let (voice, warmth, space, drums) =
        (at(&mut c, "Voice"), at(&mut c, "Warmth"), at(&mut c, "Space"), at(&mut c, "Drums"));
    for k in 0..2 {
        route(&mut c, a.first_input + k, voice.first_output + k);
        route(&mut c, voice.first_input + k, warmth.first_output + k);
        route(&mut c, warmth.first_input + k, space.first_output + k);
        route(&mut c, space.first_input + k, b.first_output + k);
        route(&mut c, a.first_input + 2 + k, drums.first_output + k);
        route(&mut c, drums.first_input + k, b.first_output + 2 + k);
    }
    Rig { d, engine, c }
}

fn has(h: &Desk, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn open(rig: &Rig, w: f32, h: f32) -> Desk {
    let mut app = app_for(&rig.d);
    app.inspector_open = false;
    let mut h = harness_sized(app, w, h);
    pump_until(&mut h, "the chain's routes", LONG, |h| h.state().state().is_some_and(|s| s.points.len() == 12));
    pump_until(&mut h, "the grid", LONG, |h| has(h, "VASIO A inputs"));
    settle(&mut h);
    h
}

fn ends_only(h: &mut Desk) {
    h.get_by_label("Chains: Ends only").click();
    settle(h);
    assert!(h.state().prefs().layout.chain_ends, "the choice is kept");
    assert!(has(h, &format!("{RUN} inputs")) && has(h, &format!("{RUN} outputs")), "one band for all three");
}

fn done(mut rig: Rig) {
    rig.c.call(Command::Shutdown).unwrap();
    drop(rig.engine);
}

#[test]
fn buses_in_series_become_one_band_whose_cells_are_the_true_channels() {
    let mut rig = rig("chain-ends");
    let mut h = open(&rig, 1400.0, 900.0);
    assert!(has(&h, "Voice inputs") && has(&h, "Warmth inputs") && has(&h, "Space inputs"), "all of it at first");
    ends_only(&mut h);
    for inner in ["Voice inputs", "Warmth inputs", "Warmth outputs", "Space outputs"] {
        assert!(!has(&h, inner), "{inner} is not shown by itself");
    }
    assert!(has(&h, "Drums inputs"), "a bus of its own stays");
    // In at the first bus, out at the last.
    let (voice, space) = (slot(&mut rig.c, "Voice"), slot(&mut rig.c, "Space"));
    let (a, b) = (slot(&mut rig.c, "VASIO A"), slot(&mut rig.c, "VASIO B"));
    let cell = |h: &Desk, from: &str, to: &str| {
        let label = format!("{from} \u{2192} {to}");
        h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l == label)).click();
    };
    cell(&h, "VASIO A in 2", &format!("{RUN} send 1"));
    settle(&mut h);
    let want = Selection::Cell { input: a.first_input + 1, output: voice.first_output };
    assert_eq!(h.state().selection(), want);
    h.key_press(Key::Space);
    let on = (a.first_input + 1, voice.first_output);
    pump_until(&mut h, "the new route", LONG, |h| h.state().point(on.0, on.1).is_some());
    cell(&h, &format!("{RUN} return 1"), "VASIO B out 1");
    settle(&mut h);
    let want = Selection::Cell { input: space.first_input, output: b.first_output };
    assert_eq!(h.state().selection(), want);
    // The arrows walk over what is shown: one down is the last bus's second
    // return, two down the next band's first.
    h.key_press(Key::ArrowDown);
    settle(&mut h);
    let want = Selection::Cell { input: space.first_input + 1, output: b.first_output };
    assert_eq!(h.state().selection(), want);
    h.key_press(Key::ArrowDown);
    settle(&mut h);
    let drums = slot(&mut rig.c, "Drums");
    let want = Selection::Cell { input: drums.first_input, output: b.first_output };
    assert_eq!(h.state().selection(), want);
    done(rig);
}

#[test]
fn one_chain_is_opened_in_place_by_its_badge_and_stays_open() {
    let rig = rig("chain-open");
    let mut h = open(&rig, 1400.0, 900.0);
    ends_only(&mut h);
    h.get_by_label(&format!("Open chain {RUN}, inputs")).click();
    settle(&mut h);
    assert!(has(&h, "Warmth inputs") && has(&h, "Warmth outputs"), "both axes open");
    assert!(!h.state().prefs().layout.open_chains.is_empty(), "and it is remembered");
    let kept = h.state().prefs().clone();
    drop(h);
    let mut app = app_for(&rig.d);
    app.set_prefs(kept);
    let mut h = harness_sized(app, 1400.0, 900.0);
    pump_until(&mut h, "it open again", LONG, |h| has(h, "Warmth inputs"));
    settle(&mut h);
    h.get_by_label(&format!("Close chain {RUN}, outputs")).click();
    settle(&mut h);
    assert!(has(&h, &format!("{RUN} inputs")) && !has(&h, "Warmth inputs"));
    assert!(h.state().prefs().layout.open_chains.is_empty());
    done(rig);
}

#[test]
fn a_chain_comes_apart_as_soon_as_an_inner_bus_is_routed_elsewhere() {
    let mut rig = rig("chain-branch");
    let mut h = open(&rig, 1400.0, 900.0);
    ends_only(&mut h);
    let (warmth, b) = (slot(&mut rig.c, "Warmth"), slot(&mut rig.c, "VASIO B"));
    route(&mut rig.c, warmth.first_input, b.first_output + 3);
    pump_until(&mut h, "the branch in the open", LONG, |h| has(h, "Space inputs"));
    assert!(has(&h, "Voice \u{203a} Warmth inputs"), "what is still in series stays one band");
    let r = rig.c.call(Command::RemovePoint { input: warmth.first_input, output: b.first_output + 3 }).unwrap();
    assert!(!matches!(r, Response::Error { .. }), "{r:?}");
    pump_until(&mut h, "one band again", LONG, |h| has(h, &format!("{RUN} inputs")));
    done(rig);
}

#[test]
fn a_chains_band_moves_folds_and_is_switched_from_its_menu() {
    let rig = rig("chain-band");
    let mut h = open(&rig, 1400.0, 900.0);
    ends_only(&mut h);
    let top = |h: &Desk, strip: &str| h.get_by_label(strip).rect().top();
    let run = format!("{RUN} inputs");
    assert!(top(&h, "VASIO A inputs") < top(&h, &run));
    h.get_by_label(&run).click_secondary();
    pump_until(&mut h, "its menu", LONG, |h| has(h, "Move to top"));
    settle(&mut h);
    h.get_by_label("Move to top").click();
    settle(&mut h);
    assert!(top(&h, &run) < top(&h, "VASIO A inputs"), "the whole chain went first");
    h.get_by_label(&format!("Fold {RUN} inputs")).click();
    settle(&mut h);
    assert!(has(&h, &format!("Unfold {RUN} inputs")), "it folds as any band does");
    h.get_by_label(&run).click_secondary();
    pump_until(&mut h, "its menu", LONG, |h| h.query_all_by_label("Chains: Full").count() == 2);
    let full = h.query_all_by_label("Chains: Full").map(|n| n.rect()).max_by(|a, b| a.top().total_cmp(&b.top()));
    let at = full.unwrap().center();
    use eframe::egui::{Event, PointerButton};
    h.event(Event::PointerMoved(at));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    settle(&mut h);
    assert!(!h.state().prefs().layout.chain_ends && has(&h, "Warmth inputs"), "every bus is back");
    done(rig);
}

#[test]
fn devices_hidden_on_flow_are_left_out_only_when_asked_and_are_counted() {
    let mut rig = rig("chain-hidden");
    let mut h = open(&rig, 1400.0, 900.0);
    let drums = slot(&mut rig.c, "Drums").color_key();
    let mut prefs = h.state().prefs().clone();
    prefs.layout.hidden.insert(drums.clone());
    h.state_mut().set_prefs(prefs);
    settle(&mut h);
    assert!(has(&h, "Drums inputs"), "the matrix shows it until told otherwise");
    h.get_by_label("Leave out devices hidden on Flow").click();
    settle(&mut h);
    assert!(!has(&h, "Drums inputs") && !has(&h, "Drums outputs"));
    assert!(has(&h, "1 hidden"), "it has routes, so it is told of");
    assert!(h.state().prefs().layout.leave_out_hidden);
    let n = |h: &Desk| h.state().state().unwrap().points.len();
    assert_eq!(n(&h), 12, "nothing was routed");
    h.get_by_label("Leave out devices hidden on Flow").click();
    settle(&mut h);
    assert!(has(&h, "Drums inputs") && !has(&h, "1 hidden"));
    done(rig);
}

#[test]
fn the_palette_and_settings_switch_the_matrix_too() {
    let rig = rig("chain-palette");
    let mut h = open(&rig, 1400.0, 900.0);
    h.key_press_modifiers(eframe::egui::Modifiers::COMMAND, Key::K);
    settle(&mut h);
    h.get_by_label("Find or route").type_text("ends only");
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(h.state().prefs().layout.chain_ends);
    h.get_by_label("Settings").click();
    pump_until(&mut h, "the matrix's switches", LONG, |h| has(h, "Chains by their ends only"));
    h.get_by_label("Chains by their ends only").scroll_to_me();
    click_when_still(&mut h, "Chains by their ends only");
    settle(&mut h);
    assert!(!h.state().prefs().layout.chain_ends);
    done(rig);
}

/// Pictures of a chain whole, by its ends and opened, and of what is left out.
#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn chains_in_pictures() {
    let mut rig = rig("chain-shots");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    write_wav(&path, 48_000, 48_000 * 60);
    let pad = confluence_api::SoundPad::new("Tone", path.to_str().unwrap());
    rig.c.call(Command::LoadSoundClip { pad: Box::new(pad) }).unwrap();
    // A second pair in series, so an open chain stands beside a closed one.
    for name in ["Room", "Hall"] {
        let add = Command::AddBus { name: name.into(), channels: 2, first_input: None, first_output: None };
        rig.c.call(add).unwrap();
    }
    let (room, hall) = (slot(&mut rig.c, "Room"), slot(&mut rig.c, "Hall"));
    let (sb, b) = (slot(&mut rig.c, "Soundboard"), slot(&mut rig.c, "VASIO B"));
    for k in 0..2 {
        route(&mut rig.c, sb.first_input + k, room.first_output + k);
        route(&mut rig.c, room.first_input + k, hall.first_output + k);
        route(&mut rig.c, hall.first_input + k, b.first_output + k);
    }
    let drums = slot(&mut rig.c, "Drums").color_key();
    for (finish, tag) in [(Finish::Graphite, ""), (Finish::Slate, "-slate"), (Finish::Silver, "-silver")] {
        let mut app = app_for(&rig.d);
        app.set_finish(finish);
        app.inspector_open = false;
        let mut h = harness_sized(app, 1300.0, 900.0);
        pump_until(&mut h, "the routes", LONG, |h| h.state().state().is_some_and(|s| s.points.len() == 18));
        let shot = |h: &mut Desk, name: &str| {
            for _ in 0..12 {
                h.step();
            }
            h.snapshot(format!("{name}{tag}"));
            let _errors = h.take_snapshot_results().into_inner();
        };
        if finish == Finish::Graphite {
            shot(&mut h, "chains-full");
        }
        h.get_by_label("Chains: Ends only").click();
        shot(&mut h, "chains-ends");
        if finish == Finish::Graphite {
            h.get_by_label(&format!("Open chain {RUN}, inputs")).click();
            let mut prefs = h.state().prefs().clone();
            settle(&mut h);
            prefs.layout = h.state().prefs().layout.clone();
            prefs.layout.hidden.insert(drums.clone());
            prefs.layout.leave_out_hidden = true;
            h.state_mut().set_prefs(prefs);
            shot(&mut h, "chains-opened-and-hidden");
            h.get_by_label("Settings").click();
            pump_until(&mut h, "the matrix's switches", LONG, |h| has(h, "Chains by their ends only"));
            h.get_by_label("Chains by their ends only").scroll_to_me();
            shot(&mut h, "settings-matrix");
        }
    }
    done(rig);
}
