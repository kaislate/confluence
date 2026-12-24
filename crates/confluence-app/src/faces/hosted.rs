//! The plate every CLAP and VST3 plugin gets: its parameters on small knobs,
//! a page at a time, with a search across all of them.

use confluence_api::{ParamState, PluginStatus};
use eframe::egui::{Align2, Pos2, Rect, Ui, UiBuilder, Vec2};

use super::controls::Desk;
use super::plan::{self, Kind, Size};
use super::Unit;
use crate::gear::{desk, paint};

const CELL: Vec2 = Vec2::new(82.0, 90.0);
/// Rows of knobs on a page.
const ROWS: usize = 2;
/// The row with the search and the page keys.
const TOOLS_H: f32 = 32.0;
/// What a plate without parameters says takes this much.
const NOTE_H: f32 = 44.0;

/// The parameters whose name or module contains `search` (any case).
fn matching<'a>(params: &'a [ParamState], search: &str) -> Vec<&'a ParamState> {
    let s = search.trim().to_lowercase();
    params
        .iter()
        .filter(|p| s.is_empty() || p.name.to_lowercase().contains(&s) || p.module.to_lowercase().contains(&s))
        .collect()
}

/// How a page is cut: columns, rows, and whether the tools row is needed.
fn cut(total: usize, width: f32) -> (usize, usize, bool) {
    let columns = ((width / CELL.x) as usize).max(1);
    let rows = total.div_ceil(columns).clamp(1, ROWS);
    (columns, rows, total > columns * ROWS)
}

pub fn height(unit: &Unit, _search: &str, width: f32) -> f32 {
    if unit.params.is_empty() {
        return NOTE_H;
    }
    // Cut for every parameter, not for what the search leaves: the plate
    // must not jump while you type.
    let (_, rows, tools) = cut(unit.params.len(), width);
    rows as f32 * CELL.y + if tools { TOOLS_H } else { 0.0 }
}

pub fn body(ui: &mut Ui, r: Rect, unit: &Unit, page: &mut usize, search: &mut String, out: &mut Desk) {
    let s = out.skin;
    let note = |ui: &Ui, at: Pos2, text: &str| {
        let f = paint::font(ui.ctx(), "label", 12.5);
        paint::truncated(ui.painter(), at, Align2::CENTER_CENTER, text, f, s.text(s.ink, 0.8), r.width());
    };
    if unit.params.is_empty() {
        let text = match unit.status {
            PluginStatus::Faulted => {
                "It stopped after an error. Load it again to go on; until then audio passes through.".to_string()
            }
            PluginStatus::Failed(why) => format!("It could not be loaded: {why}"),
            PluginStatus::Running if unit.has_editor => "Its controls are in its own editor.".to_string(),
            PluginStatus::Running => "It has no parameters to show.".to_string(),
        };
        note(ui, r.center(), &text);
        return;
    }
    let (columns, rows, tools) = cut(unit.params.len(), r.width());
    let mut top = r.top();
    let found = matching(&unit.params, if tools { search.as_str() } else { "" });
    let per_page = columns * rows;
    let pages = found.len().div_ceil(per_page).max(1);
    *page = (*page).min(pages - 1);
    if tools {
        let row = Rect::from_min_size(r.min, Vec2::new(r.width(), TOOLS_H - 6.0));
        let mut ui = ui.new_child(
            UiBuilder::new().max_rect(row).layout(eframe::egui::Layout::left_to_right(eframe::egui::Align::Center)),
        );
        ui.spacing_mut().item_spacing.x = 8.0;
        let hint = format!("Search {} parameters", unit.params.len());
        if desk::field(&mut ui, search, &hint, (r.width() * 0.45).clamp(110.0, 260.0)).changed() {
            *page = 0;
        }
        ui.with_layout(eframe::egui::Layout::right_to_left(eframe::egui::Align::Center), |ui| {
            let turn = |ui: &mut Ui, on: bool, label: &str, what: &str| {
                ui.add_enabled_ui(on, |ui| paint::pill_labeled(ui, label, what, s)).inner.clicked() && on
            };
            if turn(ui, *page + 1 < pages, ">", "Next parameters") {
                *page += 1;
            }
            let (at, _) = ui.allocate_exact_size(Vec2::new(44.0, 20.0), eframe::egui::Sense::hover());
            note(ui, at.center(), &format!("{} / {pages}", *page + 1));
            if turn(ui, *page > 0, "<", "Previous parameters") {
                *page -= 1;
            }
        });
        top += TOOLS_H;
    }
    if found.is_empty() {
        note(ui, Pos2::new(r.center().x, top + rows as f32 * CELL.y / 2.0), "No parameter of that name.");
        return;
    }
    let shown = &found[(*page * per_page).min(found.len())..found.len().min((*page + 1) * per_page)];
    let w = r.width() / columns as f32;
    for (i, p) in shown.iter().enumerate() {
        let at = Pos2::new(r.left() + (i % columns) as f32 * w, top + (i / columns) as f32 * CELL.y);
        let cell = Rect::from_min_size(at, Vec2::new(w, CELL.y)).shrink2(Vec2::new(3.0, 2.0));
        let size = if plan::kind(p, &[]) == Kind::Readout { Size::Medium } else { Size::Small };
        out.control(ui, cell, p, None, &p.name, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, name: &str, module: &str) -> ParamState {
        ParamState {
            id,
            name: name.into(),
            module: module.into(),
            min: 0.0,
            max: 1.0,
            default: 0.5,
            value: 0.5,
            text: "0.50".into(),
            stepped: false,
            read_only: false,
        }
    }

    #[test]
    fn the_search_finds_names_and_modules() {
        let all = [param(0, "Cutoff", "Filter 1"), param(1, "Attack", "Env"), param(2, "Resonance", "Filter 1")];
        let ids = |s: &str| matching(&all, s).iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!((ids(""), ids("filter"), ids(" ATT ")), (vec![0, 1, 2], vec![0, 2], vec![1]));
        assert!(ids("pan").is_empty());
    }

    #[test]
    fn a_page_is_as_full_as_the_plate_is_wide() {
        assert_eq!(cut(3, 700.0), (8, 1, false), "one row and no tools for a few");
        assert_eq!(cut(16, 700.0), (8, 2, false));
        assert_eq!(cut(500, 700.0), (8, 2, true));
        assert_eq!(cut(5, 40.0), (1, 2, true), "never nothing");
    }
}
