//! The faceplates of the rack's effects. Given an effect's name, its
//! parameters, its levels and the time, a faceplate is drawn and what the
//! user changed on it comes back; nothing here knows the engine.
//!
//! - `plan`: which plate each built-in has (a table).
//! - `layout`: where its screen and controls go at a given width.
//! - `travel`: how a parameter lies along a knob, and reading typed values.
//! - `controls`: the knobs, keys, latches and readouts.
//! - `glass`: what the live screens are drawn with; `everyday` and
//!   `experimental` hold one screen per built-in.
//! - `hosted`: the plate every CLAP and VST3 plugin gets.
//! - `picture`: the picture a unit is known by.

pub mod controls;
mod everyday;
mod experimental;
pub mod glass;
mod hosted;
pub mod layout;
pub mod picture;
pub mod plan;
pub mod travel;

use std::borrow::Cow;

use confluence_api::{Command, ControlTarget, EffectPresetInfo, ParamState, PluginStatus};
use confluence_builtin::EffectInfo;
use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, Id, Mesh, Painter, Pos2, Rect, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, WidgetType,
};

use self::controls::{Desk, Hands};
use self::glass::{Curves, Glass, Pulse};
use self::picture::{Lean, Light, Portrait};
use self::plan::Plan;
use crate::gear::motion::{Motion, SETTLE};
use crate::gear::skins::{self, GearSkin, RED};
use crate::gear::{lit, paint};
use crate::presets_menu::{self, PresetAct};
use crate::wires::{self, On, Wires};

/// The rack ears either side of a plate, its header, and the margin round
/// its body.
pub const EAR: f32 = 20.0;
const HEAD: f32 = 42.0;
const PAD: f32 = 12.0;

/// How high a folded unit is.
pub const SLIM: f32 = 48.0;
/// The column a wide plate's picture stands in, and the narrowest plate that
/// has one; on a narrower plate the picture is in the header.
const COLUMN: f32 = 158.0;
const COLUMN_FROM: f32 = 780.0;

/// One effect in a rack, as its faceplate shows it.
pub struct Unit<'a> {
    /// What tells it from every other unit on the screen: its bus and its key
    /// in the chain.
    pub key: (u32, u32),
    pub name: &'a str,
    pub vendor: &'a str,
    /// A plugin's file.
    pub path: &'a str,
    /// Its id in that file.
    pub id: &'a str,
    /// The built-in it is; `None` for a CLAP or VST3 plugin.
    pub effect: Option<&'static EffectInfo>,
    pub params: Cow<'a, [ParamState]>,
    pub status: &'a PluginStatus,
    /// In samples.
    pub latency: u32,
    pub has_editor: bool,
    pub editor_open: bool,
    /// Its place in a chain (`None`: an engine whose buses hold one effect).
    pub place: Option<Place<'a>>,
    /// What else can move its parameters (`None`: this engine has none of it).
    pub wires: Option<Wires<'a>>,
}

/// A unit's place in its bus's chain, and what can be done with it there.
pub struct Place<'a> {
    pub at: usize,
    pub of: usize,
    pub bypassed: bool,
    /// The presets for this type of effect.
    pub presets: Vec<&'a EffectPresetInfo>,
}

/// A unit being dragged by its header: its bus and key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grip(pub u32, pub u32);

/// What is drawn under the pointer while an effect is dragged.
#[derive(Clone)]
pub struct Carried {
    pub name: String,
    pub who: Portrait,
    /// Its key in the gallery's library (empty for a unit already in a rack).
    pub key: String,
    /// Where it was taken from.
    pub from: Rect,
}

impl Carried {
    pub fn put(self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(Id::new("rack-carried"), self));
    }

    pub fn get(ctx: &egui::Context) -> Option<Carried> {
        ctx.data(|d| d.get_temp(Id::new("rack-carried")))
    }
}

/// The loudest channel going in and coming out, in dBFS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub input: f32,
    pub output: f32,
}

impl Levels {
    pub const SILENT: Levels = Levels { input: -90.0, output: -90.0 };
}

/// What the user did on a faceplate.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Set {
        param: u32,
        value: f64,
    },
    ShowEditor,
    HideEditor,
    Unload,
    Bypass(bool),
    /// To this place in the chain.
    Move(usize),
    Duplicate,
    /// It was pressed: the keyboard acts on it from here on.
    Select,
    /// Another effect is wanted in its place.
    Replace,
    Preset(PresetAct),
    /// Ties a control to a macro, a modulator or a MIDI control, or unties it.
    Wire(Command),
}

/// What a faceplate keeps from frame to frame.
#[derive(Default)]
pub struct Memory {
    pub pulse: Pulse,
    pub curves: Curves,
    hands: Hands,
    page: usize,
    search: String,
    /// The name a preset is being saved under.
    naming: String,
    /// Shown as a strip: its picture, name, levels and switch.
    pub folded: bool,
    /// How far it is folded, 0..1.
    fold: f32,
    /// The keyboard acts on it.
    pub chosen: bool,
    /// When it came into the rack, if that was seen.
    pub landed: Option<f64>,
    /// Where its picture was last drawn.
    pub window: Option<Rect>,
    /// It has just come: it opens from a strip.
    arriving: bool,
}

impl Memory {
    pub fn arrive(&mut self) {
        self.arriving = true;
    }
}

