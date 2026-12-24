//! The rack's own hardware around the screens: the rail along the top (the
//! emblem, the screens' keys, the engine's instruments), the toasts, the
//! powered-off face shown while no engine is running, and how the desk comes
//! up when one starts.

use std::collections::HashMap;
use std::time::Instant;

use confluence_api::EngineStatus;
use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use crate::app::Screen;
use crate::gear::icons::{self, Icon};
use crate::gear::lit::{self, Batch, Cable, Material};
use crate::gear::motion::{Curve, Motion, ENTER, PHOSPHOR_TAU, POP, SETTLE};
use crate::gear::skins::{self, GearSkin, AMBER, GREEN, RED};
use crate::gear::{desk, paint};
use crate::notify::{Note, INFO_FOR};

/// Heights of the rail and the scene rail.
pub const RAIL_H: f32 = 54.0;
pub const SCENE_RAIL_H: f32 = 48.0;

/// What the rail's LED says about the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    /// Green, steady.
    Live,
    /// Amber, blinking at 1 Hz.
    Connecting,
    /// Red, blinking at 2 Hz.
    NotResponding,
}

/// The LED for the connection badge's text.
pub fn light_for(badge: &str) -> Light {
    match badge {
        "Live" => Light::Live,
        "Not responding" => Light::NotResponding,
        _ => Light::Connecting,
    }
}

/// The engine readout: "48K · 256 · GOXLR ASIO DRIVER".
pub fn readout(s: &EngineStatus) -> String {
    let master = s.master.split_once(':').map_or(s.master.as_str(), |(_, m)| m);
    // "GoXLR ASIO Driver" is "GOXLR": the driver words are noise here.
    let master = if master == "internal" {
        "INT CLOCK".to_string()
    } else {
        let words: Vec<&str> = master
            .split_whitespace()
            .filter(|w| !matches!(w.to_ascii_uppercase().as_str(), "ASIO" | "DRIVER"))
            .collect();
        if words.is_empty() {
            master.to_uppercase()
        } else {
            words.join(" ").to_uppercase()
        }
    };
    let master: String = master.chars().take(14).collect();
    let k = s.sample_rate / 1000.0;
    let rate = if (k - k.round()).abs() < 0.05 { format!("{k:.0}K") } else { format!("{k:.1}K") };
    format!("{rate} \u{b7} {} \u{b7} {master}", s.block)
}

/// Paints the rail's face over `r`: the ground with a brushed strip and a
/// seam along its bottom.
pub fn rail_face(p: &egui::Painter, r: Rect, s: &GearSkin) {
    if lit::on(p.ctx()) {
        let mut b = lit::Batch::new();
        b.shadow(r, 0.0, 14.0, Vec2::new(0.0, 7.0), 0.7);
        let m = lit::Material { metal: 0.7, rough: 0.42, ..lit::Material::brushed(paint::mix(s.ground, s.p2, 0.45)) };
        b.slab(r.expand2(Vec2::new(6.0, 0.0)), 2.0, 3.0, 2.5, m);
        return b.paint(&p.with_clip_rect(p.clip_rect().expand2(Vec2::new(0.0, 14.0))));
    }
    p.rect_filled(r, egui::CornerRadius::ZERO, s.ground);
    paint::grain(p, r, s, s.grain * 1.4);
    // A brushed strip: faint horizontal streaks.
    let mut y = r.top() + 3.0;
    let mut k: u32 = 7;
    while y < r.bottom() - 3.0 {
        k = k.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let a = ((k >> 16) & 0x1f) as f32 / 31.0;
        let light = if s.light() {
            Color32::from_white_alpha((a * 24.0) as u8)
        } else {
            Color32::from_white_alpha((a * 10.0) as u8)
        };
        p.line_segment([Pos2::new(r.left(), y), Pos2::new(r.right(), y)], egui::Stroke::new(1.0, light));
        y += 2.0;
    }
    paint::fade(
        p,
        Rect::from_min_size(r.min, Vec2::new(r.width(), r.height() * 0.5)),
        Color32::from_white_alpha((s.etch * 40.0) as u8),
        Color32::TRANSPARENT,
        true,
    );
    paint::seam(p, Pos2::new(r.left(), r.bottom() - 2.0), Pos2::new(r.right(), r.bottom() - 2.0), s);
}

/// The three streams of the emblem, and what they become.
const STREAMS: [Color32; 3] =
    [Color32::from_rgb(0x4f, 0xd0, 0xff), Color32::from_rgb(0xb7, 0x84, 0xff), Color32::from_rgb(0xff, 0xa8, 0x48)];

/// The emblem: three streams that meet in one, in a chrome ring of `radius`
/// round `c`. `glow` is how much light is in them (0 dark, 1 on).
pub fn emblem(p: &egui::Painter, c: Pos2, radius: f32, s: &GearSkin, glow: f32) {
    let u = radius / 16.0;
    let from = |k: usize| c + Vec2::new(-10.6, [-7.2, 0.0, 7.2][k]) * u;
    let meet = c + Vec2::new(3.4, 0.0) * u;
    let along = |k: usize, t: f32| {
        let a = from(k);
        let ease = t * t * (3.0 - 2.0 * t);
        Pos2::new(a.x + (meet.x - a.x) * t, a.y + (meet.y - a.y) * ease)
    };
    if !lit::on(p.ctx()) {
        p.circle_filled(c, radius, skins::shift(s.bed, -0.2));
        p.circle_stroke(c, radius, egui::Stroke::new(1.4 * u, paint::alpha(s.ground_ink, 0.55)));
        for (k, colour) in STREAMS.into_iter().enumerate() {
            let pts = (0..=14).map(|i| along(k, i as f32 / 14.0)).collect();
            let ink = paint::mix(Color32::from_gray(90), colour, 0.3 + 0.7 * glow.min(1.0));
            p.add(egui::Shape::line(pts, egui::Stroke::new(2.6 * u, ink)));
        }
        p.circle_filled(
            meet + Vec2::new(2.4 * u, 0.0),
            4.2 * u,
            Color32::from_gray(130 + (110.0 * glow.min(1.0)) as u8),
        );
        return;
    }
    let disc = |r: f32| Rect::from_center_size(c, Vec2::splat(r * 2.0));
    let mut b = Batch::new();
    b.shadow(disc(radius), radius, 7.0 * u, Vec2::new(2.0, 4.0) * u, 0.8);
    b.slab(disc(radius), radius, 2.2 * u, 2.6 * u, Material::chrome(Color32::from_rgb(0x9a, 0x9d, 0xa8)));
    let floor = Material { rough: 0.4, ..Material::plastic(Color32::from_rgb(13, 14, 19)) };
    b.glowing_recess(disc(radius - 2.2 * u), radius, 3.4 * u, floor, Color32::from_rgb(0x6a, 0x8c, 0xff), 0.05 * glow);
    for (k, colour) in STREAMS.into_iter().enumerate() {
        let course: Vec<(Pos2, Vec2)> = (0..=18)
            .map(|i| {
                let t = i as f32 / 18.0;
                let d = (along(k, (t + 0.03).min(1.0)) - along(k, (t - 0.03).max(0.0))).normalized();
                (along(k, t), Vec2::new(-d.y, d.x))
            })
            .collect();
        let look = Cable {
            color: paint::mix(Color32::from_gray(38), colour, 0.35 + 0.4 * glow.min(1.0)),
            width: 3.2 * u,
            glow: colour,
            level: 0.8 * glow,
            phase: 0.0,
            wave: 60.0 * u,
            selected: 0.0,
            opacity: 1.0,
            lift: 1.6 * u,
        };
        b.cable(&course, &look);
    }
    b.paint(p);
    let mut b = Batch::new();
    // Each comes out of a jack of its colour.
    for (k, colour) in STREAMS.into_iter().enumerate() {
        let c = from(k) + Vec2::new(0.4, 0.0) * u;
        let collar = Rect::from_center_size(c, Vec2::splat(6.2 * u));
        b.slab(collar, 3.1 * u, 0.9 * u, 1.4 * u, Material::chrome(Color32::from_rgb(0x8a, 0x8d, 0x98)));
        b.dome(c, 1.9 * u, Material::plastic(paint::mix(Color32::from_gray(30), colour, 0.5)), colour, 0.9 * glow);
    }
    let to = meet + Vec2::new(2.6 * u, 0.0);
    b.glow(Rect::from_center_size(to, Vec2::splat(6.0 * u)), 3.0 * u, 5.0 * u, Color32::WHITE, 0.3 * glow);
    let white = Material { rough: 0.12, ..Material::plastic(Color32::from_gray(60 + (120.0 * glow.min(1.0)) as u8)) };
    b.dome(to, 4.3 * u, white, Color32::from_rgb(0xf4, 0xf6, 0xff), 0.95 * glow);
    b.paint(p);
    lit::light(p.ctx(), to, 12.0 * u, Color32::from_rgb(0xc8, 0xd4, 0xff), 0.35 * glow, 70.0 * u.max(1.0));
}

