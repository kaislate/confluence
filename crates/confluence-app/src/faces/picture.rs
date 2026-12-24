//! The picture every effect is known by: which one it is, and drawing it on
//! glass that can be leaned toward the pointer.

use confluence_builtin::EffectInfo;
use eframe::egui::ecolor::Hsva;
use eframe::egui::{
    self, Align2, Color32, Id, Mesh, Painter, Pos2, Rect, Shape, Stroke, TextureHandle, TextureId, Vec2,
};

use crate::art;
use crate::gear::paint::{self, alpha, mix};
use crate::library::{kind_by_name, kind_of, Kind};
use crate::photos;

/// The ground every picture was made on.
pub const NIGHT: Color32 = Color32::from_rgb(0x0b, 0x0c, 0x11);

/// How many pictures are decoded in one frame at most.
const A_FRAME: u32 = 2;

/// An effect's picture. A plugin has its photo; until there is one, a picture
/// of its kind in its maker's colour, under its own letters.
#[derive(Clone, Debug, PartialEq)]
pub struct Portrait {
    pub art: &'static str,
    pub accent: Color32,
    pub letters: Option<String>,
    /// What a plugin's photo is found by.
    pub photo: Option<u128>,
}

impl Portrait {
    pub fn effect(e: &EffectInfo) -> Portrait {
        let accent = super::plan::plan(e.name).map_or(Color32::WHITE, |p| p.accent);
        Portrait { art: art::effect_key(e.name).unwrap_or("plugin"), accent, letters: None, photo: None }
    }

    /// The picture `art` in `accent`.
    pub fn plain(art: &'static str, accent: Color32) -> Portrait {
        Portrait { art, accent, letters: None, photo: None }
    }

    pub fn plugin(path: &str, id: &str, name: &str, maker: &str) -> Portrait {
        let key = confluence_api::photo_key(path, id);
        Portrait {
            art: stand_in(kind_by_name(name), path, key),
            accent: maker_color(maker),
            letters: Some(monogram(name)),
            photo: Some(key),
        }
    }

    /// As the plugin library shows it, in its own colour for the maker.
    pub fn listed(one: &confluence_api::LibraryPlugin, accent: Color32) -> Portrait {
        let letters = Some(monogram(&one.name));
        let key = photos::key_of(one);
        Portrait { art: stand_in(kind_of(one), &one.path, key), accent, letters, photo: Some(key) }
    }

    /// What multiplies the picture.
    fn tint(&self) -> Color32 {
        if self.letters.is_some() {
            // Its own colours, with a breath of the maker's.
            mix(Color32::WHITE, self.accent, 0.18)
        } else {
            Color32::WHITE
        }
    }
}

/// The picture of its kind; one that says only the format when that is all
/// there is to say.
fn stand_in(kind: Kind, path: &str, key: u128) -> &'static str {
    let path = path.to_ascii_lowercase();
    match kind {
        Kind::Other if key.is_multiple_of(3) && path.ends_with(".clap") => "plugin-clap",
        Kind::Other if key.is_multiple_of(3) && path.contains(".vst3") => "plugin-vst3",
        kind => kind.art_of(key),
    }
}

/// A maker's own colour, the same every time.
pub fn maker_color(maker: &str) -> Color32 {
    if maker.trim().is_empty() {
        return Color32::from_rgb(0x9c, 0xa4, 0xb4);
    }
    let h = maker.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let h = (h ^ (h >> 15)).wrapping_mul(0x85eb_ca6b);
    let hue = (h >> 8) as f32 / (1u32 << 24) as f32;
    // Blue looks darker than the rest: it gets less of its own colour.
    let blue = 1.0 - ((hue - 0.67).abs() * 5.0).min(1.0);
    Hsva::new(hue, 0.80 - 0.18 * blue, 1.0, 1.0).into()
}

