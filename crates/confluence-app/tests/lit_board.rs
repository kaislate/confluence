//! Every lit material and shape on one board, as a picture: a record of the
//! look, and the quickest way to see a change to `lit.wgsl`.
//!     $env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test lit_board -- --ignored
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use confluence_app::gear::lit::{self, Batch, Cable, Material};
use confluence_app::gear::paint::{self, KnobLook};
use confluence_app::gear::skins::{Finish, GearSkin, DEVICE_PALETTE};
use eframe::egui::{Color32, Pos2, Rect, Vec2};
use eframe::egui_wgpu::wgpu::TextureFormat;
use egui_kittest::Harness;

fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}

fn board(ui: &mut eframe::egui::Ui, s: &GearSkin) {
    let ctx = ui.ctx().clone();
    lit::enable(&ctx, TextureFormat::Rgba8Unorm, 1);
    lit::begin(&ctx, if s.light() { 0.55 } else { 1.0 });
    let p = &ui.painter().clone();
    paint::ground(p, ctx.content_rect(), s);
    paint::panel(p, at(24.0, 24.0, 250.0, 150.0), s, None);
    paint::panel_lifted(p, at(300.0, 24.0, 250.0, 150.0), s, Some(DEVICE_PALETTE[0]), 1.0, 12);
    confluence_app::faces::plate(p, at(576.0, 24.0, 400.0, 150.0), s);
    paint::oled(p, at(40.0, 40.0, 200.0, 48.0), s, "48K \u{b7} 256", "LIVE", s.oled);
    paint::tray(p, at(40.0, 110.0, 200.0, 40.0), s);
    for (i, c) in DEVICE_PALETTE.iter().enumerate() {
        paint::led_glow(p, Pos2::new(330.0 + i as f32 * 26.0, 60.0), s, *c, if i % 2 == 0 { 1.0 } else { 0.0 });
    }
    for (i, v) in [0.0, 0.3, 0.62, 1.0].into_iter().enumerate() {
        let c = DEVICE_PALETTE[i];
        let size = 60.0 + i as f32 * 18.0;
        let cap = if i == 2 { Color32::from_gray(210) } else { s.p2 };
        let k = KnobLook { at: v, from: 0.0, arc: c, cap, panel: s.p2, grabbed: i == 3, notches: 0 };
        let r = Rect::from_center_size(Pos2::new(640.0 + i as f32 * 88.0, 100.0), Vec2::splat(size));
        paint::knob_face(p, r, &k, s);
    }
    ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(at(310.0, 100.0, 230.0, 60.0)), |ui| {
        ui.horizontal(|ui| {
            paint::pill(ui, "Matrix", s);
            paint::pill_lit(ui, "Rack", "Rack", true, s);
            paint::pill_latched(ui, "Tools", "Tools", true, s);
        });
    });
    // The bed: pins, and routes lit to their level.
    let bed = at(24.0, 200.0, 420.0, 300.0);
    paint::recess(p, bed, s, 10);
    let mut b = Batch::new();
    for y in 0..9 {
        for x in 0..13 {
            let c = bed.min + Vec2::new(24.0 + x as f32 * 31.0, 22.0 + y as f32 * 32.0);
            let route = (x * 7 + y * 5) % 11 == 0;
            if route {
                let col = DEVICE_PALETTE[y % 8];
                let level = ((x + y) % 5) as f32 / 4.0;
                let r = Rect::from_center_size(c, Vec2::splat(26.0));
                b.shadow(r, 6.0, 7.0, Vec2::new(3.0, 5.0), 0.8);
                b.lamp(r, 6.0, 5.0, 5.0, Material::plastic(paint::mix(col, Color32::BLACK, 0.55)), col, 1.0, level);
                b.glow(r, 6.0, 22.0, col, 0.22 * level);
                lit::light(&ctx, c, 24.0, col, 1.0 * level, 130.0);
            } else {
                b.recess(
                    Rect::from_center_size(c, Vec2::splat(11.0)),
                    5.5,
                    3.5,
                    Material::matte(paint::mix(s.bed, Color32::BLACK, 0.35)),
                );
                b.dome(c, 2.6, Material::chrome(Color32::from_rgb(0xc8, 0x9c, 0x48)), Color32::BLACK, 0.0);
            }
        }
    }
    b.paint(p);
    // Materials.
    let c = Color32::from_rgb(0x4a, 0x4e, 0x58);
    let all = [
        Material::coat(c),
        Material::brushed(c),
        Material::plastic(c),
        Material::chrome(Color32::from_gray(200)),
        Material::carbon(Color32::from_gray(40)),
        Material::grille(c),
    ];
    let mut b = Batch::new();
    for (i, m) in all.into_iter().enumerate() {
        let r = at(470.0 + (i % 3) as f32 * 172.0, 200.0 + (i / 3) as f32 * 96.0, 156.0, 80.0);
        b.shadow(r, 10.0, 16.0, Vec2::new(5.0, 9.0), 0.8);
        b.slab(r, 10.0, 6.0, 5.0, m);
    }
    b.screw(Pos2::new(486.0, 216.0), 6.0, 0.4);
    b.paint(p);
    // Cables.
    let mut b = Batch::new();
    for (i, col) in DEVICE_PALETTE.iter().take(5).enumerate() {
        let (a, z) = (Pos2::new(470.0, 410.0 + i as f32 * 22.0), Pos2::new(980.0, 500.0 - i as f32 * 20.0));
        let n = 40;
        let point = |t: f32| {
            let e = t * t * (3.0 - 2.0 * t);
            Pos2::new(a.x + (z.x - a.x) * t, a.y + (z.y - a.y) * e)
        };
        let course: Vec<(Pos2, Vec2)> = (0..=n)
            .map(|k| {
                let t = k as f32 / n as f32;
                let d = (point((t + 0.01).min(1.0)) - point((t - 0.01).max(0.0))).normalized();
                (point(t), d.rot90())
            })
            .collect();
        b.cable(
            &course,
            &Cable {
                color: paint::mix(*col, Color32::BLACK, 0.55),
                width: 5.0 + i as f32 * 2.0,
                glow: *col,
                level: [0.0, 0.4, 0.8, 1.0, 0.0][i],
                phase: 40.0 * i as f32,
                wave: 190.0,
                selected: if i == 2 { 1.0 } else { 0.0 },
                opacity: 1.0,
                lift: 10.0,
            },
        );
        lit::light(&ctx, point(0.5), 24.0, *col, [0.0, 0.4, 0.8, 1.0, 0.0][i] * 0.7, 120.0);
    }
    b.paint(p);
}

#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_board_in_pictures() {
    for (finish, name) in [(Finish::Graphite, "graphite"), (Finish::Silver, "silver")] {
        let s = GearSkin::preset(finish);
        let mut fonts = false;
        let mut h = Harness::builder().with_size([1000.0, 530.0]).build_ui(move |ui| {
            if !fonts {
                confluence_app::gear::install_fonts(ui.ctx());
                fonts = true;
                return;
            }
            board(ui, &s);
        });
        h.run_steps(3);
        h.snapshot(format!("lit-{name}"));
        let _errors = h.take_snapshot_results().into_inner();
    }
}
