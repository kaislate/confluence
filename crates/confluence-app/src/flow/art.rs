//! The pictures on the modules and in the picker. The one place that knows
//! where they come from; what has none gets one drawn here.

use confluence_api::{PluginInfo, PosGroup, SlotState, State};
use eframe::egui::{Color32, Context, Pos2, Rect, Stroke, TextureHandle, Vec2};

use super::model::position_of;
use super::pen::{self, Pen};
use crate::faces::picture::{self, Lean, Light, Portrait};
use crate::gear::lit::{Batch, Material};
use crate::gear::paint;

/// The picture kept under `key`: an effect's name, `plugin-clap`,
/// `device-mic`, `bus` and so on.
pub fn picture(ctx: &Context, key: &str, small: bool) -> Option<TextureHandle> {
    if small {
        crate::art::thumbnail(ctx, key)
    } else {
        crate::art::texture(ctx, key)
    }
}

/// The picture of a device.
pub fn device_key(state: &State, slot: &SlotState) -> &'static str {
    if slot.is_bus() {
        return "bus";
    }
    match position_of(state, slot.id).map(|p| p.pos.group) {
        Some(PosGroup::Asio) => "device-asio",
        Some(PosGroup::Vasio | PosGroup::Vaio) => "device-virtual",
        Some(PosGroup::WinIn) => "device-mic",
        Some(PosGroup::WinOut) => "device-speakers",
        Some(PosGroup::App) => "device-app",
        Some(PosGroup::NetIn | PosGroup::NetOut | PosGroup::VbanIn | PosGroup::VbanOut) => "device-net",
        None if slot.device == "soundboard" => "device-soundboard",
        None => "device-asio",
    }
}

/// An effect in `r`: a plugin by its photo, a built-in by its picture.
pub fn effect(pen: &Pen, r: Rect, info: &PluginInfo, colour: Color32) {
    match crate::rack_screen::builtin_of(info) {
        Some(e) => show(pen, r, e.name, colour),
        None => plugin(pen, r, &Portrait::plugin(&info.path, &info.id, &info.name, &info.vendor)),
    }
}

/// A plugin's photo in `r`, or what stands for it, behind glass.
pub fn plugin(pen: &Pen, r: Rect, who: &Portrait) {
    let radius = frame(pen, r);
    picture::paint(pen.p, r, radius, &Lean::flat(r), who, Light::FULL);
    pen.glare(r);
}

/// The hollow a picture lies in; its corners' radius.
fn frame(pen: &Pen, r: Rect) -> f32 {
    let radius = (5.0 * pen.z).max(1.0);
    if pen.lit() {
        let mut b = Batch::new();
        b.recess(r.expand(1.5 * pen.z), radius + 1.5 * pen.z, 3.0 * pen.z, Material::plastic(Color32::from_gray(8)));
        b.paint(pen.p);
    }
    radius
}

/// `key`'s picture in `r`, behind glass.
pub fn show(pen: &Pen, r: Rect, key: &str, colour: Color32) {
    let radius = frame(pen, r);
    match picture(pen.p.ctx(), key, r.width() * pen.p.ctx().pixels_per_point() < 190.0) {
        Some(t) => pen::picture(pen.p, r, &t, radius, Color32::WHITE),
        None => drawn(pen, r, key, colour),
    }
    pen.glare(r);
}