/// What every plate in a rack is drawn with.
pub struct Bench<'a> {
    pub skin: &'a GearSkin,
    pub motion: &'a mut Motion,
    /// The engine's sample rate: the curves are the ones it runs.
    pub sample_rate: f32,
}

impl Unit<'_> {
    pub fn plan(&self) -> Option<&'static Plan> {
        self.effect.and_then(|e| plan::plan(e.name))
    }

    fn bypassed(&self) -> bool {
        self.place.as_ref().is_some_and(|p| p.bypassed)
    }

    pub fn accent(&self) -> Color32 {
        self.plan().map_or_else(|| picture::maker_color(self.vendor), |p| p.accent)
    }

    pub fn portrait(&self) -> Portrait {
        match self.effect {
            Some(e) => Portrait::effect(e),
            None => Portrait::plugin(self.path, self.id, self.name, self.vendor),
        }
    }

    fn specs(&self) -> &'static [confluence_builtin::ParamSpec] {
        self.effect.map_or(&[], |e| e.params)
    }

    fn arranged(&self, plan: &Plan, width: f32) -> layout::Arranged {
        layout::arrange(plan.form, plan.screen_h, &plan.blocks(&self.params, self.specs()), width)
    }
}

/// The body's width on a plate `width` wide.
fn body_width(width: f32) -> f32 {
    (width - 2.0 * (EAR + PAD) - column(width)).max(120.0)
}

fn column(width: f32) -> f32 {
    if width >= COLUMN_FROM {
        COLUMN
    } else {
        0.0
    }
}

/// How high `unit`'s plate is when it is `width` wide.
pub fn height(unit: &Unit, memory: &Memory, width: f32) -> f32 {
    let w = body_width(width);
    let body = match unit.plan() {
        Some(plan) if !unit.params.is_empty() => unit.arranged(plan, w).height,
        _ => hosted::height(unit, &memory.search, w),
    };
    let full = HEAD + body + PAD;
    full + (SLIM - full) * memory.fold
}

/// Draws `unit`'s faceplate across `width` and returns what was done on it.
pub fn show(
    ui: &mut Ui,
    width: f32,
    unit: &Unit,
    levels: Levels,
    memory: &mut Memory,
    bench: &mut Bench,
) -> Vec<Change> {
    let id = Id::new(("faceplate", unit.key));
    let from = if std::mem::take(&mut memory.arriving) || memory.folded { 1.0 } else { 0.0 };
    let to = if memory.folded { 1.0 } else { 0.0 };
    memory.fold = bench.motion.spring_from(id.with("fold"), from, to, SETTLE).clamp(0.0, 1.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, height(unit, memory, width)), Sense::hover());
    let accent = bench.skin.muted(unit.accent());
    let skin = bench.skin.for_device(Some(accent));
    let v: Vec<f64> = unit.params.iter().map(|p| p.value).collect();
    let (input, _) = bench.motion.ppm(id.with("in"), levels.input);
    let (output, _) = bench.motion.ppm(id.with("out"), levels.output);
    let rate = unit.effect.map_or(0.0, |e| everyday::lfo_rate(e.name, &v));
    let still = bench.motion.reduce;
    memory.pulse.step(bench.motion.now(), (levels.input, levels.output), rate, still);
    let present = glass::present((levels.input, levels.output));
    // Bypassed, its lights go down and come up again.
    let power = bench.motion.decay(id.with("power"), if unit.bypassed() { 0.0 } else { 1.0 }, 0.14);
    let glow = bench.motion.phosphor(id.with("glow"), if present && !unit.bypassed() { 1.0 } else { 0.0 }, 0.25);
    if !ui.is_rect_visible(r.expand(24.0)) {
        // Scrolled out of sight: its clocks go on, nothing is drawn.
        memory.window = None;
        return Vec::new();
    }
    let mut out = Vec::new();
    let plate_resp = ui.interact(r, id.with("plate"), Sense::click());
    if plate_resp.clicked() {
        out.push(Change::Select);
    }
    let born = memory.landed.map_or(0.0, |at| 1.0 - bench.motion.since(at, 0.9));
    let level = paint::meter_frac(output) * power;
    let ease = |what: &str, on: bool| ui.ctx().animate_bool_with_time(id.with(what), on, 0.16);
    let stand = Stand {
        hover: ease("near", ui.rect_contains_pointer(r)),
        chosen: ease("chosen", memory.chosen),
        power,
        level,
        born,
    };
    // Dark, the accent goes grey with everything it lights.
    let seen = paint::mix(paint::mix(skin.p2, skin.ink, 0.30), accent, power);
    glass_plate(ui.painter(), r, &skin, accent, stand);
    let fold = memory.fold;
    let column = column(width) * (1.0 - fold);
    memory.window = Some(window(ui, r, column, fold, unit, (input, output), stand, &skin, &mut out));
    let body = Rect::from_min_size(
        r.min + Vec2::new(EAR + PAD + column, HEAD),
        Vec2::new(body_width(width), (r.height() - HEAD - PAD).max(0.0)),
    );
    memory.hands.touched = None;
    let Memory { pulse, curves, hands, page, search, naming, folded, .. } = memory;
    if fold < 0.98 {
        let mut inside = ui.new_child(egui::UiBuilder::new().id_salt(id.with("body")).max_rect(body));
        if fold > 0.0 {
            inside.set_clip_rect(ui.clip_rect().intersect(Rect::from_min_max(r.min, r.max - Vec2::new(0.0, 4.0))));
            inside.set_opacity(1.0 - fold);
        }
        let ui = &mut inside;
        let wires = unit.wires.map(|w| (w, On::Effect(unit.key.1)));
        let mut desk = Desk { skin: &skin, accent: seen, motion: bench.motion, hands, out: &mut out, id, wires };
        match unit.plan() {
            Some(plan) if !unit.params.is_empty() => {
                let a = unit.arranged(plan, body.width());
                let well = a.screen.translate(body.min.to_vec2());
                paint::oled_well(ui.painter(), well, &skin);
                let mut glass = Glass {
                    p: ui.painter().with_clip_rect(well.shrink(3.0).intersect(ui.clip_rect())),
                    r: well.shrink2(Vec2::new(10.0, 9.0)),
                    accent: seen,
                    params: &unit.params,
                    v: &v,
                    sample_rate: bench.sample_rate.max(8_000.0),
                    input,
                    output,
                    glow,
                    pulse,
                    curves,
                    plain: false,
                };
                screen(plan.name, ui, &mut glass, &mut desk);
                glare(ui.painter(), well, &skin);
                for g in &a.groups {
                    title(ui.painter(), g.head.translate(body.min.to_vec2()), g.title, &skin);
                    for (param, cell) in &g.cells {
                        let Some(p) = unit.params.iter().find(|p| p.id == *param) else { continue };
                        let spec = unit.specs().iter().find(|s| s.id == *param);
                        let Some(c) = plan.control(*param) else { continue };
                        desk.control(ui, cell.translate(body.min.to_vec2()), p, spec, c.label, c.size);
                    }
                }
            }
            _ => hosted::body(ui, body, unit, page, search, &mut desk),
        }
        if power < 0.99 {
            // Still there to be read and turned, but plainly out of the path.
            let veil = Rect::from_min_max(body.min - Vec2::new(4.0, 2.0), body.max + Vec2::new(PAD - 3.0, PAD - 5.0));
            let dark = paint::alpha(skin.p3, 0.50 * (1.0 - power));
            ui.painter().rect_filled(veil, CornerRadius::same(5), dark);
        }
    }
    let touched = hands.touched;
    let meters = column < COLUMN * 0.5;
    let left = r.left() + EAR + PAD + column.max(HEAD_ART.x + 10.0);
    header(ui, r, left, unit, (input, output, glow), meters, touched, (naming, folded), &skin, &mut out);
    out
}