/// One or two letters for a name.
pub fn monogram(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let first = |w: &str| w.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => {
            // `FabFilter` is FF.
            let upper = one.chars().skip(1).find(|c| c.is_uppercase());
            let second = upper.filter(|_| one.chars().any(char::is_lowercase));
            format!("{}{}", first(one), second.map(String::from).unwrap_or_default())
        }
        [a, b, ..] => format!("{}{}", first(a), first(b)),
    }
}

/// The picture `key` for something `wide` points across; `None` while it waits
/// its turn to be decoded (another frame is asked for).
pub fn load(ctx: &egui::Context, key: &str, wide: f32, grey: bool) -> Option<TextureId> {
    let small = wide * ctx.pixels_per_point() <= 170.0;
    let get = |ctx: &egui::Context| match (grey, small) {
        (true, _) => colourless(ctx, key, small),
        (_, true) => art::thumbnail(ctx, key),
        _ => art::texture(ctx, key),
    };
    let had = Id::new(("picture-had", key, small, grey));
    if ctx.data(|d| d.get_temp::<bool>(had)).is_some() {
        return get(ctx).map(|t| t.id());
    }
    let (frame, count) = (ctx.cumulative_frame_nr(), Id::new("pictures-this-frame"));
    let (at, n) = ctx.data(|d| d.get_temp::<(u64, u32)>(count)).unwrap_or((frame, 0));
    let n = if at == frame { n } else { 0 };
    if n >= A_FRAME {
        ctx.request_repaint();
        return None;
    }
    ctx.data_mut(|d| {
        d.insert_temp(count, (frame, n + 1));
        d.insert_temp(had, true);
    });
    get(ctx).map(|t| t.id())
}

/// The picture without its colours, to be tinted in a maker's.
fn colourless(ctx: &egui::Context, key: &str, small: bool) -> Option<TextureHandle> {
    let id = Id::new(("picture-grey", key, small));
    if let Some(known) = ctx.data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return known;
    }
    let read = art::bytes(key).and_then(|b| image::load_from_memory_with_format(b, image::ImageFormat::WebP).ok());
    let made = read.map(|img| {
        let mut img = img.into_rgba8();
        if small {
            let [w, h] = art::THUMBNAIL;
            img = image::imageops::resize(&img, w as u32, h as u32, image::imageops::FilterType::Lanczos3);
        }
        for px in img.pixels_mut() {
            // The brightest part stands for all three: neon stays bright.
            let [r, g, b, _] = px.0;
            let v = f32::from(r.max(g).max(b)) / 255.0;
            let v = (v.powf(1.15) * 1.12 * 255.0).min(255.0) as u8;
            (px.0[0], px.0[1], px.0[2]) = (v, v, v);
        }
        let size = [img.width() as usize, img.height() as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        ctx.load_texture(format!("art-grey/{key}/{small}"), image, egui::TextureOptions::LINEAR)
    });
    ctx.data_mut(|d| d.insert_temp(id, made.clone()));
    made
}

/// How a pane stands in space: turned about its centre and seen from the front.
#[derive(Clone, Copy, Debug)]
pub struct Lean {
    pub centre: Pos2,
    /// Turned about the upright and the level axis, in radians: positive
    /// brings the right and the lower edge nearer.
    pub turn: Vec2,
    pub grow: f32,
}

impl Lean {
    pub fn flat(r: Rect) -> Lean {
        Lean { centre: r.center(), turn: Vec2::ZERO, grow: 1.0 }
    }

    /// `r` leaning to `at` by `k` (0..1), as if the pointer pressed on it.
    pub fn toward(r: Rect, at: Option<Pos2>, k: f32) -> Lean {
        let d = at.map_or(Vec2::ZERO, |p| (p - r.center()) / (r.size() / 2.0).max(Vec2::splat(1.0)));
        let turn = -Vec2::new(d.x.clamp(-1.0, 1.0), d.y.clamp(-1.0, 1.0)) * 0.16 * k;
        Lean { centre: r.center(), turn, grow: 1.0 + 0.045 * k }
    }

