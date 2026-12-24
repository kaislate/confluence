//! Drawing the matrix in the gear language: a recessed bed of pins, routed
//! crosspoints raised in their input band's colour with a gain badge, and
//! the device bands as colour rails around the bed. Three states read
//! apart: the hovered row and column carry a neutral crosshair, the
//! selection an accent sight line from its two names to its cell (and a
//! ring), and the channels that carry a route are lettered stronger and
//! pipped in their device's colour, so the live part of a large matrix
//! shows before any cell is read. Only visible cells are drawn; each is an
//! accessibility node labelled `‹slot› in n → ‹slot› out m`.

use std::collections::HashSet;

use confluence_api::{byte_db, MeterFrame, PointState};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, WidgetType,
};
use egui::epaint::TextShape;

use crate::arrange::{coverage, Coverage};
use crate::commands::Edit;
use crate::gear::motion::{Curve, Motion, POP, SETTLE};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin};
use crate::matrix::{cell_edit, Band, CellInput, GridLayout, Selection, SEP};
use crate::skin::Look;
use crate::theme;
use crate::zone::Zone;

/// Width of the row headers and height of the column headers: channel
/// names read across on the left and upward along the top.
pub const HEADER_W: f32 = 170.0;
pub const HEADER_H: f32 = 128.0;
/// Badges are drawn from this cell size up; below it gain shows as dot size.
pub const BADGE_FROM: f32 = 20.0;
/// Below this gain a route is a hollow ring rather than a darker square.
pub const RING_BELOW_DB: f32 = -40.0;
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
        look.band(band)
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
        let (outer, _) = ui.allocate_exact_size(Vec2::new(HEADER_W + gw, HEADER_H + gh), Sense::hover());
        let origin = outer.min + Vec2::new(HEADER_W, HEADER_H);
        let (rows, cols) =
            layout.visible(viewport.min.x, viewport.min.y, viewport.max.x - HEADER_W, viewport.max.y - HEADER_H);
        // The part of the screen where cells show: below and right of the sticky headers.
        let cell_area = Rect::from_min_max(
            outer.min + viewport.min.to_vec2() + Vec2::new(HEADER_W, HEADER_H),
            outer.min + viewport.max.to_vec2(),
        );
        let grid = Rect::from_min_size(origin, Vec2::new(gw, gh));
        let bed = ui.painter_at(cell_area);
        paint::recess(&bed, grid, skin, 10);
        // Each device's separator strip runs across the bed, faintly in its colour.
        for (bi, b) in layout.rows.bands.iter().enumerate() {
            let y = origin.y + layout.rows.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(grid.left(), y), Vec2::new(gw, SEP));
            bed.rect_filled(strip, 0.0, paint::alpha(band_colour(look, skin, b), 0.10));
        }
        for (bi, b) in layout.cols.bands.iter().enumerate() {
            let x = origin.x + layout.cols.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(x, grid.top()), Vec2::new(SEP, gh));
            bed.rect_filled(strip, 0.0, paint::alpha(band_colour(look, skin, b), 0.10));
        }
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
        let ink = skin.ground_ink;
        let badge_font = paint::font(ui.ctx(), "label-bold", 9.5);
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
                    let face = Face { colour: row_colour, bed: skin.bed, ink, dim, scale, blink, pending, level };

                    cell_face(&bed, rect, cur.as_ref(), &face, &badge_font);
                    if is_selected {
                        paint::selection_ring(&bed, rect, skin, ink);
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
            Rect::from_min_max(Pos2::new(vp.min.x + HEADER_W, vp.min.y), Pos2::new(vp.max.x, vp.min.y + HEADER_H));
        let left =
            Rect::from_min_max(Pos2::new(vp.min.x, vp.min.y + HEADER_H), Pos2::new(vp.min.x + HEADER_W, vp.max.y));
        let tp = ui.painter_at(top);
        let lp = ui.painter_at(left);
        tp.rect_filled(top, 0.0, skin.ground);
        lp.rect_filled(left, 0.0, skin.ground);
        let number_font = paint::font(ui.ctx(), "label", NAME_SIZE);
        let name_font = paint::font(ui.ctx(), "label-bold", 13.0);
        let (hover_row, hover_col) = (gs.hover.map(|(r, _)| r), gs.hover.map(|(_, c)| c));
        let (chosen_row, chosen_col) = (chosen.map(|(r, _)| r), chosen.map(|(_, c)| c));

        // The outputs: each device's strip with its name reading upward, then
        // its channels' numbers and names, also reading upward.
        for (bi, band) in layout.cols.bands.iter().enumerate() {
            let x0 = origin.x + layout.cols.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(x0, top.min.y + 2.0), Vec2::new(SEP, HEADER_H - 6.0));
            let colour = band_colour(look, skin, band);
            let name = band_name(band);
            if strip.intersects(top) {
                let painter = ui.painter_at(top);
                if look.has_image("band") {
                    look.paint_band(&painter, strip.shrink2(Vec2::new(1.0, 0.0)), colour);
                } else {
                    paint::raised(&painter, strip.shrink2(Vec2::new(1.0, 0.0)), colour, 4.0);
                }
                if selected_slot == Some(band.slot) {
                    selected_strip(&painter, strip.shrink2(Vec2::new(1.0, 0.0)), skin);
                }
                rotated(
                    &painter,
                    Pos2::new(strip.center().x, strip.bottom() - SEP - 2.0),
                    &name,
                    name_font.clone(),
                    skins::ink_on(colour),
                    strip.height() - SEP - 8.0,
                );
                let hit = strip.intersect(top);
                if hit.is_positive() {
                    let at = Rect::from_min_size(hit.left_top() + Vec2::new(0.0, 4.0), Vec2::new(200.0, 22.0));
                    strip_interact(ui, hit, at, band, false, &name, editable, gs, &mut actions);
                }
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
                    // At the bed's edge: the selection's accent bar, else a
                    // pip in the device's colour while the channel is routed.
                    if is_chosen {
                        let bar = Rect::from_min_max(
                            Pos2::new(x - cell / 2.0 + 2.0, top.max.y - 5.5),
                            Pos2::new(x + cell / 2.0 - 2.0, top.max.y - 3.0),
                        );
                        tp.rect_filled(bar, 1.0, skin.accent);
                    } else if routed {
                        let pip = Rect::from_center_size(Pos2::new(x, top.max.y - 4.25), Vec2::splat(2.5));
                        tp.rect_filled(pip, 0.5, colour);
                    }
                    let text = if band.folded {
                        folded_text(
                            ui,
                            Rect::from_center_size(Pos2::new(x, top.center().y), Vec2::new(cell, HEADER_H - 8.0))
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
                            meters,
                            &mut actions,
                        );
                        channel_text(band, k, if band.bus { "send" } else { "out" })
                    };
                    rotated(
                        &tp,
                        Pos2::new(x, top.max.y - 8.0),
                        &text,
                        number_font.clone(),
                        skin.text(ink, name_strength(lit, routed)),
                        HEADER_H - 14.0,
                    );
                }
            }
        }

        // The inputs: each device's strip with its name across, then its
        // channels' numbers and names.
        for (bi, band) in layout.rows.bands.iter().enumerate() {
            let y0 = origin.y + layout.rows.strip_pos(bi);
            let strip = Rect::from_min_size(Pos2::new(left.min.x + 4.0, y0), Vec2::new(HEADER_W - 8.0, SEP));
            let colour = band_colour(look, skin, band);
            let name = band_name(band);
            if strip.intersects(left) {
                let painter = ui.painter_at(left);
                if look.has_image("band") {
                    look.paint_band(&painter, strip.shrink2(Vec2::new(0.0, 1.0)), colour);
                } else {
                    paint::raised(&painter, strip.shrink2(Vec2::new(0.0, 1.0)), colour, 4.0);
                }
                if selected_slot == Some(band.slot) {
                    selected_strip(&painter, strip.shrink2(Vec2::new(0.0, 1.0)), skin);
                }
                paint::truncated(
                    &painter,
                    Pos2::new(strip.left() + SEP + 2.0, strip.center().y),
                    Align2::LEFT_CENTER,
                    &name,
                    name_font.clone(),
                    skins::ink_on(colour),
                    strip.width() - SEP - 10.0,
                );
                let hit = strip.intersect(left);
                if hit.is_positive() {
                    strip_interact(ui, hit, strip, band, true, &name, editable, gs, &mut actions);
                }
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
                    if is_chosen {
                        let bar = Rect::from_min_max(
                            Pos2::new(left.max.x - 5.5, y - cell / 2.0 + 2.0),
                            Pos2::new(left.max.x - 3.0, y + cell / 2.0 - 2.0),
                        );
                        lp.rect_filled(bar, 1.0, skin.accent);
                    } else if routed {
                        let pip = Rect::from_center_size(Pos2::new(left.max.x - 4.25, y), Vec2::splat(2.5));
                        lp.rect_filled(pip, 0.5, colour);
                    }
                    let text = if band.folded {
                        let r = Rect::from_center_size(Pos2::new(left.center().x, y), Vec2::new(HEADER_W - 16.0, cell));
                        folded_text(ui, r.intersect(left), band)
                    } else {
                        let hit = Rect::from_min_max(
                            Pos2::new(left.min.x + 8.0, y - cell / 2.0),
                            Pos2::new(left.max.x - 4.0, y + cell / 2.0),
                        );
                        let at = Rect::from_min_size(
                            Pos2::new(left.min.x + 6.0, y - 11.0),
                            Vec2::new(HEADER_W - 10.0, 22.0),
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
                            meters,
                            &mut actions,
                        );
                        channel_text(band, k, if band.bus { "return" } else { "in" })
                    };
                    paint::truncated(
                        &lp,
                        Pos2::new(left.max.x - 9.0, y),
                        Align2::RIGHT_CENTER,
                        &text,
                        number_font.clone(),
                        skin.text(ink, name_strength(lit, routed)),
                        HEADER_W - 17.0,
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
        let corner = Rect::from_min_size(vp.min, Vec2::new(HEADER_W, HEADER_H));
        let view = (vp.size() - Vec2::new(HEADER_W, HEADER_H)).max(Vec2::ZERO);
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
        paint::seam(
            &hp,
            Pos2::new(vp.min.x, vp.min.y + HEADER_H - 2.0),
            Pos2::new(vp.max.x, vp.min.y + HEADER_H - 2.0),
            skin,
        );
        hp.line_segment(
            [Pos2::new(vp.min.x + HEADER_W - 1.5, vp.min.y), Pos2::new(vp.min.x + HEADER_W - 1.5, vp.max.y)],
            Stroke::new(1.0, Color32::from_black_alpha(if skin.light() { 70 } else { 160 })),
        );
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
    p.rect_filled(corner, 0.0, skin.ground);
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
    meters: Option<&MeterFrame>,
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
    // Live signal presence: a level line along the header's inner edge, so the
    // matrix comes alive where audio flows. It shows whatever the edit rights.
    if let Some(m) = meters {
        let (list, first) = if input { (&m.inputs, m.first_input) } else { (&m.outputs, m.first_output) };
        if let Some(lv) = (band.first_channel + k).checked_sub(first).and_then(|i| list.get(i as usize)) {
            let f = level_fraction(lv[0]);
            // A ladder, not a bar: every rung has a seat, and a lit one is a
            // step (never a fainter copy of the one below, which vanished on a
            // light finish). Studio gear counts in lit steps.
            const LADDER: usize = 6;
            let span = if input { hit.width() } else { hit.height() } / LADDER as f32;
            for i in 0..LADDER {
                let seg = if input {
                    Rect::from_min_max(
                        Pos2::new(hit.left() + i as f32 * span + 0.5, hit.bottom() - 2.0),
                        Pos2::new(hit.left() + (i + 1) as f32 * span - 0.5, hit.bottom()),
                    )
                } else {
                    Rect::from_min_max(
                        Pos2::new(hit.right() - 2.0, hit.bottom() - (i + 1) as f32 * span + 0.5),
                        Pos2::new(hit.right(), hit.bottom() - i as f32 * span - 0.5),
                    )
                };
                let colour = if (i + 1) as f32 / LADDER as f32 <= f {
                    // The accent clears the mark floor on ground and bed.
                    skin.accent
                } else {
                    // The seat: an unlit rung still reads, so silence and a
                    // dead channel look different.
                    paint::alpha(skin.ground_ink, 0.14)
                };
                ui.painter().rect_filled(seg, egui::CornerRadius::ZERO, colour);
            }
        }
    }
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
    rename |= resp.double_clicked();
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
    let resp = resp.on_hover_text(format!("{name}: {} {side}", band.channels));
    resp.context_menu(|ui| {
        if editable && ui.button("Rename\u{2026}").clicked() {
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
    });
    if rename && editable {
        let custom = (band.name != band.own_name).then(|| band.name.clone());
        gs.renaming = Some(Rename::new(band.slot, band.key.clone(), None, custom, band.own_name.clone(), at));
    }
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
}

/// One crosspoint's face: a pin, or a raised square with its marks.
fn cell_face(p: &egui::Painter, rect: Rect, cur: Option<&PointState>, f: &Face, badge_font: &FontId) {
    let c = rect.center();
    let ink = f.ink;
    let Some(pt) = cur else {
        paint::pin(p, c, ink, if f.dim { 0.08 } else { 0.16 });
        if f.pending {
            p.circle_stroke(c, 3.0, Stroke::new(1.0, paint::alpha(ink, if f.blink { 0.8 } else { 0.3 })));
        }
        return;
    };
    let cell = rect.width();
    let side = routed_side(cell, f.scale);
    let r = Rect::from_center_size(c, Vec2::splat(side));
    let radius = (side * 0.25).clamp(2.0, 4.0);
    let face = route_face(f.colour, f.bed, pt.gain_db, pt.mute, f.dim);
    if face.hollow {
        p.rect_stroke(r, egui::CornerRadius::same(radius as u8), Stroke::new(2.0, face.fill), StrokeKind::Inside);
    } else if pt.mute {
        // A muted route lies flat: no bevel, no reflection.
        p.rect_filled(r, egui::CornerRadius::same(radius as u8), face.fill);
    } else {
        paint::raised(p, r, face.fill, radius);
    }
    // The signal: the square fills from its foot with its own light, and
    // glows once it is loud. Without signal nothing is drawn, so only what
    // is heard ever moves.
    let mut lit = None;
    if f.level > 0.0 && !f.dim {
        let light = paint::mix(face.fill, Color32::WHITE, 0.5);
        let inner = r.shrink(1.0);
        let top = inner.bottom() - inner.height() * f.level;
        let loud = ((f.level - 0.6) / 0.4).clamp(0.0, 1.0);
        if loud > 0.0 {
            let halo =
                egui::epaint::Shadow { offset: [0, 0], blur: 8, spread: 1, color: paint::alpha(light, 0.55 * loud) };
            p.add(halo.as_shape(r, egui::CornerRadius::same(radius as u8)));
            if !face.hollow {
                paint::raised(p, r, face.fill, radius);
            }
        }
        let column = Rect::from_min_max(Pos2::new(inner.left(), top), inner.max);
        p.with_clip_rect(column.intersect(p.clip_rect())).rect_filled(
            inner,
            egui::CornerRadius::same((radius - 1.0) as u8),
            if face.hollow { paint::alpha(light, 0.45) } else { light },
        );
        // The badge sits in the middle: its ink is for what is behind it there.
        lit = (f.level >= 0.5 && !face.hollow).then_some(light);
    }
    // A ring shows the bed through it: its marks take the bed's ink.
    let (mark, outline) = if face.hollow {
        let on_dark = skins::luminance(f.bed) < 0.3;
        (ink, if on_dark { Color32::from_black_alpha(160) } else { Color32::from_white_alpha(160) })
    } else if let Some(light) = lit {
        if skins::contrast(Color32::BLACK, light) >= skins::contrast(Color32::WHITE, light) {
            (Color32::BLACK, Color32::from_white_alpha(160))
        } else {
            (Color32::WHITE, Color32::from_black_alpha(160))
        }
    } else {
        (face.mark, face.outline)
    };
    if pt.mute {
        let slash = [r.left_bottom() + Vec2::new(2.0, -2.0), r.right_top() + Vec2::new(-2.0, 2.0)];
        p.line_segment(slash, Stroke::new(3.0, outline));
        p.line_segment(slash, Stroke::new(1.5, mark));
    }
    if f.pending {
        for k in [-1.0, 1.0] {
            p.circle_filled(c + Vec2::new(k * 2.5, 0.0), 1.5, paint::alpha(mark, if f.blink { 1.0 } else { 0.35 }));
        }
        return;
    }
    if cell >= BADGE_FROM && !pt.mute {
        let text = badge_text(pt.gain_db);
        p.text(c + Vec2::new(0.0, 0.5), Align2::CENTER_CENTER, text, badge_font.clone(), mark);
    }
    if pt.invert {
        let corner = r.right_top() + Vec2::new(-4.0, 4.0);
        p.circle_filled(corner, 3.5, outline);
        p.text(corner, Align2::CENTER_CENTER, "\u{f8}", FontId::proportional(6.5), mark);
    }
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
