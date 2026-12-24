//! The screens of the everyday effects: response curves, transfer curves,
//! level histories, LFOs and the tuner.

use std::f32::consts::TAU;

use confluence_builtin::curves;
use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Shape, Stroke, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::controls::Desk;
use super::glass::{along, amplitude, hz_at, hz_text, Glass, HISTORY, PRESENT_DB};
use super::travel;
use crate::gear::paint;
use crate::gear::skins::{GREEN, RED};

/// How fast the effect's own movement turns, in cycles a second.
pub fn lfo_rate(name: &str, v: &[f64]) -> f64 {
    let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
    match name {
        "chorus" | "phaser" | "tremolo" | "orbit-spatial" | "infinity-comb" => at(0),
        "choir-of-one" => at(4),
        "tesseract-delay" => 125.0 / at(0).max(1.0),
        "variable-tape" if at(5) < 0.5 => 0.4 * curves::tape_speed(v) as f64,
        "grain-constellation" => at(1),
        "matrix-mutator" => 1.0,
        _ => 0.0,
    }
}

// ---- Equalizer -------------------------------------------------------------

/// A band the screen lets you drag: its name, its frequency, gain and Q
/// parameters, and its place in the response.
struct Band {
    name: &'static str,
    freq: u32,
    gain: Option<u32>,
    q: Option<u32>,
}

const BANDS: [Band; 7] = [
    Band { name: "Low cut", freq: 0, gain: None, q: None },
    Band { name: "Low shelf", freq: 1, gain: Some(2), q: None },
    Band { name: "Bell 1", freq: 3, gain: Some(4), q: Some(5) },
    Band { name: "Bell 2", freq: 6, gain: Some(7), q: Some(8) },
    Band { name: "Bell 3", freq: 9, gain: Some(10), q: Some(11) },
    Band { name: "High shelf", freq: 12, gain: Some(13), q: None },
    Band { name: "High cut", freq: 14, gain: None, q: None },
];
/// The dB at the screen's top and bottom edges.
const EQ_RANGE: f32 = 21.0;

pub fn equalizer(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    let r = g.r;
    g.hz_scale(r);
    let y = |db: f32| r.center().y - r.height() / 2.0 * db / EQ_RANGE;
    for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        g.line(
            Pos2::new(r.left(), y(db)),
            Pos2::new(r.right(), y(db)),
            g.ink(if db == 0.0 { 0.28 } else { 0.08 }),
            1.0,
        );
        if db != 0.0 {
            g.small(Pos2::new(r.left() + 2.0, y(db)), Align2::LEFT_CENTER, &format!("{db:+.0}"), g.ink(0.42));
        }
    }
    let response = std::cell::OnceCell::new();
    let (v, rate) = (g.v, g.sample_rate);
    let get = || response.get_or_init(|| curves::equalizer(v, rate));
    const SLOTS: [&str; 7] = ["b0", "b1", "b2", "b3", "b4", "b5", "b6"];
    for (i, band) in BANDS.iter().enumerate() {
        let flat = band.gain.is_some_and(|id| g.at(id as usize).abs() < 0.05);
        if flat {
            continue;
        }
        let curve = g.curves.get(SLOTS[i], v, 96, |t| get().band_db(i, hz_at(t) as f64));
        g.fill(&g.plot(r, &curve, EQ_RANGE, -EQ_RANGE), y(0.0), g.accent, 0.13);
    }
    let curve = g.curves.get("sum", v, 220, |t| get().db(hz_at(t) as f64));
    let points = g.plot(r, &curve, EQ_RANGE, -EQ_RANGE);
    let heard = g.glow * paint::meter_frac(g.output);
    if heard > 0.0 {
        g.fill(&points, r.bottom(), g.accent, 0.30 * heard);
    }
    g.trace(points, g.accent, 2.0);

    // The handles, dragged over the curve.
    for band in &BANDS {
        let Some(f) = g.param(band.freq).cloned() else { continue };
        let gain = band.gain.and_then(|id| g.param(id)).cloned();
        let q = band.q.and_then(|id| g.param(id)).cloned();
        let off = f.text == "Off";
        let at = Pos2::new(
            (r.left() + r.width() * along(f.value as f32)).clamp(r.left() + 7.0, r.right() - 7.0),
            y(gain.as_ref().map_or(0.0, |p| p.value as f32)).clamp(r.top() + 7.0, r.bottom() - 7.0),
        );
        let resp = desk.grab(ui, Rect::from_center_size(at, Vec2::splat(20.0)), &f, "band");
        let resp = resp.on_hover_cursor(CursorIcon::Grab);
        let enabled = ui.is_enabled();
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, enabled, format!("{} handle", band.name)));
        if let (true, Some(to)) = (resp.dragged() && resp.drag_delta() != Vec2::ZERO, resp.interact_pointer_pos()) {
            let hz = hz_at(((to.x - r.left()) / r.width()).clamp(0.0, 1.0));
            desk.put(&f, travel::position(&f, hz as f64));
            if let Some(p) = &gain {
                let db = (r.center().y - to.y) / (r.height() / 2.0) * EQ_RANGE;
                desk.put(p, travel::position(p, db as f64));
            }
        }
        if resp.double_clicked() {
            desk.reset(gain.as_ref().unwrap_or(&f));
        }
        if let (true, Some(q)) = (resp.hovered(), &q) {
            // The wheel over a bell makes it narrower or wider.
            let wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta).y);
            if wheel != 0.0 {
                desk.put(q, travel::position(q, q.value) + wheel / 1_200.0);
            }
        }
        let hot = resp.hovered() || resp.dragged();
        let k = if off { 0.35 } else { 1.0 };
        g.p.circle_filled(at, 7.0, Color32::from_black_alpha(200));
        g.p.circle_stroke(at, if hot { 8.0 } else { 6.0 }, Stroke::new(1.6, g.dim(k)));
        g.p.circle_filled(at, 2.2, g.dim(k));
        if hot {
            let text = match &gain {
                Some(p) => format!("{}  {}  {}", band.name, hz_text(f.value as f32), p.text),
                None => format!("{}  {}", band.name, if off { "Off".into() } else { hz_text(f.value as f32) }),
            };
            let side = if at.x > r.center().x {
                (Align2::RIGHT_TOP, r.right() - 4.0)
            } else {
                (Align2::LEFT_TOP, r.left() + 22.0)
            };
            g.text(Pos2::new(side.1, r.top() + 2.0), side.0, &text, 16.0, g.accent);
        }
    }
}

