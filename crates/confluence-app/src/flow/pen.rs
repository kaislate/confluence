//! Drawing at any zoom: text that keeps its sharpness, and the small parts
//! every module is built from.

use eframe::egui::{Align2, Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::gear::lit::{self, Batch, Material};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};

/// Letters smaller than this on screen are left out.
const LEAST: f32 = 5.6;

/// What a module is drawn with: the painter, the zoom and the finish.
#[derive(Clone, Copy)]
pub struct Pen<'a> {
    pub p: &'a Painter,
    pub z: f32,
    pub s: &'a GearSkin,
}

impl Pen<'_> {
    /// Text `size` points high at zoom 1, cut to `room` (also at zoom 1).
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, at: Pos2, align: Align2, text: &str, size: f32, bold: bool, ink: Color32, room: f32) -> Rect {
        // Half points only: the font atlas keeps every size it is asked for.
        let size = (size * self.z * 2.0).round() / 2.0;
        if size < LEAST || text.is_empty() {
            return Rect::from_min_size(at, Vec2::ZERO);
        }
        let f = paint::font(self.p.ctx(), if bold { "label-bold" } else { "label" }, size);
        paint::truncated(self.p, at, align, text, f, ink, (room * self.z).max(size))
    }

    /// A readout on glass.
    pub fn glass(&self, at: Pos2, align: Align2, text: &str, size: f32, ink: Color32, room: f32) -> Rect {
        let size = (size * self.z * 2.0).round() / 2.0;
        if size < LEAST || text.is_empty() {
            return Rect::from_min_size(at, Vec2::ZERO);
        }
        let f = paint::font(self.p.ctx(), "label-bold", size);
        paint::truncated(self.p, at, align, text, f, ink, (room * self.z).max(size))
    }

    pub fn lit(&self) -> bool {
        lit::on(self.p.ctx())
    }

    /// The deep glass a screen lies under.
    pub fn well(&self, r: Rect) {
        let radius = (6.0 * self.z).max(1.0);
        if self.lit() {
            let mut b = Batch::new();
            let m = Material { rough: 0.25, ..Material::plastic(self.s.well) };
            b.recess(r, radius, 3.0 * self.z, m);
            b.paint(self.p);
        } else {
            self.p.rect_filled(r, radius, self.s.well);
        }
    }

    /// The reflection on it.
    pub fn glare(&self, r: Rect) {
        if self.lit() {
            let mut b = Batch::new();
            b.glass(r, (6.0 * self.z).max(1.0), 0.55);
            b.paint(self.p);
        }
    }

    /// Gold round something selected, with its light in the air.
    pub fn ring(&self, r: Rect, radius: f32) {
        let gold = self.s.accent;
        let w = (2.2 * self.z).clamp(1.2, 3.0);
        if self.lit() {
            let mut b = Batch::new();
            b.glow(r, radius * self.z, 26.0 * self.z.max(0.4), gold, 0.55);
            b.paint(self.p);
        }
        self.p.rect_stroke(r.expand(w), radius * self.z + w, Stroke::new(w, gold), StrokeKind::Inside);
    }
}

/// `c` as a mark that can be read on `ground`.
pub fn mark_on(c: Color32, ground: Color32) -> Color32 {
    let to = if skins::luminance(ground) > 0.35 { Color32::BLACK } else { Color32::WHITE };
    let mut c = c;
    for _ in 0..12 {
        if skins::contrast(c, ground) >= skins::MARK_FLOOR {
            break;
        }
        c = paint::mix(c, to, 0.12);
    }
    c
}

/// A picture in `r`, its corners rounded.
pub fn picture(p: &Painter, r: Rect, tex: &eframe::egui::TextureHandle, radius: f32, tint: Color32) {
    let [w, h] = tex.size();
    // Fills `r`: what does not fit is cut off evenly.
    let (have, want) = (w as f32 / (h as f32).max(1.0), r.width() / r.height().max(1.0));
    let uv = if have > want {
        let k = want / have / 2.0;
        Rect::from_min_max(Pos2::new(0.5 - k, 0.0), Pos2::new(0.5 + k, 1.0))
    } else {
        let k = have / want / 2.0;
        Rect::from_min_max(Pos2::new(0.0, 0.5 - k), Pos2::new(1.0, 0.5 + k))
    };
    let shape = eframe::egui::epaint::RectShape::filled(r, CornerRadius::same(radius.min(200.0) as u8), tint)
        .with_texture(tex.id(), uv);
    p.add(shape);
}

