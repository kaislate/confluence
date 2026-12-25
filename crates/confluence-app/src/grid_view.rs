//! Drawing the matrix as a patch bay: a drilled board for every pair of
//! devices, a glass cap in its input's colour on each routed crosspoint, and
//! fibres that carry the light of a signal from its input's port along the
//! row to the cap, and down the column to the output's port. The devices are
//! plates round the bed, a meter and a port for every channel. Three states
//! read apart: the hovered row and column carry a neutral crosshair, the
//! selection an accent sight line from its two names to its cell (and a
//! ring), and the channels that carry a route are lettered stronger, their
//! ports lit, so the live part of a large matrix shows before any cell is
//! read. Only visible cells are drawn; each is an accessibility node labelled
//! `‹slot› in n → ‹slot› out m`.

use std::collections::{HashMap, HashSet};

use confluence_api::{byte_db, MeterFrame, PointState};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, WidgetType,
};
use egui::epaint::TextShape;

use crate::arrange::{coverage, Coverage};
use crate::commands::Edit;
use crate::gear::lit::{self, Batch, Cable, Material};
use crate::gear::motion::{Curve, Motion, POP, SETTLE};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};
use crate::matrix::{cell_edit, Band, CellInput, GridLayout, Selection, SEP};
use crate::skin::Look;
use crate::theme;
use crate::zone::Zone;

/// The margins round the bed: channel names read across on the left and upward
/// along the top, a meter beside each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margin {
    /// Width of the row headers, height of the column headers.
    pub w: f32,
    pub h: f32,
    /// How long a channel's meter is.
    ladder: f32,
}

impl Margin {
    /// The margins for a matrix with `area` to show in: a small one keeps its
    /// room for cells.
    pub fn of(area: Vec2) -> Margin {
        if area.x < 560.0 || area.y < 380.0 {
            Margin { w: 172.0, h: 126.0, ladder: 20.0 }
        } else {
            Margin { w: 214.0, h: 164.0, ladder: 40.0 }
        }
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.w, self.h)
    }

    /// From the bed's edge to where a channel's name begins.
    fn name_from(&self) -> f32 {
        FOOT + self.ladder + 7.0
    }
}

/// Badges are drawn from this cell size up; below it gain shows as dot size.
pub const BADGE_FROM: f32 = 20.0;
/// Below this gain a route is a hollow ring rather than a darker square.
pub const RING_BELOW_DB: f32 = -40.0;
/// How many lamps a channel's meter has.
const RUNGS: usize = 10;
/// From the bed's edge to the middle of a port, and to the foot of a meter.
const PORT: f32 = 12.0;
const FOOT: f32 = 22.0;
/// How long a new route's flash lasts.
const BORN_SECS: f64 = 0.45;
/// The size channel names are lettered at in the margins.
pub const NAME_SIZE: f32 = 10.5;
/// The hovered row and column's tint (the ground's ink at this strength).
pub const HOVER_ALPHA: f32 = 0.06;
/// The selection's sight line (the accent at this strength).
pub const SIGHT_ALPHA: f32 = 0.13;

#[derive(Default)]
pub struct GridActions {
    pub edits: Vec<Edit>,
    pub select: Option<Selection>,
    /// A new cell size (Ctrl+wheel).
    pub zoom: Option<f32>,
    /// Bands to fold or unfold: (inputs?, layout key).
    pub fold: Vec<(bool, String)>,
    /// Bands to move: (inputs?, layout key, insertion point among the bands).
    pub moves: Vec<(bool, String, usize)>,
    /// Fold (true) or unfold every band of one side: (inputs?, fold?).
    pub fold_all: Option<(bool, bool)>,
    /// Something to do to the selected cell or zone.
    pub zone_op: Option<crate::zone::Op>,
    /// Buses in series to show in full (true) or by their ends: their band keys.
    pub open_run: Option<(Vec<String>, bool)>,
    /// Show every such run by its ends (true) or in full.
    pub chain_ends: Option<bool>,
    /// Leave out the devices hidden on the Flow screen, or show them.
    pub leave_out_hidden: Option<bool>,
}

/// What the grid remembers between frames.
#[derive(Default)]
pub struct GridState {
    /// Channels no scene recall touches (`None`: the engine has no such thing).
    pub recall_safe: Option<confluence_api::RecallSafe>,
    /// The hovered cell (row, column).
    pub hover: Option<(usize, usize)>,
    /// Cells whose lift or pop is still moving.
    pub moving: HashSet<(u32, u32)>,
    /// Routes that just appeared, and when: each flashes once.
    pub born: HashMap<(u32, u32), f64>,
    /// The grid's scroll offset last frame.
    pub offset: Vec2,
    /// Where the minimap asked the grid to scroll (applied next frame).
    pub scroll_to: Option<Vec2>,
    /// Bumped whenever the set of routes changes (the minimap's dots follow it).
    pub routes_version: u64,
    /// The minimap's route dots, kept between frames.
    pub mini_dots: crate::minimap::DotCache,
    /// The band whose strip is being dragged: (inputs?, layout key).
    pub strip_drag: Option<(bool, String)>,
    /// Where it would land if let go now (an insertion point among the bands).
    pub strip_drop: Option<usize>,
    /// The name being typed for a device or channel.
    pub renaming: Option<Rename>,
    /// The cell a zone is being dragged from.
    pub zone_from: Option<(u32, u32)>,
    /// Whether routes were copied, to offer Paste.
    pub can_paste: bool,
}

/// A device or channel being renamed in place.
pub struct Rename {
    pub slot: u32,
    /// Its band's layout key: slot ids are reused after an engine restart.
    pub key: String,
    /// The channel, or `None` for the device.
    pub channel: Option<confluence_api::ChannelRef>,
    pub text: String,
    /// Its custom name when the box opened.
    pub original: Option<String>,
    /// Its own name, shown while the box is empty.
    pub hint: String,
    /// Where the box sits.
    pub at: Rect,
    focused: bool,
}

impl Rename {
    fn new(
        slot: u32,
        key: String,
        channel: Option<confluence_api::ChannelRef>,
        custom: Option<String>,
        hint: String,
        at: Rect,
    ) -> Self {
        let text = custom.clone().unwrap_or_default();
        Rename { slot, key, channel, text, original: custom, hint, at, focused: false }
    }
}

/// Pixels of touchpad (point-unit) scrolling per gain step.
pub const POINTS_PER_NOTCH: f32 = 50.0;

/// Gain steps for one wheel event: a mouse notch is one step, a touchpad
/// moves in fractions of one, a page is three.
pub fn notches(unit: egui::MouseWheelUnit, dy: f32) -> f32 {
    match unit {
        egui::MouseWheelUnit::Line => dy,
        egui::MouseWheelUnit::Point => dy / POINTS_PER_NOTCH,
        egui::MouseWheelUnit::Page => dy * 3.0,
    }
}

fn wheel_notches(ui: &egui::Ui) -> f32 {
    ui.input(|i| {
        i.events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit, delta, .. } => notches(*unit, delta.y),
                _ => 0.0,
            })
            .sum()
    })
}

/// "From … / To … / state": the arrow of the accessible label is not in
/// every face, so the tooltip spells it out.
fn tooltip(label: &str, p: Option<&PointState>) -> String {
    let (from, to) = label.split_once(" \u{2192} ").unwrap_or((label, ""));
    let ends = if to.is_empty() { from.to_string() } else { format!("From {from}\nTo {to}") };
    match p {
        None => format!("{ends}\nno route"),
        Some(p) => format!(
            "{ends}\n{:+.1} dB{}{}",
            p.gain_db,
            if p.mute { ", muted" } else { "" },
            if p.invert { ", inverted" } else { "" }
        ),
    }
}

/// The gain badge: "0", "−6", "+3".
pub fn badge_text(db: f32) -> String {
    let n = db.round();
    if n == 0.0 || !n.is_finite() {
        "0".into()
    } else if n > 0.0 {
        format!("+{n:.0}")
    } else {
        format!("\u{2212}{:.0}", -n)
    }
}

/// The side of a routed square in a cell of `cell` px at `scale`.
pub fn routed_side(cell: f32, scale: f32) -> f32 {
    ((cell - 6.0).max(cell * 0.6)).max(6.0) * scale
}

/// How strongly a channel's name is lettered: full under the pointer or the
/// selection, strong while it carries a route, quiet otherwise (the skin
/// raises quiet to its contrast floor).
pub fn name_strength(lit: bool, routed: bool) -> f32 {
    if lit {
        1.0
    } else if routed {
        0.86
    } else {
        0.5
    }
}

/// How a routed crosspoint is painted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteFace {
    /// The square's colour, as seen (opaque).
    pub fill: Color32,
    /// Ink for the badge and marks on it: black or white, whichever reads.
    pub mark: Color32,
    /// The edge under a mark, so it shows on any fill.
    pub outline: Color32,
    /// Too quiet to be a square: a ring, with the bed showing through.
    pub hollow: bool,
}

/// The face of a route in a band of `colour` on a bed of `bed`: brighter
/// with gain, greyed and sunk toward the bed while muted (it passes
/// nothing), and faded when `dim` (its device is away, or the engine is).
/// The mark ink is picked against the colour actually painted, so a badge
/// stays readable on a dark, quiet route as on a bright one.
/// How loud a route is, 0..1: its input's meter byte after its gain.
pub fn route_level(byte: u8, p: &PointState) -> f32 {
    if p.mute || byte == 0 {
        return 0.0;
    }
    ((byte_db(byte) + p.gain_db + 60.0) / 60.0).clamp(0.0, 1.0)
}

pub fn route_face(colour: Color32, bed: Color32, gain_db: f32, mute: bool, dim: bool) -> RouteFace {
    let mut fill = theme::scale(colour, theme::gain_brightness(gain_db));
    if mute {
        fill = paint::mix(skins::desaturate(fill, 0.8), bed, 0.45);
    }
    if dim {
        fill = skins::over(bed, fill, 0.5);
    }
    let fill = Color32::from_rgb(fill.r(), fill.g(), fill.b());
    let mark = if skins::contrast(Color32::BLACK, fill) >= skins::contrast(Color32::WHITE, fill) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let outline = if mark == Color32::WHITE { Color32::from_black_alpha(160) } else { Color32::from_white_alpha(160) };
    RouteFace { fill, mark, outline, hollow: gain_db < RING_BELOW_DB }
}

/// The band's colour on screen (offline bands go grey).
fn band_colour(look: &Look, skin: &GearSkin, band: &Band) -> Color32 {
    if band.online {
        skin.muted(look.band(band))
    } else {
        skins::desaturate(paint::mix(skin.bed, skin.ground_ink, 0.35), 1.0)
    }
}

