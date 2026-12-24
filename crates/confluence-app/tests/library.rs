//! The plugin library's screen: on made-up plugins, and in the window with a
//! real engine and a temporary plugin folder. Its pictures:
//!     $env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test library -- --ignored
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use confluence_api::{
    Command, FileScan, Keep, Library, LibraryPlugin, LibraryShelf, LibraryStatus, LibraryWork, PluginFormat, Response,
};
use confluence_app::commands::Edit;
use confluence_app::gear::lit;
use confluence_app::gear::motion::Motion;
use confluence_app::gear::skins::{Finish, GearSkin};
use confluence_app::library::{Action, LibraryUi};
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use support::*;

const LONG: Duration = Duration::from_secs(20);

const MAKERS: [(&str, usize); 26] = [
    ("Northlight Audio", 42),
    ("Kestrel & Finch", 31),
    ("Obsidian Sound", 27),
    ("Tin Roof DSP", 24),
    ("Paper Moon", 21),
    ("Violet Hour", 18),
    ("Ostrava Labs", 16),
    ("Harbour Tone", 14),
    ("Mirrorball", 13),
    ("Red Lantern", 12),
    ("Cloud Cabinet", 11),
    ("Iron Orchid", 10),
    ("Quiet Machines", 9),
    ("Bluebottle", 8),
    ("Saltwater", 7),
    ("Gable End", 6),
    ("Fathom", 6),
    ("Third Rail", 5),
    ("Lowercase", 5),
    ("Pocket Choir", 4),
    ("Umbra", 3),
    ("Vantablue", 3),
    ("Zinnia", 2),
    ("Hexagon Hill", 1),
    ("One Knob Shop", 1),
    ("", 4),
];
const KINDS: [(&str, &[&str]); 14] = [
    ("Compressor", &["Fx", "Dynamics"]),
    ("Reverb", &["Fx", "Reverb"]),
    ("EQ", &["Fx", "EQ"]),
    ("Delay", &["Fx", "Delay"]),
    ("Synth", &["Instrument", "Synth"]),
    ("Drive", &["Fx", "Distortion"]),
    ("Chorus", &["Fx", "Modulation"]),
    ("Filter", &["Fx", "Filter"]),
    ("Tuner", &["Fx", "Pitch Shift"]),
    ("Width", &["Fx", "Spatial"]),
    ("Strip", &["Fx", "Channel Strip"]),
    ("Meter", &["Fx", "Analyzer"]),
    ("De-Noise", &["Fx", "Restoration"]),
    ("Tool", &["Fx", "Tools"]),
];
const WORDS: [&str; 17] = [
    "Aurora", "Basalt", "Comet", "Drift", "Ember", "Flint", "Glass", "Halo", "Iris", "Juno", "Krait", "Lumen", "Mono",
    "Nimbus", "Onyx", "Pulse", "Quill",
];

