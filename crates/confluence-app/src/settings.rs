//! The Settings screen (spec: round 3 §5): every choice shown as what it
//! does. Finish tiles painted in each finish, meters in each style (they play
//! while the pointer is on them), and gear switches for the rest.

use eframe::egui::{self, Align, Align2, Color32, Id, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::gear::icons::{self, Icon};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::Motion;
use crate::gear::oled_meter::{self, Chan, Geom, Group, MeterLook, MeterStyle};
use crate::gear::paint;
use crate::gear::skins::{Finish, GearSkin};
use crate::hotkeys;
use crate::prefs::ViewPrefs;
use confluence_api::{Command, EngineSettings, Response, TailState, ENGINE_BLOCKS, ENGINE_RATES, MAX_TAIL_MS};

/// Where the chosen finish is stored (eframe storage).
pub const FINISH_KEY: &str = "skin_finish";
/// Where "Reduce motion" is stored.
pub const REDUCE_MOTION_KEY: &str = "reduce_motion";

/// The screen's sections, in order.
const SECTIONS: [&str; 9] =
    ["Appearance", "Meters", "Names", "Motion", "Devices", "Plugins", "Hotkeys", "Engine", "Advanced"];
/// The section list's width.
const NAV_W: f32 = 180.0;
/// The section list as pictograms only, on a narrow window.
const NAV_NARROW: f32 = 48.0;

/// The pictogram of a section, or of a pane by its title.
fn icon_of(title: &str) -> Icon {
    match title.to_ascii_lowercase().as_str() {
        "appearance" | "finish" => Icon::Palette,
        "lighting" => Icon::Light,
        "meters" => Icon::Meter,
        "names" => Icon::Tag,
        "motion" => Icon::Motion,
        "devices" => Icon::Devices,
        "matrix" => Icon::Matrix,
        "hotkeys" | "tray and hotkeys" => Icon::Key,
        "engine" => Icon::Chip,
        _ => Icon::Tools,
    }
}
/// Panes sit side by side from this content width.
const TWO_COLUMNS: f32 = 1100.0;
const PANE_PAD: f32 = 16.0;
/// The Names pane's height (two switches and a preview).
const NAMES_H: f32 = 222.0;

/// The engine's start-up settings as last heard.
#[derive(Default)]
pub struct EngineView {
    /// They were asked for on this connection.
    pub asked: bool,
    /// (kept for the next start, running now)
    pub settings: Option<(EngineSettings, EngineSettings)>,
}

impl EngineView {
    pub fn reply(&mut self, response: Response) {
        if let Response::EngineSettings { saved, running } = response {
            self.settings = Some((saved, running));
        }
    }
}

/// `n` tiles across `room`: how many per row, and how wide each is (at most
/// `max`; more rows rather than narrower than `min`).
fn tiles_across(room: f32, n: usize, min: f32, max: f32) -> (usize, f32) {
    let per_row = (((room + TILE_GAP) / (min + TILE_GAP)) as usize).clamp(1, n.max(1));
    (per_row, ((room + TILE_GAP) / per_row as f32 - TILE_GAP).min(max))
}
const TILE_GAP: f32 = 14.0;

/// Tile `i`'s rect in a pane, `per_row` tiles of `size` a row.
fn tile_rect(pane: Rect, i: usize, per_row: usize, size: Vec2) -> Rect {
    let at = Vec2::new((i % per_row) as f32 * (size.x + TILE_GAP), (i / per_row) as f32 * (size.y + TILE_GAP));
    Rect::from_min_size(pane.min + Vec2::new(PANE_PAD, 52.0) + at, size)
}

fn section_id() -> Id {
    Id::new("settings-section")
}

/// Draws the Settings screen in `ui`; returns the edits it asks for. `engine`
/// is `None` while there is no engine to ask; `master` is its running clock.
#[allow(clippy::too_many_arguments)]
pub fn screen(
    ui: &mut egui::Ui,
    skin: &GearSkin,
    finish: &mut Finish,
    reduce: &mut bool,
    prefs: &mut ViewPrefs,
    motion: &mut Motion,
    tail: TailState,
    engine: Option<&EngineView>,
    master: &str,
    hotkeys: &mut hotkeys::Editor,
    around: &hotkeys::Around,
) -> Vec<Edit> {
    let mut edits = Vec::new();
    let area = ui.max_rect();
    paint::ground(ui.painter(), area, skin);
    let (current, mut scroll_to) = ui.ctx().data(|d| d.get_temp::<(usize, bool)>(section_id())).unwrap_or((0, false));
    // The section list.
    let narrow = area.width() < 860.0;
    let nav_w = if narrow { NAV_NARROW } else { NAV_W };
    let nav = Rect::from_min_size(area.min + Vec2::new(16.0, 18.0), Vec2::new(nav_w, area.height() - 36.0));
    let step = ((nav.height() - 12.0) / SECTIONS.len() as f32).min(42.0);
    let housing = Rect::from_min_size(nav.min, Vec2::new(nav_w, step * SECTIONS.len() as f32 + 12.0));
    paint::recess(ui.painter(), housing, skin, 12);
    for (i, name) in SECTIONS.iter().enumerate() {
        let at = housing.min + Vec2::new(6.0, 6.0 + i as f32 * step);
        let r = Rect::from_min_size(at, Vec2::new(nav_w - 12.0, step - 4.0));
        let resp = ui.interact(r, Id::new(("settings-nav", i)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, i == current, format!("{name} section")));
        let p = ui.painter();
        let on = i == current;
        let hover = if on { 0.0 } else { paint::touch(ui.ctx(), &resp).hover };
        let r = r.translate(Vec2::new(2.0 * hover, 0.0));
        if lit::on(ui.ctx()) {
            let mut b = Batch::new();
            if on {
                let bar = Rect::from_min_size(r.min + Vec2::new(6.0, 8.0), Vec2::new(3.0, r.height() - 16.0));
                b.shadow(r, 8.0, 5.0, Vec2::new(1.0, 3.0), 0.7);
                b.pane(r, 8.0, paint::mix(skin.p2, skin.accent, 0.12), 0.95, skin.accent, 0.32, 0.0);
                b.glow(bar, 1.5, 12.0, skin.accent, 0.6);
                b.lamp(bar, 1.5, 1.0, 1.0, Material::plastic(skin.accent), skin.accent, 0.9, 1.0);
                lit::light(ui.ctx(), bar.center(), 40.0, skin.accent, 0.15, 120.0);
            } else if hover > 0.01 {
                b.fade(hover);
                b.glow(r, 8.0, 9.0, skin.accent, 0.28);
                b.pane(r, 8.0, skin.p2, 0.9, skin.accent, 0.8 * hover, hover);
                lit::light(ui.ctx(), r.left_center(), 16.0, skin.accent, 0.35 * hover, 120.0);
            }
            b.paint(p);
        } else if on || resp.hovered() {
            p.rect_filled(r, 9.0, paint::alpha(skin.ground_ink, if on { 0.10 } else { 0.05 }));
        }
        let base = if on { skin.ink } else { skin.ground_ink };
        let ink = skin.text(base, if on || resp.hovered() { 1.0 } else { 0.75 });
        let icon_x = if narrow { r.center().x + 2.0 } else { r.left() + 24.0 };
        icons::draw(p, Rect::from_center_size(Pos2::new(icon_x, r.center().y), Vec2::splat(15.0)), icon_of(name), ink);
        if !narrow {
            let at = r.left_center() + Vec2::new(42.0, 0.0);
            p.text(at, Align2::LEFT_CENTER, *name, paint::font(ui.ctx(), "label-bold", 13.0), ink);
        }
        let resp = if narrow { resp.on_hover_text(*name) } else { resp };
        if resp.clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(section_id(), (i, true)));
            scroll_to = false;
        }
    }
    // The panes.
    let content = Rect::from_min_max(Pos2::new(nav.right() + 20.0, area.top()), area.max);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(content));
    egui::ScrollArea::vertical().id_salt("settings-scroll").auto_shrink([false, false]).show(&mut child, |ui| {
        let width = (ui.available_width() - 20.0).min(1240.0);
        // The panes glide up into place one after the other.
        ui.add_space(18.0 + 40.0 * (1.0 - motion.arrival(0)));
        let section = |ui: &mut egui::Ui, index: usize, r: Rect| {
            if scroll_to && index == current {
                ui.scroll_to_rect(r, Some(Align::TOP));
            }
        };
        let two = width >= TWO_COLUMNS;
        // Appearance: the finishes.
        let room = width - 2.0 * PANE_PAD;
        let (per_row, w) = tiles_across(room, Finish::all().len(), 150.0, 200.0);
        let size = Vec2::new(w, 130.0);
        let rows = Finish::all().len().div_ceil(per_row) as f32;
        let h = 52.0 + rows * (size.y + TILE_GAP);
        ui.set_opacity(motion.arrival(0));
        let r = pane(ui, width, h, "FINISH", "The look of the whole app.", skin);
        section(ui, 0, r);
        finish_tiles(ui, r, per_row, size, finish, skin);
        // Lighting: the same knob in each.
        ui.set_opacity(motion.arrival(2));
        let r = pane(ui, width, 196.0, "LIGHTING", "How surfaces are drawn.", skin);
        lighting_tiles(ui, r, &mut prefs.lighting, skin);
        // Meters: the styles, peak line and clip.
        let (per_row, w) = tiles_across(room, MeterStyle::all().len(), 160.0, 210.0);
        let size = Vec2::new(w, 160.0);
        let rows = MeterStyle::all().len().div_ceil(per_row) as f32;
        let h = 52.0 + rows * (size.y + TILE_GAP) + 36.0;
        ui.set_opacity(motion.arrival(4));
        let r = pane(ui, width, h, "METERS", "Click a style. The peak line and clip show on the meters.", skin);
        section(ui, 1, r);
        meter_tiles(ui, r, per_row, size, &mut prefs.meter, skin);
        // Names and Motion: side by side on wide screens.
        ui.set_opacity(motion.arrival(6));
        let half = if two { (width - 16.0) / 2.0 } else { width };
        let (names, motion_r) = if two {
            let (row, _) = ui.allocate_exact_size(Vec2::new(width, NAMES_H), Sense::hover());
            let a = Rect::from_min_size(row.min, Vec2::new(half, NAMES_H));
            let b = Rect::from_min_size(row.min + Vec2::new(half + 16.0, 0.0), Vec2::new(half, NAMES_H));
            pane_at(ui, a, "NAMES", "What cards and the bridge call a device.", skin);
            pane_at(ui, b, "MOTION", "Springs, fades and sliding panels.", skin);
            ui.add_space(16.0);
            (a, b)
        } else {
            let a = pane(ui, width, NAMES_H, "NAMES", "What cards and the bridge call a device.", skin);
            let b = pane(ui, width, 170.0, "MOTION", "Springs, fades and sliding panels.", skin);
            (a, b)
        };
        section(ui, 2, names);
        section(ui, 3, motion_r);
        names_pane(ui, names, prefs, skin);
        motion_pane(ui, motion_r, reduce, skin);
        // Devices: which sections the Devices screen shows.
        ui.set_opacity(1.0);
        let bays = crate::bays::Bay::all();
        let per_row = if two { 3 } else { 2 };
        let rows = bays.len().div_ceil(per_row);
        let r =
            pane(ui, width, 58.0 + rows as f32 * 52.0 + 8.0, "DEVICES", "Sections shown on the Devices screen.", skin);
        section(ui, 4, r);
        let cell_w = (r.width() - 2.0 * PANE_PAD) / per_row as f32;
        for (i, bay) in bays.iter().enumerate() {
            let at = r.min + Vec2::new(PANE_PAD + (i % per_row) as f32 * cell_w, 58.0 + (i / per_row) as f32 * 52.0);
            let sw = Rect::from_min_size(at, Vec2::new(cell_w - 12.0, 44.0));
            let mut shown = !prefs.layout.hidden_sections.contains(bay.title());
            let label = format!("Show {}", bay.title());
            if paint::switch(ui, sw, &mut shown, &label, bay.description(), skin).clicked() {
                if shown {
                    prefs.layout.hidden_sections.remove(bay.title());
                } else {
                    prefs.layout.hidden_sections.insert(bay.title().to_string());
                }
            }
        }
        // The matrix: buses in series, and what is hidden on the Flow screen.
        let r = pane(ui, width, 172.0, "MATRIX", "What the matrix leaves out.", skin);
        let wide = Vec2::new(r.width() - 2.0 * PANE_PAD, 44.0);
        let sw = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 58.0), wide);
        let layout = &mut prefs.layout;
        let sub = "Insert buses patched one after another show as one band: the first one's sends and the last one's returns.";
        paint::switch(ui, sw, &mut layout.chain_ends, "Chains by their ends only", sub, skin);
        let sw = sw.translate(Vec2::new(0.0, 52.0));
        let sub = "Their routes stay and keep working; the matrix says how many devices with routes it leaves out.";
        paint::switch(ui, sw, &mut layout.leave_out_hidden, crate::grid_view::LEAVE_OUT, sub, skin);
        // Which plugins are scanned and offered.
        let r = pane(ui, width, 104.0, "PLUGINS", "Choose which plugins are scanned and offered.", skin);
        section(ui, 5, r);
        let at = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 58.0), Vec2::new(200.0, 30.0));
        // A child of its own, so the next pane still starts below this one.
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(at));
        if paint::pill_labeled(&mut inside, "Plugin library\u{2026}", "Open the plugin library", skin).clicked() {
            crate::library::ask_open(ui.ctx());
        }
        // The tray and the global hotkeys.
        let h = hotkeys::pane_height(&prefs.hotkeys, hotkeys);
        let r = pane(ui, width, h, "TRAY AND HOTKEYS", "Reach Confluence from any program.", skin);
        section(ui, 6, r);
        hotkeys::pane(ui, r, &mut prefs.close_to_tray, &mut prefs.hotkeys, hotkeys, around, skin);
        // Engine: what it starts with.
        let r = pane(ui, width, 288.0, "ENGINE", "Rate and buffer apply when the engine restarts.", skin);
        section(ui, 7, r);
        let sw = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 54.0), Vec2::new(r.width() - 2.0 * PANE_PAD, 44.0));
        paint::switch(
            ui,
            sw,
            &mut prefs.start_engine,
            "Start the engine with Confluence",
            "Opening the window starts the sound, if it is not running yet.",
            skin,
        );
        engine_pane(ui, Rect::from_min_max(r.min + Vec2::new(0.0, 52.0), r.max), engine, master, skin, &mut edits);
        // Advanced.
        let r = pane(ui, width, 200.0, "ADVANCED", "Options most people never need.", skin);
        section(ui, 8, r);
        let sw = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 58.0), Vec2::new(r.width() - 2.0 * PANE_PAD, 44.0));
        paint::switch(
            ui,
            sw,
            &mut prefs.advanced,
            "Enable advanced options",
            "The app picker also lists background processes and can capture by process name or PID.",
            skin,
        );
        // Tails: the outgoing path rings out after a scene or rack change.
        let mut tail_on = tail.enabled;
        let sw2 = sw.translate(Vec2::new(0.0, 52.0));
        if paint::switch(
            ui,
            sw2,
            &mut tail_on,
            "Keep tails on scene changes",
            "A rack leaving the scene rings out instead of being cut.",
            skin,
        )
        .clicked()
        {
            edits.push(Edit::SetTail { enabled: tail_on, timeout_ms: tail.timeout_ms });
        }
        let row = Rect::from_min_size(
            r.min + Vec2::new(PANE_PAD, 58.0 + 52.0 + 52.0),
            Vec2::new(r.width() - 2.0 * PANE_PAD, 32.0),
        );
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
        child.label(egui::RichText::new("Tail timeout").color(skin.text(skin.ground_ink, 0.7)));
        let mut secs = tail.timeout_ms as f32 / 1000.0;
        let d = child
            .add(egui::DragValue::new(&mut secs).range(0.0..=(MAX_TAIL_MS as f32 / 1000.0)).speed(0.05).suffix(" s"));
        if d.changed() {
            edits.push(Edit::SetTail { enabled: tail.enabled, timeout_ms: (secs * 1000.0).round() as u32 });
        }
        ui.add_space(24.0);
    });
    if scroll_to {
        ui.ctx().data_mut(|d| d.insert_temp(section_id(), (current, false)));
    }
    edits
}

