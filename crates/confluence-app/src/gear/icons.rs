//! Small pictograms drawn in lines, in whatever ink they are given: the rail's
//! tabs, the keys on the devices, the sections of a panel.

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Matrix,
    Rack,
    Devices,
    Flow,
    Stage,
    Pairing,
    Settings,
    Tools,
    Inspector,
    Power,
    Dots,
    Swap,
    Search,
    Speaker,
    Mic,
    App,
    Pads,
    Net,
    Bus,
    Midi,
    Fader,
    Clock,
    Palette,
    Meter,
    Tag,
    Motion,
    Key,
    Chip,
    Light,
    Shield,
    Warning,
    Info,
    Play,
    Close,
    Undo,
    Bin,
}

impl Icon {
    pub const ALL: [Icon; 36] = [
        Icon::Matrix,
        Icon::Rack,
        Icon::Devices,
        Icon::Flow,
        Icon::Stage,
        Icon::Pairing,
        Icon::Settings,
        Icon::Tools,
        Icon::Inspector,
        Icon::Power,
        Icon::Dots,
        Icon::Swap,
        Icon::Search,
        Icon::Speaker,
        Icon::Mic,
        Icon::App,
        Icon::Pads,
        Icon::Net,
        Icon::Bus,
        Icon::Midi,
        Icon::Fader,
        Icon::Clock,
        Icon::Palette,
        Icon::Meter,
        Icon::Tag,
        Icon::Motion,
        Icon::Key,
        Icon::Chip,
        Icon::Light,
        Icon::Shield,
        Icon::Warning,
        Icon::Info,
        Icon::Play,
        Icon::Close,
        Icon::Undo,
        Icon::Bin,
    ];
}

/// A square to draw in, its sides 0..1.
struct Pen<'a> {
    p: &'a Painter,
    r: Rect,
    ink: Color32,
    w: f32,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.r.min + Vec2::new(x * self.r.width(), y * self.r.height())
    }
    fn stroke(&self) -> Stroke {
        Stroke::new(self.w, self.ink)
    }
    fn line(&self, pts: &[(f32, f32)]) {
        self.p.add(Shape::line(pts.iter().map(|(x, y)| self.at(*x, *y)).collect(), self.stroke()));
    }
    fn dot(&self, x: f32, y: f32, r: f32) {
        self.p.circle_filled(self.at(x, y), r * self.r.width(), self.ink);
    }
    fn ring(&self, x: f32, y: f32, r: f32) {
        self.p.circle_stroke(self.at(x, y), r * self.r.width(), self.stroke());
    }
    fn frame(&self, x0: f32, y0: f32, x1: f32, y1: f32, radius: u8) {
        let r = Rect::from_min_max(self.at(x0, y0), self.at(x1, y1));
        self.p.rect_stroke(r, CornerRadius::same(radius), self.stroke(), StrokeKind::Middle);
    }
    fn fill(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.p.rect_filled(Rect::from_min_max(self.at(x0, y0), self.at(x1, y1)), CornerRadius::same(1), self.ink);
    }
    /// Part of a circle, in degrees clockwise from along x.
    fn arc(&self, x: f32, y: f32, r: f32, from: f32, to: f32) {
        let pts = (0..=14).map(|i| {
            let a = (from + (to - from) * i as f32 / 14.0).to_radians();
            self.at(x + r * a.cos(), y + r * a.sin())
        });
        self.p.add(Shape::line(pts.collect(), self.stroke()));
    }
}

