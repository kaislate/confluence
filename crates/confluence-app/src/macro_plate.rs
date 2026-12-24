//! A bus's own controls over its rack: eight macros, up to four modulators,
//! and the settings of the modulator that is open.

use confluence_api::{
    Command, LfoShape, ModSource, Modulator, ParamState, MACROS, MAX_MODULATORS, MOD_ATTACK_MS, MOD_RATE_HZ,
    MOD_RELEASE_MS, MOD_SENSITIVITY_DB, MOD_STEPS,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, DragValue, Id, Key, Layout, Painter, Popup, PopupCloseBehavior, Pos2,
    Rect, RichText, ScrollArea, Sense, Shape, Stroke, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use crate::faces::controls::{Desk, Hands};
use crate::faces::plan::Size;
use crate::faces::{self, Change};
use crate::gear::motion::Motion;
use crate::gear::skins::GearSkin;
use crate::gear::{desk, paint};
use crate::wires::{self, On, Wires};

const PAD: f32 = 12.0;
/// The engraved titles.
const TITLE_H: f32 = 18.0;
/// A modulator's tile, and the gap between two.
const TILE: Vec2 = Vec2::new(104.0, 40.0);
const GAP: f32 = 7.0;
/// The open modulator's pills, and its knobs with their scroll bar.
const PILLS_H: f32 = 30.0;
const KNOBS_H: f32 = 98.0;
/// The bars of a step sequencer.
const BARS_W: f32 = 176.0;

/// The open modulator's knobs have ids of their own, past the macros'.
const RATE: u32 = 100;
const PHASE: u32 = 101;
const ATTACK: u32 = 102;
const RELEASE: u32 = 103;
const SENSITIVITY: u32 = 104;
const COUNT: u32 = 105;
const SMOOTHING: u32 = 106;
const STEP: u32 = 200;
const DEPTH: u32 = 300;

/// What the plate keeps from frame to frame.
#[derive(Default)]
pub struct PlateState {
    /// Whether it is shown; `None`: when there is room for it.
    pub open: Option<bool>,
    /// The modulator whose settings are open.
    pub modulator: Option<usize>,
    hands: Hands,
    /// The macro whose menu is open, and its name as typed so far.
    naming: Option<(usize, String)>,
    /// The bus all this is about.
    bus: u32,
}

/// An effect of the bus, to name what a macro or modulator moves.
pub struct Part<'a> {
    pub key: u32,
    pub name: &'a str,
    pub params: &'a [ParamState],
}

fn part_name(parts: &[Part], key: u32, param: u32) -> (String, String) {
    let part = parts.iter().find(|p| p.key == key);
    let p = part.and_then(|p| p.params.iter().find(|p| p.id == param));
    let what = p.map_or_else(|| format!("Parameter {param}"), |p| p.name.clone());
    let whole = part.map_or_else(|| what.clone(), |part| format!("{} \u{b7} {what}", part.name));
    (what, whole)
}

/// Where the macros and the modulators' tiles stand on a plate.
struct Arranged {
    macros: Vec<Rect>,
    tiles: Vec<Rect>,
    macros_title: Rect,
    tiles_title: Rect,
    /// How high it all is, without the open modulator.
    height: f32,
}

