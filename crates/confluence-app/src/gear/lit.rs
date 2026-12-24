//! Lit surfaces: the window's panels, keys, knobs, lamps and cables as height
//! profiles shaded on the GPU (`lit.wgsl`) by a key light, the reflections of
//! a small studio, and by what glows nearby.
//!
//! [`crate::gear::paint`] draws with these when [`on`] says there is a GPU
//! renderer, and with plain shapes when there is not. A [`Batch`] painted
//! without one falls back to plain shapes of its own.
//!
//! A [`Batch`] is one draw, however many shapes are in it: a screen with many
//! pieces collects them in one. Text and thin lines stay egui's, over them.
//!
//! What gives light says so with [`light`]; everything lit that frame takes it
//! up, drawn earlier or later. Positions are window points: a layer transform
//! does not reach them, so nothing lit goes in an `egui::Scene`.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use bytemuck::{Pod, Zeroable};
use eframe::egui::{self, Color32, Id, Painter, Pos2, Rect, Vec2};
use eframe::egui_wgpu::{self, wgpu, CallbackResources, CallbackTrait, ScreenDescriptor};

const MAX_LIGHTS: usize = 48;

/// The texture of a surface.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Texture {
    #[default]
    Smooth,
    /// Fine powder coat.
    Powder,
    /// Metal brushed along x.
    Brushed,
    Carbon,
    /// Round holes, as over a speaker.
    Grille,
}

/// What a surface is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub color: Color32,
    /// 0 paint or plastic, 1 bare metal.
    pub metal: f32,
    /// 0 a mirror, 1 chalk.
    pub rough: f32,
    pub texture: Texture,
    /// How strong the texture is, 0..1.
    pub grain: f32,
}

impl Material {
    /// Satin powder coat, as most panels are.
    pub fn coat(color: Color32) -> Material {
        Material { color, metal: 0.25, rough: 0.52, texture: Texture::Powder, grain: 1.0 }
    }
    pub fn brushed(color: Color32) -> Material {
        Material { color, metal: 0.8, rough: 0.36, texture: Texture::Brushed, grain: 1.0 }
    }
    /// Moulded, slightly glossy plastic.
    pub fn plastic(color: Color32) -> Material {
        Material { color, metal: 0.0, rough: 0.30, texture: Texture::Smooth, grain: 0.0 }
    }
    pub fn chrome(color: Color32) -> Material {
        Material { color, metal: 1.0, rough: 0.16, texture: Texture::Smooth, grain: 0.0 }
    }
    pub fn carbon(color: Color32) -> Material {
        Material { color, metal: 0.35, rough: 0.3, texture: Texture::Carbon, grain: 1.0 }
    }
    pub fn grille(color: Color32) -> Material {
        Material { color, metal: 0.6, rough: 0.4, texture: Texture::Grille, grain: 1.0 }
    }
    /// Unfinished: no shine and no texture.
    pub fn matte(color: Color32) -> Material {
        Material { color, metal: 0.0, rough: 0.9, texture: Texture::Smooth, grain: 0.0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Shape {
    at: [f32; 4],
    form: [f32; 4],
    color: [f32; 4],
    material: [f32; 4],
    emit: [f32; 4],
    more: [f32; 4],
}

/// A corner of a cable's strip.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CableVertex {
    at: [f32; 2],
    side: [f32; 2],
    run: [f32; 4],
    color: [f32; 4],
    glow: [f32; 4],
    wave: [f32; 4],
}

fn rgb(c: Color32, a: f32) -> [f32; 4] {
    let [r, g, b, own] = c.to_srgba_unmultiplied();
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a * own as f32 / 255.0]
}

/// How a cable looks along its whole length.
#[derive(Clone, Copy, Debug)]
pub struct Cable {
    /// The jacket.
    pub color: Color32,
    /// Its diameter.
    pub width: f32,
    /// The light in it, and how strong (0: dark).
    pub glow: Color32,
    pub level: f32,
    /// How far the light has come, and the distance between two crests.
    pub phase: f32,
    pub wave: f32,
    /// A gold casing: selected.
    pub selected: f32,
    pub opacity: f32,
    /// How far its shadow falls: how high it hangs.
    pub lift: f32,
}

/// Shapes drawn together, in the order they were added; cables last.
pub struct Batch {
    shapes: Vec<Shape>,
    cables: Vec<CableVertex>,
    opacity: f32,
    bounds: Rect,
}

impl Default for Batch {
    fn default() -> Self {
        Batch { shapes: Vec::new(), cables: Vec::new(), opacity: 1.0, bounds: Rect::NOTHING }
    }
}

impl Batch {
    pub fn new() -> Batch {
        Batch::default()
    }

