//! The picture of a device or a bus, in a window let into its panel: a
//! rendered one when there is one under its key, else a small scene built
//! from lit shapes.

use confluence_api::{DeviceKind, PosGroup};
use eframe::egui::{self, Color32, Painter, Pos2, Rect, TextureHandle, Vec2};

use crate::art;
use crate::gear::icons::{self, Icon};
use crate::gear::lit::{self, Batch, Cable, Material};
use crate::gear::paint;

/// The rendered picture for `key`, sharp at `width` points, if there is one.
pub(crate) fn picture(ctx: &egui::Context, key: &str, width: f32) -> Option<TextureHandle> {
    if width * ctx.pixels_per_point() < 200.0 {
        art::thumbnail(ctx, key)
    } else {
        art::texture(ctx, key)
    }
}

/// The picture key of what stands in a position.
pub fn key_of(group: PosGroup, kind: Option<DeviceKind>) -> &'static str {
    match (kind, group) {
        (Some(DeviceKind::AppCapture), _) | (_, PosGroup::App) => "device-app",
        (_, PosGroup::Asio) => "device-asio",
        (_, PosGroup::Vasio | PosGroup::Vaio) => "device-virtual",
        (_, PosGroup::WinIn) => "device-mic",
        (_, PosGroup::WinOut) => "device-speakers",
        _ => "device-net",
    }
}

/// The picture key of a slot by its device string (`asio:…`, `soundboard`).
pub fn key_of_slot(device: &str) -> &'static str {
    let kind = device.split(':').next().unwrap_or_default();
    match kind {
        "asio" => "device-asio",
        "soundboard" => "device-soundboard",
        k if k == confluence_api::BUS_DEVICE => "bus",
        "app" => "device-app",
        "wasapi-in" => "device-mic",
        "wasapi-out" | "wasapi-loop" => "device-speakers",
        k if k.starts_with("net") || k.starts_with("vban") => "device-net",
        _ => "device-virtual",
    }
}

/// The pictogram that stands for `key`.
pub fn icon_of(key: &str) -> Icon {
    match key {
        "device-asio" => Icon::Devices,
        "device-mic" => Icon::Mic,
        "device-speakers" => Icon::Speaker,
        "device-app" => Icon::App,
        "device-soundboard" => Icon::Pads,
        "device-net" => Icon::Net,
        "bus" => Icon::Bus,
        _ => Icon::Chip,
    }
}

/// Paints the picture for `key` in a glazed window over `r`, lit in `colour`
/// at `power` (0 off, 1 on).
pub fn window(p: &Painter, r: Rect, radius: f32, key: &str, colour: Color32, power: f32) {
    let ctx = p.ctx();
    let texture = picture(ctx, key, r.width());
    if !lit::on(ctx) {
        p.rect_filled(r, radius, paint::mix(Color32::from_rgb(12, 13, 17), colour, 0.16 * power));
        match texture {
            Some(t) => cover(p, r, radius, &t, power),
            None => {
                let side = r.height().min(r.width()) * 0.5;
                let at = Rect::from_center_size(r.center(), Vec2::splat(side));
                icons::draw(p, at, icon_of(key), paint::mix(Color32::from_gray(90), colour, 0.35 + 0.65 * power));
            }
        }
        return;
    }
    let mut b = Batch::new();
    let floor = paint::mix(Color32::from_rgb(8, 9, 13), colour, 0.08);
    b.recess(r.expand(2.5), radius + 2.5, 2.5, Material { rough: 0.35, ..Material::brushed(Color32::from_gray(46)) });
    b.glowing_recess(r, radius, 6.0, Material { rough: 0.5, ..Material::plastic(floor) }, colour, 0.035 * power);
    match texture {
        Some(t) => {
            b.paint(p);
            cover(p, r.shrink(1.0), radius, &t, power);
            b = Batch::new();
        }
        None => scene(&mut b, r, key, colour, power),
    }
    // Glass over it, its rim in the device's colour.
    b.pane(r, radius, Color32::BLACK, 0.06, colour, 0.15 + 0.55 * power, 0.0);
    b.paint(&p.with_clip_rect(p.clip_rect().intersect(r.expand(4.0))));
    lit::light(ctx, Pos2::new(r.center().x, r.top() + r.height() * 0.3), 30.0, colour, 0.30 * power, r.width() * 0.8);
}

/// `t` over `r`, cut to fill it.
pub(crate) fn cover(p: &Painter, r: Rect, radius: f32, t: &TextureHandle, power: f32) {
    let size = t.size_vec2();
    let k = (r.width() / size.x).max(r.height() / size.y);
    let part = r.size() / (size * k);
    let uv = move |q: Pos2| {
        let at = (q - r.min) / r.size();
        Pos2::new(0.5 + (at.x - 0.5) * part.x, 0.5 + (at.y - 0.5) * part.y)
    };
    let tint = paint::mix(Color32::from_gray(70), Color32::WHITE, power);
    paint::textured_rounded(p, r, radius, t.id(), uv, tint);
}