/// Draws the grid; `lookup` gives a point's shown route and whether it is
/// pending; `fresh` holds the routes that appeared this frame (they pop).
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    layout: &GridLayout,
    look: &Look,
    skin: &GearSkin,
    motion: &mut Motion,
    gs: &mut GridState,
    lookup: &dyn Fn((u32, u32)) -> (Option<PointState>, bool),
    selection: &Selection,
    fresh: &HashSet<(u32, u32)>,
    routes: &HashSet<(u32, u32)>,
    editable: bool,
    meters: Option<&MeterFrame>,
) -> GridActions {
    let mut actions = GridActions::default();
    let selected = match *selection {
        Selection::Cell { input, output } => Some((input, output)),
        _ => None,
    };
    let selected_block = match *selection {
        Selection::Block { inputs, outputs } => Some((inputs, outputs)),
        _ => None,
    };
    // A zone's channels: its cells are outlined together, once.
    let zone = matches!(selection, Selection::Zone { .. }).then(|| Zone::of(layout, selection)).flatten();
    let in_zone = |p: (u32, u32)| zone.as_ref().is_some_and(|z| z.inputs.contains(&p.0) && z.outputs.contains(&p.1));
    let input_level = |ch: u32| -> u8 {
        meters.and_then(|m| m.inputs.get(ch.checked_sub(m.first_input)? as usize)).map_or(0, |lv| lv[0])
    };
    let selected_slot = match *selection {
        Selection::Slot(id) => Some(id),
        _ => None,
    };
    // The channels that carry a route: their names are lettered stronger.
    let used_in: HashSet<u32> = routes.iter().map(|p| p.0).collect();
    let used_out: HashSet<u32> = routes.iter().map(|p| p.1).collect();
    let band_used = |band: &Band, used: &HashSet<u32>| {
        (band.first_channel..band.first_channel + band.channels).any(|c| used.contains(&c))
    };
    let (ctrl, fine) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
    if ctrl && ui.ui_contains_pointer() {
        let n = wheel_notches(ui);
        if n != 0.0 {
            actions.zoom = Some(layout.cell + n.signum() * 2.0);
            ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
        }
    }
    let margin = Margin::of(ui.available_size());
    let (gw, gh) = layout.size();
    let cell = layout.cell;
    let skinned = look.has_image("cell_routed") || look.has_image("cell_empty");
    let mut hover_now: Option<(usize, usize)> = None;
    let blink = motion.blink(2.0);
    let mut area = ScrollArea::both().auto_shrink(false).id_salt("matrix");
    if let Some(o) = gs.scroll_to.take() {
        area = area.scroll_offset(o);
    }
    area.show_viewport(ui, |ui, viewport| {
        let (outer, _) = ui.allocate_exact_size(Vec2::new(margin.w + gw, margin.h + gh), Sense::hover());
        let origin = outer.min + margin.size();
        let (rows, cols) =
            layout.visible(viewport.min.x, viewport.min.y, viewport.max.x - margin.w, viewport.max.y - margin.h);
        // The part of the screen where cells show: below and right of the sticky headers.
        let cell_area =
            Rect::from_min_max(outer.min + viewport.min.to_vec2() + margin.size(), outer.min + viewport.max.to_vec2());
        let grid = Rect::from_min_size(origin, Vec2::new(gw, gh));
        let bed = ui.painter_at(cell_area);
        let level_of = |input: bool, ch: u32| -> f32 {
            let of = |m: &MeterFrame| {
                let (list, first) = if input { (&m.inputs, m.first_input) } else { (&m.outputs, m.first_output) };
                list.get(ch.checked_sub(first)? as usize).map(|lv| level_fraction(lv[0]))
            };
            meters.and_then(of).unwrap_or(0.0)
        };
        let loudest = |b: &Band, input: bool| {
            (b.first_channel..b.first_channel + b.channels).map(|c| level_of(input, c)).fold(0.0f32, f32::max)
        };
        boards(&bed, grid, cell_area, layout, look, skin, &loudest);
        // The selection's sight line: from its two names to its cell, in
        // the accent. It stays while the pointer is elsewhere.
        let chosen = crate::matrix::selection_cell(layout, selection);
        if let Some((r, c)) = chosen.filter(|_| zone.is_none()) {
            let (x, y) = (origin.x + layout.cols.pos(c), origin.y + layout.rows.pos(r));
            // It brightens with what the selected route carries.
            let heard = layout
                .point(r, c)
                .and_then(|p| lookup(p).0.map(|pt| route_level(input_level(p.0), &pt)))
                .unwrap_or(0.0);
            let tint = paint::alpha(skin.accent, SIGHT_ALPHA * (1.0 + 1.5 * heard));
            bed.rect_filled(Rect::from_min_max(Pos2::new(grid.left(), y), Pos2::new(x + cell, y + cell)), 0.0, tint);
            bed.rect_filled(Rect::from_min_max(Pos2::new(x, grid.top()), Pos2::new(x + cell, y)), 0.0, tint);
        }
        // The crosshair: the hovered row and column, in the ground's ink.
        if let Some((r, c)) = gs.hover {
            let ty = motion.tween(Id::new("cross-row"), layout.rows.pos(r), Curve::Enter, 0.09);
            let tx = motion.tween(Id::new("cross-col"), layout.cols.pos(c), Curve::Enter, 0.09);
            let tint = paint::alpha(skin.ground_ink, HOVER_ALPHA);
            bed.rect_filled(Rect::from_min_size(Pos2::new(grid.left(), origin.y + ty), Vec2::new(gw, cell)), 0.0, tint);
            bed.rect_filled(Rect::from_min_size(Pos2::new(origin.x + tx, grid.top()), Vec2::new(cell, gh)), 0.0, tint);
        }
        // The route under the pointer shows its whole path, signal or not.
        let traced = gs.hover.filter(|(r, c)| layout.point(*r, *c).is_some_and(|p| routes.contains(&p)));
        if traced.is_some() && !motion.reduce {
            motion.follow_signal();
        }
        // Reduced motion: the light stands still in the fibres.
        let flowing = if motion.reduce { 0.0 } else { motion.now() };
        fibres(&bed, grid, cell_area, layout, look, skin, routes, &lookup, &level_of, traced, flowing);
        let now = motion.now();
        gs.born.extend(fresh.iter().map(|p| (*p, now)));
        gs.born.retain(|_, at| now - *at < BORN_SECS);
        if !gs.born.is_empty() {
            motion.wake();
        }
        let ink = skin.ground_ink;
        let badge_font = paint::font(ui.ctx(), "label-bold", badge_size(cell));
        // The caps are one draw under their marks, however many there are.
        let mut caps = Batch::new();
        let mut marks: Vec<Cap> = Vec::new();
        let mut rings: Vec<Rect> = Vec::new();
        for r in rows.clone() {
            let row_band = layout.rows.at(r).map(|(b, _)| b);
            let row_colour = row_band.map(|b| band_colour(look, skin, b)).unwrap_or(ink);
            for c in cols.clone() {
                if layout.folded(r, c) {
                    let at =
                        Folded { origin, cell_area, colour: row_colour, bed: skin.bed, ink, selected: selected_block };
                    folded_cell(ui, &bed, layout, (r, c), &at, routes, skin, &mut hover_now, &mut actions);
                    continue;
                }
                let Some(p) = layout.point(r, c) else { continue };
                // Strings are built only when asked for: the label when the
                // accessibility tree is active, the tooltip on hover.
                let label = || layout.label(r, c).unwrap_or_default();
                let (cx, cy) = layout.cell_pos(r, c);
                let rect = Rect::from_min_size(origin + Vec2::new(cx, cy), Vec2::splat(cell));
                // Only the visible part of a cell takes the pointer: a cell scrolled
                // under a header must not take clicks meant for the header.
                let hit = rect.intersect(cell_area);
                if !hit.is_positive() {
                    continue;
                }
                // Read-only (no engine): a click still selects, to inspect the cell.
                let sense = if editable { Sense::click_and_drag() } else { Sense::click() };
                let resp = ui.interact(hit, Id::new(("cell", p)), sense);
                let is_selected = selected == Some(p);
                resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, editable, is_selected, label()));
                let (cur, pending) = lookup(p);
                let online = row_band.is_some_and(|b| b.online) && layout.cols.at(c).is_some_and(|(b, _)| b.online);
                let dim = !online || !editable;
                if resp.hovered() {
                    hover_now = Some((r, c));
                }
                // Motion: a hovered route lifts, a new one pops in.
                let is_fresh = fresh.contains(&p);
                let animate = resp.hovered() || is_fresh || gs.moving.contains(&p);
                let scale = if animate && cur.is_some() {
                    let lift =
                        motion.spring(Id::new(("cell-lift", p)), if resp.hovered() { 1.08 } else { 1.0 }, SETTLE);
                    let pop = if is_fresh {
                        motion.spring_from(Id::new(("cell-pop", p)), 0.6, 1.0, POP)
                    } else {
                        motion.spring(Id::new(("cell-pop", p)), 1.0, POP)
                    };
                    let s = lift * pop;
                    if resp.hovered() || (s - 1.0).abs() > 0.002 {
                        gs.moving.insert(p);
                    } else {
                        gs.moving.remove(&p);
                    }
                    s
                } else {
                    gs.moving.remove(&p);
                    1.0
                };
                if skinned {
                    look.paint_cell(ui.painter(), rect, cur.as_ref(), pending, selected == Some(p), dim);
                } else {
                    let level = cur.as_ref().map_or(0.0, |pt| route_level(input_level(p.0), pt));
                    let born = gs.born.get(&p).map_or(1.0, |at| ((now - at) / BORN_SECS) as f32);
                    let face = Face { colour: row_colour, bed: skin.bed, ink, dim, scale, blink, pending, level, born };
                    let hovered = resp.hovered() && editable;
                    if is_selected {
                        let halo = rect.shrink(1.0);
                        caps.glow(halo, 5.0, cell * 0.5, skin.accent, 0.35);
                        lit::light(ui.ctx(), rect.center(), 40.0, skin.accent, 0.10, cell * 4.0);
                    }
                    cap(ui.ctx(), &mut caps, rect, cur.as_ref(), &face, hovered);
                    if cur.is_some() || pending || hovered {
                        marks.push(Cap { rect, route: cur.clone(), face });
                    }
                    if is_selected {
                        rings.push(rect);
                    }
                }
                let resp = resp.on_hover_ui(|ui| {
                    ui.label(tooltip(&label(), cur.as_ref()));
                });
                let pick = || {
                    if fine {
                        crate::matrix::stretched(selection, p)
                    } else {
                        Selection::Cell { input: p.0, output: p.1 }
                    }
                };
                if !editable {
                    if resp.clicked() {
                        actions.select = Some(pick());
                    }
                    continue;
                }
                // A drag from an empty cell, or with Ctrl from any, draws a zone
                // to the cell under the pointer.
                if resp.drag_started() && (cur.is_none() || ctrl) {
                    gs.zone_from = Some(p);
                }
                let zoning = gs.zone_from == Some(p);
                if zoning {
                    if let Some(at) = resp.interact_pointer_pos() {
                        let at = cell_area.shrink(1.0).clamp(at) - origin;
                        if let Some(to) = layout.cell_at(at.x, at.y).and_then(|(r, c)| layout.point(r, c)) {
                            let from = Selection::Cell { input: p.0, output: p.1 };
                            actions.select = Some(crate::matrix::stretched(&from, to));
                        }
                    }
                    if resp.drag_stopped() || !resp.dragged() {
                        gs.zone_from = None;
                    }
                }
                let mut wheel = 0.0;
                if resp.hovered() && cur.is_some() && !ctrl {
                    wheel = wheel_notches(ui);
                    // egui spreads a wheel notch's scrolling over several frames:
                    // absorb it on every frame the pointer stays on the route, so
                    // the grid never moves another cell under the pointer.
                    ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
                }
                let input = CellInput {
                    clicked: resp.clicked(),
                    double_clicked: resp.double_clicked(),
                    drag_dy: if resp.dragged() && !zoning { resp.drag_delta().y } else { 0.0 },
                    wheel_notches: wheel,
                    fine,
                };
                if let Some(e) = cell_edit(p, cur.as_ref(), &input) {
                    actions.edits.push(e);
                }
                if resp.clicked() {
                    actions.select = Some(pick());
                } else if resp.drag_started() {
                    actions.select = Some(Selection::Cell { input: p.0, output: p.1 });
                }
                if in_zone(p) {
                    resp.context_menu(|ui| {
                        let any = zone.as_ref().is_some_and(|z| {
                            z.inputs.iter().any(|i| z.outputs.iter().any(|o| routes.contains(&(*i, *o))))
                        });
                        actions.zone_op = crate::zone::menu(ui, gs.can_paste, any).or(actions.zone_op);
                    });
                    continue;
                }
                // A menu on a cell is about that cell: it is selected first.
                if resp.secondary_clicked() {
                    actions.select = Some(Selection::Cell { input: p.0, output: p.1 });
                }
                resp.context_menu(|ui| {
                    let set = |gain_db: f32, mute: bool, invert: bool| Edit::SetPoint {
                        input: p.0,
                        output: p.1,
                        gain_db,
                        mute,
                        invert,
                    };
                    match &cur {
                        Some(pt) => {
                            if ui.button(if pt.mute { "Unmute" } else { "Mute" }).clicked() {
                                actions.edits.push(set(pt.gain_db, !pt.mute, pt.invert));
                                ui.close();
                            }
                            if ui.button(if pt.invert { "Normal phase" } else { "Invert" }).clicked() {
                                actions.edits.push(set(pt.gain_db, pt.mute, !pt.invert));
                                ui.close();
                            }
                            if ui.button("Set 0 dB").clicked() {
                                actions.edits.push(set(0.0, pt.mute, pt.invert));
                                ui.close();
                            }
                            if ui.button("Remove").clicked() {
                                actions.edits.push(Edit::RemovePoint { input: p.0, output: p.1 });
                                ui.close();
                            }
                        }
                        None => {
                            if ui.button("Route at 0 dB").clicked() {
                                actions.edits.push(set(0.0, false, false));
                                ui.close();
                            }
                        }
                    }
                    ui.separator();
                    for (on, text, keys, op) in [
                        (cur.is_some(), "Copy", "Ctrl+C", crate::zone::Op::Copy),
                        (gs.can_paste, "Paste", "Ctrl+V", crate::zone::Op::Paste),
                    ] {
                        if ui.add_enabled(on, egui::Button::new(text).shortcut_text(keys)).clicked() {
                            actions.zone_op = Some(op);
                            ui.close();
                        }
                    }
                });
            }
        }
        caps.paint(&bed);
        for m in &marks {
            cap_marks(&bed, m, &badge_font);
        }
        for r in rings {
            paint::selection_ring(&bed, r, skin, ink);
        }
        // The zone's outline, over its cells.
        if let Selection::Zone { from, to } = *selection {
            if let (Some((r0, c0)), Some((r1, c1))) = (layout.cell_of(from.0, from.1), layout.cell_of(to.0, to.1)) {
                let corner = |r: usize, c: usize| {
                    let (x, y) = layout.cell_pos(r, c);
                    Rect::from_min_size(origin + Vec2::new(x, y), Vec2::splat(cell))
                };
                let r = corner(r0, c0).union(corner(r1, c1));
                bed.rect_filled(r, egui::CornerRadius::same(5), paint::alpha(skin.accent, 0.12));
                paint::selection_ring(&bed, r, skin, ink);
            }
        }
        if layout.rows.len > 0 && layout.cols.len > 0 && routes.is_empty() && !layout_has_routes(layout, lookup) {
            let hint = "No routes yet. Click a crosspoint and press Space, or double-click it.";
            let at = Pos2::new(cell_area.center().x, (grid.top() + 24.0).max(cell_area.top() + 24.0));
            paint::etched_text(&bed, at, Align2::CENTER_CENTER, hint, skin, ink, 12.0, false, 0.0, 0.55);
        }

        // Sticky headers, drawn over the cells at the viewport's edges.
        let vp = Rect::from_min_size(outer.min + viewport.min.to_vec2(), viewport.size());
        let top =
            Rect::from_min_max(Pos2::new(vp.min.x + margin.w, vp.min.y), Pos2::new(vp.max.x, vp.min.y + margin.h));
        let left =
            Rect::from_min_max(Pos2::new(vp.min.x, vp.min.y + margin.h), Pos2::new(vp.min.x + margin.w, vp.max.y));
        let tp = ui.painter_at(top);
        let lp = ui.painter_at(left);
        plates(&tp, &lp, origin, (top, left), layout, look, skin, &loudest);
        ladders(
            &tp,
            &lp,
            origin,
            (top, left),
            layout,
            (&rows, &cols),
            look,
            skin,
            (&used_in, &used_out),
            (chosen.map(|(r, _)| r), chosen.map(|(_, c)| c)),
            &level_of,
            margin,
        );
        let number_font = paint::font(ui.ctx(), "label", NAME_SIZE);
        let name_font = paint::font(ui.ctx(), "label-bold", 13.0);
        let (hover_row, hover_col) = (gs.hover.map(|(r, _)| r), gs.hover.map(|(_, c)| c));
        let (chosen_row, chosen_col) = (chosen.map(|(r, _)| r), chosen.map(|(_, c)| c));

        // The outputs: each device's strip with its name reading upward, then
        // its channels' numbers and names, also reading upward.
        for (bi, band) in layout.cols.bands.iter().enumerate() {
            let x0 = origin.x + layout.cols.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(x0, top.min.y + 2.0), Vec2::new(SEP, margin.h - 6.0));
            let colour = band_colour(look, skin, band);
            let name = band_name(band);
            if strip.intersects(top) {
                let painter = ui.painter_at(top);
                if look.has_image("band") {
                    look.paint_band(&painter, strip.shrink2(Vec2::new(1.0, 0.0)), colour);
                }
                if selected_slot.is_some_and(|s| band.holds(s)) {
                    selected_strip(&painter, strip.shrink2(Vec2::new(1.0, 0.0)), skin);
                }
                rotated(
                    &painter,
                    Pos2::new(strip.center().x, strip.bottom() - SEP - 2.0),
                    &name,
                    name_font.clone(),
                    skins::ink_on(colour),
                    strip.height() - SEP - 8.0 - run_room(band),
                );
                let hit = strip.intersect(top);
                if hit.is_positive() {
                    let at = Rect::from_min_size(hit.left_top() + Vec2::new(0.0, 4.0), Vec2::new(200.0, 22.0));
                    strip_interact(ui, hit, at, band, false, &name, editable, &layout.view, gs, &mut actions);
                }
                let badge = Rect::from_min_size(
                    Pos2::new(strip.left() + 2.0, strip.top() + 5.0),
                    Vec2::new(SEP - 5.0, RUN_BADGE),
                );
                run_badge(ui, &painter, badge, top, band, false, skins::ink_on(colour), &mut actions);
                let chev = Rect::from_min_size(
                    Pos2::new(strip.left() + 2.0, strip.bottom() - SEP + 2.0),
                    Vec2::splat(SEP - 4.0),
                );
                if fold_chevron(ui, &painter, chev.intersect(top), band, "outputs", skins::ink_on(colour)) {
                    actions.fold.push((false, band.key.clone()));
                }
            }
            for k in crate::matrix::channels_in(band, &cols) {
                let idx = band.start + k as usize;
                let x = origin.x + layout.cols.pos(idx) + cell / 2.0;
                if x > top.min.x && x < top.max.x {
                    let is_chosen = chosen_col == Some(idx);
                    let lit = hover_col == Some(idx) || is_chosen;
                    let routed = if band.folded {
                        band_used(band, &used_out)
                    } else {
                        used_out.contains(&(band.first_channel + k))
                    };
                    let text = if band.folded {
                        folded_text(
                            ui,
                            Rect::from_center_size(Pos2::new(x, top.center().y), Vec2::new(cell, margin.h - 8.0))
                                .intersect(top),
                            band,
                        )
                    } else {
                        let hit = Rect::from_min_max(
                            Pos2::new(x - cell / 2.0, top.min.y + 4.0),
                            Pos2::new(x + cell / 2.0, top.max.y - 2.0),
                        );
                        let at = Rect::from_min_size(Pos2::new(x - 10.0, top.max.y - 28.0), Vec2::new(200.0, 22.0));
                        channel_label(
                            ui,
                            hit.intersect(top),
                            at,
                            band,
                            k,
                            false,
                            editable,
                            is_chosen,
                            gs,
                            skin,
                            &mut actions,
                        );
                        channel_text(band, k, if band.bus { "send" } else { "out" })
                    };
                    rotated(
                        &tp,
                        Pos2::new(x, top.max.y - margin.name_from()),
                        &text,
                        number_font.clone(),
                        plate_ink(skin, colour, name_strength(lit, routed)),
                        margin.h - margin.name_from() - 10.0,
                    );
                }
            }
        }

        // The inputs: each device's strip with its name across, then its
        // channels' numbers and names.
        for (bi, band) in layout.rows.bands.iter().enumerate() {
            let y0 = origin.y + layout.rows.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(left.min.x + 4.0, y0), Vec2::new(margin.w - 8.0, SEP));
            let colour = band_colour(look, skin, band);
            let name = band_name(band);
            if strip.intersects(left) {
                let painter = ui.painter_at(left);
                if look.has_image("band") {
                    look.paint_band(&painter, strip.shrink2(Vec2::new(0.0, 1.0)), colour);
                }
                if selected_slot.is_some_and(|s| band.holds(s)) {
                    selected_strip(&painter, strip.shrink2(Vec2::new(0.0, 1.0)), skin);
                }
                paint::truncated(
                    &painter,
                    Pos2::new(strip.left() + SEP + 2.0, strip.center().y),
                    Align2::LEFT_CENTER,
                    &name,
                    name_font.clone(),
                    skins::ink_on(colour),
                    strip.width() - SEP - 10.0 - run_room(band),
                );
                let hit = strip.intersect(left);
                if hit.is_positive() {
                    strip_interact(ui, hit, strip, band, true, &name, editable, &layout.view, gs, &mut actions);
                }
                let badge = Rect::from_min_size(
                    Pos2::new(strip.right() - 5.0 - RUN_BADGE, strip.top() + 2.0),
                    Vec2::new(RUN_BADGE, SEP - 5.0),
                );
                run_badge(ui, &painter, badge, left, band, true, skins::ink_on(colour), &mut actions);
                let chev = Rect::from_min_size(strip.min + Vec2::splat(2.0), Vec2::splat(SEP - 4.0));
                if fold_chevron(ui, &painter, chev.intersect(left), band, "inputs", skins::ink_on(colour)) {
                    actions.fold.push((true, band.key.clone()));
                }
            }
            for k in crate::matrix::channels_in(band, &rows) {
                let idx = band.start + k as usize;
                let y = origin.y + layout.rows.pos(idx) + cell / 2.0;
                if y > left.min.y && y < left.max.y {
                    let is_chosen = chosen_row == Some(idx);
                    let lit = hover_row == Some(idx) || is_chosen;
                    let routed = if band.folded {
                        band_used(band, &used_in)
                    } else {
                        used_in.contains(&(band.first_channel + k))
                    };
                    let text = if band.folded {
                        let r = Rect::from_center_size(Pos2::new(left.center().x, y), Vec2::new(margin.w - 16.0, cell));
                        folded_text(ui, r.intersect(left), band)
                    } else {
                        let hit = Rect::from_min_max(
                            Pos2::new(left.min.x + 8.0, y - cell / 2.0),
                            Pos2::new(left.max.x - 4.0, y + cell / 2.0),
                        );
                        let at = Rect::from_min_size(
                            Pos2::new(left.min.x + 6.0, y - 11.0),
                            Vec2::new(margin.w - 10.0, 22.0),
                        );
                        channel_label(
                            ui,
                            hit.intersect(left),
                            at,
                            band,
                            k,
                            true,
                            editable,
                            is_chosen,
                            gs,
                            skin,
                            &mut actions,
                        );
                        channel_text(band, k, if band.bus { "return" } else { "in" })
                    };
                    paint::truncated(
                        &lp,
                        Pos2::new(left.max.x - margin.name_from(), y),
                        Align2::RIGHT_CENTER,
                        &text,
                        number_font.clone(),
                        plate_ink(skin, colour, name_strength(lit, routed)),
                        margin.w - margin.name_from() - 14.0,
                    );
                }
            }
        }
        rename_box(ui.ctx(), layout, gs, &mut actions);
        // A drag let go away from its strip (scrolled off) lands nowhere.
        if gs.strip_drag.is_some() && !ui.input(|i| i.pointer.any_down()) {
            gs.strip_drag = None;
            gs.strip_drop = None;
        }
        // A strip being dragged: an accent line where its band would land.
        if let Some((input, _)) = gs.strip_drag.clone() {
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                let axis = if input { &layout.rows } else { &layout.cols };
                let o = if input { origin.y } else { origin.x };
                let mids: Vec<f32> = axis
                    .bands
                    .iter()
                    .enumerate()
                    .map(|(bi, b)| o + axis.strip_pos(bi) + (SEP + b.lines() as f32 * cell) / 2.0)
                    .collect();
                let slot = crate::arrange::drop_slot(&mids, if input { p.y } else { p.x });
                gs.strip_drop = Some(slot);
                let at = o + axis.strip_pos(slot) - 1.0;
                let line = if input {
                    [Pos2::new(vp.min.x, at), Pos2::new(vp.max.x, at)]
                } else {
                    [Pos2::new(at, vp.min.y), Pos2::new(at, vp.max.y)]
                };
                ui.painter_at(vp).line_segment(line, Stroke::new(3.0, skin.accent));
                ui.ctx().request_repaint();
            }
        }
        // The corner: a minimap of the whole matrix that moves the view.
        let corner = Rect::from_min_size(vp.min, margin.size());
        let view = (vp.size() - margin.size()).max(Vec2::ZERO);
        let scroll_to = minimap(
            ui,
            corner,
            layout,
            look,
            skin,
            routes,
            gs.routes_version,
            &mut gs.mini_dots,
            viewport.min.to_vec2(),
            view,
        );
        if scroll_to.is_some() {
            gs.scroll_to = scroll_to;
            ui.ctx().request_repaint();
        }
        gs.offset = viewport.min.to_vec2();
        // Seams where the headers meet the bed.
        let hp = ui.painter_at(vp);
        if !lit::on(ui.ctx()) {
            paint::seam(
                &hp,
                Pos2::new(vp.min.x, vp.min.y + margin.h - 2.0),
                Pos2::new(vp.max.x, vp.min.y + margin.h - 2.0),
                skin,
            );
        }
    });
    gs.hover = hover_now;
    actions
}

