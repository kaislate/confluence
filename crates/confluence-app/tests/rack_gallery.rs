//! Pictures of the Rack screen on a made-up engine: the gallery beside the
//! rack and over the window, a chain with a signal in it, folded, and while
//! something is dragged. Run on a workstation with a GPU:
//! `$env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test rack_gallery -- --ignored`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod made_up;

use std::collections::{BTreeMap, HashMap};

use confluence_api::{
    meter_byte, BusChain, ChainEffect, ClockRole, EffectLevel, EngineStatus, LoadedPlugin, MeterFrame, PluginInfo,
    PluginStatus, SlotState, State,
};
use confluence_app::gear::lit;
use confluence_app::gear::motion::Motion;
use confluence_app::gear::paint;
use confluence_app::gear::skins::{Finish, GearSkin};
use confluence_app::rack_screen::stock::{Library, LocalLibrary, Place, Stock};
use confluence_app::rack_screen::{show, RackState, Views};
use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, UiBuilder, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

fn slot(id: u32, name: &str, bus: bool) -> SlotState {
    SlotState {
        input_names: Vec::new(),
        output_names: Vec::new(),
        label: None,
        input_labels: Vec::new(),
        output_labels: Vec::new(),
        id,
        name: name.into(),
        device: if bus { confluence_api::BUS_DEVICE } else { "asio" }.into(),
        role: ClockRole::Soft,
        online: true,
        first_input: id * 2,
        inputs: 2,
        first_output: id * 2,
        outputs: 2,
        color: None,
    }
}

fn state(buses: &[&str]) -> State {
    State {
        version: 0,
        status: EngineStatus {
            master: "internal".into(),
            sample_rate: 48_000.0,
            block: 256,
            blocks: 0,
            dsp_load: 0.0,
            xruns: 0,
        },
        slots: std::iter::once(slot(0, "Card", false))
            .chain(buses.iter().enumerate().map(|(i, n)| slot(i as u32 + 1, n, true)))
            .collect(),
        points: Vec::new(),
        devices: Vec::new(),
        notices: Vec::new(),
        plugins: Vec::new(),
        bad_plugins: Vec::new(),
        bus_plugins: Vec::new(),
        scenes: Vec::new(),
        current_scene: None,
        morphing: false,
        midi_inputs: Vec::new(),
        midi_bindings: Vec::new(),
        midi_learning: None,
        scripts: Vec::new(),
        peers: Vec::new(),
        positions: Vec::new(),
        midi_curves: Vec::new(),
        widget_groups: Vec::new(),
        action_lists: Vec::new(),
        setlist: Default::default(),
        midi_monitor: Vec::new(),
        rigs: Vec::new(),
        current_rig: None,
        scriptlets: Vec::new(),
        scriptlet_chain: Vec::new(),
        tail: Default::default(),
        soundboard: Default::default(),
        undo: None,
        redo: None,
        recall_safe: Default::default(),
        scene_routes: Default::default(),
        bus_chains: Vec::new(),
        bus_controls: Vec::new(),
        control_bindings: Vec::new(),
        control_learning: None,
        library: Default::default(),
        playing: Default::default(),
    }
}

fn loaded(bus: u32, name: &str) -> LoadedPlugin {
    let e = confluence_builtin::effect(name).unwrap();
    LoadedPlugin {
        bus,
        info: e.info(),
        status: PluginStatus::Running,
        params: e.params.iter().map(|s| s.state(s.default)).collect(),
        latency: 0,
        has_editor: false,
        editor_open: false,
    }
}

/// About two hundred plugins of made-up makers.
fn plugins() -> Vec<PluginInfo> {
    let makers = [
        "Aural Foundry",
        "Bright Lathe",
        "Cinder Audio",
        "Deep Meridian",
        "Ember & Oak",
        "Fathom Works",
        "Glass Harbour",
        "Halcyon DSP",
        "Ivory Coast Audio",
        "Juniper Labs",
        "Kestrel Sound",
        "Lumen Circuit",
        "Moth Division",
        "Northlight",
        "Oxbow",
        "Paper Tiger",
        "Quarry",
        "Redshift Instruments",
        "Sable",
        "Tin Orchard",
    ];
    let a = ["Velvet", "Iron", "Solar", "Drift", "Cobalt", "Hollow", "Prism", "Night", "Paper", "Tidal"];
    let b = ["Compressor", "Reverb", "Delay", "EQ", "Saturator", "Synth", "Chorus", "Limiter", "Gate", "Tape"];
    (0..200)
        .map(|i| {
            let ext = if i % 3 == 0 { "clap" } else { "vst3" };
            PluginInfo {
                path: format!("C:/plugins/p{i}.{ext}"),
                id: format!("p{i}"),
                name: format!("{} {}", a[(i * 7 + i / 10) % 10], b[(i * 3 + i / 20) % 10]),
                vendor: makers[(i * 11) % makers.len()].into(),
                version: "1.0".into(),
            }
        })
        .collect()
}

