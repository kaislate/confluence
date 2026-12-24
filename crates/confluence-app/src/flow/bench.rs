//! The bench the modules stand on, and the map of it in the corner.

use eframe::egui::{
    Color32, Id, Mesh, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::layout::{Camera, STEP};
use super::panel::Key;
use super::pen::{self, Pen};
use crate::gear::lit::{Batch, Material};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};

/// Points between two holes on screen, at least.
const LEAST: f32 = 24.0;

/// A perforated mat under everything: rows of small holes that move with the
/// bench, and a fainter layer below that moves less, so it has depth.
pub fn mat(p: &Painter, view: Rect, cam: &Camera, s: &GearSkin) {
    let mut step = STEP * 2.0;
    while step * cam.zoom < LEAST {
        step *= 2.0;
    }
    let light = s.light();
    // Deep down: soft dots, at two thirds of the speed.
    let deep = Camera { at: (cam.at.to_vec2() * 0.62).to_pos2(), zoom: cam.zoom };
    let mut mesh = Mesh::default();
    let ink = if light { Color32::from_black_alpha(20) } else { Color32::from_white_alpha(16) };
    each(view, &deep, step * 2.0, |c, _| {
        mesh.add_colored_rect(Rect::from_center_size(c, Vec2::splat(2.0)), ink);
    });
    p.add(Shape::mesh(mesh));
    let mut b = Batch::new();
    let hole = Material::matte(skins::shift(s.ground, if light { -0.30 } else { -0.6 }));
    let r = (1.7 * cam.zoom.sqrt() * (step / (STEP * 2.0)).sqrt()).clamp(1.3, 2.6);
    let brass = Material::chrome(Color32::from_rgb(0xd8, 0xa2, 0x3c));
    let pointer = p.ctx().pointer_hover_pos().filter(|c| view.contains(*c));
    if let Some(c) = pointer {
        // The hand brings its own light: the pins round it glint.
        pen::light(p.ctx(), c, 60.0, skins::shift(s.accent, 0.1), if light { 0.18 } else { 0.42 }, 260.0);
    }
    let mut glints = Mesh::default();
    let rim = Color32::from_white_alpha(if light { 150 } else { 58 });
    each(view, cam, step, |c, major| {
        let near = pointer.map_or(0.0, |q| (1.0 - q.distance(c) / 170.0).max(0.0));
        if major {
            b.dome(c, r * 1.25, brass, s.accent, 0.25 + 0.9 * near);
        } else {
            b.recess(Rect::from_center_size(c, Vec2::splat(2.0 * r)), r, 1.6, hole);
            glints.add_colored_rect(Rect::from_center_size(c + Vec2::splat(r * 0.7), Vec2::splat(1.0)), rim);
            if near > 0.0 {
                let ink = paint::alpha(s.accent, 0.65 * near * near);
                glints.add_colored_rect(Rect::from_center_size(c, Vec2::splat(r * 1.2)), ink);
            }
        }
    });
    b.paint(p);
    p.add(Shape::mesh(glints));
}

fn each(view: Rect, cam: &Camera, step: f32, mut f: impl FnMut(Pos2, bool)) {
    let from = cam.to_bench(view, view.min);
    let (i0, j0) = ((from.x / step).floor() as i64, (from.y / step).floor() as i64);
    let n = |d: f32| (d / (step * cam.zoom)).ceil() as i64 + 1;
    for j in j0..=j0 + n(view.height()) {
        for i in i0..=i0 + n(view.width()) {
            let at = cam.to_screen(view, Pos2::new(i as f32 * step, j as f32 * step));
            if view.contains(at) {
                f(at, i.rem_euclid(5) == 0 && j.rem_euclid(5) == 0);
            }
        }
    }
}

pub const MAP: Vec2 = Vec2::new(188.0, 118.0);

/// The map: every module in its colour and the part in view. A press or a
/// drag on it returns where on the bench to look.
pub fn map(
    ui: &mut Ui,
    r: Rect,
    view: Rect,
    cam: &Camera,
    modules: &[(Key, Rect, Color32)],
    links: &[(Rect, Rect, Color32, bool)],
    s: &GearSkin,
) -> Option<Pos2> {
    let resp = ui.interact(r, Id::new("flow-map"), Sense::click_and_drag());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Map of the bench"));
    let p = ui.painter().clone();
    paint::floating(&p, r, s, 10);
    let pen = Pen { p: &p, z: 1.0, s };
    let well = r.shrink(7.0);
    pen.well(well);
    let seen = Rect::from_min_max(cam.to_bench(view, view.min), cam.to_bench(view, view.max));
    let all = modules.iter().map(|m| m.1).fold(seen, |a, b| a.union(b));
    let k = (well.width() / all.width()).min(well.height() / all.height()) * 0.94;
    let to = |q: Pos2| well.center() + (q - all.center()) * k;
    let clip = p.with_clip_rect(well);
    for (a, b, c, live) in links {
        let ink = paint::alpha(*c, if *live { 0.95 } else { 0.4 });
        clip.line_segment([to(a.right_center()), to(b.left_center())], Stroke::new(1.0, ink));
    }
    for (_, m, c) in modules {
        clip.rect_filled(Rect::from_min_max(to(m.min), to(m.max)), 1.5, paint::mix(*c, Color32::BLACK, 0.15));
    }
    let frame = Rect::from_min_max(to(seen.min), to(seen.max)).intersect(well.shrink(1.0));
    clip.rect_filled(frame, 2.0, Color32::from_white_alpha(14));
    clip.rect_stroke(frame, 2.0, Stroke::new(1.2, paint::alpha(Color32::WHITE, 0.75)), StrokeKind::Inside);
    pen.glare(well);
    let at = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked())?;
    Some(all.center() + (at - well.center()) / k)
}
