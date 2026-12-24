//! Drawing the Devices screen: a plate per section with its name along the
//! top, and in its bed a unit per device and a small glowing bay per free
//! position. A unit is a raised module with its LED, tag and keys, a picture
//! of what it is, its name on a backlit strip in the device's colour, and its
//! state and levels behind glass.

use confluence_api::{PosGroup, PosId, PositionState, PositionStatus};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Pos2, Rect, Sense, Stroke, TextEdit, Vec2, WidgetInfo, WidgetType,
};

use crate::bays::{vacant, Bay};
use crate::commands::Edit;
use crate::devices_screen::{
    card_label, device_color, device_groups, face, Confirm, Face, ScreenAction, ScreenState, Views, DOUBLE_CLICK_SECS,
    SHAPES,
};
use crate::gear::icons::Icon;
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Curve, Motion, PHOSPHOR_TAU, POP, SETTLE};
use crate::gear::oled_meter::{self, Geom, MeterStyle};
use crate::gear::skins::{self, GearSkin};
use crate::gear::{desk, paint};
use crate::picture;
use crate::prefs::ViewPrefs;
use crate::rack::{self, SectionSize};
use confluence_api::positions::VAIO_CHANNELS;

/// A section's name along its top.
pub const HEAD_H: f32 = 30.0;
/// Around the bed inside a section's plate.
pub const PAD: f32 = 9.0;
/// Between sections.
pub const SECTION_GAP: f32 = 14.0;
/// A unit's left part: its picture and its name.
const INFO_W: f32 = 158.0;
/// The least and the most a unit asks for, and a compact one's width.
const UNIT_W: (f32, f32) = (312.0, 900.0);
const COMPACT_W: f32 = 268.0;

/// A unit being carried: which, its group, where it was grabbed (from its
/// top-left corner) and the order it would drop into.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayDrag {
    pub pos: PosId,
    pub group: String,
    pub grab: Vec2,
    pub order: Vec<String>,
}

/// A section and its trays: each position group's positions in the user's order.
pub struct SectionView<'a> {
    pub bay: Bay,
    pub groups: Vec<(String, Vec<&'a PositionState>)>,
}

impl SectionView<'_> {
    pub fn trays(&self) -> impl Iterator<Item = &PositionState> {
        self.groups.iter().flat_map(|(_, g)| g.iter().copied())
    }
}

/// A position group's key in the saved order (`win-out`).
pub fn group_key(g: PosGroup) -> String {
    PosId { group: g, index: 0 }.to_string().split(':').next().unwrap_or_default().to_string()
}

/// The sections in screen order, every position in each (spec §1).
pub fn sections<'a>(positions: &'a [PositionState], layout: &crate::prefs::LayoutPrefs) -> Vec<SectionView<'a>> {
    Bay::all()
        .into_iter()
        .filter_map(|bay| {
            let groups: Vec<(String, Vec<&PositionState>)> = bay
                .groups()
                .iter()
                .filter_map(|&g| {
                    let mut of: Vec<&PositionState> = positions.iter().filter(|p| p.pos.group == g).collect();
                    if of.is_empty() {
                        return None;
                    }
                    of.sort_by_key(|p| p.pos.index);
                    let key = group_key(g);
                    let default: Vec<String> = of.iter().map(|p| p.pos.to_string()).collect();
                    let order = crate::arrange::ordered(&default, layout.cards.get(&key).map_or(&[], |v| v.as_slice()));
                    of.sort_by_key(|p| order.iter().position(|k| *k == p.pos.to_string()));
                    Some((key, of))
                })
                .collect();
            (!groups.is_empty()).then_some(SectionView { bay, groups })
        })
        .collect()
}

/// How wide a unit must be for its meter to have full bars.
pub fn unit_width(p: &PositionState, v: &Views, size: SectionSize) -> f32 {
    if size == SectionSize::Compact {
        return COMPACT_W;
    }
    // At full card bars, whatever the style (so switching style never moves units).
    let groups = device_groups(p, v);
    let full = Geom::card().resolve(MeterStyle::Segments, 1.0, 40.0);
    let room = Rect::from_min_size(Pos2::ZERO, Vec2::new(1.0e6, 40.0));
    let bars = oled_meter::meter_layout(&groups, room, &full).width_used;
    // The bars, their scale and readout, and the glass round them.
    (INFO_W + bars + 26.0 + 52.0).clamp(UNIT_W.0, UNIT_W.1)
}

/// The section's size as saved.
pub fn size_of(prefs: &ViewPrefs, bay: Bay) -> SectionSize {
    prefs.layout.section_sizes.get(bay.title()).copied().unwrap_or_default()
}