/// Allocates a pane `height` tall across `width` and draws its frame and
/// title; returns its rect.
fn pane(ui: &mut egui::Ui, width: f32, height: f32, title: &str, sub: &str, skin: &GearSkin) -> Rect {
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    pane_at(ui, r, title, sub, skin);
    ui.add_space(16.0);
    r
}

fn pane_at(ui: &egui::Ui, r: Rect, title: &str, sub: &str, skin: &GearSkin) {
    let p = ui.painter();
    paint::panel_lifted(p, r, skin, None, 0.15, 14);
    let mark = Rect::from_center_size(r.min + Vec2::new(PANE_PAD + 7.0, 20.0), Vec2::splat(15.0));
    icons::draw(p, mark, icon_of(title), skin.text(skin.ground_ink, 0.9));
    paint::etched_text(
        p,
        r.min + Vec2::new(PANE_PAD + 22.0, 20.0),
        Align2::LEFT_CENTER,
        title,
        skin,
        skin.ground_ink,
        11.0,
        true,
        0.16,
        0.9,
    );
    p.text(
        r.min + Vec2::new(PANE_PAD, 38.0),
        Align2::LEFT_CENTER,
        sub,
        paint::font(ui.ctx(), "label", 12.0),
        skin.text(skin.ground_ink, 0.6),
    );
}

