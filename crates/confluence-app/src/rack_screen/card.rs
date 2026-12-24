//! The gallery's cards, panes of glass with an effect's picture behind them,
//! and the signs of its parts.

use eframe::egui::{Align2, Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};

use super::stock::Place;
use crate::faces::picture::{self, Lean, Light, Portrait};
use crate::faces::plan::Category;
use crate::gear::lit::{self, Batch, Material};
use crate::gear::paint::{self, alpha, mix};

/// Lettering on dark glass, whatever the finish.
pub const INK: Color32 = Color32::from_rgb(0xf2, 0xf4, 0xfa);
pub const GOLD: Color32 = Color32::from_rgb(0xff, 0xc4, 0x2e);

/// `INK` at strength `k`.
pub fn ink(k: f32) -> Color32 {
    alpha(INK, k)
}

/// One card.
pub struct Card<'a> {
    pub r: Rect,
    pub who: Portrait,
    pub name: &'a str,
    pub sub: &'a str,
    pub hover: f32,
    pub press: f32,
    /// The one the keys act on.
    pub chosen: f32,
    /// 0 not here yet, 1 in its place.
    pub appear: f32,
    pub star: bool,
    /// The number key that adds it.
    pub number: Option<usize>,
}

impl Card<'_> {
    fn stands(&self) -> Rect {
        let a = self.appear;
        self.r
            .scale_from_center((0.84 + 0.16 * a) * (1.0 - 0.03 * self.press))
            .translate(Vec2::new(0.0, (1.0 - a) * 26.0))
    }

    fn radius(&self) -> f32 {
        (self.r.width() * 0.075).clamp(6.0, 14.0)
    }
}

/// Draws the cards: those at rest together, the ones under the pointer over
/// them.
pub fn show(p: &Painter, cards: &[Card], pointer: Option<Pos2>) {
    let (still, mut near): (Vec<&Card>, Vec<&Card>) = cards.iter().partition(|c| c.hover < 0.01);
    group(p, &still, pointer);
    near.sort_by(|a, b| a.hover.total_cmp(&b.hover));
    for c in near {
        group(p, &[c], pointer);
    }
}

fn group(p: &Painter, cards: &[&Card], pointer: Option<Pos2>) {
    let mut under = Batch::new();
    for c in cards {
        let (r, radius, h) = (c.stands(), c.radius(), c.hover);
        under.fade(c.appear);
        under.shadow(r, radius, 8.0 + 16.0 * h, Vec2::new(3.0 + 6.0 * h, 6.0 + 12.0 * h), 0.85);
        under.glow(r, radius, 14.0 + 22.0 * h.max(c.chosen), c.who.accent, 0.05 + 0.30 * h + 0.42 * c.chosen);
        let k = (0.35 * h + 0.25 * c.chosen) * c.appear;
        lit::light(p.ctx(), r.center(), 60.0, c.who.accent, k, r.width() * 1.8);
    }
    under.paint(p);
    for c in cards {
        let (r, h) = (c.stands(), c.hover);
        let lean = Lean::toward(r, pointer, h);
        let power = 0.92 + 0.28 * h + 0.10 * c.chosen;
        let zoom = if r.width() > r.height() * 1.35 { 1.0 } else { 0.88 };
        let light = Light { power, fade: c.appear, foot: 0.75, zoom, whole: false };
        picture::paint(p, r, c.radius(), &lean, &c.who, light);
        picture::glint(p, r, c.radius(), &lean, pointer, h * c.appear);
    }
    let mut over = Batch::new();
    for c in cards {
        let flat = c.appear * (1.0 - c.hover);
        if flat > 0.01 {
            let (r, radius) = (c.stands(), c.radius());
            let dark = mix(c.who.accent, Color32::BLACK, 0.8);
            // A photo keeps its own depth: less haze over it.
            let haze = if c.who.photo.is_some_and(|k| crate::photos::has(p.ctx(), k)) { 0.35 } else { 1.0 };
            over.fade(flat).pane(r, radius, dark, 0.14 * haze, c.who.accent, 1.2 + 1.8 * c.chosen, 0.0);
            over.glass(r, radius, 0.7 * haze);
        }
    }
    over.paint(p);
    for c in cards {
        letter(p, c, pointer);
    }
}