/// Draws every section, from the top of `ui`'s remaining space, `width` wide at `left`.
#[allow(clippy::too_many_arguments)]
pub fn show_sections(
    ui: &mut egui::Ui,
    left: f32,
    width: f32,
    positions: &[PositionState],
    v: &Views,
    base: &GearSkin,
    palette: &[Color32],
    st: &mut ScreenState,
    motion: &mut Motion,
    prefs: &mut ViewPrefs,
    actions: &mut Vec<ScreenAction>,
) {
    // A newly opened screen's plates and units come up one after the other.
    let mut order = 0;
    for sec in &sections(positions, &prefs.layout) {
        if prefs.layout.hidden_sections.contains(sec.bay.title()) {
            continue;
        }
        let size = size_of(prefs, sec.bay);
        let full_w = ui.available_width();
        let come = motion.arrival(order);
        order += 2;
        ui.set_opacity(come);
        let rise = Vec2::new(0.0, 34.0 * (1.0 - come));
        let Some((unit_h, bay_h)) = size.heights() else {
            let (band, _) = ui.allocate_exact_size(Vec2::new(full_w, HEAD_H + SECTION_GAP), Sense::hover());
            let plate = Rect::from_min_size(Pos2::new(left, band.top()) + rise, Vec2::new(width, HEAD_H));
            paint::panel_lifted(&ui.painter_at(plate.expand(40.0)), plate, base, None, 0.0, 10);
            header(ui, plate, sec, size, base, motion, prefs, st, actions);
            continue;
        };
        let bed_w = width - 2.0 * PAD;
        // A unit of this section being carried: its group shows the order it would drop into.
        let carried = st.tray_drag.clone().filter(|d| sec.groups.iter().any(|(k, _)| *k == d.group));
        let mut groups = sec.groups.clone();
        if let Some(d) = &carried {
            for (_, g) in groups.iter_mut().filter(|(k, _)| *k == d.group) {
                g.sort_by_key(|p| d.order.iter().position(|o| *o == p.pos.to_string()));
            }
        }
        let all: Vec<&PositionState> = groups.iter().flat_map(|(_, g)| g.iter().copied()).collect();
        let units: Vec<&PositionState> = all.iter().copied().filter(|p| !vacant(p)).collect();
        let free: Vec<&PositionState> = all.iter().copied().filter(|p| vacant(p)).collect();
        let widths: Vec<f32> = units.iter().map(|p| unit_width(p, v, size)).collect();
        let plan = rack::plan(bed_w, &widths, unit_h, free.len(), bay_h);

        let plate_h = HEAD_H + plan.height + PAD + 3.0;
        let (band, _) = ui.allocate_exact_size(Vec2::new(full_w, plate_h + SECTION_GAP), Sense::hover());
        let plate = Rect::from_min_size(Pos2::new(left, band.top()) + rise, Vec2::new(width, plate_h));
        let bed = Rect::from_min_size(plate.min + Vec2::new(PAD, HEAD_H + 1.0), Vec2::new(bed_w, plan.height));
        let to_bed = |r: &Rect| r.translate(bed.min.to_vec2());
        // Room for the plate's light and shadow (clipped close, their corners show square).
        let p = ui.painter_at(plate.expand(40.0));
        if ui.is_rect_visible(plate) {
            paint::panel_lifted(&p, plate, base, None, 0.0, 12);
            paint::recess(&p, bed.expand(4.0), base, 9);
            let blanks: Vec<Rect> = plan.plates.iter().map(to_bed).collect();
            plates(&p, &blanks, base);
        }
        let head = Rect::from_min_size(plate.min, Vec2::new(width, HEAD_H));
        header(ui, head, sec, size, base, motion, prefs, st, actions);
        let places: Vec<(&PositionState, Rect)> = free.iter().copied().zip(plan.bays.iter().map(to_bed)).collect();
        bays(ui, &places, sec.bay, base, st, motion, actions);

        let pointer = ui.input(|i| i.pointer.latest_pos());
        let mut held = None;
        let placed: Vec<(&PositionState, Rect)> = units.iter().copied().zip(plan.units.iter().map(to_bed)).collect();
        for (k, &(p, slot)) in placed.iter().enumerate() {
            let come = motion.arrival(order - 1 + k);
            ui.set_opacity(come);
            let slot = slot.translate(Vec2::new(0.0, 46.0 * (1.0 - come)));
            if carried.as_ref().is_some_and(|d| d.pos == p.pos) {
                held = Some((p, slot));
                continue;
            }
            // Units glide to their places (relative to the bed, so scrolling never lags).
            let tid = Id::new(("tray-at", p.pos.to_string()));
            let rel = slot.min - bed.min;
            let x = motion.spring(tid.with("x"), rel.x, SETTLE);
            let y = if come < 1.0 {
                motion.snap(tid.with("y"), rel.y, SETTLE);
                rel.y
            } else {
                motion.spring(tid.with("y"), rel.y, SETTLE)
            };
            let at = Rect::from_min_size(bed.min + Vec2::new(x, y), slot.size());
            let resp = unit(ui, at, p, size, v, base, palette, st, motion, prefs, actions);
            if resp.drag_started() {
                let from = ui.input(|i| i.pointer.press_origin()).or(pointer).unwrap_or(at.center());
                let group = group_key(p.pos.group);
                // Its devices first, then its free positions: as they are shown.
                let order = groups.iter().find(|(k, _)| *k == group).map_or_else(Vec::new, |(_, g)| {
                    let mut g = g.clone();
                    g.sort_by_key(|q| vacant(q));
                    g.iter().map(|q| q.pos.to_string()).collect()
                });
                st.tray_drag = Some(TrayDrag { pos: p.pos, group, grab: from - at.min, order });
            }
        }
        ui.set_opacity(1.0);
        order += placed.len().min(3);
        // The carried unit: lifted, shadowed, under the pointer, kept inside its section.
        if let (Some((p, slot)), Some(d)) = (held, carried) {
            let to = pointer.map_or(slot.min, |ptr| ptr - d.grab);
            let to = Pos2::new(
                to.x.clamp(bed.left() - 4.0, (bed.right() - slot.width() + 4.0).max(bed.left() - 4.0)),
                to.y.clamp(bed.top() - 4.0, (bed.bottom() - slot.height() + 4.0).max(bed.top() - 4.0)),
            );
            let at = Rect::from_min_size(to, slot.size());
            let tid = Id::new(("tray-at", p.pos.to_string()));
            motion.snap(tid.with("x"), at.min.x - bed.min.x, SETTLE);
            motion.snap(tid.with("y"), at.min.y - bed.min.y, SETTLE);
            let lifted = Rect::from_center_size(at.center(), at.size() * 1.02);
            let resp = unit(ui, lifted, p, size, v, base, palette, st, motion, prefs, actions);
            let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let let_go = resp.drag_stopped() || !ui.input(|i| i.pointer.any_down());
            if escape {
                st.tray_drag = None;
            } else if let_go && st.over_bin {
                st.tray_drag = None;
                crate::removal::ask(p, st, actions, motion.now());
            } else if let_go {
                prefs.layout.cards.insert(d.group.clone(), d.order.clone());
                st.tray_drag = None;
            } else if st.over_bin {
                ui.ctx().request_repaint();
            } else {
                // Where it would drop: beside the unit under the pointer, as shown now.
                let shown = |k: &String| placed.iter().find(|(p, _)| p.pos.to_string() == *k).map(|(_, r)| *r);
                let (devices, rest): (Vec<String>, Vec<String>) =
                    d.order.iter().cloned().partition(|k| shown(k).is_some());
                let rects: Vec<Rect> = devices.iter().filter_map(shown).collect();
                let at_ptr = pointer.unwrap_or(at.center());
                let mut order = rack::drop_order(&devices, &d.pos.to_string(), &rects, at_ptr);
                order.extend(rest);
                if let Some(t) = st.tray_drag.as_mut() {
                    t.order = order;
                }
                ui.ctx().request_repaint();
            }
        }
    }
}

/// Vented plates screwed over the empty part of a bed.
fn plates(p: &egui::Painter, blanks: &[Rect], base: &GearSkin) {
    if !lit::on(p.ctx()) {
        for r in blanks {
            p.rect_stroke(
                r.shrink(1.0),
                6.0,
                Stroke::new(1.0, paint::alpha(base.ground_ink, 0.08)),
                egui::StrokeKind::Inside,
            );
        }
        return;
    }
    let mut b = Batch::new();
    let face = skins::shift(base.p3, if base.light() { -0.04 } else { -0.18 });
    for r in blanks {
        let r = r.shrink(1.0);
        b.shadow(r, 6.0, 7.0, Vec2::new(2.0, 3.0), 0.5);
        b.slab(r, 6.0, 2.5, 1.8, Material { rough: 0.5, ..Material::coat(face) });
        let vent = r.shrink2(Vec2::new(22.0, 13.0));
        if vent.width() > 40.0 && vent.height() > 20.0 {
            b.recess(vent, 5.0, 2.0, Material { rough: 0.5, ..Material::grille(skins::shift(face, -0.12)) });
        }
        if r.height() < 40.0 {
            continue;
        }
        for (k, c) in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()].into_iter().enumerate() {
            b.screw(c + corner(k) * 10.0, 3.6, 0.5 + 1.3 * k as f32);
        }
    }
    b.paint(p);
}