/// The emblem on the rail, and with `word` the name beside it.
pub fn wordmark(ui: &mut egui::Ui, s: &GearSkin, word: bool, glow: f32) {
    let w = if word { EMBLEM_W + WORD_W } else { EMBLEM_W };
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, RAIL_H - 14.0), Sense::hover());
    let c = Pos2::new(r.left() + 19.0, r.center().y);
    emblem(ui.painter(), c, 16.5, s, glow);
    if word {
        let at = Pos2::new(c.x + 26.0, c.y);
        paint::etched_text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            "CONFLUENCE",
            s,
            s.ground_ink,
            14.0,
            true,
            0.20,
            0.95,
        );
    }
}
const EMBLEM_W: f32 = 40.0;
const WORD_W: f32 = 118.0;

/// What a window button asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    Minimize,
    /// Maximize, or restore when maximized.
    ToggleMaximized,
    Close,
}

/// The window's own minimize, maximize/restore and close buttons, drawn in
/// the app's style (the native title bar is off). Add them to a
/// right-to-left row: close ends up rightmost.
pub fn window_buttons(ui: &mut egui::Ui, s: &GearSkin, maximized: bool) -> Option<WindowAction> {
    let mut out = None;
    let ink = s.ground_ink;
    let red = Color32::from_rgb(0xe8, 0x3b, 0x3b);
    let buttons = [
        (WindowAction::Close, "Close"),
        (WindowAction::ToggleMaximized, if maximized { "Restore" } else { "Maximize" }),
        (WindowAction::Minimize, "Minimize"),
    ];
    for (action, label) in buttons {
        let (r, resp) = ui.allocate_exact_size(Vec2::new(34.0, 28.0), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        let p = ui.painter();
        let hover = resp.hovered();
        let close = action == WindowAction::Close;
        let touch = paint::touch(ui.ctx(), &resp);
        if touch.hover > 0.01 && lit::on(ui.ctx()) {
            let mut b = Batch::new();
            b.fade(touch.hover);
            paint::glass_key(&mut b, r.shrink2(Vec2::new(3.0, 2.0)), 7.0, s, touch, close.then_some(red));
            b.paint(p);
            let c = if close { red } else { s.accent };
            lit::light(ui.ctx(), r.center(), 20.0, c, if close { 0.6 } else { 0.3 } * touch.hover, 100.0);
        } else if hover {
            let fill = if close { red } else { paint::alpha(ink, 0.12) };
            p.rect_filled(r, egui::CornerRadius::same(7), fill);
        }
        let c = r.center();
        let stroke = egui::Stroke::new(1.4, if hover && action == WindowAction::Close { Color32::WHITE } else { ink });
        match action {
            WindowAction::Minimize => {
                p.line_segment([c + Vec2::new(-5.0, 0.5), c + Vec2::new(5.0, 0.5)], stroke);
            }
            WindowAction::ToggleMaximized if maximized => {
                let back = Rect::from_center_size(c + Vec2::new(1.5, -1.5), Vec2::splat(8.0));
                let front = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(8.0));
                p.rect_stroke(back, egui::CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
                p.rect_filled(front, egui::CornerRadius::same(1), s.ground);
                p.rect_stroke(front, egui::CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            }
            WindowAction::ToggleMaximized => {
                let sq = Rect::from_center_size(c, Vec2::splat(10.0));
                p.rect_stroke(sq, egui::CornerRadius::same(1), stroke, egui::StrokeKind::Middle);
            }
            WindowAction::Close => {
                p.line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], stroke);
                p.line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], stroke);
            }
        }
        if resp.clicked() {
            out = Some(action);
        }
    }
    out
}

/// The resize direction for pointer `p` within `band` points of the
/// window's edges (corners win), or `None` away from them.
pub fn resize_dir(window: Rect, p: Pos2, band: f32) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection as D;
    if !window.contains(p) {
        return None;
    }
    let (w, e) = (p.x - window.left() < band, window.right() - p.x < band);
    let (n, s) = (p.y - window.top() < band, window.bottom() - p.y < band);
    match (n, s, w, e) {
        (true, _, true, _) => Some(D::NorthWest),
        (true, _, _, true) => Some(D::NorthEast),
        (_, true, true, _) => Some(D::SouthWest),
        (_, true, _, true) => Some(D::SouthEast),
        (true, ..) => Some(D::North),
        (_, true, ..) => Some(D::South),
        (_, _, true, _) => Some(D::West),
        (_, _, _, true) => Some(D::East),
        _ => None,
    }
}

