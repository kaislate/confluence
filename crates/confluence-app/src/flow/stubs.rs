//! Cables whose other end is at a device that is off the bench: a short lead
//! out of the jack with the device's name on it. A click brings it back.

use std::collections::{BTreeMap, HashMap, HashSet};

use confluence_api::State;
use eframe::egui::{Align2, Color32, CursorIcon, Id, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType};

use super::cables::{self, Current, Strand};
use super::model;
use super::panel::Key;
use super::patch::{Cable, CableId, Jack, Owners};
use super::pen::Pen;
use crate::gear::lit::Batch;
use crate::gear::paint;
use crate::gear::skins::GearSkin;

/// What hangs at one jack.
pub struct Stub {
    jack: Jack,
    at: Pos2,
    module: Key,
    /// The hidden devices its cables go to or come from.
    pub slots: Vec<u32>,
    names: String,
    level: f32,
    mute: bool,
}

/// The stubs of `all`, given where the jacks on the bench are.
pub fn gather(
    state: &State,
    all: &[Cable],
    jacks: &HashMap<Jack, (Pos2, Key)>,
    current: &Current,
    away: &HashSet<u32>,
) -> Vec<Stub> {
    if away.is_empty() {
        return Vec::new();
    }
    let own = Owners::new(&state.slots);
    let mut out: BTreeMap<Jack, Stub> = BTreeMap::new();
    for c in all {
        for (here, there) in [(c.from, c.to), (c.to, c.from)] {
            let far = own.of(there.source, there.first).map(|o| o.2).filter(|s| away.contains(s));
            let (Some((at, module)), Some(slot)) = (jacks.get(&here), far) else { continue };
            let stub = out.entry(here).or_insert_with(|| Stub {
                jack: here,
                at: *at,
                module: *module,
                slots: Vec::new(),
                names: String::new(),
                level: 0.0,
                mute: true,
            });
            if !stub.slots.contains(&slot) {
                stub.slots.push(slot);
            }
            stub.level = stub.level.max(current.levels.get(&c.id()).copied().unwrap_or(0.0));
            stub.mute &= c.mute();
        }
    }
    let mut out: Vec<Stub> = out.into_values().collect();
    for s in &mut out {
        let more = if s.slots.len() > 1 { format!("  +{}", s.slots.len() - 1) } else { String::new() };
        s.names = format!("{}{more}", model::slot_name(state, s.slots[0]));
    }
    out
}

/// Draws them; the devices one was clicked for.
pub fn show(
    ui: &mut Ui,
    all: &[Stub],
    colour: &dyn Fn(u32) -> Color32,
    z: f32,
    skin: &GearSkin,
    busy: bool,
) -> Option<Vec<u32>> {
    let mut out = None;
    for s in all {
        let way = if s.jack.source { 1.0 } else { -1.0 };
        // The light in it is its source's.
        let own = colour(if s.jack.source { s.module.slot } else { s.slots[0] });
        let end = s.at + Vec2::new(64.0 * way, 6.0) * z;
        let (a, b) = if s.jack.source { (s.at, end) } else { (end, s.at) };
        let lead = Strand {
            id: CableId { input: s.jack.first, output: s.jack.first, stereo: s.jack.wide == 2 },
            ends: (s.module, s.module),
            colour: own,
            level: s.level,
            phase: None,
            mute: s.mute,
            invert: false,
            course: cables::hang(a, b, z, 12),
            gold: 0.0,
            hot: 0.0,
            near: false,
        };
        cables::draw(ui.painter(), std::slice::from_ref(&lead), &cables::Harness::default(), z, skin, |_| true);
        let p = ui.painter().clone();
        if z < 0.3 {
            continue;
        }
        let f = paint::font(ui.ctx(), "label-bold", 11.0 * z);
        let w = p.layout_no_wrap(s.names.clone(), f, skin.ink).size().x.min(150.0 * z) + 20.0 * z;
        let size = Vec2::new(w, 21.0 * z);
        let r = Rect::from_center_size(end + Vec2::new(way * (w / 2.0 - 2.0 * z), 0.0), size);
        let id = Id::new(("flow-stub", s.jack.source, s.jack.first, s.jack.wide));
        let resp = ui.interact(r, id, if busy { Sense::hover() } else { Sense::click() });
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| {
            let word = if s.jack.source { "to" } else { "from" };
            WidgetInfo::labeled(WidgetType::Button, true, format!("Cable {word} hidden {}", s.names))
        });
        let t = paint::touch(ui.ctx(), &resp);
        let face = colour(s.slots[0]);
        let mut b = Batch::new();
        b.glow(r, 10.0 * z, 12.0 * z, face, 0.25 * s.level + 0.4 * t.hover);
        let tone = paint::mix(paint::mix(skin.p3, Color32::BLACK, 0.55), face, 0.16);
        b.pane(r, 10.0 * z, tone, 0.9, face, 0.35 + 0.8 * t.hover, t.hover);
        b.paint(&p);
        let pen = Pen { p: &p, z, s: skin };
        let ink = if skin.light() { Color32::WHITE } else { skin.ink };
        pen.text(r.center(), Align2::CENTER_CENTER, &s.names, 11.0, true, ink, 150.0);
        if resp.clicked() {
            out = Some(s.slots.clone());
        }
        resp.on_hover_text(format!("{} is hidden. Click to show it.", s.names));
    }
    out
}