/// A unit's live screen by itself, in `r`: what the effect is doing, without
/// its controls. Nothing on it can be moved. False for an effect that has
/// no screen of its own.
pub fn miniature(ui: &mut Ui, r: Rect, unit: &Unit, levels: Levels, memory: &mut Memory, bench: &mut Bench) -> bool {
    let id = Id::new(("miniature", unit.key));
    let v: Vec<f64> = unit.params.iter().map(|p| p.value).collect();
    let (input, _) = bench.motion.ppm(id.with("in"), levels.input);
    let (output, _) = bench.motion.ppm(id.with("out"), levels.output);
    let rate = unit.effect.map_or(0.0, |e| everyday::lfo_rate(e.name, &v));
    memory.pulse.step(bench.motion.now(), (levels.input, levels.output), rate, bench.motion.reduce);
    let present = glass::present((levels.input, levels.output)) && !unit.bypassed();
    let glow = bench.motion.phosphor(id.with("glow"), if present { 1.0 } else { 0.0 }, 0.25);
    let Some(plan) = unit.plan().filter(|_| !unit.params.is_empty()) else { return false };
    let Memory { pulse, curves, hands, .. } = memory;
    let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    let mut glass = Glass {
        p,
        r: r.shrink2(r.size() * 0.05),
        accent: bench.skin.muted(unit.accent()),
        params: &unit.params,
        v: &v,
        sample_rate: bench.sample_rate.max(8_000.0),
        input,
        output,
        glow,
        pulse,
        curves,
        // The tuner is only its letters.
        plain: plan.name != "tuner",
    };
    let mut out = Vec::new();
    let accent = bench.skin.muted(unit.accent());
    let mut desk = Desk { skin: bench.skin, accent, motion: bench.motion, hands, out: &mut out, id, wires: None };
    let mut still = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(id));
    still.disable();
    screen(plan.name, &mut still, &mut glass, &mut desk);
    true
}

/// The picture in a header.
const HEAD_ART: Vec2 = Vec2::new(58.0, 34.0);

/// How a plate stands: every value 0..1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stand {
    pub hover: f32,
    pub chosen: f32,
    /// Its lights: 0 when it is bypassed.
    pub power: f32,
    /// How loud what comes out of it is.
    pub level: f32,
    /// 1 as it lands in the rack, 0 soon after.
    pub born: f32,
}

