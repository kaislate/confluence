//! A module on the bench: its panel, its screen and meters, its jacks and,
//! for a bus, its effects. What was done to it comes back as [`Touch`]es.

use std::collections::HashMap;

use confluence_api::{BusRef, ClockRole, Command, PluginStatus, SlotState};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragAndDrop, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, WidgetType,
};

use super::art;
use super::model::{clipped, output_health, peak_db, position_of, unavailable, Issue, IssueFix, Severity};
use super::panel::{Key, Panel, SideKey, FOOT, HEAD, IN, PAD, SCREEN};
use super::parts::{self, Turn, Turned};
use super::patch::{Cable, Jack};
use super::pen::{self, Mood, Pen};
use super::{plays, FlowAction, Views};
use crate::commands::Edit;
use crate::faces::glass::{Pulse, HISTORY};
use crate::faces::picture::{maker_color, Portrait};
use crate::faces::plan::Size;
use crate::faces::{self, travel, Bench, Grip, Levels, Memory, Unit};
use crate::gear::lit::{Batch, Material};
use crate::gear::motion::Motion;
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin, AMBER, GREEN, RED};
use crate::rack_screen::{builtin_of, units, with_pending, Held};

/// What was done to a module.
#[derive(Clone, Debug, PartialEq)]
pub enum Touch {
    /// Clicked; with Shift or Ctrl it joins the selection.
    Select(Key),
    /// Double-clicked or asked for from its menu.
    Open(Key),
    Grab(Key),
    GrabJack(Jack),
    ClickJack(Jack),
    /// Show every channel of a big device, or only those in use again.
    Expand(Key),
    /// The picker, for an effect at this place in the bus's chain.
    AddEffect {
        bus: u32,
        at: usize,
    },
    SelectEffect {
        bus: u32,
        key: u32,
    },
    OpenEffect(u32),
    Mute(Key),
    Bypass(Key),
    Remove(Key),
    /// Off the bench, but working.
    Hide(Key),
    /// Take the device away altogether.
    TakeAway(Key),
    Duplicate(Key),
    /// The picker, for something instead of this effect.
    Replace {
        bus: u32,
        key: u32,
    },
    Extract {
        bus: u32,
        key: u32,
    },
    /// The trim: the gain of its main cable.
    Trim(Key, f32),
    Fix(IssueFix),
    Edit(Edit),
    /// A choice of the keyboard, or a note of the one on the screen.
    Play(FlowAction),
    Issues,
}

/// How a module stands on the bench this frame.
pub struct Look<'a> {
    pub picked: bool,
    /// The effect picked on it.
    pub fx: Option<u32>,
    /// It is being dragged: higher over the bench.
    pub lift: f32,
    /// How much the pointer is on it, and how far a glint has crossed it.
    pub hover: f32,
    pub gleam: f32,
    /// The jack a held cable would end on, and those it could.
    pub mood: &'a dyn Fn(Jack) -> Mood,
    /// The cable its trim turns, and where that goes.
    pub trim: Option<(&'a Cable, String)>,
    pub muted: bool,
    pub issue: Option<&'a Issue>,
    /// The channels with a cable.
    pub wired: &'a dyn Fn(Jack) -> bool,
    /// Where something carried would go into the chain.
    pub gap: Option<usize>,
}

/// What modules keep from frame to frame.
#[derive(Default)]
pub struct Kept {
    pub pulses: HashMap<Key, Pulse>,
    pub memories: HashMap<(u32, u32), Memory>,
    /// The key of the screen that is held.
    pub pressed: Option<plays::Pressed>,
}

/// The bar with a module's name.
fn title(r: Rect, z: f32) -> Rect {
    Rect::from_min_size(r.min + Vec2::splat(4.0 * z), Vec2::new(r.width() - 8.0 * z, (HEAD - 4.0) * z))
}

/// What every module is drawn with.
pub struct Stage<'a> {
    pub v: &'a Views<'a>,
    pub s: &'a GearSkin,
    pub z: f32,
    pub motion: &'a mut Motion,
    pub kept: &'a mut Kept,
    pub out: Vec<Touch>,
}

/// The glass a module is made of: smoked and tinted by the device on a dark
/// finish, frosted on a light one.
fn body(s: &GearSkin, colour: Color32) -> Color32 {
    if s.mould {
        s.p2
    } else if s.light() {
        paint::mix(s.p2, colour, 0.14)
    } else {
        paint::mix(paint::mix(s.p3, Color32::BLACK, 0.72), colour, 0.13)
    }
}