/// A picture made of lit shapes, for what has no other.
fn drawn(pen: &Pen, r: Rect, key: &str, colour: Color32) {
    let (z, c, h) = (pen.z, r.center(), r.height());
    let deep = paint::mix(colour, Color32::BLACK, 0.72);
    pen.p.rect_filled(r, 5.0 * z, deep);
    let ink = paint::mix(colour, Color32::WHITE, 0.35);
    let line = Stroke::new((h * 0.045).max(1.0), ink);
    if !pen.lit() || h < 16.0 {
        pen.p.circle_filled(c, h * 0.2, ink);
        return;
    }
    let disc = |c: Pos2, d: f32| Rect::from_center_size(c, Vec2::splat(d));
    let p = pen.p.with_clip_rect(r.intersect(pen.p.clip_rect()));
    let mut b = Batch::new();
    let steel = Material { rough: 0.3, ..Material::chrome(Color32::from_gray(150)) };
    b.glow(disc(c, h * 0.3), h * 0.15, h * 0.7, colour, 0.35);
    match key {
        "device-speakers" => {
            for side in [-0.27, 0.27] {
                let at = Rect::from_center_size(c + Vec2::new(r.width() * side, 0.0), Vec2::new(h * 0.56, h * 0.84));
                b.shadow(at, h * 0.06, h * 0.14, Vec2::splat(h * 0.05), 0.8);
                b.slab(at, h * 0.06, h * 0.04, h * 0.05, Material::coat(paint::mix(colour, Color32::BLACK, 0.45)));
                let cone = Pos2::new(at.center().x, at.top() + h * 0.55);
                b.recess(disc(cone, h * 0.44), h * 0.22, h * 0.06, Material::plastic(Color32::from_gray(18)));
                b.dome(cone, h * 0.10, steel, colour, 0.2);
                b.dome(Pos2::new(at.center().x, at.top() + h * 0.17), h * 0.065, steel, colour, 0.4);
            }
        }
        "device-mic" => {
            let body = Rect::from_center_size(c + Vec2::new(0.0, h * 0.27), Vec2::new(h * 0.24, h * 0.6));
            b.slab(body, h * 0.08, h * 0.08, h * 0.08, Material::coat(paint::mix(colour, Color32::BLACK, 0.4)));
            b.shadow(disc(c - Vec2::new(0.0, h * 0.12), h * 0.5), h * 0.25, h * 0.12, Vec2::splat(h * 0.04), 0.8);
            b.slab(
                disc(c - Vec2::new(0.0, h * 0.12), h * 0.52),
                h * 0.26,
                h * 0.2,
                h * 0.2,
                Material::grille(Color32::from_gray(170)),
            );
        }
        "device-asio" | "device-soundboard" => {
            let face = Rect::from_center_size(c, Vec2::new(r.width() * 0.84, h * 0.62));
            b.shadow(face, h * 0.06, h * 0.16, Vec2::splat(h * 0.06), 0.8);
            b.slab(face, h * 0.06, h * 0.04, h * 0.05, Material::brushed(paint::mix(colour, Color32::BLACK, 0.4)));
            for k in 0..4 {
                let x = face.left() + face.width() * (0.16 + 0.225 * k as f32);
                if key == "device-asio" {
                    b.knob(Pos2::new(x, c.y - h * 0.06), h * 0.115, 2.2 + 0.9 * k as f32, steel, colour, 1.0, 1.0);
                    b.dome(Pos2::new(x, c.y + h * 0.19), h * 0.035, Material::plastic(colour), colour, 1.2);
                } else {
                    for y in [-0.13, 0.13] {
                        let pad = Rect::from_center_size(Pos2::new(x, c.y + h * y), Vec2::splat(h * 0.2));
                        let k = if (k + (y > 0.0) as usize).is_multiple_of(3) { 1.1 } else { 0.15 };
                        b.lamp(pad, h * 0.03, h * 0.03, h * 0.03, Material::plastic(deep), colour, k, 1.0);
                    }
                }
            }
        }
        _ => {
            let face = Rect::from_center_size(c, Vec2::new(r.width() * 0.8, h * 0.68));
            b.shadow(face, h * 0.06, h * 0.16, Vec2::splat(h * 0.06), 0.8);
            b.slab(face, h * 0.06, h * 0.04, h * 0.05, Material::coat(paint::mix(colour, Color32::BLACK, 0.55)));
            b.recess(face.shrink(h * 0.09), h * 0.04, h * 0.03, Material::plastic(Color32::from_gray(10)));
        }
    }
    b.paint(&p);
    if matches!(key, "device-speakers" | "device-mic" | "device-asio" | "device-soundboard") {
        return;
    }
    // A sign on the dark glass of the plain face.
    let w = r.width() * 0.26;
    let wave = |f: &dyn Fn(f32) -> f32| -> Vec<Pos2> {
        (0..=28).map(|i| i as f32 / 14.0 - 1.0).map(|t| c + Vec2::new(t * w, -f(t) * h * 0.17)).collect()
    };
    let mark = match key {
        "bus" => {
            for k in -1..=1 {
                let y = c.y + k as f32 * h * 0.11;
                p.line_segment([Pos2::new(c.x - w, y), Pos2::new(c.x + w, y)], line);
                p.circle_filled(Pos2::new(c.x + w * 0.5 * k as f32, y), h * 0.05, ink);
            }
            return;
        }
        "device-net" => {
            for k in 1..4 {
                p.circle_stroke(c, h * 0.075 * k as f32, Stroke { width: line.width * 0.8, ..line });
            }
            return;
        }
        "equalizer" => wave(&|t| 0.8 * (-(t + 0.45).powi(2) * 14.0).exp() - 0.7 * (-(t - 0.4).powi(2) * 18.0).exp()),
        "compressor" | "limiter" | "noise-gate" => wave(&|t| (t * 1.6 + 0.4).clamp(-1.0, 0.45)),
        "drive" | "amp" | "impact" => wave(&|t| ((t * 7.0).sin() * 2.2).clamp(-0.8, 0.8)),
        "tremolo" | "chorus" | "phaser" => wave(&|t| (t * 22.0).sin() * (0.5 + 0.5 * (t * 4.0).cos())),
        "device-app" | "device-virtual" => wave(&|t| (t * 9.0).sin() * (1.0 - t.abs())),
        _ => wave(&|t| (t * 16.0).sin() * (-(t + 1.0) * 1.4).exp() * 1.2),
    };
    for (wide, a) in [(4.0, 0.16), (1.0, 1.0)] {
        p.line(mark.clone(), Stroke::new(line.width * wide, paint::alpha(ink, a)));
    }
}
