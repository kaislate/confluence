use std::collections::{BTreeMap, HashMap};

use confluence_api::{
    BusRef, ClockRole, DeviceInfo, EngineStatus, MeterFrame, PointState, PositionState, PositionStatus, SceneInfo,
    SlotHealth, SlotState, State,
};
use eframe::egui::{self, Pos2, Rect, Vec2};

use super::canvas::Item;
use super::patch::CableId;
use super::*;
use crate::commands::Edit;
use crate::gear::motion::Motion;
use crate::gear::skins::{self, GearSkin};
use crate::matrix::Selection;

fn slot(id: u32, name: &str, first_in: u32, ins: u32, first_out: u32, outs: u32) -> SlotState {
    SlotState {
        id,
        name: name.into(),
        device: String::new(),
        role: ClockRole::Soft,
        online: true,
        first_input: first_in,
        inputs: ins,
        first_output: first_out,
        outputs: outs,
        color: None,
        input_names: Vec::new(),
        output_names: Vec::new(),
        label: None,
        input_labels: Vec::new(),
        output_labels: Vec::new(),
    }
}

fn bus(id: u32, name: &str, first_in: u32, ins: u32, first_out: u32, outs: u32) -> SlotState {
    SlotState { device: confluence_api::BUS_DEVICE.into(), ..slot(id, name, first_in, ins, first_out, outs) }
}

fn position(pos: &str, slots: &[u32], status: PositionStatus, master: bool) -> PositionState {
    PositionState {
        pos: pos.parse().unwrap(),
        status,
        device: None,
        shape: None,
        daw: None,
        master,
        color: None,
        slots: slots.to_vec(),
    }
}

fn point(input: u32, output: u32) -> PointState {
    PointState { input, output, gain_db: 0.0, mute: false, invert: false }
}

pub(crate) fn state(slots: Vec<SlotState>, points: Vec<PointState>, positions: Vec<PositionState>) -> State {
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
        slots,
        points,
        devices: Vec::<DeviceInfo>::new(),
        notices: Vec::new(),
        plugins: Vec::new(),
        bad_plugins: Vec::new(),
        bus_plugins: Vec::new(),
        scenes: Vec::<SceneInfo>::new(),
        current_scene: None,
        morphing: false,
        midi_inputs: Vec::new(),
        midi_bindings: Vec::new(),
        midi_learning: None,
        scripts: Vec::new(),
        peers: Vec::new(),
        positions,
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
        library: Default::default(),
        playing: Default::default(),
        bus_chains: Vec::new(),
        bus_controls: Vec::new(),
        control_bindings: Vec::new(),
        control_learning: None,
    }
}

fn views<'a>(s: &'a State, health: &'a [SlotHealth], meters: Option<&'a MeterFrame>) -> Views<'a> {
    #[allow(clippy::type_complexity)]
    static NONE: std::sync::OnceLock<(
        HashMap<(u32, u32), f64>,
        HashMap<(u32, u32, u32), f64>,
        BTreeMap<String, [f32; 2]>,
        std::collections::BTreeSet<String>,
        crate::rack_screen::stock::LocalLibrary,
    )> = std::sync::OnceLock::new();
    let none = NONE.get_or_init(Default::default);
    Views {
        state: s,
        points: &s.points,
        health,
        meters,
        effect_levels: &[],
        loads: &[],
        notes: &[],
        pending: &none.0,
        fx_pending: &none.1,
        palette: &skins::DEVICE_PALETTE,
        selection: Selection::None,
        editable: true,
        patching: true,
        taking: true,
        builtins: true,
        places: &none.2,
        hidden: &none.3,
        shelf: false,
        library: &none.4,
        taken: &[],
        silent: false,
    }
}