/// The minimap in `corner`: the matrix scaled down with its devices' colours
/// along the edges, every route as a dot, and the view outlined. Returns the
/// scroll offset to move to when it is clicked or dragged.
#[allow(clippy::too_many_arguments)]
fn minimap(
    ui: &mut egui::Ui,
    corner: Rect,
    layout: &GridLayout,
    look: &Look,
    skin: &GearSkin,
    routes: &HashSet<(u32, u32)>,
    routes_version: u64,
    cache: &mut crate::minimap::DotCache,
    offset: Vec2,
    view: Vec2,
) -> Option<Vec2> {
    let p = ui.painter_at(corner);
    let (gw, gh) = layout.size();
    let content = Vec2::new(gw, gh);
    let mini = crate::minimap::mini_rect(corner, content);
    let resp = ui.interact(corner, Id::new("matrix-minimap"), Sense::click_and_drag());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Matrix overview"));
    if !mini.is_positive() {
        return None;
    }
    paint::recess(&p, mini.expand(3.0), skin, 5);
    let k = crate::minimap::scale(mini, content);
    for (bi, b) in layout.cols.bands.iter().enumerate() {
        let x = mini.left() + layout.cols.strip_pos(bi) * k.x;
        let w = ((SEP + b.lines() as f32 * layout.cell) * k.x).max(1.0);
        p.rect_filled(
            Rect::from_min_size(Pos2::new(x, mini.top()), Vec2::new(w, 2.5)),
            0.0,
            band_colour(look, skin, b),
        );
    }
    for (bi, b) in layout.rows.bands.iter().enumerate() {
        let y = mini.top() + layout.rows.strip_pos(bi) * k.y;
        let h = ((SEP + b.lines() as f32 * layout.cell) * k.y).max(1.0);
        p.rect_filled(
            Rect::from_min_size(Pos2::new(mini.left(), y), Vec2::new(2.5, h)),
            0.0,
            band_colour(look, skin, b),
        );
    }
    // Routes as dots in their input's colour, one per spot of the map, kept
    // until the routes, the layout or the map's size change.
    let dot = (layout.cell * k.min_elem() / 2.0).clamp(0.8, 2.5);
    let key = minimap_key(layout, routes_version, mini.size());
    let dots = cache.get(key, || {
        let points = routes.iter().filter_map(|&(i, o)| {
            let (r, c) = layout.cell_of(i, o)?;
            let (cx, cy) = layout.cell_pos(r, c);
            let band = layout.rows.band_of(r);
            Some((Vec2::new(cx, cy) + Vec2::splat(layout.cell / 2.0), band))
        });
        crate::minimap::dots(points, k, dot * 2.0)
    });
    let colours: Vec<Color32> = layout.rows.bands.iter().map(|b| band_colour(look, skin, b)).collect();
    for &(at, band) in dots {
        p.circle_filled(mini.min + at, dot, colours.get(band).copied().unwrap_or(skin.ground_ink));
    }
    let v = crate::minimap::view_rect(mini, content, offset, view);
    p.rect_filled(v, egui::CornerRadius::same(2), paint::alpha(skin.accent, 0.10));
    p.rect_stroke(v, egui::CornerRadius::same(2), Stroke::new(1.5, skin.accent), StrokeKind::Inside);
    let held = resp.is_pointer_button_down_on();
    let pressed_here = held && ui.input(|i| i.pointer.any_pressed());
    let moving = crate::minimap::moves_view(pressed_here, resp.clicked(), resp.drag_delta());
    let jump =
        resp.interact_pointer_pos().filter(|_| moving).map(|at| crate::minimap::offset_for(mini, content, view, at));
    // Held down, the map takes the wheel: the grid ignores it during a drag.
    let mut wheel = Vec2::ZERO;
    if held {
        wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta));
    }
    crate::minimap::target(jump, offset, wheel, content, view)
}