fn arrange(width: f32) -> Arranged {
    let cell = Size::Small.cell();
    // Beside the macros the tiles stand two by two.
    let side = 2.0 * TILE.x + GAP;
    let beside = width >= MACROS as f32 * cell.x + 28.0 + side;
    let room = if beside { width - side - 28.0 } else { width };
    let columns = if room >= MACROS as f32 * (cell.x - 6.0) { MACROS } else { MACROS / 2 };
    let step = (room / columns as f32).min(cell.x + 22.0);
    let left = (room - step * columns as f32) / 2.0;
    let macros: Vec<Rect> = (0..MACROS)
        .map(|i| {
            let at = Vec2::new((i % columns) as f32 * step + left, TITLE_H + (i / columns) as f32 * cell.y);
            Rect::from_min_size(at.to_pos2(), Vec2::new(step, cell.y))
        })
        .collect();
    let below = TITLE_H + (MACROS / columns) as f32 * cell.y;
    let macros_title = Rect::from_min_size(Pos2::ZERO, Vec2::new(room, TITLE_H));
    let (origin, tile_columns, w) = if beside {
        (Pos2::new(width - side, 0.0), 2, TILE.x)
    } else {
        let columns = if width >= 4.0 * TILE.x + 3.0 * GAP { 4 } else { 2 };
        (Pos2::new(0.0, below + 4.0), columns, (width - GAP * (columns - 1) as f32) / columns as f32)
    };
    let tiles: Vec<Rect> = (0..MAX_MODULATORS)
        .map(|i| {
            let (x, y) = ((i % tile_columns) as f32 * (w + GAP), (i / tile_columns) as f32 * (TILE.y + GAP));
            Rect::from_min_size(origin + Vec2::new(x, y + TITLE_H), Vec2::new(w, TILE.y))
        })
        .collect();
    let height = tiles.last().map_or(below, |t| t.bottom().max(below));
    let tiles_title = Rect::from_min_size(origin, Vec2::new(if beside { side } else { width }, TITLE_H));
    Arranged { macros, tiles, macros_title, tiles_title, height }
}

fn body_width(width: f32) -> f32 {
    (width - 2.0 * (faces::EAR + PAD)).max(120.0)
}

/// The modulator that is open, if it is still there.
fn open_one(w: &Wires, st: &PlateState) -> Option<usize> {
    st.modulator.filter(|i| w.controls.modulators.get(*i).is_some_and(Option::is_some))
}

/// How high the plate is when it is `width` wide.
pub fn height(width: f32, w: &Wires, st: &PlateState) -> f32 {
    let open = if open_one(w, st).is_some() { PILLS_H + KNOBS_H + 8.0 } else { 0.0 };
    arrange(body_width(width)).height + 2.0 * PAD + open
}

/// A knob for something the engine does not call a parameter.
fn knob(id: u32, name: &str, (min, max): (f32, f32), default: f32, value: f32, text: String) -> ParamState {
    ParamState {
        id,
        name: name.into(),
        module: String::new(),
        min: f64::from(min),
        max: f64::from(max),
        default: f64::from(default),
        value: f64::from(value),
        text,
        stepped: false,
        read_only: false,
    }
}

fn rate_text(hz: f32) -> String {
    format!("{hz:.*} Hz", if hz < 10.0 { 2 } else { 1 })
}

fn percent(v: f32) -> String {
    format!("{:.0} %", v * 100.0)
}

/// The knobs of a modulator's source.
fn source_knobs(s: &ModSource) -> Vec<ParamState> {
    let part = (0.0, 100.0);
    match s {
        ModSource::Lfo { rate_hz, phase, .. } => vec![
            knob(RATE, "Rate", MOD_RATE_HZ, 1.0, *rate_hz, rate_text(*rate_hz)),
            knob(PHASE, "Phase", part, 0.0, phase * 100.0, format!("{:.0}\u{b0}", phase * 360.0)),
        ],
        ModSource::Envelope { attack_ms, release_ms, sensitivity_db } => vec![
            knob(ATTACK, "Attack", MOD_ATTACK_MS, 10.0, *attack_ms, format!("{attack_ms:.0} ms")),
            knob(RELEASE, "Release", MOD_RELEASE_MS, 200.0, *release_ms, format!("{release_ms:.0} ms")),
            knob(
                SENSITIVITY,
                "Sensitivity",
                MOD_SENSITIVITY_DB,
                0.0,
                *sensitivity_db,
                format!("{sensitivity_db:+.1} dB"),
            ),
        ],
        ModSource::Steps { steps, rate_hz, smoothing } => {
            let n = steps.len();
            let range = (MOD_STEPS.0 as f32, MOD_STEPS.1 as f32);
            vec![
                ParamState { stepped: true, ..knob(COUNT, "Steps", range, 8.0, n as f32, n.to_string()) },
                knob(RATE, "Rate", MOD_RATE_HZ, 4.0, *rate_hz, rate_text(*rate_hz)),
                knob(SMOOTHING, "Smoothing", part, 0.0, smoothing * 100.0, percent(*smoothing)),
            ]
        }
    }
}