struct Bay {
    state: State,
    rack: RackState,
    lib: LocalLibrary,
    motion: Motion,
    finish: Finish,
    /// With a signal on the first bus.
    live: bool,
    tick: u32,
    /// The engine's library, with photos.
    files: Option<confluence_api::Library>,
}

fn bay(chains: &[(&str, &[&str])], finish: Finish) -> Bay {
    let names: Vec<&str> = chains.iter().map(|c| c.0).collect();
    let mut s = state(&names);
    s.plugins = plugins();
    s.bus_chains = chains
        .iter()
        .enumerate()
        .map(|(i, (_, effects))| BusChain {
            bus: i as u32 + 1,
            latency: 480,
            effects: effects
                .iter()
                .enumerate()
                .map(|(k, n)| ChainEffect { key: k as u32, bypassed: *n == "tremolo", plugin: loaded(i as u32 + 1, n) })
                .collect(),
        })
        .collect();
    let mut lib = LocalLibrary::default();
    for key in ["limiter", "chorus", "amp", "membrane-reverb", "compressor", "tuner"] {
        lib.used(key);
    }
    for key in ["amp", "membrane-reverb", "prism-shifter"] {
        lib.star(key, true);
    }
    let rack = RackState::default();
    Bay { state: s, rack, lib, motion: Motion::default(), finish, live: true, tick: 0, files: None }
}

type Shot = Harness<'static, Bay>;