/// A clickable tile: an accessible button, `selected` outlined in gold.
fn tile(ui: &mut egui::Ui, r: Rect, id: Id, label: &str, selected: bool, skin: &GearSkin) -> egui::Response {
    let resp = ui.interact(r, id, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, label));
    let p = ui.painter();
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        // Its light is round the tile, never over it: it goes under.
        let hover = paint::touch(ui.ctx(), &resp).hover;
        b.glow(r, 12.0, 14.0 + 6.0 * hover, skin.accent, if selected { 0.55 } else { 0.42 * hover });
        lit::light(ui.ctx(), r.center_bottom(), 30.0, skin.accent, 0.45 * hover, r.width());
        b.recess(r, 12.0, 3.5, Material::coat(paint::mix(skin.ground, skin.bed, 0.6)));
        b.paint(p);
        if selected {
            lit::light(ui.ctx(), r.center_bottom(), 40.0, skin.accent, 0.22, r.width() * 0.8);
        }
    } else {
        // A well a step into the pane (dark on any finish would be a hole in a light one).
        let depth = if skin.light() { 0.07 } else { 0.16 };
        p.rect_filled(r, 12.0, paint::alpha(Color32::BLACK, if resp.hovered() { depth + 0.06 } else { depth }));
    }
    if selected {
        p.rect_stroke(r, egui::CornerRadius::same(12), egui::Stroke::new(2.0, skin.accent), egui::StrokeKind::Inside);
    }
    let ink = skin.text(skin.ground_ink, if selected { 1.0 } else { 0.78 });
    let f = paint::font(ui.ctx(), "label-bold", 12.5);
    p.text(Pos2::new(r.left() + 10.0, r.bottom() - 14.0), Align2::LEFT_CENTER, label, f, ink);
    if selected {
        // A check mark, drawn (the UI font has no glyph for it).
        let c = Pos2::new(r.right() - 18.0, r.bottom() - 14.0);
        let stroke = egui::Stroke::new(2.0, skin.accent);
        p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(-1.5, 3.5)], stroke);
        p.line_segment([c + Vec2::new(-1.5, 3.5), c + Vec2::new(5.0, -4.0)], stroke);
    }
    resp
}