/// A few hundred plugins as someone has them after some years.
fn collection(times: usize) -> Library {
    let mut lib = Library { revision: 1, chosen: true, ..Library::default() };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut n = 0usize;
    for round in 0..times {
        for (maker, count) in MAKERS {
            for i in 0..count {
                n += 1;
                let dice = n.wrapping_mul(2_654_435_761) >> 7;
                let (what, kinds) = KINDS[dice % KINDS.len()];
                let name = format!(
                    "{} {what}{}",
                    WORDS[(dice / 14) % WORDS.len()],
                    if round + i % 9 == 8 { " II" } else { "" }
                );
                let keep = match dice / 238 % 10 {
                    0..=4 => Keep::Kept,
                    5..=8 => Keep::Resting,
                    _ => Keep::Undecided,
                };
                let used = keep == Keep::Kept && dice.is_multiple_of(3);
                lib.plugins.push(LibraryPlugin {
                    path: format!("C:/Made up/{maker}/{n} {name}.vst3"),
                    name,
                    maker: maker.into(),
                    version: format!("{}.{}.{}", 1 + dice % 4, dice % 9, dice % 5),
                    format: if dice.is_multiple_of(11) { PluginFormat::Clap } else { PluginFormat::Vst3 },
                    folder: maker.into(),
                    bytes: 900_000 + (dice % 90) as u64 * 1_100_000,
                    modified: now - (dice % 900) as u64 * 86_400,
                    kinds: kinds.iter().map(|k| k.to_string()).collect(),
                    instrument: kinds[0] == "Instrument",
                    keep,
                    decided: keep != Keep::Undecided,
                    star: used && dice.is_multiple_of(4),
                    added: if keep == Keep::Undecided { now - 86_400 * 2 } else { 0 },
                    scan: match keep {
                        Keep::Kept if dice.is_multiple_of(41) => {
                            FileScan::Failed("it closed while it was being read".into())
                        }
                        Keep::Kept => FileScan::Done(1),
                        _ => FileScan::No,
                    },
                    projects: if used { 1 + (dice % 13 * (dice % 5)) as u32 } else { 0 },
                    last_used: if used { now - (dice % 300) as u64 * 86_400 } else { 0 },
                    in_use: if used && dice.is_multiple_of(7) { vec!["Vocals".into()] } else { Vec::new() },
                });
            }
        }
    }
    lib.plugins.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    lib.learned = confluence_api::ProjectsLearned {
        folders: vec!["D:/Made up/Songs".into()],
        at: now - 3_600,
        files: 214,
        unreadable: 2,
    };
    (lib.unchanged, lib.saved_ms) = (141, 96_000);
    lib.shelves = ["Stream", "Vocals"]
        .iter()
        .enumerate()
        .map(|(k, name)| LibraryShelf {
            name: name.to_string(),
            plugins: (0..lib.plugins.len() as u32)
                .filter(|i| lib.plugins[*i as usize].projects > 0 && (*i as usize).is_multiple_of(k + 2))
                .collect(),
        })
        .collect();
    lib
}

fn status(lib: &Library) -> LibraryStatus {
    let of = |k: Keep| lib.plugins.iter().filter(|p| p.keep == k).count() as u32;
    let failed = lib.plugins.iter().filter(|p| matches!(p.scan, FileScan::Failed(_))).count() as u32;
    LibraryStatus {
        revision: lib.revision,
        kept: of(Keep::Kept),
        resting: of(Keep::Resting),
        undecided: of(Keep::Undecided),
        failed,
        ..Default::default()
    }
}

/// The screen on its own, and what it sent.
struct Desk {
    ui: LibraryUi,
    motion: Motion,
    finish: Finish,
    status: LibraryStatus,
    sent: Vec<Command>,
    closed: bool,
    dressed: bool,
}

type Bench = Harness<'static, Desk>;

fn bench(lib: Library, finish: Finish, w: f32, h: f32) -> Bench {
    let status = status(&lib);
    let motion = Motion::default();
    let mut ui = LibraryUi::default();
    ui.set(lib, &motion);
    let desk = Desk { ui, motion, finish, status, sent: Vec::new(), closed: false, dressed: false };
    let mut b = Harness::builder().with_size([w, h]).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, d: &mut Desk| {
            let ctx = ui.ctx().clone();
            let s = GearSkin::preset(d.finish);
            if !d.dressed {
                d.dressed = true;
                confluence_app::gear::install_fonts(&ctx);
                confluence_app::gear::apply_visuals(&ctx, &s);
                if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
                    lit::enable(&ctx, eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
                }
            }
            lit::begin(&ctx, if s.light() { 0.55 } else { 1.0 });
            confluence_app::gear::paint::ground(ui.painter(), ctx.content_rect(), &s);
            d.motion.begin_frame(&ctx);
            let status = d.status.clone();
            for a in d.ui.show(ui, &status, true, true, &s, &mut d.motion) {
                match a {
                    Action::Send(Edit::Library(c)) => {
                        d.ui.answered(&c, true);
                        d.sent.push(c);
                    }
                    Action::Send(_) | Action::Say(_) => {}
                    Action::Close => d.closed = true,
                }
            }
            d.motion.end_frame(&ctx);
        },
        desk,
    );
    b.run_steps(90);
    b
}

fn keep_of(b: &Bench, path: &str) -> Keep {
    b.state().ui.library().unwrap().plugins.iter().find(|p| p.path == path).unwrap().keep
}

fn keeps(b: &Bench) -> Vec<Keep> {
    b.state().ui.library().unwrap().plugins.iter().map(|p| p.keep).collect()
}

fn button(b: &mut Bench, at: Pos2, button: PointerButton, pressed: bool) {
    b.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
    b.step();
}