fn health(id: u32, lost: bool) -> SlotHealth {
    SlotHealth {
        id,
        underruns: 0,
        overruns: 0,
        fill_frames: 100.0,
        target_frames: 128.0,
        device_ppm: 0.0,
        correction_ppm: 0.0,
        device_lost: lost,
        device_faults: 0,
        driver_requests: 0,
        attached: None,
        idle_note: None,
        net: None,
    }
}

#[test]
fn the_flow_has_a_node_per_direction_and_a_bus_in_the_middle() {
    let slots = vec![slot(1, "In", 0, 2, 0, 0), bus(2, "Verb", 2, 2, 2, 2), slot(3, "Out", 0, 0, 4, 2)];
    let s = state(slots, vec![point(0, 2), point(2, 4)], vec![]);
    let f = flow(&s);
    assert_eq!((f.inputs.len(), f.buses.len(), f.outputs.len(), f.edges.len()), (1, 1, 1, 2));
    assert_eq!(f.buses[0].ports.len(), 4, "two returns and two sends");
    let words: Vec<&str> = f.buses[0].ports.iter().map(|p| p.label.split(' ').next().unwrap()).collect();
    assert_eq!(words, ["return", "return", "send", "send"]);
    assert!(f.inputs[0].ports.iter().all(|p| p.input_side));
    assert!(f.outputs[0].ports.iter().all(|p| !p.input_side));
}

#[test]
fn the_path_highlight_follows_a_cell_or_a_slot() {
    let slots = vec![slot(1, "In", 0, 2, 0, 0), bus(2, "Verb", 2, 2, 2, 2), slot(3, "Out", 0, 0, 4, 2)];
    let s = state(slots, vec![point(0, 2), point(2, 4)], vec![]);
    let cell = Selection::Cell { input: 0, output: 2 };
    assert!(edge_on_path(&s, &cell, 0, 2));
    assert!(!edge_on_path(&s, &cell, 2, 4));
    assert!(node_on_path(&s, &cell, 1), "the input node");
    assert!(node_on_path(&s, &cell, 2), "the bus");
    assert!(!node_on_path(&s, &cell, 3), "not the unrelated output");
    let at_bus = Selection::Slot(2);
    assert!(edge_on_path(&s, &at_bus, 0, 2) && edge_on_path(&s, &at_bus, 2, 4));
    assert!(node_on_path(&s, &at_bus, 2));
    assert!(!edge_on_path(&s, &Selection::None, 0, 2));
    let block = Selection::Block { inputs: (0, 2), outputs: (2, 3) };
    assert!(edge_on_path(&s, &block, 0, 2));
    assert!(!edge_on_path(&s, &block, 2, 4));
}

#[test]
fn a_bus_nothing_feeds_or_uses_is_two_issues() {
    let slots = vec![slot(1, "In", 0, 1, 0, 0), bus(2, "Verb", 1, 1, 2, 1), slot(3, "Out", 0, 0, 3, 1)];
    let s = state(slots, vec![], vec![]);
    let v = views(&s, &[], None);
    let list = issues(&v);
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(list.iter().any(|i| i.title.contains("nothing sends to it")), "{list:?}");
    assert!(list.iter().any(|i| i.title.contains("return goes nowhere")), "{list:?}");
    // An instrument makes its own sound.
    let mut s = s;
    s.playing.instruments = vec![(2, 0)];
    let list = issues(&views(&s, &[], None));
    assert!(list.len() == 1 && list[0].title.contains("return goes nowhere"), "{list:?}");
    // A send in and a return out: both quiet.
    let slots = vec![slot(1, "In", 0, 1, 0, 0), bus(2, "Verb", 1, 1, 2, 1), slot(3, "Out", 0, 0, 3, 1)];
    let s = state(slots, vec![point(0, 2), point(1, 3)], vec![]);
    assert!(issues(&views(&s, &[], None)).is_empty());
}