fn finish_tiles(ui: &mut egui::Ui, pane: Rect, per_row: usize, size: Vec2, finish: &mut Finish, skin: &GearSkin) {
    for (i, f) in Finish::all().into_iter().enumerate() {
        let r = tile_rect(pane, i, per_row, size);
        if tile(ui, r, Id::new(("finish-tile", i)), f.name(), *finish == f, skin).clicked() {
            *finish = f;
        }
        // A miniature card in that finish.
        let s = GearSkin::preset(f);
        let mini = Rect::from_min_max(r.min + Vec2::new(8.0, 8.0), Pos2::new(r.right() - 8.0, r.bottom() - 30.0));
        let p = ui.painter_at(mini.expand(2.0));
        paint::ground(&p, mini, &s);
        let face = mini.shrink(7.0);
        paint::panel(&p, face, &s, None);
        paint::led(&p, face.min + Vec2::new(10.0, 10.0), &s, Color32::from_rgb(0x4c, 0xd9, 0x64), true);
        let bar = |y: f32, w: f32, c: Color32| {
            p.rect_filled(
                Rect::from_min_size(face.min + Vec2::new(20.0, y), Vec2::new(face.width() * w, 5.0)),
                egui::CornerRadius::same(3),
                c,
            );
        };
        bar(7.0, 0.45, Color32::from_rgb(0x5b, 0x8d, 0xef));
        bar(16.0, 0.3, paint::alpha(s.ink, 0.35));
        let well = Rect::from_min_max(face.min + Vec2::new(8.0, 30.0), face.max - Vec2::new(8.0, 7.0));
        paint::oled_well(&p, well, &s);
    }
}

