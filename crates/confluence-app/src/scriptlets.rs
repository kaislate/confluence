//! The scriptlets window: the Luau MIDI processors found in the library, and
//! the chain every MIDI input event runs through, in order.

use confluence_api::{ScriptletInfo, ScriptletStatus, State};
use eframe::egui::{self, RichText, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::gear::desk;
use crate::gear::paint;
use crate::gear::skins::GearSkin;

fn status_word(s: &ScriptletStatus) -> &'static str {
    match s {
        ScriptletStatus::Running => "running",
        ScriptletStatus::Stopped(_) => "stopped",
    }
}

fn by_file<'a>(state: &'a State, file: &str) -> Option<&'a ScriptletInfo> {
    state.scriptlets.iter().find(|s| s.file == file)
}

/// What a chain entry is called: its manifest name, or the file when it is
/// not in the library (yet).
fn display_name(state: &State, file: &str) -> String {
    by_file(state, file).map(|s| s.name.clone()).unwrap_or_else(|| format!("{file} (missing)"))
}

/// Draws the window; returns what the user asked for.
pub fn show(ui: &mut egui::Ui, state: &State, skin: &GearSkin, editable: bool) -> Vec<Edit> {
    let mut edits = Vec::new();
    ui.add_enabled_ui(editable, |ui| {
        // The library can grow long (each scriptlet with its log): scroll it.
        egui::ScrollArea::vertical().id_salt("scriptlets-window").max_height(520.0).show(ui, |ui| {
            desk::section(ui, "Chain");
            ui.label(RichText::new("MIDI input runs through these in order.").weak());
            if state.scriptlet_chain.is_empty() {
                ui.label(RichText::new("Nothing in the chain yet: add a scriptlet below.").weak());
            }
            for (i, file) in state.scriptlet_chain.iter().enumerate() {
                let name = display_name(state, file);
                ui.horizontal(|ui| {
                    ui.label(format!("{}. {name}", i + 1));
                    let up = ui.add_enabled(i > 0, desk::key("Up"));
                    up.widget_info(|| WidgetInfo::labeled(WidgetType::Button, i > 0, format!("Move {name} up")));
                    if up.clicked() {
                        let mut chain = state.scriptlet_chain.clone();
                        chain.swap(i, i - 1);
                        edits.push(Edit::SetScriptletChain { chain });
                    }
                    let down = ui.add_enabled(i + 1 < state.scriptlet_chain.len(), desk::key("Down"));
                    down.widget_info(|| {
                        WidgetInfo::labeled(
                            WidgetType::Button,
                            i + 1 < state.scriptlet_chain.len(),
                            format!("Move {name} down"),
                        )
                    });
                    if down.clicked() {
                        let mut chain = state.scriptlet_chain.clone();
                        chain.swap(i, i + 1);
                        edits.push(Edit::SetScriptletChain { chain });
                    }
                    let remove = ui.add(desk::small("Remove"));
                    remove.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Remove {name}")));
                    if remove.clicked() {
                        let mut chain = state.scriptlet_chain.clone();
                        chain.remove(i);
                        edits.push(Edit::SetScriptletChain { chain });
                    }
                });
            }
            ui.separator();
            desk::section(ui, "Library");
            ui.horizontal(|ui| {
                let reload = paint::pill_labeled(ui, "Reload", "Reload scriptlets", skin);
                if reload.clicked() {
                    edits.push(Edit::ReloadScriptlets);
                }
                ui.label(
                    RichText::new(
                        "Scriptlets are files in the Confluence scriptlets folder; changes reload by themselves.",
                    )
                    .weak(),
                );
            });
            if state.scriptlets.is_empty() {
                ui.label(RichText::new("No scriptlets found. A scriptlet is a Luau file that processes MIDI.").weak());
            }
            for s in &state.scriptlets {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&s.name).strong());
                    if !s.version.is_empty() || !s.author.is_empty() {
                        let mut by = String::new();
                        if !s.version.is_empty() {
                            by.push_str(&format!("v{}", s.version));
                        }
                        if !s.author.is_empty() {
                            if !by.is_empty() {
                                by.push_str(" by ");
                            }
                            by.push_str(&s.author);
                        }
                        ui.label(RichText::new(by).weak());
                    }
                    let word = ui.label(status_word(&s.status));
                    if let ScriptletStatus::Stopped(why) = &s.status {
                        word.on_hover_text(why);
                    }
                    if !state.scriptlet_chain.contains(&s.file) {
                        let add = ui.add(desk::small("Add"));
                        add.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Add {}", s.name)));
                        if add.clicked() {
                            let mut chain = state.scriptlet_chain.clone();
                            chain.push(s.file.clone());
                            edits.push(Edit::SetScriptletChain { chain });
                        }
                    } else {
                        ui.label(RichText::new("in the chain").weak());
                    }
                });
                if !s.description.is_empty() {
                    ui.label(RichText::new(&s.description).small());
                }
                if !s.log.is_empty() {
                    egui::ScrollArea::vertical()
                        .id_salt(format!("scriptlet-log-{}", s.file))
                        .max_height(120.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &s.log {
                                ui.label(RichText::new(line).monospace());
                            }
                        });
                }
            }
        });
    });
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{EngineStatus, ScriptletInfo, ScriptletStatus};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    fn info(file: &str, name: &str, status: ScriptletStatus) -> ScriptletInfo {
        ScriptletInfo {
            file: file.into(),
            name: name.into(),
            description: format!("{name} does things"),
            author: "Confluence".into(),
            version: "1.0.0".into(),
            status,
            log: Vec::new(),
        }
    }

    fn state(scriptlets: Vec<ScriptletInfo>, chain: Vec<&str>) -> State {
        State {
            version: 1,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: Vec::new(),
            points: Vec::new(),
            devices: Vec::new(),
            notices: Vec::new(),
            plugins: Vec::new(),
            bad_plugins: Vec::new(),
            bus_plugins: Vec::new(),
            scenes: Vec::new(),
            current_scene: None,
            morphing: false,
            midi_inputs: Vec::new(),
            midi_bindings: Vec::new(),
            midi_learning: None,
            scripts: Vec::new(),
            peers: Vec::new(),
            positions: Vec::new(),
            midi_curves: Vec::new(),
            widget_groups: Vec::new(),
            action_lists: Vec::new(),
            setlist: confluence_api::SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets,
            scriptlet_chain: chain.into_iter().map(String::from).collect(),
            tail: Default::default(),
            soundboard: Default::default(),
            scene_routes: Default::default(),
            recall_safe: Default::default(),
            undo: Default::default(),
            redo: Default::default(),
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
            playing: Default::default(),
        }
    }

    fn harness(st: State) -> Harness<'static, Vec<Edit>> {
        let skin = GearSkin::preset(crate::gear::skins::Finish::Graphite);
        Harness::new_ui_state(move |ui, edits: &mut Vec<Edit>| edits.extend(show(ui, &st, &skin, true)), Vec::new())
    }

    #[test]
    fn a_library_scriptlet_is_listed_with_its_manifest_and_added() {
        let mut h = harness(state(vec![info("transpose.luau", "Transpose", ScriptletStatus::Running)], Vec::new()));
        h.run();
        assert!(h.query_by_label_contains("Transpose does things").is_some(), "its description");
        assert!(h.query_by_label("running").is_some(), "its status");
        h.get_by_label("Add Transpose").click();
        h.run();
        assert_eq!(h.state(), &vec![Edit::SetScriptletChain { chain: vec!["transpose.luau".into()] }]);
    }

    #[test]
    fn a_chain_is_reordered() {
        let mut h = harness(state(
            vec![info("a.luau", "First", ScriptletStatus::Running), info("b.luau", "Second", ScriptletStatus::Running)],
            vec!["a.luau", "b.luau"],
        ));
        h.run();
        h.get_by_label("Move Second up").click();
        h.run();
        assert_eq!(h.state(), &vec![Edit::SetScriptletChain { chain: vec!["b.luau".into(), "a.luau".into()] }]);
        h.state_mut().clear();
        h.get_by_label("Move First down").click();
        h.run();
        assert_eq!(h.state(), &vec![Edit::SetScriptletChain { chain: vec!["b.luau".into(), "a.luau".into()] }]);
    }

    #[test]
    fn a_chain_entry_is_removed_even_when_its_file_is_gone() {
        let mut h = harness(state(Vec::new(), vec!["gone.luau"]));
        h.run();
        assert!(h.query_by_label("1. gone.luau (missing)").is_some(), "shown as missing");
        h.get_by_label("Remove gone.luau (missing)").click();
        h.run();
        assert_eq!(h.state(), &vec![Edit::SetScriptletChain { chain: Vec::new() }]);
    }

    #[test]
    fn a_scriptlets_log_is_shown() {
        let mut i = info("talk.luau", "Talk", ScriptletStatus::Running);
        i.log = vec!["got\t7".into(), "done".into()];
        let mut h = harness(state(vec![i], Vec::new()));
        h.run();
        assert!(h.query_by_label("got\t7").is_some(), "log lines are rendered");
        assert!(h.query_by_label("done").is_some());
    }

    #[test]
    fn a_stopped_scriptlet_shows_why_and_reload_asks_the_engine() {
        let mut h = harness(state(
            vec![info("bad.luau", "Bad", ScriptletStatus::Stopped("boom at line 3".into()))],
            Vec::new(),
        ));
        h.run();
        assert!(h.query_by_label("stopped").is_some());
        h.get_by_label("Reload scriptlets").click();
        h.run();
        assert_eq!(h.state(), &vec![Edit::ReloadScriptlets]);
    }
}
