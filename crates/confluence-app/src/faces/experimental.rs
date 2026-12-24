//! The screens of the experimental effects. Each shows the one idea the
//! effect is built on: the prism's three rays, the membrane's surface, the
//! tesseract's four taps, the matrix's lanes.

use std::f32::consts::TAU;

use confluence_builtin::curves;
use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, Mesh, Pos2, Rect, Shape, Stroke, Ui, Vec2, WidgetInfo, WidgetType,
};

use super::controls::Desk;
use super::everyday::swing;
use super::glass::{along, hz_at, hz_text, Glass};
use super::travel;
use crate::gear::paint;

/// Colder than any accent: what is frozen.
const ICE: Color32 = Color32::from_rgb(0xc8, 0xf4, 0xff);
/// The opposite of an accent: what is turned over.
const FLIPPED: Color32 = Color32::from_rgb(0xff, 0x7a, 0x6b);

/// A steady pseudo-random number (-1..1) for the `n`th thing.
fn scatter(n: u64, salt: u64) -> f32 {
    let mut x = (n.wrapping_add(1)).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ salt.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 29;
    (x >> 40) as f32 / (1u64 << 23) as f32 - 1.0
}

/// How loud the unit is, 0..1, for things that brighten with it.
fn loud(g: &Glass) -> f32 {
    g.glow * paint::meter_frac(g.output.max(g.input))
}

// ---- Prism shifter ---------------------------------------------------------

pub fn prism(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let colours = [Color32::from_rgb(0xff, 0x6b, 0x7d), g.accent, Color32::from_rgb(0x7c, 0xb8, 0xff)];
    let glass = Pos2::new(r.left() + r.width() * 0.32, r.center().y);
    let size = (r.height() * 0.36).min(r.width() * 0.17);
    let right = r.right() - 58.0;
    // Two octaves either way fill the height.
    let y = |st: f32| r.center().y - st / 24.0 * (r.height() / 2.0 - 8.0);
    for st in [-24.0, -12.0, 0.0, 12.0, 24.0] {
        g.line(
            Pos2::new(glass.x + size, y(st)),
            Pos2::new(right, y(st)),
            g.ink(if st == 0.0 { 0.18 } else { 0.08 }),
            1.0,
        );
    }
    let heat = 0.45 + 0.55 * loud(g);
    let entry = glass + Vec2::new(-size * 0.42, size * 0.1);
    g.trace(vec![Pos2::new(r.left(), r.center().y + size * 0.55), entry], paint::alpha(Color32::WHITE, heat), 2.2);
    let harmony = g.at(5) / 100.0;
    let latched = g.at(7) >= 0.5;
    for (band, colour) in colours.into_iter().enumerate() {
        let shift = g.at(band);
        let leave = glass + Vec2::new(size * 0.40, (1.0 - band as f32) * size * 0.30);
        let bend = Pos2::new(glass.x + size * 1.7, y(shift));
        let end = Pos2::new(right, y(shift));
        // Inside the glass the light is already split.
        g.line(entry, leave, paint::alpha(colour, 0.35 * heat), 1.2);
        for chord in curves::prism_chord(v) {
            // The chord's own rays, as loud as Harmony makes them.
            let k = harmony * if latched { 1.0 } else { 0.6 };
            if k > 0.02 {
                let to = y((shift + *chord as f32).clamp(-24.0, 24.0));
                g.dashed(bend, Pos2::new(right, to), paint::alpha(colour, 0.7 * k));
            }
        }
        g.trace(vec![leave, bend, end], paint::alpha(colour, heat), 2.2);
    }
    // The figures keep apart when the rays run together.
    let mut order: Vec<usize> = (0..3).collect();
    order.sort_by(|a, b| g.at(*b).total_cmp(&g.at(*a)).then(b.cmp(a)));
    let mut rows = order.iter().map(|b| y(g.at(*b))).collect::<Vec<_>>();
    for i in 1..3 {
        rows[i] = rows[i].max(rows[i - 1] + 15.0);
    }
    let over = (rows[2] - (r.bottom() - 7.0)).max(0.0);
    for (i, (band, row)) in order.iter().zip(rows).enumerate() {
        let row = (row - over).max(r.top() + 7.0 + 15.0 * i as f32);
        let name = ["LO", "MID", "HI"][*band];
        g.small(Pos2::new(right + 5.0, row), Align2::LEFT_CENTER, name, paint::alpha(colours[*band], 0.7));
        let text = format!("{:+.0}", g.at(*band));
        g.text(Pos2::new(r.right(), row), Align2::RIGHT_CENTER, &text, 16.0, colours[*band]);
    }
    // The prism itself, over the rays.
    let corner = |a: f32| glass + Vec2::new(a.sin(), -a.cos()) * size;
    let points: Vec<Pos2> = [0.0, TAU / 3.0, 2.0 * TAU / 3.0].map(corner).to_vec();
    g.p.add(Shape::convex_polygon(points.clone(), g.dim(0.10), Stroke::NONE));
    let mut edge = points.clone();
    edge.push(points[0]);
    g.trace(edge, paint::mix(g.accent, Color32::WHITE, 0.5), 1.6);
    g.small(Pos2::new(r.left(), r.bottom()), Align2::LEFT_BOTTOM, "800 HZ / 3.5 KHZ", g.ink(0.45));
}

// ---- Membrane reverb -------------------------------------------------------

