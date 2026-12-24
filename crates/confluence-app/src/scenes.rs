//! The scene rail: one pad per scene (click to recall, the current one lit;
//! a light runs along it while the desk glides there), and a form to save the current mix as a scene.

use confluence_api::{State, MAX_MORPH_MS};
use eframe::egui::{self, Align2, Color32, DragValue, Pos2, Rect, TextEdit, Vec2, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::gear::icons::Icon;
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{self, Motion};
use crate::gear::skins::{self, GearSkin};
use crate::gear::{desk, paint};

/// The bar's own state: the "+ Scene" form.
pub struct SceneBar {
    pub adding: bool,
    pub name: String,
    /// Morph time for the new scene, seconds.
    pub morph_s: f32,
}

impl Default for SceneBar {
    fn default() -> Self {
        SceneBar { adding: false, name: String::new(), morph_s: 1.0 }
    }
}

fn ms(seconds: f32) -> u32 {
    ((seconds.clamp(0.0, MAX_MORPH_MS as f32 / 1000.0)) * 1000.0).round() as u32
}

/// A scene's pad: rubber over a lamp, lit while the scene is `current`, with a
/// light running along its foot while the desk glides to it (`run`, 0..1).
fn pad(ui: &mut egui::Ui, name: &str, said: &str, current: bool, run: Option<f32>, s: &GearSkin) -> egui::Response {
    let f = paint::font(ui.ctx(), "label-bold", 12.5);
    let g = ui.painter().layout_no_wrap(name.to_string(), f, Color32::PLACEHOLDER);
    let (r, resp) = ui.allocate_exact_size(Vec2::new((g.size().x + 30.0).max(76.0), 32.0), egui::Sense::click());
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, current, said));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let p = ui.painter();
    let on = motion::spring(ui.ctx(), resp.id.with("on"), if current { 1.0 } else { 0.0 }, motion::SETTLE);
    let on = on.clamp(0.0, 1.0);
    let paint::Touch { hover, press } = paint::touch(ui.ctx(), &resp);
    let r = r.translate(Vec2::new(0.0, 2.0 * press - 1.5 * hover));
    let foot = Rect::from_min_max(r.left_bottom() + Vec2::new(9.0, -6.5), r.right_bottom() + Vec2::new(-9.0, -4.0));
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.recess(r.expand(2.5), 10.0, 3.0, Material::coat(skins::shift(s.ground, -0.45)));
        b.shadow(r, 8.0, 6.0 * (1.0 - 0.7 * press), Vec2::new(1.5, 4.0), 0.75);
        let up = 4.0 * (1.0 - 0.7 * press);
        if on > 0.02 {
            b.glow(r, 8.0, 14.0, s.accent, 0.35 * on);
            let face = paint::mix(s.p2, paint::mix(s.accent, Color32::BLACK, 0.12), on);
            b.lamp(r, 8.0, 5.0, up, Material { rough: 0.45, ..Material::plastic(face) }, s.accent, 0.30 * on, 1.0);
            b.pane(r, 8.0, s.accent, 0.10 * on, s.accent, 0.6 * on, hover);
            lit::light(ui.ctx(), r.center(), 26.0, s.accent, 0.55 * on, 150.0);
        } else {
            b.glow(r, 8.0, 12.0, s.accent, 0.34 * hover);
            lit::light(ui.ctx(), r.center_bottom(), 20.0, s.accent, 0.40 * hover, 130.0);
            let face = paint::mix(paint::mix(s.p1, s.p2, 0.6), s.accent, 0.10 * hover);
            b.pane(r, 8.0, face, 0.94, s.accent, 0.95 * hover, hover);
            b.recess(foot, 1.2, 1.0, Material::coat(skins::shift(s.p3, -0.4)));
            b.glow(foot, 1.2, 7.0, s.accent, 0.5 * hover);
        }
        b.paint(p);
        // A light runs over it as it is recalled.
        let t = if current { motion::opening(ui.ctx(), resp.id.with("lit"), 0.5) } else { 1.0 };
        if t < 1.0 {
            let at = Pos2::new(r.left() + r.width() * (1.3 * t - 0.15), r.center().y);
            lit::light(ui.ctx(), at, 18.0, Color32::WHITE, 1.6 * (std::f32::consts::PI * t).sin(), 110.0);
        }
    } else {
        p.rect_filled(r, 8.0, paint::mix(paint::mix(s.p2, s.p3, 0.5), s.accent, on));
    }
    if let Some(t) = run {
        let x = foot.left() + foot.width() * t;
        let c = Rect::from_center_size(Pos2::new(x, foot.center().y), Vec2::new(16.0, foot.height()));
        let mut b = Batch::new();
        b.glow(c, 1.2, 10.0, Color32::WHITE, 0.6);
        b.lamp(c, 1.2, 0.8, 0.6, Material::plastic(Color32::WHITE), Color32::WHITE, 0.9, 1.0);
        b.paint(p);
        if !lit::on(ui.ctx()) {
            p.rect_filled(c, 1.0, Color32::WHITE);
        }
        lit::light(ui.ctx(), c.center(), 16.0, Color32::WHITE, 0.5, 90.0);
    }
    if resp.has_focus() {
        p.rect_stroke(r.expand(1.0), 9.0, egui::Stroke::new(1.5, s.accent), egui::StrokeKind::Outside);
    }
    let ink = match (enabled, on > 0.5) {
        (false, _) => paint::alpha(s.ink, 0.4),
        (_, true) => s.on_accent(),
        _ => s.text(s.ink, 0.85 + 0.15 * hover),
    };
    p.galley(Pos2::new(r.center().x - g.size().x / 2.0, r.center().y - g.size().y / 2.0 - 1.5), g, ink);
    resp
}