    /// The opacity of everything added from here on.
    pub fn fade(&mut self, opacity: f32) -> &mut Self {
        self.opacity = opacity;
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        r: Rect,
        form: [f32; 4],
        m: &Material,
        glow: Option<(Color32, f32)>,
        more: [f32; 4],
    ) -> &mut Self {
        if r.width() > 0.0 && r.height() > 0.0 {
            let (c, h) = (r.center(), r.size() / 2.0);
            let (emit, k) = glow.unwrap_or((Color32::BLACK, 0.0));
            let e = rgb(emit, 1.0);
            self.bounds = self.bounds.union(r.expand(form[1].max(1.0)));
            self.shapes.push(Shape {
                at: [c.x, c.y, h.x, h.y],
                form,
                color: rgb(m.color, self.opacity),
                material: [m.metal, m.rough, m.texture as u8 as f32, m.grain],
                emit: [e[0], e[1], e[2], k],
                more,
            });
        }
        self
    }

    /// A raised slab with corner `radius`, its edge rolled over `bevel` points
    /// from `height` points up.
    pub fn slab(&mut self, r: Rect, radius: f32, bevel: f32, height: f32, m: Material) -> &mut Self {
        self.push(r, [radius, bevel, height, 0.0], &m, None, [1.0, 0.0, 0.0, 0.0])
    }

    /// A slab lit from within in `glow` at strength `k`, up to `level` (0..1)
    /// of its height.
    #[allow(clippy::too_many_arguments)]
    pub fn lamp(
        &mut self,
        r: Rect,
        radius: f32,
        bevel: f32,
        height: f32,
        m: Material,
        glow: Color32,
        k: f32,
        level: f32,
    ) -> &mut Self {
        self.push(r, [radius, bevel, height, 0.0], &m, Some((glow, k)), [level, 0.0, 0.0, 0.0])
    }

    /// A slab whose face is dished (`bow` > 0) like a key, or domed (< 0).
    pub fn key(&mut self, r: Rect, radius: f32, bevel: f32, height: f32, m: Material, bow: f32) -> &mut Self {
        self.push(r, [radius, bevel, height, 0.0], &m, None, [1.0, bow, 0.0, 0.0])
    }

    /// A recess `depth` points deep.
    pub fn recess(&mut self, r: Rect, radius: f32, depth: f32, m: Material) -> &mut Self {
        self.push(r, [radius, (depth * 0.6).max(1.0), depth, 1.0], &m, None, [0.0; 4])
    }

    /// A recess with light in its floor.
    pub fn glowing_recess(
        &mut self,
        r: Rect,
        radius: f32,
        depth: f32,
        m: Material,
        glow: Color32,
        k: f32,
    ) -> &mut Self {
        self.push(r, [radius, (depth * 0.6).max(1.0), depth, 1.0], &m, Some((glow, k)), [0.0; 4])
    }

    /// A dome of `radius`, lit from within by `glow` at `k`.
    pub fn dome(&mut self, c: Pos2, radius: f32, m: Material, glow: Color32, k: f32) -> &mut Self {
        let r = Rect::from_center_size(c, Vec2::splat(radius * 2.0));
        self.push(r, [radius, 1.0, 1.0, 2.0], &m, Some((glow, k)), [0.0; 4])
    }

    /// A cross-head screw, turned by `angle`.
    pub fn screw(&mut self, c: Pos2, radius: f32, angle: f32) -> &mut Self {
        let m = Material::chrome(Color32::from_rgb(0x9a, 0x9c, 0xa4));
        self.shadow(Rect::from_center_size(c, Vec2::splat(radius * 2.0)), radius, 2.5, Vec2::new(0.8, 1.2), 0.5);
        let r = Rect::from_center_size(c, Vec2::splat(radius * 2.0));
        self.push(r, [radius, 1.0, 0.5, 2.0], &m, None, [1.0, angle, 0.0, 0.0])
    }

    /// A knob's cap of `radius`, its pointer at `angle` (radians, 0 along x,
    /// clockwise) lit in `glow` at `k`. `spun`: how strongly its top shows the
    /// lathe.
    #[allow(clippy::too_many_arguments)]
    pub fn knob(
        &mut self,
        c: Pos2,
        radius: f32,
        angle: f32,
        m: Material,
        glow: Color32,
        k: f32,
        spun: f32,
    ) -> &mut Self {
        let r = Rect::from_center_size(c, Vec2::splat(radius * 2.0));
        self.push(r, [radius, 1.0, 8.0, 3.0], &m, Some((glow, k)), [angle, spun, 0.0, 0.0])
    }