/// Resizing from the window's edges (the native frame is off): the cursor
/// shows the direction, and a press starts the system resize. Not while
/// maximized. Call once per frame.
pub fn edge_resize(ctx: &egui::Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let window = ctx.content_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    // A floating window (Scripts, a dialog) dragged to the edge keeps its own
    // grips and scrollbars; nothing mid-drag is interrupted either.
    let over_window = ctx.layer_id_at(pos).is_some_and(|l| l.order != egui::Order::Background);
    if !edge_resize_allowed(maximized, over_window, ctx.dragged_id().is_some()) {
        return;
    }
    let Some(dir) = resize_dir(window, pos, RESIZE_BAND) else { return };
    use egui::ResizeDirection as D;
    ctx.set_cursor_icon(match dir {
        D::North | D::South => egui::CursorIcon::ResizeVertical,
        D::East | D::West => egui::CursorIcon::ResizeHorizontal,
        D::NorthWest | D::SouthEast => egui::CursorIcon::ResizeNwSe,
        D::NorthEast | D::SouthWest => egui::CursorIcon::ResizeNeSw,
    });
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
    }
}

/// Whether the window's edges resize it now: not while maximized, over a
/// floating window, or while something is being dragged.
pub fn edge_resize_allowed(maximized: bool, over_window: bool, dragging: bool) -> bool {
    !maximized && !over_window && !dragging
}

/// Whether a press at `press` on the rail may move the window: only from
/// empty rail, not from its controls (`blocked`: their rects) nor the resize
/// band. A slow click on a pill must stay a click.
pub fn may_drag_window(press: Pos2, blocked: &[Rect], at_edge: bool) -> bool {
    !at_edge && !blocked.iter().any(|r| r.contains(press))
}

/// How close to the window's edge a press resizes it.
pub const RESIZE_BAND: f32 = 6.0;

/// The screens' tabs, in order (Ctrl+1 opens the first).
pub const TABS: [(Screen, &str); 7] = [
    (Screen::Matrix, "Matrix"),
    (Screen::Rack, "Rack"),
    (Screen::Devices, "Devices"),
    (Screen::Flow, "Flow"),
    (Screen::Stage, "Stage"),
    (Screen::Pairing, "Pairing"),
    (Screen::Settings, "Settings"),
];

/// The pictogram on a screen's tab.
pub fn tab_icon(screen: Screen) -> Icon {
    match screen {
        Screen::Matrix => Icon::Matrix,
        Screen::Rack => Icon::Rack,
        Screen::Devices => Icon::Devices,
        Screen::Flow => Icon::Flow,
        Screen::Library => Icon::Rack,
        Screen::Stage => Icon::Stage,
        Screen::Pairing => Icon::Pairing,
        Screen::Settings => Icon::Settings,
    }
}

/// The room a pictogram takes on a tab.
const TAB_ICON_W: f32 = 18.0;

/// The gap between two tabs.
fn tab_gap(compact: bool) -> f32 {
    if compact {
        3.0
    } else {
        5.0
    }
}

/// A tab's lettering, and the room round it.
fn tab_type(compact: bool) -> (f32, f32) {
    if compact {
        (11.0, 11.0)
    } else {
        (12.5, 19.0)
    }
}

/// How wide [`segmented`] is without pictograms; `compact` tabs are for a rail
/// with no room to spare.
pub fn tabs_width(ui: &egui::Ui, s: &GearSkin, compact: bool) -> f32 {
    let (size, pad) = tab_type(compact);
    let font = paint::font(ui.ctx(), "label-bold", size);
    let width = |l: &str| ui.painter().layout_no_wrap(l.to_string(), font.clone(), s.ink).size().x + pad;
    TABS.iter().map(|(_, l)| width(l)).sum::<f32>() + tab_gap(compact) * (TABS.len() as f32 - 1.0) + 12.0
}

/// Whether the tabs must be compact for them and the status LED to fit `room`.
pub fn tabs_compact(room: f32, tabs: f32) -> bool {
    tabs + LED > room
}

/// The engine readout's width on the instruments, and with the rate and block alone.
const READOUT_W: f32 = 196.0;
const READOUT_SHORT_W: f32 = 84.0;
/// The status LED with its spacing.
const LED: f32 = 14.0 + 12.0 + 18.0;

/// What of the rail's left end fits beside its right end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RailFit {
    pub emblem: bool,
    /// The name beside the emblem.
    pub wordmark: bool,
    /// Pictograms on the tabs.
    pub icons: bool,
    /// The readout's width; 0 leaves it out.
    pub readout: f32,
    /// The DSP load and the xrun counter.
    pub meters: bool,
    /// The status word beside its LED.
    pub word: bool,
    /// The tabs stand close together: not even the LED fits otherwise.
    pub tight: bool,
}

/// Fits the rail's left end into `room`, given the tabs' width: the tabs and
/// the status LED always show, the rest goes least useful first.
pub fn rail_fit(room: f32, tabs: f32) -> RailFit {
    const WORD: f32 = 96.0;
    let all = RailFit {
        emblem: true,
        wordmark: true,
        icons: true,
        readout: READOUT_W,
        meters: true,
        word: true,
        tight: false,
    };
    let one = RailFit { wordmark: false, ..all };
    let two = RailFit { word: false, ..one };
    let three = RailFit { readout: READOUT_SHORT_W, ..two };
    let four = RailFit { icons: false, ..three };
    let five = RailFit { readout: 0.0, ..four };
    let six = RailFit { emblem: false, ..five };
    // Each part with its spacing, as the rail lays it out.
    let width = |f: &RailFit| {
        tabs + LED
            + if f.emblem { EMBLEM_W + 6.0 } else { 0.0 }
            + if f.wordmark { WORD_W } else { 0.0 }
            + if f.icons { TAB_ICON_W * TABS.len() as f32 } else { 0.0 }
            + instruments_width(f)
            + if f.word { WORD } else { 0.0 }
    };
    let tight = tabs + LED > room;
    let least = RailFit { meters: false, tight, ..six };
    [all, one, two, three, four, five, six].into_iter().find(|f| width(f) <= room).unwrap_or(least)
}

/// The DSP load's trace and figure, and the xrun counter.
const DSP_W: f32 = 130.0;
const XRUN_W: f32 = 46.0;

fn instruments_width(f: &RailFit) -> f32 {
    if !f.meters && f.readout <= 0.0 {
        return 0.0;
    }
    18.0 + f.readout + if f.meters { DSP_W + XRUN_W } else { 0.0 }
}