/// Inward from corner `k` (left top, right top, left bottom, right bottom).
fn corner(k: usize) -> Vec2 {
    Vec2::new(if k.is_multiple_of(2) { 1.0 } else { -1.0 }, if k < 2 { 1.0 } else { -1.0 })
}

/// A section's name, what it holds and how much of it is in use; a click
/// cycles its size, and its menu picks one or removes what is offline.
#[allow(clippy::too_many_arguments)]
fn header(
    ui: &mut egui::Ui,
    r: Rect,
    sec: &SectionView,
    size: SectionSize,
    base: &GearSkin,
    motion: &mut Motion,
    prefs: &mut ViewPrefs,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
) {
    let bay = sec.bay;
    let what = format!("{} section: {}", bay.title(), size.word());
    let resp = ui.interact(r, Id::new(("rail", bay.title())), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &what));
    let hover = motion.spring(resp.id.with("hover"), if resp.hovered() { 1.0 } else { 0.0 }, SETTLE);
    let used: Vec<&PositionState> = sec.trays().filter(|t| !vacant(t)).collect();
    let p = ui.painter_at(r.expand(20.0));
    let y = r.center().y;
    // Its colour, as a jewel that is lit while the section is in use.
    let jewel = Rect::from_center_size(Pos2::new(r.left() + 20.0, y), Vec2::new(14.0, 6.0));
    let on = if used.is_empty() { 0.12 } else { 1.0 };
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.recess(jewel.expand(2.0), 5.0, 2.5, Material::coat(skins::shift(base.p3, -0.4)));
        b.glow(jewel, 3.0, 10.0, bay.color(), 0.4 * on);
        let glass = Material::plastic(paint::mix(bay.color(), Color32::BLACK, 0.3));
        b.lamp(jewel, 3.0, 2.0, 2.0, glass, bay.color(), 0.8 * on, 1.0);
        b.paint(&p);
        lit::light(ui.ctx(), jewel.center(), 12.0, bay.color(), 0.35 * on, 70.0);
    } else {
        p.rect_filled(jewel, 3.0, paint::alpha(bay.color(), 0.35 + 0.65 * on));
    }
    let left = Pos2::new(r.left() + 36.0, y);
    let k = 0.86 + 0.14 * hover;
    let title = bay.title().to_uppercase();
    let t = paint::etched_text(&p, left, Align2::LEFT_CENTER, &title, base, base.ink, 12.0, true, 0.16, k);
    // The size: three bars, as tall as the section is drawn.
    let mark = Pos2::new(r.right() - 22.0, y);
    for i in 0..3 {
        let lit = i < match size {
            SectionSize::Full => 3,
            SectionSize::Compact => 2,
            SectionSize::Collapsed => 1,
        };
        let bar = Rect::from_center_size(mark + Vec2::new(0.0, 5.0 - 5.0 * i as f32), Vec2::new(13.0, 2.5));
        p.rect_filled(
            bar,
            1.0,
            base.text(base.ink, if lit { 0.65 + 0.35 * hover } else { 0.0 }).gamma_multiply(if lit {
                1.0
            } else {
                0.25
            }),
        );
    }
    let total = sec.trays().count();
    // The figure rolls to what it is now.
    let n = motion.spring(resp.id.with("used"), used.len() as f32, SETTLE).round();
    let count = format!("{n:.0} of {total} in use");
    let at = Pos2::new(mark.x - 16.0, y);
    let c = paint::etched_text(&p, at, Align2::RIGHT_CENTER, &count, base, base.ink, 11.0, false, 0.02, 0.66);
    let names = || {
        let of = |t: &&PositionState| t.device.as_ref().map(|d| crate::devices_screen::split_name(d.kind, &d.name).0);
        used.iter().filter_map(of).take(5).collect::<Vec<_>>().join(", ")
    };
    let says = if size == SectionSize::Collapsed { names() } else { bay.description().to_string() };
    let from = t.right() + 14.0;
    if c.left() - from > 60.0 {
        let f = paint::font(ui.ctx(), "label", 11.0);
        let at = Pos2::new(from, y);
        paint::truncated(&p, at, Align2::LEFT_CENTER, &says, f, base.text(base.ink, 0.6), c.left() - from - 16.0);
    }
    if resp.has_focus() {
        paint::selection_ring(&p, r.shrink(2.0), base, base.ink);
    }
    let resp = resp.on_hover_text(match size {
        SectionSize::Collapsed => "Click to show this section",
        _ => "Click to change the size of this section",
    });
    if resp.clicked() {
        prefs.layout.section_sizes.insert(bay.title().to_string(), size.next());
    }
    let gone = crate::removal::offline(sec.trays());
    egui::Popup::context_menu(&resp).frame(desk::menu_frame()).show(|ui| {
        desk::unfold(ui, |ui| {
            for s in [SectionSize::Full, SectionSize::Compact, SectionSize::Collapsed] {
                let word = s.word();
                let label = format!("{}{}", word[..1].to_uppercase(), &word[1..]);
                if desk::item(ui, None, &label, size == s).clicked() {
                    prefs.layout.section_sizes.insert(bay.title().to_string(), s);
                    ui.close();
                }
            }
            if !gone.is_empty() {
                ui.separator();
                if desk::item(ui, Some(Icon::Bin), "Remove all offline devices\u{2026}", false).clicked() {
                    st.offline_asked = Some(bay.title().to_string());
                    ui.close();
                }
            }
        })
    });
    crate::removal::offline_question(ui.ctx(), r, bay.title(), &gone, base, st, actions);
}