/// A few lit solids that say what `key` is.
fn scene(b: &mut Batch, r: Rect, key: &str, c: Color32, power: f32) {
    // 100 units tall, its middle at 0,0.
    let u = r.height() / 100.0;
    let mid = r.center();
    let at = |x: f32, y: f32| mid + Vec2::new(x, y) * u;
    let block = |x: f32, y: f32, w: f32, h: f32| Rect::from_center_size(at(x, y), Vec2::new(w, h) * u);
    let body = Material::coat(Color32::from_rgb(62, 65, 76));
    let dark = Material::coat(Color32::from_rgb(30, 31, 38));
    let steel = Material::chrome(Color32::from_rgb(150, 153, 164));
    let glow = |k: f32| 0.05 + k * power;
    let stand = |b: &mut Batch, r: Rect, radius: f32| {
        b.shadow(r, radius, 14.0 * u, Vec2::new(5.0, 9.0) * u, 0.8);
    };
    let lamp = |b: &mut Batch, r: Rect, radius: f32, k: f32| {
        b.lamp(r, radius, 2.0 * u, 2.0 * u, Material::plastic(paint::mix(c, Color32::BLACK, 0.35)), c, glow(k), 1.0);
    };
    match key {
        "device-speakers" => {
            for x in [-34.0, 34.0] {
                let cab = block(x, 0.0, 46.0, 78.0);
                stand(b, cab, 5.0 * u);
                b.slab(cab, 5.0 * u, 4.0 * u, 4.0 * u, body);
                b.recess(Rect::from_center_size(at(x, 13.0), Vec2::splat(37.0 * u)), 18.5 * u, 4.0 * u, dark);
                b.glow(block(x, 13.0, 30.0, 30.0), 15.0 * u, 7.0 * u, c, glow(0.55));
                b.dome(at(x, 13.0), 13.0 * u, Material { rough: 0.5, ..dark }, c, glow(0.10));
                b.recess(Rect::from_center_size(at(x, -23.0), Vec2::splat(18.0 * u)), 9.0 * u, 3.0 * u, dark);
                b.dome(at(x, -23.0), 5.5 * u, steel, c, glow(0.05));
            }
        }
        "device-mic" => {
            let foot = block(0.0, 40.0, 52.0, 8.0);
            stand(b, foot, 4.0 * u);
            b.slab(block(0.0, 26.0, 6.0, 28.0), 2.0 * u, 2.0 * u, 2.0 * u, steel);
            b.slab(foot, 4.0 * u, 3.0 * u, 3.0 * u, body);
            let head = block(0.0, -12.0, 38.0, 62.0);
            stand(b, head, 19.0 * u);
            b.glow(head, 19.0 * u, 13.0 * u, c, glow(0.32));
            b.slab(head, 19.0 * u, 14.0 * u, 12.0 * u, Material::grille(Color32::from_rgb(140, 143, 156)));
            b.slab(block(0.0, -4.0, 41.0, 8.0), 3.0 * u, 2.5 * u, 3.0 * u, steel);
            lamp(b, block(0.0, 9.0, 8.0, 4.0), 2.0 * u, 0.9);
        }
        "device-asio" => {
            let case = block(0.0, 2.0, 136.0, 56.0);
            stand(b, case, 6.0 * u);
            b.slab(case, 6.0 * u, 4.0 * u, 4.0 * u, Material::brushed(Color32::from_rgb(78, 81, 94)));
            for x in [-52.0, -26.0] {
                b.recess(Rect::from_center_size(at(x, 4.0), Vec2::splat(21.0 * u)), 10.5 * u, 4.0 * u, dark);
                b.dome(at(x, 4.0), 5.0 * u, steel, c, 0.0);
            }
            for (x, big) in [(6.0, 8.5), (28.0, 8.5), (53.0, 11.5)] {
                let k = big * u;
                b.shadow(
                    Rect::from_center_size(at(x, 4.0), Vec2::splat(k * 2.0)),
                    k,
                    5.0 * u,
                    Vec2::new(2.0, 4.0) * u,
                    0.8,
                );
                b.knob(
                    at(x, 4.0),
                    k,
                    -0.9 - x * 0.02,
                    Material::plastic(Color32::from_rgb(44, 46, 54)),
                    c,
                    glow(1.2),
                    0.7,
                );
            }
            for i in 0..5 {
                lamp(b, block(-58.0 + i as f32 * 8.0, -17.0, 5.0, 3.6), 1.5 * u, if i < 3 { 0.9 } else { 0.08 });
            }
        }
        "device-app" => {
            let pane = block(0.0, 0.0, 106.0, 72.0);
            stand(b, pane, 7.0 * u);
            b.slab(pane, 7.0 * u, 3.0 * u, 3.0 * u, body);
            b.recess(block(0.0, 7.0, 94.0, 48.0), 4.0 * u, 3.0 * u, dark);
            for (i, h) in [14.0, 26.0, 36.0, 20.0, 31.0, 12.0].into_iter().enumerate() {
                lamp(b, block(-33.0 + i as f32 * 13.2, 26.0 - h / 2.0, 7.0, h), 2.0 * u, 0.5);
            }
            for i in 0..3 {
                b.dome(at(-44.0 + i as f32 * 8.0, -26.5), 2.6 * u, steel, c, glow(if i == 0 { 0.8 } else { 0.0 }));
            }
        }
        "device-soundboard" => {
            let tray = block(0.0, 0.0, 124.0, 84.0);
            stand(b, tray, 8.0 * u);
            b.slab(tray, 8.0 * u, 4.0 * u, 4.0 * u, body);
            for i in 0..12 {
                let (x, y) = ((i % 4) as f32, (i / 4) as f32);
                let k = [0.8, 0.10, 0.4, 0.10, 0.10, 0.6, 0.10, 0.95, 0.35, 0.10, 0.7, 0.10][i];
                let pad = block(-42.0 + x * 28.0, -26.0 + y * 26.0, 23.0, 21.0);
                b.recess(pad.expand(1.5 * u), 4.0 * u, 2.0 * u, dark);
                lamp(b, pad, 3.5 * u, k);
            }
        }
        "device-net" => {
            let course = |a: Pos2, z: Pos2, sag: f32| -> Vec<(Pos2, Vec2)> {
                let n = 16;
                let on = |t: f32| a + (z - a) * t + Vec2::new(0.0, sag * u * (t * (1.0 - t) * 4.0));
                (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32;
                        let d = (on((t + 0.02).min(1.0)) - on((t - 0.02).max(0.0))).normalized();
                        (on(t), Vec2::new(-d.y, d.x))
                    })
                    .collect()
            };
            for (x, y) in [(-56.0, 12.0), (56.0, 12.0), (0.0, -20.0)] {
                let node = block(x, y, 42.0, 34.0);
                stand(b, node, 5.0 * u);
                b.slab(node, 5.0 * u, 3.0 * u, 3.0 * u, body);
                b.recess(block(x, y, 32.0, 23.0), 3.0 * u, 2.5 * u, dark);
                lamp(b, block(x, y, 24.0, 4.0), 2.0 * u, 0.7);
            }
            for (a, z, sag) in [
                ((-36.0, 18.0), (36.0, 18.0), 20.0),
                ((-46.0, -4.0), (-21.0, -20.0), -3.0),
                ((46.0, -4.0), (21.0, -20.0), -3.0),
            ] {
                let look = Cable {
                    color: paint::mix(c, Color32::BLACK, 0.3),
                    width: 5.0 * u,
                    glow: c,
                    level: 0.6 * power,
                    phase: 0.0,
                    wave: 40.0 * u,
                    selected: 0.0,
                    opacity: 1.0,
                    lift: 5.0 * u,
                };
                b.cable(&course(at(a.0, a.1), at(z.0, z.1), sag), &look);
            }
        }
        "bus" => {
            let case = block(0.0, 0.0, 128.0, 74.0);
            stand(b, case, 7.0 * u);
            b.slab(case, 7.0 * u, 4.0 * u, 4.0 * u, body);
            for (i, y) in [-4.0, 14.0, -12.0, 6.0].into_iter().enumerate() {
                let x = -42.0 + i as f32 * 28.0;
                b.glowing_recess(block(x, 0.0, 6.0, 56.0), 3.0 * u, 3.0 * u, dark, c, glow(0.35));
                let cap = block(x, y, 21.0, 11.0);
                b.shadow(cap, 2.0 * u, 5.0 * u, Vec2::new(2.0, 4.0) * u, 0.8);
                b.key(cap, 2.5 * u, 3.0 * u, 4.0 * u, steel, 0.3);
            }
        }
        _ => {
            // Sheets of light, one over the other: a device that is only software.
            for (i, y) in [26.0, 6.0, -14.0].into_iter().enumerate() {
                let sheet = block(-9.0 + i as f32 * 9.0, y, 92.0, 34.0);
                stand(b, sheet, 6.0 * u);
                let k = [0.10, 0.22, 0.5][i];
                b.lamp(
                    sheet,
                    6.0 * u,
                    2.5 * u,
                    2.5 * u,
                    Material::plastic(paint::mix(c, Color32::BLACK, 0.62)),
                    c,
                    glow(k),
                    1.0,
                );
            }
            for i in 0..4 {
                b.dome(at(-22.0 + i as f32 * 14.0 + 0.0, -14.0), 3.0 * u, steel, Color32::WHITE, glow(0.6));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_has_the_picture_of_its_kind() {
        assert_eq!(key_of(PosGroup::WinIn, Some(DeviceKind::WasapiCapture)), "device-mic");
        assert_eq!(key_of(PosGroup::VbanOut, None), "device-net");
        assert_eq!(key_of(PosGroup::App, None), "device-app");
        assert_eq!(key_of_slot("asio:GoXLR"), "device-asio");
        assert_eq!(key_of_slot(confluence_api::BUS_DEVICE), "bus");
        assert_eq!(key_of_slot("soundboard"), "device-soundboard");
    }
}