#[test]
fn a_daw_that_is_not_open_lights_no_lamp_but_a_missing_device_does() {
    let slots = || vec![slot(1, "In", 0, 1, 0, 0), slot(2, "Out", 0, 0, 1, 1)];
    let ps = vec![position("vasio:A", &[2], PositionStatus::On { online: false }, false)];
    let s = state(slots(), vec![point(0, 1)], ps);
    let v = views(&s, &[], None);
    assert!(issues(&v).iter().any(|i| i.id == "route:0:1"), "it is in the list all the same");
    assert_eq!(super::model::ailing(&v), (0, false));
    let mut away = slots();
    away[1].online = false;
    let s = state(away, vec![point(0, 1)], vec![]);
    assert_eq!(super::model::ailing(&views(&s, &[], None)), (1, false));
}

#[test]
fn a_route_to_a_switched_off_device_offers_turning_it_on() {
    let slots = vec![slot(1, "In", 0, 1, 0, 0), slot(2, "Out", 0, 0, 1, 1)];
    let ps = vec![position("win-out:1", &[2], PositionStatus::Disabled, false)];
    let s = state(slots, vec![point(0, 1)], ps);
    let list = issues(&views(&s, &[], None));
    let route = list.iter().find(|i| i.id == "route:0:1").unwrap();
    assert!(route.detail.contains("disabled"), "{route:?}");
    assert_eq!(route.fix, Some(IssueFix::Edit(Edit::SetEnabled { pos: "win-out:1".parse().unwrap(), on: true })));
    // An offline device has no switch here: the route is what can go.
    let slots = vec![slot(1, "In", 0, 1, 0, 0), SlotState { online: false, ..slot(2, "Out", 0, 0, 1, 1) }];
    let s = state(slots, vec![point(0, 1)], vec![]);
    let list = issues(&views(&s, &[], None));
    let route = list.iter().find(|i| i.id == "route:0:1").unwrap();
    assert!(route.detail.contains("offline"), "{route:?}");
    assert_eq!(route.fix, Some(IssueFix::Edit(Edit::RemovePoint { input: 0, output: 1 })));
}

#[test]
fn clipped_channels_offer_clearing_the_clip() {
    let slots = vec![slot(1, "In", 0, 2, 0, 0)];
    let s = state(slots, vec![], vec![]);
    let m = MeterFrame {
        inputs: vec![[200, 120], [10, 5]],
        outputs: vec![],
        first_input: 0,
        first_output: 0,
        clipped_in: vec![0],
        clipped_out: vec![],
    };
    let list = issues(&views(&s, &[], Some(&m)));
    let clip = list.iter().find(|i| i.id == "clip:1").unwrap();
    assert!(clip.title.contains("1 input clipped"), "{clip:?}");
    assert_eq!(clip.fix, Some(IssueFix::Edit(Edit::ClearClip)));
}

#[test]
fn outputs_rank_by_availability_and_health_with_the_master_marked() {
    let slots = vec![slot(1, "Daw", 0, 2, 0, 2), slot(2, "Game", 0, 0, 2, 2), slot(3, "Master", 0, 0, 4, 2)];
    let ps = vec![
        position("vasio:A", &[1], PositionStatus::On { online: true }, false),
        position("win-out:1", &[2], PositionStatus::Filled { online: true }, false),
        position("asio:1", &[3], PositionStatus::Filled { online: true }, true),
    ];
    let hs = vec![health(1, false), health(2, true), health(3, false)];
    let s = state(slots, vec![point(0, 2), point(1, 3), point(0, 4)], ps);
    let list = ranked_outputs(&views(&s, &hs, None));
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].pos.label(), "ASIO 1", "a lost device ranks below healthy ones");
    assert!(list[0].master, "the master choice is on its row");
    assert_eq!(list.last().unwrap().pos.label(), "WIN OUT 1");
    assert!(list.iter().find(|o| o.pos.label() == "WIN OUT 1").unwrap().health.contains("DEVICE LOST"));
    // Routes are counted into the position's output range.
    assert_eq!(list.iter().find(|o| o.pos.label() == "VASIO A").unwrap().routes, 0);
    assert_eq!(list.iter().find(|o| o.pos.label() == "WIN OUT 1").unwrap().routes, 2);
    assert_eq!(list.iter().find(|o| o.pos.label() == "ASIO 1").unwrap().routes, 1);
}