/// Full or Simple, each with a knob and a lamp as it draws them.
fn lighting_tiles(ui: &mut egui::Ui, pane: Rect, full: &mut bool, skin: &GearSkin) {
    let room = pane.width() - 2.0 * PANE_PAD;
    let (_, w) = tiles_across(room, 2, 150.0, 280.0);
    let there = lit::available(ui.ctx());
    for (i, (name, what, on)) in [
        ("Full", "Light, shadow and glow, worked out by the graphics card.", true),
        ("Simple", "Plain shapes, for a slow or shared graphics card.", false),
    ]
    .into_iter()
    .enumerate()
    {
        let r = tile_rect(pane, i, 2, Vec2::new(w, 124.0));
        let resp = tile(ui, r, Id::new(("lighting-tile", i)), name, *full == on, skin);
        let resp = if on && !there {
            resp.on_hover_text("This window has no GPU renderer: it draws plain shapes")
        } else {
            resp
        };
        if resp.on_hover_text(what).clicked() {
            *full = on;
        }
        let p = ui.painter();
        let face = Rect::from_min_max(r.min + Vec2::splat(9.0), Pos2::new(r.right() - 9.0, r.bottom() - 30.0));
        let (knob, lamp) = (face.center() - Vec2::new(26.0, 0.0), face.center() + Vec2::new(36.0, 0.0));
        if on && lit::on(ui.ctx()) {
            paint::panel(p, face, skin, None);
            let mut b = Batch::new();
            b.shadow(Rect::from_center_size(knob, Vec2::splat(44.0)), 22.0, 12.0, Vec2::new(5.0, 9.0), 0.9);
            b.knob(knob, 22.0, 0.7, Material::brushed(Color32::from_gray(0x9a)), skin.accent, 0.9, 0.0);
            paint::lit_led(&mut b, lamp, 8.0, skin.accent, 1.0);
            b.paint(p);
            lit::light(ui.ctx(), lamp, 20.0, skin.accent, 0.9, 120.0);
        } else {
            p.rect_filled(face, 8.0, skin.p2);
            p.circle_filled(knob, 22.0, Color32::from_gray(if on { 0xb4 } else { 0x8a }));
            p.circle_stroke(knob, 22.0, egui::Stroke::new(1.5, paint::alpha(Color32::BLACK, 0.4)));
            let tip = knob + Vec2::angled(-0.9) * 17.0;
            p.line_segment([knob, tip], egui::Stroke::new(2.5, Color32::from_gray(30)));
            p.circle_filled(lamp, 8.0, skin.accent);
        }
    }
}