pub fn membrane(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    const ROWS: usize = 11;
    const POINTS: usize = 56;
    let (v, r) = (g.v, g.r);
    let frozen = g.at(4) >= 0.5;
    let colour = if frozen { ICE } else { g.accent };
    let paths = curves::membrane_lines_ms(v);
    let kept = curves::membrane_loop_gain(v);
    let t = g.pulse.seconds as f32;
    // Struck in the middle, each echo path sends out its own ring: the longer
    // the path, the wider and the slower the wave.
    let height = |x: f32, z: f32| {
        let d = (x * x * 3.4 + z * z).sqrt();
        let sum: f32 = paths.iter().map(|ms| (d * 420.0 / (ms + 22.0) - t * 260.0 / (ms + 30.0)).cos()).sum();
        sum / paths.len() as f32 * (-d * (1.0 - kept) * 7.0 - 0.35 * d).exp()
    };
    let swell = if g.glow > 0.0 { 0.16 + 0.84 * loud(g) } else { 0.16 };
    let reach = r.height() * 0.42 * swell;
    // The nearest wave dips no lower than the names under it.
    let foot = 18.0 + reach * 0.45;
    for row in 0..ROWS {
        let k = row as f32 / (ROWS - 1) as f32;
        // Nearer rows are wider, lower and further apart.
        let depth = k.powf(1.35);
        let y = r.top() + r.height() * 0.24 + (r.height() * 0.76 - foot - 6.0) * depth;
        let half = r.width() * (0.26 + 0.23 * k);
        let points: Vec<Pos2> = (0..POINTS)
            .map(|i| {
                let x = i as f32 / (POINTS - 1) as f32 * 2.0 - 1.0;
                let edge = 1.0 - x.powi(6);
                Pos2::new(r.center().x + x * half, y - height(x, k * 2.0 - 1.0) * reach * edge * (0.5 + 0.5 * k))
            })
            .collect();
        let bright = (0.22 + 0.62 * k) * (0.6 + 0.4 * swell);
        if row % 2 == 0 {
            g.p.add(Shape::line(points.clone(), Stroke::new(4.0, paint::alpha(colour, 0.10 * bright))));
        }
        g.p.add(Shape::line(points, Stroke::new(0.8 + 0.8 * k, paint::alpha(colour, bright))));
    }
    // Where Morph stands between the four surfaces.
    let names = ["ROOM", "HALL", "CATHEDRAL", "PLATE"];
    let at = g.at(0) / 100.0 * 3.0;
    for (i, name) in names.iter().enumerate() {
        let near = (1.0 - (at - i as f32).abs()).clamp(0.0, 1.0);
        let align = [Align2::LEFT_BOTTOM, Align2::CENTER_BOTTOM, Align2::CENTER_BOTTOM, Align2::RIGHT_BOTTOM][i];
        let x = r.left() + r.width() * i as f32 / 3.0;
        g.small(
            Pos2::new(x, r.bottom()),
            align,
            name,
            paint::alpha(paint::mix(g.ink(1.0), colour, near), 0.4 + 0.6 * near),
        );
    }
    if frozen {
        g.text(r.left_top(), Align2::LEFT_TOP, "FROZEN", 16.0, ICE);
    }
}

// ---- Tesseract delay -------------------------------------------------------

pub fn tesseract(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let taps = curves::tesseract_taps(v);
    let feedback = g.at(2) / 100.0;
    let last = taps.iter().map(|t| t.0).fold(1.0, f32::max);
    // The playhead goes round once a pattern.
    let round = last * 1.25;
    let head = ((g.pulse.seconds * 1_000.0) % round as f64) as f32;
    let lit = |when: f32| {
        let since = head - when;
        g.glow * if since >= 0.0 { (-since / 140.0).exp() } else { 0.0 }
    };

    // The timeline: every tap where it sounds, and what the feedback sends
    // round again behind it.
    let foot =
        Rect::from_min_max(Pos2::new(r.left() + 4.0, r.bottom() - 46.0), Pos2::new(r.right() - 4.0, r.bottom() - 15.0));
    let span = last * 2.1;
    let x = |ms: f32| foot.left() + foot.width() * ms / span;
    g.line(foot.left_bottom(), foot.right_bottom(), g.ink(0.3), 1.0);
    for pass in [1.0, 0.0] {
        for (when, gain, _) in taps {
            let (ms, k) = (when + pass * taps[0].0.max(1.0), if pass > 0.0 { gain * feedback } else { gain });
            if x(ms) > foot.right() {
                continue;
            }
            let top = Pos2::new(x(ms), foot.bottom() - foot.height() * k);
            let c = if pass > 0.0 { g.dim(0.30) } else { g.dim(0.65 + 0.35 * lit(when)) };
            g.line(Pos2::new(top.x, foot.bottom()), top, c, if pass > 0.0 { 2.0 } else { 3.0 });
            if pass == 0.0 {
                g.spot(top, 2.4, paint::mix(g.accent, Color32::WHITE, 0.5), lit(when));
            }
        }
    }
    g.small(foot.left_bottom() + Vec2::new(0.0, 15.0), Align2::LEFT_BOTTOM, "0", g.ink(0.45));
    let ends = format!("{:.0} MS", last);
    g.small(Pos2::new(x(last), foot.bottom() + 15.0), Align2::CENTER_BOTTOM, &ends, g.ink(0.6));
    if g.glow > 0.02 {
        g.line(Pos2::new(x(head), foot.top()), Pos2::new(x(head), foot.bottom()), g.dim(0.5 * g.glow), 1.0);
    }

    // The hypercube turning in its fourth dimension.
    let view = Rect::from_min_max(r.min, Pos2::new(r.right(), foot.top() - 4.0));
    let size = (view.height() * 0.40).min(view.width() * 0.30);
    let turn = (g.pulse.turns.fract() as f32) * TAU + 0.5;
    let corner = |i: usize| -> (Pos2, f32) {
        let s = |b: usize| if i >> b & 1 == 1 { 1.0f32 } else { -1.0 };
        let (mut x, y, mut z, mut w) = (s(0), s(1), s(2), s(3));
        let (c, k) = (turn.cos(), turn.sin());
        (x, w) = (x * c - w * k, x * k + w * c);
        let (c2, k2) = (0.45f32.cos(), 0.45f32.sin());
        (x, z) = (x * c2 - z * k2, x * k2 + z * c2);
        let near = 2.6 / (3.6 - w);
        let (x, y, z) = (x * near, y * near, z * near);
        let y = y * 0.94 - z * 0.34;
        (view.center() + Vec2::new(x, y) * size * 0.72, near)
    };
    let corners: Vec<(Pos2, f32)> = (0..16).map(corner).collect();
    for i in 0..16usize {
        for bit in 0..4 {
            let j = i | 1 << bit;
            if j != i {
                let near = (corners[i].1 + corners[j].1) / 2.0;
                let k = ((near - 0.5) * 0.9).clamp(0.12, 0.8);
                let c = if bit == 3 { paint::mix(g.accent, Color32::WHITE, 0.25) } else { g.accent };
                g.line(corners[i].0, corners[j].0, paint::alpha(c, k), 0.7 + 0.9 * near);
            }
        }
    }
    for (at, near) in &corners {
        g.p.circle_filled(*at, 1.6 * near, g.dim(0.8));
    }
    // Its four taps sit on four corners that share no edge.
    for (i, (when, gain, ratio)) in taps.iter().enumerate() {
        let (at, near) = corners[[0, 3, 5, 6][i] | if i % 2 == 0 { 8 } else { 0 }];
        g.spot(at, 2.4 + 2.6 * gain * near, paint::mix(g.accent, Color32::WHITE, 0.6), 0.25 + 0.75 * lit(*when));
        if (ratio - 1.0).abs() > 0.01 {
            let st = 12.0 * ratio.log2();
            g.small(at + Vec2::new(7.0, -7.0), Align2::LEFT_BOTTOM, &format!("{st:+.0}"), g.ink(0.8));
        }
    }
}

