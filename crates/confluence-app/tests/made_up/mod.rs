//! Faces of plugins that do not exist, drawn from a number, to stand in for
//! photos: dark, bright, metal, neon, wide, tall and plain ones.
#![allow(dead_code)]

use std::path::Path;

use confluence_api::{photo_file, photo_key};
use image::{Rgb, RgbImage};

type Color = [f32; 3];

struct Face {
    img: RgbImage,
    dice: u32,
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn hue(h: f32, s: f32, v: f32) -> Color {
    let f = |n: f32| {
        let k = (n + h.fract() * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [f(5.0), f(3.0), f(1.0)].map(|v| v * 255.0)
}

impl Face {
    fn roll(&mut self, n: u32) -> u32 {
        self.dice = self.dice.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.dice >> 12) % n
    }

    /// Lays `color` over what is there where `cover` says so, 0..1.
    fn lay(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, cover: impl Fn(f32, f32) -> (f32, Color)) {
        let (w, h) = (self.img.width() as f32, self.img.height() as f32);
        for y in y0.max(0.0) as u32..y1.clamp(0.0, h) as u32 {
            for x in x0.max(0.0) as u32..x1.clamp(0.0, w) as u32 {
                let (k, c) = cover(x as f32 + 0.5, y as f32 + 0.5);
                if k > 0.0 {
                    let was = self.img.get_pixel(x, y).0.map(f32::from);
                    self.img.put_pixel(x, y, Rgb(mix(was, c, k.min(1.0)).map(|v| v.clamp(0.0, 255.0) as u8)));
                }
            }
        }
    }

    fn block(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        self.lay(x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0, |px, py| {
            let dx = (px - x - w / 2.0).abs() - w / 2.0 + r;
            let dy = (py - y - h / 2.0).abs() - h / 2.0 + r;
            let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            (0.5 - d, c)
        });
    }

    fn knob(&mut self, x: f32, y: f32, r: f32, body: Color, ring: Color, turn: f32) {
        self.lay(x - r * 1.6, y - r * 1.6, x + r * 1.6, y + r * 1.9, |px, py| {
            let d = (px - x).hypot(py - y - r * 0.25);
            ((1.3 - d / r).clamp(0.0, 0.5), [0.0; 3])
        });
        self.lay(x - r * 1.5, y - r * 1.5, x + r * 1.5, y + r * 1.5, |px, py| {
            let d = (px - x).hypot(py - y);
            let a = (px - x).atan2(y - py) / 2.4;
            let on = if a.abs() < 1.0 && a < turn { 1.0 } else { 0.22 };
            (if a.abs() < 1.0 { (r * 0.07 - (d - r * 1.28).abs() + 0.5).clamp(0.0, 1.0) * on } else { 0.0 }, ring)
        });
        self.lay(x - r, y - r, x + r, y + r, |px, py| {
            let d = (px - x).hypot(py - y);
            (r - d, mix(body, if py < y { [255.0; 3] } else { [0.0; 3] }, 0.28 * ((py - y).abs() / r)))
        });
        let (s, c) = (turn * 2.4).sin_cos();
        self.lay(x - r, y - r, x + r, y + r, |px, py| {
            let (dx, dy) = (px - x, py - y);
            let (along, off) = (dx * s - dy * c, (dx * c + dy * s).abs());
            (if (r * 0.35..r * 0.9).contains(&along) { r * 0.08 - off + 0.5 } else { 0.0 }, [250.0; 3])
        });
    }

    /// A dark screen with a curve or bars in it.
    fn screen(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        self.block(x, y, w, h, 7.0, [9.0, 11.0, 16.0]);
        for k in 1..8 {
            self.block(x + w * k as f32 / 8.0, y + 4.0, 1.0, h - 8.0, 0.0, [30.0, 34.0, 44.0]);
        }
        let (p, bars) = (self.roll(60) as f32 / 10.0, self.roll(2) == 0);
        let top = move |t: f32| 0.55 - 0.22 * (t * 7.0 + p).sin() - 0.16 * (t * 17.0 + p * 2.0).sin();
        self.lay(x + 4.0, y + 4.0, x + w - 4.0, y + h - 4.0, |px, py| {
            let (t, v) = ((px - x) / w, (py - y) / h);
            if bars {
                let slot = (t * 24.0).floor() / 24.0;
                let gap = (t * 24.0).fract();
                return (if v > top(slot) && gap < 0.72 { 0.95 } else { 0.0 }, mix(c, [255.0; 3], (1.0 - v) * 0.3));
            }
            let d = (v - top(t)) * h;
            let line = (2.4 - d.abs()).clamp(0.0, 1.0);
            (line.max(if d > 0.0 { 0.42 * (1.0 - v) } else { 0.0 }), c)
        });
    }

    /// Lines where lettering would be.
    fn words(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        let mut at = x;
        while at < x + w {
            let n = 6.0 + self.roll(20) as f32;
            self.block(at, y, n.min(x + w - at), h, h * 0.3, c);
            at += n + h * 0.6;
        }
    }
}

/// The window of made-up plugin number `n`.
pub fn face(n: u32) -> RgbImage {
    let (w, h) = [(900, 560), (820, 420), (640, 640), (1000, 400), (560, 720), (760, 500)][n as usize % 6];
    let mut f = Face { img: RgbImage::new(w, h), dice: n.wrapping_mul(2_654_435_761) ^ 0x5bd1_e995 };
    (0..3).for_each(|_| {
        f.roll(2);
    });
    let (w, h) = (w as f32, h as f32);
    let tone = f.roll(100) as f32 / 100.0;
    let (lit, other) = (hue(tone, 0.85, 1.0), hue(tone + 0.42, 0.8, 1.0));
    // Its panel: nearly black, coloured, brushed metal, cream, or a gradient.
    let style = f.roll(6);
    let (top, foot, body, ink): (Color, Color, Color, Color) = match style {
        0 => ([34.0, 36.0, 44.0], [18.0, 19.0, 24.0], [62.0, 65.0, 76.0], [190.0, 196.0, 208.0]),
        1 => (hue(tone, 0.72, 0.42), hue(tone + 0.06, 0.8, 0.18), [236.0, 232.0, 222.0], [244.0, 240.0, 230.0]),
        2 => ([176.0, 180.0, 186.0], [122.0, 126.0, 134.0], [30.0, 31.0, 36.0], [28.0, 30.0, 36.0]),
        3 => ([236.0, 230.0, 214.0], [212.0, 204.0, 186.0], [52.0, 50.0, 52.0], [60.0, 54.0, 50.0]),
        4 => (hue(tone + 0.1, 0.8, 0.55), hue(tone + 0.3, 0.85, 0.22), [24.0, 22.0, 34.0], [250.0, 246.0, 255.0]),
        _ => ([14.0, 14.0, 18.0], [6.0, 6.0, 9.0], [28.0, 29.0, 36.0], [160.0, 166.0, 180.0]),
    };
    f.lay(0.0, 0.0, w, h, |x, y| {
        let grain = if style == 2 { 8.0 * ((y * 12.9 + (x * 0.01).floor()).sin() * 43_758.5).fract() } else { 0.0 };
        (1.0, mix(top, foot, y / h).map(|v| v + grain))
    });
    let head = h * 0.11;
    f.lay(0.0, 0.0, w, head, |_, _| (0.35, [0.0; 3]));
    f.words(18.0, head * 0.34, w * 0.24, head * 0.34, if style == 3 || style == 2 { [240.0; 3] } else { ink });
    f.words(w * 0.72, head * 0.4, w * 0.2, head * 0.22, lit);
    let (l, r, t, b) = (w * 0.04, w * 0.96, head + h * 0.05, h * 0.95);
    match f.roll(4) {
        // A large screen over a row of knobs.
        0 => {
            let mid = t + (b - t) * 0.58;
            f.screen(l, t, r - l, mid - t, lit);
            let count = 4 + f.roll(4);
            let r0 = ((b - mid) * 0.27).min((r - l) / count as f32 * 0.32);
            for i in 0..count {
                let x = l + (r - l) * (i as f32 + 0.5) / count as f32;
                let turn = f.roll(18) as f32 / 10.0 - 0.9;
                f.knob(x, mid + (b - mid) * 0.45, r0, body, if i % 3 == 0 { other } else { lit }, turn);
                f.words(x - r0 * 0.7, b - 8.0, r0 * 1.4, 6.0, ink);
            }
        }
        // One huge knob between smaller ones.
        1 => {
            let r0 = (b - t).min(r - l) * 0.27;
            f.knob(w / 2.0, (t + b) / 2.0, r0, body, lit, 0.35);
            for (i, x) in [0.14, 0.86, 0.14, 0.86].into_iter().enumerate() {
                let y = if i < 2 { 0.28 } else { 0.72 };
                f.knob(w * x, t + (b - t) * y, r0 * 0.34, body, other, i as f32 * 0.4 - 0.7);
            }
        }
        // Faders and a meter.
        2 => {
            let count = (w / 78.0) as u32;
            for i in 0..count {
                let x = l + (r - l) * (i as f32 + 0.5) / count as f32;
                f.block(x - 3.0, t, 6.0, b - t, 3.0, [8.0, 8.0, 11.0]);
                let at = 0.15 + f.roll(70) as f32 / 100.0;
                f.block(
                    x - 2.0,
                    t + (b - t) * at,
                    4.0,
                    (b - t) * (1.0 - at),
                    2.0,
                    if i % 4 == 0 { other } else { lit },
                );
                f.block(x - 17.0, t + (b - t) * at - 10.0, 34.0, 20.0, 4.0, body);
                f.block(x - 14.0, t + (b - t) * at - 1.0, 28.0, 2.0, 0.0, [250.0; 3]);
            }
        }
        // Rows of small knobs in fields.
        _ => {
            let (rows, cols) = (2 + f.roll(2), 3 + f.roll(3));
            for j in 0..rows {
                for i in 0..cols {
                    let (cw, ch) = ((r - l) / cols as f32, (b - t) / rows as f32);
                    let (x, y) = (l + cw * i as f32, t + ch * j as f32);
                    f.block(x + 4.0, y + 4.0, cw - 8.0, ch - 8.0, 8.0, mix(foot, [0.0; 3], 0.35));
                    if (i + j * 3) % 5 == 4 {
                        f.screen(x + 12.0, y + 12.0, cw - 24.0, ch - 24.0, other);
                        continue;
                    }
                    let turn = f.roll(18) as f32 / 10.0 - 0.9;
                    f.knob(x + cw / 2.0, y + ch * 0.46, cw.min(ch) * 0.24, body, lit, turn);
                    f.words(x + cw * 0.3, y + ch * 0.86, cw * 0.4, 5.0, ink);
                }
            }
        }
    }
    f.img
}

/// Keeps `face(n)` as the photo of plugin `id` in `path`.
pub fn photograph(dir: &Path, path: &str, id: &str, n: u32) {
    face(n).save(dir.join(photo_file(photo_key(path, id)))).unwrap();
}
