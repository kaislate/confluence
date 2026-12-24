//! What the library's screens are drawn from: panes of tinted glass, the
//! sign of each kind, and badges for plugins that have no picture.

use confluence_api::LibraryPlugin;
use eframe::egui::{self, Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use super::model::{monogram, Kind};
use crate::faces::picture::{self as portrait, Lean, Light, Portrait};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::paint::{self, alpha, mix};
use crate::gear::skins::GearSkin;

/// The showcase behind the tiles: near black on every finish, so colour glows.
pub fn dark(s: &GearSkin) -> Color32 {
    if s.light() {
        Color32::from_rgb(0x0d, 0x0e, 0x13)
    } else {
        mix(Color32::from_rgb(0x08, 0x09, 0x0d), s.bed, 0.12)
    }
}

/// Light text on the showcase, `k` strong.
pub fn ink(k: f32) -> Color32 {
    Color32::from_rgb(0xf4, 0xf6, 0xfb).gamma_multiply(k.clamp(0.0, 1.0))
}

/// How a pane stands: every value 0..1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stand {
    /// Lit from within; at 0 it is dark and pressed in.
    pub on: f32,
    /// Waiting for a choice: clear glass with a pale rim.
    pub waiting: f32,
    pub hover: f32,
    pub press: f32,
    /// Stands out of the wall: found by a search.
    pub rise: f32,
    /// Steps back: not found.
    pub dim: f32,
    /// A passing wave of light.
    pub wave: f32,
}

impl Stand {
    /// Where the pane is drawn: raised ones are larger, pressed ones smaller.
    pub fn rect(&self, r: Rect) -> Rect {
        let k = 0.035 * self.hover + 0.02 * self.rise - 0.05 * self.press;
        let up = (3.0 * self.hover + 1.5 * self.rise) * (1.0 - self.press);
        r.scale_from_center(1.0 + k).translate(Vec2::new(0.0, -up))
    }
}

/// A pane of glass over `r` tinted `color`.
pub fn pane(b: &mut Batch, r: Rect, radius: f32, color: Color32, st: &Stand, s: &GearSkin) {
    let bevel = (r.height() * 0.09).clamp(1.0, 7.0);
    let lit = st.on.max(st.waiting * 0.5);
    let seen = 1.0 - 0.72 * st.dim;
    if lit < 0.99 {
        // The pane pressed into the wall.
        let floor = mix(dark(s), color, 0.08 + 0.14 * st.hover + 0.35 * st.wave);
        b.fade(1.0 - lit).recess(r, radius, bevel * 0.9, Material { rough: 0.5, ..Material::plastic(floor) }).fade(1.0);
        if st.hover > 0.0 {
            b.pane(r, radius, floor, 0.3 * (1.0 - lit), color, 0.7 * st.hover, st.hover);
        }
    }
    if lit <= 0.01 {
        return;
    }
    b.fade(lit);
    let lift = st.hover + 0.6 * st.rise;
    b.shadow(r, radius, 5.0 + 9.0 * lift, Vec2::new(1.5 + 3.0 * lift, 3.0 + 6.0 * lift), 0.8 * seen);
    if st.on > 0.0 {
        b.glow(r, radius, 7.0 + 12.0 * lift, color, (0.12 + 0.25 * lift + 0.4 * st.wave) * seen);
        // Light on its neighbours.
        b.glow(r, radius, 48.0, color, 0.12 * st.hover);
    }
    // Colour deepens toward black, never toward white.
    let body = mix(color, Color32::BLACK, (0.62 - 0.14 * st.hover + 0.22 * st.dim - 0.3 * st.wave.min(1.0)).max(0.0));
    let body = mix(body, Color32::from_rgb(0x1a, 0x1d, 0x27), st.waiting * 0.8);
    let rim = (0.45 + 0.45 * st.hover + 0.25 * st.rise + 0.5 * st.wave - 0.15 * st.press) * seen;
    b.pane(r, radius, body, 0.92, color, rim, st.hover.max(st.wave.min(1.0)));
    b.fade(1.0);
}

/// The light a pane throws on what is near it. It stands just below the pane:
/// over glass it would show as a dot.
pub fn spill(ctx: &egui::Context, r: Rect, color: Color32, k: f32) {
    lit::light(ctx, r.center_bottom() + Vec2::new(0.0, 4.0), 30.0, color, k, r.width().max(90.0) * 1.7);
}