// ---- Orbit spatial ---------------------------------------------------------

pub fn orbit(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let c = r.center() + Vec2::new(0.0, r.height() * 0.05);
    // Seen from behind and above; the scale follows the orbit so that it
    // always fills the screen, and the rings say how far a metre is.
    let far = (g.at(1) * 1.2).max(1.0);
    let half = Vec2::new(r.width() * 0.46, r.height() * 0.40);
    let unit = (half.x / far).min(half.y / far / 0.62);
    let place = |[x, y, z]: [f32; 3]| c + Vec2::new(x, -y * 0.80 - z * 0.42) * unit;
    let step = [0.5, 1.0, 2.0, 5.0, 10.0].into_iter().find(|s| far / s < 4.5).unwrap_or(10.0);
    let mut metres = step;
    while metres < far * 2.2 {
        let ring: Vec<Pos2> = (0..=64)
            .map(|i| i as f32 / 64.0 * TAU)
            .map(|a| place([a.cos() * metres, a.sin() * metres * 0.65, 0.0]))
            .collect();
        g.p.add(Shape::line(ring, Stroke::new(1.0, g.dim(if metres <= far { 0.16 } else { 0.07 }))));
        metres += step;
    }
    let turn = g.pulse.turns.fract() as f32 * TAU;
    let path: Vec<Pos2> = (0..=96).map(|i| place(curves::orbit(v, i as f32 / 96.0 * TAU))).collect();
    // It wobbles from turn to turn, so its ends do not meet: they fade out.
    for (i, pair) in path.windows(2).enumerate() {
        let near = (i.min(95 - i) as f32 / 12.0).min(1.0);
        g.line(pair[0], pair[1], g.dim(0.38 * near), 1.2);
    }
    // The listener, looking up the screen.
    let head = Color32::from_rgb(0xf0, 0xf2, 0xf4);
    g.p.circle_filled(c, 6.0, head);
    g.p.add(Shape::convex_polygon(
        vec![c + Vec2::new(-3.0, -5.0), c + Vec2::new(0.0, -10.0), c + Vec2::new(3.0, -5.0)],
        head,
        Stroke::NONE,
    ));
    for dx in [-6.5, 6.5] {
        g.p.circle_filled(c + Vec2::new(dx, 0.0), 2.0, head);
    }
    // The source: a tail as long as it is fast, a stem down to the floor.
    let place_at = |a: f32| place(curves::orbit(v, a.rem_euclid(TAU)));
    if g.glow > 0.02 {
        let tail = 1.3;
        for i in 0..26 {
            let (a, b) = (i as f32 / 26.0, (i + 1) as f32 / 26.0);
            // The wobble closes with a jump at a full turn: not drawn.
            if (turn - tail * a).rem_euclid(TAU) < (turn - tail * b).rem_euclid(TAU) {
                continue;
            }
            g.line(
                place_at(turn - tail * a),
                place_at(turn - tail * b),
                g.dim(0.6 * (1.0 - a) * g.glow),
                4.0 * (1.0 - a) + 0.6,
            );
        }
    }
    let [x, y, z] = curves::orbit(v, turn);
    let at = place([x, y, z]);
    let floor = place([x, y, 0.0]);
    g.dashed(floor, at, g.dim(0.5));
    g.p.circle_filled(floor, 1.8, g.dim(0.5));
    g.line(c, floor, g.dim(0.12), 1.0);
    g.spot(at, 5.0, paint::mix(g.accent, Color32::WHITE, 0.45), 0.35 + 0.65 * loud(g));
    let distance = (x * x + y * y + z * z).sqrt();
    g.text(r.left_top(), Align2::LEFT_TOP, &format!("{distance:.1} m"), 16.0, g.accent);
    g.small(r.right_bottom(), Align2::RIGHT_BOTTOM, &format!("RINGS {step} M"), g.ink(0.5));
}

// ---- Infinity comb ---------------------------------------------------------

pub fn infinity_comb(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    g.hz_scale(r);
    let (top, bottom) = (18.0, -36.0);
    let zero = r.top() + r.height() * top / (top - bottom);
    g.line(Pos2::new(r.left(), zero), Pos2::new(r.right(), zero), g.ink(0.2), 1.0);
    // The strings: where each comb of the bank rings.
    let count = g.at(5).round().max(1.0);
    let level = g.at(6) / 100.0;
    for k in 1..=count as usize {
        let hz = g.at(4) * k as f32;
        let x = r.left() + r.width() * along(hz);
        if x < r.right() {
            let c = paint::alpha(Color32::from_rgb(0xff, 0xe9, 0x9a), 0.15 + 0.55 * level);
            g.line(Pos2::new(x, r.top()), Pos2::new(x, r.top() + 10.0 + 14.0 * level / k as f32), c, 2.0);
        }
    }
    let phase = (g.pulse.turns.fract() * 256.0).round() / 256.0;
    let delay = curves::comb_delay_ms(v, 0, phase as f32);
    let mut key = v.to_vec();
    key.push(phase);
    let rate = g.sample_rate as f64;
    let curve = g.curves.get("comb", &key, 300, |t| curves::comb_db(v, delay, hz_at(t) as f64, rate));
    let points = g.plot(r, &curve, top, bottom);
    g.fill(&points, r.bottom(), g.accent, 0.10 + 0.25 * loud(g));
    g.trace(points, g.accent, 1.6);
    g.text(r.right_top(), Align2::RIGHT_TOP, &format!("{delay:.2} ms"), 16.0, g.dim(0.9));
}

// ---- Choir of one ----------------------------------------------------------