// ---- Dynamics --------------------------------------------------------------

/// The level a compressor's curve starts at.
const DYN_FLOOR: f32 = -60.0;

pub fn compressor(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    let bars = 40.0;
    let r = Rect::from_min_max(g.r.min, Pos2::new(g.r.right() - bars, g.r.bottom()));
    let x = |db: f32| r.left() + r.width() * (1.0 - db / DYN_FLOOR);
    let y = |db: f32| r.top() + r.height() * db / DYN_FLOOR;
    for db in [-48.0, -36.0, -24.0, -12.0] {
        g.line(Pos2::new(x(db), r.top()), Pos2::new(x(db), r.bottom()), g.ink(0.09), 1.0);
        g.line(Pos2::new(r.left(), y(db)), Pos2::new(r.right(), y(db)), g.ink(0.09), 1.0);
        g.small(Pos2::new(x(db), r.bottom() - 1.0), Align2::CENTER_BOTTOM, &format!("{db:.0}"), g.ink(0.42));
    }
    g.dashed(r.left_bottom(), r.right_top(), g.ink(0.22));
    let v = g.v;
    let level = |t: f32| DYN_FLOOR * (1.0 - t);
    let bent = g.curves.get("bent", v, 120, |t| curves::compressor(v, level(t)));
    let whole = g.curves.get("whole", v, 120, |t| curves::compressor_out(v, level(t)));
    if g.at(5) > 0.05 || g.at(7) < 99.5 {
        // What comes out once the makeup gain and the mix are on it.
        g.p.add(Shape::line(g.plot(r, &whole, 0.0, DYN_FLOOR), Stroke::new(1.2, g.dim(0.45))));
    }
    let points = g.plot(r, &bent, 0.0, DYN_FLOOR);
    g.fill(&points, r.bottom(), g.accent, 0.10);
    g.trace(points, g.accent, 2.2);
    threshold(ui, g, desk, 0, x, r, false);

    let input = g.input.clamp(DYN_FLOOR, 0.0);
    let out = curves::compressor(v, input);
    if g.glow > 0.02 {
        let at = Pos2::new(x(input), y(out));
        g.line(Pos2::new(at.x, r.bottom()), at, g.dim(0.35 * g.glow), 1.0);
        g.line(Pos2::new(r.left(), at.y), at, g.dim(0.35 * g.glow), 1.0);
        g.spot(at, 4.0, Color32::WHITE, g.glow);
    }
    // How much is being taken off, hanging from the top.
    let cut = (input - out).max(0.0) * if g.input > DYN_FLOOR { 1.0 } else { 0.0 };
    let bar = Rect::from_min_max(
        Pos2::new(g.r.right() - 22.0, r.top() + 16.0),
        Pos2::new(g.r.right() - 10.0, r.bottom() - 16.0),
    );
    hanging(g, bar, cut / 24.0);
    g.small(Pos2::new(bar.center().x, r.top()), Align2::CENTER_TOP, "GR", g.ink(0.6));
    g.small(Pos2::new(bar.center().x, r.bottom()), Align2::CENTER_BOTTOM, &format!("{cut:.1}"), g.ink(0.8));
}