/// What the minimap's dots depend on: the routes (by their version), each
/// band's place and size, the cell size and the map's size.
fn minimap_key(layout: &GridLayout, routes_version: u64, mini: Vec2) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (routes_version, layout.cell.to_bits(), mini.x.to_bits(), mini.y.to_bits()).hash(&mut h);
    // The row count first, so rows and columns can never run together.
    layout.rows.bands.len().hash(&mut h);
    for b in layout.rows.bands.iter().chain(&layout.cols.bands) {
        (b.slot, b.start, b.first_channel, b.channels, b.folded).hash(&mut h);
    }
    h.finish()
}

/// Where a folded cell is drawn and what it is drawn with.
struct Folded {
    origin: Pos2,
    cell_area: Rect,
    /// Its row band's colour.
    colour: Color32,
    /// The bed's colour (a faded block mixes toward it).
    bed: Color32,
    ink: Color32,
    /// The selected block, if any: (inputs, outputs).
    selected: Option<((u32, u32), (u32, u32))>,
}

/// A cell on a folded line: how much of the block behind it is routed. A
/// click selects the block, a double-click unfolds; it never routes.
#[allow(clippy::too_many_arguments)]
fn folded_cell(
    ui: &mut egui::Ui,
    bed: &egui::Painter,
    layout: &GridLayout,
    (r, c): (usize, usize),
    at: &Folded,
    routes: &HashSet<(u32, u32)>,
    skin: &GearSkin,
    hover: &mut Option<(usize, usize)>,
    actions: &mut GridActions,
) {
    let Some((ins, outs)) = layout.block(r, c) else { return };
    let cell = layout.cell;
    let (cx, cy) = layout.cell_pos(r, c);
    let rect = Rect::from_min_size(at.origin + Vec2::new(cx, cy), Vec2::splat(cell));
    let hit = rect.intersect(at.cell_area);
    if !hit.is_positive() {
        return;
    }
    let key = ((ins.start, ins.end), (outs.start, outs.end));
    let resp = ui.interact(hit, Id::new(("block", key)), Sense::click());
    let label = layout.label(r, c).unwrap_or_default();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
    if resp.hovered() {
        *hover = Some((r, c));
    }
    let cov = coverage(ins, outs, |i, o| routes.contains(&(i, o)));
    let online = layout.rows.at(r).is_some_and(|(b, _)| b.online) && layout.cols.at(c).is_some_and(|(b, _)| b.online);
    let fill = if online { at.colour } else { skins::over(at.bed, at.colour, 0.5) };
    let centre = rect.center();
    match cov {
        Coverage::None => paint::pin(bed, centre, at.ink, 0.12),
        Coverage::Partial => {
            let side = routed_side(cell, 1.0) * 0.7;
            let r = Rect::from_center_size(centre, Vec2::splat(side));
            bed.rect_stroke(r, egui::CornerRadius::same(2), Stroke::new(2.0, fill), StrokeKind::Inside);
        }
        Coverage::Full => {
            let side = routed_side(cell, 1.0);
            paint::raised(bed, Rect::from_center_size(centre, Vec2::splat(side)), fill, (side * 0.25).clamp(2.0, 4.0));
        }
    }
    if at.selected == Some(key) {
        paint::selection_ring(bed, rect, skin, at.ink);
    }
    let word = match cov {
        Coverage::None => "not routed",
        Coverage::Partial => "partly routed",
        Coverage::Full => "all routed",
    };
    let ends = tooltip(&label, None);
    let ends = ends.strip_suffix("\nno route").unwrap_or(&ends).to_string();
    let resp = resp.on_hover_ui(|ui| {
        ui.label(format!("{ends}\n{word}"));
    });
    if resp.double_clicked() {
        for (input, band) in [(true, layout.rows.at(r)), (false, layout.cols.at(c))] {
            if let Some((b, _)) = band.filter(|(b, _)| b.folded) {
                actions.fold.push((input, b.key.clone()));
            }
        }
    } else if resp.clicked() {
        actions.select = Some(Selection::Block { inputs: key.0, outputs: key.1 });
    }
}

/// The box a device or channel is renamed in: Enter or clicking away keeps
/// the name (an empty one puts the device's own back), Esc leaves it as it was.
fn rename_box(ctx: &egui::Context, layout: &GridLayout, gs: &mut GridState, actions: &mut GridActions) {
    let Some(r) = gs.renaming.as_mut() else { return };
    if !rename_target_valid(layout, r) {
        gs.renaming = None; // the device or channel went away
        return;
    }
    let mut done = None;
    egui::Area::new(Id::new("matrix-rename")).order(egui::Order::Foreground).fixed_pos(r.at.min).show(ctx, |ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut r.text)
                .hint_text(r.hint.clone())
                .char_limit(confluence_api::MAX_LABEL)
                .desired_width(r.at.width().clamp(160.0, 260.0)),
        );
        if !r.focused {
            field.request_focus();
            r.focused = true;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            done = Some(false);
        } else if field.lost_focus() {
            done = Some(true);
        }
    });
    let Some(keep) = done else { return };
    if let Some(r) = gs.renaming.take().filter(|_| keep) {
        let name = Some(r.text.trim().to_string()).filter(|n| !n.is_empty());
        if name != r.original {
            actions.edits.push(Edit::SetSlotLabel { id: r.slot, channel: r.channel, name });
        }
    }
}

/// Whether the device (and channel) a rename box was opened on is still on
/// the grid under the same slot id.
fn rename_target_valid(layout: &GridLayout, r: &Rename) -> bool {
    let same = |b: &&Band| b.slot == r.slot && b.key == r.key;
    match r.channel {
        None => layout.rows.bands.iter().chain(&layout.cols.bands).any(|b| same(&b)),
        Some(c) => {
            let axis = if c.input { &layout.rows } else { &layout.cols };
            axis.bands.iter().filter(same).any(|b| c.index < b.channels)
        }
    }
}