pub fn choir(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let r = Rect::from_min_max(g.r.min + Vec2::new(4.0, 2.0), g.r.max - Vec2::new(4.0, 12.0));
    let voices = g.at(0).round().clamp(1.0, 8.0) as usize;
    // The LFO's clock as seconds: singer() turns them back into cycles.
    let time = if g.at(4) > 0.0 { g.pulse.turns / g.at(4) as f64 } else { 0.0 };
    let x = |ms: f32| r.left() + r.width() * ((ms - 8.0) / 12.0).clamp(0.0, 1.0);
    let y = |hz: f32| r.bottom() - r.height() * (0.12 + 0.76 * ((hz / 200.0).ln() / 24f32.ln()).clamp(0.0, 1.0));
    for hz in [300.0, 1_000.0, 3_000.0] {
        g.line(Pos2::new(r.left(), y(hz)), Pos2::new(r.right(), y(hz)), g.ink(0.08), 1.0);
        g.small(Pos2::new(r.left(), y(hz)), Align2::LEFT_BOTTOM, &hz_text(hz), g.ink(0.35));
    }
    for ms in [8.0, 12.0, 16.0, 20.0] {
        let at = Pos2::new(x(ms), g.r.bottom());
        let align = if ms < 9.0 {
            Align2::LEFT_BOTTOM
        } else if ms > 19.0 {
            Align2::RIGHT_BOTTOM
        } else {
            Align2::CENTER_BOTTOM
        };
        g.small(at, align, &format!("{ms:.0} MS"), g.ink(0.4));
    }
    let size = (r.height() * 0.085).clamp(8.0, 15.0);
    let mouth = loud(g);
    for k in (0..8).rev() {
        let s = curves::singer(v, k, time);
        let at = Pos2::new(x(s.delay_ms), y(s.formant_hz));
        // Where it sways, whatever it is doing now.
        let (a, b) =
            (Pos2::new(x(s.delay_ms - 3.0 * s.sway - 3.0), at.y), Pos2::new(x(s.delay_ms - 3.0 * s.sway + 3.0), at.y));
        if k >= voices {
            g.p.circle_stroke(at, size * 0.7, Stroke::new(1.0, g.ink(0.18)));
            continue;
        }
        g.line(a, b, g.dim(0.22), 1.0);
        let warm = paint::mix(g.accent, Color32::WHITE, 0.12 * (k % 3) as f32);
        g.p.circle_filled(at, size * 1.7, paint::alpha(warm, 0.10 * (0.4 + mouth)));
        let shoulders = Rect::from_center_size(at + Vec2::new(0.0, size * 1.45), Vec2::new(size * 2.3, size * 1.1));
        let round = CornerRadius { nw: size as u8, ne: size as u8, sw: 2, se: 2 };
        g.p.rect_filled(shoulders, round, paint::mix(Color32::BLACK, warm, 0.45));
        g.p.circle_filled(at, size, warm);
        // The mouth opens with the level: it sings what it hears.
        let open = Vec2::new(size * 0.42, size * (0.10 + 0.75 * mouth));
        let lips = Rect::from_center_size(at + Vec2::new(0.0, size * 0.38), open);
        g.p.rect_filled(lips, CornerRadius::same((open.min_elem() / 2.0) as u8), Color32::from_rgb(40, 14, 26));
        for dx in [-0.34, 0.34] {
            g.p.circle_filled(at + Vec2::new(size * dx, -size * 0.22), size * 0.11, Color32::from_rgb(40, 14, 26));
        }
    }
}

// ---- Morphing ladder -------------------------------------------------------

pub fn ladder(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    let v = g.v;
    let r = Rect::from_min_max(g.r.min + Vec2::new(0.0, 18.0), g.r.max);
    g.hz_scale(r);
    let (top, bottom) = (24.0, -48.0);
    let zero = r.top() + r.height() * top / (top - bottom);
    g.line(Pos2::new(r.left(), zero), Pos2::new(r.right(), zero), g.ink(0.2), 1.0);
    // The four modes, and where Morph stands between them.
    let names = ["LOW", "BAND", "HIGH", "NOTCH"];
    let rail = Rect::from_min_max(g.r.min + Vec2::new(4.0, 0.0), Pos2::new(g.r.right() - 4.0, g.r.top() + 14.0));
    let at = g.at(2) / 100.0;
    g.line(rail.left_bottom(), rail.right_bottom(), g.ink(0.25), 1.0);
    for (i, name) in names.iter().enumerate() {
        let k = i as f32 / 3.0;
        let near = (1.0 - (at - k).abs() * 3.0).clamp(0.0, 1.0);
        let align = [Align2::LEFT_CENTER, Align2::CENTER_CENTER, Align2::CENTER_CENTER, Align2::RIGHT_CENTER][i];
        let ink = paint::alpha(paint::mix(g.ink(1.0), g.accent, near), 0.4 + 0.6 * near);
        g.small(Pos2::new(rail.left() + rail.width() * k, rail.center().y - 2.0), align, name, ink);
    }
    g.spot(Pos2::new(rail.left() + rail.width() * at, rail.bottom()), 3.0, g.accent, 1.0);

    let rate = g.sample_rate as f64;
    let curve = g.curves.get("ladder", v, 220, |t| curves::ladder_db(v, hz_at(t) as f64, rate));
    let points = g.plot(r, &curve, top, bottom);
    g.fill(&points, r.bottom(), g.accent, 0.12 + 0.28 * loud(g));
    g.trace(points, g.accent, 2.2);

    // One handle for both: across is the cutoff, up is the resonance.
    let (Some(cutoff), Some(resonance)) = (g.param(0).cloned(), g.param(1).cloned()) else { return };
    let inner = r.shrink(9.0);
    let spot = Pos2::new(
        (r.left() + r.width() * along(cutoff.value as f32)).clamp(inner.left(), inner.right()),
        inner.bottom() - inner.height() * travel::position(&resonance, resonance.value),
    );
    let resp = desk
        .grab(ui, Rect::from_center_size(spot, Vec2::splat(26.0)), &cutoff, "handle")
        .on_hover_cursor(CursorIcon::Grab);
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, enabled, "Cutoff and resonance handle"));
    if let (true, Some(to)) = (resp.dragged() && resp.drag_delta() != Vec2::ZERO, resp.interact_pointer_pos()) {
        let hz = hz_at(((to.x - r.left()) / r.width()).clamp(0.0, 1.0));
        desk.put(&cutoff, travel::position(&cutoff, hz as f64));
        desk.put(&resonance, (inner.bottom() - to.y) / inner.height());
    }
    if resp.double_clicked() {
        desk.reset(&cutoff);
        desk.reset(&resonance);
    }
    let hot = resp.hovered() || resp.dragged();
    g.dashed(Pos2::new(spot.x, r.top()), Pos2::new(spot.x, r.bottom()), g.dim(0.3));
    g.p.circle_filled(spot, 8.0, Color32::from_black_alpha(190));
    g.p.circle_stroke(spot, if hot { 9.0 } else { 7.0 }, Stroke::new(1.8, Color32::WHITE));
    g.p.circle_filled(spot, 2.4, Color32::WHITE);
}