/// A level as a row of lit segments in a slot, green to red, its peak held.
pub fn meter(b: &mut Batch, r: Rect, level: f32, hold: f32, z: f32) {
    b.recess(r, r.height() / 2.0, 1.6 * z, Material::plastic(Color32::from_rgb(0x07, 0x08, 0x0a)));
    let n = if z > 0.62 {
        24
    } else if z > 0.34 {
        10
    } else {
        4
    };
    let inner = r.shrink2(Vec2::new(2.0 * z, 1.4 * z));
    let step = inner.width() / n as f32;
    let (level, hold) = (paint::meter_frac(level) * n as f32, paint::meter_frac(hold) * n as f32);
    for i in 0..n {
        let on = level > i as f32 + 0.15;
        let held = hold > 0.5 && hold as usize == i;
        if !on && !held {
            continue;
        }
        let at = i as f32 / n as f32;
        let c = if at > 0.93 {
            skins::RED
        } else if at > 0.74 {
            skins::AMBER
        } else {
            skins::GREEN
        };
        let x = inner.left() + i as f32 * step;
        let seg = Rect::from_min_max(
            Pos2::new(x + 0.5, inner.top()),
            Pos2::new(x + (step - 1.0).max(step * 0.6), inner.bottom()),
        );
        let k = if on { 1.15 } else { 0.5 };
        b.lamp(seg, 1.0, 0.6, 0.6, Material::plastic(paint::mix(c, Color32::BLACK, 0.45)), c, k, 1.0);
    }
}

/// What a socket is, for how it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mood {
    Idle,
    /// The pointer is on it, or a cable held may end here.
    Ready,
    /// The cable held ends here when it is let go.
    Chosen,
    /// The cable held cannot end here.
    Refused,
}

/// A jack: a nut, its washer in `colour` and the dark bore.
pub fn socket(b: &mut Batch, c: Pos2, radius: f32, z: f32, colour: Color32, mood: Mood, live: f32) {
    let disc = |r: f32| Rect::from_center_size(c, Vec2::splat(2.0 * r));
    let r = radius * z;
    let (glow, k) = match mood {
        Mood::Idle => (colour, 0.10 + 0.9 * live),
        Mood::Ready => (skins::GREEN, 1.0),
        Mood::Chosen => (skins::GREEN, 2.2),
        Mood::Refused => (Color32::from_gray(60), 0.0),
    };
    if k > 0.6 {
        b.glow(disc(r), r, 12.0 * z * k.min(1.6), glow, 0.30 * k.min(1.6));
    }
    b.shadow(disc(r), r, 4.0 * z, Vec2::new(1.5, 2.5) * z, 0.7);
    // The washer, lit from within.
    let washer = Material::plastic(paint::mix(colour, Color32::BLACK, 0.35));
    b.lamp(disc(r), r, 1.4 * z, 1.4 * z, washer, glow, k, 1.0);
    let steel = if mood == Mood::Refused { Color32::from_gray(80) } else { Color32::from_rgb(0xc4, 0xc6, 0xcc) };
    b.slab(disc(r * 0.74), r * 0.74, 1.6 * z, 1.8 * z, Material { rough: 0.24, ..Material::chrome(steel) });
    b.recess(disc(r * 0.46), r * 0.46, 3.0 * z, Material::matte(Color32::from_rgb(0x05, 0x05, 0x06)));
}

/// A plug in a jack: a chrome collar at `c` and its sleeve reaching `out`
/// (−1 to the left, 1 to the right).
pub fn plug(b: &mut Batch, c: Pos2, out: f32, z: f32, colour: Color32, pair: bool, on: f32) {
    let (half, long) = if pair { (6.6, 22.0) } else { (4.2, 17.0) };
    let bar = |from: f32, to: f32, h: f32| {
        let (a, z2) = (c.x + out * from * z, c.x + out * to * z);
        Rect::from_min_max(Pos2::new(a.min(z2), c.y - h * z), Pos2::new(a.max(z2), c.y + h * z))
    };
    let body = bar(3.0, long, half);
    b.shadow(body, half * z, 6.0 * z, Vec2::new(2.0, 4.5) * z, 0.75);
    b.slab(bar(-3.5, 6.0, half * 0.78), half * z * 0.7, 2.0 * z, 2.0 * z, Material::chrome(Color32::from_gray(205)));
    let m = Material::plastic(paint::mix(colour, Color32::BLACK, 0.30));
    b.lamp(body, half * z * 0.6, 3.0 * z, 3.4 * z, m, colour, 0.10 + 0.55 * on, 1.0);
    b.slab(
        bar(9.0, 11.0, half * 0.92),
        1.0,
        0.6 * z,
        0.6 * z,
        Material::plastic(paint::mix(colour, Color32::BLACK, 0.7)),
    );
    b.slab(
        bar(13.0, 15.0, half * 0.92),
        1.0,
        0.6 * z,
        0.6 * z,
        Material::plastic(paint::mix(colour, Color32::BLACK, 0.7)),
    );
}