/// The Tools pill and its menu: a window each, ticked while open. The pip
/// lights while any of them is.
pub fn tools_menu(ui: &mut egui::Ui, s: &GearSkin, tools: Vec<(&mut bool, &str)>, short: bool) {
    let any = tools.iter().any(|(open, _)| **open);
    let pill = rail_latch(ui, s, "Tools", Icon::Tools, any, short);
    egui::Popup::menu(&pill).frame(desk::menu_frame()).show(|ui| {
        desk::unfold(ui, |ui| {
            for (open, label) in tools {
                let icon = match label.trim_end_matches('\u{2026}') {
                    "Soundboard" => Icon::Pads,
                    "Actions" => Icon::Key,
                    "Scripts" => Icon::Tag,
                    "Scriptlets" => Icon::Chip,
                    _ => Icon::Search,
                };
                if desk::item(ui, Some(icon), label, *open).clicked() {
                    *open = !*open;
                }
            }
        })
    });
}

/// A latching key on the rail: its pictogram, its word unless `short`, and a
/// lamp along its foot while it is on.
pub fn rail_latch(ui: &mut egui::Ui, s: &GearSkin, label: &str, icon: Icon, on: bool, short: bool) -> egui::Response {
    let f = paint::font(ui.ctx(), "label-bold", 12.0);
    let word = ui.painter().layout_no_wrap(label.to_string(), f, Color32::PLACEHOLDER);
    let w = if short { 34.0 } else { 36.0 + word.size().x };
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, on, label));
    let resp = if short { resp.on_hover_text(label) } else { resp };
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let p = ui.painter();
    let k = ui.ctx().animate_bool_with_time(resp.id.with("latch"), on, 0.12);
    let touch = paint::touch(ui.ctx(), &resp);
    let (hover, press) = (touch.hover, touch.press.max(0.5 * k));
    let r = r.translate(Vec2::new(0.0, press - hover));
    let lamp = Rect::from_center_size(Pos2::new(r.center().x, r.bottom() - 4.5), Vec2::new(r.width() - 16.0, 2.4));
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        paint::glass_key(&mut b, r, 7.0, s, paint::Touch { hover, press }, None);
        // The lamp warms as the pointer comes on it.
        let k = k.max(0.45 * hover);
        b.glow(lamp, 1.2, 9.0, s.accent, 0.5 * k);
        let glass = Material::plastic(paint::mix(skins::shift(s.p3, -0.4), s.accent, 0.7 * k));
        b.lamp(lamp, 1.2, 0.8, 0.6, glass, s.accent, 0.9 * k, 1.0);
        b.paint(p);
        lit::light(ui.ctx(), lamp.center(), 14.0, s.accent, 0.4 * k + 0.2 * hover, 90.0);
    } else {
        p.rect_filled(r, 7.0, paint::alpha(s.ink, if resp.hovered() { 0.14 } else { 0.08 }));
        p.rect_filled(lamp, 1.0, paint::alpha(s.accent, k));
    }
    let hot = resp.hovered() || resp.has_focus();
    let ink = if enabled { s.text(s.ink, if hot { 1.0 } else { 0.78 + 0.2 * k }) } else { paint::alpha(s.ink, 0.35) };
    let y = r.center().y - 1.5;
    icons::draw(p, Rect::from_center_size(Pos2::new(r.left() + 17.0, y), Vec2::splat(14.0)), icon, ink);
    if !short {
        p.galley(Pos2::new(r.left() + 28.0, y - word.size().y / 2.0), word, ink);
    }
    resp
}

fn one(on: bool) -> f32 {
    if on {
        1.0
    } else {
        0.0
    }
}

/// The screens' tabs: keys in one recessed housing, the current one lit from
/// within, with their pictograms where `fit` has room.
pub fn segmented(
    ui: &mut egui::Ui,
    s: &GearSkin,
    motion: &mut Motion,
    screen: &mut Screen,
    compact: bool,
    fit: &RailFit,
) {
    let key_h = if compact { 24.0 } else { 28.0 };
    let (size, pad) = tab_type(compact);
    let icon_w = if fit.icons { TAB_ICON_W } else { 0.0 };
    let total = tabs_width(ui, s, compact) + icon_w * TABS.len() as f32;
    let (r, _) = ui.allocate_exact_size(Vec2::new(total, key_h + 10.0), Sense::hover());
    let font = paint::font(ui.ctx(), "label-bold", size);
    let lit = lit::on(ui.ctx());
    let mut b = Batch::new();
    if lit {
        b.recess(r, 11.0, 4.0, Material { rough: 0.6, ..Material::coat(skins::shift(s.bed, -0.12)) });
    } else {
        paint::recess(ui.painter(), r, s, 11);
    }
    let mut x = r.left() + 6.0;
    let mut faces = Vec::new();
    for (which, label) in TABS {
        let word = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::PLACEHOLDER);
        let k = Rect::from_min_size(
            Pos2::new(x, r.center().y - key_h / 2.0),
            Vec2::new(word.size().x + pad + icon_w, key_h),
        );
        x = k.right() + tab_gap(compact);
        let on = *screen == which;
        let resp = ui.interact(k, Id::new(("tab", label)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, on, label));
        if resp.clicked() {
            *screen = which;
        }
        let press = motion.spring(resp.id.with("press"), one(resp.is_pointer_button_down_on()), POP);
        let hover = motion.spring(resp.id.with("hover"), one(resp.hovered() || resp.has_focus()), SETTLE);
        let glow = motion.spring(resp.id.with("glow"), one(on), SETTLE).clamp(0.0, 1.0);
        let k = k.translate(Vec2::new(0.0, 1.5 * press - 1.2 * hover));
        if lit {
            b.shadow(k, 7.0, 5.0, Vec2::new(1.5, 3.0) * (1.0 - 0.7 * press), 0.7);
            let up = 3.0 * (1.0 - 0.7 * press);
            if glow > 0.02 {
                b.glow(k, 7.0, 12.0, s.accent, 0.30 * glow);
                let face = paint::mix(s.p2, paint::mix(s.accent, Color32::BLACK, 0.10), glow);
                b.lamp(k, 7.0, 4.0, up, Material::plastic(face), s.accent, 0.30 * glow, 1.0);
                b.pane(k, 7.0, s.accent, 0.10 * glow, s.accent, 0.6 * glow, hover);
                lit::light(ui.ctx(), k.center(), 28.0, s.accent, 0.55 * glow, 150.0);
            } else {
                // Under the pointer it is lit from below, and lights its neighbours.
                b.glow(k, 7.0, 10.0, s.accent, 0.34 * hover);
                let face = paint::mix(paint::mix(s.p1, s.p2, 0.6), s.accent, 0.10 * hover);
                b.pane(k, 7.0, face, 0.96, s.accent, 0.95 * hover, hover);
                lit::light(ui.ctx(), k.center_bottom(), 18.0, s.accent, 0.45 * hover, 120.0);
            }
            // A light runs over the key that has just been chosen.
            let t = if on { motion.tween_from(resp.id.with("glint"), 0.0, 1.0, Curve::Linear, 0.5) } else { 1.0 };
            if t < 1.0 {
                let at = Pos2::new(k.left() + k.width() * (1.4 * t - 0.2), k.center().y);
                lit::light(ui.ctx(), at, 16.0, Color32::WHITE, 1.8 * (std::f32::consts::PI * t).sin(), 90.0);
            }
        } else {
            let face = paint::mix(paint::mix(s.p1, s.p2, 0.5), s.accent, glow);
            ui.painter().rect_filled(k.shrink(0.5), 7.0, face);
        }
        faces.push((k, which, word, on, glow, resp.hovered() || resp.has_focus()));
    }
    b.paint(ui.painter());
    for (k, which, word, on, glow, hot) in faces {
        let rest = s.text(s.ink, if hot { 1.0 } else { 0.80 });
        let ink = if on || glow > 0.5 { s.on_accent() } else { rest };
        let mut left = k.left() + pad / 2.0;
        let y = k.center().y;
        if fit.icons {
            let at = Rect::from_center_size(Pos2::new(left + 5.5, y), Vec2::splat(13.0));
            icons::draw(ui.painter(), at, tab_icon(which), ink);
            left += icon_w;
        }
        ui.painter().galley(Pos2::new(left, y - word.size().y / 2.0), word, ink);
    }
}