/// Eight bars of a demo signal, as (level, hold, rms) in dB.
fn demo_levels(t: f64) -> Vec<(f32, f32, f32)> {
    (0..8)
        .map(|i| {
            let i = i as f64;
            let v =
                0.55 + 0.3 * (t * (1.3 + i * 0.21) + i * 1.7).sin() * (t * 0.37 + i).sin() + 0.1 * (t * 7.0 + i).sin();
            let db = (-60.0 + 60.0 * v.clamp(0.02, 1.0)) as f32;
            (db, (db + 5.0).min(0.0), db - 6.0)
        })
        .collect()
}

fn demo_groups() -> Vec<Group> {
    let chans = |word: &str| -> Vec<Chan> {
        (0..4).map(|i| Chan { number: i + 1, name: format!("{word} {}", i + 1), ..Chan::silent() }).collect()
    };
    vec![Group { label: "IN 4".into(), channels: chans("In") }, Group { label: "OUT 4".into(), channels: chans("Out") }]
}

fn meter_tiles(ui: &mut egui::Ui, pane: Rect, per_row: usize, size: Vec2, look: &mut MeterLook, skin: &GearSkin) {
    // They play under the pointer: a meter that moves elsewhere is a signal.
    let play = ui.rect_contains_pointer(pane);
    let t = if play { ui.input(|i| i.time) } else { 2.3 };
    if play {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    let groups = demo_groups();
    let levels = demo_levels(t);
    let ppp = ui.ctx().pixels_per_point();
    for (i, style) in MeterStyle::all().into_iter().enumerate() {
        let r = tile_rect(pane, i, per_row, size);
        if tile(ui, r, Id::new(("meter-tile", i)), style.name(), look.style == style, skin).clicked() {
            look.style = style;
        }
        let well = Rect::from_min_max(r.min + Vec2::new(8.0, 8.0), Pos2::new(r.right() - 8.0, r.bottom() - 30.0));
        let p = ui.painter_at(well.expand(2.0));
        paint::oled_well(&p, well, skin);
        let inner = well.shrink2(Vec2::new(8.0, 6.0));
        let geom = Geom { readout: false, ..Geom::bridge() }.resolve(style, ppp, inner.height());
        let geom = oled_meter::fit_geom(&groups, inner.width(), geom);
        if style == MeterStyle::DotMatrix {
            let dots = oled_meter::grid_dots(&geom, ppp, inner.height());
            oled_meter::dot_grid(&p.with_clip_rect(well.shrink(2.0)), well.shrink(2.0), dots);
        }
        let layout = oled_meter::meter_layout(&groups, inner, &geom);
        oled_meter::paint_meter(&p, &layout, &groups, &levels, MeterLook { style, ..*look });
    }
    // Peak line and clip, under the tiles.
    let row = Rect::from_min_size(
        Pos2::new(pane.left() + PANE_PAD, pane.bottom() - 36.0),
        Vec2::new(pane.width() - 2.0 * PANE_PAD, paint::PILL_H),
    );
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.spacing_mut().item_spacing.x = 6.0;
    let label = |ui: &mut egui::Ui, text: &str| {
        ui.label(egui::RichText::new(text).color(skin.text(skin.ground_ink, 0.7)));
    };
    label(&mut child, "Peak line");
    if paint::pill_lit(&mut child, "Single line", "Single line", !look.double_peak, skin).clicked() {
        look.double_peak = false;
    }
    if paint::pill_lit(&mut child, "Double line", "Double line", look.double_peak, skin).clicked() {
        look.double_peak = true;
    }
    child.add_space(18.0);
    label(&mut child, "Clip");
    if paint::pill_lit(&mut child, "White", "White", !look.clip_red, skin).clicked() {
        look.clip_red = false;
    }
    if paint::pill_lit(&mut child, "Red", "Red", look.clip_red, skin).clicked() {
        look.clip_red = true;
    }
}

/// The engine's rate, block and network reach, and the restart that applies them.
fn engine_pane(
    ui: &mut egui::Ui,
    r: Rect,
    engine: Option<&EngineView>,
    master: &str,
    skin: &GearSkin,
    edits: &mut Vec<Edit>,
) {
    let body = Rect::from_min_max(r.min + Vec2::new(PANE_PAD, 54.0), r.max - Vec2::new(PANE_PAD, 10.0));
    let ink = skin.text(skin.ground_ink, 0.7);
    let Some((saved, running)) = engine.and_then(|e| e.settings) else {
        let text = if engine.is_some() { "Asking the engine\u{2026}" } else { "Start the engine to change these." };
        ui.painter().text(body.min, Align2::LEFT_TOP, text, paint::font(ui.ctx(), "label", 12.5), ink);
        return;
    };
    let mut next = saved;
    // An ASIO master brings its own rate and block: these wait for the
    // internal clock.
    let asio = master.starts_with("asio:");
    let mut row = |y: f32, label: &str, choices: Vec<(u32, String)>, value: &mut u32| {
        let at = Rect::from_min_size(body.min + Vec2::new(0.0, y), Vec2::new(body.width(), paint::PILL_H));
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(Align::Center)));
        child.spacing_mut().item_spacing.x = 5.0;
        let (lr, _) = child.allocate_exact_size(Vec2::new(86.0, paint::PILL_H), Sense::hover());
        child.painter().text(
            lr.left_center(),
            Align2::LEFT_CENTER,
            label,
            paint::font(child.ctx(), "label", 12.5),
            ink,
        );
        for (v, text) in choices {
            if paint::pill_lit(&mut child, &text, &format!("{label} {text}"), *value == v, skin).clicked() {
                *value = v;
            }
        }
    };
    let khz = |r: u32| {
        let k = r as f32 / 1000.0;
        if k.fract() == 0.0 {
            format!("{k:.0}k")
        } else {
            format!("{k:.1}k")
        }
    };
    row(0.0, "Sample rate", ENGINE_RATES.iter().map(|r| (*r, khz(*r))).collect(), &mut next.rate);
    row(36.0, "Buffer", ENGINE_BLOCKS.iter().map(|b| (*b, b.to_string())).collect(), &mut next.block);
    let note = if asio {
        "The ASIO master sets its own rate and buffer: these apply on the internal clock.".to_string()
    } else {
        format!(
            "{:.1} ms per buffer. Smaller answers faster and works the PC harder.",
            next.block as f32 / next.rate as f32 * 1000.0
        )
    };
    ui.painter().text(
        body.min + Vec2::new(0.0, 82.0),
        Align2::LEFT_CENTER,
        note,
        paint::font(ui.ctx(), "label", 12.0),
        skin.text(skin.ground_ink, 0.6),
    );
    let sw = Rect::from_min_size(body.min + Vec2::new(0.0, 96.0), Vec2::new(body.width(), 44.0));
    paint::switch(
        ui,
        sw,
        &mut next.lan,
        "Reach other computers",
        "Finds engines on your LAN, and carries audio. Only audio between paired engines is encrypted.",
        skin,
    );
    if next != saved {
        edits.push(Edit::EngineSettings(Command::SetEngineSettings { settings: next }));
    }
    let waiting = saved.lan != running.lan || (!asio && (saved.rate, saved.block) != (running.rate, running.block));
    if waiting {
        let at = Rect::from_min_size(body.min + Vec2::new(0.0, 146.0), Vec2::new(body.width(), paint::PILL_H));
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(Align::Center)));
        if paint::pill_lit(&mut child, "Restart engine", "Restart the engine to apply", true, skin).clicked() {
            edits.push(Edit::RestartEngine);
        }
        child.label(egui::RichText::new("Audio stops for a few seconds.").color(ink));
    }
    stop_button(
        ui,
        Rect::from_min_size(body.min + Vec2::new(0.0, 146.0), Vec2::new(body.width(), paint::PILL_H)),
        skin,
    )
    .then(|| edits.push(Edit::StopEngine));
}