/// The free positions: sockets lit from inside, each with its tag and a plus.
/// A switched-off virtual device has its LED here, which turns it on.
fn bays(
    ui: &mut egui::Ui,
    places: &[(&PositionState, Rect)],
    bay: Bay,
    base: &GearSkin,
    st: &mut ScreenState,
    motion: &mut Motion,
    actions: &mut Vec<ScreenAction>,
) {
    let enabled = ui.is_enabled();
    let lit = lit::on(ui.ctx());
    let mut b = Batch::new();
    let mut words: Vec<(Rect, String, f32, bool)> = Vec::new();
    for &(p, r) in places {
        let id = Id::new(("position-card", p.pos.to_string()));
        let off = p.status == PositionStatus::Off;
        let filling = st.filling.contains(&p.pos);
        let f = face(p, &EMPTY_VIEWS, filling);
        let resp = ui.interact(r, id, Sense::click());
        if st.picker == Some(p.pos) {
            st.picker_anchor = r;
        }
        let label = card_label(&f, !off && !filling);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &label));
        let mut on = false;
        if off {
            let c = Pos2::new(r.left() + 13.0, r.center().y);
            let led = ui.interact(Rect::from_center_size(c, Vec2::splat(14.0)), id.with("led"), Sense::click());
            let what = format!("Turn on {}", p.pos.label());
            led.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
            on = led.on_hover_text("Turn on").clicked() || resp.clicked();
        } else if resp.clicked() && !filling {
            st.open_picker(p.pos, false, r);
        }
        if on {
            st.just_filled.insert(p.pos);
            actions.push(ScreenAction::Edit(switch_edit(p, true)));
        }
        if !ui.is_rect_visible(r) {
            continue;
        }
        let near = resp.contains_pointer() && enabled;
        let hover = motion.spring(id.with("hover"), if near { 1.0 } else { 0.0 }, SETTLE);
        let open = if st.picker == Some(p.pos) || filling { 1.0 } else { hover };
        let press = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
        let c = bay.color();
        let radius = 7.0f32.min(r.height() / 2.0);
        if lit {
            let floor = Material { rough: 0.5, ..Material::coat(paint::mix(skins::shift(base.bed, -0.2), c, 0.07)) };
            b.glowing_recess(r.shrink(1.0), radius, 4.0, floor, c, 0.035 + 0.20 * open);
            if open > 0.02 {
                b.glow(r.shrink(1.0), radius, 12.0, c, 0.30 * open);
                lit::light(ui.ctx(), r.center(), 18.0, c, 0.40 * open, r.width() * 1.2);
            }
        } else {
            let q = ui.painter();
            paint::recess(q, r, base, radius as u8);
            q.rect_filled(r, radius, paint::alpha(c, 0.05 + 0.18 * open));
        }
        if off {
            let at = Pos2::new(r.left() + 13.0, r.center().y);
            if lit {
                paint::lit_led(&mut b, at, 4.0, c, 0.08 + 0.7 * open);
            } else {
                paint::led_glow(ui.painter(), at, base, c, 0.6 * open);
            }
        } else {
            // The plus, two bars of light.
            let at = Pos2::new(r.right() - (r.height() * 0.5).clamp(11.0, 17.0), r.center().y + press);
            let (arm, w) = ((r.height() * 0.19).clamp(3.5, 6.0), 2.2);
            for v in [Vec2::new(arm * 2.0, w), Vec2::new(w, arm * 2.0)] {
                let bar = Rect::from_center_size(at, v);
                if lit {
                    let glass = Material::plastic(paint::mix(c, Color32::BLACK, 0.25));
                    b.glow(bar, 1.0, 5.0, c, 0.10 + 0.5 * open);
                    b.lamp(bar, 1.0, 0.8, 0.8, glass, c, 0.55 + 0.7 * open, 1.0);
                } else {
                    ui.painter().rect_filled(bar, 1.0, paint::alpha(c, 0.7 + 0.3 * open));
                }
            }
        }
        if resp.has_focus() {
            b.glow(r, radius, 6.0, base.accent, 0.8);
        }
        words.push((r, f.tag, open, off));
    }
    b.paint(ui.painter());
    for (r, tag, open, off) in words {
        let left = r.left() + if off { 25.0 } else { 9.0 };
        let room = r.right() - left - if off { 4.0 } else { 22.0 };
        let size = if r.height() < 26.0 { 9.5 } else { 10.0 };
        let f = paint::font(ui.ctx(), "label-bold", size);
        let ink = base.text(base.ground_ink, 0.62 + 0.38 * open);
        let at = Pos2::new(left, r.center().y);
        paint::truncated(ui.painter(), at, Align2::LEFT_CENTER, &tag, f, ink, room);
    }
}

const EMPTY_VIEWS: Views<'static> = Views { slots: &[], health: &[], meters: None, sample_rate: None };

/// The size status pills are lettered at.
pub const MINI_PILL_SIZE: f32 = 9.5;

/// A small status pill at `at` (its left centre).
fn mini_pill(ui: &egui::Ui, p: &egui::Painter, at: Pos2, text: &str, fill: Color32, ink: Color32) -> Rect {
    let f = paint::font(ui.ctx(), "label-bold", MINI_PILL_SIZE);
    let g = p.layout_no_wrap(text.to_string(), f, ink);
    let r = Rect::from_min_size(Pos2::new(at.x, at.y - 7.5), Vec2::new(g.size().x + 11.0, 15.0));
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.lamp(r, 7.5, 2.5, 2.0, Material { rough: 0.4, ..Material::plastic(fill) }, fill, 0.10, 1.0);
        b.paint(p);
    } else {
        p.rect_filled(r, 7.0, fill);
        p.rect_stroke(r, 7.0, Stroke::new(1.0, Color32::from_black_alpha(90)), egui::StrokeKind::Outside);
    }
    p.galley(r.center() - g.size() / 2.0, g, ink);
    r
}

/// The edit that switches `p` on or off.
fn switch_edit(p: &PositionState, on: bool) -> Edit {
    if p.pos.group.is_virtual() {
        Edit::SetVirtual { pos: p.pos, on, shape: None }
    } else {
        Edit::SetEnabled { pos: p.pos, on }
    }
}