/// Undo and Redo, right to left at the end of the scene rail; each says what
/// it would do. Returns `Some(true)` for undo, `Some(false)` for redo.
pub fn history(ui: &mut egui::Ui, s: &GearSkin, undo: Option<&str>, redo: Option<&str>) -> Option<bool> {
    let mut clicked = None;
    for (word, what, keys, is_undo) in [("Redo", redo, "Ctrl+Y", false), ("Undo", undo, "Ctrl+Z", true)] {
        let pill = ui.add_enabled_ui(what.is_some(), |ui| paint::pill(ui, word, s)).inner;
        let pill = match what {
            Some(what) => pill.on_hover_text(format!("{word} {what} ({keys})")),
            None => pill.on_disabled_hover_text(format!("Nothing to {}", word.to_lowercase())),
        };
        if pill.clicked() && what.is_some() {
            clicked = Some(is_undo);
        }
    }
    clicked
}

/// The engine's status in a word, beside its light.
fn status_word(ui: &mut egui::Ui, s: &GearSkin, badge: &str) {
    let text_w =
        ui.painter().layout_no_wrap(badge.to_string(), paint::font(ui.ctx(), "label-bold", 11.0), s.ink).size().x + 4.0;
    let (tr, _) = ui.allocate_exact_size(Vec2::new(text_w.max(30.0), 18.0), Sense::hover());
    paint::etched_text(
        ui.painter(),
        tr.left_center(),
        Align2::LEFT_CENTER,
        badge,
        s,
        s.ground_ink,
        11.0,
        true,
        0.06,
        0.85,
    );
}

/// The engine cluster: a status LED with its word, and behind one glass the
/// readout, the DSP load and the xrun counter.
#[allow(clippy::too_many_arguments)]
pub fn engine_cluster(
    ui: &mut egui::Ui,
    s: &GearSkin,
    motion: &mut Motion,
    badge: &str,
    status: Option<&EngineStatus>,
    xrun_flash: bool,
    dsp_warn: Option<Color32>,
    fit: RailFit,
) {
    let light = light_for(badge);
    let (colour, on) = match light {
        Light::Live => (GREEN, true),
        Light::Connecting => (AMBER, motion.blink(1.0)),
        Light::NotResponding => (RED, motion.blink(2.0)),
    };
    let glow = motion.phosphor(Id::new("rail-led"), if on { 1.0 } else { 0.0 }, PHOSPHOR_TAU);
    let (led_r, led) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
    paint::led_glow(ui.painter(), led_r.center(), s, colour, glow);
    led.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, badge));
    // What does not fit is still there to read, over the light.
    let led = match status {
        Some(st) if !fit.meters || !fit.word || fit.readout < READOUT_W => led.on_hover_text(format!(
            "{badge} \u{b7} {}\nDSP {:.0}% \u{b7} Xruns {}",
            readout(st),
            st.dsp_load * 100.0,
            st.xruns
        )),
        _ => led,
    };
    drop(led);
    if fit.word {
        status_word(ui, s, badge);
    }
    let Some(st) = status else { return };
    let w = instruments_width(&fit);
    if w <= 0.0 {
        return;
    }
    ui.add_space(4.0);
    // One glass over them all: the clock, the load's trace, the xruns.
    let (glass, _) = ui.allocate_exact_size(Vec2::new(w - 4.0, 30.0), Sense::hover());
    paint::oled_well(ui.painter(), glass, s);
    let p = ui.painter().with_clip_rect(glass.shrink(2.0).intersect(ui.clip_rect()));
    let mut x = glass.left() + 9.0;
    let rule = |x: f32| {
        let ink = paint::alpha(s.oled, 0.22);
        p.line_segment([Pos2::new(x, glass.top() + 7.0), Pos2::new(x, glass.bottom() - 7.0)], (1.0, ink));
    };
    if fit.readout > 0.0 {
        let text = readout(st);
        // Narrow, it says the rate and the block and leaves the clock out.
        let text =
            if fit.readout < READOUT_W { text.rsplit_once(" \u{b7} ").map_or(&*text, |(a, _)| a) } else { &text };
        paint::oled_text(&p, Pos2::new(x, glass.center().y), text, 19.0, s.oled);
        x += fit.readout;
    }
    if !fit.meters {
        return;
    }
    if fit.readout > 0.0 {
        rule(x - 7.0);
    }
    // DSP: what it took lately, and now.
    let load = st.dsp_load.clamp(0.0, 1.0);
    // The figure rolls to what it is now.
    let rolled = motion.spring(Id::new("rail-dsp-roll"), (load * 100.0).round(), SETTLE);
    let label = format!("DSP {:.0}%", st.dsp_load * 100.0);
    let dr = Rect::from_min_size(Pos2::new(x, glass.top()), Vec2::new(DSP_W - 10.0, glass.height()));
    let dsp = ui.interact(dr, Id::new("rail-dsp-load"), Sense::hover());
    dsp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &label));
    dsp.on_hover_text(&label);
    let quiet = paint::alpha(s.oled, 0.6);
    paint::oled_text(&p, Pos2::new(x, glass.center().y), "DSP", 17.0, quiet);
    x += 26.0;
    let trace = trace(ui.ctx(), st.blocks, load);
    let warn = |v: f32| match dsp_warn {
        Some(c) if v >= load * 0.98 => c,
        _ if v > 0.85 => RED,
        _ if v > 0.6 => AMBER,
        _ => GREEN,
    };
    let area = Rect::from_min_size(Pos2::new(x, glass.top() + 7.0), Vec2::new(56.0, 16.0));
    let mut mesh = egui::epaint::Mesh::default();
    let step = area.width() / TRACE as f32;
    for i in 0..TRACE {
        let v = (i + trace.len()).checked_sub(TRACE).and_then(|k| trace.get(k)).copied().unwrap_or(0.0);
        let at = area.left() + i as f32 * step;
        let bar =
            |h: f32| Rect::from_min_max(Pos2::new(at, area.bottom() - h), Pos2::new(at + step * 0.66, area.bottom()));
        mesh.add_colored_rect(bar(area.height()), paint::alpha(s.oled, 0.07));
        let c = paint::alpha(warn(v), 0.45 + 0.55 * i as f32 / TRACE as f32);
        mesh.add_colored_rect(bar((area.height() * v).max(1.0)), c);
    }
    p.add(egui::Shape::mesh(mesh));
    let said = format!("{rolled:.0}%");
    paint::oled_text(&p, Pos2::new(area.right() + 5.0, glass.center().y), &said, 17.0, dsp_warn.unwrap_or(s.oled));
    x += DSP_W - 26.0;
    rule(x - 9.0);
    let xr = Rect::from_min_size(Pos2::new(x - 4.0, glass.top()), Vec2::new(XRUN_W, glass.height()));
    let label = format!("Xruns {}", st.xruns);
    let hit = ui.interact(xr, Id::new("rail-xruns"), Sense::hover());
    hit.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &label));
    hit.on_hover_text(&label);
    let flash = xrun_flash && motion.blink(4.0);
    let ink = if flash { RED } else { paint::alpha(s.oled, if st.xruns > 0 { 0.9 } else { 0.55 }) };
    paint::oled_text(&p, Pos2::new(x - 2.0, glass.center().y), &format!("XR {}", st.xruns), 17.0, ink);
    if flash {
        lit::light(ui.ctx(), xr.center(), 20.0, RED, 0.8, 160.0);
    }
}