/// Stops the engine, at the right end of `at`. It ends the sound, so the first
/// press only asks; a second one within a few seconds does it.
fn stop_button(ui: &mut egui::Ui, at: Rect, skin: &GearSkin) -> bool {
    const ASKS: f64 = 4.0;
    let id = egui::Id::new("stop engine asked");
    let now = ui.input(|i| i.time);
    let asked = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < ASKS);
    let mut child =
        ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::right_to_left(Align::Center)));
    let (text, name) =
        if asked { ("Stop the sound?", "Press again to stop the engine") } else { ("Stop engine", "Stop the engine") };
    let pressed = paint::pill_lit(&mut child, text, name, asked, skin).clicked();
    if asked {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    if pressed {
        // A second press answers: the next one asks again.
        ui.data_mut(|d| d.insert_temp(id, if asked { -ASKS } else { now }));
    }
    pressed && asked
}

fn names_pane(ui: &mut egui::Ui, r: Rect, prefs: &mut ViewPrefs, skin: &GearSkin) {
    let sw = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 52.0), Vec2::new(r.width() - 2.0 * PANE_PAD, 44.0));
    paint::switch(
        ui,
        sw,
        &mut prefs.only_custom_names,
        "Show only custom names",
        "Hide the device's own name where you've named it.",
        skin,
    );
    let sw2 = sw.translate(Vec2::new(0.0, 48.0));
    paint::switch(
        ui,
        sw2,
        &mut prefs.short_bay_titles,
        "Short bay titles",
        "One word over each group of devices (Hardware, Windows, Virtual\u{2026}).",
        skin,
    );
    // A mini card: its device-name line goes when only custom names show.
    let card = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 154.0), Vec2::new(190.0, 54.0));
    let p = ui.painter();
    paint::panel(p, card, skin, None);
    let ink = skin.ink;
    p.text(
        card.min + Vec2::new(10.0, 12.0),
        Align2::LEFT_CENTER,
        "VASIO A",
        paint::font(ui.ctx(), "label-bold", 10.0),
        skin.text(ink, 0.7),
    );
    p.text(
        card.min + Vec2::new(10.0, 28.0),
        Align2::LEFT_CENTER,
        "Ableton",
        paint::font(ui.ctx(), "label-bold", 13.5),
        ink,
    );
    if !prefs.only_custom_names {
        p.text(
            card.min + Vec2::new(10.0, 43.0),
            Align2::LEFT_CENTER,
            "Confluence VASIO A",
            paint::font(ui.ctx(), "label", 10.5),
            skin.text(ink, 0.55),
        );
    }
}