#[test]
fn a_master_with_no_device_still_has_its_row() {
    let s = State {
        positions: vec![position("asio:2", &[], PositionStatus::Empty, true)],
        ..state(vec![], vec![], vec![])
    };
    let list = ranked_outputs(&views(&s, &[], None));
    assert_eq!(list.len(), 1);
    assert!(list[0].master && list[0].slots.is_empty());
    assert_eq!(list[0].status, "EMPTY");
}

#[test]
fn a_drag_is_only_a_route_between_an_input_and_an_output() {
    let slots = vec![slot(1, "In", 0, 2, 0, 0), bus(2, "Verb", 2, 2, 2, 2), slot(3, "Out", 0, 0, 4, 2)];
    let s = state(slots, vec![], vec![]);
    assert_eq!(
        route_edit(&s, true, 0, false, 4),
        Some(Edit::SetPoint { input: 0, output: 4, gain_db: 0.0, mute: false, invert: false })
    );
    assert_eq!(route_edit(&s, false, 4, true, 0), route_edit(&s, true, 0, false, 4), "either direction");
    assert_eq!(route_edit(&s, true, 0, true, 1), None, "input to input");
    assert_eq!(route_edit(&s, false, 4, false, 5), None, "output to output");
    assert!(can_route(&s, 2, 2).is_err(), "a bus cannot feed itself");
    assert!(can_route(&s, 0, 2).is_ok(), "a send into a bus is fine");
    // An existing route keeps its values.
    let s = state(
        vec![slot(1, "In", 0, 1, 0, 0), slot(3, "Out", 0, 0, 1, 1)],
        vec![PointState { input: 0, output: 1, gain_db: -6.0, mute: true, invert: true }],
        vec![],
    );
    assert_eq!(
        route_edit(&s, true, 0, false, 1),
        Some(Edit::SetPoint { input: 0, output: 1, gain_db: -6.0, mute: true, invert: true })
    );
    let _ = BusRef::Id(1);
}

// The canvas, drawn headlessly.

struct Desk {
    ctx: egui::Context,
    st: ScreenState,
    motion: Motion,
    time: f64,
}

impl Desk {
    fn new() -> Desk {
        let ctx = egui::Context::default();
        crate::gear::install_fonts(&ctx);
        Desk { ctx, st: ScreenState::default(), motion: Motion::default(), time: 0.0 }
    }

    fn frame(&mut self, v: &Views, events: Vec<egui::Event>) -> (egui::FullOutput, Vec<FlowAction>) {
        self.time += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut out = self.ctx.clone().run_ui(input, |ui| {
            self.motion.begin_frame(ui.ctx());
            let skin = GearSkin::preset(skins::Finish::Graphite);
            actions = show(ui, v, &skin, &mut self.st, &mut self.motion);
        });
        out.textures_delta.clear(); // there is no painter to give them to
        (out, actions)
    }

    fn frames(&mut self, v: &Views, n: usize) {
        for _ in 0..n {
            self.frame(v, vec![]);
        }
    }
}

fn levels(db: &[f32]) -> MeterFrame {
    MeterFrame {
        inputs: db.iter().map(|d| [confluence_api::meter_byte(*d); 2]).collect(),
        outputs: vec![],
        first_input: 0,
        first_output: 0,
        clipped_in: vec![],
        clipped_out: vec![],
    }
}

fn two_devices(points: Vec<PointState>) -> State {
    state(vec![slot(1, "In", 0, 2, 0, 0), slot(2, "Out", 0, 0, 0, 2)], points, vec![])
}