fn letter(p: &Painter, c: &Card, pointer: Option<Pos2>) {
    let (r, h, a) = (c.stands(), c.hover, c.appear);
    let lean = Lean::toward(r, pointer, h);
    let accent = c.who.accent;
    let edge = (0.55 + 0.45 * h.max(c.chosen)) * a;
    if edge > 0.01 {
        let rim = r.shrink(0.75);
        picture::rim(p, rim, c.radius(), &lean, Stroke::new(5.0, alpha(accent, 0.22 * h.max(c.chosen) * a)));
        picture::rim(
            p,
            rim,
            c.radius(),
            &lean,
            Stroke::new(1.0 + 0.8 * h.max(c.chosen), alpha(mix(accent, Color32::WHITE, 0.30 * h.max(c.chosen)), edge)),
        );
    }
    let big = r.width() >= 118.0;
    let (size, small) = if big { (13.0, 10.5) } else { (11.5, 0.0) };
    let x = r.left() + if big { 10.0 } else { 7.0 };
    let room = r.right() - x - 7.0;
    let two = small > 0.0 && !c.sub.is_empty();
    let y = r.bottom() - if two { 26.0 } else { 14.0 };
    let bold = paint::font(p.ctx(), "label-bold", size);
    let at = lean.at(Pos2::new(x, y), 14.0);
    let shade = Color32::from_black_alpha((190.0 * a) as u8);
    paint::truncated(p, at + Vec2::new(0.7, 1.2), Align2::LEFT_CENTER, c.name, bold.clone(), shade, room);
    paint::truncated(p, at, Align2::LEFT_CENTER, c.name, bold, ink(a), room);
    if two {
        let f = paint::font(p.ctx(), "label", small);
        let tone = mix(accent, INK, 0.62);
        let at = lean.at(Pos2::new(x, r.bottom() - 11.5), 14.0);
        paint::truncated(p, at, Align2::LEFT_CENTER, c.sub, f, alpha(tone, 0.95 * a), room);
    }
    if let Some(n) = c.number {
        let chip = Rect::from_center_size(lean.at(r.min + Vec2::new(14.0, 14.0), 18.0), Vec2::new(16.0, 17.0));
        p.rect_filled(chip, CornerRadius::same(4), Color32::from_black_alpha((170.0 * a) as u8));
        p.rect_stroke(
            chip,
            CornerRadius::same(4),
            Stroke::new(1.0, alpha(accent, 0.7 * a)),
            eframe::egui::StrokeKind::Inside,
        );
        p.text(chip.center(), Align2::CENTER_CENTER, n.to_string(), paint::font(p.ctx(), "label-bold", 11.0), ink(a));
    }
    if c.star {
        star(p, lean.at(Pos2::new(r.right() - 14.0, r.top() + 14.0), 18.0), 6.0, alpha(GOLD, a), true);
    }
}

/// A round lit key with a "+" in it.
pub fn plus(p: &Painter, c: Pos2, radius: f32, accent: Color32, k: f32) {
    if k <= 0.02 {
        return;
    }
    let r = Rect::from_center_size(c, Vec2::splat(radius * 2.0));
    let mut b = Batch::new();
    b.fade(k).shadow(r, radius, 5.0, Vec2::new(1.5, 3.0), 0.8);
    b.lamp(r, radius, 3.0, 2.6, Material::plastic(mix(accent, Color32::BLACK, 0.15)), accent, 0.35, 1.0);
    b.glass(r, radius, 0.8).glow(r, radius, radius * 1.4, accent, 0.35);
    b.paint(p);
    let ink = alpha(crate::gear::skins::ink_on(accent), k);
    let d = radius * 0.42;
    p.line_segment([c - Vec2::new(d, 0.0), c + Vec2::new(d, 0.0)], Stroke::new(2.0, ink));
    p.line_segment([c - Vec2::new(0.0, d), c + Vec2::new(0.0, d)], Stroke::new(2.0, ink));
}

/// A five-pointed star.
pub fn star(p: &Painter, c: Pos2, radius: f32, color: Color32, filled: bool) {
    let tip = |i: usize| {
        let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
        c + Vec2::angled(a) * if i.is_multiple_of(2) { radius } else { radius * 0.46 }
    };
    if filled {
        let mut m = Mesh::default();
        m.colored_vertex(c, color);
        (0..10).for_each(|i| m.colored_vertex(tip(i), color));
        (0..10u32).for_each(|i| m.add_triangle(0, 1 + i, 1 + (i + 1) % 10));
        p.add(Shape::mesh(m));
    }
    p.add(Shape::closed_line((0..10).map(tip).collect(), Stroke::new(1.2, color)));
}