/// One device.
#[allow(clippy::too_many_arguments)]
fn unit(
    ui: &mut egui::Ui,
    r: Rect,
    p: &PositionState,
    size: SectionSize,
    v: &Views,
    base: &GearSkin,
    palette: &[Color32],
    st: &mut ScreenState,
    motion: &mut Motion,
    prefs: &ViewPrefs,
    actions: &mut Vec<ScreenAction>,
) -> egui::Response {
    let filling = st.filling.contains(&p.pos);
    let mut f = face(p, v, filling);
    let custom = p.slots.iter().find_map(|id| v.slots.iter().find(|s| s.id == *id)).and_then(|s| s.label.clone());
    if custom.is_some() {
        let (name, sub) = crate::names::display(custom.as_deref(), &f.name, prefs.only_custom_names);
        f.sub = sub.unwrap_or_default();
        f.name = name;
    }
    let id = Id::new(("position-card", p.pos.to_string()));
    let off = p.status == PositionStatus::Disabled;
    let resp = ui.interact(r, id, Sense::click_and_drag());
    if st.picker == Some(p.pos) {
        st.picker_anchor = r;
    }
    let enabled = ui.is_enabled();
    let label = card_label(&f, false);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &label));
    let virt = p.pos.group.is_virtual();
    let compact = size == SectionSize::Compact;
    let own_colour = device_color(p, palette);
    let colour = base.muted(own_colour);
    let now = motion.now();
    let hovered = ui.rect_contains_pointer(r);
    let lift = motion.spring(id.with("lift"), if hovered { 1.0 } else { 0.0 }, SETTLE);
    let pop = if st.just_filled.contains(&p.pos) {
        motion.spring_from(id.with("pop"), 0.94, 1.0, POP)
    } else {
        motion.spring(id.with("pop"), 1.0, POP)
    };
    if pop >= 0.999 {
        st.just_filled.remove(&p.pos);
    }
    let m = Rect::from_center_size(r.center(), (r.size() - Vec2::splat(3.0)) * pop);
    let skin = if off { base.powered_off() } else { *base };
    let online = !off && f.led != Some(skins::RED);
    let mut painter = ui.painter_at(r.expand(36.0));
    if off {
        painter.multiply_opacity(0.8);
    }
    // Under the pointer it lifts, its edge lights in its colour and the light
    // falls on its neighbours; switched on, a light runs over it.
    let m = m.translate(Vec2::new(0.0, -2.0 * lift));
    if lit::on(ui.ctx()) && lift > 0.01 {
        let mut b = Batch::new();
        b.glow(m, 9.0, 16.0, colour, if off { 0.15 } else { 0.45 } * lift);
        b.paint(&painter);
        lit::light(ui.ctx(), m.center_bottom(), 34.0, colour, 0.45 * lift, m.width() * 0.8);
    }
    paint::panel_lifted(&painter, m, &skin, (!off).then_some(colour), lift, 9);
    let t = if online { motion.tween_from(id.with("woke"), 0.0, 1.0, Curve::Linear, 0.7) } else { 1.0 };
    if t < 1.0 {
        let at = Pos2::new(m.left() + m.width() * (1.3 * t - 0.15), m.center().y);
        let k = (std::f32::consts::PI * t).sin();
        lit::light(ui.ctx(), at, 34.0, paint::mix(colour, Color32::WHITE, 0.5), 1.5 * k, m.height() * 1.4);
    }

    // Along the top: LED, tag, pills, keys.
    let row = if compact { m.center().y } else { m.top() + 15.0 };
    let led_at = Pos2::new(m.left() + 14.0, row);
    let seen = st.led_seen.entry(p.pos).or_insert((f.led, now));
    if seen.0 != f.led {
        *seen = (f.led, now);
    }
    let bloom = 1.0 + 0.6 * (1.0 - motion.since(seen.1, 0.4));
    let want = match f.led {
        Some(_) if f.blink => f32::from(u8::from(motion.blink(2.0))),
        Some(_) => 1.0,
        None => 0.0,
    };
    let glow = motion.phosphor(id.with("led"), want, PHOSPHOR_TAU) * bloom;
    paint::led_glow(&painter, led_at, &skin, f.led.unwrap_or(Color32::GRAY), glow);
    // The LED is the unit's power switch (asking first where routes would go);
    // the master clock is always on.
    let led = ui.interact(Rect::from_center_size(led_at, Vec2::splat(14.0)), id.with("led"), Sense::click());
    if !p.master || virt {
        let label = p.pos.label();
        let what = if off { format!("Turn on {label}") } else { format!("Turn off {label}") };
        led.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
        if led.hovered() {
            painter.circle_stroke(led_at, 8.5, Stroke::new(1.0, paint::alpha(skin.ink, 0.6)));
        }
        if led.on_hover_text(if off { "Turn on" } else { "Turn off" }).clicked() {
            if off {
                st.just_filled.insert(p.pos);
                actions.push(ScreenAction::Edit(switch_edit(p, true)));
            } else if virt {
                st.confirm = Some(Confirm { pos: p.pos, clear: false, at: now });
            } else {
                actions.push(ScreenAction::Edit(switch_edit(p, false)));
            }
        }
    } else {
        led.on_hover_text("The master clock is always on");
    }
    // The keys, from the right.
    let key = |k: usize| {
        let side = if compact { 20.0 } else { 21.0 };
        Rect::from_center_size(Pos2::new(m.right() - 18.0 - 27.0 * k as f32, row), Vec2::new(23.0, side))
    };
    let more = format!("Menu of {}", p.pos.label());
    let menu = paint::icon_key(ui, key(0), Icon::Dots, &more, &skin, None).on_hover_text("More for this device");
    let keys_left = if !virt {
        let what = format!("Swap {}", p.pos.label());
        if paint::icon_key(ui, key(1), Icon::Swap, &what, &skin, None).on_hover_text("Swap the device").clicked() {
            st.open_picker(p.pos, true, r);
        }
        let what = format!("Remove {}", p.pos.label());
        let tip = match st.routes.get(&p.pos).copied().unwrap_or(0) {
            0 => "Remove the device (Delete)".to_string(),
            1 => "Remove the device and its route (Delete)".to_string(),
            n => format!("Remove the device and its {n} routes (Delete)"),
        };
        if paint::icon_key(ui, key(2), Icon::Bin, &what, &skin, None).on_hover_text(tip).clicked() {
            crate::removal::ask(p, st, actions, now);
        }
        key(2).left()
    } else {
        // Built in: there is no removing it, but it can be switched off.
        let what = format!("Switch off {}", p.pos.label());
        let tip = "Built in, so it cannot be removed.\nSwitch it off to free its channels.";
        if paint::icon_key(ui, key(1), Icon::Power, &what, &skin, None).on_hover_text(tip).clicked() {
            crate::removal::ask(p, st, actions, now);
        }
        key(1).left()
    };
    let tag_r = paint::tag(&painter, led_at + Vec2::new(17.0, 0.0), Align2::LEFT_CENTER, &f.tag, &skin, 0.82);
    let mut x = tag_r.right() + 8.0;
    if !compact {
        // Pills only where they fit before the keys.
        if p.master && x + 56.0 <= keys_left {
            // The master clock wears the accent, with ink that reads on it.
            let (fill, ink) = (skin.accent, skin.on_accent());
            x = mini_pill(ui, &painter, Pos2::new(x, row), "MASTER", fill, ink).right() + 5.0;
        }
        if let (Some((ins, outs)), PosGroup::Vasio, false) = (p.shape, p.pos.group, off) {
            let text = format!("{outs}\u{d7}{ins}");
            if x + 14.0 + 6.5 * text.chars().count() as f32 <= keys_left {
                // A well in the panel, lettered in the ink that reads on it.
                mini_pill(ui, &painter, Pos2::new(x, row), &text, skin.well, skins::ink_on(skin.well));
            }
        }
    }

    // The picture, and the name under it.
    let kind = p.device.as_ref().map(|d| d.kind);
    let body = Rect::from_min_max(Pos2::new(m.left() + 9.0, m.top() + 30.0), m.max - Vec2::splat(9.0));
    let (strip_at, strip_h, room, well);
    if compact {
        let ow = (m.width() * 0.32).clamp(70.0, 180.0);
        well = Rect::from_min_max(
            Pos2::new(keys_left - 8.0 - ow, m.top() + 9.0),
            Pos2::new(keys_left - 8.0, m.bottom() - 9.0),
        );
        strip_at = Pos2::new(x, row - 9.0);
        strip_h = 18.0;
        room = well.left() - 10.0 - x;
    } else {
        let info = Rect::from_min_size(body.min, Vec2::new(INFO_W - 12.0, body.height()));
        well = Rect::from_min_max(Pos2::new(info.right() + 14.0, body.top() + 1.0), body.max - Vec2::splat(1.0));
        let glass =
            Rect::from_min_max(info.min + Vec2::splat(2.0), Pos2::new(info.right() - 2.0, info.bottom() - 40.0));
        let power = if off {
            0.0
        } else if online {
            1.0
        } else {
            0.3
        };
        picture::window(&painter, glass, 7.0, picture::key_of(p.pos.group, kind), colour, power);
        strip_at = Pos2::new(info.left(), glass.bottom() + 6.0);
        strip_h = 20.0;
        room = info.width();
    }
    let font = paint::font(ui.ctx(), "label-bold", if compact { 11.5 } else { 13.0 });
    let strip_colour = if off { paint::mix(colour, Color32::from_gray(40), 0.6) } else { colour };
    let ink = skins::ink_on(strip_colour);
    let gal = painter.layout_no_wrap(f.name.clone(), font.clone(), ink);
    let strip = Rect::from_min_size(strip_at, Vec2::new((gal.size().x + 16.0).min(room.max(30.0)), strip_h));
    // Parts of the unit drawn over it (strip, meter): its menu opens from them too.
    let mut parts: Vec<egui::Response> = Vec::new();
    if st.renaming.as_ref().is_some_and(|(pos, _)| *pos == p.pos) {
        let at = Rect::from_min_size(strip.min, Vec2::new(room.max(60.0), strip.height()));
        rename_field(ui, at, p, &font, st, actions);
    } else {
        name_strip(&painter, strip, strip_colour, if off { 0.0 } else { 0.32 });
        let at = Pos2::new(strip.left() + 8.0, strip.center().y);
        paint::truncated(&painter, at, Align2::LEFT_CENTER, &f.name, font, ink, strip.width() - 13.0);
        if !p.slots.is_empty() {
            let name_resp = ui.interact(strip, id.with("name"), Sense::click());
            parts.push(name_resp.clone());
            let what = format!("Rename {}", p.pos.label());
            name_resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
            if name_resp.clicked() {
                let t = ui.input(|i| i.time);
                match st.name_click {
                    Some((pos, at)) if pos == p.pos && t - at < DOUBLE_CLICK_SECS => {
                        st.name_click = None;
                        st.renaming = Some((p.pos, custom.clone().unwrap_or_default()));
                    }
                    _ => st.name_click = Some((p.pos, t)),
                }
            }
        }
    }
    if !compact {
        let sub = if off { "off \u{b7} routes kept" } else { &f.sub };
        let at = Pos2::new(strip.left() + 2.0, body.bottom() - 4.0);
        let font = paint::font(ui.ctx(), "label", 10.5);
        paint::truncated(&painter, at, Align2::LEFT_CENTER, sub, font, skin.text(skin.ink, 0.6), room - 4.0);
    }

    // Behind the glass: its state, and its levels.
    paint::oled_well(&painter, well, &skin);
    let groups = if off { Vec::new() } else { device_groups(p, v) };
    let glass = painter.with_clip_rect(well.shrink(3.0).intersect(painter.clip_rect()));
    let mut meter = well.shrink2(Vec2::new(8.0, 7.0));
    if !compact {
        let bright = match f.led {
            Some(c) if c != skins::GREEN => c,
            _ => skin.oled,
        };
        let dim = if off { 0.4 } else { 1.0 };
        paint::oled_text(&glass, Pos2::new(meter.left(), well.top() + 13.0), &f.line1, 17.0, paint::alpha(bright, dim));
        let two = paint::alpha(skin.oled, 0.68 * dim);
        paint::oled_text(&glass, Pos2::new(meter.left(), well.top() + 28.0), &f.line2, 15.0, two);
        meter.min.y = well.top() + 39.0;
        meter.max.y = well.bottom() - 5.0;
    }
    if !groups.is_empty() {
        let what = format!("Channels of {}", p.pos.label());
        let resp = if compact {
            // A run of LEDs for each way.
            let mut mesh = egui::epaint::Mesh::default();
            let n = groups.len().min(2) as f32;
            let h = 5.0;
            for (k, g) in groups.iter().take(2).enumerate() {
                let peak = g.channels.iter().map(|c| c.peak_db).fold(f32::NEG_INFINITY, f32::max);
                let clip = g.channels.iter().any(|c| c.clipped);
                let (level, hold) = motion.ppm(id.with(("run", k)), peak);
                let (level, hold) = (oled_meter::frac(level), oled_meter::frac(hold));
                let y = meter.center().y + (k as f32 - (n - 1.0) / 2.0) * 10.0;
                let run = Rect::from_center_size(Pos2::new(meter.center().x, y), Vec2::new(meter.width(), h));
                oled_meter::led_run(&mut mesh, run, (run.width() / 5.0) as usize, level, hold, clip, false);
                let head = Pos2::new(run.left() + run.width() * level, y);
                lit::light(ui.ctx(), head, 34.0, oled_meter::led_color(level), 0.3 * level, 80.0);
            }
            glass.add(oled_meter::finished(glass.ctx(), mesh));
            ui.interact(well, id.with("meter"), Sense::click())
        } else {
            let ppp = ui.ctx().pixels_per_point();
            let wide = Geom { scale: true, ..Geom::card() };
            let geom =
                oled_meter::fit_geom(&groups, meter.width(), wide.resolve(prefs.meter.style, ppp, meter.height()));
            if prefs.meter.style == MeterStyle::DotMatrix {
                let dots = oled_meter::grid_dots(&geom, ppp, meter.height());
                oled_meter::dot_grid(&glass, well.shrink(2.0), dots);
            }
            oled_meter::meter_widget(ui, id.with("meter"), meter, &groups, &geom, prefs.meter, motion).response
        };
        parts.push(resp.clone());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
        if resp.clicked() {
            st.channels_of = Some(p.pos);
            st.channel_drafts.clear();
        }
    }
    if p.slots.iter().any(|s| st.selected == Some(*s)) {
        let ring = Stroke::new(1.5, paint::alpha(base.accent, 0.9));
        painter.rect_stroke(m.expand(1.0), 10.0, ring, egui::StrokeKind::Outside);
    }
    match st.confirm {
        Some(c) if c.pos == p.pos && c.clear => crate::removal::line(ui, m, p, base, st, actions, now - c.at),
        Some(c) if c.pos == p.pos => confirm_popup(ui.ctx(), r, &skin, st, actions),
        _ => {}
    }
    // The unit's menu opens from its key, and from anywhere on it.
    let mut items =
        |ui: &mut egui::Ui| menu_items(ui, p, palette, own_colour, base, custom.clone(), off, now, st, actions, r);
    egui::Popup::menu(&menu).frame(desk::menu_frame()).show(|ui| desk::unfold(ui, &mut items));
    for part in std::iter::once(&resp).chain(&parts) {
        egui::Popup::context_menu(part).frame(desk::menu_frame()).show(|ui| desk::unfold(ui, &mut items));
    }
    if resp.clicked() {
        if ui.input(|i| i.modifiers.command) && !virt {
            st.open_picker(p.pos, true, r);
        } else if let Some(&slot) = p.slots.first() {
            actions.push(ScreenAction::Select(slot));
        }
    }
    resp
}