impl Stage<'_> {
    /// The loudest of some channels, eased like a meter.
    fn loudest(&mut self, id: Id, channels: impl Iterator<Item = (bool, u32)>) -> f32 {
        let db = channels.filter_map(|(input, c)| peak_db(self.v.meters, input, c)).fold(-90.0, f32::max);
        self.motion.ppm(id, db).0
    }

    /// Draws `m` at `r` (on screen) and works it.
    pub fn module(&mut self, ui: &mut Ui, m: &Panel, r: Rect, colour: Color32, look: &Look) {
        let s = pen::module_skin(self.s, colour);
        let z = self.z;
        let id = Id::new(("flow-module", m.key));
        let grab = ui.interact(r, id, Sense::click_and_drag());
        let word = match m.key.side {
            SideKey::Input => "input",
            SideKey::Bus => "bus",
            SideKey::Output => "output",
        };
        let Some(slot) = self.v.state.slots.iter().find(|x| x.id == m.key.slot) else { return };
        // The name is the handle a keyboard or a screen reader takes it by.
        let head = Rect::from_min_size(r.min, Vec2::new(r.width() - 70.0 * z, HEAD * z));
        let name = ui.interact(head, id.with("name"), Sense::click_and_drag());
        name.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, true, look.picked, format!("Flow {word} {}", m.title))
        });
        for resp in [&grab, &name] {
            if resp.double_clicked() {
                self.out.push(Touch::Open(m.key));
            } else if resp.clicked() {
                self.out.push(Touch::Select(m.key));
            }
            if resp.drag_started_by(egui::PointerButton::Primary) {
                self.out.push(Touch::Grab(m.key));
            }
            self.menu(resp, m, look);
        }

        let painter = ui.painter().clone();
        let pen = Pen { p: &painter, z, s: &s };
        self.chassis(&pen, m, r, colour, look);
        if look.picked {
            pen.ring(r, 12.0);
        } else if name.has_focus() {
            painter.rect_stroke(r, 12.0 * z, Stroke::new(1.5, s.accent), StrokeKind::Outside);
        }
        if z < 0.3 {
            self.far(&pen, m, r, colour, slot);
            self.jacks(ui, &pen, m, r, colour, look);
            return;
        }
        self.header(ui, &pen, m, r, colour, slot, look);
        self.screen(&pen, m, r, colour, slot);
        if let Some(at) = m.keys() {
            let mut out = Vec::new();
            let (at, held) = (place(r, at, z), &mut self.kept.pressed);
            plays::strip(ui, &pen, at, m.key.slot, &m.title, self.v, colour, held, &mut out);
            self.out.extend(out.into_iter().map(Touch::Play));
        }
        if m.is_bus() {
            for i in 0..m.tiles.len() {
                self.tile(ui, &pen, m, r, i, look);
            }
            self.add_effect(ui, &pen, m, r, look);
        } else {
            self.foot(ui, &pen, m, r, colour, look);
        }
        if let Some(more) = m.more() {
            self.more(ui, &pen, m, place(r, more, z));
        }
        self.rows(&pen, m, r);
        self.jacks(ui, &pen, m, r, colour, look);
    }

    /// The module's body: a pane of tinted glass whose edge is lit in the
    /// device's colour, under a title bar of that colour.
    fn chassis(&mut self, pen: &Pen, m: &Panel, r: Rect, colour: Color32, look: &Look) {
        let (z, s) = (pen.z, pen.s);
        let radius = 12.0 * z;
        let sides = m.rows.iter().flat_map(|w| [&w.left, &w.right]).flatten();
        let channels: Vec<(bool, u32)> =
            sides.flat_map(|t| t.jack.channels().map(move |c| (t.jack.source, c))).collect();
        let level = self.loudest(Id::new(("flow-loud", m.key)), channels.into_iter());
        let live = paint::meter_frac(level);
        let lift = look.lift.max(0.35 * look.hover);
        let k = if self.s.light() { 0.5 } else { 0.95 };
        let mut b = Batch::new();
        // Its light on the bench round it.
        let air = if self.s.light() { 0.08 } else { 0.10 } + 0.26 * live + 0.22 * look.hover;
        b.glow(r, radius, 44.0 * z, colour, air);
        if look.picked {
            pen::halo(&mut b, r, 12.0, z, s);
        }
        b.shadow(r, radius, (30.0 + 34.0 * lift) * z, Vec2::new(12.0 + 14.0 * lift, 20.0 + 26.0 * lift) * z, 0.85 * k);
        b.shadow(r, radius, 6.0 * z, Vec2::new(2.0, 4.0) * z, 0.8 * k);
        let (tint, edge) = (body(s, colour), 0.55 + 0.55 * live + 0.65 * look.hover);
        // The ears the pairs' jacks stand on.
        for (i, row) in m.rows.iter().enumerate() {
            let y = r.top() + m.row_middle(i) * z;
            for (strip, x) in [(&row.left, r.left()), (&row.right, r.right())] {
                if strip.is_some() {
                    let ear = Rect::from_center_size(Pos2::new(x, y), Vec2::new(40.0, 34.0) * z);
                    b.shadow(ear, 9.0 * z, 9.0 * z, Vec2::new(3.0, 6.0) * z, 0.7 * k);
                    b.pane(ear, 9.0 * z, tint, 0.95, colour, edge * 0.8, 0.0);
                }
            }
        }
        b.pane(r, radius, tint, if s.light() { 0.95 } else { 0.88 }, colour, edge, look.gleam);
        let bar = title(r, z);
        let (cap, k) = if look.muted {
            (paint::mix(colour, Color32::from_gray(40), 0.78), 0.0)
        } else {
            (colour, 0.10 + 0.75 * live + 0.30 * look.hover)
        };
        b.glow(bar, 8.0 * z, 12.0 * z, colour, if look.muted { 0.0 } else { 0.18 + 0.4 * live });
        b.lamp(bar, 8.0 * z, 3.0 * z, 3.0 * z, Material { rough: 0.22, ..Material::plastic(cap) }, colour, k, 1.0);
        b.paint(pen.p);
        let at = bar.center_bottom();
        pen::light(pen.p.ctx(), at, 36.0 * z, colour, 0.20 + 0.75 * live + 0.5 * look.hover, 250.0 * z);
    }

    /// Seen from far away: its colour and its name.
    fn far(&mut self, pen: &Pen, m: &Panel, r: Rect, colour: Color32, slot: &SlotState) {
        let z = pen.z;
        // As much of its picture as there is room for under the name.
        let size = 34.0f32.min(11.0 / z);
        let pic = Rect::from_min_size(
            r.min + Vec2::new(PAD, HEAD + 14.0 + size) * z,
            Vec2::new(m.size.x - 2.0 * PAD, 0.0) * z,
        );
        let tall = (pic.width() / 1.6).min(r.bottom() - pic.top() - PAD * z);
        if tall > 8.0 {
            let pic =
                Rect::from_center_size(pic.center_top() + Vec2::new(0.0, tall / 2.0), Vec2::new(tall * 1.6, tall));
            let holds = units(self.v.state, slot.id);
            if m.is_bus() && !holds.is_empty() {
                // A bus shows what is in it, each effect in its place.
                for (i, h) in holds.iter().enumerate().take(m.tiles.len()) {
                    let t = place(r, m.tile(i), z);
                    let accent = builtin_of(&h.plugin.info).and_then(|e| faces::plan::plan(e.name)).map(|p| p.accent);
                    let accent = accent.unwrap_or(colour);
                    let mut b = Batch::new();
                    b.pane(t, 7.0 * z, body(pen.s, accent), 0.95, accent, if h.bypassed { 0.05 } else { 0.5 }, 0.0);
                    b.paint(pen.p);
                    let size = Vec2::new(t.height() * 1.6, t.height()) * 0.9;
                    let at = Rect::from_center_size(t.center(), size);
                    art::effect(pen, at, &h.plugin.info, accent);
                }
            } else {
                art::show(pen, pic, art::device_key(self.v.state, slot), colour);
            }
        }
        let at = Pos2::new(r.center().x, r.top() + (HEAD + 6.0 + size / 2.0) * z);
        pen.text(at, Align2::CENTER_CENTER, &m.title, size, true, pen.s.ink, m.size.x - 24.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn header(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, colour: Color32, slot: &SlotState, look: &Look) {
        let z = pen.z;
        let at = |x: f32, y: f32| r.min + Vec2::new(x, y) * z;
        let y = HEAD / 2.0 + 2.0;
        let keys = if m.is_bus() { 62.0 } else { 34.0 };
        let room = m.size.x - 14.0 - keys - 34.0;
        let ink = if look.muted { Color32::from_gray(225) } else { skins::ink_on(colour) };
        let name = pen.text(at(14.0, y), Align2::LEFT_CENTER, &m.title, 15.5, true, ink, room);
        let where_ = position_of(self.v.state, slot.id).map(|p| p.pos.label());
        let sub = match &where_ {
            Some(w) if *w != m.title => format!("{w} \u{b7} {}", m.subtitle),
            _ => m.subtitle.clone(),
        };
        let left = room - name.width() / z - 10.0;
        if left > 56.0 {
            let at = Pos2::new(name.right() + 9.0 * z, r.top() + (y + 0.5) * z);
            pen.text(at, Align2::LEFT_CENTER, &sub, 10.5, false, pen.s.text(ink, 0.8), left);
        }
        // The lamp: green while it can carry sound, and what is wrong else.
        let bad = unavailable(self.v.state, slot);
        let lamp = match look.issue.map(|i| i.severity) {
            Some(Severity::Fault) => RED,
            Some(_) => AMBER,
            None if bad.is_some() => AMBER,
            None => GREEN,
        };
        let c = at(m.size.x - 17.0, y);
        let mut b = Batch::new();
        let hole = Rect::from_center_size(c, Vec2::splat(13.0 * z));
        b.recess(hole, 6.5 * z, 2.0 * z, Material::plastic(Color32::from_gray(10)));
        paint::lit_led(&mut b, c, 3.8 * z, lamp, 1.0);
        b.paint(pen.p);
        let mut x = m.size.x - 27.0;
        let mut take = |w: f32| {
            x -= w;
            Rect::from_min_size(at(x, y - 10.0), Vec2::new(w - 5.0, 20.0) * z)
        };
        let id = Id::new(("flow-keys", m.key));
        let side = match m.key.side {
            SideKey::Input => " input",
            SideKey::Output => " output",
            SideKey::Bus => "",
        };
        let label = format!("{} {}{side}", if look.muted { "Unmute" } else { "Mute" }, m.title);
        if parts::key(ui, pen, take(29.0), id.with("mute"), "M", &label, look.muted, RED).clicked() {
            self.out.push(Touch::Mute(m.key));
        }
        if m.is_bus() {
            let held = units(self.v.state, slot.id);
            let off = !held.is_empty() && held.iter().all(|h| h.bypassed);
            let label = format!("{} {}", if off { "Switch on" } else { "Bypass" }, m.title);
            if parts::key(ui, pen, take(29.0), id.with("bypass"), "B", &label, off, AMBER).clicked() {
                self.out.push(Touch::Bypass(m.key));
            }
        }
        if let Some(i) = look.issue {
            self.badge(ui, pen, m, r, i);
        }
    }

    /// What is wrong with it, on its shoulder, and the way to mend it.
    fn badge(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, i: &Issue) {
        let z = pen.z;
        let c = r.min - Vec2::new(3.0, 3.0) * z;
        let hit = Rect::from_center_size(c, Vec2::splat(24.0 * z.max(0.6)));
        let resp = ui.interact(hit, Id::new(("flow-badge", m.key)), Sense::click());
        let fix = i.fix_label.unwrap_or("Show issues");
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{fix}: {}", i.title)));
        let ink = if i.severity == Severity::Fault { RED } else { AMBER };
        if pen.lit() {
            let mut b = Batch::new();
            let d = Rect::from_center_size(c, Vec2::splat(20.0 * z));
            b.glow(d, 10.0 * z, 14.0 * z, ink, 0.5);
            b.shadow(d, 10.0 * z, 5.0 * z, Vec2::new(2.0, 3.0) * z, 0.8);
            b.lamp(
                d,
                10.0 * z,
                4.0 * z,
                4.0 * z,
                Material::plastic(paint::mix(ink, Color32::BLACK, 0.15)),
                ink,
                0.25,
                1.0,
            );
            b.paint(pen.p);
        } else {
            pen.p.circle_filled(c, 10.0 * z, ink);
        }
        pen.text(c, Align2::CENTER_CENTER, "!", 14.0, true, skins::ink_on(ink), 20.0);
        let clicked = resp.clicked();
        let does = match (&i.fix, i.fix_label) {
            (Some(IssueFix::Edit(_)), Some(l)) => format!("Click: {}", l.to_lowercase()),
            _ => "Click for all issues".to_string(),
        };
        resp.on_hover_text(format!("{}\n{}\n{does}", i.title, i.detail));
        if clicked {
            match &i.fix {
                Some(f @ IssueFix::Edit(_)) => self.out.push(Touch::Fix(f.clone())),
                _ => self.out.push(Touch::Issues),
            }
        }
    }

    /// Its picture and, beside it, its display: the level over the last
    /// seconds, and how its clock does or, on a bus, what its chain costs.
    fn screen(&mut self, pen: &Pen, m: &Panel, r: Rect, colour: Color32, slot: &SlotState) {
        let z = pen.z;
        let top = r.min + Vec2::new(PAD, HEAD + 8.0) * z;
        let pic = Rect::from_min_size(top, Vec2::new(SCREEN * 1.6, SCREEN) * z);
        art::show(pen, pic, art::device_key(self.v.state, slot), colour);
        let well = Rect::from_min_max(
            pic.right_top() + Vec2::new(8.0 * z, 0.0),
            top + Vec2::new(m.size.x - 2.0 * PAD, SCREEN) * z,
        );
        pen.well(well);
        // What comes out is drawn bright; on a bus what goes in stands behind it.
        let source = m.key.side != SideKey::Output;
        let (first, n) = if source { (slot.first_input, slot.inputs) } else { (slot.first_output, slot.outputs) };
        let level = self.loudest(Id::new(("flow-scope", m.key)), (first..first + n).map(|c| (source, c)));
        let sent = (m.is_bus()).then(|| {
            let sends = slot.first_output..slot.first_output + slot.outputs;
            self.loudest(Id::new(("flow-scope-in", m.key)), sends.map(|c| (false, c)))
        });
        let pulse = self.kept.pulses.entry(m.key).or_default();
        pulse.step(self.motion.now(), (sent.unwrap_or(level), level), 0.0, self.motion.reduce);
        let glow = pen::mark_on(colour, pen::WELL);
        let clip = pen.p.with_clip_rect(well.shrink(2.0 * z).intersect(pen.p.clip_rect()));
        let g = well.shrink2(Vec2::new(6.0, 5.0) * z);
        if z > 0.45 {
            for k in 1..4 {
                let y = g.top() + g.height() * k as f32 / 4.0;
                clip.hline(g.x_range(), y, Stroke::new(0.6, paint::alpha(glow, 0.12)));
            }
            for k in 1..8 {
                let x = g.left() + g.width() * k as f32 / 8.0;
                clip.vline(x, g.y_range(), Stroke::new(0.6, paint::alpha(glow, 0.07)));
            }
        }
        // Mirrored traces, the newest at the right.
        let step = if z > 0.6 { 2 } else { 4 };
        let past: Vec<(f32, f32)> = pulse.history.iter().rev().step_by(step).map(|h| (h.0, h.1)).collect();
        let mid = g.center().y + 4.0 * z;
        if past.len() > 1 {
            let dx = g.width() / (HISTORY / step) as f32;
            let mut mesh = egui::Mesh::default();
            let mut trace = |of: &dyn Fn(&(f32, f32)) -> f32, k: f32| {
                let base = mesh.vertices.len() as u32;
                for (i, v) in past.iter().enumerate() {
                    let x = g.right() - i as f32 * dx;
                    let v = paint::meter_frac(of(v));
                    let h = (v * v * g.height() * 0.46).max(0.6 * z);
                    let a = (1.0 - i as f32 / (HISTORY / step) as f32) * k;
                    let core = paint::alpha(paint::mix(glow, Color32::WHITE, 0.25), 0.95 * a);
                    let edge = paint::alpha(glow, 0.45 * a);
                    for (y, c) in [(mid - h, edge), (mid, core), (mid + h, edge)] {
                        mesh.colored_vertex(Pos2::new(x, y), c);
                    }
                    if i > 0 {
                        let k = base + i as u32 * 3;
                        for t in [[k - 3, k - 2, k], [k - 2, k, k + 1], [k - 2, k - 1, k + 1], [k - 1, k + 1, k + 2]] {
                            mesh.add_triangle(t[0], t[1], t[2]);
                        }
                    }
                }
            };
            if sent.is_some() {
                trace(&|v| v.0, 0.35);
            }
            trace(&|v| v.1, 1.0);
            clip.add(egui::Shape::mesh(mesh));
        } else {
            clip.hline(g.x_range(), mid, Stroke::new(1.0, paint::alpha(glow, 0.5)));
        }
        let (words, ink) = if m.is_bus() {
            let n = m.tiles.len();
            let chain = self.v.state.bus_chains.iter().find(|c| c.bus == slot.id);
            let late = chain.map_or(0, |c| c.latency);
            let ms = f64::from(late) * 1_000.0 / self.v.state.status.sample_rate.max(1.0);
            let late = if late > 0 { format!(" \u{b7} {ms:.1} MS") } else { String::new() };
            (format!("{n} EFFECT{}{late}", if n == 1 { "" } else { "S" }), glow)
        } else {
            let health: Vec<_> = self.v.health.iter().filter(|h| h.id == slot.id).collect();
            let bad = unavailable(self.v.state, slot).map(|b| b.1.to_uppercase());
            let clock = bad.clone().unwrap_or_else(|| output_health(&health, slot.role == ClockRole::Master));
            let wrong = bad.is_some() || clock.starts_with("XRUNS") || clock.contains("LOST");
            (clock, if wrong { AMBER } else { glow })
        };
        let ink = pen::mark_on(ink, pen::WELL);
        let db =
            if level > -89.0 { format!("{level:.0} dB").replace('-', "\u{2212}") } else { "\u{2212}\u{221e}".into() };
        let right = g.right_top() + Vec2::new(-1.0, 5.0) * z;
        let took = pen.glass(right, Align2::RIGHT_CENTER, &db, 10.0, pen::mark_on(glow, pen::WELL), 60.0);
        let room = (g.width() - took.width()) / z - 8.0;
        pen.glass(g.left_top() + Vec2::new(1.0, 5.0) * z, Align2::LEFT_CENTER, &words, 10.0, ink, room);
        pen.glare(well);
    }

    /// Meters and names of every channel shown.
    fn rows(&mut self, pen: &Pen, m: &Panel, r: Rect) {
        let z = pen.z;
        let mut b = Batch::new();
        let w = m.size.x;
        for (i, row) in m.rows.iter().enumerate() {
            let y = m.row_middle(i);
            let both = row.left.is_some() && row.right.is_some();
            for (strip, right) in [(&row.left, false), (&row.right, true)] {
                let Some(t) = strip else { continue };
                // The part of the panel this side has.
                let (from, to) = match (both, right) {
                    (true, false) => (IN + 14.0, w / 2.0 - 7.0),
                    (true, true) => (w / 2.0 + 7.0, w - IN - 14.0),
                    (false, false) => (IN + 14.0, w - PAD),
                    (false, true) => (PAD, w - IN - 14.0),
                };
                let names = if both { 70.0 } else { 104.0 };
                for (k, label) in t.labels.iter().enumerate() {
                    let ch = t.jack.first + k as u32;
                    let dy = if t.jack.wide == 1 { 0.0 } else { [-super::panel::SPREAD, super::panel::SPREAD][k] };
                    let mid = r.min + Vec2::new(0.0, y + dy) * z;
                    let (name_x, bar) =
                        if right { (from, (from + names + 4.0, to)) } else { (to - names, (from, to - names - 6.0)) };
                    let short = label.replacen("  ", " \u{b7} ", 1);
                    let ink = pen.s.text(pen.s.ink, 0.86);
                    pen.text(mid + Vec2::new(name_x * z, 0.0), Align2::LEFT_CENTER, &short, 11.0, false, ink, names);
                    let bar = Rect::from_min_max(
                        Pos2::new(r.left() + bar.0 * z, mid.y - 4.0 * z),
                        Pos2::new(r.left() + bar.1 * z, mid.y + 4.0 * z),
                    );
                    let db = peak_db(self.v.meters, t.jack.source, ch).unwrap_or(-90.0).max(-90.0);
                    let (level, hold) = self.motion.ppm(Id::new(("flow-meter", t.jack.source, ch)), db);
                    if pen.lit() {
                        pen::meter(&mut b, bar, level, hold, z);
                        if clipped(self.v.meters, t.jack.source, ch) {
                            let c = Pos2::new(bar.right() - 4.0 * z, bar.center().y);
                            paint::lit_led(&mut b, c, 3.0 * z, RED, 1.4);
                        }
                    } else {
                        paint::meter(pen.p, bar, level, hold, false);
                    }
                }
                if t.jack.wide == 2 && pen.lit() && z > 0.4 {
                    // A channel milled round the pair ties its two jacks to
                    // the big one.
                    let x = if right { w - IN } else { IN };
                    let bay = Rect::from_center_size(r.min + Vec2::new(x, y) * z, Vec2::new(23.0, 42.0) * z);
                    let floor = skins::shift(body(pen.s, pen.s.p3), -0.35);
                    b.recess(bay, 9.0 * z, 1.8 * z, Material::coat(floor));
                }
            }
        }
        b.paint(pen.p);
    }

    fn jacks(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, colour: Color32, look: &Look) {
        let z = pen.z;
        let far = z < 0.3;
        let mut b = Batch::new();
        for socket in m.sockets() {
            let c = r.min + socket.at * z;
            let j = socket.jack;
            let mood = (look.mood)(j);
            let radius = if socket.pair || j.wide == 1 && m.rows.iter().any(|w| lone(w, j)) { 9.5 } else { 7.2 };
            let strip = m
                .rows
                .iter()
                .flat_map(|w| [&w.left, &w.right])
                .flatten()
                .find(|t| t.jack.channels().contains(&j.first));
            let names: Vec<&str> = strip
                .map(|t| {
                    let at = (j.first - t.jack.first) as usize;
                    t.labels.iter().skip(at).take(j.wide as usize).map(String::as_str).collect()
                })
                .unwrap_or_default();
            // Big enough to hit at any zoom, but never over its neighbour's middle.
            let half = if socket.pair { Vec2::new(13.0, 13.0) } else { Vec2::new(12.5, 11.4) };
            let hit = Rect::from_center_size(c, half * 2.0 * z);
            let kind = if socket.pair { "pair" } else { "port" };
            let resp = ui.interact(hit, Id::new(("flow-port", j.source, j.first, j.wide)), Sense::click_and_drag());
            let resp = resp.on_hover_cursor(CursorIcon::Crosshair);
            let wired = (look.wired)(j);
            resp.widget_info(|| {
                let what = format!("Flow {kind} {} \u{b7} {}", m.title, names.join(" + "));
                WidgetInfo::labeled(WidgetType::Button, true, what)
            });
            if self.v.editable && resp.drag_started_by(egui::PointerButton::Primary) {
                self.out.push(Touch::GrabJack(j));
            }
            if resp.clicked() {
                self.out.push(Touch::ClickJack(j));
            }
            let hover = paint::touch(ui.ctx(), &resp).hover;
            if far && !socket.pair && mood == Mood::Idle && !wired && hover == 0.0 {
                continue;
            }
            let live = if wired { 0.35 } else { 0.0 };
            pen::socket(&mut b, c, radius, z, colour, mood, live, hover);
            if hover > 0.0 {
                pen::light(ui.ctx(), c, 14.0 * z, colour, 0.7 * hover, 90.0 * z);
            }
        }
        b.paint(pen.p);
    }

    /// The line that opens a big device's other channels.
    fn more(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect) {
        let resp = ui.interact(r.shrink2(Vec2::new(20.0, 2.0) * pen.z), Id::new(("flow-more", m.key)), Sense::click());
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        let text = if m.opened {
            "Only channels in use".to_string()
        } else {
            format!("All channels \u{b7} {} more pairs", m.hidden)
        };
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{text} of {}", m.title)));
        let t = paint::touch(ui.ctx(), &resp);
        let mut b = Batch::new();
        let key = Rect::from_center_size(r.center(), Vec2::new(190.0, 19.0) * pen.z);
        paint::glass_key(&mut b, key, 9.5 * pen.z, pen.s, t, None);
        b.paint(pen.p);
        pen.text(key.center(), Align2::CENTER_CENTER, &text, 10.5, true, pen.s.text(pen.s.ink, 0.95), 180.0);
        if resp.clicked() {
            self.out.push(Touch::Expand(m.key));
        }
    }

    /// The bottom of a device: the gain of its selected or loudest cable.
    fn foot(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, colour: Color32, look: &Look) {
        let z = pen.z;
        let f = place(r, m.foot(), z);
        {
            let mut b = Batch::new();
            let line = Rect::from_min_size(f.min, Vec2::new(f.width(), 1.4 * z));
            b.recess(line, 0.6 * z, 1.0 * z, Material::coat(skins::shift(body(pen.s, colour), -0.4)));
            b.paint(pen.p);
        }
        let c = f.min + Vec2::new(25.0, FOOT / 2.0 - 1.0) * z;
        let ink = pen.s.text(pen.s.ink, 0.72);
        let x = f.left() + 58.0 * z;
        let Some((cable, to)) = &look.trim else {
            pen.text(
                f.left_center() + Vec2::new(4.0 * z, 0.0),
                Align2::LEFT_CENTER,
                "Nothing plugged in",
                11.0,
                false,
                ink,
                200.0,
            );
            return;
        };
        let db = cable.gain();
        let t = Turn {
            at: parts::gain_at(db),
            from: parts::gain_at(0.0),
            arc: faces::controls::on_plate(colour, pen.s),
            step: 0.02,
            notches: 0,
            accessible: &format!("Trim {} {to}", m.title),
            value: &parts::gain_text(db),
            enabled: self.v.editable,
        };
        let id = Id::new(("flow-trim", m.key));
        let (_, turned) = parts::knob(ui, pen, c, 46.0 * z, id, &t);
        match turned {
            Some(Turned::To(at)) => self.out.push(Touch::Trim(m.key, parts::gain_of(at))),
            Some(Turned::Reset) => self.out.push(Touch::Trim(m.key, 0.0)),
            None => {}
        }
        pen.text(Pos2::new(x, c.y - 9.0 * z), Align2::LEFT_CENTER, &parts::gain_text(db), 14.0, true, pen.s.ink, 100.0);
        let word = if m.key.side == SideKey::Input { "to" } else { "from" };
        pen.text(
            Pos2::new(x, c.y + 8.0 * z),
            Align2::LEFT_CENTER,
            &format!("{word} {to}"),
            11.0,
            false,
            ink,
            m.size.x - 100.0,
        );
    }

    /// The slot under the effects.
    fn add_effect(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, look: &Look) {
        let z = pen.z;
        let at = place(r, m.add(), z);
        let bus = m.key.slot;
        let resp =
            ui.interact(at, Id::new(("flow-add-fx", bus)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Add an effect to {}", m.title)));
        let t = paint::touch(ui.ctx(), &resp);
        let k = if look.gap == Some(m.tiles.len()) { 1.0 } else { t.hover };
        let mut b = Batch::new();
        b.recess(at, 8.0 * z, 2.2 * z, Material::coat(skins::shift(body(pen.s, pen.s.p3), -0.38)));
        b.pane(at, 8.0 * z, body(pen.s, pen.s.accent), 0.35 + 0.35 * k, pen.s.accent, 0.12 + 1.1 * k, t.hover);
        b.glow(at, 8.0 * z, 12.0 * z, pen.s.accent, 0.35 * k);
        b.paint(pen.p);
        let ink = paint::mix(pen.s.text(pen.s.ink, 0.75), faces::controls::on_plate(pen.s.accent, pen.s), k);
        pen.text(at.center(), Align2::CENTER_CENTER, "+  Effect", 12.0, true, ink, 200.0);
        if resp.clicked() {
            self.out.push(Touch::AddEffect { bus, at: m.tiles.len() });
        }
    }

    /// One effect of a bus: its picture, its live screen, its main knobs.
    fn tile(&mut self, ui: &mut Ui, pen: &Pen, m: &Panel, r: Rect, i: usize, look: &Look) {
        let z = pen.z;
        let bus = m.key.slot;
        let holds = units(self.v.state, bus);
        let Some(h) = holds.get(i).copied() else { return };
        let key = h.key.unwrap_or(0);
        let mut t = place(r, m.tile(i), z);
        // Room opens where something carried would land.
        if let Some(g) = look.gap {
            let push = if i < g { -5.0 } else { 5.0 };
            t = t.translate(Vec2::new(0.0, push * z));
        }
        let id = Id::new(("flow-tile", bus, key));
        let resp = ui.interact(t, id, Sense::click_and_drag());
        let picked = look.fx == Some(key);
        let info = &h.plugin.info;
        resp.widget_info(|| {
            let off = if h.bypassed { " \u{b7} bypassed" } else { "" };
            let what = format!("Flow effect {} on {}{off}", info.name, m.title);
            WidgetInfo::selected(WidgetType::Button, true, picked, what)
        });
        let effect = builtin_of(info);
        let accent =
            effect.and_then(|e| faces::plan::plan(e.name)).map_or_else(|| maker_color(&info.vendor), |p| p.accent);
        if resp.double_clicked() {
            self.out.push(Touch::OpenEffect(bus));
        } else if resp.clicked() {
            self.out.push(Touch::SelectEffect { bus, key });
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && h.key.is_some() {
            resp.dnd_set_drag_payload(Grip(bus, key));
            let who = match effect {
                Some(e) => Portrait::effect(e),
                None => Portrait::plugin(&info.path, &info.id, &info.name, &info.vendor),
            };
            faces::Carried { name: info.name.clone(), who, key: String::new(), from: resp.rect }.put(ui.ctx());
        }
        let carried = DragAndDrop::payload::<Grip>(ui.ctx()).is_some_and(|g| *g == Grip(bus, key));
        self.tile_menu(&resp, bus, key, h);

        // Its plate.
        let ok = h.plugin.status == PluginStatus::Running;
        let tone = body(pen.s, accent);
        let touch = paint::touch(ui.ctx(), &resp);
        let out_level = self.v.effect_levels.iter().find(|l| l.bus == bus && Some(l.key) == h.key);
        let whole = self.bus_levels(bus);
        let level = |l: Option<&confluence_api::EffectLevel>, or: f32| {
            l.map_or(or, |l| confluence_api::byte_db(l.peak).max(-90.0))
        };
        let output = level(out_level, if i + 1 == holds.len() { whole.output } else { -90.0 });
        let input = match i.checked_sub(1).and_then(|k| holds.get(k)) {
            Some(b) => level(self.v.effect_levels.iter().find(|l| l.bus == bus && Some(l.key) == b.key), -90.0),
            None => whole.input,
        };
        let live = paint::meter_frac(output.max(input)) * if h.bypassed { 0.0 } else { 1.0 };
        let radius = 7.0 * z;
        let t = t.translate(Vec2::new(0.0, -1.6 * touch.hover * z));
        let hover = touch.hover;
        let mut b = Batch::new();
        let deep = if pen.s.light() { 0.4 } else { 0.7 };
        b.shadow(t, radius, (9.0 + 6.0 * hover) * z, Vec2::new(3.0, 6.0 + 4.0 * hover) * z, deep);
        let edge = if h.bypassed { 0.05 } else { 0.22 + 0.45 * live } + 0.9 * hover;
        b.glow(t, radius, 14.0 * z, accent, 0.30 * hover);
        if picked {
            pen::halo(&mut b, t, 7.0, 0.6 * z, pen.s);
        }
        b.pane(t, radius, tone, 0.93, accent, edge, hover);
        let side = Rect::from_min_size(t.min + Vec2::new(4.0, 10.0) * z, Vec2::new(3.0 * z, t.height() - 20.0 * z));
        let k = if h.bypassed { 0.0 } else { 0.4 + 1.3 * live + 0.4 * hover };
        b.lamp(side, 1.5 * z, 1.0 * z, 1.0 * z, Material::plastic(accent), accent, k, 1.0);
        b.paint(pen.p);
        pen::light(ui.ctx(), side.center(), 18.0 * z, accent, 0.5 * live + 0.4 * hover, 150.0 * z);
        if picked {
            pen.ring(t, 7.0);
        } else if resp.has_focus() {
            pen.p.rect_stroke(t, radius, Stroke::new(1.2, pen.s.accent), StrokeKind::Inside);
        }

        let ink = pen.s.ink;
        let at = |x: f32, y: f32| t.min + Vec2::new(x, y) * z;
        let w = t.width() / z;
        // What it costs, beside its name: nothing while it rests.
        let load = self.v.loads.iter().find(|l| l.bus == bus && Some(l.key) == h.key);
        let load = load.filter(|_| !h.bypassed).map(crate::rack_screen::load_text);
        let mut name_room = w - 60.0;
        if let Some(text) = load.filter(|_| z > 0.42) {
            let dim = pen.s.text(ink, 0.62);
            let took = pen.text(at(w - 38.0, 13.5), Align2::RIGHT_CENTER, &text, 10.0, false, dim, 70.0);
            name_room -= took.width() / z + 8.0;
        }
        pen.text(at(16.0, 13.5), Align2::LEFT_CENTER, &info.name, 12.5, true, ink, name_room);
        // Its own keys: on or bypassed.
        let b_r = Rect::from_min_size(at(w - 30.0, 4.0), Vec2::new(23.0, 18.0) * z);
        if h.key.is_some() {
            let label = format!("{} {} on {}", if h.bypassed { "Switch on" } else { "Bypass" }, info.name, m.title);
            if parts::key(ui, pen, b_r, id.with("bypass"), "B", &label, h.bypassed, AMBER).clicked() {
                let fx = BusRef::IdFx(bus, key);
                self.out.push(Touch::Edit(Edit::Fx(Command::SetEffectBypass { bus: fx, bypass: !h.bypassed })));
            }
        }
        if z < 0.42 {
            let pic = Rect::from_min_size(at(14.0, 26.0), Vec2::new(w - 24.0, 74.0) * z);
            art::effect(pen, pic, info, accent);
            return;
        }
        let pic = Rect::from_min_size(at(14.0, 26.0), Vec2::new(118.0, 74.0) * z);
        art::effect(pen, pic, info, accent);

        // What it does, live.
        let well = Rect::from_min_size(at(138.0, 26.0), Vec2::new(134.0, 74.0) * z);
        pen.well(well);
        let pending = |param: u32| match h.key {
            Some(k) => self.v.fx_pending.get(&(bus, k, param)).copied(),
            None => self.v.pending.get(&(bus, param)).copied(),
        };
        let params = with_pending(h.plugin, effect, pending);
        let unit = Unit {
            key: (bus, key),
            id: &info.id,
            name: &info.name,
            vendor: &info.vendor,
            path: &info.path,
            effect,
            params,
            status: &h.plugin.status,
            latency: h.plugin.latency,
            has_editor: h.plugin.has_editor,
            editor_open: h.plugin.editor_open,
            place: h.key.map(|_| faces::Place { at: i, of: holds.len(), bypassed: h.bypassed, presets: Vec::new() }),
            wires: None,
        };
        let memory = self.kept.memories.entry((bus, key)).or_default();
        let screens = GearSkin::preset(skins::Finish::Graphite);
        let mut bench =
            Bench { skin: &screens, motion: self.motion, sample_rate: self.v.state.status.sample_rate as f32 };
        let levels = Levels { input, output };
        if !faces::miniature(ui, well.shrink(2.5 * z), &unit, levels, memory, &mut bench) {
            self.hosted(ui, pen, well, h, bus, key, accent, output);
        }
        pen.glare(well);
        if !ok {
            let why = if h.plugin.status == PluginStatus::Faulted { "Faulted" } else { "Not loaded" };
            pen.p.rect_filled(well, 5.0 * z, Color32::from_black_alpha(170));
            pen.glass(well.center(), Align2::CENTER_CENTER, why, 12.0, RED, 120.0);
        }

        // The knobs that matter most.
        let shown = main_knobs(&unit);
        for (k, (id_, label)) in shown.iter().enumerate() {
            let Some(p) = unit.params.iter().find(|p| p.id == *id_) else { continue };
            let c = at(300.0 + 48.0 * k as f32, 54.0);
            let at_ = travel::position(p, p.value);
            let what = format!("{} \u{b7} {} on {}", p.name, info.name, m.title);
            let turn = Turn {
                at: at_,
                from: travel::origin(p),
                arc: faces::controls::on_plate(accent, pen.s),
                step: travel::step(p),
                notches: travel::notches(p),
                accessible: &what,
                value: &p.text,
                enabled: self.v.editable && !p.read_only,
            };
            let (knob, turned) = parts::knob(ui, pen, c, 45.0 * z, id.with(("knob", *id_)), &turn);
            let value = match turned {
                Some(Turned::To(x)) => Some(travel::value(p, x)),
                Some(Turned::Reset) => Some(p.default),
                None => None,
            };
            if let Some(value) = value.filter(|v| *v != p.value) {
                self.out.push(Touch::Edit(match h.key {
                    Some(key) => Edit::SetFxParam { bus, key, param: p.id, value },
                    None => Edit::SetParam { bus, param: p.id, value },
                }));
            }
            // Its value while the hand is on it, its name else.
            let on = knob.hovered() || knob.dragged() || knob.has_focus();
            let (text, a) = if on { (p.text.as_str(), 1.0) } else { (short(label), 0.78) };
            pen.text(at(300.0 + 48.0 * k as f32, 89.0), Align2::CENTER_CENTER, text, 9.2, on, pen.s.text(ink, a), 48.0);
        }
        if h.bypassed || carried {
            pen.p.rect_filled(t, radius, paint::alpha(tone, if carried { 0.75 } else { 0.55 }));
            if h.bypassed {
                let tag = Rect::from_center_size(well.center(), Vec2::new(74.0, 18.0) * z);
                pen.p.rect_filled(tag, 4.0 * z, AMBER);
                pen.text(tag.center(), Align2::CENTER_CENTER, "BYPASSED", 10.0, true, skins::ink_on(AMBER), 90.0);
            }
        }
    }

    fn bus_levels(&self, bus: u32) -> Levels {
        let Some(s) = self.v.state.slots.iter().find(|s| s.id == bus) else { return Levels::SILENT };
        crate::rack_screen::levels(self.v.meters, s)
    }

    /// A plugin from a file has no screen here: its level, and its window.
    #[allow(clippy::too_many_arguments)]
    fn hosted(&mut self, ui: &mut Ui, pen: &Pen, well: Rect, h: Held, bus: u32, key: u32, accent: Color32, out: f32) {
        let z = pen.z;
        let (level, hold) = self.motion.ppm(Id::new(("flow-hosted", bus, key)), out);
        let bar =
            Rect::from_min_size(well.min + Vec2::new(10.0, 16.0) * z, Vec2::new(well.width() - 20.0 * z, 9.0 * z));
        if pen.lit() {
            let mut b = Batch::new();
            pen::meter(&mut b, bar, level, hold, z);
            b.paint(pen.p);
        } else {
            paint::meter(pen.p, bar, level, hold, false);
        }
        if h.plugin.has_editor {
            let r =
                Rect::from_min_size(well.min + Vec2::new(18.0, 38.0) * z, Vec2::new(well.width() - 36.0 * z, 22.0 * z));
            let fx = if h.key.is_some() { BusRef::IdFx(bus, key) } else { BusRef::Id(bus) };
            let label = format!("Open editor of {}", h.plugin.info.name);
            if parts::key(ui, pen, r, Id::new(("flow-editor", bus, key)), "Open", &label, false, accent).clicked() {
                self.out.push(Touch::Edit(Edit::Fx(Command::ShowEditor { bus: fx })));
            }
        } else {
            let at = Pos2::new(well.center().x, well.top() + 48.0 * z);
            pen.glass(
                at,
                Align2::CENTER_CENTER,
                &h.plugin.info.vendor,
                10.0,
                paint::mix(accent, Color32::WHITE, 0.4),
                120.0,
            );
        }
    }

    fn menu(&mut self, resp: &Response, m: &Panel, look: &Look) {
        let (editable, patching) = (self.v.editable, self.v.patching);
        let placed = position_of(self.v.state, m.key.slot).is_some();
        let out = &mut self.out;
        resp.context_menu(|ui| {
            let mut item = |ui: &mut Ui, on: bool, text: &str, t: Touch| {
                if ui.add_enabled(on, egui::Button::new(text)).clicked() {
                    out.push(t);
                    ui.close();
                }
            };
            if m.is_bus() {
                item(ui, true, "Open in the Rack    Enter", Touch::Open(m.key));
                item(ui, editable, "Add an effect\u{2026}", Touch::AddEffect { bus: m.key.slot, at: m.tiles.len() });
                item(ui, editable, "Bypass or switch on    B", Touch::Bypass(m.key));
            } else {
                item(ui, true, "Show on the Devices screen    Enter", Touch::Open(m.key));
            }
            item(ui, editable, if look.muted { "Unmute    M" } else { "Mute    M" }, Touch::Mute(m.key));
            if m.is_bus() {
                item(ui, editable && patching, "Duplicate    Ctrl+D", Touch::Duplicate(m.key));
                ui.separator();
                item(ui, editable, "Remove and close the gap    Del", Touch::Remove(m.key));
            } else {
                ui.separator();
                item(ui, true, "Hide from the bench    Del", Touch::Hide(m.key));
                item(ui, editable && placed, "Remove the device (its routes too)", Touch::TakeAway(m.key));
            }
        });
    }

    fn tile_menu(&mut self, resp: &Response, bus: u32, key: u32, h: Held) {
        let editable = self.v.editable && h.key.is_some();
        let bypassed = h.bypassed;
        let out = &mut self.out;
        resp.context_menu(|ui| {
            if ui.button("Open in the Rack    Enter").clicked() {
                out.push(Touch::OpenEffect(bus));
                ui.close();
            }
            let what = if bypassed { "Switch on    B" } else { "Bypass    B" };
            if ui.add_enabled(editable, egui::Button::new(what)).clicked() {
                let bus = BusRef::IdFx(bus, key);
                out.push(Touch::Edit(Edit::Fx(Command::SetEffectBypass { bus, bypass: !bypassed })));
                ui.close();
            }
            if ui.add_enabled(editable, egui::Button::new("Replace the effect\u{2026}")).clicked() {
                out.push(Touch::Replace { bus, key });
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(editable, egui::Button::new("Remove    Del")).clicked() {
                out.push(Touch::Extract { bus, key });
                ui.close();
            }
        });
    }
}

/// A single channel on its own row: its jack is a big one.
fn lone(row: &super::panel::Row, j: Jack) -> bool {
    [&row.left, &row.right].into_iter().flatten().any(|t| t.jack == j)
}

/// A part of a module's panel, on screen.
pub fn place(r: Rect, part: Rect, z: f32) -> Rect {
    Rect::from_min_size(r.min + part.min.to_vec2() * z, part.size() * z)
}

/// A knob's name as short as consoles print it: the space under one is narrow.
fn short(label: &str) -> &str {
    match label {
        "Feedback" => "Fdbk",
        "Threshold" => "Thresh",
        "Hysteresis" => "Hyst",
        "Resonance" => "Reso",
        "Reference" => "Ref",
        "Presence" => "Pres",
        "Hologram" => "Holo",
        "Damping" => "Damp",
        "Density" => "Dens",
        "Ceiling" => "Ceil",
        "Release" => "Rel",
        "Sustain" => "Sust",
        "Frequency" => "Freq",
        other => other,
    }
}

/// The three knobs worth having on a tile: the large ones first.
fn main_knobs(u: &Unit) -> Vec<(u32, String)> {
    let turns = |id: u32| u.params.iter().any(|p| p.id == id && !p.read_only && p.max > p.min);
    let mut out: Vec<(u32, String)> = Vec::new();
    if let Some(plan) = u.plan() {
        for size in [Size::Large, Size::Medium, Size::Small] {
            for c in plan.groups.iter().flat_map(|g| g.controls).filter(|c| c.size == size) {
                let label = if c.label.is_empty() { "Amount" } else { c.label };
                if out.len() < 3 && turns(c.id) {
                    out.push((c.id, label.to_string()));
                }
            }
        }
        return out;
    }
    u.params.iter().filter(|p| turns(p.id)).take(3).map(|p| (p.id, p.name.clone())).collect()
}