/// How many readings of the DSP load the rail shows.
const TRACE: usize = 14;

/// The last loads, `load` added when the engine has run since (`blocks`).
fn trace(ctx: &egui::Context, blocks: u64, load: f32) -> std::sync::Arc<Vec<f32>> {
    let id = Id::new("rail-dsp-trace");
    let (at, mut seen) = ctx.data(|d| d.get_temp::<(u64, std::sync::Arc<Vec<f32>>)>(id)).unwrap_or_default();
    if at != blocks || seen.is_empty() {
        let all = std::sync::Arc::make_mut(&mut seen);
        all.push(load);
        if all.len() > TRACE {
            all.remove(0);
        }
        ctx.data_mut(|d| d.insert_temp(id, (blocks, seen.clone())));
    }
    seen
}

/// Toasts at the bottom right: info notes slide in and fade, errors stay
/// with a dismiss button; engine notices toast once. Returns a dismissed id.
pub fn toasts(
    ctx: &egui::Context,
    s: &GearSkin,
    motion: &mut Motion,
    notes: &[&Note],
    notices: &[String],
    notices_seen: &mut HashMap<String, Instant>,
    now: Instant,
) -> Option<u64> {
    let mut dismiss = None;
    for n in notices {
        notices_seen.entry(n.clone()).or_insert(now);
    }
    notices_seen.retain(|n, _| notices.contains(n));
    let fresh: Vec<(String, Instant)> = notices_seen
        .iter()
        .filter(|(_, at)| now.saturating_duration_since(**at) < INFO_FOR)
        .map(|(n, at)| (n.clone(), *at))
        .collect();
    if notes.is_empty() && fresh.is_empty() {
        return None;
    }
    egui::Area::new(Id::new("notifications"))
        .anchor(Align2::RIGHT_BOTTOM, [-16.0, -(SCENE_RAIL_H + 12.0)])
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let mut rows: Vec<(Id, String, bool, Option<u64>, Instant)> = Vec::new();
            for (n, at) in &fresh {
                rows.push((Id::new(("notice", n)), n.clone(), false, None, *at));
            }
            for note in notes.iter().rev() {
                let text =
                    if note.count > 1 { format!("{} (\u{d7}{})", note.text, note.count) } else { note.text.clone() };
                rows.push((Id::new(("note", note.id)), text, note.error, note.error.then_some(note.id), note.at));
            }
            for (id, text, error, dismissable, at) in rows {
                let age = now.saturating_duration_since(at).as_secs_f32();
                let enter = motion.tween_from(id.with("in"), 0.0, 1.0, Curve::Enter, 0.18);
                let leaving = if error { 0.0 } else { ((age - (INFO_FOR.as_secs_f32() - 0.2)) / 0.2).clamp(0.0, 1.0) };
                let alpha = enter * (1.0 - Curve::Exit.at(leaving));
                if !error && age > INFO_FOR.as_secs_f32() - 0.3 && leaving < 1.0 {
                    motion.wake(); // frames for the fade-out
                }
                ui.set_opacity(alpha);
                let width = 340.0;
                let (r, _) = ui.allocate_exact_size(Vec2::new(width, 46.0), Sense::hover());
                let r = r.translate(Vec2::new(28.0 * (1.0 - enter), 0.0));
                let p = ui.painter_at(r.expand(48.0));
                paint::floating(&p, r, s, 11);
                // A lamp down its side, and its pictogram in the same light.
                let c = if error { RED } else { AMBER };
                let bar = Rect::from_min_size(r.min + Vec2::new(9.0, 10.0), Vec2::new(4.0, r.height() - 20.0));
                let mut b = Batch::new();
                b.recess(bar.expand(1.5), 3.5, 2.0, Material::coat(Color32::from_gray(18)));
                b.glow(bar, 2.0, 14.0, c, 0.5 * alpha);
                b.lamp(bar, 2.0, 1.4, 1.4, Material::plastic(c), c, 0.9, 1.0);
                b.paint(&p);
                if !lit::on(ui.ctx()) {
                    p.rect_filled(bar, 2.0, c);
                }
                lit::light(ui.ctx(), bar.center(), 24.0, c, 0.6 * alpha, 200.0);
                let icon = if error { Icon::Warning } else { Icon::Info };
                let ink = if s.light() { paint::mix(c, Color32::BLACK, 0.45) } else { c };
                let at = Rect::from_center_size(Pos2::new(r.left() + 28.0, r.center().y), Vec2::splat(16.0));
                icons::draw(&p, at, icon, ink);
                let text_w = r.width() - 54.0 - if dismissable.is_some() { 30.0 } else { 0.0 };
                let lr = Rect::from_min_size(r.min + Vec2::new(44.0, 0.0), Vec2::new(text_w, r.height()));
                let label = ui.allocate_rect(lr, Sense::hover());
                label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
                paint::truncated(
                    &p,
                    lr.left_center(),
                    Align2::LEFT_CENTER,
                    &text,
                    paint::font(ui.ctx(), "label", 12.5),
                    s.ink,
                    lr.width(),
                );
                if let Some(nid) = dismissable {
                    let x = Rect::from_center_size(Pos2::new(r.right() - 18.0, r.center().y), Vec2::splat(20.0));
                    let b = ui.interact(x, id.with("dismiss"), Sense::click());
                    b.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Dismiss"));
                    paint::etched_text(
                        &p,
                        x.center(),
                        Align2::CENTER_CENTER,
                        "\u{2715}",
                        s,
                        s.ink,
                        12.0,
                        true,
                        0.0,
                        if b.hovered() { 1.0 } else { 0.6 },
                    );
                    if b.clicked() {
                        dismiss = Some(nid);
                    }
                }
            }
        });
    dismiss
}