/// A segmented bar hanging down by `k` (0..1): gain taken off.
fn hanging(g: &Glass, bar: Rect, k: f32) {
    let n = (bar.height() / 6.0).floor().max(1.0);
    for i in 0..n as usize {
        let top = bar.top() + i as f32 * 6.0;
        let seg = Rect::from_min_size(Pos2::new(bar.left(), top), Vec2::new(bar.width(), 4.0));
        let on = (i as f32 + 0.5) / n < k;
        g.p.rect_filled(seg, CornerRadius::same(1), if on { g.accent } else { g.dim(0.12) });
    }
}

/// A level line that can be dragged: parameter `id`, placed by `to` (an x
/// for a transfer curve, a y for a history when `lying`).
fn threshold(ui: &mut Ui, g: &Glass, desk: &mut Desk, id: u32, to: impl Fn(f32) -> f32, r: Rect, lying: bool) {
    let Some(p) = g.param(id).cloned() else { return };
    let at = to(p.value as f32);
    let (a, b, grip, cursor) = if lying {
        let at = at.clamp(r.top(), r.bottom());
        (Pos2::new(r.left(), at), Pos2::new(r.right(), at), Vec2::new(0.0, 5.0), CursorIcon::ResizeVertical)
    } else {
        let at = at.clamp(r.left(), r.right());
        (Pos2::new(at, r.top()), Pos2::new(at, r.bottom()), Vec2::new(5.0, 0.0), CursorIcon::ResizeHorizontal)
    };
    let resp = desk.grab(ui, Rect::from_two_pos(a, b).expand2(grip), &p, "line").on_hover_cursor(cursor);
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, enabled, format!("{} line", p.name)));
    if let (true, Some(q)) = (resp.dragged() && resp.drag_delta() != Vec2::ZERO, resp.interact_pointer_pos()) {
        // The scale is straight, so two of its points give the level back.
        let (zero, ten) = (to(0.0), to(-10.0));
        let db = ((if lying { q.y } else { q.x }) - zero) / (ten - zero) * -10.0;
        desk.put(&p, travel::position(&p, db as f64));
    }
    if resp.double_clicked() {
        desk.reset(&p);
    }
    let hot = resp.hovered() || resp.dragged();
    g.dashed(a, b, g.dim(if hot { 1.0 } else { 0.6 }));
    let tab = if lying { b - Vec2::new(4.0, 0.0) } else { a + Vec2::new(0.0, 4.0) };
    g.p.circle_filled(tab, if hot { 5.0 } else { 3.5 }, g.accent);
}

/// Where the `i`th of the remembered moments stands across `r`: the newest
/// at the right edge.
fn moment_x(r: Rect, i: usize, n: usize) -> f32 {
    r.right() - (n - i) as f32 * r.width() / HISTORY as f32
}

/// The room for a level history to the right of its dB figures.
fn beside_figures(g: &Glass) -> Rect {
    Rect::from_min_max(g.r.min + Vec2::new(24.0, 0.0), g.r.max)
}