fn open(bay: Bay, w: f32, h: f32) -> Shot {
    let mut h = Harness::builder()
        .with_size(Vec2::new(w, h))
        .with_pixels_per_point(1.0)
        .with_step_dt(1.0 / 60.0)
        .wgpu()
        .build_ui_state(
            |ui, b: &mut Bay| {
                b.tick += 1;
                if b.tick == 1 {
                    confluence_app::gear::install_fonts(ui.ctx());
                    lit::enable(ui.ctx(), eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
                    ui.ctx().request_repaint();
                    return;
                }
                b.motion.begin_frame(ui.ctx());
                let skin = GearSkin::preset(b.finish);
                lit::begin(ui.ctx(), if skin.light() { 0.55 } else { 1.0 });
                confluence_app::gear::apply_visuals(ui.ctx(), &skin);
                let screen = ui.ctx().content_rect();
                paint::ground(ui.painter(), screen, &skin);
                let t = b.tick as f32 / 60.0;
                let db = -5.0 - 16.0 * (t * 1.7).fract();
                let peak = if b.live { meter_byte(db) } else { 0 };
                let n = b.state.slots.len() * 2;
                let own = |i: usize| if (2..4).contains(&i) { [peak, peak / 2] } else { [0, 0] };
                let meters = MeterFrame {
                    inputs: (0..n).map(own).collect(),
                    outputs: (0..n).map(own).collect(),
                    first_input: 0,
                    first_output: 0,
                    clipped_in: Vec::new(),
                    clipped_out: Vec::new(),
                };
                let of = |c: &BusChain| c.effects.iter().map(|e| e.key).collect::<Vec<_>>();
                let keys = b.state.bus_chains.first().map(of).unwrap_or_default();
                let effect_levels: Vec<_> = keys
                    .iter()
                    .map(|key| EffectLevel { bus: 1, key: *key, peak: peak.saturating_sub(*key as u8 * 9) })
                    .collect();
                let views = Views {
                    state: &b.state,
                    meters: Some(&meters),
                    pending: &HashMap::new(),
                    fx_pending: &HashMap::new(),
                    wires_pending: &BTreeMap::new(),
                    macros: true,
                    modulated: &[],
                    effect_levels: &effect_levels,
                    chains: true,
                    taking: true,
                    loading: None,
                    palette: &[
                        Color32::from_rgb(0x4a, 0xb8, 0xff),
                        Color32::from_rgb(0xff, 0x7a, 0x3a),
                        Color32::from_rgb(0x9a, 0x6a, 0xff),
                        Color32::from_rgb(0x3a, 0xe0, 0x9a),
                    ],
                    builtins: true,
                    editable: true,
                };
                // The title bar and the tabs are above it in the app.
                let area = Rect::from_min_max(screen.min + Vec2::new(0.0, 84.0), screen.max);
                let mut whole = ui.new_child(UiBuilder::new().max_rect(area));
                if let Some(files) = &b.files {
                    confluence_app::photos::follow(ui.ctx(), files);
                }
                let mut stock = Stock::new(&mut b.lib, b.files.as_ref(), b.files.is_some());
                show(&mut whole, &views, &skin, &mut b.rack, &mut stock, &mut b.motion);
                b.motion.end_frame(ui.ctx());
            },
            bay,
        );
    h.run_steps(50);
    h
}

fn snap(h: &mut Shot, name: &str) {
    h.snapshot(format!("gallery-{name}"));
    // A record, not a gate: drained, never asserted.
    let _errors = h.take_snapshot_results().into_inner();
}

const SIZES: [(f32, f32, &str); 3] = [(720.0, 420.0, "720"), (1_200.0, 800.0, "1200"), (1_600.0, 960.0, "1600")];
const CHAINS: &[(&str, &[&str])] = &[
    ("Voice", &["compressor", "equalizer", "tremolo", "membrane-reverb"]),
    ("Drums", &["impact"]),
    ("Space", &["tesseract-delay", "chorus"]),
    ("Spare", &[]),
];
const EIGHT: &[(&str, &[&str])] = &[(
    "Voice",
    &["noise-gate", "compressor", "equalizer", "tremolo", "chorus", "tesseract-delay", "membrane-reverb", "limiter"],
)];

#[test]
#[ignore = "renders pictures"]
fn the_shelf_beside_a_live_chain() {
    for (w, h, tag) in SIZES {
        let mut g = open(bay(CHAINS, Finish::Graphite), w, h);
        snap(&mut g, &format!("docked-{tag}"));
    }
    let mut g = open(bay(CHAINS, Finish::Graphite), 1_200.0, 800.0);
    g.get_by_label("Show Plugins").click();
    g.run_steps(60);
    snap(&mut g, "docked-plugins");
}

#[test]
#[ignore = "renders pictures"]
fn the_shelf_on_every_finish() {
    let finishes = [
        (Finish::Silver, "silver"),
        (Finish::Broadcast, "broadcast"),
        (Finish::Candy, "candy"),
        (Finish::Slate, "slate"),
    ];
    for (finish, tag) in finishes {
        let mut g = open(bay(CHAINS, finish), 1_200.0, 800.0);
        snap(&mut g, &format!("docked-{tag}"));
        g.key_press(Key::Tab);
        g.run_steps(60);
        snap(&mut g, &format!("wall-{tag}"));
    }
}

#[test]
#[ignore = "renders pictures"]
fn the_gallery_over_the_window() {
    for (w, h, tag) in SIZES {
        let mut g = open(bay(CHAINS, Finish::Graphite), w, h);
        g.key_press(Key::Tab);
        g.run_steps(60);
        g.key_press(Key::ArrowRight);
        g.run_steps(3);
        g.key_press(Key::ArrowRight);
        g.run_steps(30);
        snap(&mut g, &format!("wall-{tag}"));
        g.state_mut().rack.gallery.wall.as_mut().unwrap().place = Place::Plugins;
        g.run_steps(60);
        snap(&mut g, &format!("wall-plugins-{tag}"));
    }
}

#[test]
#[ignore = "renders pictures"]
fn the_gallery_searched_and_a_card_in_flight() {
    let mut g = open(bay(CHAINS, Finish::Graphite), 1_200.0, 800.0);
    g.key_press(Key::Slash);
    g.run_steps(4);
    g.event(egui::Event::Text("warm".into()));
    g.run_steps(60);
    let card = g.get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Load "))).nth(1).unwrap().rect();
    g.hover_at(card.center() + Vec2::new(24.0, -14.0));
    g.run_steps(30);
    snap(&mut g, "wall-warm");
    g.key_press(Key::Enter);
    g.run_steps(2);
    let new = ChainEffect { key: 9, bypassed: false, plugin: loaded(1, "drive") };
    g.state_mut().state.bus_chains[0].effects.insert(1, new);
    g.run_steps(10);
    snap(&mut g, "flight");
    g.run_steps(30);
    snap(&mut g, "landed");
}

#[test]
#[ignore = "renders pictures"]
fn a_folded_chain_and_a_dragged_card() {
    for (w, h, tag) in SIZES {
        let mut g = open(bay(EIGHT, Finish::Graphite), w, h);
        g.key_press_modifiers(Modifiers::SHIFT, Key::F);
        g.key_press(Key::ArrowDown);
        g.run_steps(90);
        snap(&mut g, &format!("folded-{tag}"));
    }
    let mut g = open(bay(CHAINS, Finish::Graphite), 1_200.0, 800.0);
    g.state_mut().rack.plate.open = Some(false);
    g.key_press_modifiers(Modifiers::SHIFT, Key::F);
    g.run_steps(60);
    let from = g.get_by_label("Load Limiter").rect().center();
    let to = g.get_by_label("Parametric EQ faceplate").rect().center() - Vec2::new(90.0, 10.0);
    g.drag_at(from);
    for i in 1..=20 {
        g.hover_at(from + (to - from) * (i as f32 / 20.0));
        g.run_steps(1);
    }
    g.run_steps(30);
    snap(&mut g, "dragged");
}

#[test]
#[ignore = "renders pictures"]
fn under_the_pointer() {
    let mut g = open(bay(CHAINS, Finish::Graphite), 1_200.0, 800.0);
    g.state_mut().rack.plate.open = Some(false);
    g.key_press(Key::ArrowDown);
    g.run_steps(40);
    let knob = g.get_by_label("Ratio").rect().center();
    g.hover_at(knob);
    g.run_steps(30);
    snap(&mut g, "hover-knob");
    let seam = g.get_by_label("Insert an effect above Parametric EQ").rect().center();
    g.hover_at(seam);
    g.run_steps(30);
    snap(&mut g, "hover-seam");
    g.hover_at(Pos2::new(2.0, 2.0));
    g.key_press(Key::Questionmark);
    g.run_steps(40);
    snap(&mut g, "keys");
}

/// Three of four plugins were photographed, and some stand in the first rack.
fn with_photos(dir: &std::path::Path, finish: Finish) -> Bay {
    let mut bay = bay(&[("Voice", &["compressor"]), ("Drums", &["impact"])], finish);
    let mut files = confluence_api::Library { photos_dir: dir.display().to_string(), ..Default::default() };
    for (n, p) in bay.state.plugins.iter().enumerate() {
        let stamp = u64::from((n + n / 20) % 4 != 0);
        if stamp > 0 {
            made_up::photograph(dir, &p.path, &p.id, n as u32);
        }
        files.plugins.push(confluence_api::LibraryPlugin {
            path: p.path.clone(),
            name: p.name.clone(),
            maker: p.vendor.clone(),
            scan: confluence_api::FileScan::Done(1),
            photos: vec![confluence_api::PluginPhoto { id: p.id.clone(), stamp, missed: None }],
            ..Default::default()
        });
    }
    bay.files = Some(files);
    let knob = &confluence_builtin::effect("compressor").unwrap().params;
    for (k, n) in [1usize, 2, 3, 4, 5, 6].into_iter().enumerate() {
        let info = bay.state.plugins[n].clone();
        let params = knob.iter().take(4).map(|s| s.state(s.default)).collect();
        let plugin = LoadedPlugin { info, params, has_editor: true, ..loaded(1, "compressor") };
        bay.state.bus_chains[0].effects.push(ChainEffect { key: 20 + k as u32, bypassed: k == 4, plugin });
    }
    bay
}

fn settle(g: &mut Shot) {
    g.run_steps(5);
    while confluence_app::photos::waiting(&g.ctx) {
        std::thread::sleep(std::time::Duration::from_millis(5));
        g.step();
    }
    g.run_steps(60);
}

#[test]
#[ignore = "renders pictures"]
fn plugins_are_known_by_their_photos() {
    let dir = tempfile::tempdir().unwrap();
    for (w, h, finish, simple, tag) in [
        (1_200.0, 800.0, Finish::Graphite, false, "1200"),
        (1_600.0, 960.0, Finish::Graphite, false, "1600"),
        (1_200.0, 800.0, Finish::Silver, false, "silver"),
        (1_200.0, 800.0, Finish::Graphite, true, "simple"),
    ] {
        let mut g = open(with_photos(dir.path(), finish), w, h);
        if simple {
            lit::set_full(&g.ctx, false);
        }
        settle(&mut g);
        snap(&mut g, &format!("photos-chain-{tag}"));
        g.key_press(Key::Tab);
        g.run_steps(30);
        g.state_mut().rack.gallery.wall.as_mut().unwrap().place = Place::Plugins;
        settle(&mut g);
        for _ in 0..if tag == "simple" { 6 } else { 3 } {
            g.key_press(Key::ArrowRight);
            g.run_steps(3);
        }
        settle(&mut g);
        snap(&mut g, &format!("photos-wall-{tag}"));
        if tag == "1200" {
            let card = g.get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Load "))).nth(9).unwrap().rect();
            g.hover_at(card.center() + Vec2::new(24.0, -14.0));
            settle(&mut g);
            snap(&mut g, "photos-hover");
        }
    }
}