/// The powered-off desk: shown in place of a screen while no engine runs.
/// Returns true when "Start engine" is pressed. Nothing on it moves until the
/// engine is being started (`ready` is false).
pub fn powered_off(ui: &mut egui::Ui, s: &GearSkin, motion: &mut Motion, ready: bool, reason: &str) -> bool {
    let r = ui.max_rect();
    paint::ground(ui.painter(), r, s);
    if !s.light() {
        paint::vignette(ui.painter(), r, 0.45);
    }
    // Everything hangs from one plate, as big as the window has room for.
    let u = (r.height() / 520.0).min(r.width() / 760.0).clamp(0.6, 1.5);
    let plate = Rect::from_center_size(r.center(), Vec2::new(500.0, 372.0) * u);
    let p = ui.painter().clone();
    paint::panel_lifted(&p, plate, s, None, 0.6, (22.0 * u) as u8);
    let waking = if ready { 0.0 } else { 0.35 + 0.65 * motion.pulse(1.2) };
    let glow = motion.phosphor(Id::new("off-emblem"), waking, 0.25);
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        for (k, c) in
            [plate.left_top(), plate.right_top(), plate.left_bottom(), plate.right_bottom()].into_iter().enumerate()
        {
            b.screw(c + (plate.center() - c).normalized() * 24.0 * u, 5.0 * u, 0.4 + 1.1 * k as f32);
        }
        b.paint(&p);
    }
    let c = Pos2::new(plate.center().x, plate.top() + 112.0 * u);
    emblem(&p, c, 74.0 * u, s, 0.55 + glow);
    let glass = Rect::from_center_size(Pos2::new(c.x, plate.top() + 224.0 * u), Vec2::new(340.0, 44.0) * u);
    paint::oled_well(&p, glass, s);
    let ink = paint::alpha(s.oled, 0.62 + 0.38 * glow);
    let font = paint::font(ui.ctx(), "oled", (25.0 * u).round());
    let text = if ready { reason.to_uppercase() } else { "STARTING THE ENGINE".to_string() };
    let galley = p.layout_no_wrap(text, font, ink);
    let at = (glass.center() - galley.size() / 2.0).round();
    for d in [Vec2::new(-1.0, 0.0), Vec2::new(1.0, 0.0)] {
        p.galley_with_override_text_color(at + d, galley.clone(), paint::alpha(ink, 0.25));
    }
    p.galley(at, galley, ink);
    let label = ui.interact(glass, Id::new("off-reason"), Sense::hover());
    label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, reason));
    // The power key.
    let key = Rect::from_center_size(Pos2::new(c.x, plate.top() + 304.0 * u), Vec2::new(212.0, 52.0) * u);
    let resp = ui.interact(key, Id::new("off-start"), if ready { Sense::click() } else { Sense::hover() });
    let enabled = ready && ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, "Start engine"));
    let hover = motion.spring(resp.id.with("hover"), if resp.hovered() && ready { 1.0 } else { 0.0 }, SETTLE);
    let press = motion.spring(resp.id.with("press"), if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 }, SETTLE);
    let k = if ready { 0.45 + 0.55 * hover } else { 0.12 };
    let key = key.translate(Vec2::new(0.0, 2.0 * press));
    let radius = key.height() / 2.0;
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.recess(key.expand(5.0 * u), radius + 5.0 * u, 5.0 * u, Material::coat(skins::shift(s.p3, -0.5)));
        b.glow(key, radius, 26.0 * u, s.accent, 0.40 * k);
        b.shadow(key, radius, 10.0 * u, Vec2::new(2.0, 5.0) * u * (1.0 - 0.6 * press), 0.8);
        let face = Material::plastic(paint::mix(s.p2, s.accent, if ready { 0.9 } else { 0.25 }));
        b.lamp(key, radius, 8.0 * u, 6.0 * u, face, s.accent, 0.30 * k, 1.0);
        b.paint(&p);
        lit::light(ui.ctx(), key.center_bottom(), 130.0, s.accent, 0.3 * k, 340.0 * u);
    } else {
        p.rect_filled(key, radius, paint::mix(s.p2, s.accent, if ready { 0.9 } else { 0.25 }));
    }
    let ink = if ready { s.on_accent() } else { s.text(s.ink, 0.6) };
    if resp.has_focus() {
        p.rect_stroke(key.shrink(3.0), radius, egui::Stroke::new(1.5, ink), egui::StrokeKind::Inside);
    }
    let word = p.layout_no_wrap("Start engine".into(), paint::font(ui.ctx(), "label-bold", 17.0 * u), ink);
    let all = word.size().x + 30.0 * u;
    let left = key.center().x - all / 2.0;
    let mark = Rect::from_center_size(Pos2::new(left + 10.0 * u, key.center().y), Vec2::splat(19.0 * u));
    icons::draw(&p, mark, Icon::Power, ink);
    p.galley(Pos2::new(left + 30.0 * u, key.center().y - word.size().y / 2.0), word, ink);
    resp.clicked() && ready
}

/// How long the desk takes to come up once its engine answers.
pub const POWER_UP: f32 = 1.05;