/// Draws `icon` in the square `r` in `ink`.
pub fn draw(p: &Painter, r: Rect, icon: Icon, ink: Color32) {
    let k = Pen { p, r, ink, w: (r.width() * 0.105).clamp(1.2, 4.0) };
    match icon {
        Icon::Matrix => {
            for (i, x) in [0.18, 0.5, 0.82].into_iter().enumerate() {
                for (j, y) in [0.18, 0.5, 0.82].into_iter().enumerate() {
                    if (i + j) % 2 == 0 {
                        k.fill(x - 0.13, y - 0.13, x + 0.13, y + 0.13);
                    } else {
                        k.dot(x, y, 0.06);
                    }
                }
            }
        }
        Icon::Rack => {
            for y in [0.12, 0.42, 0.72] {
                k.frame(0.06, y, 0.94, y + 0.2, 1);
                k.dot(0.24, y + 0.1, 0.045);
            }
        }
        Icon::Devices => {
            k.frame(0.06, 0.24, 0.94, 0.76, 2);
            k.ring(0.3, 0.5, 0.11);
            k.line(&[(0.56, 0.4), (0.8, 0.4)]);
            k.line(&[(0.56, 0.6), (0.8, 0.6)]);
        }
        Icon::Flow => {
            for (a, b) in [(0.15, 0.5), (0.85, 0.5)] {
                let pts: Vec<(f32, f32)> = (0..=12)
                    .map(|i| {
                        let t = i as f32 / 12.0;
                        (0.08 + 0.84 * t, a + (b - a) * (t * t * (3.0 - 2.0 * t)))
                    })
                    .collect();
                k.line(&pts);
            }
            k.dot(0.92, 0.5, 0.1);
        }
        Icon::Stage => {
            k.line(&[(0.5, 0.1), (0.12, 0.84), (0.88, 0.84), (0.5, 0.1)]);
            k.line(&[(0.36, 0.56), (0.64, 0.56)]);
        }
        Icon::Pairing => {
            k.arc(0.36, 0.5, 0.24, 60.0, 300.0);
            k.arc(0.64, 0.5, 0.24, -120.0, 120.0);
            k.line(&[(0.36, 0.5), (0.64, 0.5)]);
        }
        Icon::Settings => {
            k.ring(0.5, 0.5, 0.2);
            for i in 0..8 {
                let a = (i as f32 * 45.0).to_radians();
                k.line(&[(0.5 + 0.31 * a.cos(), 0.5 + 0.31 * a.sin()), (0.5 + 0.44 * a.cos(), 0.5 + 0.44 * a.sin())]);
            }
        }
        Icon::Tools => {
            k.line(&[(0.16, 0.84), (0.6, 0.4)]);
            k.arc(0.7, 0.3, 0.2, 0.0, 270.0);
        }
        Icon::Inspector => {
            k.frame(0.08, 0.16, 0.92, 0.84, 2);
            k.line(&[(0.62, 0.16), (0.62, 0.84)]);
        }
        Icon::Power => {
            k.arc(0.5, 0.54, 0.36, -52.0, 232.0);
            k.line(&[(0.5, 0.08), (0.5, 0.48)]);
        }
        Icon::Dots => [0.2, 0.5, 0.8].into_iter().for_each(|x| k.dot(x, 0.5, 0.09)),
        Icon::Swap => {
            k.line(&[(0.1, 0.34), (0.9, 0.34), (0.7, 0.14)]);
            k.line(&[(0.9, 0.66), (0.1, 0.66), (0.3, 0.86)]);
        }
        Icon::Search => {
            k.ring(0.42, 0.42, 0.28);
            k.line(&[(0.63, 0.63), (0.9, 0.9)]);
        }
        Icon::Speaker => {
            k.line(&[(0.08, 0.38), (0.26, 0.38), (0.48, 0.16), (0.48, 0.84), (0.26, 0.62), (0.08, 0.62), (0.08, 0.38)]);
            k.arc(0.5, 0.5, 0.2, -50.0, 50.0);
            k.arc(0.5, 0.5, 0.38, -50.0, 50.0);
        }
        Icon::Mic => {
            k.frame(0.36, 0.06, 0.64, 0.56, 3);
            k.arc(0.5, 0.46, 0.28, 0.0, 180.0);
            k.line(&[(0.5, 0.74), (0.5, 0.92)]);
            k.line(&[(0.32, 0.92), (0.68, 0.92)]);
        }
        Icon::App => {
            k.frame(0.08, 0.14, 0.92, 0.86, 2);
            k.line(&[(0.08, 0.34), (0.92, 0.34)]);
            k.dot(0.2, 0.245, 0.045);
        }
        Icon::Pads => {
            for x in [0.12, 0.42, 0.72] {
                for y in [0.12, 0.42, 0.72] {
                    k.fill(x, y, x + 0.18, y + 0.18);
                }
            }
        }
        Icon::Net => {
            k.ring(0.5, 0.5, 0.4);
            k.line(&[(0.1, 0.5), (0.9, 0.5)]);
            k.arc(0.24, 0.5, 0.48, -56.0, 56.0);
            k.arc(0.76, 0.5, 0.48, 124.0, 236.0);
        }
        Icon::Bus => {
            for (y, x) in [(0.2, 0.36), (0.5, 0.66), (0.8, 0.44)] {
                k.line(&[(0.08, y), (0.92, y)]);
                k.dot(x, y, 0.1);
            }
        }
        Icon::Midi => {
            k.ring(0.5, 0.5, 0.42);
            for a in [180.0f32, 225.0, 270.0, 315.0, 360.0] {
                let a = a.to_radians();
                k.dot(0.5 + 0.25 * a.cos(), 0.56 - 0.25 * a.sin().abs(), 0.05);
            }
        }
        Icon::Fader => {
            k.line(&[(0.5, 0.06), (0.5, 0.94)]);
            k.fill(0.2, 0.34, 0.8, 0.56);
        }
        Icon::Clock => {
            k.ring(0.5, 0.5, 0.4);
            k.line(&[(0.5, 0.24), (0.5, 0.52), (0.7, 0.62)]);
        }
        Icon::Palette => {
            k.ring(0.5, 0.5, 0.4);
            for (x, y) in [(0.34, 0.4), (0.52, 0.3), (0.68, 0.44), (0.62, 0.66)] {
                k.dot(x, y, 0.07);
            }
        }
        Icon::Meter => {
            for (x, top) in [(0.14, 0.5), (0.36, 0.22), (0.58, 0.36), (0.8, 0.62)] {
                k.fill(x - 0.06, top, x + 0.08, 0.9);
            }
        }
        Icon::Tag => {
            k.line(&[(0.1, 0.24), (0.62, 0.24), (0.92, 0.5), (0.62, 0.76), (0.1, 0.76), (0.1, 0.24)]);
            k.dot(0.64, 0.5, 0.07);
        }
        Icon::Motion => {
            k.arc(0.5, 0.86, 0.6, 205.0, 335.0);
            k.dot(0.5, 0.3, 0.11);
        }
        Icon::Key => {
            k.frame(0.1, 0.16, 0.9, 0.84, 3);
            k.line(&[(0.3, 0.62), (0.7, 0.62)]);
        }
        Icon::Chip => {
            k.frame(0.24, 0.24, 0.76, 0.76, 1);
            for t in [0.36, 0.64] {
                k.line(&[(t, 0.06), (t, 0.24)]);
                k.line(&[(t, 0.76), (t, 0.94)]);
                k.line(&[(0.06, t), (0.24, t)]);
                k.line(&[(0.76, t), (0.94, t)]);
            }
        }
        Icon::Light => {
            k.ring(0.5, 0.42, 0.26);
            k.line(&[(0.38, 0.8), (0.62, 0.8)]);
            k.line(&[(0.42, 0.94), (0.58, 0.94)]);
        }
        Icon::Shield => {
            k.line(&[(0.5, 0.06), (0.88, 0.2), (0.84, 0.6), (0.5, 0.94), (0.16, 0.6), (0.12, 0.2), (0.5, 0.06)]);
            k.line(&[(0.34, 0.48), (0.46, 0.62), (0.68, 0.36)]);
        }
        Icon::Warning => {
            k.line(&[(0.5, 0.1), (0.94, 0.88), (0.06, 0.88), (0.5, 0.1)]);
            k.line(&[(0.5, 0.38), (0.5, 0.62)]);
            k.dot(0.5, 0.75, 0.05);
        }
        Icon::Info => {
            k.ring(0.5, 0.5, 0.42);
            k.line(&[(0.5, 0.46), (0.5, 0.74)]);
            k.dot(0.5, 0.3, 0.06);
        }
        Icon::Play => {
            let pts = [(0.24, 0.1), (0.88, 0.5), (0.24, 0.9)].map(|(x, y)| k.at(x, y));
            p.add(Shape::convex_polygon(pts.to_vec(), ink, Stroke::NONE));
        }
        Icon::Close => {
            k.line(&[(0.18, 0.18), (0.82, 0.82)]);
            k.line(&[(0.82, 0.18), (0.18, 0.82)]);
        }
        Icon::Undo => {
            k.arc(0.52, 0.56, 0.34, -140.0, 120.0);
            k.line(&[(0.22, 0.08), (0.24, 0.36), (0.52, 0.34)]);
        }
        Icon::Bin => {
            k.line(&[(0.12, 0.24), (0.88, 0.24)]);
            k.line(&[(0.37, 0.22), (0.37, 0.09), (0.63, 0.09), (0.63, 0.22)]);
            k.line(&[(0.21, 0.27), (0.27, 0.91), (0.73, 0.91), (0.79, 0.27)]);
            k.line(&[(0.42, 0.42), (0.43, 0.75)]);
            k.line(&[(0.58, 0.42), (0.57, 0.75)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn every_icon_draws_and_keeps_to_its_square() {
        let ctx = egui::Context::default();
        let r = Rect::from_min_size(Pos2::new(40.0, 40.0), Vec2::splat(16.0));
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0));
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        for icon in Icon::ALL {
            let mut out = ctx.run_ui(input.clone(), |ui| draw(ui.painter(), r, icon, Color32::RED));
            out.textures_delta.clear();
            let red: Vec<Rect> = out.shapes.iter().map(|s| s.shape.visual_bounding_rect()).collect();
            let all = red.iter().fold(Rect::NOTHING, |a, b| a.union(*b));
            assert!(all.is_positive(), "{icon:?} draws something");
            assert!(r.expand(2.5).contains_rect(all), "{icon:?} spills: {all:?}");
        }
    }
}