/// A channel's name in the margin: double-click it (or use its menu) to rename it.
#[allow(clippy::too_many_arguments)]
fn channel_label(
    ui: &mut egui::Ui,
    hit: Rect,
    at: Rect,
    band: &Band,
    k: u32,
    input: bool,
    editable: bool,
    chosen: bool,
    gs: &mut GridState,
    skin: &GearSkin,
    actions: &mut GridActions,
) {
    if !hit.is_positive() {
        return;
    }
    let word = match (input, band.bus) {
        (true, false) => "in",
        (true, true) => "return",
        (false, false) => "out",
        (false, true) => "send",
    };
    let what = format!("{} {word} {}", band.name, k + 1);
    let resp = ui.interact(hit, Id::new(("channel-name", input, band.slot, k)), Sense::click());
    // Selected while the selection sits on this channel's line.
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, editable, chosen, &what));
    let safe = gs
        .recall_safe
        .as_ref()
        .is_some_and(|s| if input { &s.inputs } else { &s.outputs }.contains(&(band.first_channel + k)));
    if safe {
        // At the outer end of the name: left of a row's, above a column's.
        let at = if input {
            Pos2::new(hit.left() + 7.0, hit.center().y)
        } else {
            Pos2::new(hit.center().x, hit.top() + 7.0)
        };
        padlock(ui.painter(), at, skin.accent);
    }
    if !editable {
        return;
    }
    let mut open = resp.double_clicked();
    let channel = band.first_channel + k;
    resp.context_menu(|ui| {
        if ui.button("Rename\u{2026}").clicked() {
            open = true;
            ui.close();
        }
        safe_item(ui, gs, input, channel..channel + 1, actions);
    });
    if open {
        let custom = band.channel_labels.get(k as usize).cloned().flatten();
        let own = band.channel_names.get(k as usize).cloned().filter(|n| !n.trim().is_empty());
        let hint = own.unwrap_or_else(|| format!("{word} {}", k + 1));
        let channel = Some(confluence_api::ChannelRef { input, index: k });
        gs.renaming = Some(Rename::new(band.slot, band.key.clone(), channel, custom, hint, at));
    }
}

/// The menu item that keeps channels out of scene recalls (ticked when all of
/// them are).
fn safe_item(
    ui: &mut egui::Ui,
    gs: &GridState,
    input: bool,
    channels: std::ops::Range<u32>,
    actions: &mut GridActions,
) {
    let Some(safe) = &gs.recall_safe else { return };
    let list = if input { &safe.inputs } else { &safe.outputs };
    let mut all = channels.clone().all(|c| list.contains(&c));
    let hint = "Recalling a scene leaves these channels' routes as they are";
    if ui.checkbox(&mut all, "Safe from scenes").on_hover_text(hint).changed() {
        let mut safe = safe.clone();
        let list = if input { &mut safe.inputs } else { &mut safe.outputs };
        list.retain(|c| !channels.contains(c));
        if all {
            list.extend(channels);
        }
        list.sort_unstable();
        actions.edits.push(Edit::SetRecallSafe { safe });
        ui.close();
    }
}

/// A padlock beside a channel no scene recall touches.
fn padlock(p: &egui::Painter, at: Pos2, colour: Color32) {
    p.circle_stroke(at + Vec2::new(0.0, -2.0), 2.4, Stroke::new(1.2, colour));
    p.rect_filled(
        Rect::from_center_size(at + Vec2::new(0.0, 1.8), Vec2::new(7.0, 5.0)),
        egui::CornerRadius::same(1),
        colour,
    );
}

/// A band's strip: a click selects its slot, a drag moves the band, a
/// double-click renames the device, and its menu folds, moves and renames.
#[allow(clippy::too_many_arguments)]
fn strip_interact(
    ui: &mut egui::Ui,
    hit: Rect,
    at: Rect,
    band: &Band,
    input: bool,
    name: &str,
    editable: bool,
    view: &crate::matrix::View,
    gs: &mut GridState,
    actions: &mut GridActions,
) {
    let mut rename = false;
    let side = if input { "inputs" } else { "outputs" };
    let id = Id::new((if input { "band-in" } else { "band-out" }, band.slot));
    let resp = ui.interact(hit, id, Sense::click_and_drag());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{} {side}", band.name)));
    if resp.clicked() {
        actions.select = Some(Selection::Slot(band.slot));
    }
    // The name of a run is its buses' names: a double-click shows them.
    match &band.run {
        Some(run) if !run.open => {
            if resp.double_clicked() {
                actions.open_run = Some((run.keys.clone(), true));
            }
        }
        _ => rename |= resp.double_clicked(),
    }
    if resp.drag_started() {
        gs.strip_drag = Some((input, band.key.clone()));
        gs.strip_drop = None;
    }
    if resp.drag_stopped() {
        if let (Some((i, key)), Some(to)) = (gs.strip_drag.take(), gs.strip_drop.take()) {
            if i == input && key == band.key {
                actions.moves.push((input, key, to));
            }
        }
    }
    let (first, last) = if input { ("Move to top", "Move to bottom") } else { ("Move to start", "Move to end") };
    let resp = resp.on_hover_text(format!("{name}: {} {side}{}", band.channels, run_says(band, input)));
    resp.context_menu(|ui| {
        if let Some(run) = &band.run {
            let what = if run.open { "Show only the chain's ends" } else { "Show the whole chain" };
            if ui.button(what).clicked() {
                actions.open_run = Some((run.keys.clone(), !run.open));
                ui.close();
            }
            ui.separator();
        }
        if editable && !band.merged() && ui.button("Rename\u{2026}").clicked() {
            rename = true;
            ui.close();
        }
        if ui.button(if band.folded { "Unfold" } else { "Fold" }).clicked() {
            actions.fold.push((input, band.key.clone()));
            ui.close();
        }
        if ui.button(first).clicked() {
            actions.moves.push((input, band.key.clone(), 0));
            ui.close();
        }
        if ui.button(last).clicked() {
            actions.moves.push((input, band.key.clone(), usize::MAX));
            ui.close();
        }
        if editable {
            safe_item(ui, gs, input, band.first_channel..band.first_channel + band.channels, actions);
        }
        ui.separator();
        if ui.button(format!("Fold all {side}")).clicked() {
            actions.fold_all = Some((input, true));
            ui.close();
        }
        if ui.button(format!("Unfold all {side}")).clicked() {
            actions.fold_all = Some((input, false));
            ui.close();
        }
        ui.separator();
        for (label, ends) in [("Chains: Full", false), ("Chains: Ends only", true)] {
            if ui.selectable_label(view.chain_ends == ends, label).clicked() {
                actions.chain_ends = Some(ends);
                ui.close();
            }
        }
        if ui.selectable_label(view.leave_out_hidden, LEAVE_OUT).clicked() {
            actions.leave_out_hidden = Some(!view.leave_out_hidden);
            ui.close();
        }
    });
    if rename && editable {
        let custom = (band.name != band.own_name).then(|| band.name.clone());
        gs.renaming = Some(Rename::new(band.slot, band.key.clone(), None, custom, band.own_name.clone(), at));
    }
}

/// How far the badge of buses in series reaches along the strip.
const RUN_BADGE: f32 = 27.0;
/// What the preference is called wherever it is offered.
pub const LEAVE_OUT: &str = "Leave out devices hidden on Flow";

/// Whether `band` carries its run's badge: it stands for it, or it is the
/// first of the buses shown.
fn wears_badge(band: &Band) -> bool {
    band.run.as_ref().is_some_and(|r| !r.open || r.slots.first() == Some(&band.slot))
}

/// What a strip's name gives up to the badge.
fn run_room(band: &Band) -> f32 {
    if wears_badge(band) {
        RUN_BADGE + 4.0
    } else {
        0.0
    }
}

/// What a merged band's channels are, and what happens between its ends.
fn run_says(band: &Band, input: bool) -> String {
    let Some(run) = band.run.as_ref().filter(|r| !r.open) else { return String::new() };
    let whose = if input { "The returns of the last bus" } else { "The sends of the first bus" };
    let inside: String = run.inside.iter().map(|i| format!("\n{i}")).collect();
    format!("\n{whose}, of {} in series{inside}", run.slots.len())
}

/// The badge of buses in series: how many there are, and a chevron that shows
/// them all or only their ends. A dot says the routes between them do
/// something of their own.
#[allow(clippy::too_many_arguments)]
fn run_badge(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    r: Rect,
    clip: Rect,
    band: &Band,
    input: bool,
    ink: Color32,
    actions: &mut GridActions,
) {
    let (Some(run), true, true) = (&band.run, wears_badge(band), r.intersect(clip).is_positive()) else { return };
    let side = if input { "inputs" } else { "outputs" };
    let what = format!("{} {}, {side}", if run.open { "Close chain" } else { "Open chain" }, run.name);
    let resp = ui.interact(r.intersect(clip), Id::new(("run", input, band.slot)), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &what));
    let near = resp.hovered();
    p.rect_filled(r, 5.0, paint::alpha(ink, if near { 0.34 } else { 0.20 }));
    let ink = paint::alpha(ink, if near { 1.0 } else { 0.86 });
    // The count, then two chevrons apart (more to see) or together.
    let along = if input { Vec2::X } else { Vec2::Y };
    let (count, marks) = (r.center() - along * 6.0, r.center() + along * 7.0);
    let font = paint::font(ui.ctx(), "label-bold", 11.0);
    p.text(count, Align2::CENTER_CENTER, run.slots.len().to_string(), font, ink);
    for way in [-1.0, 1.0] {
        let point = if run.open { 0.8 } else { 4.2 };
        let foot = if run.open { 3.8 } else { 1.2 };
        let (tip, back) = (marks + along * way * point, marks + along * way * foot);
        let wide = along.rot90() * 3.0;
        p.line_segment([back - wide, tip], Stroke::new(1.5, ink));
        p.line_segment([tip, back + wide], Stroke::new(1.5, ink));
    }
    if !run.inside.is_empty() && !run.open {
        p.circle_filled(r.left_top() + Vec2::splat(3.0), 2.2, ink);
    }
    let more = if run.open { "Show only the chain's ends".to_string() } else { "Show the whole chain".to_string() };
    let resp = resp.on_hover_text(format!("{}\n{more}{}", run.name, run_says(band, input)));
    if resp.clicked() {
        actions.open_run = Some((run.keys.clone(), !run.open));
    }
}

/// How tall the matrix's view bar is.
pub const VIEW_BAR: f32 = 32.0;

/// The matrix's view bar over `r`: how buses in series are shown, whether
/// devices hidden on the Flow screen are, and how many with routes are not.
pub fn view_bar(ui: &mut egui::Ui, r: Rect, view: &crate::matrix::View, skin: &GearSkin, actions: &mut GridActions) {
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(layout));
    ui.spacing_mut().item_spacing.x = 6.0;
    let label = |ui: &mut egui::Ui, text: &str, strength: f32| {
        let font = paint::font(ui.ctx(), "label-bold", 11.0);
        ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(skin.text(skin.ground_ink, strength))))
    };
    paint::compact_pills(&mut ui, |ui| {
        ui.add_space(6.0);
        label(ui, "CHAINS", 0.7);
        for (word, ends, tip) in [
            ("Full", false, "Every insert bus has its own rows and columns"),
            (
                "Ends only",
                true,
                "Buses patched one after another take one band:\nthe sends of the first, the returns of the last",
            ),
        ] {
            let on = view.chain_ends == ends;
            if paint::pill_lit(ui, word, &format!("Chains: {word}"), on, skin).on_hover_text(tip).clicked() && !on {
                actions.chain_ends = Some(ends);
            }
        }
        ui.add_space(12.0);
        let on = view.leave_out_hidden;
        let tip = "Devices taken off the Flow screen are not shown here either.\nTheir routes stay and keep working.";
        if paint::pill_latched(ui, "Leave out hidden", LEAVE_OUT, on, skin).on_hover_text(tip).clicked() {
            actions.leave_out_hidden = Some(!on);
        }
        if !view.hidden.is_empty() {
            ui.add_space(4.0);
            let mut names = view.hidden.iter().take(12).cloned().collect::<Vec<_>>().join("\n");
            if view.hidden.len() > 12 {
                names.push_str(&format!("\nand {} more", view.hidden.len() - 12));
            }
            label(ui, &format!("{} hidden", view.hidden.len()), 0.95)
                .on_hover_text(format!("With routes, but not shown here:\n{names}"));
        }
    });
}