// ---- Variable tape ---------------------------------------------------------

pub fn tape(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let strip = 42.0;
    let deck = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - strip - 6.0));
    let radius = (deck.height() * 0.42).min(deck.width() * 0.19);
    let left = Pos2::new(deck.left() + deck.width() * 0.24, deck.top() + radius + 3.0);
    let right = Pos2::new(deck.right() - deck.width() * 0.24, left.y);
    let turn = (g.pulse.turns.fract() as f32) * TAU;
    let base = deck.bottom() - 6.0;
    // Tape from the left reel over the head to the right one.
    let brown = paint::mix(Color32::from_rgb(0x8a, 0x5a, 0x36), g.accent, 0.25);
    let (la, ra) = (left + Vec2::new(-radius * 0.86, 0.0), right + Vec2::new(radius * 0.72, 0.0));
    let guides = (Pos2::new(left.x - radius * 0.5, base), Pos2::new(right.x + radius * 0.5, base));
    g.p.add(Shape::line(vec![la, guides.0, guides.1, ra], Stroke::new(2.0, brown)));
    for (c, pack, dir) in [(left, 0.86, 1.0), (right, 0.72, 1.0)] {
        g.p.circle_filled(c, radius * pack, paint::mix(Color32::BLACK, brown, 0.42));
        for ring in 1..4 {
            g.p.circle_stroke(
                c,
                radius * (0.36 + (pack - 0.36) * ring as f32 / 4.0),
                Stroke::new(0.7, paint::alpha(brown, 0.5)),
            );
        }
        g.p.circle_stroke(c, radius, Stroke::new(1.5, g.dim(0.55)));
        g.p.circle_filled(c, radius * 0.34, Color32::from_rgb(20, 18, 18));
        g.p.circle_stroke(c, radius * 0.34, Stroke::new(1.2, g.dim(0.8)));
        for i in 0..3 {
            let a = turn * dir + i as f32 * TAU / 3.0 + 0.4;
            let d = Vec2::new(a.cos(), a.sin());
            g.line(c + d * radius * 0.34, c + d * radius * 0.96, g.dim(0.60), 3.0);
            g.p.circle_filled(c + d * radius * 0.18, radius * 0.06, g.dim(0.8));
        }
    }
    let head = Rect::from_center_size(Pos2::new(deck.center().x, base - 7.0), Vec2::new(26.0, 14.0));
    g.p.rect_filled(head, CornerRadius::same(3), g.ink(0.30));
    g.p.rect_filled(
        Rect::from_center_size(head.center_bottom() - Vec2::new(0.0, 2.0), Vec2::new(3.0, 5.0)),
        CornerRadius::ZERO,
        g.dim(0.4 + 0.6 * loud(g)),
    );
    let stopped = g.at(5) >= 0.5;
    let word = if stopped { "STOP".to_string() } else { format!("{:.2}x", curves::tape_speed(v)) };
    let ink = if stopped { FLIPPED } else { g.accent };
    g.text(Pos2::new(deck.center().x, deck.top() + 2.0), Align2::CENTER_TOP, &word, 16.0, ink);

    // How far off speed it has run these last four seconds.
    let row = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - strip + 14.0), r.max);
    g.line(Pos2::new(row.left(), row.center().y), Pos2::new(row.right(), row.center().y), g.ink(0.2), 1.0);
    let now = g.pulse.seconds;
    let trail: Vec<Pos2> = (0..=120)
        .map(|i| {
            let k = i as f32 / 120.0;
            let off = if stopped { 0.0 } else { curves::tape_wobble(v, now - 4.0 * (1.0 - k as f64) + 4.0) };
            Pos2::new(
                row.left() + row.width() * k,
                row.center().y - (off / 0.03).clamp(-1.0, 1.0) * row.height() * 0.42,
            )
        })
        .collect();
    g.trace(trail, g.dim(0.55 + 0.45 * g.glow), 1.4);
    g.small(row.left_top(), Align2::LEFT_BOTTOM, "WOW + FLUTTER", g.ink(0.5));
}

// ---- Shards ----------------------------------------------------------------

pub fn shards(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let a = swing(g);
    let tall = r.height() - 16.0;
    let mid = r.top() + tall / 2.0;
    let n = 240;
    let spread = g.at(3) / 100.0;
    // One rise of a wave, from its trough to its crest: slow enough to see
    // every fold of it.
    let wave = |t: f32| -a * (TAU * t * 0.5).cos();
    let x = |t: f32| r.left() + r.width() * t;
    let y = |s: f32| mid - s * tall * 0.44;
    g.line(Pos2::new(r.left(), mid), Pos2::new(r.right(), mid), g.ink(0.18), 1.0);
    let folded: Vec<f32> = (0..=n).map(|i| curves::shards(v, wave(i as f32 / n as f32)).clamp(-1.05, 1.05)).collect();
    // Every run between two turning points is one shard.
    let mut cuts = vec![0];
    for i in 1..n {
        if (folded[i] - folded[i - 1]) * (folded[i + 1] - folded[i]) < 0.0 {
            cuts.push(i);
        }
    }
    cuts.push(n);
    let warm = paint::mix(g.accent, Color32::from_rgb(0xff, 0xc0, 0x6a), 0.55);
    for (k, pair) in cuts.windows(2).enumerate() {
        let (from, to) = (pair[0], pair[1]);
        // Spread scatters the pieces off the line they were cut from.
        let off = Vec2::new(scatter(k as u64, 3) * 5.0, scatter(k as u64, 7) * tall * 0.12) * spread;
        let tint = if k % 2 == 0 { g.accent } else { warm };
        let mut m = Mesh::default();
        let centre = Pos2::new(x((from + to) as f32 / 2.0 / n as f32), mid) + off;
        m.colored_vertex(centre, paint::alpha(tint, 0.05));
        for (i, f) in folded.iter().enumerate().take(to + 1).skip(from) {
            m.colored_vertex(Pos2::new(x(i as f32 / n as f32), y(*f)) + off, paint::alpha(tint, 0.42));
            let last = m.vertices.len() as u32 - 1;
            if last > 1 {
                m.add_triangle(0, last - 1, last);
            }
        }
        g.p.add(Shape::mesh(m));
        let (p, q) = (
            Pos2::new(x(from as f32 / n as f32), y(folded[from])) + off,
            Pos2::new(x(to as f32 / n as f32), y(folded[to])) + off,
        );
        g.line(centre, p, paint::alpha(tint, 0.35), 1.0);
        g.line(centre, q, paint::alpha(tint, 0.35), 1.0);
        let edge: Vec<Pos2> = (from..=to).map(|i| Pos2::new(x(i as f32 / n as f32), y(folded[i])) + off).collect();
        g.trace(edge, paint::alpha(paint::mix(tint, Color32::WHITE, 0.3), 0.55 + 0.45 * g.glow), 1.6);
    }
    let dry: Vec<Pos2> = (0..=n).map(|i| i as f32 / n as f32).map(|t| Pos2::new(x(t), y(wave(t)))).collect();
    g.p.add(Shape::line(dry, Stroke::new(1.2, Color32::from_white_alpha(90))));
    g.small(r.left_bottom(), Align2::LEFT_BOTTOM, &format!("{} PIECES", cuts.len() - 1), g.ink(0.5));
}

