//! Every faceplate, drawn and worked without an engine.

use super::*;
use crate::gear::skins::Finish;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

struct Bay {
    effect: &'static EffectInfo,
    params: Vec<ParamState>,
    memory: Memory,
    motion: Motion,
    levels: Levels,
    changes: Vec<Change>,
    width: f32,
    finish: Finish,
}

impl Bay {
    fn new(effect: &str) -> Bay {
        let effect = confluence_builtin::effect(effect).unwrap();
        Bay {
            effect,
            params: effect.params.iter().map(|s| s.state(s.default)).collect(),
            memory: Memory::default(),
            motion: Motion::default(),
            levels: Levels::SILENT,
            changes: Vec::new(),
            width: 760.0,
            finish: Finish::Graphite,
        }
    }

    fn harness(self) -> Harness<'static, Bay> {
        Harness::builder().with_size([self.width + 20.0, 520.0]).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, bay: &mut Bay| {
                bay.motion.begin_frame(ui.ctx());
                let skin = GearSkin::preset(bay.finish);
                let unit = Unit {
                    key: (0, 7),
                    name: bay.effect.display,
                    vendor: bay.effect.vendor,
                    path: "",
                    id: "",
                    effect: Some(bay.effect),
                    params: Cow::Borrowed(&bay.params),
                    status: &PluginStatus::Running,
                    latency: 0,
                    has_editor: false,
                    editor_open: false,
                    place: None,
                    wires: None,
                };
                let mut bench = Bench { skin: &skin, motion: &mut bay.motion, sample_rate: 48_000.0 };
                let changes = show(ui, bay.width, &unit, bay.levels, &mut bay.memory, &mut bench);
                // The engine's part: what was set is what is shown next.
                for c in &changes {
                    if let Change::Set { param, value } = c {
                        let spec = &bay.effect.params[*param as usize];
                        bay.params[*param as usize] = spec.state(spec.clamp(*value));
                    }
                }
                bay.changes.extend(changes);
                bay.motion.end_frame(ui.ctx());
            },
            self,
        )
    }
}

#[test]
fn every_plate_draws_in_every_finish_idle_and_with_signal() {
    for e in confluence_builtin::effects() {
        for (finish, width) in [(Finish::Graphite, 760.0), (Finish::Candy, 420.0), (Finish::Silver, 1_100.0)] {
            let mut h = Bay { width, finish, ..Bay::new(e.name) }.harness();
            h.run_steps(2);
            h.state_mut().levels = Levels { input: -12.0, output: -14.0 };
            h.run_steps(5);
            assert!(h.state().changes.is_empty(), "{} changes nothing on its own", e.name);
            assert!(h.query_by_label(&format!("{} faceplate", e.display)).is_some(), "{}", e.name);
        }
    }
}

#[test]
fn every_control_is_announced_by_its_parameter() {
    for e in confluence_builtin::effects() {
        let mut h = Bay::new(e.name).harness();
        h.run_steps(2);
        for s in e.params.iter().filter(|s| !s.read_only) {
            let keys = s.labels.len() > 2 && s.labels.len() <= 5;
            let what = if keys { format!("{}: {}", s.name, s.labels[1]) } else { s.name.to_string() };
            assert!(h.query_by_label(&what).is_some(), "{}: {what} is on the plate", e.name);
        }
    }
}

#[test]
fn an_idle_plate_asks_for_no_frames() {
    for e in confluence_builtin::effects() {
        let mut h = Bay::new(e.name).harness();
        h.run_steps(5);
        assert!(!h.state().motion.active(), "{} rests", e.name);
        let made = h.state().memory.curves.made;
        h.run_steps(5);
        assert_eq!(h.state().memory.curves.made, made, "{} keeps its curves", e.name);
        assert_eq!(h.state().memory.pulse.turns, 0.0);
    }
}

#[test]
fn an_lfo_turns_at_its_rate_and_only_with_signal() {
    let mut h = Bay::new("tremolo").harness();
    h.run_steps(30);
    assert_eq!(h.state().memory.pulse.turns, 0.0, "no signal, no movement");
    h.state_mut().levels.input = -10.0;
    h.run_steps(60);
    let turns = h.state().memory.pulse.turns;
    assert!((turns - 5.0).abs() < 0.3, "5 Hz for a second: {turns}");
    h.state_mut().motion.reduce = true;
    h.run_steps(30);
    assert_eq!(h.state().memory.pulse.turns, turns, "reduced motion stands still");
}

fn node_pos(h: &Harness<'static, Bay>, label: &str) -> Pos2 {
    h.get_by_label(label).rect().center()
}

fn drag(h: &mut Harness<'static, Bay>, from: Pos2, by: Vec2, modifiers: egui::Modifiers) {
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
    h.event(egui::Event::PointerMoved(from));
    h.event_modifiers(button(from, true), modifiers);
    h.step();
    for k in 1..=6 {
        h.event_modifiers(egui::Event::PointerMoved(from + by * (k as f32 / 6.0)), modifiers);
        h.step();
    }
    h.event_modifiers(button(from + by, false), modifiers);
    h.run_steps(3);
}