/// The desk coming up, `t` (0..1) of the way, over `r`: the emblem flares, a
/// line of light opens across the dark and the screen is there behind it.
pub fn power_up(ctx: &egui::Context, r: Rect, s: &GearSkin, t: f32) {
    if t >= 1.0 {
        return;
    }
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("power-up"));
    let p = ctx.layer_painter(layer).with_clip_rect(r);
    let part = |from: f32, to: f32| ((t - from) / (to - from)).clamp(0.0, 1.0);
    let line = Curve::Enter.at(part(0.10, 0.42));
    let open = Curve::Exit.at(part(0.34, 0.86));
    let c = r.center();
    let half = r.height() * 0.5 * open;
    let dark = Color32::from_rgb(5, 6, 9);
    p.rect_filled(Rect::from_min_max(r.min, Pos2::new(r.right(), c.y - half)), 0.0, dark);
    p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), c.y + half), r.max), 0.0, dark);
    let glow = s.accent;
    let fade = 1.0 - part(0.72, 0.95);
    if line > 0.0 && fade > 0.0 {
        let w = r.width() * 0.5 * line;
        for y in [c.y - half, c.y + half] {
            for (h, k) in [(30.0, 0.16), (9.0, 0.35), (2.0, 1.0)] {
                // A lozenge of light: full at the middle, nothing at its edges.
                let mut m = egui::epaint::Mesh::default();
                m.colored_vertex(Pos2::new(c.x, y), paint::alpha(glow, k * fade * s.glow));
                for q in [Vec2::new(-w, 0.0), Vec2::new(0.0, -h), Vec2::new(w, 0.0), Vec2::new(0.0, h)] {
                    m.colored_vertex(Pos2::new(c.x, y) + q, Color32::TRANSPARENT);
                }
                for i in 0..4 {
                    m.add_triangle(0, 1 + i, 1 + (i + 1) % 4);
                }
                p.add(egui::Shape::mesh(m));
            }
        }
    }
    let there = 1.0 - part(0.26, 0.46);
    if there > 0.0 {
        let mut p = p.clone();
        p.set_opacity(there);
        let size = (r.height() * 0.13).clamp(34.0, 90.0) * (1.0 + 0.25 * part(0.0, 0.46));
        emblem(&p, c, size, s, 0.4 + 1.6 * s.glow * part(0.0, 0.24));
    }
    // It floods what comes into view.
    let flood = open * (1.0 - part(0.80, 1.0));
    lit::light(ctx, c, 180.0, glow, 1.5 * flood, r.width() * 0.9);
}

/// A light passing over `r` when the screen changes, `t` (0..1) of the way.
pub fn sweep(ctx: &egui::Context, r: Rect, s: &GearSkin, t: f32) {
    if t >= 1.0 {
        return;
    }
    let k = (std::f32::consts::PI * t).sin();
    let at = Pos2::new(r.left() + r.width() * (1.3 * t - 0.15), r.top() + r.height() * 0.35);
    lit::light(ctx, at, 90.0, s.accent, 1.1 * k, r.height().max(300.0) * 0.9);
}

/// The screen-reveal: `ENTER` from a ground-coloured veil.
pub fn reveal(motion: &mut Motion, id: Id) -> f32 {
    motion.tween_from(id, 0.0, 1.0, Curve::Enter, ENTER * 0.7)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_gives_up_the_least_useful_part_first() {
        let tabs = 360.0;
        assert_eq!(rail_fit(2000.0, tabs).readout, READOUT_W);
        assert!(rail_fit(2000.0, tabs).wordmark);
        // From wide to narrow nothing that went comes back.
        let shown =
            |f: RailFit| [f.wordmark, f.readout == READOUT_W, f.word, f.readout > 0.0, f.meters, f.icons, f.emblem];
        let mut last = shown(rail_fit(2000.0, tabs));
        for room in (300..2000).rev() {
            let now = shown(rail_fit(room as f32, tabs));
            assert!(now.iter().zip(last).all(|(n, l)| !n || l), "{room}: {last:?} then {now:?}");
            last = now;
        }
        assert_eq!(last, [false; 7], "only the tabs and the light are left");
    }

    #[test]
    fn the_window_drags_only_from_empty_rail() {
        let pills = Rect::from_min_max(Pos2::new(800.0, 6.0), Pos2::new(1000.0, 40.0));
        let tabs = Rect::from_min_max(Pos2::new(140.0, 6.0), Pos2::new(340.0, 40.0));
        assert!(may_drag_window(Pos2::new(500.0, 20.0), &[pills, tabs], false), "empty rail");
        assert!(!may_drag_window(Pos2::new(900.0, 20.0), &[pills, tabs], false), "a long press on a pill");
        assert!(!may_drag_window(Pos2::new(200.0, 20.0), &[pills, tabs], false), "on the tabs");
        assert!(!may_drag_window(Pos2::new(500.0, 2.0), &[pills, tabs], true), "on the resize band");
    }

    #[test]
    fn edge_resizing_is_only_for_the_apps_own_background() {
        assert!(edge_resize_allowed(false, false, false));
        assert!(!edge_resize_allowed(true, false, false), "maximized");
        assert!(!edge_resize_allowed(false, true, false), "over a floating window (Scripts, a dialog)");
        assert!(!edge_resize_allowed(false, false, true), "while something is being dragged");
    }

    #[test]
    fn the_window_edges_and_corners_resize_it() {
        use egui::ResizeDirection as D;
        let w = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        assert_eq!(resize_dir(w, Pos2::new(500.0, 2.0), 6.0), Some(D::North));
        assert_eq!(resize_dir(w, Pos2::new(500.0, 698.0), 6.0), Some(D::South));
        assert_eq!(resize_dir(w, Pos2::new(1.0, 300.0), 6.0), Some(D::West));
        assert_eq!(resize_dir(w, Pos2::new(997.0, 300.0), 6.0), Some(D::East));
        assert_eq!(resize_dir(w, Pos2::new(2.0, 2.0), 6.0), Some(D::NorthWest));
        assert_eq!(resize_dir(w, Pos2::new(998.0, 699.0), 6.0), Some(D::SouthEast));
        assert_eq!(resize_dir(w, Pos2::new(998.0, 1.0), 6.0), Some(D::NorthEast));
        assert_eq!(resize_dir(w, Pos2::new(1.0, 699.0), 6.0), Some(D::SouthWest));
        assert_eq!(resize_dir(w, Pos2::new(500.0, 300.0), 6.0), None, "inside");
        assert_eq!(resize_dir(w, Pos2::new(-5.0, 300.0), 6.0), None, "outside");
    }

    #[test]
    fn the_readout_is_short_and_loud() {
        let st = EngineStatus {
            master: "asio:GoXLR ASIO Driver".into(),
            sample_rate: 48_000.0,
            block: 256,
            blocks: 0,
            dsp_load: 0.0,
            xruns: 0,
        };
        assert_eq!(readout(&st), "48K \u{b7} 256 \u{b7} GOXLR");
        let internal = EngineStatus { master: "internal".into(), sample_rate: 44_100.0, ..st };
        assert_eq!(readout(&internal), "44.1K \u{b7} 256 \u{b7} INT CLOCK");
    }

    #[test]
    fn the_light_follows_the_badge() {
        assert_eq!(light_for("Live"), Light::Live);
        assert_eq!(light_for("Not responding"), Light::NotResponding);
        assert_eq!(light_for("Reconnecting (3 s)"), Light::Connecting);
        assert_eq!(light_for("Connecting\u{2026}"), Light::Connecting);
    }

    #[test]
    fn the_dsp_trace_takes_a_reading_only_when_the_engine_has_run() {
        let ctx = egui::Context::default();
        assert_eq!(*trace(&ctx, 1, 0.2), vec![0.2]);
        assert_eq!(*trace(&ctx, 1, 0.9), vec![0.2], "the same status again");
        for b in 2..40 {
            trace(&ctx, b, 0.5);
        }
        assert_eq!(trace(&ctx, 39, 0.5).len(), TRACE);
    }
}