// ---- Impact ----------------------------------------------------------------

pub fn impact(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    const N: usize = 200;
    let (v, r) = (g.v, g.r);
    let hit = curves::impact_hit(v, 0.45, N);
    let peak = hit.iter().map(|(a, b)| a.max(*b)).fold(0.62, f32::max) * 1.08;
    let at = |i: usize, y: f32| {
        Pos2::new(r.left() + r.width() * i as f32 / (N - 1) as f32, r.bottom() - 16.0 - (r.height() - 16.0) * y / peak)
    };
    let base = r.bottom() - 16.0;
    g.line(Pos2::new(r.left(), base), Pos2::new(r.right(), base), g.ink(0.3), 1.0);
    let before: Vec<Pos2> = hit.iter().enumerate().map(|(i, h)| at(i, h.0)).collect();
    let after: Vec<Pos2> = hit.iter().enumerate().map(|(i, h)| at(i, h.1)).collect();
    // What it adds to the hit, or takes away, between the two lines.
    let mut m = Mesh::default();
    for (i, (a, b)) in before.iter().zip(&after).enumerate() {
        let c = if b.y <= a.y { g.accent } else { FLIPPED };
        m.colored_vertex(*a, paint::alpha(c, 0.08));
        m.colored_vertex(*b, paint::alpha(c, 0.40));
        if i > 0 {
            let k = i as u32 * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    g.fill(&before, base, g.ink(1.0), 0.16);
    g.p.add(Shape::mesh(m));
    g.p.add(Shape::line(before, Stroke::new(1.2, g.ink(0.5))));
    g.trace(after, g.dim(0.7 + 0.3 * g.glow), 2.2);
    let split = r.left() + r.width() * 0.30;
    g.dashed(Pos2::new(split, r.top()), Pos2::new(split, base), g.ink(0.25));
    g.small(Pos2::new(r.left() + 2.0, r.bottom()), Align2::LEFT_BOTTOM, "ATTACK", g.ink(0.55));
    g.small(Pos2::new(split + 5.0, r.bottom()), Align2::LEFT_BOTTOM, "SUSTAIN", g.ink(0.55));
    // The hits themselves, as they come in.
    if let Some(from) = g.pulse.history.len().checked_sub(40) {
        let bar = Rect::from_min_max(Pos2::new(r.right() - 84.0, r.top()), Pos2::new(r.right(), r.top() + 26.0));
        for (i, (_, out)) in g.pulse.history.iter().skip(from).enumerate() {
            let h = bar.height() * paint::meter_frac(*out);
            let x = bar.left() + i as f32 * 2.1;
            g.line(
                Pos2::new(x, bar.center().y - h / 2.0),
                Pos2::new(x, bar.center().y + h / 2.0),
                g.dim(0.6 * g.glow),
                1.4,
            );
        }
    }
}

// ---- Matrix mutator --------------------------------------------------------

/// How long each lane's delay is, in milliseconds.
const LANE_MS: [f32; 4] = [7.0, 11.0, 13.0, 17.0];

pub fn mutator(ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    let (v, r) = (g.v, g.r);
    const N: usize = curves::MUTATOR_LANES;
    let side = (r.height() - 14.0).min(r.width() * 0.5);
    let cell = (side / N as f32).floor();
    let grid = Rect::from_min_size(
        Pos2::new(r.left() + 16.0, r.top() + 14.0 + (r.height() - 14.0 - cell * N as f32) / 2.0),
        Vec2::splat(cell * N as f32),
    );
    for k in 0..N {
        let c = (k as f32 + 0.5) * cell;
        let name = format!("{}", k + 1);
        g.small(Pos2::new(grid.left() + c, grid.top() - 3.0), Align2::CENTER_BOTTOM, &name, g.ink(0.6));
        g.small(Pos2::new(grid.left() - 5.0, grid.top() + c), Align2::RIGHT_CENTER, &name, g.ink(0.6));
    }
    for to in 0..N {
        for from in 0..N {
            let at = grid.min + Vec2::new(from as f32, to as f32) * cell;
            let sq = Rect::from_min_size(at, Vec2::splat(cell)).shrink(2.0);
            let Some(p) = g.param((to * N + from) as u32).cloned() else { continue };
            let hot = desk.pad(ui, sq, &p);
            let k = (p.value / 100.0) as f32;
            let c = if k < 0.0 { FLIPPED } else { g.accent };
            g.p.rect_filled(sq, CornerRadius::same(4), g.ink(if hot { 0.16 } else { 0.07 }));
            // The square fills from its middle as the crosspoint opens.
            let lit = Rect::from_center_size(sq.center(), sq.size() * k.abs().sqrt());
            g.p.rect_filled(lit, CornerRadius::same(3), paint::alpha(c, 0.35 + 0.5 * k.abs()));
            if cell > 30.0 && (hot || k != 0.0) {
                let ink = if k.abs() > 0.45 { Color32::from_black_alpha(210) } else { g.ink(0.9) };
                g.small(sq.center(), Align2::CENTER_CENTER, &format!("{:.0}", p.value), ink);
            }
        }
    }
    // The network it makes: four delays, each sending to the others.
    let net = Rect::from_min_max(Pos2::new(grid.right() + 18.0, r.top()), r.max);
    let reach = Vec2::new((net.width() / 2.0 - 34.0).min(net.height() * 0.62), net.height() / 2.0 - 32.0);
    if reach.x < 20.0 {
        return;
    }
    let node =
        |i: usize| net.center() + Vec2::new([-1.0, 1.0, 1.0, -1.0][i] * reach.x, [-1.0, -1.0, 1.0, 1.0][i] * reach.y);
    let beat = g.pulse.turns.fract() as f32;
    let bright = 0.35 + 0.65 * loud(g);
    for from in 0..N {
        for to in 0..N {
            let gain = curves::mutator_gain(v, from, to);
            if gain.abs() < 0.005 {
                continue;
            }
            let c = if gain < 0.0 { FLIPPED } else { g.accent };
            let w = 0.8 + 5.0 * gain.abs();
            let path: Vec<Pos2> = if from == to {
                // Back into itself: a loop on the outside.
                let out = (node(from) - net.center()).normalized();
                let mid = node(from) + out * 12.0;
                (0..=20)
                    .map(|i| i as f32 / 20.0 * TAU)
                    .map(|a| mid + Vec2::angled(out.angle() + std::f32::consts::PI + a) * 12.0)
                    .collect()
            } else {
                let (a, b) = (node(from), node(to));
                let bow = (b - a).rot90() * 0.13;
                (0..=20).map(|i| i as f32 / 20.0).map(|t| a + (b - a) * t + bow * (4.0 * t * (1.0 - t))).collect()
            };
            g.p.add(Shape::line(path.clone(), Stroke::new(w * 2.2, paint::alpha(c, 0.10 * bright))));
            g.p.add(Shape::line(path.clone(), Stroke::new(w, paint::alpha(c, 0.55 * bright))));
            if g.glow > 0.02 {
                let along = (beat * 7.0 / LANE_MS[from % 4] * 2.0).fract() * 20.0;
                let i = (along as usize).min(19);
                let at = path[i] + (path[i + 1] - path[i]) * along.fract();
                g.spot(at, 1.4 + 2.2 * gain.abs(), Color32::WHITE, g.glow * 0.9);
            }
        }
    }
    for i in 0..N {
        g.p.circle_filled(node(i), 12.0, Color32::from_rgb(10, 14, 12));
        g.p.circle_stroke(node(i), 12.0, Stroke::new(1.5, g.accent));
        g.p.text(
            node(i),
            Align2::CENTER_CENTER,
            format!("{}", i + 1),
            paint::font(g.p.ctx(), "label-bold", 11.0),
            g.accent,
        );
    }
    g.small(net.center(), Align2::CENTER_CENTER, "7  11  13  17 MS", g.ink(0.4));
}

// ---- Grain constellation ---------------------------------------------------

pub fn grains(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let (v, r) = (g.v, g.r);
    let half = Vec2::new(r.width() / 2.0 - 14.0, r.height() / 2.0 - 14.0);
    let c = r.center();
    let place = |(x, y): (f32, f32)| c + Vec2::new(x.clamp(-1.05, 1.05) * half.x, -y.clamp(-1.05, 1.05) * half.y);
    // Fixed stars, so the field reads as a sky at rest too.
    for i in 0..46 {
        let at = place((scatter(i, 11), scatter(i, 12)));
        g.p.circle_filled(at, 0.7 + 0.4 * scatter(i, 13).abs(), g.ink(0.16));
    }
    g.line(Pos2::new(c.x, r.top()), Pos2::new(c.x, r.bottom()), g.ink(0.07), 1.0);
    g.line(Pos2::new(r.left(), c.y), Pos2::new(r.right(), c.y), g.ink(0.07), 1.0);
    // The figure the grains walk: across is the pan, up is the brightness.
    let kind = g.at(4).round().max(0.0) as usize;
    let figure: Vec<Pos2> = (0..=160).map(|i| i as f32 / 160.0).map(|p| place(curves::grain_figure(v, p))).collect();
    g.p.add(Shape::line(figure, Stroke::new(1.0, g.dim(0.26))));
    let (size, density, jitter, tilt) = (g.at(0) / 1_000.0, g.at(1), g.at(5) / 100.0, g.at(3) / 100.0);
    // The grains sounding now: started one after another at Density, each
    // lasting Size.
    let started = g.pulse.turns;
    let alive = ((size * density).ceil() as u64).clamp(6, 64);
    let mut from: Option<Pos2> = None;
    for k in (0..alive).rev() {
        let Some(n) = (started.floor() as u64 + 64).checked_sub(k) else { continue };
        let age = (started.fract() as f32 + k as f32) / density.max(0.01) / size.max(0.001);
        // A grain swells and fades over its own length; at rest, and once
        // over, it is a faint star.
        let k = if age < 1.0 { (age * std::f32::consts::PI).sin() * g.glow } else { 0.0 };
        let (x, y) = curves::grain_place(v, n);
        let at = place((x + scatter(n, 5) * jitter, y + scatter(n, 6) * jitter + tilt * 0.4));
        if let Some(q) = from {
            g.line(q, at, g.dim(0.05 + 0.10 * k), 1.0);
        }
        from = Some(at);
        let radius = 1.6 + 2.6 * (size / 0.5).sqrt();
        g.spot(at, radius, paint::mix(g.accent, Color32::WHITE, 0.5), 0.12 + 0.88 * k);
    }
    let name = ["RING", "LINE", "SPIRAL", "STAR"][kind.min(3)];
    g.small(r.left_top(), Align2::LEFT_TOP, name, g.ink(0.6));
    g.small(Pos2::new(r.left(), c.y), Align2::LEFT_CENTER, "L", g.ink(0.4));
    g.small(Pos2::new(r.right(), c.y), Align2::RIGHT_CENTER, "R", g.ink(0.4));
    g.small(Pos2::new(c.x + 4.0, r.top()), Align2::LEFT_TOP, "BRIGHT", g.ink(0.4));
    g.small(Pos2::new(c.x + 4.0, r.bottom()), Align2::LEFT_BOTTOM, "DARK", g.ink(0.4));
}

// ---- Spectral memory -------------------------------------------------------

pub fn memory(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let frozen = g.at(0) >= 0.5;
    let (blur, hologram) = (g.at(2) / 100.0, g.at(3) / 100.0);
    let r = Rect::from_min_max(g.r.min + Vec2::new(28.0, 14.0), g.r.max - Vec2::new(4.0, 12.0));
    let full = g.r;
    // How long each part of the spectrum is remembered, on a logarithmic
    // scale from a tenth of a second to a minute.
    let y = |s: f32| r.bottom() - r.height() * ((s / 0.05).ln() / (60.0f32 / 0.05).ln()).clamp(0.02, 1.0);
    for (s, name) in [(0.1, "0.1"), (1.0, "1"), (10.0, "10 S")] {
        g.line(Pos2::new(r.left(), y(s)), Pos2::new(r.right(), y(s)), g.ink(0.10), 1.0);
        g.small(Pos2::new(r.left() - 4.0, y(s)), Align2::RIGHT_CENTER, name, g.ink(0.5));
    }
    let n = ((r.width() / 9.0) as usize).clamp(20, 110);
    let step = r.width() / n as f32;
    let heat = 0.30 + 0.70 * loud(g);
    let cold = if frozen { ICE } else { g.accent };
    for i in 0..n {
        let hz = hz_at((i as f32 + 0.5) / n as f32);
        let seconds = curves::memory_seconds(v, hz / 20_000.0);
        // Hologram holds every bin back by its own time: the higher, the
        // later, drawn as a lean.
        let lean = hologram * hz / 20_000.0 * step * 6.0;
        let x = r.left() + (i as f32 + 0.5) * step;
        let top = Pos2::new((x + lean).min(r.right() + 3.0), y(seconds));
        let foot = Pos2::new(x, r.bottom());
        let w = step * (0.42 + 0.9 * blur);
        g.line(foot, top, paint::alpha(cold, (0.20 + 0.16 * (i % 2) as f32) * heat * (1.0 - 0.45 * blur)), w);
        g.line(foot, top, paint::alpha(cold, 0.55 * heat), 1.0);
        if frozen {
            let tip = vec![top + Vec2::new(0.0, -4.0), top + Vec2::new(2.6, 1.0), top + Vec2::new(-2.6, 1.0)];
            g.p.add(Shape::convex_polygon(tip, paint::alpha(ICE, 0.5 + 0.5 * heat), Stroke::NONE));
        }
    }
    let line: Vec<Pos2> = (0..=80)
        .map(|i| i as f32 / 80.0)
        .map(|t| Pos2::new(r.left() + r.width() * t, y(curves::memory_seconds(v, hz_at(t) / 20_000.0))))
        .collect();
    g.trace(line, cold, 1.8);
    for hz in [100.0, 1_000.0, 10_000.0] {
        let x = r.left() + r.width() * along(hz);
        g.small(Pos2::new(x, full.bottom()), Align2::CENTER_BOTTOM, &hz_text(hz).to_uppercase(), g.ink(0.5));
    }
    let (word, ink) = if frozen { ("FROZEN", ICE) } else { ("LISTENING", g.ink(0.6)) };
    g.text(full.right_top(), Align2::RIGHT_TOP, word, 16.0, ink);
}

// ---- Mimic -----------------------------------------------------------------

pub fn mimic(_: &mut Ui, g: &mut Glass, _: &mut Desk) {
    let v = g.v;
    let r = Rect::from_min_max(g.r.min + Vec2::new(4.0, 13.0), g.r.max - Vec2::new(4.0, 13.0));
    const N: usize = curves::MIMIC_BANDS;
    let heard = curves::mimic_heard(v);
    let step = r.width() / N as f32;
    let x = |band: f32| r.left() + (band + 0.5) * step;
    let bar = r.height() * 0.26;
    let k = loud(g);
    let voice = Color32::from_rgb(0xff, 0xd0, 0x8a);
    g.small(g.r.left_top(), Align2::LEFT_TOP, "VOICE", paint::alpha(voice, 0.7));
    g.small(g.r.left_bottom(), Align2::LEFT_BOTTOM, "CARRIER", g.dim(0.7));
    for (align, band) in [(Align2::CENTER_BOTTOM, 4), (Align2::CENTER_BOTTOM, 9), (Align2::RIGHT_BOTTOM, N - 1)] {
        let at = Pos2::new(if band == N - 1 { g.r.right() } else { x(band as f32) }, g.r.bottom());
        g.small(at, align, &hz_text(curves::mimic_hz(band)).to_uppercase(), g.ink(0.45));
    }
    let slot =
        |band: f32, top: f32| Rect::from_min_size(Pos2::new(x(band) - step * 0.36, top), Vec2::new(step * 0.72, bar));
    for (band, on) in heard.iter().copied().enumerate() {
        let above = slot(band as f32, r.top());
        g.p.rect_filled(above, CornerRadius::same(2), paint::alpha(voice, 0.12 + 0.30 * k));
        g.p.rect_filled(
            Rect::from_min_max(Pos2::new(above.left(), above.bottom() - 3.0), above.max),
            CornerRadius::same(1),
            paint::alpha(voice, 0.75),
        );
        let below = slot(band as f32, r.bottom() - bar);
        g.p.rect_filled(below, CornerRadius::same(2), g.dim(if on { 0.18 + 0.50 * k } else { 0.05 }));
        g.p.rect_filled(
            Rect::from_min_size(below.min, Vec2::new(below.width(), 3.0)),
            CornerRadius::same(1),
            g.dim(if on { 0.95 } else { 0.15 }),
        );
        if !on {
            continue;
        }
        // Which band of the voice opens this one: Formant slides them.
        let source = curves::mimic_source(v, band);
        let (a, b) = (Pos2::new(x(source), above.bottom() + 1.0), Pos2::new(x(band as f32), below.top() - 1.0));
        let wire: Vec<Pos2> = (0..=16)
            .map(|i| i as f32 / 16.0)
            .map(|t| {
                let s = t * t * (3.0 - 2.0 * t);
                Pos2::new(a.x + (b.x - a.x) * s, a.y + (b.y - a.y) * t)
            })
            .collect();
        g.p.add(Shape::line(
            wire,
            Stroke::new(1.3, paint::mix(voice, g.accent, 0.5).gamma_multiply(0.35 + 0.6 * k.max(0.25))),
        ));
    }
}