fn motion_pane(ui: &mut egui::Ui, r: Rect, reduce: &mut bool, skin: &GearSkin) {
    let sw = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 52.0), Vec2::new(r.width() - 2.0 * PANE_PAD, 44.0));
    paint::switch(ui, sw, reduce, "Reduce motion", "Changes land at once. Meters keep their timing.", skin);
    // A dot that glides under the pointer, and stops when motion is reduced.
    let track = Rect::from_min_size(r.min + Vec2::new(PANE_PAD, 110.0), Vec2::new(r.width() - 2.0 * PANE_PAD, 36.0));
    let p = ui.painter();
    paint::oled_well(p, track, skin);
    let play = !*reduce && ui.rect_contains_pointer(r);
    let t = if play { ui.input(|i| i.time) as f32 } else { 0.0 };
    if play {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
    }
    let span = track.width() - 36.0;
    let x = if *reduce { span } else { span * (0.5 + 0.5 * (t * 2.0).sin()) };
    let c = Pos2::new(track.left() + 18.0 + x, track.center().y);
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.glow(Rect::from_center_size(c, Vec2::splat(12.0)), 6.0, 16.0, skin.accent, 0.8);
        b.dome(c, 7.0, Material::plastic(skin.accent), skin.accent, 0.9);
        b.paint(p);
        lit::light(ui.ctx(), c, 16.0, skin.accent, 0.8, 120.0);
    } else {
        p.circle_filled(c, 9.0, paint::alpha(skin.accent, 0.25));
        p.circle_filled(c, 7.0, skin.accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_wrap_before_they_are_cut() {
        for room in [260.0_f32, 480.0, 700.0, 960.0, 1200.0] {
            let (per_row, w) = tiles_across(room, 4, 150.0, 200.0);
            assert!((1..=4).contains(&per_row));
            assert!(per_row as f32 * (w + TILE_GAP) - TILE_GAP <= room + 0.01, "{room}: {per_row} of {w}");
        }
        assert_eq!(tiles_across(960.0, 4, 150.0, 200.0).0, 4);
        assert_eq!(tiles_across(400.0, 4, 150.0, 200.0).0, 2);
    }
}