/// The strip a name is lettered on: moulded in the device's colour, lit from
/// behind at `k`.
pub fn name_strip(p: &egui::Painter, r: Rect, colour: Color32, k: f32) {
    if !lit::on(p.ctx()) {
        return paint::raised(p, r, colour, 4.0);
    }
    let mut b = Batch::new();
    b.recess(r.expand(1.5), 5.5, 2.0, Material::coat(Color32::from_rgb(16, 17, 21)));
    b.glow(r, 4.0, 9.0, colour, k);
    b.lamp(r, 4.0, 3.0, 2.2, Material { rough: 0.35, ..Material::plastic(colour) }, colour, 0.35 * k, 1.0);
    b.paint(p);
    lit::light(p.ctx(), r.center(), 16.0, colour, 0.5 * k, r.width().max(60.0));
}

/// The strip's text field while the device is being renamed.
fn rename_field(
    ui: &mut egui::Ui,
    r: Rect,
    p: &PositionState,
    font: &FontId,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
) {
    let mut text = st.renaming.as_ref().map(|r| r.1.clone()).unwrap_or_default();
    let edit = ui.put(r, TextEdit::singleline(&mut text).hint_text("Custom name").font(font.clone()));
    if !edit.has_focus() && !edit.lost_focus() {
        edit.request_focus();
    }
    let (enter, escape) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    if escape {
        st.renaming = None;
    } else if edit.lost_focus() || enter {
        st.renaming = None;
        if let Some(&id) = p.slots.first() {
            actions.push(ScreenAction::Edit(Edit::SetSlotLabel { id, channel: None, name: Some(text) }));
        }
    } else if let Some(r) = st.renaming.as_mut() {
        r.1 = text;
    }
}