    /// A pane of glass over `r` tinted `tint`: `density` is how much of what
    /// is below it hides, `edge` lights its rim at `k`, and `gleam` (0..1) is
    /// how far a glint has crossed it. Its reflections slide with the pointer.
    #[allow(clippy::too_many_arguments)]
    pub fn pane(
        &mut self,
        r: Rect,
        radius: f32,
        tint: Color32,
        density: f32,
        edge: Color32,
        k: f32,
        gleam: f32,
    ) -> &mut Self {
        let was = self.opacity;
        self.opacity = was * density;
        let bevel = (r.size().min_elem() * 0.16).clamp(1.5, 5.0);
        // On a large pane the reflections would read as haze: they thin out.
        let shine = 1.0 - 0.75 * ((r.size().min_elem() - 60.0) / 180.0).clamp(0.0, 1.0);
        self.push(r, [radius, bevel, bevel, 8.0], &Material::matte(tint), Some((edge, k)), [shine, gleam, 0.0, 0.0]);
        self.opacity = was;
        self
    }

    /// A raised board drilled with one countersunk hole per `pitch` points,
    /// a pin standing in each. The holes start half a pitch in from `r`'s
    /// corner less `margin`, the board's rim round them.
    pub fn pinboard(&mut self, r: Rect, radius: f32, pitch: f32, margin: Vec2, m: Material, pin: Color32) -> &mut Self {
        let hole = (pitch * 0.17).clamp(2.2, 6.0);
        self.push(r, [radius, 3.0, 2.0, 7.0], &m, Some((pin, 1.0)), [pitch, hole, margin.x, margin.y])
    }

    /// The shadow `r` casts, `offset` from it and soft over `blur`.
    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, offset: Vec2, k: f32) -> &mut Self {
        let m = Material::matte(Color32::BLACK.gamma_multiply(1.0));
        let was = self.opacity;
        self.opacity = was * k;
        self.push(r.translate(offset), [radius + blur * 0.5, blur, 0.0, 4.0], &m, None, [0.0; 4]);
        self.opacity = was;
        self
    }

    /// Light in the air round `r`, reaching `reach` points.
    pub fn glow(&mut self, r: Rect, radius: f32, reach: f32, color: Color32, k: f32) -> &mut Self {
        if k > 0.0 {
            let m = Material::matte(Color32::BLACK);
            self.push(r, [radius, reach, 0.0, 5.0], &m, Some((color, k)), [0.0; 4]);
        }
        self
    }

    /// Glass over `r`: its reflections only.
    pub fn glass(&mut self, r: Rect, radius: f32, k: f32) -> &mut Self {
        let m = Material { color: Color32::WHITE, ..Material::matte(Color32::WHITE) };
        let was = self.opacity;
        self.opacity = was * k;
        self.push(r, [radius, 3.0, 2.5, 6.0], &m, None, [0.0; 4]);
        self.opacity = was;
        self
    }

    /// A cable along `course` (points and their unit normals), its shadow
    /// under it. Every cable is drawn after the batch's shapes.
    pub fn cable(&mut self, course: &[(Pos2, Vec2)], c: &Cable) -> &mut Self {
        if course.len() < 2 || c.width <= 0.0 {
            return self;
        }
        let fade = self.opacity * c.opacity;
        let half = c.width / 2.0;
        if c.lift > 0.0 {
            let blur = half + 3.0 + c.lift * 0.35;
            let k = 0.50 * fade;
            self.strip(course, blur, Vec2::new(c.lift * 0.45, c.lift), |v| {
                v.run[2] = blur;
                v.run[3] = 1.0;
                v.color = [0.0, 0.0, 0.0, k];
            });
        }
        let (color, glow) = (rgb(c.color, fade), rgb(c.glow, 1.0));
        let wave = [c.phase, c.wave, 1.0, c.selected];
        self.strip(course, half + 7.0, Vec2::ZERO, |v| {
            v.run[2] = half;
            v.color = color;
            v.glow = [glow[0], glow[1], glow[2], c.level];
            v.wave = wave;
        });
        self
    }