/// The colour a part of the gallery is lit in.
pub fn hue(place: &Place) -> Color32 {
    let rgb = |c: u32| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
    match place {
        Place::All => rgb(0xd8dcea),
        Place::Favourites => GOLD,
        Place::Recent => rgb(0x9fb6e0),
        Place::Built(Category::Tone) => rgb(0x2ee07a),
        Place::Built(Category::Dynamics) => rgb(0xff9917),
        Place::Built(Category::Drive) => rgb(0xff4a1c),
        Place::Built(Category::Movement) => rgb(0x8455ff),
        Place::Built(Category::Space) => rgb(0x1ecbff),
        Place::Built(Category::Pitch) => rgb(0xff3fb0),
        Place::Built(Category::Utility) => rgb(0xc8e23a),
        Place::Plugins => rgb(0x5fa8ff),
        Place::Own(name) => picture::maker_color(name),
    }
}

/// The sign of a part of the gallery, drawn in lines within `r`.
pub fn sign(p: &Painter, r: Rect, place: &Place, color: Color32) {
    let s = Stroke::new((r.height() * 0.10).clamp(1.3, 2.2), color);
    let at = |x: f32, y: f32| r.min + Vec2::new(r.width() * x, r.height() * y);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|(x, y)| at(*x, *y)).collect(), s));
    };
    let curve = |f: &dyn Fn(f32) -> f32| {
        p.add(Shape::line((0..=22).map(|i| i as f32 / 22.0).map(|x| at(x, f(x))).collect(), s));
    };
    let ring = |x: f32, y: f32, k: f32| {
        p.circle_stroke(at(x, y), r.height() * k, s);
    };
    let bump = |x: f32, at: f32, w: f32| (-((x - at) / w).powi(2)).exp();
    let tau = std::f32::consts::TAU;
    match place {
        Place::All => {
            for (x, y) in [(0.08, 0.08), (0.58, 0.08), (0.08, 0.58), (0.58, 0.58)] {
                let q = Rect::from_min_max(at(x, y), at(x + 0.34, y + 0.34));
                p.rect_stroke(q, CornerRadius::same(2), s, eframe::egui::StrokeKind::Middle);
            }
        }
        Place::Favourites => star(p, r.center(), r.height() * 0.5, color, true),
        Place::Recent => {
            ring(0.5, 0.5, 0.44);
            line(&[(0.5, 0.24), (0.5, 0.52), (0.70, 0.64)]);
        }
        Place::Built(Category::Tone) => curve(&|x| 0.55 - 0.42 * bump(x, 0.3, 0.13) + 0.34 * bump(x, 0.72, 0.12)),
        Place::Built(Category::Dynamics) => line(&[(0.05, 0.95), (0.50, 0.40), (0.95, 0.24)]),
        Place::Built(Category::Drive) => {
            line(&[(0.0, 0.5), (0.12, 0.14), (0.36, 0.14), (0.5, 0.5), (0.64, 0.86), (0.88, 0.86), (1.0, 0.5)]);
        }
        Place::Built(Category::Movement) => {
            curve(&|x| 0.5 - 0.36 * (x * tau).sin());
            curve(&|x| 0.5 - 0.36 * (x * tau + 1.3).sin());
        }
        Place::Built(Category::Space) => {
            [0.14, 0.31, 0.48].into_iter().for_each(|k| ring(0.5, 0.5, k));
        }
        Place::Built(Category::Pitch) => {
            line(&[(0.08, 0.34), (0.27, 0.08), (0.46, 0.34)]);
            line(&[(0.27, 0.08), (0.27, 0.92)]);
            line(&[(0.54, 0.66), (0.73, 0.92), (0.92, 0.66)]);
            line(&[(0.73, 0.92), (0.73, 0.08)]);
        }
        Place::Built(Category::Utility) => {
            ring(0.5, 0.5, 0.42);
            line(&[(0.5, 0.5), (0.74, 0.22)]);
        }
        Place::Plugins => {
            line(&[(0.30, 0.02), (0.30, 0.30)]);
            line(&[(0.70, 0.02), (0.70, 0.30)]);
            line(&[(0.14, 0.32), (0.86, 0.32), (0.80, 0.62), (0.50, 0.74), (0.20, 0.62), (0.14, 0.32)]);
            line(&[(0.50, 0.74), (0.50, 1.0)]);
        }
        Place::Own(_) => {
            line(&[(0.08, 0.90), (0.92, 0.90)]);
            line(&[(0.20, 0.86), (0.20, 0.20)]);
            line(&[(0.45, 0.86), (0.45, 0.08)]);
            line(&[(0.62, 0.86), (0.86, 0.22)]);
        }
    }
}