/// "Turn off VASIO A? Its routes are removed. [Yes] [No]", floating under the tray.
fn confirm_popup(
    ctx: &egui::Context,
    anchor: Rect,
    skin: &GearSkin,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
) {
    let Some(c) = st.confirm else { return };
    let verb = "Turn off";
    let question = format!("{verb} {}? Its routes are removed.", c.pos.label());
    egui::Area::new(Id::new("tray-confirm"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor.left_bottom() + Vec2::new(0.0, 4.0))
        .show(ctx, |ui| {
            let r = ui.available_rect_before_wrap();
            let _ = r;
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&question);
                    if paint::pill_tinted(ui, "Yes", verb, skins::RED, skin).clicked() {
                        st.confirm = None;
                        actions.push(ScreenAction::Edit(Edit::SetVirtual { pos: c.pos, on: false, shape: None }));
                    }
                    if paint::pill_labeled(ui, "No", "Cancel", skin).clicked() {
                        st.confirm = None;
                    }
                });
            });
        });
}

/// The unit's menu: rename it or its channels, colour, VASIO size, master,
/// on/off, swap and remove.
#[allow(clippy::too_many_arguments)]
fn menu_items(
    ui: &mut egui::Ui,
    p: &PositionState,
    palette: &[Color32],
    current: Color32,
    skin: &GearSkin,
    custom: Option<String>,
    off: bool,
    now: f64,
    st: &mut ScreenState,
    actions: &mut Vec<ScreenAction>,
    anchor: Rect,
) {
    let slot = p.slots.first().copied();
    if slot.is_some() && desk::item(ui, Some(Icon::Tag), "Rename\u{2026}", false).clicked() {
        st.renaming = Some((p.pos, custom.clone().unwrap_or_default()));
        ui.close();
    }
    if slot.is_some() && desk::item(ui, Some(Icon::Meter), "Rename channels\u{2026}", false).clicked() {
        st.channels_of = Some(p.pos);
        st.channel_drafts.clear();
        ui.close();
    }
    if let Some(slot) = slot {
        desk::sub(ui, Some(Icon::Palette), "Colour", |ui| {
            ui.horizontal_wrapped(|ui| {
                for c in palette {
                    let (r, cell) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                    ui.painter().circle_filled(r.center(), 8.0, skin.muted(*c));
                    if current == *c {
                        ui.painter().circle_stroke(r.center(), 9.5, Stroke::new(2.0, ui.visuals().text_color()));
                    }
                    let hex = format!("Colour #{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
                    cell.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &hex));
                    if cell.clicked() {
                        let color = Some([c.r(), c.g(), c.b()]);
                        actions.push(ScreenAction::Edit(Edit::SetSlotColor { id: slot, color }));
                        ui.close();
                    }
                }
            });
            if desk::item(ui, None, "Default", false).clicked() {
                actions.push(ScreenAction::Edit(Edit::SetSlotColor { id: slot, color: None }));
                ui.close();
            }
        });
    }
    if p.pos.group == PosGroup::Vasio && !off {
        let (ins, outs) = p.shape.unwrap_or((8, 8)); // engine side: (DAW outputs, DAW inputs)
        desk::sub(ui, Some(Icon::Pads), "VASIO size", |ui| {
            for n in SHAPES {
                if desk::item(ui, None, &format!("{n}\u{d7}{n}"), ins == n && outs == n).clicked() {
                    actions.push(ScreenAction::Edit(Edit::SetVirtual { pos: p.pos, on: true, shape: Some((n, n)) }));
                    ui.close();
                }
            }
            ui.separator();
            ui.label("DAW inputs");
            ui.horizontal(|ui| {
                for n in SHAPES {
                    if desk::choice(ui, outs == n, &n.to_string()).clicked() {
                        actions.push(ScreenAction::Edit(Edit::SetVirtual {
                            pos: p.pos,
                            on: true,
                            shape: Some((ins, n)),
                        }));
                    }
                }
            });
            ui.label("DAW outputs");
            ui.horizontal(|ui| {
                for n in SHAPES {
                    if desk::choice(ui, ins == n, &n.to_string()).clicked() {
                        actions.push(ScreenAction::Edit(Edit::SetVirtual {
                            pos: p.pos,
                            on: true,
                            shape: Some((n, outs)),
                        }));
                    }
                }
            });
            // Any shape in the driver's range, not just the quick picks.
            ui.separator();
            ui.label("Custom (2-128)");
            let (mut daw_out, mut daw_in) = (ins, outs);
            ui.horizontal(|ui| {
                desk::drag(ui, egui::DragValue::new(&mut daw_in).range(2..=128).prefix("in "));
                desk::drag(ui, egui::DragValue::new(&mut daw_out).range(2..=128).prefix("out "));
                if ui.add(desk::small("Set")).clicked() {
                    actions.push(ScreenAction::Edit(Edit::SetVirtual {
                        pos: p.pos,
                        on: true,
                        shape: Some((daw_out, daw_in)),
                    }));
                    ui.close();
                }
            });
        });
    }
    if p.pos.group == PosGroup::Vaio && !off {
        let (playback, recording) = p.shape.unwrap_or((2, 2));
        desk::sub(ui, Some(Icon::Pads), "VAIO channels", |ui| {
            for (label, now, other_way) in [("Apps play", playback, false), ("Apps record", recording, true)] {
                ui.label(label);
                ui.horizontal(|ui| {
                    for n in VAIO_CHANNELS {
                        if desk::choice(ui, now == n, &n.to_string()).clicked() {
                            let shape = if other_way { (playback, n) } else { (n, recording) };
                            actions.push(ScreenAction::Edit(Edit::SetVirtual {
                                pos: p.pos,
                                on: true,
                                shape: Some(shape),
                            }));
                        }
                    }
                });
            }
        });
    }
    if p.pos.group == PosGroup::Asio && !p.master && desk::item(ui, Some(Icon::Clock), "Make master", false).clicked() {
        actions.push(ScreenAction::Edit(Edit::SetMaster { pos: Some(p.pos) }));
        ui.close();
    }
    if !off && desk::item(ui, Some(Icon::Light), "Clear clips", false).clicked() {
        actions.push(ScreenAction::Edit(Edit::ClearClip));
        ui.close();
    }
    ui.separator();
    let virt = p.pos.group.is_virtual();
    if off {
        if desk::item(ui, Some(Icon::Power), "Turn on", false).clicked() {
            st.just_filled.insert(p.pos);
            actions.push(ScreenAction::Edit(switch_edit(p, true)));
            ui.close();
        }
    } else if (!p.master || virt)
        && desk::item(ui, Some(Icon::Power), if virt { "Turn off\u{2026}" } else { "Turn off" }, false).clicked()
    {
        if virt {
            st.confirm = Some(Confirm { pos: p.pos, clear: false, at: now });
        } else {
            actions.push(ScreenAction::Edit(switch_edit(p, false)));
        }
        ui.close();
    }
    if !virt {
        if desk::item(ui, Some(Icon::Swap), "Swap device\u{2026}", false).clicked() {
            st.open_picker(p.pos, true, anchor);
            ui.close();
        }
        if desk::item(ui, Some(Icon::Bin), "Remove", false).clicked() {
            crate::removal::ask(p, st, actions, now);
            ui.close();
        }
    }
}