pub fn noise_gate(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    const FLOOR: f32 = -90.0;
    let r = beside_figures(g);
    let y = |db: f32| r.top() + r.height() * (db / FLOOR).clamp(0.0, 1.0);
    let (opens, closes) = curves::gate_levels(g.v);
    for db in [-20.0, -40.0, -60.0] {
        g.line(Pos2::new(r.left(), y(db)), Pos2::new(r.right(), y(db)), g.ink(0.08), 1.0);
        g.small(Pos2::new(r.left() - 6.0, y(db)), Align2::RIGHT_CENTER, &format!("{db:.0}"), g.ink(0.5));
    }
    // Between the two levels it stays as it was.
    let band = Rect::from_min_max(Pos2::new(r.left(), y(opens)), Pos2::new(r.right(), y(closes)));
    g.p.rect_filled(band, CornerRadius::ZERO, g.dim(0.10));
    g.dashed(band.left_bottom(), band.right_bottom(), g.dim(0.30));
    let mut open = false;
    let n = g.pulse.history.len();
    let w = r.width() / HISTORY as f32;
    for (i, (input, _)) in g.pulse.history.iter().enumerate() {
        open = *input >= opens || (open && *input >= closes);
        let x = moment_x(r, i, n);
        let bar = Rect::from_min_max(Pos2::new(x, y(*input)), Pos2::new(x + (w - 0.6).max(0.8), r.bottom()));
        g.p.rect_filled(bar, CornerRadius::ZERO, if open { g.dim(0.85) } else { g.ink(0.24) });
    }
    threshold(ui, g, desk, 0, y, r, true);
    let open = open && g.input >= closes;
    let (word, ink) = if open { ("OPEN", g.accent) } else { ("SHUT", g.ink(0.5)) };
    g.patch(r.right_top() + Vec2::new(-10.0, 2.0), Align2::RIGHT_TOP, word, 24.0, ink);
}

pub fn limiter(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    let (top, floor) = (12.0, -36.0);
    let r = beside_figures(g);
    let y = |db: f32| r.top() + r.height() * ((top - db) / (top - floor)).clamp(0.0, 1.0);
    for db in [0.0, -12.0, -24.0] {
        g.line(Pos2::new(r.left(), y(db)), Pos2::new(r.right(), y(db)), g.ink(if db == 0.0 { 0.2 } else { 0.08 }), 1.0);
        g.small(Pos2::new(r.left() - 6.0, y(db)), Align2::RIGHT_CENTER, &format!("{db:.0}"), g.ink(0.5));
    }
    let (drive, ceiling) = (g.at(0), g.at(1));
    let n = g.pulse.history.len();
    let w = (r.width() / HISTORY as f32 - 0.6).max(0.8);
    for (i, (input, _)) in g.pulse.history.iter().enumerate() {
        let x = moment_x(r, i, n);
        let kept = curves::limiter(g.v, *input);
        g.p.rect_filled(
            Rect::from_min_max(Pos2::new(x, y(kept)), Pos2::new(x + w, r.bottom())),
            CornerRadius::ZERO,
            g.dim(0.55),
        );
        if input + drive > ceiling {
            // What the limiter takes off stands above the ceiling.
            let over = Rect::from_min_max(Pos2::new(x, y(input + drive)), Pos2::new(x + w, y(ceiling)));
            g.p.rect_filled(over, CornerRadius::ZERO, Color32::from_rgb(0xff, 0xe0, 0xb0));
        }
    }
    threshold(ui, g, desk, 1, y, r, true);
    let cut = (g.input + drive - ceiling).max(0.0) * if g.input > PRESENT_DB { 1.0 } else { 0.0 };
    let text = if cut > 0.05 { format!("-{cut:.1} dB") } else { "0.0 dB".into() };
    let ink = if cut > 0.05 { g.accent } else { g.ink(0.5) };
    let r = g.text(r.right_top() + Vec2::new(-4.0, 0.0), Align2::RIGHT_TOP, &text, 16.0, ink);
    g.small(r.left_center() - Vec2::new(6.0, 0.0), Align2::RIGHT_CENTER, "GR", g.ink(0.6));
}

// ---- Shaping ---------------------------------------------------------------

