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

pub mod controls;
mod everyday;
mod experimental;
pub mod glass;
mod hosted;
pub mod layout;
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
use self::plan::Plan;
use crate::gear::motion::Motion;
use crate::gear::skins::{self, GearSkin, RED};
use crate::gear::{lit, paint};
use crate::presets_menu::{self, PresetAct};
use crate::wires::{self, On, Wires};

/// The rack ears either side of a plate, its header, and the margin round
/// its body.
pub const EAR: f32 = 20.0;
const HEAD: f32 = 38.0;
const PAD: f32 = 12.0;

/// The colour of a hosted plugin's plate.
const HOSTED: Color32 = Color32::from_rgb(0x9a, 0xc4, 0xd8);

/// One effect in a rack, as its faceplate shows it.
pub struct Unit<'a> {
    /// What tells it from every other unit on the screen: its bus and its key
    /// in the chain.
    pub key: (u32, u32),
    pub name: &'a str,
    pub vendor: &'a str,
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

/// What is drawn under the pointer while something is dragged: a name and its
/// colour, in egui's memory under this id.
pub const CARRIED: &str = "rack-carried";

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
        self.plan().map_or(HOSTED, |p| p.accent)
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
    (width - 2.0 * (EAR + PAD)).max(120.0)
}

/// How high `unit`'s plate is when it is `width` wide.
pub fn height(unit: &Unit, memory: &Memory, width: f32) -> f32 {
    let w = body_width(width);
    let body = match unit.plan() {
        Some(plan) if !unit.params.is_empty() => unit.arranged(plan, w).height,
        _ => hosted::height(unit, &memory.search, w),
    };
    HEAD + body + PAD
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
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, height(unit, memory, width)), Sense::hover());
    let id = Id::new(("faceplate", unit.key));
    let accent = unit.accent();
    let skin = bench.skin.for_device(Some(accent));
    let v: Vec<f64> = unit.params.iter().map(|p| p.value).collect();
    let (input, _) = bench.motion.ppm(id.with("in"), levels.input);
    let (output, _) = bench.motion.ppm(id.with("out"), levels.output);
    let rate = unit.effect.map_or(0.0, |e| everyday::lfo_rate(e.name, &v));
    let still = bench.motion.reduce;
    memory.pulse.step(bench.motion.now(), (levels.input, levels.output), rate, still);
    let present = glass::present((levels.input, levels.output));
    let glow = bench.motion.phosphor(id.with("glow"), if present && !unit.bypassed() { 1.0 } else { 0.0 }, 0.25);
    if !ui.is_rect_visible(r.expand(24.0)) {
        // Scrolled out of sight: its clocks go on, nothing is drawn.
        return Vec::new();
    }
    let mut out = Vec::new();
    plate(ui.painter(), r, &skin);
    let body =
        Rect::from_min_size(r.min + Vec2::new(EAR + PAD, HEAD), Vec2::new(body_width(width), r.height() - HEAD - PAD));
    memory.hands.touched = None;
    let Memory { pulse, curves, hands, page, search, naming } = memory;
    let wires = unit.wires.map(|w| (w, On::Effect(unit.key.1)));
    let mut desk = Desk { skin: &skin, accent, motion: bench.motion, hands, out: &mut out, id, wires };
    match unit.plan() {
        Some(plan) if !unit.params.is_empty() => {
            let a = unit.arranged(plan, body.width());
            let well = a.screen.translate(body.min.to_vec2());
            paint::oled_well(ui.painter(), well, &skin);
            let mut glass = Glass {
                p: ui.painter().with_clip_rect(well.shrink(3.0).intersect(ui.clip_rect())),
                r: well.shrink2(Vec2::new(10.0, 9.0)),
                accent,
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
    let touched = desk.hands.touched;
    if unit.bypassed() {
        // Still there to be read and turned, but plainly out of the path.
        let veil = Rect::from_min_max(body.min - Vec2::new(PAD, 2.0), body.max + Vec2::new(PAD, PAD - 3.0));
        ui.painter().rect_filled(veil, CornerRadius::same(3), paint::alpha(skin.p3, 0.55));
    }
    header(ui, r, unit, (input, output, glow), touched, naming, &skin, &mut out);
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
        accent: unit.accent(),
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
    let accent = unit.accent();
    let mut desk = Desk { skin: bench.skin, accent, motion: bench.motion, hands, out: &mut out, id, wires: None };
    let mut still = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(id));
    still.disable();
    screen(plan.name, &mut still, &mut glass, &mut desk);
    true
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
    unit: &Unit,
    (input, output, glow): (f32, f32, f32),
    touched: Option<u32>,
    naming: &mut String,
    s: &GearSkin,
    out: &mut Vec<Change>,
) {
    let y = r.top() + HEAD / 2.0 + 1.0;
    let left = r.left() + EAR + PAD;
    let right = r.right() - EAR - PAD;
    let ok = *unit.status == PluginStatus::Running;
    let (lamp, lit) = if ok { (unit.accent(), glow) } else { (RED, 1.0) };
    paint::led_glow(ui.painter(), Pos2::new(left + 6.0, y), s, lamp, lit);

    // From the right: what can be done, the levels, the display.
    let mut x = right;
    let row = Rect::from_min_max(Pos2::new(left + 120.0, y - 12.0), Pos2::new(right, y + 12.0));
    let mut buttons =
        ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    buttons.spacing_mut().item_spacing.x = 6.0;
    paint::compact_pills(&mut buttons, |ui| {
        let roomy = unit.place.is_none() || r.width() >= ROOMY;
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
    if room > 400.0 {
        for (name, db) in [("OUT", output), ("IN", input)] {
            let bar = Rect::from_min_max(Pos2::new(x - 54.0, y - 3.0), Pos2::new(x, y + 3.0));
            paint::tray(ui.painter(), bar.expand(2.0), s);
            paint::meter(ui.painter(), bar, db, f32::NEG_INFINITY, false);
            let tag = Pos2::new(bar.left() - 6.0, y);
            let drawn =
                paint::etched_text(ui.painter(), tag, Align2::RIGHT_CENTER, name, s, s.ink, 9.5, true, 0.08, 0.6);
            x = drawn.left() - 10.0;
        }
    }
    if room > 260.0 {
        let w = (room * 0.30).clamp(110.0, 176.0);
        let display = Rect::from_min_max(Pos2::new(x - w, y - 11.0), Pos2::new(x, y + 11.0));
        let learning = unit.wires.is_some_and(|w| w.learns_on(unit.key.1));
        let (text, ink) = match (touched.and_then(|id| unit.params.iter().find(|p| p.id == id)), unit.status) {
            _ if learning => ("Move a MIDI control".into(), unit.accent()),
            (Some(p), _) => (format!("{} {}", p.name, p.text), unit.accent()),
            (None, _) if unit.bypassed() => ("Bypassed".into(), paint::alpha(unit.accent(), 0.6)),
            (None, PluginStatus::Running) if unit.latency == 0 => {
                ("No latency".into(), paint::alpha(unit.accent(), 0.6))
            }
            (None, PluginStatus::Running) => (format!("Latency {}", unit.latency), paint::alpha(unit.accent(), 0.6)),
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
        if label.dragged() {
            label.dnd_set_drag_payload(Grip(unit.key.0, unit.key.1));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            ui.ctx().data_mut(|d| d.insert_temp(Id::new(CARRIED), (unit.name.to_string(), unit.accent())));
            ui.painter().rect_filled(r, CornerRadius::same(5), paint::alpha(s.ground, 0.45));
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

/// The metal of a rack unit: its face, brushed along its height, the bevel
/// round it and an ear with two screws at each end.
pub fn plate(p: &Painter, r: Rect, s: &GearSkin) {
    if lit::on(p.ctx()) {
        let mut b = lit::Batch::new();
        b.shadow(r, 5.0, 14.0, Vec2::new(4.0, 9.0), 0.8);
        let m = lit::Material { metal: 0.72, rough: 0.40, ..lit::Material::brushed(s.p2) };
        b.slab(r, 5.0, 4.0, 3.4, m);
        for (x, dir) in [(r.left() + EAR, 1.0), (r.right() - EAR, -1.0)] {
            let slot = Rect::from_min_max(Pos2::new(x - 0.9, r.top() + 5.0), Pos2::new(x + 0.9, r.bottom() - 5.0));
            b.recess(slot, 0.9, 2.0, lit::Material::matte(skins::shift(s.p3, -0.5)));
            for (i, y) in [r.top() + 17.0, r.bottom() - 17.0].into_iter().enumerate() {
                let c = Pos2::new(x - dir * EAR / 2.0, y);
                b.recess(
                    Rect::from_center_size(c, Vec2::splat(15.0)),
                    7.5,
                    2.5,
                    lit::Material::matte(skins::shift(s.p3, -0.3)),
                );
                b.screw(c, 5.2, 0.5 + x * 0.013 + i as f32 * 1.1);
            }
        }
        return b.paint(p);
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