/// `m` with its knob `id` turned to `value`.
fn turned(m: &Modulator, id: u32, value: f64) -> Modulator {
    let mut m = m.clone();
    let v = value as f32;
    let held = |(min, max): (f32, f32)| v.clamp(min, max);
    let part = (v / 100.0).clamp(0.0, 1.0);
    if let Some(l) = id.checked_sub(DEPTH).and_then(|i| m.links.get_mut(i as usize)) {
        l.depth = (v / 100.0).clamp(-1.0, 1.0);
        return m;
    }
    match &mut m.source {
        ModSource::Lfo { rate_hz, phase, .. } => match id {
            RATE => *rate_hz = held(MOD_RATE_HZ),
            PHASE => *phase = part,
            _ => {}
        },
        ModSource::Envelope { attack_ms, release_ms, sensitivity_db } => match id {
            ATTACK => *attack_ms = held(MOD_ATTACK_MS),
            RELEASE => *release_ms = held(MOD_RELEASE_MS),
            SENSITIVITY => *sensitivity_db = held(MOD_SENSITIVITY_DB),
            _ => {}
        },
        ModSource::Steps { steps, rate_hz, smoothing } => match id {
            RATE => *rate_hz = held(MOD_RATE_HZ),
            SMOOTHING => *smoothing = part,
            COUNT => {
                let n = (value.round().max(0.0) as usize).clamp(MOD_STEPS.0, MOD_STEPS.1);
                // New steps go on with the pattern there is.
                let old = steps.clone();
                *steps = (0..n).map(|i| old[i % old.len().max(1)]).collect();
            }
            _ => {
                if let Some(s) = id.checked_sub(STEP).and_then(|i| steps.get_mut(i as usize)) {
                    *s = part;
                }
            }
        },
    }
    m
}

/// What a source gives over the width of a small screen, 0..1 up: two cycles,
/// or the answer to a sound that starts and stops.
fn trace(s: &ModSource, n: usize) -> Vec<f32> {
    let at = |i: usize| i as f32 / (n.max(2) - 1) as f32;
    (0..n)
        .map(|i| match s {
            ModSource::Lfo { shape, phase, .. } => {
                let turns = at(i) * 1.999 + phase;
                let x = turns.fract();
                match shape {
                    LfoShape::Sine => 0.5 + 0.5 * (x * std::f32::consts::TAU).sin(),
                    LfoShape::Triangle => 1.0 - 2.0 * ((x + 0.75).fract() - 0.5).abs(),
                    LfoShape::Saw => x,
                    LfoShape::Square => f32::from(x < 0.5),
                    LfoShape::RandomHold => [0.62, 0.15, 0.9, 0.38, 0.7, 0.05, 0.8, 0.3][(turns * 4.0) as usize % 8],
                }
            }
            ModSource::Envelope { attack_ms, release_ms, .. } => {
                // The sound lasts for the first two fifths.
                let ms = at(i) * 1_000.0;
                let rise = |t: f32| 1.0 - (-t / attack_ms.max(1.0)).exp();
                if ms < 400.0 {
                    rise(ms)
                } else {
                    rise(400.0) * (-(ms - 400.0) / release_ms.max(1.0)).exp()
                }
            }
            ModSource::Steps { steps, smoothing, .. } => {
                let x = at(i) * steps.len() as f32 * 0.9999;
                let k = (x as usize).min(steps.len().saturating_sub(1));
                let before = steps[(k + steps.len() - 1) % steps.len()];
                let glide = if *smoothing > 0.0 { (x.fract() / smoothing).min(1.0) } else { 1.0 };
                before + (steps[k] - before) * glide
            }
        })
        .collect()
}

fn draw_trace(p: &Painter, r: Rect, s: &ModSource, colour: Color32) {
    let n = (r.width() as usize).clamp(16, 160);
    let line = trace(s, n)
        .into_iter()
        .enumerate()
        .map(|(i, v)| Pos2::new(r.left() + r.width() * i as f32 / (n - 1) as f32, r.bottom() - r.height() * v));
    p.add(Shape::line(line.collect(), Stroke::new(1.4, colour)));
}