const PAIR: CableId = CableId { input: 0, output: 0, stereo: true };

#[test]
fn the_bench_asks_for_frames_only_while_signal_passes() {
    let s = two_devices(vec![point(0, 0), PointState { mute: true, ..point(1, 1) }]);
    let mut d = Desk::new();
    d.frames(&views(&s, &[], None), 120); // everything has arrived
    assert!(!d.motion.active() && !d.st.flowing(), "no meters: still");
    d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY, f32::NEG_INFINITY]))), 3);
    assert!(!d.motion.active(), "silence: still");
    d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY, -6.0]))), 90);
    assert!(!d.st.flowing(), "signal on a muted route only: nothing travels");
    let loud = levels(&[-6.0, -6.0]);
    d.frames(&views(&s, &[], Some(&loud)), 3);
    assert!(d.motion.active() && d.st.flowing());
    // It falls away and comes to rest.
    d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY; 2]))), 300);
    assert!(!d.motion.active() && !d.st.flowing());
}

#[test]
fn with_reduced_motion_nothing_travels_and_everything_is_there_at_once() {
    let s = two_devices(vec![point(0, 0)]);
    let mut d = Desk::new();
    d.motion.reduce = true;
    d.frames(&views(&s, &[], None), 2);
    assert!(!d.motion.active() && d.st.settled(), "no arrivals to wait for");
    d.frames(&views(&s, &[], Some(&levels(&[-6.0, -6.0]))), 3);
    assert!(!d.st.flowing(), "the level shows, but no light travels");
}