    /// Where the point `q`, standing `up` points off the pane, is seen.
    pub fn at(&self, q: Pos2, up: f32) -> Pos2 {
        let d = (q - self.centre) * self.grow;
        let ((sx, cx), (sy, cy)) = (self.turn.x.sin_cos(), self.turn.y.sin_cos());
        let z = d.x * sx + d.y * sy + up;
        let p = Vec2::new(d.x * cx - up * sx, d.y * cy - up * sy);
        self.centre + p * (760.0 / (760.0 - z.min(400.0)))
    }
}

/// The outline of `r` with corners of `radius`, clockwise, with enough points
/// along its sides to bend.
fn outline(r: Rect, radius: f32) -> Vec<(Pos2, Vec2)> {
    let radius = radius.min(r.width() / 2.0).min(r.height() / 2.0).max(0.0);
    let inner = r.shrink(radius);
    let mut out = Vec::with_capacity(40);
    let corners =
        [(inner.left_top(), 0.5), (inner.right_top(), 0.75), (inner.right_bottom(), 0.0), (inner.left_bottom(), 0.25)];
    for (i, (c, from)) in corners.into_iter().enumerate() {
        for k in 0..=5 {
            let n = Vec2::angled(std::f32::consts::TAU * (from + 0.25 * k as f32 / 5.0));
            out.push((c + n * radius, n));
        }
        let next = corners[(i + 1) % 4].0;
        let n = Vec2::angled(std::f32::consts::TAU * (from + 0.25));
        for k in 1..4 {
            out.push((c + (next - c) * (k as f32 / 4.0) + n * radius, n));
        }
    }
    out
}

/// A leaning rounded pane: `shade` gives each point its colour, `uv` its place
/// in `texture`. Its edge is feathered.
pub fn pane(
    p: &Painter,
    r: Rect,
    radius: f32,
    lean: &Lean,
    texture: Option<(TextureId, &dyn Fn(Pos2) -> Pos2)>,
    shade: impl Fn(Pos2) -> Color32,
) {
    const RINGS: [f32; 5] = [0.25, 0.5, 0.72, 0.9, 1.0];
    let edge = outline(r, radius);
    let n = edge.len() as u32;
    let mut m = texture.map_or_else(Mesh::default, |(t, _)| Mesh::with_texture(t));
    let vertex = |q: Pos2, out: Vec2, k: f32| egui::epaint::Vertex {
        pos: lean.at(q, 0.0) + out,
        uv: texture.map_or(egui::epaint::WHITE_UV, |(_, uv)| uv(q)),
        color: if k > 0.0 { shade(q) } else { Color32::TRANSPARENT },
    };
    m.vertices.reserve(edge.len() * (RINGS.len() + 1) + 1);
    let c = r.center();
    m.vertices.push(vertex(c, Vec2::ZERO, 1.0));
    let soft = 0.5 / p.ctx().pixels_per_point();
    for t in RINGS {
        let last = t == 1.0;
        m.vertices.extend(
            edge.iter().map(|(q, out)| vertex(c + (*q - c) * t, if last { -*out * soft } else { Vec2::ZERO }, 1.0)),
        );
    }
    m.vertices.extend(edge.iter().map(|(q, out)| vertex(*q, *out * soft, 0.0)));
    for i in 0..n {
        let j = (i + 1) % n;
        m.add_triangle(0, 1 + i, 1 + j);
        for ring in 0..RINGS.len() as u32 {
            let (a, b) = (1 + ring * n, 1 + (ring + 1) * n);
            m.add_triangle(a + i, a + j, b + i);
            m.add_triangle(a + j, b + j, b + i);
        }
    }
    p.add(Shape::mesh(m));
}

/// The rim of a leaning pane.
pub fn rim(p: &Painter, r: Rect, radius: f32, lean: &Lean, stroke: Stroke) {
    let edge = outline(r, radius).into_iter().map(|(q, _)| lean.at(q, 0.0)).collect();
    p.add(Shape::closed_line(edge, stroke));
}