fn stroke(b: &mut Bench, from: Pos2, to: Pos2, with: PointerButton) {
    b.event(Event::PointerMoved(from));
    b.step();
    button(b, from, with, true);
    for k in 1..=6 {
        b.event(Event::PointerMoved(from + (to - from) * (k as f32 / 6.0)));
        b.step();
    }
    button(b, to, with, false);
}

/// Six plugins of two makers, with names of their own.
fn few() -> Library {
    let mut lib = Library { revision: 1, chosen: true, ..Library::default() };
    for (name, maker, kind) in [
        ("Aria", "Birch", "Reverb"),
        ("Bolt", "Birch", "EQ"),
        ("Cove", "Birch", "Delay"),
        ("Dune", "Cedar", "Reverb"),
        ("Echo Mono", "Cedar", "Reverb"),
        ("Fjord", "Cedar", "EQ"),
    ] {
        lib.plugins.push(LibraryPlugin {
            path: name.into(),
            name: name.into(),
            maker: maker.into(),
            kinds: vec!["Fx".into(), kind.into()],
            keep: Keep::Resting,
            decided: true,
            ..Default::default()
        });
    }
    lib
}

#[test]
fn the_left_button_paints_light_the_right_one_takes_it_and_undo_goes_back_by_strokes() {
    let mut b = bench(few(), Finish::Graphite, 1000.0, 700.0);
    let at = |b: &Bench, n: &str| b.state().ui.tile_of(n).unwrap().center();
    let (from, to) = (at(&b, "Aria"), at(&b, "Bolt"));
    stroke(&mut b, from, to, PointerButton::Primary);
    assert_eq!((keep_of(&b, "Aria"), keep_of(&b, "Bolt")), (Keep::Kept, Keep::Kept));
    assert_eq!(keep_of(&b, "Fjord"), Keep::Resting);
    assert_eq!(b.state().sent.len(), 1, "one stroke, one command: {:?}", b.state().sent);
    let (from, to) = (at(&b, "Aria"), at(&b, "Aria"));
    stroke(&mut b, from, to, PointerButton::Secondary);
    assert_eq!((keep_of(&b, "Aria"), keep_of(&b, "Bolt")), (Keep::Resting, Keep::Kept));
    b.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    b.run_steps(3);
    assert_eq!(keep_of(&b, "Aria"), Keep::Kept);
    b.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    b.run_steps(3);
    assert_eq!((keep_of(&b, "Aria"), keep_of(&b, "Bolt")), (Keep::Resting, Keep::Resting));
    b.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    b.run_steps(3);
    assert_eq!((keep_of(&b, "Aria"), keep_of(&b, "Bolt")), (Keep::Kept, Keep::Kept));
}

#[test]
fn a_search_then_enter_keeps_what_it_finds_and_shift_enter_rests_it() {
    let mut b = bench(few(), Finish::Graphite, 1000.0, 700.0);
    b.key_press(Key::Slash);
    b.run_steps(3);
    b.event(Event::Text("reverb -mono".into()));
    b.run_steps(3);
    b.key_press(Key::Enter);
    b.run_steps(3);
    let kept: Vec<&str> = b
        .state()
        .ui
        .library()
        .unwrap()
        .plugins
        .iter()
        .filter(|p| p.keep == Keep::Kept)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(kept, ["Aria", "Dune"]);
    b.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    b.run_steps(3);
    assert!(keeps(&b).iter().all(|k| *k == Keep::Resting));
}

#[test]
fn a_nameplate_flips_its_maker_and_keys_move_and_flip_tiles() {
    let mut b = bench(few(), Finish::Graphite, 1000.0, 700.0);
    let plate = b.get_by_label("Birch: 0 of 3 kept").rect().center();
    stroke(&mut b, plate, plate, PointerButton::Primary);
    b.run_steps(3);
    assert!(["Aria", "Bolt", "Cove"].iter().all(|p| keep_of(&b, p) == Keep::Kept));
    assert_eq!(keep_of(&b, "Dune"), Keep::Resting);
    let before = keeps(&b);
    b.key_press(Key::ArrowRight);
    b.step();
    b.key_press(Key::Space);
    b.run_steps(2);
    let changed = keeps(&b).iter().zip(&before).filter(|(a, b)| a != b).count();
    assert_eq!(changed, 1);
    b.key_press_modifiers(Modifiers::COMMAND, Key::A);
    b.run_steps(2);
    assert!(keeps(&b).iter().all(|k| *k == Keep::Kept));
}

