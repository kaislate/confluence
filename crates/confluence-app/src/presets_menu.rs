//! The menu of presets, for one effect or for a bus's whole chain: load one,
//! save what is there under a name, delete one of your own.

use confluence_api::MAX_PRESET_NAME;
use eframe::egui::{self, Align, Key, Layout, Popup, PopupCloseBehavior, Response, RichText, ScrollArea, Ui, Vec2};

use crate::gear::desk;

/// A preset as the menu shows it.
pub struct Item<'a> {
    pub name: &'a str,
    /// It came with Confluence: it cannot be deleted or replaced.
    pub factory: bool,
    /// What is in it, when that is worth saying.
    pub about: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PresetAct {
    Load(String),
    Save(String),
    Delete(String),
}

/// A name that can be saved under: not empty, and not a factory preset's.
fn savable(name: &str, items: &[Item]) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("");
    }
    if name.chars().count() > MAX_PRESET_NAME {
        return Err("That name is too long");
    }
    if items.iter().any(|i| i.factory && i.name.eq_ignore_ascii_case(name)) {
        return Err("A factory preset has that name");
    }
    Ok(name.to_string())
}

/// The menu under `pill`. `naming` is the name being typed.
pub fn show(pill: &Response, items: &[Item], can_save: bool, naming: &mut String) -> Option<PresetAct> {
    let menu = Popup::menu(pill).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    menu.show(|ui| {
        ui.set_width(250.0);
        let mut act = None;
        ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
            for (title, factory) in [("Yours", false), ("Factory", true)] {
                let mut group = items.iter().filter(|i| i.factory == factory).peekable();
                if group.peek().is_none() {
                    continue;
                }
                ui.label(RichText::new(title).small().weak());
                for i in group {
                    row(ui, i, &mut act);
                }
            }
            if items.is_empty() {
                ui.label(RichText::new("No presets yet").weak());
            }
        });
        if can_save {
            ui.separator();
            save(ui, items, naming, &mut act);
        }
        if act.is_some() {
            ui.close();
        }
        act
    })?
    .inner
}

fn row(ui: &mut Ui, i: &Item, act: &mut Option<PresetAct>) {
    ui.horizontal(|ui| {
        let w = ui.available_width() - if i.factory { 0.0 } else { 30.0 };
        let left = Layout::top_down_justified(Align::Min);
        let button = egui::Button::selectable(false, i.name).truncate();
        let mut r = ui.allocate_ui_with_layout(Vec2::new(w, 22.0), left, |ui| ui.add(button)).inner;
        if !i.about.is_empty() {
            r = r.on_hover_text(&i.about);
        }
        if r.clicked() {
            *act = Some(PresetAct::Load(i.name.into()));
        }
        if !i.factory {
            let x = ui.small_button("\u{d7}");
            x.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Delete preset {}", i.name))
            });
            if x.on_hover_text("Delete").clicked() {
                *act = Some(PresetAct::Delete(i.name.into()));
            }
        }
    });
}

fn save(ui: &mut Ui, items: &[Item], naming: &mut String, act: &mut Option<PresetAct>) {
    let name = savable(naming, items);
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        let field = desk::field(ui, naming, "Save as\u{2026}", 180.0);
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let there = items.iter().any(|i| !i.factory && Ok(i.name) == name.as_deref());
        let save = ui.add_enabled(name.is_ok(), egui::Button::new(if there { "Replace" } else { "Save" }));
        save.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, name.is_ok(), "Save preset"));
        if let (Ok(name), true) = (&name, entered || save.clicked()) {
            *act = Some(PresetAct::Save(name.clone()));
        }
    });
    if let Err(why) = name {
        if !why.is_empty() {
            ui.label(RichText::new(why).small());
        }
    }
    if matches!(act, Some(PresetAct::Save(_))) {
        naming.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_factory_name_an_empty_one_and_a_long_one_are_refused() {
        let items = [
            Item { name: "Warm", factory: true, about: String::new() },
            Item { name: "Mine", factory: false, about: String::new() },
        ];
        assert_eq!(savable("  Mine ", &items), Ok("Mine".into()), "your own is replaced");
        assert!(savable("warm", &items).is_err());
        assert!(savable("   ", &items).is_err());
        assert!(savable(&"x".repeat(MAX_PRESET_NAME + 1), &items).is_err());
    }
}