    fn strip(&mut self, course: &[(Pos2, Vec2)], half: f32, by: Vec2, dress: impl Fn(&mut CableVertex)) {
        let mut along = 0.0;
        let mut last: Option<(Pos2, [CableVertex; 2])> = None;
        for &(at, side) in course {
            let at = at + by;
            if let Some((p, _)) = last {
                along += (at - p).length();
            }
            let corner = |u: f32| {
                let q = at + side * half * u;
                let mut v = CableVertex::zeroed();
                v.at = [q.x, q.y];
                v.side = [side.x, side.y];
                v.run = [u, along, half, 0.0];
                dress(&mut v);
                v
            };
            let now = [corner(-1.0), corner(1.0)];
            if let Some((_, was)) = last {
                self.cables.extend([was[0], was[1], now[0], now[0], was[1], now[1]]);
            }
            self.bounds = self.bounds.union(Rect::from_center_size(at, Vec2::splat(half * 2.0)));
            last = Some((at, now));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty() && self.cables.is_empty()
    }

    /// Makes room for `points` of cable, for who knows that many will come.
    pub fn room(&mut self, points: usize) -> &mut Self {
        self.cables.reserve(points * 6);
        self
    }

    /// Draws it, clipped as `p` is.
    pub fn paint(self, p: &Painter) {
        if self.is_empty() || !p.clip_rect().intersects(self.bounds) {
            return;
        }
        if frame(p.ctx()).is_none() {
            let mut plain = self;
            plain.calm(&super::skin(p.ctx()));
            return plain.flat(p);
        }
        if let Some(shape) = self.shape(p) {
            p.add(shape);
        }
    }

    /// It as one shape, to put under something already drawn (`Painter::set`).
    /// None where there is nothing to see, or no GPU renderer.
    pub fn shape(self, p: &Painter) -> Option<egui::Shape> {
        let clip = p.clip_rect();
        let frame = frame(p.ctx())?;
        let self_empty = self.is_empty();
        let mut batch = self;
        batch.calm(&super::skin(p.ctx()));
        let fade = p.opacity();
        if fade < 1.0 {
            batch.shapes.iter_mut().for_each(|s| s.color[3] *= fade);
            batch.cables.iter_mut().for_each(|s| s.color[3] *= fade);
        }
        // egui only wants a rectangle that is on the screen.
        let on_screen = batch.bounds.intersect(clip).intersect(p.ctx().content_rect());
        if self_empty || !on_screen.is_positive() {
            return None;
        }
        let draw =
            Draw { shapes: batch.shapes, cables: batch.cables, frame, first: [AtomicU32::new(0), AtomicU32::new(0)] };
        Some(egui::Shape::Callback(egui_wgpu::Callback::new_paint_callback(on_screen, draw)))
    }
}

impl Batch {
    /// Turns its light down and mutes its colours as far as the finish wants.
    /// Light in the air goes first; a lamp or a knob's pointer says something,
    /// so it keeps more of its own.
    fn calm(&mut self, s: &super::skins::GearSkin) {
        if !s.calm() {
            return;
        }
        let some = |k: f32| s.glow + (1.0 - s.glow) * k;
        let mute = |c: &mut [f32; 4]| {
            let [r, g, b, a] = *c;
            let [r, g, b] = super::skins::limit_chroma([r, g, b], s.chroma);
            *c = [r, g, b, a];
        };
        for shape in &mut self.shapes {
            // Its panels are matte and their edges narrow; bare metal shines on.
            if matches!(shape.form[3] as u8, 0 | 1 | 6 | 8) && shape.material[0] < 0.9 {
                shape.form[1] *= 0.70;
                shape.material[1] += (0.85 - shape.material[1]).max(0.0) * 0.45;
            }
            mute(&mut shape.color);
            mute(&mut shape.emit);
            shape.emit[3] *= match shape.form[3] as u8 {
                0 | 2 => some(0.50),
                1 => some(0.35),
                3 => some(0.75),
                // The colour of a pinboard's pins, not light.
                7 => 1.0,
                8 => some(0.12),
                _ => s.glow,
            };
        }
        for v in &mut self.cables {
            mute(&mut v.color);
            mute(&mut v.glow);
            v.glow[3] *= some(0.30);
            v.wave[3] *= some(0.30);
        }
    }