/// The unit's picture behind glass, as bright as its signal, and its levels
/// under it where there is room. Returns where the picture is.
#[allow(clippy::too_many_arguments)]
fn window(
    ui: &Ui,
    r: Rect,
    column: f32,
    fold: f32,
    unit: &Unit,
    (input, output): (f32, f32),
    st: Stand,
    s: &GearSkin,
    out: &mut Vec<Change>,
) -> Rect {
    let head = Rect::from_min_size(r.min + Vec2::new(EAR + PAD - 3.0, (HEAD - HEAD_ART.y) / 2.0 + 2.0), HEAD_ART);
    let art = if column > 1.0 {
        let (w, tall) = (COLUMN - 12.0, r.height() - 22.0);
        let meters = if tall >= 150.0 { 46.0 } else { 0.0 };
        let big =
            Rect::from_min_size(r.min + Vec2::new(EAR + 9.0, 11.0), Vec2::new(w, (tall - meters).clamp(20.0, 186.0)));
        let k = fold * fold;
        Rect::from_min_max(big.min + (head.min - big.min) * k, big.max + (head.max - big.max) * k)
    } else {
        head
    };
    let id = Id::new(("faceplate-art", unit.key));
    let resp = ui.interact(art, id, Sense::click());
    if resp.clicked() {
        out.push(Change::Select);
    }
    let accent = s.muted(unit.accent());
    let near = ui.ctx().animate_bool_with_time(id.with("near"), ui.rect_contains_pointer(art), 0.18);
    let pointer = ui.ctx().pointer_hover_pos();
    let radius = if art.width() > 90.0 { 10.0 } else { 6.0 };
    let p = ui.painter();
    let shine = st.power * (0.10 + 0.55 * st.level + 0.20 * near) + 0.8 * st.born;
    let mut b = lit::Batch::new();
    b.recess(art.expand(3.0), radius + 3.0, 4.0, lit::Material::matte(skins::shift(s.p3, -0.6)));
    b.glow(art, radius, art.height() * 0.32, accent, shine);
    b.paint(p);
    lit::light(
        ui.ctx(),
        art.center(),
        70.0,
        accent,
        (0.08 + 0.30 * st.level) * st.power + 0.6 * st.born,
        art.width() * 1.8,
    );
    let mut lean = Lean::toward(art, pointer, near * 0.6);
    lean.grow = 1.0;
    let light = Light {
        power: st.power * (0.88 + 0.42 * st.level + 0.12 * near) + 0.3 * st.born,
        fade: 1.0,
        foot: 0.0,
        zoom: (art.width() / art.height()).min(1.0),
        whole: false,
    };
    picture::paint(p, art, radius, &Lean { turn: Vec2::ZERO, ..lean }, &unit.portrait(), light);
    let mut b = lit::Batch::new();
    let dark = paint::mix(accent, Color32::BLACK, 0.8);
    b.pane(art, radius, dark, 0.12, accent, st.power * (1.0 + 1.2 * st.level + near), near);
    b.glass(art, radius, 1.0);
    b.paint(p);
    picture::glint(p, art, radius, &Lean { turn: lean.turn, grow: 1.0, ..lean }, pointer, near * 0.8);
    if unit.place.is_some() && near > 0.02 && art.width() > 90.0 {
        // A way to put another effect in its place.
        let key = Rect::from_center_size(Pos2::new(art.center().x, art.bottom() - 18.0), Vec2::new(76.0, 22.0));
        let swap = ui.interact(key, id.with("swap"), Sense::click());
        swap.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Replace {}", unit.name)));
        if swap.clicked() {
            out.push(Change::Replace);
        }
        let mut b = lit::Batch::new();
        b.fade(near);
        paint::glass_key(&mut b, key, 11.0, s, paint::touch(ui.ctx(), &swap), None);
        b.paint(p);
        let f = paint::font(ui.ctx(), "label-bold", 11.0);
        p.text(key.center(), Align2::CENTER_CENTER, "Replace", f, paint::alpha(s.ink, near));
    }
    let foot = Rect::from_min_max(Pos2::new(art.left(), art.bottom() + 8.0), Pos2::new(art.right(), r.bottom() - 9.0));
    if column > COLUMN * 0.9 && foot.height() >= 30.0 {
        let row = (foot.height() / 2.0).min(22.0);
        for (i, (name, db)) in [("IN", input), ("OUT", output)].into_iter().enumerate() {
            let y = foot.top() + row * (i as f32 + 0.5);
            let bar = Rect::from_min_max(Pos2::new(foot.left() + 28.0, y - 4.0), Pos2::new(foot.right(), y + 4.0));
            ladder(p, bar, db, accent, st.power);
            let at = Pos2::new(foot.left() + 1.0, y);
            paint::etched_text(p, at, Align2::LEFT_CENTER, name, s, s.ink, 9.5, true, 0.08, 0.7);
        }
    }
    art
}

/// A level as a row of small lamps in `color`, amber and red at the top.
pub fn ladder(p: &Painter, r: Rect, db: f32, color: Color32, power: f32) {
    let n = (r.width() / 6.0).floor().max(6.0);
    let (step, on) = (r.width() / n, paint::meter_frac(db) * n);
    let hue = |i: f32| match i / n {
        x if x >= paint::meter_frac(-3.0) => Color32::from_rgb(0xff, 0x45, 0x38),
        x if x >= paint::meter_frac(-12.0) => Color32::from_rgb(0xff, 0xb8, 0x2e),
        _ => color,
    };
    let dark = Color32::from_rgb(0x0a, 0x0b, 0x0f);
    let mut b = lit::Batch::new();
    b.recess(r.expand(2.0), 3.0, 2.0, lit::Material::matte(dark));
    for i in 0..n as usize {
        let i = i as f32;
        let k = ((on - i).clamp(0.0, 1.0) * 1.2).min(1.0) * power;
        let c = Rect::from_min_size(Pos2::new(r.left() + i * step + 0.7, r.top()), Vec2::new(step - 1.4, r.height()));
        let seat = lit::Material::plastic(paint::mix(hue(i), dark, 0.80));
        b.lamp(c, 1.0, 1.0, 0.8, seat, hue(i), k, 1.0);
    }
    if on > 0.2 {
        let lit = Rect::from_min_max(r.min, Pos2::new(r.left() + r.width() * (on / n).min(1.0), r.bottom()));
        b.glow(lit, 2.0, 8.0, color, 0.24 * power);
    }
    b.paint(p);
}

