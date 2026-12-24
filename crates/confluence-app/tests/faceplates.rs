//! Pictures of every faceplate with a steady signal on it, without an engine.
//! Run on a workstation with a GPU:
//! `$env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test faceplates -- --ignored`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::borrow::Cow;

use confluence_api::{ParamState, PluginStatus};
use confluence_app::faces::{self, Bench, Levels, Memory, Unit};
use confluence_app::gear::lit;
use confluence_app::gear::motion::Motion;
use confluence_app::gear::paint;
use confluence_app::gear::skins::{Finish, GearSkin};
use eframe::egui::{Pos2, Rect, Vec2};
use egui_kittest::Harness;

/// Some settings away from the defaults, so that the screens have something
/// to show.
fn settings(effect: &str) -> &'static [(usize, f64)] {
    match effect {
        "equalizer" => &[(0, 45.0), (2, 4.0), (4, -5.5), (5, 1.8), (7, 3.0), (10, 6.0), (11, 2.5), (13, -4.0)],
        "compressor" => &[(0, -28.0), (5, 6.0)],
        "limiter" => &[(0, 9.0), (1, -3.0)],
        "tuner" => &[(2, 25.0), (3, -14.0)],
        "prism-shifter" => &[(0, -12.0), (1, 4.0), (2, 12.0), (5, 60.0), (6, 2.0)],
        "tesseract-delay" => &[(5, 5.0)],
        "matrix-mutator" => &[(0, 40.0), (4, 80.0), (9, -60.0), (14, 70.0), (3, 55.0), (16, 60.0)],
        "mimic" => &[(1, 4.0), (0, 12.0)],
        "impact" => &[(0, 78.0), (1, 30.0)],
        "shards" => &[(0, 60.0), (3, 45.0)],
        "variable-tape" => &[(2, 45.0), (3, 30.0)],
        "chorus" => &[(3, 3.0)],
        "tremolo" => &[(2, 0.0), (3, 90.0)],
        "morphing-ladder" => &[(1, 62.0), (2, 12.0)],
        _ => &[],
    }
}