/// A line of what a modulator does, for its tile.
fn about(s: &ModSource) -> String {
    match s {
        ModSource::Lfo { rate_hz, .. } => rate_text(*rate_hz),
        ModSource::Envelope { .. } => "Follows".into(),
        ModSource::Steps { rate_hz, .. } => rate_text(*rate_hz),
    }
}

/// Draws the plate in `r` and returns what was done on it.
pub fn show(
    ui: &mut Ui,
    r: Rect,
    w: &Wires,
    parts: &[Part],
    st: &mut PlateState,
    s: &GearSkin,
    motion: &mut Motion,
) -> Vec<Command> {
    let mut out = Vec::new();
    if st.bus != w.controls.bus {
        *st = PlateState { open: st.open, bus: w.controls.bus, ..Default::default() };
    }
    let open = open_one(w, st);
    let accent = s.accent;
    let skin = s.for_device(Some(accent));
    let s = &skin;
    faces::plate(ui.painter(), r, s);
    let body = Rect::from_min_size(
        r.min + Vec2::new(faces::EAR + PAD, PAD),
        Vec2::new(body_width(r.width()), r.height() - 2.0 * PAD),
    );
    let a = arrange(body.width());
    let to = body.min.to_vec2();
    let id = Id::new(("macro-plate", w.controls.bus));

    let learning = (0..MACROS as u32).any(|i| w.learning == Some(&w.target(On::Macros, i)));
    let title = match () {
        () if learning => "Move a MIDI control",
        () if w.controls.macros.iter().all(|m| m.links.is_empty()) => "Macros \u{b7} right-click a knob to link it",
        () => "Macros",
    };
    faces::title(ui.painter(), a.macros_title.translate(to), title, s);
    faces::title(ui.painter(), a.tiles_title.translate(to), "Modulators", s);

    let mut changes = Vec::new();
    let mut pd =
        Desk { skin: s, accent, motion, hands: &mut st.hands, out: &mut changes, id, wires: Some((*w, On::Macros)) };
    let mut naming = false;
    for (i, (m, cell)) in w.controls.macros.iter().zip(&a.macros).enumerate() {
        let name = wires::macro_name(m, i);
        let p = knob(i as u32, &name, (0.0, 100.0), 0.0, m.value * 100.0, percent(m.value));
        let resp = pd.knob(ui, cell.translate(to), &p, None, &name, Size::Small);
        let menu = Popup::context_menu(&resp).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        naming |= menu.show(|ui| macro_menu(ui, w, parts, i, &mut st.naming, &mut out)).is_some();
    }
    // A press beside the menu shuts it before the field is left.
    if let Some((i, text)) = st.naming.take_if(|_| !naming) {
        out.extend(named(w, i, &text));
    }

    let mut chosen = st.modulator;
    for (i, (m, tile)) in w.controls.modulators.iter().zip(&a.tiles).enumerate() {
        let r = tile.translate(to);
        match m {
            Some(m) => {
                if modulator_tile(ui, r, i, m, open == Some(i), id, s) {
                    chosen = if open == Some(i) { None } else { Some(i) };
                }
            }
            None => {
                let first = w.controls.modulators.iter().position(Option::is_none) == Some(i);
                if let Some(c) = free_tile(ui, r, i, first, w, id, s) {
                    out.push(c);
                    chosen = Some(i);
                }
            }
        }
    }

    if let Some((i, m)) = open.and_then(|i| Some((i, w.controls.modulators[i].as_ref()?))) {
        let top = body.top() + a.height + 8.0;
        let pills = Rect::from_min_size(Pos2::new(body.left(), top), Vec2::new(body.width(), PILLS_H - 6.0));
        let index = i as u8;
        let mut to = pills_row(ui, pills, i, m, s);
        let row = Rect::from_min_size(Pos2::new(body.left(), top + PILLS_H), Vec2::new(body.width(), KNOBS_H));
        pd.wires = None;
        pd.id = id.with(i);
        let kept = pd.out.len();
        let gone = settings(ui, row, m, parts, &mut pd);
        let mut now = m.clone();
        for c in pd.out.drain(kept..) {
            if let Change::Set { param, value } = c {
                now = turned(&now, param, value);
                to = Some(Some(now.clone()));
            }
        }
        if let Some(l) = gone.filter(|l| *l < now.links.len()) {
            now.links.remove(l);
            to = Some(Some(now));
        }
        out.extend(to.map(|to| Command::PutModulator { bus: w.bus(), index, to }));
    }
    st.modulator = chosen;
    out.extend(changes.into_iter().filter_map(|c| match c {
        Change::Set { param, value } => {
            Some(Command::SetMacro { bus: w.bus(), index: param as u8, value: (value / 100.0) as f32 })
        }
        _ => None,
    }));
    out
}