    /// What it is without a GPU: the same shapes, flat.
    fn flat(self, p: &Painter) {
        use egui::{epaint, CornerRadius, Stroke, StrokeKind};
        let ink = |c: [f32; 4], a: f32| {
            let b = |v: f32| (v * 255.0).round() as u8;
            Color32::from_rgba_unmultiplied(b(c[0]), b(c[1]), b(c[2]), b((c[3] * a).clamp(0.0, 1.0)))
        };
        let clip = p.clip_rect();
        for s in &self.shapes {
            let (c, half) = (Pos2::new(s.at[0], s.at[1]), Vec2::new(s.at[2], s.at[3]));
            let r = Rect::from_center_size(c, half * 2.0);
            let cr = CornerRadius::same(s.form[0].clamp(0.0, 255.0) as u8);
            let fill = ink(s.color, 1.0);
            let lit = ink([s.emit[0], s.emit[1], s.emit[2], s.color[3]], s.emit[3]);
            match s.form[3] as u8 {
                0 => {
                    p.rect_filled(r, cr, fill);
                    if s.emit[3] > 0.0 {
                        let top = r.bottom() - r.height() * s.more[0].clamp(0.0, 1.0);
                        let part = Rect::from_min_max(Pos2::new(r.left(), top), r.max).intersect(clip);
                        p.with_clip_rect(part).rect_filled(r, cr, lit);
                    }
                    let edge = Stroke::new(1.0, Color32::from_white_alpha((30.0 * s.color[3]) as u8));
                    p.rect_stroke(r, cr, edge, StrokeKind::Inside);
                }
                1 => {
                    p.rect_filled(r, cr, fill);
                    p.rect_filled(r, cr, lit);
                    let edge = Stroke::new(1.0, Color32::from_black_alpha((110.0 * s.color[3]) as u8));
                    p.rect_stroke(r, cr, edge, StrokeKind::Inside);
                }
                2 => {
                    p.circle_filled(c, half.x, fill);
                    p.circle_filled(c, half.x * 0.8, lit);
                }
                3 => {
                    p.circle_filled(c, half.x, fill);
                    let d = Vec2::angled(s.more[0]) * half.x;
                    let line = Stroke::new((half.x * 0.12).max(1.5), ink(s.emit, 1.0 / s.emit[3].max(1e-3)));
                    p.line_segment([c + d * 0.3, c + d * 0.7], line);
                }
                k @ (4 | 5) => {
                    let color = if k == 4 { fill } else { lit.gamma_multiply(0.6) };
                    let blur = s.form[1].clamp(0.0, 255.0) as u8;
                    let cr =
                        CornerRadius::same((s.form[0] - if k == 4 { s.form[1] * 0.5 } else { 0.0 }).max(0.0) as u8);
                    p.add(epaint::Shadow { offset: [0, 0], blur, spread: 0, color }.as_shape(r, cr));
                }
                8 => {
                    p.rect_filled(r, cr, fill);
                    let k = s.emit[3].clamp(0.0, 1.0);
                    let rim = Color32::from_white_alpha(46).blend(ink([s.emit[0], s.emit[1], s.emit[2], 1.0], k));
                    p.rect_stroke(r, cr, Stroke::new(1.0, rim), StrokeKind::Inside);
                }
                7 => {
                    p.rect_filled(r, cr, fill);
                    let (pitch, seen) = (s.more[0].max(1.0), r.intersect(clip));
                    let first = r.min + Vec2::new(s.more[2], s.more[3]);
                    let count = |from: f32, to: f32| ((to - from) / pitch).round().max(0.0) as usize;
                    let end = r.max - Vec2::new(s.more[2], s.more[3]);
                    for y in 0..count(first.y, end.y) {
                        for x in 0..count(first.x, end.x) {
                            let at = first + Vec2::new(x as f32 + 0.5, y as f32 + 0.5) * pitch;
                            if seen.contains(at) {
                                p.circle_filled(at, (s.more[1] * 0.5).min(2.0), ink(s.emit, 0.55));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for q in self.cables.chunks_exact(6).filter(|q| q[0].run[3] < 0.5) {
            let mid =
                |a: &CableVertex, b: &CableVertex| Pos2::new((a.at[0] + b.at[0]) / 2.0, (a.at[1] + b.at[1]) / 2.0);
            let ends = [mid(&q[0], &q[1]), mid(&q[2], &q[5])];
            let wide = q[0].run[2] * 2.0;
            if q[0].glow[3] > 0.0 {
                p.line_segment(ends, Stroke::new(wide + 3.0, ink(q[0].glow, 0.25)));
            }
            p.line_segment(ends, Stroke::new(wide, ink(q[0].color, 1.0)));
        }
    }
}

// ---------------------------------------------------------------------------
// The frame's lights
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Light {
    at: [f32; 4],
    color: [f32; 4],
}

/// What every shape drawn in one frame of one window shares.
struct Frame {
    lights: Mutex<Vec<Light>>,
    time: f32,
    pointer: Option<Pos2>,
    sheen: f32,
    format: wgpu::TextureFormat,
    samples: u32,
}

#[derive(Clone, Copy)]
struct Enabled {
    format: wgpu::TextureFormat,
    samples: u32,
}

fn enabled_id() -> Id {
    Id::new("lit-enabled")
}

fn frame_id(ctx: &egui::Context) -> Id {
    Id::new(("lit-frame", ctx.viewport_id()))
}

/// Draws lit from now on: `ctx`'s renderer paints to `format`.
pub fn enable(ctx: &egui::Context, format: wgpu::TextureFormat, samples: u32) {
    ctx.data_mut(|d| d.insert_temp(enabled_id(), Enabled { format, samples: samples.max(1) }));
}

/// Back to plain shapes.
pub fn disable(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Enabled>(enabled_id()));
}

/// Whether surfaces are lit in this window.
pub fn on(ctx: &egui::Context) -> bool {
    available(ctx) && !ctx.data(|d| d.get_temp::<bool>(simple_id())).unwrap_or(false)
}

/// Whether there is a renderer to light surfaces with.
pub fn available(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Enabled>(enabled_id())).is_some()
}

fn simple_id() -> Id {
    Id::new("lit-simple")
}

/// The user's choice: lit surfaces where there is a renderer for them, or
/// plain shapes. What [`enable`] was told is kept, so it can go back.
pub fn set_full(ctx: &egui::Context, full: bool) {
    ctx.data_mut(|d| d.insert_temp(simple_id(), !full));
}

/// Starts a window's frame: the lights are out again but the pointer's own.
/// `sheen` is how strong reflections are (a light finish wants fewer).
pub fn begin(ctx: &egui::Context, sheen: f32) {
    if !on(ctx) {
        // Last frame's would still answer to `frame`.
        let id = frame_id(ctx);
        return ctx.data_mut(|d| d.remove::<Arc<Frame>>(id));
    }
    let Some(e) = ctx.data(|d| d.get_temp::<Enabled>(enabled_id())) else { return };
    let (time, pointer) = ctx.input(|i| (i.time, i.pointer.hover_pos()));
    let f = Frame {
        lights: Mutex::new(Vec::new()),
        time: (time % 4096.0) as f32,
        pointer,
        sheen,
        format: e.format,
        samples: e.samples,
    };
    let id = frame_id(ctx);
    ctx.data_mut(|d| d.insert_temp(id, Arc::new(f)));
    if let Some(at) = pointer {
        light(ctx, at, 70.0, Color32::from_rgb(0xff, 0xf2, 0xdc), 0.16 * sheen, 240.0);
    }
}

/// Puts out what shines so far in this frame but the pointer's own light:
/// for something that covers it.
pub fn douse(ctx: &egui::Context) {
    if let Some(f) = frame(ctx) {
        if let Ok(mut all) = f.lights.lock() {
            all.truncate(usize::from(f.pointer.is_some()));
        }
    }
}

fn frame(ctx: &egui::Context) -> Option<Arc<Frame>> {
    let id = frame_id(ctx);
    if let Some(f) = ctx.data(|d| d.get_temp::<Arc<Frame>>(id)) {
        return Some(f);
    }
    // A window of its own that nothing began.
    if !on(ctx) {
        return None;
    }
    begin(ctx, 1.0);
    ctx.data(|d| d.get_temp::<Arc<Frame>>(id))
}

/// A light `height` points over the window at `at`, `k` strong, reaching
/// `reach` points. The strongest [`MAX_LIGHTS`] of a frame shine.
pub fn light(ctx: &egui::Context, at: Pos2, height: f32, color: Color32, k: f32, reach: f32) {
    if k <= 0.003 || reach <= 0.0 || !ctx.content_rect().expand(reach).contains(at) {
        return;
    }
    let Some(f) = frame(ctx) else { return };
    let skin = super::skin(ctx);
    let (color, k) = (skin.muted(color), k * skin.glow);
    let lin = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let l = Light {
        at: [at.x, at.y, height, reach],
        color: [lin(color.r()) * k, lin(color.g()) * k, lin(color.b()) * k, k * reach],
    };
    if let Ok(mut all) = f.lights.lock() {
        all.push(l);
    };
}

/// Dims the lights this frame already has within `area` to `k`, for what
/// covers them.
pub fn dim(ctx: &egui::Context, area: Rect, k: f32) {
    let Some(f) = frame(ctx) else { return };
    if let Ok(mut all) = f.lights.lock() {
        for l in all.iter_mut().filter(|l| area.contains(Pos2::new(l.at[0], l.at[1]))) {
            l.color.iter_mut().for_each(|c| *c *= k);
        }
    };
}

// ---------------------------------------------------------------------------
// The GPU
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    screen: [f32; 2],
    ppp: f32,
    time: f32,
    n: [f32; 4],
    pointer: [f32; 4],
    lights: [Light; MAX_LIGHTS],
}

struct Draw {
    shapes: Vec<Shape>,
    cables: Vec<CableVertex>,
    frame: Arc<Frame>,
    /// Where its shapes and its cables start in this frame's buffers.
    first: [AtomicU32; 2],
}

struct Gpu {
    shapes: wgpu::RenderPipeline,
    cables: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    bind: wgpu::BindGroup,
    shape_buffer: wgpu::Buffer,
    cable_buffer: wgpu::Buffer,
    /// This frame's, gathered in `prepare` and uploaded once.
    pending: (Vec<Shape>, Vec<CableVertex>),
}

fn vertex_buffer(device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("lit"),
        size: bytes,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Gpu {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> Gpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lit"),
            source: wgpu::ShaderSource::Wgsl(include_str!("lit.wgsl").into()),
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lit globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lit"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lit"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lit"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // egui's own blending: premultiplied, so alpha 0 adds light.
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = |vs: &str, fs: &str, buffer: wgpu::VertexBufferLayout, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vs),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    buffers: &[Some(buffer)],
                    compilation_options: Default::default(),
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: None,
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let shapes = pipeline(
            "shape_vs",
            "shape_fs",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Shape>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4],
            },
            wgpu::PrimitiveTopology::TriangleStrip,
        );
        let cables = pipeline(
            "cable_vs",
            "cable_fs",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<CableVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4],
            },
            wgpu::PrimitiveTopology::TriangleList,
        );
        Gpu {
            shapes,
            cables,
            globals,
            bind,
            shape_buffer: vertex_buffer(device, 64 * 1024),
            cable_buffer: vertex_buffer(device, 64 * 1024),
            pending: Default::default(),
        }
    }
}

