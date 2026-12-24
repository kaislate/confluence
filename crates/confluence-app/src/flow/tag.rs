//! The glass tag on a cable: what it carries, and its controls.

use eframe::egui::{Align2, Color32, Id, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType};

use super::parts::{self, Turn, Turned};
use super::patch::{Cable, CableId};
use super::pen::{self, Pen};
use crate::gear::lit::Batch;
use crate::gear::motion::Motion;
use crate::gear::paint;
use crate::gear::skins::{GearSkin, AMBER, OLED_CYAN, RED};

pub const SIZE: Vec2 = Vec2::new(292.0, 78.0);
/// How long the tag stays after the pointer has left it.
pub const LINGER: f64 = 0.45;
/// How long the pointer rests on a cable before its tag comes.
pub const WAIT: f64 = 0.10;

/// The tag shown, and since when.
#[derive(Clone, Copy, Debug)]
pub struct Tag {
    pub id: CableId,
    /// How far along the cable it hangs, 0..1.
    pub along: f32,
    pub since: f64,
    /// When the pointer was last on the cable or the tag.
    pub touched: f64,
}

/// What was done on a tag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Done {
    Gain(f32),
    Mute,
    Invert,
    Delete,
    Between,
}

/// Where the tag of a cable touched at `at` goes: over it, inside `area`.
pub fn place(area: Rect, at: Pos2) -> Rect {
    let area = area.shrink(10.0);
    let above = at.y - SIZE.y - 18.0 >= area.top();
    let y = if above { at.y - SIZE.y - 18.0 } else { at.y + 20.0 };
    let x = (at.x - SIZE.x / 2.0).clamp(area.left(), (area.right() - SIZE.x).max(area.left()));
    Rect::from_min_size(Pos2::new(x, y), SIZE)
}

/// Draws the tag; what was done, and whether the pointer is on it.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    r: Rect,
    c: &Cable,
    name: &str,
    level_db: f32,
    s: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    patching: bool,
    colour: Color32,
    gleam: f32,
) -> (Option<Done>, bool) {
    let id = Id::new(("flow-tag", c.id()));
    let body = ui.interact(r, id, Sense::click_and_drag());
    body.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("Cable {name}")));
    let p = ui.painter().clone();
    let pen = Pen { p: &p, z: 1.0, s };
    let hover = paint::touch(ui.ctx(), &body).hover;
    let mut b = Batch::new();
    b.shadow(r, 12.0, 26.0, Vec2::new(8.0, 14.0), 0.75);
    b.pane(r, 12.0, paint::mix(s.p3, s.ground, 0.25), 0.90, colour, 0.9 + 0.5 * hover, gleam);
    b.glow(r, 12.0, 18.0, colour, 0.20 + 0.15 * hover);
    b.paint(&p);
    let mut done = None;
    let db = c.gain();
    let t = Turn {
        at: parts::gain_at(db),
        from: parts::gain_at(0.0),
        arc: crate::faces::controls::on_plate(s.accent, s),
        step: 0.02,
        notches: 0,
        accessible: "Cable gain",
        value: &parts::gain_text(db),
        enabled: editable,
    };
    let (_, turned) = parts::knob(ui, &pen, r.min + Vec2::new(36.0, 39.0), 52.0, id.with("gain"), &t);
    match turned {
        Some(Turned::To(at)) => done = Some(Done::Gain(parts::gain_of(at))),
        Some(Turned::Reset) => done = Some(Done::Gain(0.0)),
        None => {}
    }
    let x = r.left() + 70.0;
    pen.text(Pos2::new(x, r.top() + 14.0), Align2::LEFT_CENTER, name, 11.0, true, s.ink, SIZE.x - 82.0);
    let ink = s.text(s.ink, 0.85);
    pen.text(Pos2::new(x, r.top() + 31.0), Align2::LEFT_CENTER, &parts::gain_text(db), 12.0, true, ink, 62.0);
    let bar = Rect::from_min_size(Pos2::new(x + 66.0, r.top() + 27.0), Vec2::new(r.right() - x - 78.0, 8.0));
    let (level, hold) = motion.ppm(id.with("level"), level_db);
    if pen.lit() {
        let mut b = Batch::new();
        pen::meter(&mut b, bar, level, hold, 1.0);
        b.paint(&p);
    } else {
        paint::meter(&p, bar, level, hold, false);
    }
    let keys = [
        ("M", if c.mute() { "Unmute cable" } else { "Mute cable" }, c.mute(), RED, Done::Mute, 30.0),
        ("\u{d8}", "Invert cable", c.invert(), AMBER, Done::Invert, 30.0),
        ("\u{d7}", "Delete cable", false, RED, Done::Delete, 30.0),
        ("+ Effect", "Put an effect in between", false, OLED_CYAN, Done::Between, 84.0),
    ];
    let mut kx = x;
    ui.add_enabled_ui(editable, |ui| {
        for (sign, what, on, glow, does, w) in keys {
            if does == Done::Between && !patching {
                continue;
            }
            let k = Rect::from_min_size(Pos2::new(kx, r.top() + 45.0), Vec2::new(w, 23.0));
            kx += w + 7.0;
            let resp = parts::key(ui, &pen, k, id.with(sign), sign, what, on, glow);
            if resp.on_hover_text(what).clicked() {
                done = Some(does);
            }
        }
    });
    let on = ui.rect_contains_pointer(r.expand(4.0)) || body.dragged();
    (done, on)
}