/// How a picture is lit.
#[derive(Clone, Copy, Debug)]
pub struct Light {
    /// 0 dark, 1 as it was made, above 1 brighter.
    pub power: f32,
    pub fade: f32,
    /// How much of the pane's foot is kept dark for lettering, 0..1.
    pub foot: f32,
    /// How near the picture is: 1 fills the pane, less leaves room at its foot.
    pub zoom: f32,
    /// A photo is shown to its edges, over its own colours, not cropped.
    pub whole: bool,
}

impl Light {
    pub const FULL: Light = Light { power: 1.0, fade: 1.0, foot: 0.0, zoom: 1.0, whole: false };
}

/// The picture on a dark pane over `r`.
pub fn paint(p: &Painter, r: Rect, radius: f32, lean: &Lean, who: &Portrait, l: Light) {
    let ground = mix(NIGHT, who.accent, 0.05 * l.power.min(1.0));
    pane(p, r, radius, lean, None, |_| alpha(ground, l.fade));
    let photo = who.photo.and_then(|key| {
        let area = r.size() * Vec2::new(1.0, l.zoom) * lean.grow * p.ctx().pixels_per_point();
        Some((key, photos::get(p.ctx(), key, area)?))
    });
    let covered = photo.map_or(0.0, |(_, s)| s.k);
    if covered < 1.0 {
        let art = who.photo.and_then(|key| photos::kind(p.ctx(), key)).filter(|k| *k != Kind::Other);
        let who = Portrait { art: art.map_or(who.art, |k| k.art_of(who.photo.unwrap_or(0))), ..who.clone() };
        // Its letters go before the photo is all there.
        stand(p, r, radius, lean, &who, l, (1.0 - covered * 2.0).max(0.0));
    }
    if let Some((key, shown)) = photo {
        let l = Light { fade: l.fade * covered, ..l };
        hang(p, r, radius, lean, who.accent, key, shown, l);
    }
}

/// How far the photo slides behind the glass, of its size.
const SLIDE: f32 = 0.10;
/// A crop that leaves less than this of a photo shows it whole instead.
const CROP: f32 = 0.52;

/// A plugin's photo in the pane `r`.
#[allow(clippy::too_many_arguments)]
fn hang(p: &Painter, r: Rect, radius: f32, lean: &Lean, accent: Color32, key: u128, shown: photos::Shown, l: Light) {
    // Only lettering at its foot takes room from it.
    let zoom = if l.foot > 0.0 { l.zoom } else { 1.0 };
    let area = Rect::from_min_size(r.min, r.size() * Vec2::new(1.0, zoom));
    let k = l.power.clamp(0.0, 1.0);
    // A dark one is lit from behind, and nothing is brighter than it was.
    let lit = |k: f32, dim: f32| Color32::from_gray((255.0 * (0.14 + 0.86 * k) * dim).min(255.0) as u8);
    let (fit, fill) = {
        let k = area.size() / shown.size;
        (k.min_elem(), k.max_elem())
    };
    let whole = l.whole || (fit / fill < CROP && area.width() >= 90.0);
    let foot = |q: Pos2| {
        let y = (q.y - r.top()) / r.height();
        let under = if zoom < 1.0 { ((area.bottom() - q.y) / (area.height() * 0.22)).clamp(0.0, 1.0) } else { 1.0 };
        under * (1.0 - l.foot * ((y - 0.45) / 0.45).clamp(0.0, 1.0))
    };
    if !whole {
        let size = shown.size * fill * (1.0 + SLIDE);
        // More of its head than of its foot: that is where the name is.
        let spare = size - area.size();
        let seen = Rect::from_min_size(area.min - spare * Vec2::new(0.5, 0.38), size);
        let slide = lean.turn * -0.5 * SLIDE;
        let uv = |q: Pos2| (((q - seen.min) / seen.size()) + slide).to_pos2();
        let tint = lit(k, shown.dim);
        pane(p, r, radius, lean, Some((shown.texture, &uv)), |q| {
            let d = (q - area.center()) / (area.size() * 0.5);
            let edge = (d.x.abs().max(d.y.abs()) - 0.55).max(0.0) / 0.45;
            alpha(mix(tint, NIGHT, 0.42 * edge * edge), l.fade * foot(q))
        });
        return;
    }
    // Its own colours, deep and soft, fill what it leaves free.
    if let Some(b) = photos::blurred(p.ctx(), key) {
        let size = b.size * (r.size() / b.size).max_elem() * 1.25;
        let seen = Rect::from_center_size(r.center(), size);
        let slide = lean.turn * 0.3;
        let uv = |q: Pos2| (((q - seen.min) / seen.size()) + slide).to_pos2();
        let tint = mix(mix(lit(k, b.dim), accent, 0.25), Color32::BLACK, 0.52);
        pane(p, r, radius, lean, Some((b.texture, &uv)), |q| {
            let d = (q - r.center()) / (r.size() * 0.5);
            let edge = (d.x * d.x + d.y * d.y).min(2.0) / 2.0;
            alpha(mix(tint, NIGHT, 0.75 * edge), l.fade * foot(q))
        });
    }
    let gap = (area.width().min(area.height()) * 0.055).clamp(2.0, 22.0);
    let room = area.shrink(gap);
    let size = shown.size * (room.size() / shown.size).min_elem();
    let seen = Rect::from_center_size(room.center(), size);
    let corner = (radius * 0.45).min(size.min_elem() * 0.08);
    for k in 1..=4 {
        let out = gap * 0.28 * k as f32;
        let under = seen.expand(out).translate(Vec2::new(out * 0.2, out * 0.45)).intersect(r);
        pane(p, under, corner + out, lean, None, |_| alpha(Color32::BLACK, 0.20 * l.fade));
    }
    let uv = |q: Pos2| ((q - seen.min) / seen.size()).to_pos2();
    let tint = lit(k, 0.5 + 0.5 * shown.dim);
    pane(p, seen, corner, lean, Some((shown.texture, &uv)), |_| alpha(tint, l.fade));
    rim(p, seen, corner, lean, Stroke::new(1.0, alpha(mix(accent, Color32::WHITE, 0.2), 0.55 * l.fade * k)));
}