fn upload<T: Pod>(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &mut wgpu::Buffer, data: &mut Vec<T>) {
    let bytes: &[u8] = bytemuck::cast_slice(data);
    if bytes.is_empty() {
        return;
    }
    if buffer.size() < bytes.len() as u64 {
        *buffer = vertex_buffer(device, (bytes.len() as u64).next_power_of_two());
    }
    queue.write_buffer(buffer, 0, bytes);
    data.clear();
}

impl CallbackTrait for Draw {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if !resources.contains::<Gpu>() {
            resources.insert(Gpu::new(device, self.frame.format, self.frame.samples));
        }
        if let Some(gpu) = resources.get_mut::<Gpu>() {
            self.first[0].store(gpu.pending.0.len() as u32, Ordering::Relaxed);
            self.first[1].store(gpu.pending.1.len() as u32, Ordering::Relaxed);
            gpu.pending.0.extend_from_slice(&self.shapes);
            gpu.pending.1.extend_from_slice(&self.cables);
            resources.insert(Screen(_screen.size_in_pixels, _screen.pixels_per_point));
        }
        Vec::new()
    }

    /// Called for every draw once all have been prepared: the first uploads.
    fn finish_prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let screen = resources.get::<Screen>().map_or(([1, 1], 1.0), |s| (s.0, s.1));
        let Some(gpu) = resources.get_mut::<Gpu>() else { return Vec::new() };
        if gpu.pending.0.is_empty() && gpu.pending.1.is_empty() {
            return Vec::new();
        }
        let (mut shapes, mut cables) = std::mem::take(&mut gpu.pending);
        upload(device, queue, &mut gpu.shape_buffer, &mut shapes);
        upload(device, queue, &mut gpu.cable_buffer, &mut cables);
        gpu.pending = (shapes, cables);
        let mut lights = self.frame.lights.lock().map(|l| l.clone()).unwrap_or_default();
        lights.sort_by(|a, b| b.color[3].total_cmp(&a.color[3]));
        lights.truncate(MAX_LIGHTS);
        let ([w, h], ppp) = screen;
        let mut g = Globals {
            screen: [w as f32 / ppp, h as f32 / ppp],
            ppp,
            time: self.frame.time,
            n: [lights.len() as f32, f32::from(u8::from(self.frame.format.is_srgb())), self.frame.sheen, 0.0],
            pointer: [0.0; 4],
            lights: [Light::zeroed(); MAX_LIGHTS],
        };
        let at = self.frame.pointer.unwrap_or(Pos2::new(g.screen[0] / 2.0, g.screen[1] / 2.0));
        g.pointer = [at.x, at.y, 0.0, 0.0];
        g.lights[..lights.len()].copy_from_slice(&lights);
        queue.write_buffer(&gpu.globals, 0, bytemuck::bytes_of(&g));
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<Gpu>() else { return };
        let [w, h] = info.screen_size_px;
        pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
        pass.set_bind_group(0, &gpu.bind, &[]);
        let range = |k: usize, n: usize| {
            let from = self.first[k].load(Ordering::Relaxed);
            from..from + n as u32
        };
        if !self.shapes.is_empty() {
            pass.set_pipeline(&gpu.shapes);
            pass.set_vertex_buffer(0, gpu.shape_buffer.slice(..));
            pass.draw(0..4, range(0, self.shapes.len()));
        }
        if !self.cables.is_empty() {
            pass.set_pipeline(&gpu.cables);
            pass.set_vertex_buffer(0, gpu.cable_buffer.slice(..));
            pass.draw(range(1, self.cables.len()), 0..1);
        }
    }
}