/// The picture of plugin `one` behind a glass over `r`, lit at `power`; its
/// photo `whole` or filling it. `hover` brings up the light on the glass.
#[allow(clippy::too_many_arguments)]
pub fn picture(
    p: &Painter,
    r: Rect,
    radius: f32,
    one: &LibraryPlugin,
    color: Color32,
    power: f32,
    hover: f32,
    whole: bool,
) {
    let who = Portrait::listed(one, color);
    let lean = Lean::flat(r);
    let light = Light { power: 0.95 * power + 0.2 * hover, fade: power.clamp(0.0, 1.0), whole, ..Light::FULL };
    portrait::paint(p, r, radius, &lean, &who, light);
    let mut b = Batch::new();
    b.fade(light.fade).pane(r, radius, mix(color, Color32::BLACK, 0.8), 0.08, color, 0.9 + 1.4 * hover, hover);
    b.glass(r, radius, 0.7);
    b.paint(p);
    portrait::glint(p, r, radius, &lean, p.ctx().pointer_hover_pos(), hover * light.fade * 0.7);
    let edge =
        Stroke::new(1.0 + 0.5 * hover, alpha(mix(color, Color32::WHITE, 0.15), (0.5 + 0.5 * hover) * light.fade));
    portrait::rim(p, r.shrink(0.5), radius, &lean, edge);
}

/// The sign of a kind, in lines.
pub fn sign(p: &Painter, r: Rect, kind: Kind, stroke: Stroke) {
    let at = |x: f32, y: f32| Pos2::new(r.left() + r.width() * x, r.top() + r.height() * y);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|(x, y)| at(*x, *y)).collect(), stroke));
    };
    let curve = |f: &dyn Fn(f32) -> f32| {
        p.add(Shape::line((0..=24).map(|i| i as f32 / 24.0).map(|x| at(x, f(x))).collect(), stroke));
    };
    let ring = |x: f32, y: f32, k: f32| {
        p.circle_stroke(at(x, y), r.height() * k, stroke);
    };
    let bump = |x: f32, at: f32, w: f32| (-((x - at) / w).powi(2)).exp();
    let tau = std::f32::consts::TAU;
    match kind {
        Kind::Instrument => {
            line(&[(0.05, 0.15), (0.95, 0.15), (0.95, 0.85), (0.05, 0.85), (0.05, 0.15)]);
            for x in [0.35, 0.65] {
                line(&[(x, 0.55), (x, 0.85)]);
                p.rect_filled(Rect::from_min_max(at(x - 0.09, 0.15), at(x + 0.09, 0.55)), 0.0, stroke.color);
            }
        }
        Kind::Dynamics => line(&[(0.05, 0.95), (0.5, 0.42), (0.95, 0.24)]),
        Kind::Eq => curve(&|x| 0.55 - 0.42 * bump(x, 0.3, 0.13) + 0.32 * bump(x, 0.7, 0.12)),
        Kind::Filter => curve(&|x| 0.35 - 0.22 * bump(x, 0.58, 0.09) + 0.6 / (1.0 + (-(x - 0.75) * 24.0).exp())),
        Kind::Reverb => {
            for (i, k) in [0.16, 0.32, 0.48].into_iter().enumerate() {
                p.circle_stroke(
                    r.center(),
                    r.height() * k,
                    Stroke::new(stroke.width, alpha(stroke.color, 1.0 - 0.28 * i as f32)),
                );
            }
        }
        Kind::Delay => {
            for (i, h) in [0.42, 0.3, 0.19, 0.1].into_iter().enumerate() {
                let x = 0.12 + 0.25 * i as f32;
                line(&[(x, 0.5 - h), (x, 0.5 + h)]);
            }
        }
        Kind::Distortion => {
            line(&[(0.0, 0.5), (0.14, 0.12), (0.34, 0.12), (0.5, 0.5), (0.66, 0.88), (0.86, 0.88), (1.0, 0.5)])
        }
        Kind::Modulation => {
            curve(&|x| 0.5 - 0.34 * (x * tau).sin());
            curve(&|x| 0.5 - 0.34 * (x * tau + 1.2).sin());
        }
        Kind::Pitch => {
            line(&[(0.25, 0.95), (0.25, 0.1), (0.08, 0.32)]);
            line(&[(0.25, 0.1), (0.42, 0.32)]);
            line(&[(0.75, 0.05), (0.75, 0.9), (0.58, 0.68)]);
            line(&[(0.75, 0.9), (0.92, 0.68)]);
        }
        Kind::Spatial => {
            ring(0.5, 0.5, 0.44);
            line(&[(0.5, 0.5), (0.18, 0.2)]);
            line(&[(0.5, 0.5), (0.82, 0.2)]);
            p.circle_filled(at(0.5, 0.5), r.height() * 0.09, stroke.color);
        }
        Kind::Channel => {
            for (x, y) in [(0.2, 0.3), (0.5, 0.65), (0.8, 0.42)] {
                line(&[(x, 0.05), (x, 0.95)]);
                line(&[(x - 0.12, y), (x + 0.12, y)]);
            }
        }
        Kind::Meter => {
            for (i, h) in [0.35, 0.7, 0.95, 0.55, 0.25].into_iter().enumerate() {
                let x = 0.1 + 0.2 * i as f32;
                line(&[(x, 0.95), (x, 0.95 - 0.88 * h)]);
            }
        }
        Kind::Restoration => {
            curve(&|x| if x < 0.5 { 0.5 - 0.35 * (x * 97.0).sin() * (1.0 - 1.6 * x) } else { 0.5 });
        }
        Kind::Utility => {
            ring(0.5, 0.5, 0.40);
            line(&[(0.5, 0.5), (0.72, 0.22)]);
        }
        Kind::Other => {
            ring(0.5, 0.5, 0.40);
            p.circle_filled(at(0.5, 0.5), r.height() * 0.08, stroke.color);
        }
    }
}