/// The screen of the built-in registered as `name`.
fn screen(name: &str, ui: &mut Ui, g: &mut Glass, desk: &mut Desk) {
    match name {
        "equalizer" => everyday::equalizer(ui, g, desk),
        "compressor" => everyday::compressor(ui, g, desk),
        "noise-gate" => everyday::noise_gate(ui, g, desk),
        "limiter" => everyday::limiter(ui, g, desk),
        "drive" => everyday::drive(ui, g, desk),
        "chorus" => everyday::chorus(ui, g, desk),
        "phaser" => everyday::phaser(ui, g, desk),
        "tremolo" => everyday::tremolo(ui, g, desk),
        "amp" => everyday::amp(ui, g, desk),
        "tuner" => everyday::tuner(ui, g, desk),
        "prism-shifter" => experimental::prism(ui, g, desk),
        "membrane-reverb" => experimental::membrane(ui, g, desk),
        "tesseract-delay" => experimental::tesseract(ui, g, desk),
        "orbit-spatial" => experimental::orbit(ui, g, desk),
        "infinity-comb" => experimental::infinity_comb(ui, g, desk),
        "choir-of-one" => experimental::choir(ui, g, desk),
        "morphing-ladder" => experimental::ladder(ui, g, desk),
        "variable-tape" => experimental::tape(ui, g, desk),
        "shards" => experimental::shards(ui, g, desk),
        "impact" => experimental::impact(ui, g, desk),
        "matrix-mutator" => experimental::mutator(ui, g, desk),
        "grain-constellation" => experimental::grains(ui, g, desk),
        "spectral-memory" => experimental::memory(ui, g, desk),
        "mimic" => experimental::mimic(ui, g, desk),
        _ => {}
    }
}

/// The narrowest plate with a pill of its own for taking the unit out.
const ROOMY: f32 = 640.0;