/// A shaping curve over `r` (in across, out up, both -1..1), and where the
/// signal is on it: `reach` is how far each way it goes.
pub fn shape_curve(g: &mut Glass, r: Rect, slot: &'static str, f: impl Fn(f32) -> f32, reach: f32) {
    let c = r.center();
    let at = |x: f32, y: f32| {
        Pos2::new(
            c.x + x * r.width() / 2.0,
            c.y - (y * r.height() / 2.0 / 1.08).clamp(-r.height() / 2.0, r.height() / 2.0),
        )
    };
    g.line(Pos2::new(r.left(), c.y), Pos2::new(r.right(), c.y), g.ink(0.18), 1.0);
    g.line(Pos2::new(c.x, r.top()), Pos2::new(c.x, r.bottom()), g.ink(0.18), 1.0);
    g.dashed(at(-1.0, -1.0), at(1.0, 1.0), g.ink(0.16));
    let v = g.v;
    let curve = g.curves.get(slot, v, 161, |t| f(t * 2.0 - 1.0));
    let points: Vec<Pos2> = curve.iter().enumerate().map(|(i, y)| at(i as f32 / 80.0 - 1.0, *y)).collect();
    let reach = reach.clamp(0.0, 1.0);
    // The part the signal is using is lit; the rest waits.
    let used = |i: usize| (i as f32 / 80.0 - 1.0).abs() <= reach;
    g.p.add(Shape::line(points.clone(), Stroke::new(1.6, g.dim(0.5))));
    if g.glow > 0.02 {
        let lit: Vec<Pos2> = points.iter().enumerate().filter(|(i, _)| used(*i)).map(|(_, q)| *q).collect();
        let ends = lit.first().copied().zip(lit.last().copied());
        g.trace(lit, g.dim(0.4 + 0.6 * g.glow), 2.4);
        if let Some((a, b)) = ends {
            g.spot(a, 3.0, Color32::WHITE, g.glow);
            g.spot(b, 3.0, Color32::WHITE, g.glow);
        }
    } else {
        g.trace(points, g.accent, 2.0);
    }
}

/// How far a signal of the input's level swings, and what a still screen
/// shows instead when there is none.
pub fn swing(g: &Glass) -> f32 {
    if g.glow > 0.02 {
        amplitude(g.input).clamp(0.0, 1.0)
    } else {
        0.5
    }
}

pub fn drive(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let side = g.r.height().min(g.r.width() * 0.46);
    let left = Rect::from_min_size(g.r.min, Vec2::new(side, g.r.height()));
    let a = swing(g);
    shape_curve(g, left, "shape", |x| curves::drive(v, x), a);
    // One cycle of a tone at the level going in, before and after.
    let r = Rect::from_min_max(Pos2::new(left.right() + 14.0, g.r.top()), g.r.max);
    g.line(Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y), g.ink(0.18), 1.0);
    let wave = |f: &dyn Fn(f32) -> f32| -> Vec<Pos2> {
        (0..=96)
            .map(|i| {
                let t = i as f32 / 96.0;
                let y = f(a * (TAU * t * 1.5).sin()).clamp(-1.05, 1.05);
                Pos2::new(r.left() + r.width() * t, r.center().y - y * r.height() / 2.16)
            })
            .collect()
    };
    g.p.add(Shape::line(wave(&|x| x), Stroke::new(1.0, g.ink(0.35))));
    let driven = wave(&|x| curves::drive(v, x));
    g.fill(&driven, r.center().y, g.accent, 0.12 + 0.18 * g.glow);
    g.trace(driven, g.dim(0.55 + 0.45 * g.glow), 2.0);
    let name = g.param(0).map(|p| p.text.clone()).unwrap_or_default();
    g.small(r.right_top(), Align2::RIGHT_TOP, &name.to_uppercase(), g.ink(0.7));
}

pub fn amp(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let r = g.r;
    let gap = 16.0;
    // The valves take a fifth, the shape its square, the tone the rest.
    let glass_w = (r.width() * 0.2).clamp(54.0, 130.0);
    let shape_w = (r.height() * 1.15).min((r.width() - glass_w - 2.0 * gap) * 0.42);
    let heat = 0.18 + 0.82 * g.glow * paint::meter_frac(g.input) * (0.35 + 0.65 * g.at(1) / 100.0);
    let n = if glass_w > 100.0 { 3 } else { 2 };
    for i in 0..n {
        let w = glass_w / n as f32;
        valve(g, Rect::from_min_size(r.min + Vec2::new(i as f32 * w, 0.0), Vec2::new(w, r.height())), heat);
    }
    let shape = Rect::from_min_size(Pos2::new(r.left() + glass_w + gap, r.top()), Vec2::new(shape_w, r.height()));
    let a = swing(g);
    shape_curve(g, shape, "shape", |x| curves::amp(v, x), a);
    g.small(shape.left_top(), Align2::LEFT_TOP, "GAIN", g.ink(0.6));
    let tone = Rect::from_min_max(Pos2::new(shape.right() + gap, r.top()), r.max);
    g.hz_scale(tone);
    let rate = g.sample_rate;
    let response = std::cell::OnceCell::new();
    let curve =
        g.curves.get("tone", v, 160, |t| response.get_or_init(|| curves::amp_tone(v, rate)).db(hz_at(t) as f64));
    // The curve hangs from its own loudest point: only its shape matters.
    let loudest = curve.iter().copied().fold(f32::MIN, f32::max);
    let curve: Vec<f32> = curve.iter().map(|db| db - loudest).collect();
    let points = g.plot(tone, &curve, 3.0, -39.0);
    g.fill(&points, tone.bottom(), g.accent, 0.10 + 0.25 * g.glow * paint::meter_frac(g.output));
    g.trace(points, g.accent, 2.0);
    g.small(tone.left_top(), Align2::LEFT_TOP, "TONE", g.ink(0.6));
}