/// A five-pointed star of `radius`, filled.
pub fn star(p: &Painter, c: Pos2, radius: f32, color: Color32) {
    p.circle_filled(c, radius * 1.45, alpha(Color32::BLACK, 0.55 * f32::from(color.a()) / 255.0));
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for i in 0..10 {
        let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
        m.colored_vertex(c + Vec2::angled(a) * if i % 2 == 0 { radius } else { radius * 0.45 }, color);
    }
    for i in 0..10 {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
    }
    p.add(Shape::mesh(m));
}

/// A lit badge with a name's letters.
pub fn badge(b: &mut Batch, r: Rect, name: &str, color: Color32, k: f32) -> impl FnOnce(&Painter) {
    let radius = r.height() * 0.28;
    b.shadow(r, radius, 5.0, Vec2::new(1.5, 2.5), 0.7);
    b.pane(r, radius, mix(color, Color32::BLACK, 0.45 - 0.2 * k), 1.0, color, 0.6 + 0.4 * k, 0.0);
    let text = monogram(name);
    let size = r.height() * if text.chars().count() > 1 { 0.46 } else { 0.58 };
    let ink = crate::gear::skins::ink_on(mix(color, Color32::BLACK, 0.45 - 0.2 * k));
    move |p| {
        p.text(r.center(), Align2::CENTER_CENTER, text, paint::font(p.ctx(), "label-bold", size), ink);
    }
}

/// A rounded pane turned by `angle` round its centre: a card in flight.
pub fn turned(p: &Painter, r: Rect, radius: f32, angle: f32, color: Color32, k: f32) {
    let c = r.center();
    let rot = egui::emath::Rot2::from_angle(angle);
    let turn = |q: Pos2| c + rot * (q - c);
    let mut edge = Vec::new();
    for (corner, from) in [
        (r.right_bottom() - Vec2::splat(radius), 0.0),
        (Pos2::new(r.left() + radius, r.bottom() - radius), 0.25),
        (r.min + Vec2::splat(radius), 0.5),
        (Pos2::new(r.right() - radius, r.top() + radius), 0.75),
    ] {
        for i in 0..=6 {
            let a = std::f32::consts::TAU * (from + 0.25 * i as f32 / 6.0);
            edge.push(corner + Vec2::angled(a) * radius);
        }
    }
    let shade = |q: Pos2| {
        let t = ((q.y - r.top()) / r.height()).clamp(0.0, 1.0);
        alpha(mix(mix(color, Color32::BLACK, 0.35), mix(color, Color32::BLACK, 0.86), t), k)
    };
    let mut m = Mesh::default();
    m.colored_vertex(turn(c), shade(c));
    for q in &edge {
        m.colored_vertex(turn(*q), shade(*q));
    }
    let n = edge.len() as u32;
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(m));
    // Two windows laid across it, and light in its edge.
    let slant = r.height() * 0.5;
    for (x, w, a) in [(0.30, 0.16, 0.13), (0.52, 0.05, 0.08)] {
        let x = r.left() + r.width() * x;
        let w = r.width() * w;
        let band = [
            Pos2::new(x + slant, r.top()),
            Pos2::new(x + slant + w, r.top()),
            Pos2::new(x + w, r.bottom()),
            Pos2::new(x, r.bottom()),
        ];
        p.add(Shape::convex_polygon(band.map(turn).to_vec(), alpha(Color32::WHITE, a * k), Stroke::NONE));
    }
    let edge: Vec<Pos2> = edge.into_iter().map(turn).collect();
    for (w, a) in [(12.0, 0.10), (6.0, 0.22), (2.0, 1.0)] {
        p.add(Shape::closed_line(edge.clone(), Stroke::new(w, alpha(color, a * k))));
    }
}