/// Names macro `i` as typed; `None` when that is its name.
fn named(w: &Wires, i: usize, text: &str) -> Option<Command> {
    let m = &w.controls.macros[i];
    let name = Some(text.trim().to_string()).filter(|n| !n.is_empty());
    (name != m.name).then(|| Command::EditMacro { bus: w.bus(), index: i as u8, name, links: m.links.clone() })
}

/// A macro's name, what turns it, and what it moves.
fn macro_menu(
    ui: &mut Ui,
    w: &Wires,
    parts: &[Part],
    i: usize,
    naming: &mut Option<(usize, String)>,
    out: &mut Vec<Command>,
) {
    ui.set_width(270.0);
    let m = &w.controls.macros[i];
    let edit = |name, links| Command::EditMacro { bus: w.bus(), index: i as u8, name, links };
    if naming.as_ref().is_none_or(|(at, _)| *at != i) {
        *naming = Some((i, m.name.clone().unwrap_or_default()));
    }
    if let Some((_, text)) = naming {
        let field = desk::field(ui, text, &format!("Macro {}", i + 1), 254.0);
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            *text = m.name.clone().unwrap_or_default();
        } else if field.lost_focus() {
            out.extend(named(w, i, text));
        }
    }
    let before = out.len();
    wires::midi_menu(ui, w, w.target(On::Macros, i as u32), out);
    if out.len() > before {
        ui.close();
    }
    ui.separator();
    if m.links.is_empty() {
        ui.label(RichText::new("Right-click a knob on an effect and choose Macro to link it here.").small().weak());
        return;
    }
    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        for (at, l) in m.links.iter().enumerate() {
            let (_, whole) = part_name(parts, l.key, l.param);
            let mut links = m.links.clone();
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.set_width(254.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let x = ui.small_button("\u{d7}");
                    x.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Unlink {whole}")));
                    if x.on_hover_text("Unlink").clicked() {
                        links.remove(at);
                        changed = true;
                        return;
                    }
                    for (end, what) in [(false, "at full"), (true, "at zero")] {
                        if end {
                            ui.label(RichText::new("\u{2192}").weak());
                        }
                        let l = &mut links[at];
                        let v = if end { &mut l.from } else { &mut l.to };
                        let mut part = *v * 100.0;
                        let drag = DragValue::new(&mut part).range(0.0..=100.0).speed(0.5).suffix(" %").max_decimals(0);
                        let drag = ui.add(drag);
                        let value = f64::from(part);
                        drag.widget_info(|| WidgetInfo::slider(true, value, format!("{whole} {what}")));
                        if drag.on_hover_text(format!("Where it is with the macro {what}")).changed() {
                            *v = (part / 100.0).clamp(0.0, 1.0);
                            changed = true;
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&whole).small()).truncate());
                    });
                });
            });
            if changed {
                out.push(edit(m.name.clone(), links));
            }
        }
    });
}