/// Draws the rail; returns what the user asked for. `scoped`: the engine knows
/// scenes that restore routes.
pub fn show(
    ui: &mut egui::Ui,
    state: &State,
    bar: &mut SceneBar,
    skin: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    scoped: bool,
) -> Vec<Edit> {
    let routes = scoped.then_some(&state.scene_routes);
    let mut edits = Vec::new();
    ui.add_enabled_ui(editable, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (r, _) = ui.allocate_exact_size(Vec2::new(58.0, paint::PILL_H), egui::Sense::hover());
            paint::etched_text(
                ui.painter(),
                r.left_center() + Vec2::new(4.0, 0.0),
                Align2::LEFT_CENTER,
                "SCENES",
                skin,
                skin.ground_ink,
                10.5,
                true,
                0.16,
                0.7,
            );
            if state.scenes.is_empty() && !bar.adding {
                let (r, _) = ui.allocate_exact_size(Vec2::new(300.0, paint::PILL_H), egui::Sense::hover());
                paint::etched_text(
                    ui.painter(),
                    r.left_center(),
                    Align2::LEFT_CENTER,
                    "Save the current mix as a scene to recall it later",
                    skin,
                    skin.ground_ink,
                    11.5,
                    false,
                    0.0,
                    0.55,
                );
            }
            for s in &state.scenes {
                let current = state.current_scene.as_deref() == Some(s.name.as_str());
                let label = format!("Scene {}", s.name);
                // There and back while it glides: how far it has come is the engine's.
                let run = (current && state.morphing).then(|| motion.pulse(0.7));
                let r = pad(ui, &s.name, &label, current, run, skin);
                let r = r.on_hover_text(format!(
                    "Recall (glides over {:.1} s) \u{b7} {} routes, {} plugin settings \u{b7} right-click for more",
                    s.morph_ms as f32 / 1000.0,
                    s.routes,
                    s.params
                ));
                if r.clicked() {
                    edits.push(Edit::RecallScene { name: s.name.clone() });
                }
                egui::Popup::context_menu(&r).frame(desk::menu_frame()).show(|ui| {
                    desk::unfold(ui, |ui| {
                        if desk::item(ui, Some(Icon::Fader), "Update with the current mix", false).clicked() {
                            edits.push(Edit::SaveScene { name: s.name.clone(), morph_ms: s.morph_ms });
                            ui.close();
                        }
                        let mut secs = s.morph_ms as f32 / 1000.0;
                        ui.horizontal(|ui| {
                            ui.label("Morph");
                            let d =
                                desk::drag(ui, DragValue::new(&mut secs).range(0.0..=10.0).speed(0.05).suffix(" s"));
                            if d.changed() {
                                edits.push(Edit::SetSceneMorph { name: s.name.clone(), morph_ms: ms(secs) });
                            }
                        });
                        // An engine that cannot say how a scene recalls is not asked.
                        if let Some(routes) = routes {
                            let mut restore = routes.contains(&s.name);
                            let hint = "Recalling it also makes the routes it holds and removes the others. \
                                    Off: it only sets routes that are there.";
                            if desk::check(ui, &mut restore, "Restores routes").on_hover_text(hint).changed() {
                                edits.push(Edit::SetSceneRoutes { name: s.name.clone(), restore });
                                ui.close();
                            }
                        }
                        if desk::item(ui, Some(Icon::Close), "Delete", false).clicked() {
                            edits.push(Edit::DeleteScene { name: s.name.clone() });
                            ui.close();
                        }
                    })
                });
            }
            if state.morphing {
                let k = 0.5 + 0.5 * motion.pulse(1.0);
                let (r, l) = ui.allocate_exact_size(Vec2::new(80.0, paint::PILL_H), egui::Sense::hover());
                l.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, "morphing\u{2026}"));
                paint::etched_text(
                    ui.painter(),
                    r.left_center(),
                    Align2::LEFT_CENTER,
                    "MORPHING",
                    skin,
                    skin.accent,
                    10.5,
                    true,
                    0.14,
                    k,
                );
            }
            ui.add_space(6.0);
            if bar.adding {
                desk::text(
                    ui,
                    TextEdit::singleline(&mut bar.name)
                        .margin(desk::FIELD)
                        .hint_text("Scene name")
                        .desired_width(120.0),
                );
                desk::drag(
                    ui,
                    DragValue::new(&mut bar.morph_s).range(0.0..=10.0).speed(0.05).prefix("morph ").suffix(" s"),
                );
                let name = bar.name.trim().to_string();
                let ok = !name.is_empty();
                let save = ui.add_enabled_ui(ok, |ui| paint::pill_labeled(ui, "Save", "Save scene", skin)).inner;
                if save.clicked() && ok {
                    edits.push(Edit::SaveScene { name, morph_ms: ms(bar.morph_s) });
                    bar.adding = false;
                    bar.name.clear();
                }
                if paint::pill_labeled(ui, "Cancel", "Cancel", skin).clicked() {
                    bar.adding = false;
                }
            } else if paint::pill_labeled(ui, "+ Scene", "+ Scene", skin).clicked() {
                bar.adding = true;
            }
        });
    });
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::skins::Finish;
    use confluence_api::{EngineStatus, SceneInfo, State};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    fn state(current: Option<&str>, morphing: bool) -> State {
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
            scenes: ["Verse", "Chorus"]
                .iter()
                .map(|n| SceneInfo { name: (*n).into(), morph_ms: 1500, routes: 2, params: 0 })
                .collect(),
            current_scene: current.map(String::from),
            morphing,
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
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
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

    fn harness(st: State) -> Harness<'static, (SceneBar, Vec<Edit>, Motion)> {
        let skin = GearSkin::preset(Finish::Graphite);
        Harness::new_ui_state(
            move |ui, (bar, edits, motion): &mut (SceneBar, Vec<Edit>, Motion)| {
                motion.begin_frame(ui.ctx());
                edits.extend(show(ui, &st, bar, &skin, motion, true, true));
                motion.end_frame(ui.ctx());
            },
            (SceneBar::default(), Vec::new(), Motion::default()),
        )
    }

    #[test]
    fn clicking_a_scene_recalls_it() {
        let mut h = harness(state(Some("Verse"), false));
        h.run();
        h.get_by_label("Scene Chorus").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::RecallScene { name: "Chorus".into() }]);
    }

    #[test]
    fn the_current_mix_is_saved_as_a_new_scene() {
        let mut h = harness(state(None, false));
        h.run();
        h.get_by_label("+ Scene").click();
        h.run();
        {
            let bar = &mut h.state_mut().0;
            bar.name = "Bridge".into();
            bar.morph_s = 2.5;
        }
        h.run();
        h.get_by_label("Save scene").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::SaveScene { name: "Bridge".into(), morph_ms: 2500 }]);
        assert!(h.query_by_label("Save scene").is_none(), "the form closes");
    }

    #[test]
    fn a_scene_is_updated_or_deleted_from_its_menu() {
        let mut h = harness(state(None, false));
        h.run();
        h.get_by_label("Scene Verse").click_secondary();
        h.run();
        h.get_by_label("Delete").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::DeleteScene { name: "Verse".into() }]);
        h.get_by_label("Scene Chorus").click_secondary();
        h.run();
        h.get_by_label("Update with the current mix").click();
        h.run();
        assert_eq!(h.state().1[1], Edit::SaveScene { name: "Chorus".into(), morph_ms: 1500 });
    }

    #[test]
    fn a_scenes_menu_says_whether_it_restores_routes() {
        let mut st = state(None, false);
        st.scene_routes = vec!["Verse".into()];
        let mut h = harness(st);
        h.run();
        h.get_by_label("Scene Verse").click_secondary();
        h.run();
        h.get_by_label("Restores routes").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::SetSceneRoutes { name: "Verse".into(), restore: false }]);
    }

    #[test]
    fn a_morph_in_progress_is_shown() {
        let mut h = harness(state(Some("Chorus"), true));
        h.run_steps(3); // the pulse keeps asking for frames
        assert!(h.query_by_label_contains("morphing").is_some());
    }
}