/// The window being prepared: size in pixels, pixels per point.
struct Screen([u32; 2], f32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_without_a_gpu_draws_nothing_lit() {
        let ctx = egui::Context::default();
        assert!(!on(&ctx));
        light(&ctx, Pos2::ZERO, 10.0, Color32::RED, 1.0, 100.0);
        assert!(frame(&ctx).is_none());
    }

    #[test]
    fn a_batch_without_a_gpu_draws_flat() {
        let ctx = egui::Context::default();
        let all = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let input = egui::RawInput { screen_rect: Some(all), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let mut b = Batch::new();
            let m = Material::matte(Color32::GRAY);
            b.pinboard(all.shrink(10.0), 4.0, 20.0, Vec2::ZERO, m, Color32::GOLD);
            b.lamp(all.shrink(30.0), 4.0, 2.0, 2.0, m, Color32::RED, 1.0, 0.5);
            b.paint(ui.painter());
        });
        let circles = out.shapes.iter().filter(|s| matches!(s.shape, egui::Shape::Circle(_))).count();
        assert_eq!(circles, 16, "a pin per hole");
        out.textures_delta.clear(); // a frame's texture changes must be handled
    }

    #[test]
    fn a_cable_is_two_triangles_a_step_and_its_shadow() {
        let course: Vec<_> = (0..5).map(|i| (Pos2::new(i as f32 * 10.0, 0.0), Vec2::new(0.0, 1.0))).collect();
        let mut c = Cable {
            color: Color32::RED,
            width: 8.0,
            glow: Color32::GREEN,
            level: 1.0,
            phase: 0.0,
            wave: 100.0,
            selected: 0.0,
            opacity: 1.0,
            lift: 0.0,
        };
        let mut b = Batch::new();
        b.cable(&course, &c);
        assert_eq!(b.cables.len(), 4 * 6);
        assert_eq!(b.cables[23].run[1], 40.0, "its length");
        c.lift = 6.0;
        b.cable(&course, &c);
        assert_eq!(b.cables.len(), 3 * 4 * 6);
        b.cable(&course[..1], &c);
        assert_eq!(b.cables.len(), 3 * 4 * 6, "one point is no cable");
    }

    #[test]
    fn the_shader_is_valid() {
        // Compiled as the window does, where there is an adapter.
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else { return };
        let Ok((device, _)) = pollster(adapter.request_device(&wgpu::DeviceDescriptor::default())) else { return };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _gpu = Gpu::new(&device, wgpu::TextureFormat::Rgba8Unorm, 1);
        let error = pollster(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    /// What a full window costs the GPU: every pixel shaded five times over
    /// (ground, bed, board, plate, glass) with no lights and with all of them.
    #[test]
    #[ignore = "a measurement; run on a workstation"]
    fn the_cost_of_a_window() {
        let instance = wgpu::Instance::default();
        let adapter = pollster(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut gpu = Gpu::new(&device, format, 1);
        let all = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let mut b = Batch::new();
        b.slab(all, 0.0, 0.01, 0.0, Material::brushed(Color32::DARK_GRAY));
        b.recess(all, 10.0, 6.0, Material::matte(Color32::BLACK));
        b.pinboard(all, 6.0, 30.0, Vec2::ZERO, Material::coat(Color32::DARK_GRAY), Color32::GOLD);
        b.pane(all, 8.0, Color32::BLACK, 0.9, Color32::RED, 0.5, 0.5);
        b.glass(all, 8.0, 1.0);
        let count = b.shapes.len() as u32;
        upload(&device, &queue, &mut gpu.shape_buffer, &mut b.shapes);
        let size = wgpu::Extent3d { width: 1920, height: 1080, depth_or_array_layers: 1 };
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        for lights in [0usize, 12, 48] {
            let mut g = Globals::zeroed();
            (g.screen, g.ppp, g.n) = ([1920.0, 1080.0], 1.0, [lights as f32, 0.0, 1.0, 0.0]);
            for (i, l) in g.lights.iter_mut().enumerate() {
                l.at = [(i % 8) as f32 * 240.0, (i / 8) as f32 * 180.0, 24.0, 160.0];
                l.color = [1.0; 4];
            }
            queue.write_buffer(&gpu.globals, 0, bytemuck::bytes_of(&g));
            let mut best = f64::MAX;
            for _ in 0..12 {
                let from = std::time::Instant::now();
                for _ in 0..10 {
                    let mut e = device.create_command_encoder(&Default::default());
                    {
                        let mut pass = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                resolve_target: None,
                                depth_slice: None,
                                ops: Default::default(),
                            })],
                            ..Default::default()
                        });
                        pass.set_bind_group(0, &gpu.bind, &[]);
                        pass.set_pipeline(&gpu.shapes);
                        pass.set_vertex_buffer(0, gpu.shape_buffer.slice(..));
                        pass.draw(0..4, 0..count);
                    }
                    queue.submit([e.finish()]);
                }
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                best = best.min(from.elapsed().as_secs_f64() * 100.0);
            }
            eprintln!("{}: {lights} lights, {best:.2} ms a frame", adapter.get_info().name);
        }
    }

    /// Runs a future that is ready soon.
    fn pollster<F: std::future::Future>(f: F) -> F::Output {
        let mut f = Box::pin(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::yield_now();
        }
    }
}