/// A modulator on its small screen; true when it was pressed.
#[allow(clippy::too_many_arguments)]
fn modulator_tile(ui: &mut Ui, r: Rect, i: usize, m: &Modulator, open: bool, id: Id, s: &GearSkin) -> bool {
    let resp = ui.interact(r, id.with(("tile", i)), Sense::click());
    let name = wires::source_name(&m.source);
    let what = format!("Modulator {}: {name}", i + 1);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, open, &what));
    let well = r.shrink(3.0);
    paint::oled_well(ui.painter(), well, s);
    let lit = if m.on { s.oled } else { paint::alpha(s.oled, 0.45) };
    let p = ui.painter().with_clip_rect(well.shrink(2.0).intersect(ui.clip_rect()));
    let f = paint::font(ui.ctx(), "label-bold", 10.5);
    let x = well.left() + 8.0;
    paint::truncated(&p, Pos2::new(x, well.top() + 10.0), Align2::LEFT_CENTER, name, f, lit, 46.0);
    let f = paint::font(ui.ctx(), "label", 10.0);
    let text = if m.on { about(&m.source) } else { "Off".into() };
    paint::truncated(
        &p,
        Pos2::new(x, well.bottom() - 9.0),
        Align2::LEFT_CENTER,
        &text,
        f,
        paint::alpha(lit, 0.8),
        46.0,
    );
    let screen = Rect::from_min_max(Pos2::new(x + 50.0, well.top() + 7.0), well.right_bottom() - Vec2::new(8.0, 7.0));
    if screen.width() > 12.0 {
        draw_trace(&p, screen, &m.source, lit);
    }
    if open || resp.hovered() || resp.has_focus() {
        let ring = Stroke::new(1.5, paint::alpha(s.accent, if open { 1.0 } else { 0.5 }));
        ui.painter().rect_stroke(well, CornerRadius::same(8), ring, egui::StrokeKind::Outside);
    }
    let used = m.links.len();
    let hint = format!("Moves {used} control{}", if used == 1 { "" } else { "s" });
    resp.on_hover_text(hint).clicked()
}