#[test]
fn a_knob_drags_finely_with_shift_and_resets_on_a_double_click() {
    let mut h = Bay::new("compressor").harness();
    h.run_steps(2);
    let at = node_pos(&h, "Makeup");
    drag(&mut h, at, Vec2::new(0.0, -60.0), egui::Modifiers::NONE);
    let coarse = h.state().params[5].value;
    assert!(coarse > 5.0, "up is more: {coarse}");
    h.get_by_label("Makeup").click();
    h.get_by_label("Makeup").click();
    h.run_steps(3);
    assert_eq!(h.state().params[5].value, 0.0, "back to its default");
    // Long enough ago not to be another click.
    h.run_steps(60);
    drag(&mut h, at, Vec2::new(0.0, -60.0), egui::Modifiers::SHIFT);
    let fine = h.state().params[5].value;
    assert!(fine > 0.0 && fine < coarse / 5.0, "a tenth of the way: {fine} against {coarse}");
}

#[test]
fn the_wheel_turns_a_knob_a_step_at_a_time() {
    let mut h = Bay::new("chorus").harness();
    h.run_steps(2);
    let wheel = |h: &mut Harness<'static, Bay>, label: &str, y: f32| {
        let at = node_pos(h, label);
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
        });
        h.run_steps(30);
    };
    wheel(&mut h, "Voices", 41.0);
    assert_eq!(h.state().params[3].value, 3.0, "one click, one voice");
    wheel(&mut h, "Voices", -82.0);
    assert_eq!(h.state().params[3].value, 1.0);
    let depth = h.state().params[1].value;
    wheel(&mut h, "Depth", 40.0);
    assert!((h.state().params[1].value - depth - 2.0).abs() < 0.2, "{}", h.state().params[1].value);
}

#[test]
fn a_value_is_typed_where_it_is_read() {
    let mut h = Bay::new("morphing-ladder").harness();
    h.run_steps(2);
    h.get_by_label("Type Cutoff").click();
    h.run_steps(3);
    let field = h.get_by(|n| n.role() == egui::accesskit::Role::TextInput);
    field.type_text("2.5k");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().params[0].value, 2_500.0);
    h.get_by_label("Type Cutoff").click();
    h.run_steps(3);
    h.get_by(|n| n.role() == egui::accesskit::Role::TextInput).type_text("90");
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().params[0].value, 2_500.0, "Escape keeps the old one");
}

#[test]
fn keys_choose_and_a_latch_latches() {
    let mut h = Bay::new("drive").harness();
    h.run_steps(2);
    h.get_by_label("Type: Fuzz").click();
    h.run_steps(3);
    assert_eq!(h.state().params[0].text, "Fuzz");
    let mut h = Bay::new("membrane-reverb").harness();
    h.run_steps(2);
    h.get_by_label("Freeze").click();
    h.run_steps(3);
    assert_eq!(h.state().params[4].value, 1.0);
    h.get_by_label("Freeze").click();
    h.run_steps(3);
    assert_eq!(h.state().params[4].value, 0.0);
}

#[test]
fn an_equalizer_band_is_dragged_on_its_curve() {
    let mut h = Bay::new("equalizer").harness();
    h.run_steps(2);
    let at = node_pos(&h, "Bell 2 handle");
    drag(&mut h, at, Vec2::new(70.0, -40.0), egui::Modifiers::NONE);
    let (hz, db) = (h.state().params[6].value, h.state().params[7].value);
    assert!(hz > 1_500.0 && db > 5.0, "to the right and up: {hz} Hz, {db} dB");
    assert_eq!(h.state().params[3].value, 250.0, "its neighbour stays");
    let moved = node_pos(&h, "Bell 2 handle");
    assert!((moved - at - Vec2::new(70.0, -40.0)).length() < 3.0, "it stays under the pointer: {moved:?}");
}

#[test]
fn a_threshold_line_and_a_crosspoint_are_dragged_on_their_screens() {
    let mut h = Bay::new("limiter").harness();
    h.run_steps(2);
    let line = h.get_by_label("Ceiling line").rect();
    drag(&mut h, line.center(), Vec2::new(0.0, 20.0), egui::Modifiers::NONE);
    assert!(h.state().params[1].value < -5.0, "down is less: {}", h.state().params[1].value);
    let mut h = Bay::new("matrix-mutator").harness();
    h.run_steps(2);
    let at = node_pos(&h, "2\u{2192}1");
    drag(&mut h, at, Vec2::new(0.0, -40.0), egui::Modifiers::NONE);
    assert!(h.state().params[1].value > 20.0, "lane 2 into lane 1: {}", h.state().params[1].value);
}

#[test]
fn a_screen_reader_sets_a_knob_and_hears_the_tuner() {
    use egui::accesskit::{Action, ActionData, ActionRequest};
    let mut h = Bay::new("orbit-spatial").harness();
    h.run_steps(2);
    let node = h.get_by_label("Radius");
    let (target_node, target_tree) = node.accesskit_node().locate();
    let data = Some(ActionData::NumericValue(8.0));
    h.event(egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetValue,
        target_node,
        target_tree,
        data,
    }));
    h.run_steps(3);
    assert_eq!(h.state().params[1].value, 8.0);
    let mut bay = Bay::new("tuner");
    bay.params[2] = bay.effect.params[2].state(1.0);
    bay.params[3] = bay.effect.params[3].state(-12.0);
    let mut h = bay.harness();
    h.run_steps(2);
    assert!(h.query_by_label("Note A0, -12 cents").is_some());
}