/// A valve: its glass, and its heater glowing at `heat` (0..1).
fn valve(g: &Glass, r: Rect, heat: f32) {
    let w = (r.width() - 10.0).min(34.0);
    let h = (r.height() - 6.0).min(w * 3.0);
    let r = Rect::from_center_size(r.center(), Vec2::new(w, h));
    let ember = Color32::from_rgb(0xff, 0x7a, 0x2a);
    for (grow, a) in [(8.0, 0.05), (4.0, 0.08), (0.0, 0.10)] {
        g.p.rect_filled(r.expand(grow), CornerRadius::same((w / 2.0 + grow) as u8), paint::alpha(ember, a * heat));
    }
    let glass = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - 10.0));
    let round = CornerRadius { nw: (w / 2.0) as u8, ne: (w / 2.0) as u8, sw: 5, se: 5 };
    g.p.rect_stroke(glass, round, Stroke::new(1.2, g.ink(0.45)), eframe::egui::StrokeKind::Inside);
    let plate =
        Rect::from_center_size(glass.center() + Vec2::new(0.0, 3.0), Vec2::new(w * 0.46, glass.height() * 0.48));
    g.p.rect_filled(plate, CornerRadius::same(2), g.ink(0.16));
    for k in [-0.12, 0.12] {
        let x = plate.center().x + w * k;
        let (a, b) = (Pos2::new(x, plate.top() + 3.0), Pos2::new(x, plate.bottom() - 2.0));
        g.line(a, b, paint::alpha(ember, 0.25 * heat), 7.0);
        g.line(a, b, paint::alpha(paint::mix(ember, Color32::from_rgb(0xff, 0xe0, 0x9a), heat), 0.3 + 0.7 * heat), 2.0);
    }
    let base = Rect::from_min_max(Pos2::new(r.left() + 2.0, r.bottom() - 10.0), Pos2::new(r.right() - 2.0, r.bottom()));
    g.p.rect_filled(base, CornerRadius::same(2), g.ink(0.30));
    let shine =
        [Pos2::new(glass.left() + 4.5, glass.top() + w * 0.5), Pos2::new(glass.left() + 4.5, glass.bottom() - 8.0)];
    g.p.line_segment(shine, Stroke::new(1.4, Color32::from_white_alpha(60)));
}

// ---- Movement --------------------------------------------------------------

pub fn chorus(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let r = Rect::from_min_max(g.r.min + Vec2::new(30.0, 6.0), g.r.max - Vec2::new(6.0, 4.0));
    let voices = (g.at(3).round() as usize).clamp(1, 4);
    // The scale reaches just past the longest delay the sweep can touch.
    let far = (0..32).map(|i| curves::chorus_delay_ms(v, 0, 0, i as f32 / 32.0)).fold(1.0, f32::max) * 1.12;
    let y = |ms: f32| r.top() + r.height() * (ms / far).clamp(0.0, 1.0);
    g.line(Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top()), g.ink(0.4), 1.5);
    g.small(Pos2::new(r.left() - 5.0, r.top()), Align2::RIGHT_CENTER, "DRY", g.ink(0.6));
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().find(|s| far / s < 5.0).unwrap_or(20.0);
    let mut ms = step;
    while ms < far {
        g.line(Pos2::new(r.left(), y(ms)), Pos2::new(r.right(), y(ms)), g.ink(0.08), 1.0);
        g.small(Pos2::new(r.left() - 5.0, y(ms)), Align2::RIGHT_CENTER, &format!("{ms:.0}"), g.ink(0.45));
        ms += step;
    }
    let now = g.pulse.turns.fract() as f32;
    for channel in [1, 0] {
        for k in 0..voices {
            // One turn of the LFO across the screen, on the left channel
            // bright and on the right one behind it.
            let path = |t: f32| Pos2::new(r.left() + r.width() * t, y(curves::chorus_delay_ms(v, k, channel, t)));
            let points: Vec<Pos2> = (0..=64).map(|i| path(i as f32 / 64.0)).collect();
            if channel == 0 {
                g.trace(points, g.dim(0.75), 1.6);
            } else {
                g.p.add(Shape::line(points, Stroke::new(1.0, g.dim(0.22))));
            }
            let k = if channel == 0 { g.glow } else { 0.3 * g.glow };
            g.spot(path(now), if channel == 0 { 3.6 } else { 2.4 }, Color32::WHITE, k);
        }
    }
    g.line(
        Pos2::new(r.left() + r.width() * now, r.top()),
        Pos2::new(r.left() + r.width() * now, r.bottom()),
        g.dim(0.3 * g.glow),
        1.0,
    );
}