#[test]
fn a_click_on_a_cable_selects_the_pair_and_delete_cuts_it_in_one_step() {
    let s = two_devices(vec![point(0, 0), point(1, 1)]);
    let mut d = Desk::new();
    let v = views(&s, &[], None);
    d.frames(&v, 90);
    let at = d.ctx.read_response(egui::Id::new(("flow-edge", 0u32, 0u32))).expect("the cable").rect.center();
    let click = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    d.frame(&v, vec![egui::Event::PointerMoved(at)]);
    d.frames(&v, 2);
    d.frame(&v, vec![click(true)]);
    let (_, actions) = d.frame(&v, vec![click(false)]);
    assert!(d.st.picked().contains(&Item::Cable(PAIR)), "{:?}", d.st.picked());
    assert_eq!(actions, [FlowAction::Select(Selection::Cell { input: 0, output: 0 })]);
    let v = Views { selection: Selection::Cell { input: 0, output: 0 }, ..views(&s, &[], None) };
    let del = egui::Event::Key {
        key: egui::Key::Delete,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    let (_, actions) = d.frame(&v, vec![del]);
    let cut = |c| Edit::RemovePoint { input: c, output: c };
    let whole = FlowAction::Together { label: "deleting a cable".into(), edits: vec![cut(0), cut(1)] };
    assert!(actions.contains(&whole), "{actions:?}");
}

#[test]
fn hidden_devices_are_known_by_their_place_and_an_emptied_place_forgets() {
    let slots = vec![slot(1, "In", 0, 2, 0, 0), bus(2, "Verb", 2, 2, 2, 2), slot(3, "Out", 0, 0, 4, 2)];
    let on = PositionStatus::Filled { online: true };
    let places = vec![position("win-in:1", &[1], on, false), position("win-out:1", &[3], on, false)];
    let mut s = state(slots, vec![point(0, 2)], places);
    let none = std::collections::BTreeSet::new();
    let gone = hidden::with(&s, &none, &[1, 2, 3], true);
    assert_eq!(gone.iter().collect::<Vec<_>>(), ["pos:win-in:1", "pos:win-out:1"], "a bus stays");
    assert_eq!(hidden::slots(&s, &gone), [1, 3].into());
    assert_eq!(hidden::idle(&views(&s, &[], None)), [3], "nothing goes to the output");
    let v = Views { hidden: &gone, ..views(&s, &[], None) };
    assert_eq!(hidden::list(&v), [1, 3]);
    assert!(hidden::idle(&v).is_empty(), "what is hidden is not offered again");
    assert_eq!(hidden::with(&s, &gone, &[1], false).len(), 1);
    assert_eq!(hidden::pruned(&s, &gone), None);
    s.positions[1].status = PositionStatus::Empty;
    let left = hidden::pruned(&s, &gone).expect("one less");
    assert_eq!(left.iter().collect::<Vec<_>>(), ["pos:win-in:1"]);
}

#[test]
fn a_hidden_device_leaves_a_stub_and_select_all_leaves_its_cables_alone() {
    let mut s = two_devices(vec![point(0, 0), point(1, 1)]);
    s.slots.push(slot(3, "More", 0, 0, 2, 2));
    s.points.push(point(0, 2));
    let gone = [s.slots[1].color_key()].into();
    let mut d = Desk::new();
    let v = Views { hidden: &gone, ..views(&s, &[], None) };
    d.frames(&v, 60);
    assert!(d.ctx.read_response(egui::Id::new(("flow-stub", true, 0u32, 2u32))).is_some(), "the pair's stub");
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let ctrl = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
    d.frame(&v, vec![key(egui::Key::A, ctrl)]);
    let cables: Vec<_> = d.st.picked().iter().filter(|i| matches!(i, Item::Cable(_))).collect();
    assert_eq!(cables, [&Item::Cable(CableId { input: 0, output: 2, stereo: false })]);
}

/// A desk of `n` routes: eight devices of 16 in and 16 out.
fn big(n: u32) -> State {
    let slots = (0..8).flat_map(|i| [slot(i + 1, "In", i * 16, 16, 0, 0), slot(i + 11, "Out", 0, 0, i * 16, 16)]);
    let points = (0..n).map(|k| point((k * 7) % 128, (k * 7 / 128 + k * 5) % 128)).collect();
    state(slots.collect(), points, vec![])
}

/// What a frame costs with 1,000 sounding routes. Run in release:
///     cargo test --release -p confluence-app --lib river_cost -- --ignored --nocapture
#[test]
#[ignore = "a measurement, not a check"]
fn river_cost_of_a_thousand_routes() {
    let m = levels(&[-12.0; 128]);
    for (what, n, loud, select) in [
        ("no routes", 0, true, Selection::None),
        ("1000 silent", 1000, false, Selection::None),
        ("1000 sounding", 1000, true, Selection::None),
        ("1000 sounding, all selected", 1000, true, Selection::Block { inputs: (0, 128), outputs: (0, 128) }),
    ] {
        for lit in [false, true] {
            let s = big(n);
            let v = Views { selection: select, ..views(&s, &[], loud.then_some(&m)) };
            let mut d = Desk::new();
            if lit {
                crate::gear::lit::enable(&d.ctx, eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
            }
            d.frames(&v, 60);
            let (mut ui, mut tess, mut verts) = (vec![], vec![], 0);
            const N: usize = 100;
            for _ in 0..N {
                let t = std::time::Instant::now();
                let (out, _) = d.frame(&v, vec![]);
                ui.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = std::time::Instant::now();
                let prims = d.ctx.tessellate(out.shapes, 1.0);
                tess.push(t.elapsed().as_secs_f64() * 1000.0);
                verts = prims
                    .iter()
                    .map(|p| match &p.primitive {
                        egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                        _ => 0,
                    })
                    .sum();
            }
            // The middle frame and the best one: a busy machine spoils a mean.
            ui.sort_by(f64::total_cmp);
            tess.sort_by(f64::total_cmp);
            println!(
                "{what}, lit {lit}: ui {:.2} ms (best {:.2}), tessellate {:.2} ms (best {:.2}), {verts} vertices",
                ui[N / 2],
                ui[0],
                tess[N / 2],
                tess[0]
            );
        }
    }
}