/// A free place. The first one offers a new modulator.
fn free_tile(ui: &mut Ui, r: Rect, i: usize, first: bool, w: &Wires, id: Id, s: &GearSkin) -> Option<Command> {
    let r = r.shrink(3.0);
    let sense = if first { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(r, id.with(("free", i)), sense);
    let lit = first && (resp.hovered() || resp.has_focus());
    let ink = s.text(s.ink, if lit { 0.9 } else { 0.4 });
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    let line = Stroke::new(1.0, paint::alpha(ink, if first { 0.8 } else { 0.35 }));
    ui.painter().extend(Shape::dashed_line(&corners, line, 5.0, 4.0));
    if !first {
        return None;
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Add a modulator"));
    let f = paint::font(ui.ctx(), "label-bold", 11.0);
    let text = s.text(s.ink, if lit { 1.0 } else { 0.7 });
    ui.painter().text(r.center(), Align2::CENTER_CENTER, "+ Modulator", f, text);
    Popup::menu(&resp)
        .show(|ui| {
            let mut made = None;
            for source in wires::sources() {
                if ui.button(wires::source_name(&source)).clicked() {
                    made = wires::new_modulator(w.controls, source, None);
                }
            }
            made
        })?
        .inner
}

/// The open modulator's pills. `Some`: what to put in its place.
fn pills_row(ui: &mut Ui, r: Rect, i: usize, m: &Modulator, s: &GearSkin) -> Option<Option<Modulator>> {
    faces::engraved(ui.painter(), r.left_top() - Vec2::new(0.0, 5.0), r.right_top() - Vec2::new(0.0, 5.0), s);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
    ui.spacing_mut().item_spacing.x = 6.0;
    let what = format!("modulator {}", i + 1);
    let mut to = None;
    paint::compact_pills(&mut ui, |ui| {
        if paint::pill_latched(ui, "On", &format!("Turn {what} on"), m.on, s).clicked() {
            to = Some(Some(Modulator { on: !m.on, ..m.clone() }));
        }
        let kind = paint::pill_labeled(ui, wires::source_name(&m.source), &format!("What {what} follows"), s);
        Popup::menu(&kind).show(|ui| {
            for source in wires::sources() {
                let name = wires::source_name(&source);
                let on = name == wires::source_name(&m.source);
                if ui.add(egui::Button::selectable(on, name)).clicked() && !on {
                    to = Some(Some(Modulator { source, ..m.clone() }));
                }
            }
        });
        if let ModSource::Lfo { shape, rate_hz, phase } = &m.source {
            let pill = paint::pill_labeled(ui, shape.label(), &format!("Shape of {what}"), s);
            Popup::menu(&pill).show(|ui| {
                for l in LfoShape::ALL {
                    if ui.add(egui::Button::selectable(l == *shape, l.label())).clicked() {
                        let source = ModSource::Lfo { shape: l, rate_hz: *rate_hz, phase: *phase };
                        to = Some(Some(Modulator { source, ..m.clone() }));
                    }
                }
            });
        }
        if paint::pill_labeled(ui, "Remove", &format!("Remove {what}"), s).clicked() {
            to = Some(None);
        }
    });
    to
}

/// The open modulator's knobs, and one for how far it moves each parameter.
/// Returns the link to take away.
fn settings(ui: &mut Ui, r: Rect, m: &Modulator, parts: &[Part], pd: &mut Desk) -> Option<usize> {
    let mut gone = None;
    let cell = Size::Small.cell();
    let mut ui = ui.new_child(UiBuilder::new().max_rect(r));
    ScrollArea::horizontal().id_salt(pd.id.with("settings")).auto_shrink([false, false]).show(&mut ui, |ui| {
        let steps = if let ModSource::Steps { steps, .. } = &m.source { steps.as_slice() } else { &[] };
        let bars = if steps.is_empty() { 0.0 } else { BARS_W + 10.0 };
        let knobs = source_knobs(&m.source);
        let own = bars + knobs.len() as f32 * cell.x;
        let note = if m.links.is_empty() { 230.0 } else { m.links.len() as f32 * (cell.x + 6.0) };
        let (whole, _) = ui.allocate_exact_size(Vec2::new(own + 24.0 + note, cell.y), Sense::hover());
        let mut x = whole.left();
        if !steps.is_empty() {
            step_bars(ui, Rect::from_min_size(whole.min + Vec2::new(0.0, 6.0), Vec2::new(BARS_W, 68.0)), steps, pd);
            x += bars;
        }
        for p in &knobs {
            pd.knob(ui, Rect::from_min_size(Pos2::new(x, whole.top()), cell), p, None, &p.name, Size::Small);
            x += cell.x;
        }
        x += 12.0;
        let (top, bottom) = (whole.top() + 6.0, whole.bottom() - 8.0);
        faces::engraved(ui.painter(), Pos2::new(x, top), Pos2::new(x, bottom), pd.skin);
        x += 12.0;
        if m.links.is_empty() {
            let f = paint::font(ui.ctx(), "label", 11.5);
            let ink = pd.skin.text(pd.skin.ink, 0.75);
            let text = "It moves nothing yet. Right-click a knob on an effect and choose Modulate.";
            let g = ui.painter().layout(text.into(), f, ink, 200.0);
            ui.painter().galley(Pos2::new(x + 4.0, whole.center().y - g.size().y / 2.0), g, ink);
        }
        for (i, l) in m.links.iter().enumerate() {
            let (name, full) = part_name(parts, l.key, l.param);
            let d = l.depth * 100.0;
            let p = knob(DEPTH + i as u32, &format!("{full} depth"), (-100.0, 100.0), 25.0, d, format!("{d:+.0} %"));
            let at = Rect::from_min_size(Pos2::new(x, whole.top()), Vec2::new(cell.x + 6.0, cell.y));
            let resp = pd.knob(ui, at, &p, None, &name, Size::Small);
            resp.context_menu(|ui| {
                ui.label(RichText::new(&full).small().weak());
                if ui.button("Unlink").clicked() {
                    gone = Some(i);
                }
            });
            x += cell.x + 6.0;
        }
    });
    gone
}

/// The steps of a sequencer: drawn with the pointer, or each set by itself
/// from the keyboard or a screen reader.
fn step_bars(ui: &mut Ui, r: Rect, steps: &[f32], pd: &mut Desk) {
    paint::oled_well(ui.painter(), r, pd.skin);
    let area = r.shrink2(Vec2::new(7.0, 6.0));
    let w = area.width() / steps.len() as f32;
    let whole = ui.interact(r, pd.id.with("bars"), Sense::click_and_drag());
    let bar = |i: usize, v: f32| {
        let left = area.left() + i as f32 * w;
        let top = area.bottom() - (area.height() * v).max(1.5);
        Rect::from_min_max(Pos2::new(left + 1.0, top), Pos2::new(left + w - 1.0, area.bottom()))
    };
    if let (true, Some(at)) = (whole.dragged() || whole.clicked(), whole.interact_pointer_pos()) {
        let i = (((at.x - area.left()) / w).max(0.0) as usize).min(steps.len() - 1);
        let v = ((area.bottom() - at.y) / area.height()).clamp(0.0, 1.0);
        pd.out.push(Change::Set { param: STEP + i as u32, value: f64::from(v * 100.0) });
    }
    for (i, v) in steps.iter().enumerate() {
        let lane = Rect::from_min_size(Pos2::new(area.left() + i as f32 * w, r.top()), Vec2::new(w, r.height()));
        let resp = ui.interact(lane, pd.id.with(("step", i)), Sense::hover());
        let name = format!("Step {}", i + 1);
        pd.announce(ui, &resp, &knob(STEP + i as u32, &name, (0.0, 100.0), 0.0, v * 100.0, percent(*v)));
        let lit = if resp.contains_pointer() { 1.0 } else { 0.8 };
        ui.painter().rect_filled(bar(i, *v), CornerRadius::same(1), paint::alpha(pd.skin.oled, lit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::ModLink;

    #[test]
    fn nothing_on_the_plate_overlaps_or_leaves_it_at_any_width() {
        for w in (300..1_100).step_by(9).map(|w| w as f32) {
            let a = arrange(w);
            let all: Vec<Rect> = a.macros.iter().chain(&a.tiles).copied().collect();
            assert_eq!(all.len(), MACROS + MAX_MODULATORS);
            for (i, r) in all.iter().enumerate() {
                assert!(r.left() >= -0.1 && r.right() <= w + 0.1 && r.bottom() <= a.height + 0.1, "{w}: {i} at {r:?}");
                for other in &all[..i] {
                    assert!(!r.shrink(0.1).intersects(*other), "{w}: {r:?} on {other:?}");
                }
            }
        }
    }

    #[test]
    fn every_knob_of_a_modulator_sets_what_it_says_and_stays_valid() {
        for source in wires::sources() {
            let link = ModLink { key: 1, param: 2, depth: 0.5 };
            let m = Modulator { on: true, source, links: vec![link] };
            for p in source_knobs(&m.source) {
                for v in [p.min, p.max] {
                    let t = turned(&m, p.id, v);
                    t.check().unwrap_or_else(|e| panic!("{} at {v}: {e}", p.name));
                    let read = source_knobs(&t.source).into_iter().find(|q| q.id == p.id).unwrap().value;
                    assert!((read - v).abs() < 1e-3 * v.abs().max(1.0), "{}: {read} for {v}", p.name);
                }
            }
            assert_eq!(turned(&m, DEPTH, -40.0).links[0].depth, -0.4);
            assert_eq!(turned(&m, DEPTH + 5, -40.0), m, "a link that is gone");
            for v in trace(&m.source, 97) {
                assert!((0.0..=1.0).contains(&v), "{:?}: {v}", m.source);
            }
        }
    }

    #[test]
    fn more_steps_go_on_with_the_pattern_and_one_is_drawn_by_itself() {
        let source = ModSource::Steps { steps: vec![0.1, 0.9], rate_hz: 1.0, smoothing: 0.0 };
        let m = Modulator { on: true, source, links: vec![] };
        let steps = |m: Modulator| match m.source {
            ModSource::Steps { steps, .. } => steps,
            _ => panic!(),
        };
        assert_eq!(steps(turned(&m, COUNT, 5.0)), [0.1, 0.9, 0.1, 0.9, 0.1]);
        assert_eq!(steps(turned(&m, STEP + 1, 30.0)), [0.1, 0.3]);
    }
}