pub fn phaser(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    g.hz_scale(r);
    let (top, bottom) = (18.0, -30.0);
    let zero = r.top() + r.height() * top / (top - bottom);
    g.line(Pos2::new(r.left(), zero), Pos2::new(r.right(), zero), g.ink(0.22), 1.0);
    // Where the sweep goes, and where it is.
    let x = |hz: f32| r.left() + r.width() * along(hz).clamp(0.0, 1.0);
    let reach = Rect::from_min_max(
        Pos2::new(x(curves::phaser_hz(v, 0, 0.75)), r.top()),
        Pos2::new(x(curves::phaser_hz(v, 0, 0.25)), r.top() + 4.0),
    );
    g.p.rect_filled(reach, CornerRadius::same(2), g.dim(0.25));
    // The phase in steps finer than a point, so a still screen keeps its curve.
    let phase = (g.pulse.turns.fract() * 512.0).round() / 512.0;
    let rate = g.sample_rate as f64;
    for (slot, channel) in [("right", 1), ("left", 0)] {
        let sweep = curves::phaser_hz(v, channel, phase as f32);
        let mut key = v.to_vec();
        key.push(phase);
        let curve = g.curves.get(slot, &key, 200, |t| curves::phaser_db(v, sweep, hz_at(t) as f64, rate));
        let points = g.plot(r, &curve, top, bottom);
        if channel == 0 {
            g.fill(&points, r.bottom(), g.accent, 0.10 + 0.22 * g.glow * paint::meter_frac(g.output));
            g.trace(points, g.accent, 2.0);
            g.spot(Pos2::new(x(sweep), r.top() + 2.0), 3.0, Color32::WHITE, g.glow);
        } else {
            g.p.add(Shape::line(points, Stroke::new(1.0, g.dim(0.28))));
        }
    }
}

pub fn tremolo(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let lamps = 46.0;
    let r = Rect::from_min_max(g.r.min + Vec2::new(4.0, 8.0), g.r.max - Vec2::new(lamps, 8.0));
    let y = |gain: f32| r.bottom() - r.height() * gain;
    for k in [0.0, 0.5, 1.0] {
        g.line(Pos2::new(r.left(), y(k)), Pos2::new(r.right(), y(k)), g.ink(0.12), 1.0);
    }
    let harmonic = g.at(2).round() == 3.0;
    let points = |channel: usize, high: bool| -> Vec<Pos2> {
        (0..=160)
            .map(|i| {
                let t = i as f32 / 160.0;
                let (low, up) = curves::tremolo_gain(v, channel, t * 2.0);
                Pos2::new(r.left() + r.width() * t, y(if high { up } else { low }))
            })
            .collect()
    };
    g.p.add(Shape::line(points(1, false), Stroke::new(1.0, g.dim(0.28))));
    let first = points(0, false);
    g.fill(&first, r.bottom(), g.accent, 0.16 + 0.14 * g.glow);
    g.trace(first, g.accent, 2.0);
    if harmonic {
        g.p.add(Shape::line(points(0, true), Stroke::new(1.5, Color32::from_rgb(0xff, 0x9d, 0x7a))));
    }
    let now = g.pulse.turns.fract() as f32;
    let x = r.left() + r.width() * now / 2.0;
    g.spot(Pos2::new(x, y(curves::tremolo_gain(v, 0, now).0)), 4.0, Color32::WHITE, g.glow);
    for (channel, name) in [(0, "L"), (1, "R")] {
        let at = Pos2::new(g.r.right() - lamps / 2.0 + 2.0, r.top() + r.height() * (0.25 + 0.5 * channel as f32));
        let gain = curves::tremolo_gain(v, channel, now).0;
        g.p.circle_stroke(at, 11.0, Stroke::new(1.0, g.ink(0.3)));
        g.spot(at, 8.0, g.accent, gain * (0.25 + 0.75 * g.glow));
        g.p.text(
            at,
            Align2::CENTER_CENTER,
            name,
            paint::font(g.p.ctx(), "label-bold", 10.0),
            Color32::from_black_alpha(200),
        );
    }
}