/// The picture that stands for it: a built-in's own, or a plugin's kind in its
/// maker's colour under its letters (`letters` strong).
fn stand(p: &Painter, r: Rect, radius: f32, lean: &Lean, who: &Portrait, l: Light, letters: f32) {
    // The picture covers the width, or the part of the height it may have.
    let h = (r.height() * l.zoom).max(r.width() / 1.6);
    let seen = Rect::from_min_size(Pos2::new(r.center().x - h * 0.8, r.top()), Vec2::new(h * 1.6, h));
    let seen = seen.translate(Vec2::new(0.0, (r.height() * l.zoom - h) / 2.0));
    // The picture lies behind the glass: it slides against the lean.
    let slide = lean.turn * -0.22;
    let k = l.power.clamp(0.0, 1.0);
    if let Some(t) = load(p.ctx(), who.art, h * 1.6, false) {
        let tint = mix(mix(Color32::from_gray(0x2a), who.tint(), k), Color32::WHITE, (l.power - 1.0).clamp(0.0, 0.4));
        let uv = |q: Pos2| {
            let u = (q - seen.min) / seen.size() + slide;
            Pos2::new(0.5 + (u.x - 0.5) * 0.94, 0.5 + (u.y - 0.5) * 0.94)
        };
        let shade = |q: Pos2| {
            // It ends softly where the pane goes on below it.
            let under = ((seen.bottom() - q.y) / (seen.height() * 0.22)).clamp(0.0, 1.0);
            let y = (q.y - r.top()) / r.height();
            let foot = 1.0 - l.foot * ((y - 0.45) / 0.45).clamp(0.0, 1.0);
            alpha(tint, l.fade * under * foot)
        };
        pane(p, r, radius, lean, Some((t, &uv)), shade);
    }
    if let Some(text) = who.letters.as_ref().filter(|_| letters > 0.0) {
        // A small plate in the corner: the picture is what is looked at.
        let size = (r.height() * l.zoom * 0.13).min(r.width() * 0.10).min(18.0).round();
        if size < 8.0 {
            return;
        }
        let fade = l.fade * letters;
        let f = paint::font(p.ctx(), "label-bold", size);
        let plate = Vec2::new(size * (0.9 + 0.62 * text.chars().count() as f32), size * 1.5);
        let gap = size * 0.55;
        let c = Pos2::new(r.right() - gap - plate.x / 2.0, r.top() + gap + plate.y / 2.0);
        let on = Rect::from_center_size(c, plate);
        pane(p, on, size * 0.35, lean, None, |_| alpha(mix(NIGHT, who.accent, 0.16), 0.82 * fade));
        rim(p, on, size * 0.35, lean, Stroke::new(1.0, alpha(who.accent, 0.7 * fade)));
        let c = lean.at(c, 0.0);
        let ink = mix(who.accent, Color32::WHITE, 0.60);
        p.text(c, Align2::CENTER_CENTER, text, f, alpha(ink, fade * (0.35 + 0.65 * k)));
    }
}