/// The face of a card, kept for callers that only need its text.
pub fn tray_face(p: &PositionState, v: &Views) -> Face {
    face(p, v, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::all_positions;

    fn st(pos: PosId) -> PositionState {
        PositionState {
            pos,
            status: PositionStatus::Empty,
            device: None,
            shape: None,
            daw: None,
            master: false,
            color: None,
            slots: vec![],
        }
    }

    #[test]
    fn every_position_is_in_its_section_and_groups_follow_the_saved_order() {
        let ps: Vec<PositionState> = all_positions().into_iter().map(st).collect();
        let mut lp = crate::prefs::LayoutPrefs::default();
        lp.cards.insert("win-out".into(), vec!["win-out:3".into(), "win-out:1".into()]);
        let secs = sections(&ps, &lp);
        assert_eq!(secs.iter().map(|s| s.trays().count()).sum::<usize>(), ps.len(), "every position, once");
        let win = secs.iter().find(|s| s.bay == Bay::Windows).unwrap();
        let keys: Vec<&str> = win.groups.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["win-in", "win-out"], "INs, then OUTs");
        let outs: Vec<String> = win.groups[1].1.iter().take(3).map(|p| p.pos.to_string()).collect();
        assert_eq!(outs, vec!["win-out:3", "win-out:1", "win-out:2"]);
        assert_eq!(group_key(PosGroup::NetIn), "net-in");
    }

    #[test]
    fn a_unit_is_wide_enough_for_full_bars_and_a_big_device_is_capped() {
        use confluence_api::{ClockRole, SlotState};
        let slot = |inputs: u32, outputs: u32| SlotState {
            id: 1,
            name: "S".into(),
            device: String::new(),
            role: ClockRole::Soft,
            online: true,
            first_input: 0,
            inputs,
            first_output: 0,
            outputs,
            color: None,
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
        };
        let mut p = st("asio:1".parse().unwrap());
        p.slots = vec![1];
        let width = |ins, outs, size| {
            let slots = [slot(ins, outs)];
            unit_width(&p, &Views { slots: &slots, ..EMPTY_VIEWS }, size)
        };
        assert_eq!(width(2, 2, SectionSize::Full), UNIT_W.0, "a stereo device");
        let (eight, sixteen) = (width(8, 8, SectionSize::Full), width(16, 16, SectionSize::Full));
        assert!(sixteen > eight + 150.0, "{sixteen} for 16x16, {eight} for 8x8");
        assert_eq!(width(64, 64, SectionSize::Full), UNIT_W.1);
        assert_eq!(width(16, 16, SectionSize::Compact), COMPACT_W);
    }
}