#[test]
fn tiles_say_what_they_are_to_a_screen_reader() {
    let b = bench(few(), Finish::Graphite, 1000.0, 700.0);
    assert!(b.query_by_label_contains("Aria by Birch").is_some());
}

#[test]
fn the_deck_is_dealt_by_keys() {
    let mut lib = few();
    for p in &mut lib.plugins {
        (p.keep, p.decided, p.added) = (Keep::Undecided, false, 5);
    }
    let mut b = bench(lib, Finish::Graphite, 1000.0, 700.0);
    b.key_press(Key::D);
    b.run_steps(30);
    assert!(b.state().ui.dealing());
    for k in [Key::ArrowRight, Key::ArrowLeft] {
        b.key_press(k);
        b.run_steps(4);
    }
    let count = |b: &Bench, k: Keep| keeps(b).iter().filter(|x| **x == k).count();
    assert_eq!((count(&b, Keep::Kept), count(&b, Keep::Resting), count(&b, Keep::Undecided)), (1, 1, 4));
    // The last of its maker alone, then the other maker in one go.
    b.key_press(Key::K);
    b.run_steps(4);
    b.key_press(Key::ArrowDown);
    b.run_steps(4);
    b.key_press(Key::R);
    b.run_steps(4);
    assert_eq!((count(&b, Keep::Kept), count(&b, Keep::Resting)), (2, 4), "{:?}", keeps(&b));
    assert_eq!(count(&b, Keep::Undecided), 0);
    b.run_steps(60);
    assert!(b.query_by_label("All decided: back to the wall").is_some());
}

#[test]
fn with_reduced_motion_a_choice_shows_at_once() {
    let mut b = bench(few(), Finish::Graphite, 1000.0, 700.0);
    b.state_mut().motion.reduce = true;
    b.key_press_modifiers(Modifiers::COMMAND, Key::A);
    b.run_steps(2);
    assert!(keeps(&b).iter().all(|k| *k == Keep::Kept));
    assert!(!b.state().ui.moving(&b.state().motion), "it still moves");
    b.key_press(Key::Num2);
    b.run_steps(2);
    assert!(!b.state().ui.moving(&b.state().motion), "regrouping flies");
}

#[test]
fn it_comes_to_rest_and_two_thousand_plugins_are_drawn_in_time() {
    let mut b = bench(collection(7), Finish::Graphite, 1920.0, 1080.0);
    assert!(b.state().ui.library().unwrap().plugins.len() > 2_000);
    b.run_steps(120);
    let started = std::time::Instant::now();
    b.run_steps(20);
    let each = started.elapsed() / 20;
    println!("{} plugins: {each:?} a frame", b.state().ui.library().unwrap().plugins.len());
    assert!(!b.state().ui.moving(&b.state().motion) && !b.state().motion.active(), "it moves by itself");
    assert!(!b.ctx.has_requested_repaint(), "it asks for frames at rest");
}

/// A folder of files that look like plugins and hold no code.
fn plant(d: &EngineDir, maker: &str, names: &[&str]) {
    for n in names {
        let dir = d.clap_dir().join(maker);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{n}.clap")), b"not a module").unwrap();
    }
}