/// The light a leaning pane throws back: a bright patch under the pointer and
/// a band across its top.
pub fn glint(p: &Painter, r: Rect, radius: f32, lean: &Lean, at: Option<Pos2>, k: f32) {
    if k <= 0.01 {
        return;
    }
    let at = at.unwrap_or(r.left_top());
    let reach = r.width().max(r.height()) * 0.75;
    let slide = lean.turn.x * 2.2;
    pane(p, r, radius, lean, None, |q| {
        let d = ((q - at).length() / reach).min(1.0);
        let spot = (1.0 - d) * (1.0 - d) * 0.26;
        let (x, y) = ((q.x - r.left()) / r.width(), (q.y - r.top()) / r.height());
        let band = (1.0 - ((x + y * 0.5 - 0.35 + slide) / 0.22).abs()).max(0.0) * 0.10 * (1.0 - y * 0.6);
        let w = ((spot + band) * k * 255.0).clamp(0.0, 255.0) as u8;
        // No alpha: light is added.
        Color32::from_rgba_premultiplied(w, w, w, 0)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_known_by_its_letters_and_its_makers_colour() {
        assert_eq!(["Pro Q", "ValhallaRoom", "surge", "", "3-Band EQ"].map(monogram), ["PQ", "VR", "S", "?", "3B"]);
        assert_eq!(maker_color("Fern"), maker_color("FERN"));
        assert_ne!(maker_color("Fern"), maker_color("Quartz"));
        let path = "C:/x/Y.vst3/Contents/x86_64-win/Y.vst3";
        let p = Portrait::plugin(path, "ID", "Y", "Z");
        assert_eq!((p.art, Portrait::plugin("a.clap", "", "", "").art), ("plugin-vst3", "plugin-clap"));
        let room = Portrait::plugin(path, "ID", "Big Room", "Z").art;
        assert!(Kind::Reverb.arts().contains(&room), "a picture of its kind: {room}");
        assert_eq!(p.photo, Some(confluence_api::photo_key(path, "ID")));
        for e in confluence_builtin::effects() {
            assert_eq!(Portrait::effect(e).art, e.name);
        }
    }

    #[test]
    fn a_pane_leans_toward_the_pointer_and_lies_flat_without_it() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        let flat = Lean::flat(r);
        for q in [r.min, r.max, r.center()] {
            assert!((flat.at(q, 0.0) - q).length() < 1e-3);
        }
        let l = Lean { grow: 1.0, ..Lean::toward(r, Some(Pos2::new(200.0, 50.0)), 1.0) };
        let side = |x: f32| (l.at(Pos2::new(x, 100.0), 0.0) - l.at(Pos2::new(x, 0.0), 0.0)).length();
        assert!(side(200.0) < side(0.0), "the side under the pointer goes back");
    }

    #[test]
    fn a_pane_is_closed_and_stays_near_its_rect() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        assert!(outline(r, 12.0).iter().all(|(q, _)| r.expand(0.01).contains(*q)));
        assert!(outline(r, 500.0).iter().all(|(q, _)| r.expand(0.01).contains(*q)), "a radius too large");
    }
}