/// The header: the signal lamp, the name, what the hand is on, the levels
/// and what can be done with the unit. The unit is dragged by it.
#[allow(clippy::too_many_arguments)]
fn header(
    ui: &mut Ui,
    r: Rect,
    left: f32,
    unit: &Unit,
    (input, output, glow): (f32, f32, f32),
    meters: bool,
    touched: Option<u32>,
    (naming, folded): (&mut String, &mut bool),
    s: &GearSkin,
    out: &mut Vec<Change>,
) {
    let y = r.top() + HEAD / 2.0 + 2.0;
    let right = r.right() - EAR - PAD;
    let ok = *unit.status == PluginStatus::Running;
    let (lamp, lit) = if ok { (s.muted(unit.accent()), glow) } else { (RED, 1.0) };
    paint::led_glow(ui.painter(), Pos2::new(left + 6.0, y), s, lamp, lit);

    // From the right: what can be done, the levels, the display.
    let mut x = right;
    let row = Rect::from_min_max(Pos2::new(left + 120.0, y - 12.0), Pos2::new(right, y + 12.0));
    let mut buttons =
        ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    buttons.spacing_mut().item_spacing.x = 6.0;
    paint::compact_pills(&mut buttons, |ui| {
        let roomy = unit.place.is_none() || r.width() >= ROOMY;
        if unit.place.is_some() {
            let (k, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            let what = format!("{} {}", if *folded { "Unfold" } else { "Fold" }, unit.name);
            if paint::chevron_button(ui, k, !*folded, &what, s).clicked() {
                *folded = !*folded;
            }
        }
        if roomy && paint::pill_labeled(ui, "Unload", &format!("Unload {}", unit.name), s).clicked() {
            out.push(Change::Unload);
        }
        if let Some(p) = &unit.place {
            place(ui, unit, p, roomy, naming, s, out);
        }
        if unit.has_editor {
            if unit.editor_open && paint::pill_labeled(ui, "Close", "Close editor", s).clicked() {
                out.push(Change::HideEditor);
            }
            let front = unit.editor_open;
            let (label, what) =
                if front { ("To front", "Bring editor to front") } else { ("Open editor", "Open editor") };
            if paint::pill_labeled(ui, label, what, s).clicked() {
                out.push(Change::ShowEditor);
            }
        }
    });
    x -= right - buttons.min_rect().left() + 12.0;
    let room = x - left;
    if meters && room > 380.0 {
        for (name, db) in [("OUT", output), ("IN", input)] {
            let w = (room * 0.13).clamp(54.0, 110.0);
            let bar = Rect::from_min_max(Pos2::new(x - w, y - 4.0), Pos2::new(x, y + 4.0));
            ladder(ui.painter(), bar, db, s.muted(unit.accent()), if unit.bypassed() { 0.25 } else { 1.0 });
            let tag = Pos2::new(bar.left() - 6.0, y);
            let drawn =
                paint::etched_text(ui.painter(), tag, Align2::RIGHT_CENTER, name, s, s.ink, 9.5, true, 0.08, 0.6);
            x = drawn.left() - 10.0;
        }
    }
    let quiet = touched.is_none() && *unit.status == PluginStatus::Running && unit.latency == 0 && !unit.bypassed();
    // A folded unit with nothing to say has more room for its name.
    if room > if *folded && quiet { 640.0 } else { 260.0 } {
        let w = (room * 0.30).clamp(110.0, 176.0);
        let display = Rect::from_min_max(Pos2::new(x - w, y - 11.0), Pos2::new(x, y + 11.0));
        let learning = unit.wires.is_some_and(|w| w.learns_on(unit.key.1));
        let (text, ink) = match (touched.and_then(|id| unit.params.iter().find(|p| p.id == id)), unit.status) {
            _ if learning => ("Move a MIDI control".into(), s.muted(unit.accent())),
            (Some(p), _) => (format!("{} {}", p.name, p.text), s.muted(unit.accent())),
            (None, _) if unit.bypassed() => ("Bypassed".into(), paint::alpha(s.muted(unit.accent()), 0.6)),
            (None, PluginStatus::Running) if unit.latency == 0 => {
                ("No latency".into(), paint::alpha(s.muted(unit.accent()), 0.6))
            }
            (None, PluginStatus::Running) => {
                (format!("Latency {}", unit.latency), paint::alpha(s.muted(unit.accent()), 0.6))
            }
            (None, _) => ("Not running".into(), RED),
        };
        paint::oled_line(ui.painter(), display, s, &text, paint::OLED_S, ink);
        x = display.left() - 10.0;
    }
    let name = Pos2::new(left + 20.0, y);
    let f = paint::font(ui.ctx(), "label-bold", 15.0);
    let drawn = paint::truncated(ui.painter(), name, Align2::LEFT_CENTER, unit.name, f, s.ink, x - name.x);
    let grip = unit.place.is_some();
    let area = if grip { Rect::from_min_max(r.min, Pos2::new(x, r.top() + HEAD)) } else { drawn };
    let sense = if grip { Sense::click_and_drag() } else { Sense::hover() };
    let label = ui.interact(area, Id::new(("faceplate-name", unit.key)), sense);
    if grip {
        if label.clicked() {
            out.push(Change::Select);
        }
        if label.double_clicked() {
            *folded = !*folded;
        }
        if label.dragged() {
            label.dnd_set_drag_payload(Grip(unit.key.0, unit.key.1));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let who = unit.portrait();
            Carried { name: unit.name.to_string(), who, key: String::new(), from: r }.put(ui.ctx());
            ui.painter().rect_filled(r, CornerRadius::same(8), paint::alpha(s.ground, 0.62));
        } else if label.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }
    label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{} faceplate", unit.name)));
    let free = x - drawn.right() - 10.0;
    if free > 60.0 && !unit.vendor.is_empty() {
        let at = Pos2::new(drawn.right() + 10.0, y + 1.0);
        let f = paint::font(ui.ctx(), "label", 11.0);
        paint::truncated(ui.painter(), at, Align2::LEFT_CENTER, unit.vendor, f, s.text(s.ink, 0.6), free);
    }
}

/// The pills a unit in a chain has: on or bypassed, its presets, and a menu.
/// Laid out from the right.
fn place(ui: &mut Ui, unit: &Unit, p: &Place, roomy: bool, naming: &mut String, s: &GearSkin, out: &mut Vec<Change>) {
    let more = paint::pill_labeled(ui, "\u{2022}\u{2022}\u{2022}", &format!("More for {}", unit.name), s);
    egui::Popup::menu(&more).show(|ui| {
        ui.set_min_width(150.0);
        if ui.add_enabled(p.at > 0, egui::Button::new("Move up")).clicked() {
            out.push(Change::Move(p.at - 1));
        }
        if ui.add_enabled(p.at + 1 < p.of, egui::Button::new("Move down")).clicked() {
            out.push(Change::Move(p.at + 1));
        }
        if ui.add_enabled(p.of < confluence_api::MAX_CHAIN, egui::Button::new("Duplicate")).clicked() {
            out.push(Change::Duplicate);
        }
        if ui.button("Replace\u{2026}").clicked() {
            out.push(Change::Replace);
        }
        if !roomy && ui.button("Unload").clicked() {
            out.push(Change::Unload);
        }
    });
    let presets = paint::pill_labeled(ui, "Presets", &format!("Presets for {}", unit.name), s);
    let items: Vec<_> = p
        .presets
        .iter()
        .map(|i| presets_menu::Item { name: &i.name, factory: i.factory, about: String::new() })
        .collect();
    let can_save = *unit.status == PluginStatus::Running;
    out.extend(presets_menu::show(&presets, &items, can_save, naming).map(Change::Preset));
    let on = paint::pill_latched(ui, "On", &format!("{} on", unit.name), !p.bypassed, s);
    if on.clicked() {
        out.push(Change::Bypass(!p.bypassed));
    }
    if let Some(w) = &unit.wires {
        let mut done = Vec::new();
        on.context_menu(|ui| {
            ui.label(egui::RichText::new("Bypass").small().weak());
            wires::midi_menu(ui, w, ControlTarget::Bypass { effect: w.effect(unit.key.1) }, &mut done);
        });
        out.extend(done.into_iter().map(Change::Wire));
    }
}

/// A group's engraved title between two rules.
pub fn title(p: &Painter, r: Rect, text: &str, s: &GearSkin) {
    if text.is_empty() {
        return;
    }
    let drawn = paint::etched_text(
        p,
        r.center() - Vec2::new(0.0, 1.0),
        Align2::CENTER_CENTER,
        &text.to_uppercase(),
        s,
        s.ink,
        9.5,
        true,
        0.12,
        0.62,
    );
    let y = drawn.center().y.round() + 0.5;
    for (from, to) in [(r.left() + 6.0, drawn.left() - 7.0), (drawn.right() + 5.0, r.right() - 6.0)] {
        if to - from > 6.0 {
            engraved(p, Pos2::new(from, y), Pos2::new(to, y), s);
        }
    }
}

/// A line cut into the plate.
pub fn engraved(p: &Painter, a: Pos2, b: Pos2, s: &GearSkin) {
    let across = if a.y == b.y { Vec2::new(0.0, 1.0) } else { Vec2::new(1.0, 0.0) };
    p.line_segment([a, b], Stroke::new(1.0, Color32::from_black_alpha(if s.light() { 60 } else { 110 })));
    p.line_segment([a + across, b + across], Stroke::new(1.0, Color32::from_white_alpha((10.0 + 90.0 * s.hl) as u8)));
}

/// The face of a rack unit without a picture (see [`glass_plate`]).
pub fn plate(p: &Painter, r: Rect, s: &GearSkin) {
    let st = Stand { power: 1.0, ..Stand::default() };
    let steel = Color32::from_rgb(0x86, 0x9c, 0xc4);
    glass_plate(p, r, s, if s.light() { s.accent } else { steel }, st);
}

/// A rack unit: a pane of smoked glass with `accent` in its rim, held by a
/// metal ear with two screws at each end.
pub fn glass_plate(p: &Painter, r: Rect, s: &GearSkin, accent: Color32, st: Stand) {
    if lit::on(p.ctx()) {
        let light = s.light();
        let mut b = lit::Batch::new();
        let k = if light { 0.5 } else { 0.9 };
        let up = 0.4 * st.hover + 0.6 * st.born;
        b.shadow(r, 8.0, 16.0 + 10.0 * up, Vec2::new(4.0, 9.0 + 5.0 * up), k);
        b.glow(r, 8.0, 22.0, accent, st.power * (0.05 + 0.10 * st.level) + 0.45 * st.chosen + 0.9 * st.born);
        let m = lit::Material { metal: 0.75, rough: 0.36, ..lit::Material::brushed(paint::mix(s.p2, s.p3, 0.4)) };
        for ear in [
            Rect::from_min_max(r.min, Pos2::new(r.left() + EAR + 6.0, r.bottom())),
            Rect::from_min_max(Pos2::new(r.right() - EAR - 6.0, r.top()), r.max),
        ] {
            b.slab(ear, 6.0, 3.0, 2.8, m);
        }
        for (x, dir) in [(r.left() + EAR, 1.0), (r.right() - EAR, -1.0)] {
            for (i, y) in [r.top() + 15.0, r.bottom() - 15.0].into_iter().enumerate() {
                let c = Pos2::new(x - dir * EAR / 2.0, y);
                let hole = Rect::from_center_size(c, Vec2::splat(14.0));
                b.recess(hole, 7.0, 2.5, lit::Material::matte(skins::shift(s.p3, -0.3)));
                b.screw(c, 5.0, 0.5 + x * 0.013 + i as f32 * 1.1);
            }
        }
        let glass = r.shrink2(Vec2::new(EAR, 0.0));
        b.shadow(glass, 8.0, 5.0, Vec2::new(1.0, 2.0), 0.6 * k);
        // Deep glass in a dark finish; on a light one it is only tinted, to
        // keep its dark lettering readable.
        let body = if s.mould {
            s.p2
        } else if light {
            paint::mix(s.p1, accent, 0.10)
        } else {
            paint::mix(paint::mix(s.p2, Color32::from_rgb(0x08, 0x0a, 0x12), 0.68), accent, 0.07 * st.power)
        };
        let rim = if s.mould { paint::mix(accent, Color32::WHITE, 0.4) } else { accent };
        let rim = paint::mix(rim, Color32::WHITE, 0.55 * st.chosen);
        // On a slim plate the light of both edges meets.
        let slim = (r.height() / 130.0).clamp(0.55, 1.0);
        let edge = st.power * slim * (0.20 + 0.24 * st.level) + 0.12 * st.hover + 0.55 * st.chosen + 0.9 * st.born;
        b.pane(glass, 8.0, body, 0.95, rim, edge, if st.born > 0.0 { 1.0 - st.born } else { 0.0 });
        b.paint(p);
        if !light {
            // Its own light on the glass, strongest by the picture.
            let wash =
                Rect::from_min_max(glass.min + Vec2::new(6.0, 2.0), glass.max - Vec2::new(glass.width() * 0.35, 2.0));
            let c = paint::alpha(accent, (0.09 + 0.10 * st.level) * st.power + 0.2 * st.born);
            paint::fade(p, wash, c, Color32::TRANSPARENT, false);
        }
        return;
    }
    if st.chosen > 0.01 {
        let ring = Stroke::new(2.0, paint::alpha(on_ground(accent, s), st.chosen));
        p.rect_stroke(r.expand(2.0), CornerRadius::same(7), ring, egui::StrokeKind::Outside);
    }
    let round = CornerRadius::same(5);
    let shadow =
        egui::Shadow { offset: [0, 3], blur: 9, spread: 0, color: Color32::from_black_alpha((s.sh * 200.0) as u8) };
    p.add(shadow.as_shape(r, round));
    paint::rounded_shade(p, r, 5.0, |q, _, _| {
        let k = ((q.y - r.top()) / r.height()).clamp(0.0, 1.0);
        if k < 0.5 {
            paint::mix(s.p1, s.p2, k * 2.0)
        } else {
            paint::mix(s.p2, s.p3, k * 2.0 - 1.0)
        }
    });
    if !s.mould {
        brushed(p, r.shrink(1.0), s);
    }
    p.line_segment(
        [r.left_top() + Vec2::new(4.0, 0.75), r.right_top() + Vec2::new(-4.0, 0.75)],
        Stroke::new(1.0, Color32::from_white_alpha((34.0 + 130.0 * s.hl) as u8)),
    );
    p.line_segment(
        [r.left_bottom() + Vec2::new(4.0, -0.75), r.right_bottom() + Vec2::new(-4.0, -0.75)],
        Stroke::new(1.0, Color32::from_black_alpha((s.sh * 230.0) as u8)),
    );
    for (x, dir) in [(r.left() + EAR, 1.0), (r.right() - EAR, -1.0)] {
        engraved(p, Pos2::new(x.round() + 0.5, r.top() + 6.0), Pos2::new(x.round() + 0.5, r.bottom() - 6.0), s);
        for (i, y) in [r.top() + 17.0, r.bottom() - 17.0].into_iter().enumerate() {
            screw(p, Pos2::new(x - dir * EAR / 2.0, y), 0.5 + x * 0.013 + i as f32 * 1.1, s);
        }
    }
}

fn screw(p: &Painter, c: Pos2, turn: f32, s: &GearSkin) {
    let metal = if s.light() { Color32::from_gray(0xb8) } else { Color32::from_gray(0x78) };
    p.circle_filled(c + Vec2::new(0.0, 0.8), 6.0, Color32::from_black_alpha(120));
    p.circle_filled(c, 5.0, metal);
    p.circle_filled(c - Vec2::new(0.8, 1.0), 3.6, paint::mix(metal, Color32::WHITE, 0.28));
    p.circle_filled(c, 3.4, paint::mix(metal, Color32::WHITE, 0.08));
    let d = Vec2::angled(turn) * 3.4;
    for d in [d, d.rot90()] {
        p.line_segment([c - d, c + d], Stroke::new(1.3, Color32::from_black_alpha(165)));
    }
}

/// Fine vertical lines, the way a rack plate is brushed.
fn brushed(p: &Painter, r: Rect, s: &GearSkin) {
    const SIDE: usize = 256;
    let key = Id::new("faceplate-brush");
    let kept = p.ctx().data(|d| d.get_temp::<TextureHandle>(key));
    let texture = kept.unwrap_or_else(|| {
        let mut x: u32 = 0x9e37_79b9;
        let mut last = 0.0;
        let pixels = (0..SIDE)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                // Neighbouring lines share some of their light.
                last = 0.55 * last + 0.45 * ((x >> 24) as f32 - 128.0);
                let a = (last.abs() * 2.0).min(255.0) as u8;
                if last > 0.0 {
                    Color32::from_white_alpha(a)
                } else {
                    Color32::from_black_alpha(a)
                }
            })
            .collect();
        let t = p.ctx().load_texture("faceplate-brush", ColorImage::new([SIDE, 1], pixels), TextureOptions::LINEAR);
        p.ctx().data_mut(|d| d.insert_temp(key, t.clone()));
        t
    });
    let k = if s.light() { 0.13 } else { 0.07 };
    let tint = Color32::from_white_alpha((k * 255.0) as u8);
    // Laid side by side, one texel to a pixel.
    let side = SIDE as f32 / p.ctx().pixels_per_point();
    let mut m = Mesh::with_texture(texture.id());
    let mut x = r.left();
    while x < r.right() {
        let to = (x + side).min(r.right());
        let uv = Rect::from_min_max(Pos2::new(0.0, 0.5), Pos2::new((to - x) / side, 0.5));
        m.add_rect_with_uv(Rect::from_min_max(Pos2::new(x, r.top()), Pos2::new(to, r.bottom())), uv, tint);
        x = to;
    }
    p.add(Shape::mesh(m));
}

/// The light a screen's glass throws back: a soft band across its top.
fn glare(p: &Painter, well: Rect, s: &GearSkin) {
    let r = well.shrink(2.0);
    let h = (r.height() * 0.42).min(70.0);
    let mut m = Mesh::default();
    let k = 0.035 + 0.02 * s.hl;
    for (x, a) in [(r.left() + 6.0, 1.0), (r.right() - 6.0, 0.35)] {
        m.colored_vertex(Pos2::new(x, r.top()), paint::alpha(Color32::WHITE, k * a));
        m.colored_vertex(Pos2::new(x, r.top() + h * a), Color32::TRANSPARENT);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(Shape::mesh(m));
}

/// Readable ink for `accent` used as text on the rack's ground.
pub fn on_ground(accent: Color32, s: &GearSkin) -> Color32 {
    let mut c = accent;
    for _ in 0..14 {
        if skins::contrast(c, s.ground) >= skins::MARK_FLOOR {
            break;
        }
        c = paint::mix(c, if s.light() { Color32::BLACK } else { Color32::WHITE }, 0.10);
    }
    c
}

#[cfg(test)]
mod tests;