// ---- Tuner -----------------------------------------------------------------

/// Within this many cents a note is in tune.
const IN_TUNE: f32 = 3.0;

pub fn tuner(ui: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let r = g.r;
    let note = g.param(2).map(|p| p.text.clone()).unwrap_or_default();
    let heard = g.at(2) >= 0.5;
    let cents = g.at(3);
    let tuned = heard && cents.abs() <= IN_TUNE;
    let ink = if !heard {
        g.ink(0.4)
    } else if tuned {
        GREEN
    } else {
        paint::mix(Color32::from_rgb(0xff, 0xd1, 0x5a), RED, (cents.abs() / 50.0).clamp(0.0, 1.0))
    };
    let said = if heard { format!("Note {note}, {cents:+.0} cents") } else { "No note".to_string() };
    let resp = ui.interact(r, ui.id().with("tuner-screen"), eframe::egui::Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &said));

    // The dial: an arc whose pivot is below the screen.
    let half = 34f32.to_radians();
    let radius = ((r.width() * 0.46) / half.sin()).min(r.height() * 1.9);
    let pivot = Pos2::new(r.center().x, r.top() + 10.0 + radius);
    let on_arc = |c: f32, rr: f32| {
        let a = c / 50.0 * half;
        pivot + Vec2::new(a.sin(), -a.cos()) * rr
    };
    for c in (-50..=50).step_by(5) {
        let major = c % 25 == 0;
        let near = c == 0;
        let long = if major { 12.0 } else { 6.0 };
        let color = if near { GREEN } else { g.ink(if major { 0.7 } else { 0.35 }) };
        g.line(on_arc(c as f32, radius), on_arc(c as f32, radius - long), color, if major { 2.0 } else { 1.0 });
        if major && !near {
            g.small(on_arc(c as f32, radius - 22.0), Align2::CENTER_CENTER, &format!("{c:+}"), g.ink(0.5));
        }
    }
    let arc: Vec<Pos2> = (-20..=20).map(|i| on_arc(i as f32 / 20.0 * IN_TUNE, radius)).collect();
    g.p.add(Shape::line(arc, Stroke::new(3.0, paint::alpha(GREEN, if tuned { 1.0 } else { 0.35 }))));
    let y = r.bottom() - 34.0;
    if heard {
        g.trace(vec![on_arc(cents, radius - 2.0), on_arc(cents, radius - r.height() * 0.42)], ink, 2.4);
        g.text(Pos2::new(r.center().x, y), Align2::CENTER_CENTER, &note, 48.0, ink);
        let side = Pos2::new(r.right() - 6.0, r.bottom() - 4.0);
        g.text(side, Align2::RIGHT_BOTTOM, &format!("{cents:+.0} ct"), 16.0, ink);
    } else {
        g.text(Pos2::new(r.center().x, y), Align2::CENTER_CENTER, "--", 48.0, ink);
    }
    let reference = format!("A = {:.1} Hz", g.at(1));
    g.small(r.left_bottom() + Vec2::new(4.0, -4.0), Align2::LEFT_BOTTOM, &reference, g.ink(0.6));
    // Which way to turn the peg.
    let arrow = |dir: f32, lit: bool| {
        let c = Pos2::new(r.center().x + dir * (r.width() * 0.22).min(90.0), y);
        let k = if lit { 1.0 } else { 0.16 };
        let tip = c - Vec2::new(dir * 8.0, 0.0);
        let back = c + Vec2::new(dir * 5.0, 0.0);
        let points = vec![tip, back - Vec2::new(0.0, 8.0), back + Vec2::new(0.0, 8.0)];
        g.p.add(Shape::convex_polygon(points, paint::alpha(if lit { ink } else { g.accent }, k), Stroke::NONE));
    };
    arrow(-1.0, heard && cents < -IN_TUNE);
    arrow(1.0, heard && cents > IN_TUNE);
}