/// The fold chevron on a band's strip (pointing down while open, along the
/// strip when folded); true when it is clicked.
fn fold_chevron(ui: &mut egui::Ui, p: &egui::Painter, r: Rect, band: &Band, side: &str, colour: Color32) -> bool {
    if !r.is_positive() {
        return false;
    }
    let what = format!("{} {} {side}", if band.folded { "Unfold" } else { "Fold" }, band.name);
    let resp = ui.interact(r, Id::new(("fold", side, band.slot)), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &what));
    let c = r.center();
    let s = 3.5;
    let pts = if band.folded {
        [c + Vec2::new(-s * 0.5, -s), c + Vec2::new(s * 0.5, 0.0), c + Vec2::new(-s * 0.5, s)]
    } else {
        [c + Vec2::new(-s, -s * 0.5), c + Vec2::new(0.0, s * 0.5), c + Vec2::new(s, -s * 0.5)]
    };
    let ink = paint::alpha(colour, if resp.hovered() { 1.0 } else { 0.75 });
    p.line_segment([pts[0], pts[1]], Stroke::new(1.6, ink));
    p.line_segment([pts[1], pts[2]], Stroke::new(1.6, ink));
    resp.on_hover_text(what).clicked()
}

/// A folded band's one margin line ("8 channels"), as an accessible label.
fn folded_text(ui: &mut egui::Ui, r: Rect, band: &Band) -> String {
    let text = format!("{} channels", band.channels);
    if r.is_positive() {
        let resp = ui.interact(r, Id::new(("folded-text", band.key.as_str(), band.start)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    }
    text
}

/// A device's name on its strip ("… · OFFLINE" while it is missing).
fn band_name(band: &Band) -> String {
    if band.online {
        band.name.clone()
    } else {
        format!("{} \u{b7} OFFLINE", band.name)
    }
}

/// A meter byte as 0..1 for a presence bar: silence below -60 dB, full at 0.
pub fn level_fraction(byte: u8) -> f32 {
    let db = byte_db(byte);
    if !db.is_finite() {
        return 0.0;
    }
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// A channel's margin text: its number and name ("3  Front L"), the custom
/// name first, else the device's; "in 3" when it has neither.
pub fn channel_text(band: &Band, k: u32, word: &str) -> String {
    let named = band
        .channel_labels
        .get(k as usize)
        .cloned()
        .flatten()
        .or_else(|| band.channel_names.get(k as usize).cloned())
        .filter(|n| !n.trim().is_empty());
    match named {
        Some(n) => format!("{}  {n}", k + 1),
        None => format!("{word} {}", k + 1),
    }
}

/// Whether any visible-or-not route exists (cheap: asks the lookup for the
/// first row only when the grid is tiny; the caller's state is authoritative).
fn layout_has_routes(layout: &GridLayout, lookup: &dyn Fn((u32, u32)) -> (Option<PointState>, bool)) -> bool {
    if layout.rows.len * layout.cols.len > 4096 {
        return true;
    }
    (0..layout.rows.len)
        .any(|r| (0..layout.cols.len).any(|c| layout.point(r, c).is_some_and(|p| lookup(p).0.is_some())))
}

/// The accent outline of a selected device's strip.
fn selected_strip(p: &egui::Painter, r: Rect, skin: &GearSkin) {
    p.rect_stroke(r.expand(1.0), egui::CornerRadius::same(5), Stroke::new(2.0, skin.accent), StrokeKind::Outside);
}

/// Metal that has seen some light: the pins.
const BRASS: Color32 = Color32::from_rgb(0xcc, 0xa0, 0x4c);
/// The floor of a meter or a port, on every finish.
const DARK: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x12);

/// The size of a gain badge in cells of `cell` points.
fn badge_size(cell: f32) -> f32 {
    (cell * 0.4).clamp(9.5, 15.0)
}

/// Where a band lies along its axis: from its strip to its last channel.
fn band_span(axis: &crate::matrix::Axis, bi: usize) -> (f32, f32) {
    let at = axis.strip_pos(bi);
    (at, at + SEP + axis.bands[bi].lines() as f32 * axis.cell)
}

/// The bed: a well with a drilled board for every pair of devices, and in the
/// gaps between them each device's light, as strong as its loudest channel.
fn boards(
    bed: &egui::Painter,
    grid: Rect,
    seen: Rect,
    layout: &GridLayout,
    look: &Look,
    skin: &GearSkin,
    loudest: &dyn Fn(&Band, bool) -> f32,
) {
    let mut b = Batch::new();
    let floor = paint::mix(skin.bed, Color32::BLACK, if skin.light() { 0.16 } else { 0.30 });
    b.recess(grid, 10.0, 6.0, Material::matte(floor));
    let near = seen.expand(40.0);
    let (light, cell) = (skin.light(), layout.cell);
    let mut tube = |r: Rect, colour: Color32, level: f32| {
        b.recess(r.expand(1.5), 3.5, 2.0, Material::matte(paint::mix(floor, Color32::BLACK, 0.4)));
        let glass = paint::mix(colour, Color32::BLACK, 0.45);
        b.lamp(r, 2.0, 1.5, 1.5, Material::plastic(glass), colour, 0.12 + 0.95 * level, 1.0);
        b.glow(r, 2.0, 11.0, colour, 0.30 * level);
    };
    for (bi, band) in layout.rows.bands.iter().enumerate() {
        let y = grid.top() + layout.rows.strip_pos(bi) + SEP / 2.0;
        if y > near.top() && y < near.bottom() {
            let r = Rect::from_center_size(Pos2::new(grid.center().x, y), Vec2::new(grid.width() - 20.0, 3.0));
            tube(r, band_colour(look, skin, band), loudest(band, true));
        }
    }
    for (bi, band) in layout.cols.bands.iter().enumerate() {
        let x = grid.left() + layout.cols.strip_pos(bi) + SEP / 2.0;
        if x > near.left() && x < near.right() {
            let r = Rect::from_center_size(Pos2::new(x, grid.center().y), Vec2::new(3.0, grid.height() - 20.0));
            tube(r, band_colour(look, skin, band), loudest(band, false));
        }
    }
    let base =
        paint::mix(skin.bed, if light { Color32::WHITE } else { skin.ground_ink }, if light { 0.25 } else { 0.07 });
    for (ri, row) in layout.rows.bands.iter().enumerate() {
        let (y0, y1) = band_span(&layout.rows, ri);
        for (ci, col) in layout.cols.bands.iter().enumerate() {
            let (x0, x1) = band_span(&layout.cols, ci);
            let cells = Rect::from_min_max(grid.min + Vec2::new(x0 + SEP, y0 + SEP), grid.min + Vec2::new(x1, y1));
            let r = cells.expand(3.0);
            if !r.intersects(near) {
                continue;
            }
            b.shadow(r, 6.0, 5.0, Vec2::new(2.0, 3.0), if light { 0.35 } else { 0.7 });
            let tint = paint::mix(band_colour(look, skin, row), band_colour(look, skin, col), 0.35);
            let away = !row.online || !col.online;
            let face = paint::mix(base, tint, if away { 0.0 } else { 0.07 });
            let m = Material { rough: 0.5, metal: 0.4, ..Material::coat(face) };
            let pin = if away { Color32::from_gray(0x70) } else { BRASS };
            b.pinboard(r, 6.0, cell, Vec2::splat(3.0), m, pin);
        }
    }
    // A screw where the gaps cross.
    for bi in 0..layout.rows.bands.len() {
        for ci in 0..layout.cols.bands.len() {
            let c = grid.min + Vec2::new(layout.cols.strip_pos(ci), layout.rows.strip_pos(bi)) + Vec2::splat(SEP / 2.0);
            if near.contains(c) {
                b.screw(c, 4.5, (bi * 7 + ci * 3) as f32 * 0.6);
            }
        }
    }
    b.paint(bed);
}

/// The fibres: along each routed row from its port to its last cap, and from
/// a column's caps up to its port. They carry light where a signal passes:
/// a row's own level, and what leaves the matrix on a column.
#[allow(clippy::too_many_arguments)]
fn fibres(
    bed: &egui::Painter,
    grid: Rect,
    seen: Rect,
    layout: &GridLayout,
    look: &Look,
    skin: &GearSkin,
    routes: &HashSet<(u32, u32)>,
    lookup: &dyn Fn((u32, u32)) -> (Option<PointState>, bool),
    level_of: &dyn Fn(bool, u32) -> f32,
    traced: Option<(usize, usize)>,
    now: f64,
) {
    struct Run {
        far: f32,
        colour: Color32,
        level: f32,
        loudest: f32,
    }
    let mut rows: HashMap<usize, Run> = HashMap::new();
    let mut cols: HashMap<usize, Run> = HashMap::new();
    let half = layout.cell / 2.0;
    let colours: Vec<Color32> = layout.rows.bands.iter().map(|b| band_colour(look, skin, b)).collect();
    for &p in routes {
        let Some((r, c)) = layout.cell_of(p.0, p.1) else { continue };
        // A folded band's one line stands for all its channels: no fibre.
        if layout.folded(r, c) {
            continue;
        }
        let (x, y) = (grid.left() + layout.cols.pos(c) + half, grid.top() + layout.rows.pos(r) + half);
        let across = y > seen.top() - half && y < seen.bottom() + half;
        let down = x > seen.left() - half && x < seen.right() + half;
        if !across && !down {
            continue;
        }
        let colour = colours.get(layout.rows.band_of(r)).copied().unwrap_or(skin.ground_ink);
        let passes = lookup(p).0.is_some_and(|pt| !pt.mute);
        let heard = if passes { level_of(true, p.0) } else { 0.0 };
        if across {
            let run = rows.entry(r).or_insert(Run { far: x, colour, level: 0.0, loudest: 0.0 });
            run.far = run.far.max(x);
            run.level = run.level.max(heard);
        }
        if down {
            let run = cols.entry(c).or_insert(Run { far: y, colour, level: 0.0, loudest: -1.0 });
            run.far = run.far.max(y);
            run.level = level_of(false, p.1);
            // Its light is that of the loudest input on it.
            if heard > run.loudest {
                (run.loudest, run.colour) = (heard, colour);
            }
        }
    }
    if let Some((r, c)) = traced {
        for run in rows.get_mut(&r).into_iter().chain(cols.get_mut(&c)) {
            run.level = run.level.max(0.9);
        }
        let own = colours.get(layout.rows.band_of(r)).copied();
        if let (Some(run), Some(own)) = (cols.get_mut(&c), own) {
            run.colour = own;
        }
    }
    let mut b = Batch::new();
    let wide = (layout.cell * 0.11).clamp(2.0, 4.0);
    // Light runs from the input's port to the output's.
    let phase = (now * 160.0 % 1200.0) as f32;
    let mut fibre = |from: Pos2, to: Pos2, side: Vec2, run: &Run| {
        let jacket = paint::mix(run.colour, Color32::BLACK, 0.45);
        let cable = Cable {
            color: jacket,
            width: wide,
            glow: run.colour,
            level: if run.level > 0.0 { 0.25 + 0.75 * run.level } else { 0.0 },
            phase,
            wave: 120.0,
            selected: 0.0,
            opacity: 1.0,
            lift: 2.0,
        };
        b.cable(&[(from, side), (to, side)], &cable);
    };
    for (r, run) in &rows {
        let y = grid.top() + layout.rows.pos(*r) + half;
        fibre(Pos2::new(grid.left(), y), Pos2::new(run.far, y), Vec2::new(0.0, 1.0), run);
    }
    for (c, run) in &cols {
        let x = grid.left() + layout.cols.pos(*c) + half;
        fibre(Pos2::new(x, run.far), Pos2::new(x, grid.top()), Vec2::new(1.0, 0.0), run);
    }
    b.paint(bed);
}

/// Lettering at strength `k` on the plate of a device in `colour`.
fn plate_ink(skin: &GearSkin, colour: Color32, k: f32) -> Color32 {
    let own = skin.for_device(Some(colour));
    own.text(own.ink, k)
}

/// The devices round the bed: a plate over each one's channels, and its name
/// on a cap in its colour that brightens with its loudest channel.
#[allow(clippy::too_many_arguments)]
fn plates(
    tp: &egui::Painter,
    lp: &egui::Painter,
    origin: Pos2,
    (top, left): (Rect, Rect),
    layout: &GridLayout,
    look: &Look,
    skin: &GearSkin,
    loudest: &dyn Fn(&Band, bool) -> f32,
) {
    let one = |p: &egui::Painter, plate: Rect, cap: Rect, band: &Band, level: f32| {
        let mut b = Batch::new();
        let colour = band_colour(look, skin, band);
        paint::lit_panel(&mut b, plate, &skin.for_device(Some(colour)), Some(colour), 0.0, 7.0);
        if !look.has_image("band") {
            b.lamp(cap, 5.0, 4.0, 4.0, Material::plastic(colour), colour, 0.10 + 0.35 * level, 1.0);
        }
        b.paint(p);
    };
    for (bi, band) in layout.cols.bands.iter().enumerate() {
        let (x0, x1) = band_span(&layout.cols, bi);
        let plate = Rect::from_min_max(
            Pos2::new(origin.x + x0 + 1.0, top.min.y + 2.0),
            Pos2::new(origin.x + x1 - 1.0, top.max.y - 4.0),
        );
        if plate.expand(20.0).intersects(top) {
            let cap = Rect::from_min_size(plate.min, Vec2::new(SEP - 2.0, plate.height()));
            one(tp, plate, cap, band, loudest(band, false));
        }
    }
    for (bi, band) in layout.rows.bands.iter().enumerate() {
        let (y0, y1) = band_span(&layout.rows, bi);
        let plate = Rect::from_min_max(
            Pos2::new(left.min.x + 4.0, origin.y + y0 + 1.0),
            Pos2::new(left.max.x - 4.0, origin.y + y1 - 1.0),
        );
        if plate.expand(20.0).intersects(left) {
            let cap = Rect::from_min_size(plate.min, Vec2::new(plate.width(), SEP - 2.0));
            one(lp, plate, cap, band, loudest(band, true));
        }
    }
}

/// Every visible channel's meter and port. A port is lit while its channel is
/// routed, and gold while the selection is on it.
#[allow(clippy::too_many_arguments)]
fn ladders(
    tp: &egui::Painter,
    lp: &egui::Painter,
    origin: Pos2,
    (top, left): (Rect, Rect),
    layout: &GridLayout,
    (rows, cols): (&std::ops::Range<usize>, &std::ops::Range<usize>),
    look: &Look,
    skin: &GearSkin,
    (used_in, used_out): (&HashSet<u32>, &HashSet<u32>),
    (chosen_row, chosen_col): (Option<usize>, Option<usize>),
    level_of: &dyn Fn(bool, u32) -> f32,
    margin: Margin,
) {
    let cell = layout.cell;
    let thick = (cell * 0.30).clamp(4.0, 9.0);
    for input in [true, false] {
        let (axis, seen, used, chosen, p) = if input {
            (&layout.rows, rows, used_in, chosen_row, lp)
        } else {
            (&layout.cols, cols, used_out, chosen_col, tp)
        };
        let mut b = Batch::new();
        for idx in seen.clone() {
            let Some((band, k)) = axis.at(idx) else { continue };
            let colour = band_colour(look, skin, band);
            let along = axis.pos(idx) + cell / 2.0;
            // `d`: how far from the bed's edge.
            let at = |d: f32| {
                if input {
                    Pos2::new(left.max.x - d, origin.y + along)
                } else {
                    Pos2::new(origin.x + along, top.max.y - d)
                }
            };
            let bar = |from: f32, to: f32, w: f32| {
                let (a, z) = (at(from), at(to));
                Rect::from_two_pos(a, z).expand2(if input { Vec2::new(0.0, w / 2.0) } else { Vec2::new(w / 2.0, 0.0) })
            };
            let channels = if band.folded {
                band.first_channel..band.first_channel + band.channels
            } else {
                band.first_channel + k..band.first_channel + k + 1
            };
            let routed = channels.clone().any(|c| used.contains(&c));
            let level = channels.map(|c| level_of(input, c)).fold(0.0f32, f32::max);
            if chosen == Some(idx) {
                let lane = bar(6.0, (if input { margin.w } else { margin.h }) - 8.0, cell - 3.0);
                b.lamp(
                    lane,
                    4.0,
                    2.0,
                    1.0,
                    Material::plastic(paint::mix(skin.p2, skin.accent, 0.10)),
                    skin.accent,
                    0.10,
                    1.0,
                );
            }
            b.recess(bar(FOOT - 2.0, FOOT + margin.ladder + 2.0, thick + 3.0), 2.5, 2.0, Material::matte(DARK));
            let step = margin.ladder / RUNGS as f32;
            for i in 0..RUNGS {
                let on = level * RUNGS as f32 > i as f32 + 0.25;
                let hue = match i {
                    9 => Color32::from_rgb(0xff, 0x4d, 0x3d),
                    8 => Color32::from_rgb(0xff, 0xb3, 0x2e),
                    _ => colour,
                };
                // The signal climbs toward the name.
                let d = FOOT + i as f32 * step;
                let r = bar(d + 0.6, d + step - 0.6, thick);
                let seat = Material::plastic(paint::mix(hue, DARK, 0.80));
                b.lamp(r, 1.0, 1.0, 0.8, seat, hue, if on { 1.0 } else { 0.0 }, 1.0);
            }
            if level > 0.0 {
                let r = bar(FOOT, FOOT + margin.ladder * level, thick);
                b.glow(r, 2.0, 7.0, colour, 0.22 * level);
                lit::light(p.ctx(), r.center(), 14.0, colour, 0.35 * level, 70.0);
            }
            // The port: where the row's fibre starts, or the column's ends.
            let radius = (cell * 0.17).clamp(2.5, 5.5);
            let c = at(PORT);
            let rim = Rect::from_center_size(c, Vec2::splat(radius * 2.0 + 4.0));
            b.shadow(rim, radius, 2.0, Vec2::new(0.8, 1.2), 0.5);
            b.dome(c, radius + 1.6, Material::chrome(Color32::from_gray(0x8c)), Color32::BLACK, 0.0);
            let (jewel, k) = if chosen == Some(idx) {
                (skin.accent, 0.9)
            } else if routed {
                (colour, 0.40 + 0.6 * level)
            } else {
                (Color32::from_gray(0x20), 0.0)
            };
            b.dome(c, radius, Material::plastic(paint::mix(jewel, Color32::BLACK, 0.4)), jewel, k);
            if k > 0.5 {
                b.glow(rim, radius, 8.0, jewel, 0.3 * k);
            }
        }
        b.paint(p);
    }
}

/// What a crosspoint is drawn with.
struct Face {
    /// Its row band's colour.
    colour: Color32,
    bed: Color32,
    /// The bed's ink.
    ink: Color32,
    dim: bool,
    /// Its motion (1 at rest).
    scale: f32,
    blink: bool,
    pending: bool,
    /// How loud its signal is, 0..1 (see `route_level`).
    level: f32,
    /// How far a new route's flash has come (1: over).
    born: f32,
}

/// A crosspoint whose marks are still to be drawn over the caps.
struct Cap {
    rect: Rect,
    route: Option<PointState>,
    face: Face,
}

/// The light a route in `fill` gives while it is heard.
fn heard_light(fill: Color32) -> Color32 {
    paint::mix(fill, Color32::WHITE, 0.18)
}

/// One crosspoint's glass cap. Its signal fills it from the foot with light,
/// and lights what is near. An empty one the pointer is on shows where a cap
/// would go.
fn cap(ctx: &egui::Context, b: &mut Batch, rect: Rect, cur: Option<&PointState>, f: &Face, hovered: bool) {
    let (c, cell) = (rect.center(), rect.width());
    let side = routed_side(cell, f.scale);
    let r = Rect::from_center_size(c, Vec2::splat(side));
    let radius = (side * 0.24).clamp(2.0, 7.0);
    let bevel = (side * 0.2).clamp(2.0, 6.0);
    let Some(pt) = cur else {
        if hovered {
            b.fade(0.42);
            b.lamp(r, radius, bevel, bevel, Material::plastic(f.colour), f.colour, 0.35, 1.0);
            b.fade(1.0);
            b.glow(r, radius, cell * 0.4, f.colour, 0.22);
        }
        return;
    };
    let face = route_face(f.colour, f.bed, pt.gain_db, pt.mute, f.dim);
    let light = heard_light(face.fill);
    let away = f.dim || pt.mute;
    if f.born < 1.0 {
        // A new route flashes once: light runs out from it.
        let k = (1.0 - f.born).powi(2);
        b.glow(r, radius, cell * (0.5 + 1.6 * f.born), f.colour, 0.9 * k);
        lit::light(ctx, c, 26.0, f.colour, 1.6 * k, cell * 8.0);
    }
    if f.level > 0.0 && !f.dim {
        b.glow(r, radius, (cell * 0.75).min(26.0), f.colour, 0.30 * f.level);
        lit::light(ctx, c, 24.0, f.colour, 1.1 * f.level, (cell * 4.5).max(90.0));
    }
    if face.hollow {
        // A ring: the bed shows through it.
        b.shadow(r, radius, 3.0, Vec2::new(1.0, 1.5), 0.5);
        b.lamp(r, radius, 2.0, 2.0, Material::plastic(face.fill), f.colour, 0.2 * f32::from(!away), 1.0);
        b.recess(r.shrink(2.5), (radius - 2.0).max(1.0), 2.0, Material::matte(paint::mix(f.bed, Color32::BLACK, 0.2)));
        if f.level > 0.0 && !f.dim {
            b.fade(0.5);
            b.lamp(r.shrink(3.0), (radius - 2.0).max(1.0), 1.0, 0.0, Material::matte(f.bed), light, 0.6, f.level);
            b.fade(1.0);
        }
        return;
    }
    if pt.mute {
        // A muted cap is pressed in: no shadow and no shine.
        b.slab(r, radius, 1.5, 0.8, Material { rough: 0.8, ..Material::plastic(face.fill) });
        return;
    }
    b.shadow(r, radius, cell * 0.22, Vec2::new(cell * 0.09, cell * 0.15), 0.8);
    let k = if f.dim { 0.0 } else { 0.14 };
    let glass = Material { rough: 0.18, ..Material::plastic(face.fill) };
    b.lamp(r, radius, bevel, bevel, glass, f.colour, k, 1.0);
    if f.level > 0.0 && !f.dim {
        let core = r.shrink(bevel * 0.45);
        b.fade(0.85);
        b.lamp(core, (radius - bevel * 0.4).max(1.0), bevel * 0.6, bevel * 0.2, glass, light, 0.75, f.level);
        b.fade(1.0);
    }
    b.glass(r, radius, 0.5);
}

/// The marks over a cap: its gain, a mute's slash, an inverted phase, or the
/// dots of an edit the engine has not confirmed.
fn cap_marks(p: &egui::Painter, m: &Cap, badge_font: &FontId) {
    let (f, c, cell) = (&m.face, m.rect.center(), m.rect.width());
    let r = Rect::from_center_size(c, Vec2::splat(routed_side(cell, f.scale)));
    let Some(pt) = &m.route else {
        if f.pending {
            p.circle_stroke(c, 3.0, Stroke::new(1.0, paint::alpha(f.ink, if f.blink { 0.8 } else { 0.3 })));
        } else {
            let s = (cell * 0.12).max(2.0);
            let plus = Stroke::new(1.5, skins::ink_on(f.colour));
            p.line_segment([c - Vec2::new(s, 0.0), c + Vec2::new(s, 0.0)], plus);
            p.line_segment([c - Vec2::new(0.0, s), c + Vec2::new(0.0, s)], plus);
        }
        return;
    };
    let face = route_face(f.colour, f.bed, pt.gain_db, pt.mute, f.dim);
    // The badge sits in the middle: its ink is for what is behind it there.
    let behind = (f.level >= 0.5 && !f.dim).then(|| heard_light(face.fill));
    // A ring shows the bed through it: its marks take the bed's ink.
    let (mark, outline) = if face.hollow {
        let on_dark = skins::luminance(f.bed) < 0.3;
        (f.ink, if on_dark { Color32::from_black_alpha(160) } else { Color32::from_white_alpha(160) })
    } else if let Some(light) = behind {
        if skins::contrast(Color32::BLACK, light) >= skins::contrast(Color32::WHITE, light) {
            (Color32::BLACK, Color32::from_white_alpha(160))
        } else {
            (Color32::WHITE, Color32::from_black_alpha(160))
        }
    } else {
        (face.mark, face.outline)
    };
    if pt.mute {
        let slash = [r.left_bottom() + Vec2::new(3.0, -3.0), r.right_top() + Vec2::new(-3.0, 3.0)];
        p.line_segment(slash, Stroke::new(3.0, outline));
        p.line_segment(slash, Stroke::new(1.5, mark));
    }
    if f.pending {
        for k in [-1.0, 1.0] {
            p.circle_filled(c + Vec2::new(k * 2.5, 0.0), 1.5, paint::alpha(mark, if f.blink { 1.0 } else { 0.35 }));
        }
        return;
    }
    let bar = cell >= BAR_FROM && !pt.mute;
    if cell >= BADGE_FROM && !pt.mute {
        let up = if bar { -cell * 0.05 } else { 0.5 };
        let at = c + Vec2::new(0.0, up);
        p.text(at, Align2::CENTER_CENTER, badge_text(pt.gain_db), badge_font.clone(), mark);
    }
    if bar {
        // Where its gain stands between silence and full.
        let track = Rect::from_min_max(
            Pos2::new(r.left() + 6.0, r.bottom() - 7.0),
            Pos2::new(r.right() - 6.0, r.bottom() - 5.0),
        );
        p.rect_filled(track, 1.0, paint::alpha(mark, 0.28));
        let to = track.left() + track.width() * gain_way(pt.gain_db);
        p.rect_filled(Rect::from_min_max(track.min, Pos2::new(to, track.max.y)), 1.0, paint::alpha(mark, 0.9));
    }
    if pt.invert {
        let corner = r.right_top() + Vec2::new(-1.5, 1.5);
        p.circle_filled(corner, 5.0, outline);
        p.circle_filled(corner, 4.2, face.fill);
        p.text(corner, Align2::CENTER_CENTER, "\u{f8}", FontId::proportional(8.0), face.mark);
    }
}

/// Caps carry a gain bar from this cell size up.
const BAR_FROM: f32 = 32.0;

/// How far along its bar a gain stands: −60 dB and below at the start, +12 dB
/// at the end.
fn gain_way(db: f32) -> f32 {
    ((db + 60.0) / 72.0).clamp(0.0, 1.0)
}

/// Text rotated a quarter turn counter-clockwise, reading upward, ending at
/// `bottom` (its centre x, its lowest y), cut to `room` pixels.
fn rotated(p: &egui::Painter, bottom: Pos2, text: &str, font: FontId, colour: Color32, room: f32) {
    if room < 8.0 {
        return;
    }
    // A name that does not fit tries a smaller face before it is cut.
    let mut font = font;
    let fits = |f: &FontId| p.layout_no_wrap(text.to_string(), f.clone(), colour).size().x <= room;
    if !fits(&font) {
        font.size = 9.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, colour);
    job.wrap = egui::text::TextWrapping::from_wrap_mode_and_width(egui::TextWrapMode::Truncate, room);
    let galley = p.layout_job(job);
    let h = galley.size().y;
    let pos = Pos2::new(bottom.x - h / 2.0, bottom.y);
    p.add(TextShape::new(pos, galley, colour).with_angle(-std::f32::consts::FRAC_PI_2));
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_route_is_as_loud_as_its_input_after_its_gain() {
        let p = |gain_db, mute| confluence_api::PointState { input: 0, output: 0, gain_db, mute, invert: false };
        let level = |db, gain, mute| super::route_level(confluence_api::meter_byte(db), &p(gain, mute));
        assert!((level(-30.0, 0.0, false) - 0.5).abs() < 0.01);
        assert!((level(-30.0, -15.0, false) - 0.25).abs() < 0.01);
        assert_eq!(level(0.0, 12.0, false), 1.0);
        assert_eq!(level(0.0, 0.0, true), 0.0, "a muted route passes nothing");
        assert_eq!(super::route_level(0, &p(12.0, false)), 0.0, "silence stays silent");
    }

    #[test]
    fn a_small_matrix_keeps_room_for_its_cells() {
        let small = Margin::of(Vec2::new(500.0, 200.0));
        assert!(small.w < Margin::of(Vec2::new(900.0, 600.0)).w);
        assert!(200.0 - small.h > SEP + 24.0, "a device's strip and a cell");
    }

    #[test]
    fn a_meter_byte_reads_as_presence() {
        use super::level_fraction;
        assert_eq!(level_fraction(0), 0.0, "silence");
        assert!(level_fraction(255) > 0.99, "0 dBFS is nearly full (the byte scale ends at -0.375)");
        let half = level_fraction(confluence_api::meter_byte(-30.0));
        assert!((half - 0.5).abs() < 0.02, "{half}");
    }

    use super::*;
    use eframe::egui::MouseWheelUnit;

    #[test]
    fn a_channel_shows_its_number_and_name() {
        let band = Band {
            own_name: "GoXLR".into(),
            slot: 1,
            key: "pos:asio:1".into(),
            folded: false,
            name: "GoXLR".into(),
            channel_labels: vec![Some("Kick".into()), None, None],
            channel_names: vec!["Mic".into(), "Line".into(), String::new()],
            online: true,
            bus: false,
            first_channel: 0,
            channels: 3,
            start: 0,
            palette: 1,
            color: None,
            run: None,
        };
        assert_eq!(channel_text(&band, 0, "in"), "1  Kick", "the custom name wins");
        assert_eq!(channel_text(&band, 1, "in"), "2  Line", "else the device's name");
        assert_eq!(channel_text(&band, 2, "in"), "in 3", "else the number");
        assert_eq!(channel_text(&band, 9, "out"), "out 10");
    }

    #[test]
    fn a_rename_goes_only_to_the_device_and_channel_it_was_opened_on() {
        let slot = |id: u32, name: &str| confluence_api::SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id,
            name: name.into(),
            device: String::new(),
            role: confluence_api::ClockRole::Soft,
            online: true,
            first_input: 0,
            inputs: 2,
            first_output: 0,
            outputs: 2,
            color: None,
        };
        let layout = GridLayout::new(&[slot(1, "A")], 22.0);
        let ch = |index| Some(confluence_api::ChannelRef { input: true, index });
        let r = |slot, key: &str, channel| Rename::new(slot, key.into(), channel, None, String::new(), Rect::NOTHING);
        assert!(rename_target_valid(&layout, &r(1, "slot:A", None)));
        assert!(rename_target_valid(&layout, &r(1, "slot:A", ch(1))));
        assert!(!rename_target_valid(&layout, &r(1, "slot:B", None)), "the id now belongs to another device");
        assert!(!rename_target_valid(&layout, &r(2, "slot:A", None)), "the slot is gone");
        assert!(!rename_target_valid(&layout, &r(1, "slot:A", ch(5))), "the channel is gone");
    }

    #[test]
    fn wheel_units_become_gain_steps() {
        assert_eq!(notches(MouseWheelUnit::Line, -1.0), -1.0, "a mouse notch is one step");
        assert_eq!(notches(MouseWheelUnit::Point, 25.0), 0.5, "a touchpad moves in fractions");
        let swipe: f32 = (0..10).map(|_| notches(MouseWheelUnit::Point, 5.0)).sum();
        assert!((swipe - 1.0).abs() < 1e-6, "50 px of touchpad is one step: {swipe}");
        assert_eq!(notches(MouseWheelUnit::Page, 1.0), 3.0);
    }

    #[test]
    fn the_badge_is_a_rounded_integer_with_its_sign() {
        assert_eq!(badge_text(0.0), "0");
        assert_eq!(badge_text(-0.4), "0");
        assert_eq!(badge_text(-6.0), "\u{2212}6");
        assert_eq!(badge_text(2.6), "+3");
        assert_eq!(badge_text(f32::NAN), "0");
    }

    /// The gain badge is read at 9.5 px: whatever the device colour, the
    /// gain, a mute or a faded device, its ink keeps the text floor.
    #[test]
    fn a_badge_reads_on_every_route_face() {
        let beds = skins::Finish::all().map(|f| GearSkin::preset(f).bed);
        for colour in skins::DEVICE_PALETTE {
            for bed in beds {
                for db in [-100.0, -60.0, -41.0, -40.0, -24.0, -6.0, 0.0, 12.0, 24.0] {
                    for (mute, dim) in [(false, false), (true, false), (false, true), (true, true)] {
                        let f = route_face(colour, bed, db, mute, dim);
                        let c = skins::contrast(f.mark, f.fill);
                        assert!(c >= skins::TEXT_FLOOR, "{colour:?} on {bed:?} at {db} dB mute {mute} dim {dim}: {c}");
                        assert_eq!(f.fill.a(), 255, "the fill is what is seen");
                    }
                }
            }
        }
    }

    #[test]
    fn a_muted_route_recedes_and_a_live_one_stands_out() {
        let s = GearSkin::preset(skins::Finish::Graphite);
        let colour = skins::DEVICE_PALETTE[0];
        let live = route_face(colour, s.bed, 0.0, false, false);
        let muted = route_face(colour, s.bed, 0.0, true, false);
        let sat = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
        assert!(sat(muted.fill) < sat(live.fill) / 3, "greyed: {:?} vs {:?}", muted.fill, live.fill);
        assert!(skins::contrast(muted.fill, s.bed) < skins::contrast(live.fill, s.bed), "sunk toward the bed");
        assert!(skins::contrast(muted.fill, s.bed) >= 1.5, "but still a square on the bed");
        assert!(route_face(colour, s.bed, -48.0, false, false).hollow, "very quiet: a ring");
        assert!(!live.hollow);
        let (quiet, loud) =
            (route_face(colour, s.bed, -30.0, false, false), route_face(colour, s.bed, 6.0, false, false));
        assert!(skins::luminance(loud.fill) > skins::luminance(quiet.fill), "louder is brighter");
    }

    #[test]
    fn routed_channels_are_lettered_stronger_than_idle_ones() {
        assert!(name_strength(true, false) > name_strength(false, true));
        assert!(name_strength(false, true) > name_strength(false, false));
        // The quiet names still meet the floor on every finish, and the
        // routed ones stay visibly above them.
        for f in skins::Finish::all() {
            let s = GearSkin::preset(f);
            let surface = s.surface_of(s.ground_ink);
            let at =
                |k: f32| skins::contrast(skins::over(surface, s.ground_ink, s.text_strength(s.ground_ink, k)), surface);
            assert!(at(name_strength(false, false)) >= skins::TEXT_FLOOR - 0.05, "{f:?}");
            assert!(at(name_strength(true, false)) > at(name_strength(false, false)) + 0.5, "{f:?}");
        }
        const { assert!(NAME_SIZE >= 10.0) };
    }

    /// The selection and the hover are told apart by hue, not only strength.
    #[test]
    fn the_sight_line_is_the_accent_and_the_crosshair_is_neutral() {
        const { assert!(SIGHT_ALPHA > HOVER_ALPHA) };
        for f in skins::Finish::all() {
            let s = GearSkin::preset(f);
            let sight = skins::over(s.bed, s.accent, SIGHT_ALPHA);
            let hover = skins::over(s.bed, s.ground_ink, HOVER_ALPHA);
            assert_ne!(sight, hover, "{f:?}");
            assert!(skins::contrast(sight, s.bed) < 1.6, "{f:?}: a tint, not a bar");
        }
    }

    #[test]
    fn routed_squares_leave_a_gap_and_scale_with_motion() {
        assert_eq!(routed_side(22.0, 1.0), 16.0);
        assert!((routed_side(22.0, 1.08) - 17.28).abs() < 1e-4);
        assert!((routed_side(12.0, 1.0) - 7.2).abs() < 1e-4, "small cells keep 60 % of the cell");
        assert!(routed_side(40.0, 1.0) >= 24.0);
    }
}