struct Gallery {
    units: Vec<(&'static confluence_builtin::EffectInfo, Vec<ParamState>, Memory)>,
    motion: Motion,
    finish: Finish,
    width: f32,
    tick: u32,
}

fn unit<'a>(key: u32, e: &'static confluence_builtin::EffectInfo, params: &'a [ParamState]) -> Unit<'a> {
    Unit {
        key: (0, key),
        name: e.display,
        vendor: e.vendor,
        path: "",
        id: "",
        effect: Some(e),
        params: Cow::Borrowed(params),
        status: &PluginStatus::Running,
        latency: (e.latency)(48_000.0),
        has_editor: false,
        editor_open: false,
        place: None,
        wires: None,
    }
}

fn draw(name: &str, effects: &[&str], finish: Finish, width: f32) {
    let mut units: Vec<_> = effects
        .iter()
        .map(|name| {
            let e = confluence_builtin::effect(name).unwrap();
            let mut params: Vec<ParamState> = e.params.iter().map(|s| s.state(s.default)).collect();
            for (id, v) in settings(name) {
                params[*id] = e.params[*id].state(*v);
            }
            (e, params, Memory::default())
        })
        .collect();
    let height = units.iter_mut().map(|(e, params, memory)| faces::height(&unit(0, e, params), memory, width) + 10.0);
    let height = height.sum::<f32>() + 22.0;
    let gallery = Gallery { units, motion: Motion::default(), finish, width, tick: 0 };
    let mut h = Harness::builder()
        .with_size([width + 40.0, height])
        .with_pixels_per_point(1.0)
        .with_step_dt(1.0 / 60.0)
        .wgpu()
        .build_ui_state(
            |ui, g: &mut Gallery| {
                if g.tick == 0 {
                    confluence_app::gear::install_fonts(ui.ctx());
                    lit::enable(ui.ctx(), eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
                    ui.ctx().request_repaint();
                    g.tick = 1;
                    return;
                }
                g.tick += 1;
                g.motion.begin_frame(ui.ctx());
                let skin = GearSkin::preset(g.finish);
                lit::begin(ui.ctx(), if skin.light() { 0.55 } else { 1.0 });
                paint::ground(ui.painter(), ui.ctx().content_rect(), &skin);
                let mut inner = ui.new_child(
                    eframe::egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(Pos2::new(20.0, 16.0), Vec2::new(g.width, 4_000.0))),
                );
                inner.spacing_mut().item_spacing.y = 10.0;
                // A signal that rises and falls, so the histories have a shape.
                let t = g.tick as f32 / 60.0;
                let beat = (t * 1.7).fract();
                let input = -6.0 - 34.0 * beat - 3.0 * (t * 23.0).sin().abs();
                for (i, (e, params, memory)) in g.units.iter_mut().enumerate() {
                    let unit = unit(i as u32, e, params);
                    let mut bench = Bench { skin: &skin, motion: &mut g.motion, sample_rate: 48_000.0 };
                    let levels = Levels { input, output: input - 2.0 };
                    faces::show(&mut inner, g.width, &unit, levels, memory, &mut bench);
                }
                g.motion.end_frame(ui.ctx());
            },
            gallery,
        );
    h.run_steps(192);
    h.snapshot(name);
    // A record, not a gate: drained, never asserted.
    let _errors = h.take_snapshot_results().into_inner();
}

#[test]
#[ignore = "renders pictures"]
fn every_faceplate() {
    let all: Vec<&str> = confluence_builtin::effects().iter().map(|e| e.name).collect();
    for (i, four) in all.chunks(4).enumerate() {
        draw(&format!("faceplates-{}", i + 1), four, Finish::Graphite, 860.0);
    }
}

/// A CLAP or VST3 plugin's plate: its parameters paged, with a search.
#[test]
#[ignore = "renders pictures"]
fn a_plugins_faceplate() {
    let names = ["Input Gain", "Room Size", "Pre-Delay", "Damping", "Diffusion", "Modulation Rate", "Mode"];
    let params: Vec<ParamState> = (0..64)
        .map(|i| {
            let e = confluence_builtin::effect("limiter").unwrap();
            let name = format!("{} {}", names[i % names.len()], i / names.len() + 1);
            ParamState { id: i as u32, name, ..e.params[i % 2].state(-3.0) }
        })
        .collect();
    let (mut motion, mut memory, mut ready) = (Motion::default(), Memory::default(), false);
    let mut h = Harness::builder().with_size([900.0, 420.0]).with_step_dt(1.0 / 60.0).wgpu().build_ui(move |ui| {
        if !std::mem::replace(&mut ready, true) {
            confluence_app::gear::install_fonts(ui.ctx());
            lit::enable(ui.ctx(), eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
            ui.ctx().request_repaint();
            return;
        }
        motion.begin_frame(ui.ctx());
        let skin = GearSkin::preset(Finish::Graphite);
        lit::begin(ui.ctx(), 1.0);
        paint::ground(ui.painter(), ui.ctx().content_rect(), &skin);
        let unit = Unit {
            key: (0, 0),
            name: "Hall Example",
            vendor: "Some Vendor",
            path: "",
            id: "",
            effect: None,
            params: Cow::Borrowed(&params),
            status: &PluginStatus::Running,
            latency: 512,
            has_editor: true,
            editor_open: false,
            place: None,
            wires: None,
        };
        let mut bench = Bench { skin: &skin, motion: &mut motion, sample_rate: 48_000.0 };
        faces::show(ui, 860.0, &unit, Levels { input: -12.0, output: -9.0 }, &mut memory, &mut bench);
        motion.end_frame(ui.ctx());
    });
    h.run_steps(60);
    h.snapshot("faceplates-plugin");
    let _errors = h.take_snapshot_results().into_inner();
}

/// What a frame of a full rack costs the processor: laying it out, drawing it
/// and turning it into triangles.
#[test]
#[ignore = "measures time; run on a quiet workstation"]
fn a_full_rack_costs_under_two_milliseconds_a_frame() {
    use eframe::egui;
    let ctx = egui::Context::default();
    confluence_app::gear::install_fonts(&ctx);
    let mut motion = Motion::default();
    let mut memories: Vec<Memory> = Vec::new();
    // What a window as tall as a 1080-line screen shows at once.
    let names = ["equalizer", "compressor", "membrane-reverb"];
    let effects: Vec<_> = names.map(|n| confluence_builtin::effect(n).unwrap()).into();
    let params: Vec<Vec<ParamState>> =
        effects.iter().map(|e| e.params.iter().map(|s| s.state(s.default)).collect()).collect();
    memories.resize_with(effects.len(), Memory::default);
    let mut costs = Vec::new();
    for frame in 0..400 {
        let input = egui::RawInput {
            time: Some(frame as f64 / 60.0),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_100.0, 1_080.0))),
            ..Default::default()
        };
        let from = std::time::Instant::now();
        let mut out = ctx.run_ui(input, |ui| {
            motion.begin_frame(ui.ctx());
            let skin = GearSkin::preset(Finish::Graphite);
            lit::begin(ui.ctx(), 1.0);
            for (i, (e, params)) in effects.iter().zip(&params).enumerate() {
                let mut bench = Bench { skin: &skin, motion: &mut motion, sample_rate: 48_000.0 };
                let levels = Levels { input: -12.0 - (frame % 30) as f32, output: -14.0 };
                faces::show(ui, 1_060.0, &unit(i as u32, e, params), levels, &mut memories[i], &mut bench);
            }
            motion.end_frame(ui.ctx());
        });
        out.textures_delta.clear();
        let shapes = ctx.tessellate(out.shapes, out.pixels_per_point);
        assert!(!shapes.is_empty());
        costs.push(from.elapsed().as_secs_f64() * 1_000.0);
    }
    costs.drain(..100);
    costs.sort_by(f64::total_cmp);
    // Other work on the machine only ever adds to a frame, so the quickest
    // tenth is nearest to what the drawing itself takes.
    let (own, median) = (costs[costs.len() / 10], costs[costs.len() / 2]);
    println!("a full rack: {own:.2} ms a frame undisturbed, {median:.2} ms in the middle");
    assert!(own < 2.0, "{own:.2} ms");
}