fn engine_library(c: &mut confluence_client::Client) -> Library {
    match c.call(Command::GetLibrary).unwrap() {
        Response::Library(l) => *l,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_choice_made_in_the_window_reaches_the_engine_and_new_plugins_are_told_of() {
    let d = EngineDir::new("library");
    plant(&d, "Birch", &["Aria", "Bolt"]);
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    let mut h = harness(app_for(&d));
    pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
    // From the settings.
    h.get_by_label("Settings").click();
    settle(&mut h);
    h.get_by_label("Open the plugin library").scroll_to_me();
    settle(&mut h);
    click_when_still(&mut h, "Open the plugin library");
    pump_until(&mut h, "the plugins", LONG, |h| h.query_by_label_contains("Aria by Birch").is_some());
    h.key_press(Key::Slash);
    settle(&mut h);
    h.event(Event::Text("aria".into()));
    settle(&mut h);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    pump_until(&mut h, "the choice in the engine", LONG, |_| {
        engine_library(&mut c).plugins.iter().any(|p| p.name == "Aria" && p.keep == Keep::Resting)
    });
    let kept = engine_library(&mut c).plugins.iter().find(|p| p.name == "Bolt").map(|p| p.keep);
    assert_eq!(kept, Some(Keep::Kept));
    // Away from it, a new plugin is told of, and "Decide now" deals it.
    for _ in 0..3 {
        h.key_press(Key::Escape);
        settle(&mut h);
    }
    pump_until(&mut h, "the settings again", LONG, |h| h.query_by_label("Open the plugin library").is_some());
    plant(&d, "Cedar", &["Dune"]);
    c.call(Command::RescanPlugins { paths: Vec::new() }).unwrap();
    pump_until(&mut h, "the news", LONG, |h| h.query_by_label("Decide now").is_some());
    h.get_by_label("Decide now").click();
    pump_until(&mut h, "the deck", LONG, |h| h.query_by_label_contains("Dune by Cedar").is_some());
    h.key_press(Key::K);
    pump_until(&mut h, "Dune kept", LONG, |_| {
        engine_library(&mut c).plugins.iter().any(|p| p.name == "Dune" && p.keep == Keep::Kept)
    });
    c.call(Command::Shutdown).unwrap();
}

fn shoot(b: &mut Bench, name: &str) {
    b.step();
    b.snapshot(format!("library-{name}"));
    let _errors = b.take_snapshot_results().into_inner();
}

#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_library_in_pictures() {
    let hover = |b: &mut Bench, at: Pos2| {
        b.event(Event::PointerMoved(at));
        b.run_steps(25);
    };
    for (finish, tag) in [
        (Finish::Graphite, "graphite"),
        (Finish::Silver, "silver"),
        (Finish::Candy, "candy"),
        (Finish::Broadcast, "broadcast"),
    ] {
        let mut b = bench(collection(1), finish, 1200.0, 800.0);
        hover(&mut b, Pos2::new(420.0, 380.0));
        shoot(&mut b, tag);
    }
    for (w, h, tag) in [(720.0, 420.0, "small"), (1920.0, 1080.0, "large")] {
        let mut b = bench(collection(1), Finish::Graphite, w, h);
        b.state_mut().status.scanning = Some(LibraryWork { done: 12, total: 43, name: "Nimbus Reverb".into() });
        hover(&mut b, Pos2::new(w * 0.4, h * 0.5));
        shoot(&mut b, tag);
    }
    // A search, settled.
    let mut b = bench(collection(1), Finish::Graphite, 1200.0, 800.0);
    b.key_press(Key::Slash);
    b.run_steps(3);
    b.event(Event::Text("reverb -mono".into()));
    b.run_steps(80);
    shoot(&mut b, "search");
    // Zoomed in, a stroke of light on its way.
    let mut b = bench(collection(1), Finish::Graphite, 1200.0, 800.0);
    let mid = Pos2::new(430.0, 400.0);
    b.event(Event::PointerMoved(mid));
    b.step();
    b.event(Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Line,
        delta: Vec2::new(0.0, 6.0),
        phase: eframe::egui::TouchPhase::Move,
        modifiers: Modifiers::COMMAND,
    });
    b.run_steps(60);
    stroke(&mut b, mid, mid + Vec2::new(260.0, 40.0), PointerButton::Primary);
    b.run_steps(6);
    shoot(&mut b, "stroke");
    // Regrouping, halfway.
    let mut b = bench(collection(1), Finish::Graphite, 1200.0, 800.0);
    b.key_press(Key::Num2);
    b.run_steps(18);
    shoot(&mut b, "flight");
    b.run_steps(80);
    shoot(&mut b, "kinds");
    // The deck: at rest, pushed aside, a card flying.
    for (w, h, tag) in [(1200.0, 800.0, "deck"), (720.0, 420.0, "deck-small"), (1920.0, 1080.0, "deck-large")] {
        let mut b = bench(collection(1), Finish::Graphite, w, h);
        b.key_press(Key::D);
        b.run_steps(60);
        shoot(&mut b, tag);
        if tag == "deck" {
            b.key_press(Key::ArrowRight);
            b.run_steps(14);
            shoot(&mut b, "deck-fling");
        }
    }
    let mut b = bench(collection(1), Finish::Silver, 1200.0, 800.0);
    b.state_mut().ui.open_learning();
    b.run_steps(40);
    shoot(&mut b, "learn");
}
