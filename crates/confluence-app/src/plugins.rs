//! The plugin picker: the CLAP and VST3 plugins the engine found, filtered as you type.

use confluence_api::{PluginInfo, State};
use eframe::egui::{self, RichText, TextEdit};

use crate::commands::Edit;
use crate::gear::desk;

/// The picker while it is open: for which bus, and the filter typed so far.
pub struct Picker {
    pub bus: u32,
    pub filter: String,
}

/// Whether a plugin or built-in effect named `name` by `vendor` matches
/// `filter` (any case, name or vendor).
pub(crate) fn matches_filter(name: &str, vendor: &str, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    f.is_empty() || name.to_lowercase().contains(&f) || vendor.to_lowercase().contains(&f)
}

/// The plugins whose name or vendor contains `filter` (any case).
pub fn matching<'a>(all: &'a [PluginInfo], filter: &str) -> Vec<&'a PluginInfo> {
    all.iter().filter(|p| matches_filter(&p.name, &p.vendor, filter)).collect()
}

/// What the user did in the picker this frame.
pub enum Choice {
    Load(Edit),
    Close,
}

/// Draws the picker; `None` while it stays open. `builtins` is false when the
/// connected engine is too old to load them (it does not announce the
/// capability), so only what it can host is offered.
pub fn show(ctx: &egui::Context, state: &State, picker: &mut Picker, builtins: bool) -> Option<Choice> {
    let mut choice = None;
    let modal = egui::Modal::new(egui::Id::new("plugin-picker")).show(ctx, |ui| {
        ui.set_min_width(420.0);
        ui.heading("Load a plugin");
        desk::text(
            ui,
            TextEdit::singleline(&mut picker.filter)
                .margin(desk::FIELD)
                .hint_text("Filter")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        let matches = |name: &str, vendor: &str| matches_filter(name, vendor, &picker.filter);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            let builtins: Vec<_> = if builtins {
                confluence_builtin::effects().iter().filter(|e| matches(e.display, e.vendor)).collect()
            } else {
                Vec::new()
            };
            if !builtins.is_empty() {
                ui.label(RichText::new("Built-in effects").strong());
                for e in builtins {
                    ui.horizontal(|ui| {
                        let load = ui.add(crate::gear::desk::key("Load"));
                        load.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Load {}", e.display))
                        });
                        if load.clicked() {
                            choice =
                                Some(Choice::Load(Edit::LoadBuiltin { bus: picker.bus, name: e.name.to_string() }));
                        }
                        ui.label(RichText::new(e.display).strong());
                        ui.label(RichText::new(e.description).weak());
                    });
                }
                ui.separator();
            }
            let found = matching(&state.plugins, &picker.filter);
            if state.plugins.is_empty() {
                ui.label("No CLAP or VST3 plugins found.");
                ui.label(
                    RichText::new(
                        "Plugins are looked for in Common Files\\CLAP and Common Files\\VST3, in \
                         %LOCALAPPDATA%\\Programs\\Common\\CLAP and \\VST3, and in the folders listed \
                         in CLAP_PATH and VST3_PATH.",
                    )
                    .weak(),
                );
            }
            for p in found {
                ui.horizontal(|ui| {
                    let load = ui.add(crate::gear::desk::key("Load"));
                    load.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Load {}", p.name))
                    });
                    if load.clicked() {
                        choice = Some(Choice::Load(Edit::LoadPlugin {
                            bus: picker.bus,
                            path: p.path.clone(),
                            plugin_id: p.id.clone(),
                        }));
                    }
                    ui.label(RichText::new(&p.name).strong());
                    ui.label(RichText::new(&p.vendor).weak());
                });
            }
            for (path, why) in &state.bad_plugins {
                ui.label(RichText::new(format!("{path}: {why}")).weak());
            }
        });
        ui.add_space(4.0);
        if ui.add(crate::gear::desk::key("Cancel")).clicked() {
            choice = Some(Choice::Close);
        }
    });
    if modal.should_close() && choice.is_none() {
        choice = Some(Choice::Close);
    }
    choice
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::PluginInfo;

    fn info(name: &str, vendor: &str) -> PluginInfo {
        PluginInfo {
            path: format!("{name}.clap"),
            id: name.to_lowercase(),
            name: name.into(),
            vendor: vendor.into(),
            version: "1".into(),
        }
    }

    #[test]
    fn the_filter_matches_name_or_vendor_in_any_case() {
        let all = [info("Valhalla Room", "Valhalla DSP"), info("Pro-Q", "FabFilter"), info("Surge XT", "Surge")];
        let names = |f: &str| matching(&all, f).iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(""), ["Valhalla Room", "Pro-Q", "Surge XT"]);
        assert_eq!(names("fab"), ["Pro-Q"]);
        assert_eq!(names("  ROOM "), ["Valhalla Room"]);
        assert!(names("nothing").is_empty());
    }

    #[test]
    fn every_builtin_effect_is_offered_by_the_picker() {
        assert_eq!(confluence_builtin::effects().len(), 24, "every built-in is listed once");
        for name in [
            "prism-shifter",
            "membrane-reverb",
            "tesseract-delay",
            "orbit-spatial",
            "infinity-comb",
            "choir-of-one",
            "morphing-ladder",
            "variable-tape",
            "shards",
            "impact",
            "matrix-mutator",
            "grain-constellation",
            "spectral-memory",
            "mimic",
            "equalizer",
            "compressor",
            "noise-gate",
            "limiter",
            "drive",
            "chorus",
            "phaser",
            "tremolo",
            "amp",
            "tuner",
        ] {
            let e = confluence_builtin::effect(name).unwrap_or_else(|| panic!("{name} is registered"));
            assert!(matches_filter(e.display, e.vendor, ""), "{name} shows with no filter");
            assert!(matches_filter(e.display, e.vendor, "confluence"), "{name} shows under its vendor");
            assert!(matches_filter(e.display, e.vendor, &e.display.to_lowercase()), "{name} shows under its name");
            assert!(!e.description.is_empty(), "{name} has a description");
        }
    }
}
