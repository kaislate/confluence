//! Wave Link-style diagnostics: the signal path as an editable graph
//! (inputs → insert buses → outputs), the issues the engine's own state really
//! shows, and the outputs ranked by availability and health. Nothing here is
//! invented: every node, edge and issue comes from `State`, the slot health or
//! the meter frame the window already holds.

use std::collections::HashMap;

use confluence_api::{
    byte_db, ClockRole, MeterFrame, PluginStatus, PointState, PosId, PositionState, PositionStatus, SlotHealth,
    SlotState, State,
};
use eframe::egui::{
    self, epaint::Mesh, Align2, Color32, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, WidgetType,
};

use crate::commands::Edit;
use crate::gear::motion::{Curve, Motion, ENTER};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin, AMBER, GREEN, RED};
use crate::grid_view;
use crate::matrix::{point_label, Selection, CELL_DEFAULT};
use crate::river::{self, Course, Current};

// ---------------------------------------------------------------------------
// The graph, derived from State
// ---------------------------------------------------------------------------

/// Which column a node lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Input,
    Bus,
    Output,
}

impl Side {
    fn word(self) -> &'static str {
        match self {
            Side::Input => "input",
            Side::Bus => "bus",
            Side::Output => "output",
        }
    }
}

/// One channel of a node: a route's end.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    /// The engine channel.
    pub channel: u32,
    /// 0-based within the slot.
    pub index: u32,
    /// "1  Kick", "return 2", "send 1".
    pub label: String,
    /// An engine input channel (a device input or a bus return).
    pub input_side: bool,
}

/// A device or bus in the flow.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub slot: u32,
    pub side: Side,
    pub title: String,
    pub subtitle: String,
    pub ports: Vec<Port>,
}

impl Node {
    fn first_channel(&self) -> u32 {
        self.ports.iter().map(|p| p.channel).min().unwrap_or(u32::MAX)
    }
}

/// A route between an input channel and an output channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub input: u32,
    pub output: u32,
    pub gain_db: f32,
    pub mute: bool,
    pub invert: bool,
}

impl Edge {
    fn point(&self) -> PointState {
        PointState {
            input: self.input,
            output: self.output,
            gain_db: self.gain_db,
            mute: self.mute,
            invert: self.invert,
        }
    }
}

/// The whole picture: three columns and the routes between them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Flow {
    pub inputs: Vec<Node>,
    pub buses: Vec<Node>,
    pub outputs: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// A slot's display name: its custom name, else its own.
pub fn node_name(slot: &SlotState) -> String {
    slot.label.clone().unwrap_or_else(|| slot.name.clone())
}

fn port(layout: &crate::matrix::GridLayout, slot: &SlotState, input: bool, k: u32) -> Port {
    let axis = if input { &layout.rows } else { &layout.cols };
    let band = axis.bands.iter().find(|b| b.slot == slot.id);
    let word = match (input, band.is_some_and(|b| b.bus)) {
        (true, false) => "in",
        (true, true) => "return",
        (false, false) => "out",
        (false, true) => "send",
    };
    let label = match band {
        Some(b) => crate::grid_view::channel_text(b, k, word),
        None => format!("{word} {}", k + 1),
    };
    Port {
        channel: if input { slot.first_input + k } else { slot.first_output + k },
        index: k,
        label,
        input_side: input,
    }
}

fn node(slot: &SlotState, side: Side, ports: Vec<Port>) -> Node {
    let (ins, outs) = (slot.inputs, slot.outputs);
    let subtitle = match (ins, outs) {
        (0, o) => format!("{o} out"),
        (i, 0) => format!("{i} in"),
        (i, o) => format!("{i} in \u{b7} {o} out"),
    };
    Node { slot: slot.id, side, title: node_name(slot), subtitle, ports }
}

/// The graph as the current state makes it.
pub fn flow(state: &State) -> Flow {
    let layout = crate::matrix::GridLayout::new(&state.slots, CELL_DEFAULT);
    let mut f = Flow::default();
    for slot in &state.slots {
        if slot.is_bus() {
            let mut ports: Vec<Port> = (0..slot.inputs).map(|k| port(&layout, slot, true, k)).collect();
            ports.extend((0..slot.outputs).map(|k| port(&layout, slot, false, k)));
            f.buses.push(node(slot, Side::Bus, ports));
        } else {
            if slot.inputs > 0 {
                let ports = (0..slot.inputs).map(|k| port(&layout, slot, true, k)).collect();
                f.inputs.push(node(slot, Side::Input, ports));
            }
            if slot.outputs > 0 {
                let ports = (0..slot.outputs).map(|k| port(&layout, slot, false, k)).collect();
                f.outputs.push(node(slot, Side::Output, ports));
            }
        }
    }
    f.inputs.sort_by_key(Node::first_channel);
    f.buses.sort_by_key(|n| n.slot);
    f.outputs.sort_by_key(Node::first_channel);
    f.edges = state
        .points
        .iter()
        .map(|p| Edge { input: p.input, output: p.output, gain_db: p.gain_db, mute: p.mute, invert: p.invert })
        .collect();
    f
}

/// The slot a global channel belongs to.
pub fn channel_slot(state: &State, input: bool, channel: u32) -> Option<&SlotState> {
    state.slots.iter().find(|s| {
        let (first, n) = if input { (s.first_input, s.inputs) } else { (s.first_output, s.outputs) };
        n > 0 && channel >= first && channel < first + n
    })
}

/// The position a slot sits in, if any.
pub fn position_of(state: &State, slot: u32) -> Option<&PositionState> {
    state.positions.iter().find(|p| p.slots.contains(&slot))
}

/// Why a slot cannot carry audio right now: its position's state, or the
/// device missing. `None` while it can.
pub fn unavailable(state: &State, slot: &SlotState) -> Option<(Option<PosId>, &'static str)> {
    let pos = position_of(state, slot.id).map(|p| p.pos);
    if let Some(p) = position_of(state, slot.id) {
        match p.status {
            PositionStatus::Off => return Some((Some(p.pos), "switched off")),
            PositionStatus::Disabled => return Some((Some(p.pos), "disabled")),
            // A VASIO position with no DAW attached carries no audio either;
            // a VAIO with no app using it is its normal idle, not a fault.
            PositionStatus::On { online: false } if p.pos.group == confluence_api::PosGroup::Vasio => {
                return Some((Some(p.pos), "no DAW attached"));
            }
            _ => {}
        }
    }
    (!slot.online).then_some((pos, "offline"))
}

/// Whether a route from `input` to `output` is one the data model allows:
/// one end must be an input channel and the other an output channel, both
/// must exist, and an insert bus may not feed back into itself.
pub fn can_route(state: &State, input: u32, output: u32) -> Result<(), &'static str> {
    let Some(i) = channel_slot(state, true, input) else {
        return Err("no device owns that input");
    };
    let Some(o) = channel_slot(state, false, output) else {
        return Err("no device owns that output");
    };
    if i.is_bus() && o.id == i.id {
        return Err("a bus cannot feed back into itself");
    }
    Ok(())
}

/// The edit a drag from one channel to another makes, if the model allows it.
pub fn route_edit(state: &State, from_side: bool, from: u32, to_side: bool, to: u32) -> Option<Edit> {
    if from_side == to_side {
        return None;
    }
    let (input, output) = if from_side { (from, to) } else { (to, from) };
    can_route(state, input, output).ok()?;
    let cur = state.points.iter().find(|p| p.input == input && p.output == output);
    Some(match cur {
        Some(p) => Edit::SetPoint { input, output, gain_db: p.gain_db, mute: p.mute, invert: p.invert },
        None => Edit::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false },
    })
}

/// Whether the route (input, output) is on the selected path: the selected
/// cell itself, any route of the selected slot, or any route in a selected
/// folded block.
pub fn edge_on_path(state: &State, selection: &Selection, input: u32, output: u32) -> bool {
    match *selection {
        Selection::None => false,
        Selection::Cell { input: i, output: o } => i == input && o == output,
        Selection::Slot(id) => {
            channel_slot(state, true, input).is_some_and(|s| s.id == id)
                || channel_slot(state, false, output).is_some_and(|s| s.id == id)
        }
        Selection::Block { inputs, outputs } => {
            inputs.0 <= input && input < inputs.1 && outputs.0 <= output && output < outputs.1
        }
        Selection::Zone { from, to } => {
            // Channels near each other on the grid may not be in number: close
            // enough for a highlight.
            (from.0.min(to.0)..=from.0.max(to.0)).contains(&input)
                && (from.1.min(to.1)..=from.1.max(to.1)).contains(&output)
        }
    }
}

/// Whether a node is on the selected path: the selected slot, or an end of
/// one of its selected routes.
pub fn node_on_path(state: &State, selection: &Selection, slot: u32) -> bool {
    match *selection {
        Selection::None => false,
        Selection::Slot(id) => id == slot,
        Selection::Cell { .. } | Selection::Block { .. } | Selection::Zone { .. } => state.points.iter().any(|p| {
            edge_on_path(state, selection, p.input, p.output)
                && (channel_slot(state, true, p.input).is_some_and(|s| s.id == slot)
                    || channel_slot(state, false, p.output).is_some_and(|s| s.id == slot))
        }),
    }
}

// ---------------------------------------------------------------------------
// Levels, from the meter frame the window already holds
// ---------------------------------------------------------------------------

/// A channel's peak in dBFS, when the meter frame has it.
pub fn peak_db(meters: Option<&MeterFrame>, input: bool, channel: u32) -> Option<f32> {
    let m = meters?;
    let (first, list) = if input { (m.first_input, &m.inputs) } else { (m.first_output, &m.outputs) };
    let level = channel.checked_sub(first).and_then(|i| list.get(i as usize))?;
    Some(byte_db(level[0]))
}

/// An input channel's meter byte, 0 without one.
fn input_byte(meters: Option<&MeterFrame>, channel: u32) -> u8 {
    let level = |m: &MeterFrame| Some(m.inputs.get(channel.checked_sub(m.first_input)? as usize)?[0]);
    meters.and_then(level).unwrap_or(0)
}

/// Whether a channel's clip indicator is latched.
pub fn clipped(meters: Option<&MeterFrame>, input: bool, channel: u32) -> bool {
    let Some(m) = meters else { return false };
    let list = if input { &m.clipped_in } else { &m.clipped_out };
    list.contains(&channel)
}

/// A node's loudest port, or `None` when the meters do not cover it.
pub fn node_level(meters: Option<&MeterFrame>, n: &Node) -> Option<f32> {
    n.ports.iter().filter_map(|p| peak_db(meters, p.input_side, p.channel)).reduce(f32::max)
}

fn level_color(db: Option<f32>) -> Color32 {
    match db {
        Some(db) if db > -3.0 => RED,
        Some(db) if db > -12.0 => AMBER,
        Some(_) => GREEN,
        None => Color32::GRAY,
    }
}

// ---------------------------------------------------------------------------
// Potential issues, derived only from real State (plus health and meters)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Fault,
    Warning,
    Info,
}

impl Severity {
    fn color(self) -> Color32 {
        match self {
            Severity::Fault => RED,
            Severity::Warning => AMBER,
            Severity::Info => GREEN,
        }
    }
}

/// What a row's button does.
#[derive(Clone, Debug, PartialEq)]
pub enum IssueFix {
    Edit(Edit),
    /// Show the device in the inspector.
    Focus(u32),
}

/// One thing worth noticing, with the action that fixes it where one exists.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// Stable between frames (the row's key).
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub fix: Option<IssueFix>,
    pub fix_label: Option<&'static str>,
}

fn issue(
    id: impl Into<String>,
    severity: Severity,
    title: impl Into<String>,
    detail: impl Into<String>,
    fix: Option<IssueFix>,
    fix_label: Option<&'static str>,
) -> Issue {
    Issue { id: id.into(), severity, title: title.into(), detail: detail.into(), fix, fix_label }
}

/// A slot's display name by id.
pub fn slot_name(state: &State, id: u32) -> String {
    state.slots.iter().find(|s| s.id == id).map(node_name).unwrap_or_else(|| format!("slot {id}"))
}

/// Everything the state, its health and the meters show is wrong, most severe
/// first. Taps and pairing keys are not part of `State`, so no issue is made
/// up for them.
pub fn issues(v: &Views) -> Vec<Issue> {
    let state = v.state;
    let mut out: Vec<Issue> = Vec::new();

    // Routes whose ends cannot carry audio.
    for p in &state.points {
        let mut bad: Vec<(u32, Option<PosId>, &'static str)> = Vec::new();
        for (ch, input) in [(p.input, true), (p.output, false)] {
            if let Some(s) = channel_slot(state, input, ch) {
                if let Some((pos, why)) = unavailable(state, s) {
                    bad.push((s.id, pos, why));
                }
            }
        }
        if bad.is_empty() {
            continue;
        }
        let label = point_label(&state.slots, p.input, p.output);
        let detail =
            bad.iter().map(|(id, _, why)| format!("{}: {why}", slot_name(state, *id))).collect::<Vec<_>>().join("; ");
        // A switched-off position can be switched back on; a missing device
        // cannot be fixed from here, so the route is what can go. A virtual
        // position with no client has nothing to fix from here either.
        let off =
            bad.iter().find_map(|(_, pos, why)| matches!(*why, "switched off" | "disabled").then_some(*pos).flatten());
        let fix = match off {
            Some(pos) => Some(IssueFix::Edit(Edit::SetEnabled { pos, on: true })),
            None if bad.iter().any(|(_, _, why)| *why == "offline") => {
                Some(IssueFix::Edit(Edit::RemovePoint { input: p.input, output: p.output }))
            }
            None => None,
        };
        let fix_label = match &fix {
            Some(IssueFix::Edit(Edit::SetEnabled { .. })) => Some("Turn on"),
            Some(IssueFix::Edit(Edit::RemovePoint { .. })) => Some("Remove route"),
            _ => None,
        };
        out.push(issue(
            format!("route:{}:{}", p.input, p.output),
            if off.is_some() { Severity::Fault } else { Severity::Warning },
            label,
            detail,
            fix,
            fix_label,
        ));
    }

    // Insert buses nothing feeds, or whose return goes nowhere.
    for b in state.slots.iter().filter(|s| s.is_bus()) {
        let sends = b.first_output..b.first_output + b.outputs;
        let returns = b.first_input..b.first_input + b.inputs;
        let fed = state.points.iter().any(|p| sends.contains(&p.output));
        let used = state.points.iter().any(|p| returns.contains(&p.input));
        let name = node_name(b);
        if b.outputs > 0 && !fed {
            out.push(issue(
                format!("bus-send:{}", b.id),
                Severity::Warning,
                format!("{name}: nothing sends to it"),
                "Its send columns carry no route.",
                Some(IssueFix::Focus(b.id)),
                Some("Show bus"),
            ));
        }
        if b.inputs > 0 && !used {
            out.push(issue(
                format!("bus-return:{}", b.id),
                Severity::Warning,
                format!("{name}: its return goes nowhere"),
                "No route starts from its return channels.",
                Some(IssueFix::Focus(b.id)),
                Some("Show bus"),
            ));
        }
    }

    // Plugins that are not running: the bus is silent until one is loaded again.
    let chained = |lp: &confluence_api::LoadedPlugin| state.bus_chains.iter().any(|c| c.bus == lp.bus);
    let effects = state.bus_chains.iter().flat_map(|c| c.effects.iter().map(|e| (e.key, &e.plugin)));
    // An older engine tells only of a bus's first effect.
    for (key, lp) in effects.chain(state.bus_plugins.iter().filter(|p| !chained(p)).map(|p| (0, p))) {
        let why = match &lp.status {
            PluginStatus::Running => continue,
            PluginStatus::Faulted => {
                "it faulted while processing; its bus is silent until it is loaded again".to_string()
            }
            PluginStatus::Failed(e) => format!("it could not load: {e}"),
        };
        let bus = slot_name(state, lp.bus);
        out.push(issue(
            format!("plugin:{}:{key}", lp.bus),
            Severity::Fault,
            format!("{} on {bus}", lp.info.name),
            why,
            Some(IssueFix::Focus(lp.bus)),
            Some("Show bus"),
        ));
    }

    // Latched clip indicators, from the meters the screen already shows.
    if let Some(m) = v.meters {
        let mut counts: HashMap<u32, (u32, u32)> = HashMap::new();
        for (input, list) in [(true, &m.clipped_in), (false, &m.clipped_out)] {
            for ch in list {
                if let Some(s) = channel_slot(state, input, *ch) {
                    let e = counts.entry(s.id).or_default();
                    if input {
                        e.0 += 1;
                    } else {
                        e.1 += 1;
                    }
                }
            }
        }
        let mut ids: Vec<u32> = counts.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let (ins, outs) = counts[&id];
            let parts: Vec<String> = [(ins, "input"), (outs, "output")]
                .iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, w)| format!("{n} {w}{}", if *n == 1 { "" } else { "s" }))
                .collect();
            out.push(issue(
                format!("clip:{id}"),
                Severity::Warning,
                format!("{}: {} clipped", slot_name(state, id), parts.join(" and ")),
                "The clip indicator stays lit until it is cleared.",
                Some(IssueFix::Edit(Edit::ClearClip)),
                Some("Clear clip"),
            ));
        }
    }

    // Engine notices, in the engine's own words.
    for n in &state.notices {
        out.push(issue(format!("notice:{n}"), Severity::Warning, n.clone(), "The engine reports this.", None, None));
    }

    // Slot health: lost devices, faulted callbacks, a master driver that must
    // be restarted, a network sender whose format changed.
    for h in v.health {
        let name = slot_name(state, h.id);
        if h.device_lost {
            out.push(issue(
                format!("lost:{}", h.id),
                Severity::Fault,
                format!("{name}: device lost"),
                "It was unplugged or disabled; its channels and routes are kept.",
                None,
                None,
            ));
        }
        if h.device_faults > 0 {
            out.push(issue(
                format!("faults:{}", h.id),
                Severity::Fault,
                format!("{name}: {} faulted callback(s)", h.device_faults),
                "The engine silenced its outputs instead.",
                None,
                None,
            ));
        }
        let master = state.slots.iter().any(|s| s.id == h.id && s.role == ClockRole::Master);
        if h.driver_requests > 0 && master {
            out.push(issue(
                format!("driver:{}", h.id),
                Severity::Fault,
                "Master clock driver asked to reset",
                "Its callback drives the engine, so it cannot be reopened in place.",
                Some(IssueFix::Edit(Edit::RestartEngine)),
                Some("Restart"),
            ));
        }
        if let Some(net) = &h.net {
            // A VBAN stream follows its sender's rate by itself.
            let follows = state.slots.iter().any(|s| s.id == h.id && s.device.starts_with("vban-"));
            if net.mismatched > 0 && !follows {
                out.push(issue(
                    format!("net:{}", h.id),
                    Severity::Warning,
                    format!("{name}: the sender changed its format"),
                    "Packets arrive at a rate or block size this stream does not take; add the stream again.",
                    Some(IssueFix::Focus(h.id)),
                    Some("Show device"),
                ));
            }
        }
    }

    out.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.title.cmp(&b.title)));
    out
}

// ---------------------------------------------------------------------------
// Ranked outputs
// ---------------------------------------------------------------------------

/// One output position in the health ranking.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputRank {
    pub slots: Vec<u32>,
    pub pos: PosId,
    pub name: String,
    pub channels: u32,
    pub routes: u32,
    /// Higher is more available and healthier.
    pub score: i32,
    pub status: String,
    pub health: String,
    pub master: bool,
    /// ASIO positions other than the master can take the clock.
    pub can_master: bool,
}

fn position_name(p: &PositionState) -> String {
    match (&p.device, p.pos.group) {
        (_, g) if g.is_virtual() => p.daw.clone().unwrap_or_else(|| p.pos.label()),
        (Some(d), _) => d.name.clone(),
        (None, g) => g.label().to_string(),
    }
}

fn status_word(s: &PositionStatus) -> String {
    match s {
        PositionStatus::Empty => "EMPTY".into(),
        PositionStatus::Filled { online: true } => "ONLINE".into(),
        PositionStatus::Filled { online: false } => "OFFLINE".into(),
        PositionStatus::Off => "SWITCHED OFF".into(),
        PositionStatus::On { online: true } => "ONLINE".into(),
        PositionStatus::On { online: false } => "NO CLIENT".into(),
        PositionStatus::Disabled => "DISABLED".into(),
    }
}

fn output_health(health: &[&SlotHealth], master: bool) -> String {
    if health.iter().any(|h| h.device_lost) {
        return "DEVICE LOST".into();
    }
    let xruns: u64 = health.iter().map(|h| h.underruns + h.overruns).sum();
    if xruns > 0 {
        return format!("XRUNS {xruns}");
    }
    let faults: u64 = health.iter().map(|h| h.device_faults).sum();
    if faults > 0 {
        return format!("FAULTS {faults}");
    }
    let ppm = health.iter().map(|h| h.device_ppm).fold(0.0f64, |a, b| if b.abs() > a.abs() { b } else { a });
    if ppm.abs() >= 50.0 {
        return format!("DRIFT {ppm:+.0} PPM");
    }
    if master {
        return "MASTER CLOCK".into();
    }
    if health.iter().any(|h| h.target_frames > 0.0) {
        return "IN SYNC".into();
    }
    if health.is_empty() {
        String::new()
    } else {
        "CLOCK OK".into()
    }
}

/// Output positions, best first: available and healthy above missing or
/// (healthy but) switched off. A master choice is kept on its row even when
/// its position holds no device.
pub fn ranked_outputs(v: &Views) -> Vec<OutputRank> {
    let state = v.state;
    let mut out = Vec::new();
    for p in &state.positions {
        let slots: Vec<&SlotState> =
            p.slots.iter().filter_map(|id| state.slots.iter().find(|s| s.id == *id && s.outputs > 0)).collect();
        if slots.is_empty() && !p.master {
            continue;
        }
        let channels: u32 = slots.iter().map(|s| s.outputs).sum();
        let ranges: Vec<(u32, u32)> = slots.iter().map(|s| (s.first_output, s.first_output + s.outputs)).collect();
        let routes =
            state.points.iter().filter(|q| ranges.iter().any(|(a, b)| q.output >= *a && q.output < *b)).count() as u32;
        let health: Vec<&SlotHealth> = slots.iter().filter_map(|s| v.health.iter().find(|h| h.id == s.id)).collect();
        let status = status_word(&p.status);
        let word = output_health(&health, p.master);
        let mut score = match p.status {
            PositionStatus::Filled { online: true } | PositionStatus::On { online: true } => 100,
            PositionStatus::On { online: false } => 72,
            PositionStatus::Disabled => 55,
            PositionStatus::Filled { online: false } => 50,
            PositionStatus::Off => 40,
            PositionStatus::Empty => 10,
        };
        for h in &health {
            score -= i32::from(h.device_lost) * 45;
            score -= (h.device_faults.min(5) as i32) * 8;
            score -= ((h.underruns + h.overruns).min(50) as i32) * 2;
            score -= (h.device_ppm.abs() / 10.0).min(20.0) as i32;
            if let Some(n) = &h.net {
                score -= (n.lost + n.late).min(50) as i32;
                if n.mismatched > 0 {
                    score -= 20;
                }
            }
        }
        out.push(OutputRank {
            slots: slots.iter().map(|s| s.id).collect(),
            pos: p.pos,
            name: position_name(p),
            channels,
            routes,
            score: score.max(0),
            status,
            health: word,
            master: p.master,
            can_master: p.pos.group == confluence_api::PosGroup::Asio && !p.master && !slots.is_empty(),
        });
    }
    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| b.master.cmp(&a.master)).then_with(|| a.name.cmp(&b.name)));
    out
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// What the screen reads from the store, gathered once per frame.
pub struct Views<'a> {
    pub state: &'a State,
    pub health: &'a [SlotHealth],
    pub meters: Option<&'a MeterFrame>,
    pub palette: &'a [Color32],
    pub selection: Selection,
}

/// What the screen asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum FlowAction {
    Edit(Edit),
    Select(Selection),
}

/// What the screen remembers between frames.
#[derive(Default)]
pub struct ScreenState {
    /// The channel a drag started on: (input side, channel).
    pub drag: Option<(bool, u32)>,
    /// The two devices whose ribbon the pointer has opened into its routes.
    open: Option<(u32, u32)>,
    /// Each sounding route's shown level (it falls gently).
    levels: HashMap<(u32, u32), f32>,
    /// How far the light has come between two devices with signal.
    phases: HashMap<(u32, u32), f32>,
    /// When the currents last moved (seconds).
    moved_at: f64,
}

impl ScreenState {
    /// True while light travels on the screen (for tests).
    pub fn flowing(&self) -> bool {
        !self.phases.is_empty()
    }
}

const NODE_W: f32 = 196.0;
/// Between two columns: at least, and at most on a wide window.
const COL_GAP: f32 = 96.0;
const COL_GAP_MAX: f32 = 240.0;
/// Where the ports' lines have joined a merged ribbon.
const DELTA: f32 = 26.0;
const HEADER_H: f32 = 38.0;
const PORT_H: f32 = 19.0;
const PAD: f32 = 6.0;
const NODE_GAP: f32 = 14.0;

fn node_height(n: &Node) -> f32 {
    HEADER_H + n.ports.len() as f32 * PORT_H + PAD * 2.0
}

fn slot_color(v: &Views, slot: u32) -> Color32 {
    if let Some(p) = position_of(v.state, slot) {
        return crate::devices_screen::device_color(p, v.palette);
    }
    if let Some(s) = v.state.slots.iter().find(|s| s.id == slot) {
        if let Some(c) = s.color {
            return Color32::from_rgb(c[0], c[1], c[2]);
        }
    }
    skins::palette_color(v.palette, slot)
}

/// A channel's anchor on the canvas.
struct Anchor {
    row: Rect,
    y: f32,
    node: Rect,
    slot: u32,
}

/// The screen's header: an etched title and its one-line explanation.
fn heading(ui: &mut egui::Ui, title: &str, sub: &str, skin: &GearSkin) -> Rect {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    let p = ui.painter();
    let t = paint::etched_text(
        p,
        Pos2::new(r.left() + 2.0, r.center().y + 3.0),
        Align2::LEFT_CENTER,
        title,
        skin,
        skin.ground_ink,
        12.0,
        true,
        0.18,
        0.85,
    );
    let s = paint::etched_text(
        p,
        Pos2::new(t.right() + 14.0, r.center().y + 4.0),
        Align2::LEFT_CENTER,
        sub,
        skin,
        skin.ground_ink,
        10.5,
        false,
        0.02,
        0.55,
    );
    paint::seam(p, Pos2::new(s.right() + 12.0, r.center().y + 4.0), Pos2::new(r.right(), r.center().y + 4.0), skin);
    r
}

/// A section title inside a panel.
fn section(ui: &mut egui::Ui, title: &str, right: &str, skin: &GearSkin) -> Rect {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
    let p = ui.painter();
    paint::etched_text(
        p,
        Pos2::new(r.left() + 2.0, r.center().y),
        Align2::LEFT_CENTER,
        title,
        skin,
        skin.ground_ink,
        10.5,
        true,
        0.14,
        0.8,
    );
    if !right.is_empty() {
        paint::etched_text(
            p,
            Pos2::new(r.right() - 2.0, r.center().y),
            Align2::RIGHT_CENTER,
            right,
            skin,
            skin.ground_ink,
            10.0,
            false,
            0.02,
            0.55,
        );
    }
    r
}

/// Shows the Flow screen and returns what it asked for.
pub fn show(
    ui: &mut egui::Ui,
    v: &Views,
    skin: &GearSkin,
    st: &mut ScreenState,
    motion: &mut Motion,
    editable: bool,
) -> Vec<FlowAction> {
    // Clear of the window's edge and the inspector.
    let area = ui.max_rect().shrink2(Vec2::new(14.0, 6.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(area));
    let mut actions = Vec::new();
    let reveal = motion.tween_from(Id::new("flow-reveal"), 0.0, 1.0, Curve::Enter, ENTER * 0.7);
    ui.set_opacity(reveal);
    let total = ui.available_size();
    let graph_h = (total.y * 0.54).clamp(190.0, 520.0);
    let lists_h = (total.y - graph_h - 44.0).max(150.0);
    heading(ui, "FLOW", "inputs \u{2192} insert buses \u{2192} outputs \u{b7} drag a port to route", skin);
    egui::ScrollArea::both()
        .id_salt("flow-graph")
        .max_height(graph_h)
        .auto_shrink([false, false])
        .show(ui, |ui| graph(ui, v, skin, st, motion, editable, &mut actions));
    ui.add_space(10.0);
    let w = ui.available_width();
    let gap = 14.0;
    let issues_w = ((w - gap) * 0.58).max(260.0);
    let spacing = ui.spacing().item_spacing;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0; // `gap` is all there is between them
                                               // Top-down: a plain `allocate_ui` keeps this row's own layout, and every
                                               // list row would land to the right of the last one.
        let column = egui::Layout::top_down(egui::Align::Min);
        ui.allocate_ui_with_layout(Vec2::new(issues_w, lists_h), column, |ui| {
            ui.spacing_mut().item_spacing = spacing;
            egui::ScrollArea::vertical()
                .id_salt("flow-issues")
                .max_height(lists_h)
                .auto_shrink([false, false])
                .show(ui, |ui| issues_panel(ui, v, skin, &mut actions));
        });
        ui.add_space(gap);
        ui.allocate_ui_with_layout(Vec2::new((w - issues_w - gap).max(220.0), lists_h), column, |ui| {
            ui.spacing_mut().item_spacing = spacing;
            egui::ScrollArea::vertical()
                .id_salt("flow-ranked")
                .max_height(lists_h)
                .auto_shrink([false, false])
                .show(ui, |ui| ranked_panel(ui, v, skin, &mut actions));
        });
    });
    actions
}

fn graph(
    ui: &mut egui::Ui,
    v: &Views,
    skin: &GearSkin,
    st: &mut ScreenState,
    motion: &mut Motion,
    editable: bool,
    actions: &mut Vec<FlowAction>,
) {
    let f = flow(v.state);
    let cols: [&Vec<Node>; 3] = [&f.inputs, &f.buses, &f.outputs];
    let col_h =
        |nodes: &[Node]| nodes.iter().map(node_height).sum::<f32>() + NODE_GAP * nodes.len().saturating_sub(1) as f32;
    let body_h = cols.iter().map(|c| col_h(c)).fold(0.0, f32::max).max(140.0);
    // A wide window gives the currents the room.
    let gap = ((ui.available_width() - 3.0 * NODE_W - 24.0) / 2.0).clamp(COL_GAP, COL_GAP_MAX);
    let width = 3.0 * NODE_W + 2.0 * gap + 24.0;
    let (canvas, _) = ui.allocate_exact_size(Vec2::new(width, body_h + 16.0), Sense::hover());

    // Place every node; a node's ports follow at fixed rows.
    let mut placed: Vec<(&Node, Rect)> = Vec::new();
    for (ci, nodes) in cols.iter().enumerate() {
        let mut y = canvas.top() + 8.0;
        let x = canvas.left() + 12.0 + ci as f32 * (NODE_W + gap);
        for n in nodes.iter() {
            let h = node_height(n);
            placed.push((n, Rect::from_min_size(Pos2::new(x, y), Vec2::new(NODE_W, h))));
            y += h + NODE_GAP;
        }
    }
    let mut anchors: HashMap<(bool, u32), Anchor> = HashMap::new();
    for (n, r) in &placed {
        for (pi, p) in n.ports.iter().enumerate() {
            let y = r.top() + PAD + HEADER_H + pi as f32 * PORT_H + PORT_H / 2.0;
            let row = Rect::from_min_max(
                Pos2::new(r.left() + 6.0, y - PORT_H / 2.0),
                Pos2::new(r.right() - 6.0, y + PORT_H / 2.0),
            );
            anchors.insert((p.input_side, p.channel), Anchor { row, y, node: *r, slot: n.slot });
        }
    }

    let cards: Vec<Rect> = placed.iter().map(|(_, r)| *r).collect();
    currents(ui, v, skin, st, motion, &f.edges, &anchors, &cards, canvas, actions);

    // The nodes and their ports.
    for (n, r) in &placed {
        draw_node(ui, v, skin, n, *r, &anchors, st, editable, actions);
    }

    // The drag's tether, and a ring on the port under the pointer.
    if let Some((from_side, from_ch)) = st.drag {
        if let Some(from) = anchors.get(&(from_side, from_ch)) {
            let at = Pos2::new(if from_side { from.node.right() } else { from.node.left() }, from.y);
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                ui.painter().line_segment([at, pos], Stroke::new(2.0, skin.accent));
                if let Some((key, hit)) = anchors.iter().find(|(_, a)| a.row.contains(pos)) {
                    let ok = route_edit(v.state, from_side, from_ch, key.0, key.1).is_some();
                    let colour = if ok { GREEN } else { RED };
                    ui.painter().rect_stroke(hit.row, 4.0, Stroke::new(1.5, colour), StrokeKind::Inside);
                }
            }
        }
    }
    // A drag let go: route to the port under the pointer when the model allows.
    if ui.input(|i| i.pointer.any_released()) {
        if let Some((from_side, from_ch)) = st.drag.take() {
            let at = ui.input(|i| i.pointer.interact_pos());
            if let Some((key, _)) = at.and_then(|pos| anchors.iter().find(|(_, a)| a.row.contains(pos))) {
                if let Some(edit) = route_edit(v.state, from_side, from_ch, key.0, key.1) {
                    actions.push(FlowAction::Edit(edit));
                }
            }
        }
    }
    if f.inputs.is_empty() && f.buses.is_empty() && f.outputs.is_empty() {
        paint::etched_text(
            ui.painter(),
            canvas.center(),
            Align2::CENTER_CENTER,
            "No channels yet: add a device on the Devices screen",
            skin,
            skin.ground_ink,
            12.0,
            false,
            0.0,
            0.55,
        );
    }
}

/// One route as drawn this frame.
struct Strand<'a> {
    edge: &'a Edge,
    level: f32,
    on_path: bool,
    /// Its ports' heights: at the source, at the destination.
    y: (f32, f32),
}

/// The ribbon between two devices: its routes, and how far it is open (0:
/// merged, 1: each route on its own).
struct Ribbon<'a> {
    key: (u32, u32),
    /// The source's right edge and the destination's left edge.
    x: (f32, f32),
    strands: Vec<Strand<'a>>,
    /// Where the merged ribbon runs, clear of the ports.
    merged: Course,
    width: f32,
    open: f32,
}

impl Ribbon<'_> {
    fn center(&self) -> (f32, f32) {
        let n = self.strands.len().max(1) as f32;
        let (a, b) = self.strands.iter().fold((0.0, 0.0), |(a, b), s| (a + s.y.0, b + s.y.1));
        (a / n, b / n)
    }

    /// Each route's own course, as far apart as the ribbon is open.
    fn courses(&self, steps: usize) -> Vec<Course> {
        let (ca, cb) = self.center();
        let at = |c: f32, y: f32| c + (y - c) * self.open;
        let ends = |s: &Strand| (Pos2::new(self.x.0, at(ca, s.y.0)), Pos2::new(self.x.1, at(cb, s.y.1)));
        self.strands
            .iter()
            .map(|s| {
                let (from, to) = ends(s);
                Course::new(from, to, steps)
            })
            .collect()
    }
}

/// The routes: how loud each is, which share a ribbon, what the pointer is
/// on, and the light on them. Movement is only ever signal.
#[allow(clippy::too_many_arguments)]
fn currents(
    ui: &mut egui::Ui,
    v: &Views,
    skin: &GearSkin,
    st: &mut ScreenState,
    motion: &mut Motion,
    edges: &[Edge],
    anchors: &HashMap<(bool, u32), Anchor>,
    cards: &[Rect],
    canvas: Rect,
    actions: &mut Vec<FlowAction>,
) {
    let dt = ((motion.now() - st.moved_at) as f32).clamp(0.0, 0.05);
    st.moved_at = motion.now();
    let reduce = motion.reduce;
    // Fewer bends each when there are very many.
    let steps = if edges.len() > 300 { 16 } else { 28 };

    // How loud each route is. Reduced motion shows the level itself.
    let mut levels = HashMap::new();
    let mut strands: Vec<(Strand, &Anchor, &Anchor)> = Vec::with_capacity(edges.len());
    for e in edges {
        let (Some(s), Some(t)) = (anchors.get(&(true, e.input)), anchors.get(&(false, e.output))) else {
            continue;
        };
        let heard = grid_view::route_level(input_byte(v.meters, e.input), &e.point());
        let shown = st.levels.get(&(e.input, e.output)).copied().unwrap_or(0.0);
        let level = if reduce || e.mute { heard } else { river::ease(shown, heard, dt) };
        if level > 0.0 {
            levels.insert((e.input, e.output), level);
        }
        let on_path = edge_on_path(v.state, &v.selection, e.input, e.output);
        strands.push((Strand { edge: e, level, on_path, y: (s.y, t.y) }, s, t));
    }
    st.levels = levels;

    // Which are open: one with a route or an end selected, one under the
    // pointer, one with a focused route.
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| {
        st.drag.is_none() && ui.rect_contains_pointer(canvas) && !cards.iter().any(|r| r.expand(5.0).contains(*p))
    });
    let edge_id = |e: &Edge| Id::new(("flow-edge", e.input, e.output));
    let focused = ui.memory(|m| m.focused());
    let pairs = river::merge(strands.iter().map(|(_, s, t)| (s.slot, t.slot)));
    let mut drawn: Vec<Option<(Strand, &Anchor, &Anchor)>> = strands.into_iter().map(Some).collect();
    let mut ribbons: Vec<Ribbon> = Vec::with_capacity(pairs.len());
    for p in pairs {
        let mut x = (0.0, 0.0);
        let mut own = Vec::with_capacity(p.routes.len());
        for (s, from, to) in p.routes.iter().filter_map(|i| drawn[*i].take()) {
            x = (from.node.right(), to.node.left());
            own.push(s);
        }
        let mut r = Ribbon {
            key: (p.from, p.to),
            x,
            width: river::merged_width(
                own.iter().filter(|s| s.level > 0.0).map(|s| river::strand_width(s.edge.gain_db, s.level)),
            ),
            strands: own,
            merged: Course { bends: Vec::new() },
            open: 1.0,
        };
        if r.strands.len() > 1 {
            let (a, b) = r.center();
            r.merged = Course::new(Pos2::new(x.0 + DELTA, a), Pos2::new(x.1 - DELTA, b), steps);
        }
        ribbons.push(r);
    }
    // Where the pointer opened one it stays open while among its strands.
    let still = st.open.take().filter(|key| {
        let r = ribbons.iter().find(|r| r.key == *key);
        r.zip(pointer).is_some_and(|(r, p)| river::among(&r.courses(steps).iter().collect::<Vec<_>>(), p))
    });
    st.open = still.or_else(|| {
        let p = pointer?;
        let near = ribbons.iter().filter(|r| r.strands.len() > 1).map(|r| (r, r.merged.distance(p)));
        let hit = near.filter(|(r, d)| *d <= r.width / 2.0 + 5.0).min_by(|a, b| a.1.total_cmp(&b.1));
        hit.map(|(r, _)| r.key)
    });
    for r in ribbons.iter_mut().filter(|r| r.strands.len() > 1) {
        let open = st.open == Some(r.key)
            || r.strands.iter().any(|s| s.on_path || focused.is_some_and(|id| id == edge_id(s.edge)));
        r.open = motion.tween(Id::new(("flow-open", r.key)), if open { 1.0 } else { 0.0 }, Curve::Enter, 0.16);
    }
    let courses: Vec<Vec<Course>> =
        ribbons.iter().map(|r| if r.open > 0.0 { r.courses(steps) } else { Vec::new() }).collect();

    // The route under the pointer, among those on their own.
    let near = pointer.and_then(|p| {
        let all = ribbons.iter().zip(&courses).enumerate().flat_map(|(i, (r, cs))| {
            r.strands.iter().zip(cs).enumerate().map(move |(k, (s, c))| {
                let reach = river::strand_width(s.edge.gain_db, s.level) / 2.0 + 5.0;
                ((i, k), c.distance(p) - reach)
            })
        });
        all.filter(|(_, d)| *d <= 0.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(at, _)| at)
    });
    // Every route stays a button at its middle, merged or not; the one under
    // the pointer takes the click wherever on it that is. It goes last, over
    // the others.
    let mut hovered = near;
    let order = ribbons.iter().enumerate().flat_map(|(i, r)| (0..r.strands.len()).map(move |k| (i, k)));
    for (i, k) in order.filter(|at| Some(*at) != near).chain(near) {
        let (r, s) = (&ribbons[i], &ribbons[i].strands[k]);
        let mid = Pos2::new((r.x.0 + r.x.1) / 2.0, (s.y.0 + s.y.1) / 2.0);
        let hit = match pointer.filter(|_| near == Some((i, k))) {
            Some(p) => Rect::from_center_size(p, Vec2::splat(12.0)),
            None => Rect::from_center_size(mid, Vec2::new(30.0, 16.0)),
        };
        let e = s.edge;
        let resp = ui.interact(hit, edge_id(e), Sense::click());
        resp.widget_info(|| {
            let what = format!(
                "{} route \u{b7} {:.1} dB{}{}",
                point_label(&v.state.slots, e.input, e.output),
                e.gain_db,
                if e.mute { " \u{b7} muted" } else { "" },
                if e.invert { " \u{b7} inverted" } else { "" }
            );
            WidgetInfo::labeled(WidgetType::Button, true, what)
        });
        if resp.clicked() {
            actions.push(FlowAction::Select(Selection::Cell { input: e.input, output: e.output }));
        }
        if resp.hovered() || resp.has_focus() {
            hovered = hovered.or(Some((i, k)));
            if resp.hovered() && r.strands.len() > 1 && st.open.is_none() {
                st.open = Some(r.key);
                motion.wake();
            }
        }
    }

    // The light. It travels only where signal passes and can be seen.
    let clip = ui.clip_rect().expand(20.0);
    let mut phases = HashMap::new();
    let mut under = Mesh::default();
    let mut over = Mesh::default();
    let palette: HashMap<u32, Color32> = ribbons.iter().map(|r| (r.key.0, slot_color(v, r.key.0))).collect();
    for (i, (r, cs)) in ribbons.iter().zip(&courses).enumerate() {
        let level = r.strands.iter().map(|s| s.level).fold(0.0, f32::max);
        let seen = if cs.is_empty() {
            clip.intersects(r.merged.bounds())
        } else {
            cs.iter().any(|c| clip.intersects(c.bounds()))
        };
        if !seen {
            continue;
        }
        let phase = (level > 0.0 && !reduce).then(|| {
            let from = st.phases.get(&r.key).copied().unwrap_or(0.0);
            (from + river::speed(level) * dt).rem_euclid(river::WAVE)
        });
        if let Some(ph) = phase {
            phases.insert(r.key, ph);
        }
        let colour = palette[&r.key.0];
        if cs.is_empty() {
            merged_ribbon(&mut under, r, colour, level, phase, skin);
            continue;
        }
        for (k, (s, c)) in r.strands.iter().zip(cs).enumerate() {
            let hover = hovered == Some((i, k));
            let mesh = if s.on_path || hover { &mut over } else { &mut under };
            strand(mesh, s, c, colour, phase, hover, skin);
        }
    }
    st.phases = phases;
    if st.flowing() {
        motion.wake();
    }
    for mesh in [under, over].into_iter().filter(|m| !m.is_empty()) {
        ui.painter().add(egui::Shape::mesh(mesh));
    }
    // How many routes a merged ribbon stands for, where there is room to say so.
    let merged: Vec<&Ribbon> = ribbons.iter().filter(|r| r.strands.len() > 1 && r.open <= 0.0).collect();
    let mut taken: Vec<Rect> = cards.to_vec();
    for r in &merged {
        let free = |at: &Rect| {
            let on = |c: &Course, reach: f32| c.bends.iter().any(|b| at.expand(reach).contains(b.at));
            let crossed = || {
                merged.iter().any(|o| o.key != r.key && on(&o.merged, o.width / 2.0))
                    || courses.iter().flatten().any(|c| on(c, 2.0))
            };
            // Among very many there is no clear water, and looking for it costs.
            clip.contains_rect(*at) && !taken.iter().any(|t| t.intersects(*at)) && (edges.len() > 300 || !crossed())
        };
        let Some(at) = label_spots(&r.merged, r.width).find(free) else { continue };
        taken.push(at);
        let text = format!("{} routes", r.strands.len());
        let font = paint::font(ui.ctx(), "label", 9.5);
        ui.painter().text(at.center(), Align2::CENTER_CENTER, text, font, skin.text(skin.ground_ink, 0.7));
    }
}

/// Where a ribbon's label may go, best first: beside it, near its middle.
fn label_spots(c: &Course, width: f32) -> impl Iterator<Item = Rect> + '_ {
    const HALF: Vec2 = Vec2::new(21.0, 6.0);
    [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8].into_iter().flat_map(move |t| {
        let b = c.bends[((c.bends.len() - 1) as f32 * t) as usize];
        let up = if b.normal.y > 0.0 { -b.normal } else { b.normal };
        let off = width / 2.0 + 4.0 + HALF.x * up.x.abs() + HALF.y * up.y.abs();
        [up, -up].map(|side| Rect::from_center_size(b.at + side * off, HALF * 2.0))
    })
}

/// A resting route's colour: its device's, quiet, and grey when muted.
fn rest_colour(colour: Color32, muted: bool, skin: &GearSkin) -> Color32 {
    let deep = if skin.light() { skins::shift(colour, -0.35) } else { colour };
    if muted {
        paint::alpha(skins::desaturate(deep, 0.85), if skin.light() { 0.7 } else { 0.5 })
    } else {
        paint::alpha(deep, if skin.light() { 0.75 } else { 0.55 })
    }
}

/// Several routes as one: each port's line joins the ribbon.
fn merged_ribbon(mesh: &mut Mesh, r: &Ribbon, colour: Color32, level: f32, phase: Option<f32>, skin: &GearSkin) {
    let muted = r.strands.iter().all(|s| s.edge.mute);
    let rest = rest_colour(colour, muted, skin);
    let (a, b) = r.center();
    // Loudest line per port: a port feeding ten routes has one line.
    let mut ports: HashMap<(bool, u32), (f32, f32)> = HashMap::new();
    for s in &r.strands {
        for (key, y) in [((true, s.edge.input), s.y.0), ((false, s.edge.output), s.y.1)] {
            let w = river::strand_width(s.edge.gain_db, s.level);
            let e = ports.entry(key).or_insert((y, w));
            e.1 = e.1.max(w);
        }
    }
    let mut mouth: f32 = 3.0;
    for ((source, _), (y, w)) in ports {
        let c = if source {
            Course::new(Pos2::new(r.x.0, y), Pos2::new(r.x.0 + DELTA, a), 8)
        } else {
            Course::new(Pos2::new(r.x.1 - DELTA, b), Pos2::new(r.x.1, y), 8)
        };
        let live = w > river::REST;
        let tint = if live { paint::alpha(colour, 0.45 + 0.3 * level) } else { rest };
        let wide = if live { (w * 0.35).max(1.6) } else { river::REST };
        mouth = mouth.max(wide * 1.3);
        river::line(mesh, &c, wide, tint);
    }
    if level > 0.0 {
        river::current(
            mesh,
            &r.merged,
            &Current { width: r.width, level, phase, colour, mouth: Some(mouth), light: skin.light() },
        );
    } else if muted {
        river::dashes(mesh, &r.merged, 1.4, rest);
    } else {
        // A few still routes are a slightly fuller line than one.
        river::line(mesh, &r.merged, river::REST + 0.6, rest);
    }
}

/// One route on its own.
fn strand(mesh: &mut Mesh, s: &Strand, c: &Course, colour: Color32, phase: Option<f32>, hover: bool, skin: &GearSkin) {
    let live = s.level > 0.0;
    let width = river::strand_width(s.edge.gain_db, s.level);
    if s.on_path {
        // The selected path keeps its colour and gets the accent's casing.
        let casing = if live { width + 3.0 } else { 2.4 };
        river::line(mesh, c, casing + 6.0, paint::alpha(skin.accent, 0.16));
        river::line(mesh, c, casing, paint::alpha(skin.accent, if s.edge.mute { 0.45 } else { 0.95 }));
    } else if hover {
        river::line(mesh, c, width + 5.0, paint::alpha(skin.ground_ink, 0.22));
    }
    if live {
        // On the casing the stream would mix with the accent: a bed first.
        if s.on_path {
            river::line(mesh, c, width + 0.5, skin.ground);
        }
        river::current(mesh, c, &Current { width, level: s.level, phase, colour, mouth: None, light: skin.light() });
    } else if s.edge.mute {
        let ink = if s.on_path { skin.ground } else { rest_colour(colour, true, skin) };
        river::dashes(mesh, c, 1.6, ink);
    } else if !s.on_path {
        river::line(mesh, c, if hover { 1.8 } else { river::REST }, rest_colour(colour, false, skin));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_node(
    ui: &mut egui::Ui,
    v: &Views,
    skin: &GearSkin,
    n: &Node,
    r: Rect,
    anchors: &HashMap<(bool, u32), Anchor>,
    st: &mut ScreenState,
    editable: bool,
    actions: &mut Vec<FlowAction>,
) {
    let colour = slot_color(v, n.slot);
    let selected = node_on_path(v.state, &v.selection, n.slot);
    let head = Rect::from_min_size(r.min + Vec2::new(8.0, 4.0), Vec2::new(r.width() - 16.0, 22.0));
    let resp = ui.interact(head, Id::new(("flow-node", n.slot, n.side)), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, true, selected, format!("Flow {} {}", n.side.word(), n.title))
    });
    if resp.clicked() {
        actions.push(FlowAction::Select(Selection::Slot(n.slot)));
    }
    let lift = if resp.hovered() || selected { 1.0 } else { 0.0 };
    paint::panel_lifted(ui.painter(), r, skin, Some(colour), lift, 8);
    if selected {
        ui.painter().rect_stroke(r.expand(1.0), 9.0, Stroke::new(2.0, skin.accent), StrokeKind::Outside);
    }
    let level = node_level(v.meters, n);
    paint::led_glow(
        ui.painter(),
        Pos2::new(head.left() + 5.0, head.center().y),
        skin,
        level_color(level),
        if level.is_some() { 1.0 } else { 0.0 },
    );
    let title_w = head.width() - 58.0;
    paint::truncated(
        ui.painter(),
        Pos2::new(head.left() + 16.0, head.center().y),
        Align2::LEFT_CENTER,
        &n.title,
        paint::font(ui.ctx(), "label-bold", 12.0),
        skin.ink,
        title_w,
    );
    let meter_r = Rect::from_min_size(Pos2::new(head.right() - 36.0, head.center().y - 3.0), Vec2::new(36.0, 6.0));
    if let Some(db) = level {
        paint::meter(ui.painter(), meter_r, db, db, false);
    } else {
        ui.painter().rect_filled(meter_r, 0.0, paint::alpha(skin.ink, 0.10));
    }
    let sub = Rect::from_min_size(Pos2::new(r.left() + 10.0, head.bottom() - 1.0), Vec2::new(r.width() - 20.0, 12.0));
    paint::truncated(
        ui.painter(),
        sub.left_center(),
        Align2::LEFT_CENTER,
        &n.subtitle,
        paint::font(ui.ctx(), "label", 9.5),
        skin.text(skin.ink, 0.55),
        sub.width(),
    );
    for p in &n.ports {
        let Some(a) = anchors.get(&(p.input_side, p.channel)) else { continue };
        let row = a.row;
        let id = Id::new(("flow-port", p.input_side, p.channel));
        let presp = ui.interact(row, id, Sense::click_and_drag());
        presp.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, format!("Flow port {} \u{b7} {}", n.title, p.label))
        });
        if presp.hovered() {
            ui.painter().rect_filled(row.expand(2.0), 3.0, paint::alpha(skin.ground_ink, 0.07));
        }
        if presp.clicked() {
            let route = v
                .state
                .points
                .iter()
                .find(|q| (p.input_side && q.input == p.channel) || (!p.input_side && q.output == p.channel));
            let sel =
                route.map(|q| Selection::Cell { input: q.input, output: q.output }).unwrap_or(Selection::Slot(n.slot));
            actions.push(FlowAction::Select(sel));
        }
        if editable && presp.drag_started() {
            st.drag = Some((p.input_side, p.channel));
        }
        // The channel row: its number, its name, and its live presence.
        let text_x = if p.input_side { row.left() + 10.0 } else { row.left() + 4.0 };
        let meter_w = 34.0;
        paint::truncated(
            ui.painter(),
            Pos2::new(text_x, row.center().y),
            Align2::LEFT_CENTER,
            &p.label,
            paint::font(ui.ctx(), "label", 9.5),
            skin.text(skin.ink, 0.72),
            row.width() - meter_w - 16.0,
        );
        let at = Pos2::new(row.right() - meter_w - 8.0, row.center().y);
        if let Some(db) = peak_db(v.meters, p.input_side, p.channel) {
            let mr = Rect::from_min_size(Pos2::new(at.x, at.y - 2.0), Vec2::new(meter_w, 4.0));
            paint::meter(ui.painter(), mr, db, db, false);
        }
        if clipped(v.meters, p.input_side, p.channel) {
            ui.painter().circle_filled(Pos2::new(row.right() - 5.0, row.center().y), 2.6, RED);
        }
        // A port pin on the edge the route leaves or enters.
        let pin = if p.input_side {
            Pos2::new(row.right() + 3.0, row.center().y)
        } else {
            Pos2::new(row.left() - 3.0, row.center().y)
        };
        ui.painter().circle_filled(pin, 2.0, paint::alpha(colour, 0.9));
    }
}

fn issues_panel(ui: &mut egui::Ui, v: &Views, skin: &GearSkin, actions: &mut Vec<FlowAction>) {
    let list = issues(v);
    section(ui, "POTENTIAL ISSUES", &format!("{} FOUND", list.len()), skin);
    if list.is_empty() {
        paint::etched_text(
            ui.painter(),
            ui.cursor().min + Vec2::new(8.0, 14.0),
            Align2::LEFT_CENTER,
            "No issues found.",
            skin,
            skin.ground_ink,
            11.5,
            false,
            0.0,
            0.6,
        );
        ui.add_space(24.0);
        return;
    }
    for it in &list {
        let fix_w = if it.fix.is_some() { 104.0 } else { 0.0 };
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
        let p = ui.painter();
        paint::seam(p, r.left_bottom(), r.right_bottom(), skin);
        paint::led(p, Pos2::new(r.left() + 8.0, r.top() + 15.0), skin, it.severity.color(), true);
        let text_w = r.width() - 22.0 - fix_w;
        paint::truncated(
            p,
            Pos2::new(r.left() + 20.0, r.top() + 9.0),
            Align2::LEFT_TOP,
            &it.title,
            paint::font(ui.ctx(), "label-bold", 11.5),
            skin.ink,
            text_w,
        );
        paint::truncated(
            p,
            Pos2::new(r.left() + 20.0, r.top() + 24.0),
            Align2::LEFT_TOP,
            &it.detail,
            paint::font(ui.ctx(), "label", 9.5),
            skin.text(skin.ground_ink, 0.55),
            text_w,
        );
        let label = format!("{} \u{b7} {}", it.title, it.detail);
        let info = ui.interact(
            Rect::from_min_size(r.min, Vec2::new(text_w + 20.0, r.height())),
            Id::new(("flow-issue", &it.id)),
            Sense::hover(),
        );
        info.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &label));
        if let (Some(fix), Some(verb)) = (&it.fix, it.fix_label) {
            let at = Rect::from_min_size(
                Pos2::new(r.right() - fix_w + 6.0, r.center().y - 11.0),
                Vec2::new(fix_w - 12.0, 22.0),
            );
            let accessible = format!("{verb} ({})", it.title);
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let b = paint::pill_labeled(&mut child, verb, &accessible, skin);
            if b.clicked() {
                match fix {
                    IssueFix::Edit(e) => actions.push(FlowAction::Edit(e.clone())),
                    IssueFix::Focus(id) => actions.push(FlowAction::Select(Selection::Slot(*id))),
                }
            }
        }
    }
}

fn ranked_panel(ui: &mut egui::Ui, v: &Views, skin: &GearSkin, actions: &mut Vec<FlowAction>) {
    let list = ranked_outputs(v);
    section(ui, "RANKED OUTPUTS", "BY AVAILABILITY AND HEALTH", skin);
    // The clock choice, always in view: the master the engine is running.
    let master_pos = v.state.positions.iter().find(|p| p.master).map(|p| p.pos);
    let (mr, mresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
    let p = ui.painter();
    paint::oled_well(p, mr.shrink2(Vec2::new(2.0, 3.0)), skin);
    let text = match master_pos {
        Some(pos) => format!("MASTER CLOCK \u{b7} {}", pos.label()),
        None => "MASTER CLOCK \u{b7} INTERNAL".to_string(),
    };
    mresp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
    paint::oled_text(p, Pos2::new(mr.left() + 12.0, mr.center().y), &text, paint::OLED_S + 4.0, skin.oled);
    if master_pos.is_some() {
        let at = Rect::from_min_size(Pos2::new(mr.right() - 96.0, mr.center().y - 10.0), Vec2::new(88.0, 20.0));
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if paint::pill_labeled(&mut child, "Internal", "Use internal clock", skin).clicked() {
            actions.push(FlowAction::Edit(Edit::SetMaster { pos: None }));
        }
    }
    ui.add_space(4.0);
    for (i, o) in list.iter().enumerate() {
        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click());
        resp.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                true,
                format!(
                    "Ranked output {} \u{b7} {} \u{b7} {} \u{b7} {}{}",
                    i + 1,
                    o.name,
                    o.status,
                    o.health,
                    if o.master { " \u{b7} MASTER" } else { "" }
                ),
            )
        });
        if resp.clicked() {
            if let Some(id) = o.slots.first() {
                actions.push(FlowAction::Select(Selection::Slot(*id)));
            }
        }
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(r, 6.0, paint::alpha(skin.ground_ink, 0.06));
        }
        paint::seam(p, r.left_bottom(), r.right_bottom(), skin);
        let tag = Rect::from_min_size(Pos2::new(r.left() + 4.0, r.top() + 10.0), Vec2::new(22.0, 22.0));
        paint::recess(p, tag, skin, 4);
        paint::etched_text(
            p,
            tag.center(),
            Align2::CENTER_CENTER,
            &format!("{}", i + 1),
            skin,
            skin.ground_ink,
            11.0,
            true,
            0.0,
            0.9,
        );
        paint::truncated(
            p,
            Pos2::new(tag.right() + 8.0, r.top() + 9.0),
            Align2::LEFT_TOP,
            &o.name,
            paint::font(ui.ctx(), "label-bold", 11.5),
            skin.ink,
            r.width() - 130.0,
        );
        let words = [o.status.as_str(), o.health.as_str()]
            .iter()
            .filter(|w| !w.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        paint::truncated(
            p,
            Pos2::new(tag.right() + 8.0, r.top() + 24.0),
            Align2::LEFT_TOP,
            &format!("{} \u{b7} {} ch \u{b7} {} routes \u{b7} {}", o.pos.label(), o.channels, o.routes, words),
            paint::font(ui.ctx(), "label", 9.5),
            skin.text(skin.ground_ink, 0.55),
            r.width() - 130.0,
        );
        // Health as a small meter: the score's share of a perfect 100.
        let bar = Rect::from_min_size(Pos2::new(r.right() - 72.0, r.top() + 12.0), Vec2::new(66.0, 5.0));
        p.rect_filled(bar, 1.0, paint::alpha(skin.ground_ink, 0.12));
        let k = (o.score as f32 / 100.0).clamp(0.0, 1.0);
        let colour = if k > 0.8 {
            GREEN
        } else if k > 0.5 {
            AMBER
        } else {
            RED
        };
        p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * k, bar.height())), 1.0, colour);
        let chip_x = r.right() - 72.0;
        if o.master {
            let at = Rect::from_min_size(Pos2::new(chip_x, r.top() + 24.0), Vec2::new(66.0, 14.0));
            p.rect_filled(at, 7.0, skin.accent);
            paint::etched_text(
                p,
                at.center(),
                Align2::CENTER_CENTER,
                "MASTER",
                skin,
                skin.on_accent(),
                8.5,
                true,
                0.08,
                1.0,
            );
        } else if o.can_master {
            let at = Rect::from_min_size(Pos2::new(chip_x, r.top() + 22.0), Vec2::new(66.0, 18.0));
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let label = format!("Make master ({})", o.pos.label());
            if paint::pill_labeled(&mut child, "Master", &label, skin).clicked() {
                actions.push(FlowAction::Edit(Edit::SetMaster { pos: Some(o.pos) }));
            }
        }
    }
    if list.is_empty() {
        paint::etched_text(
            ui.painter(),
            ui.cursor().min + Vec2::new(8.0, 14.0),
            Align2::LEFT_CENTER,
            "No output devices yet.",
            skin,
            skin.ground_ink,
            11.5,
            false,
            0.0,
            0.6,
        );
        ui.add_space(24.0);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use confluence_api::{BusRef, DeviceInfo, EngineStatus, SceneInfo};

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
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
        }
    }

    fn views<'a>(s: &'a State, health: &'a [SlotHealth], meters: Option<&'a MeterFrame>) -> Views<'a> {
        Views { state: s, health, meters, palette: &skins::DEVICE_PALETTE, selection: Selection::None }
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
        // A send in and a return out: both quiet.
        let slots = vec![slot(1, "In", 0, 1, 0, 0), bus(2, "Verb", 1, 1, 2, 1), slot(3, "Out", 0, 0, 3, 1)];
        let s = state(slots, vec![point(0, 2), point(1, 3)], vec![]);
        assert!(issues(&views(&s, &[], None)).is_empty());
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

    // The river, drawn headlessly.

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
            let mut d = Desk { ctx, st: ScreenState::default(), motion: Motion::default(), time: 0.0 };
            // The screen's own reveal is over before anything is looked at.
            let nothing = state(vec![], vec![], vec![]);
            for _ in 0..40 {
                d.frame(&views(&nothing, &[], None), vec![]);
            }
            d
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
                actions = show(ui, v, &skin, &mut self.st, &mut self.motion, true);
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

    #[test]
    fn the_river_asks_for_frames_only_while_signal_passes() {
        let s = two_devices(vec![point(0, 0), PointState { mute: true, ..point(1, 1) }]);
        let mut d = Desk::new();
        d.frames(&views(&s, &[], None), 60); // the new cards have arrived
        assert!(!d.motion.active() && !d.st.flowing(), "no meters: still");
        d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY, f32::NEG_INFINITY]))), 3);
        assert!(!d.motion.active(), "silence: still");
        d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY, -6.0]))), 3);
        assert!(!d.motion.active(), "signal on a muted route only: still");
        let loud = levels(&[-6.0, -6.0]);
        d.frames(&views(&s, &[], Some(&loud)), 3);
        assert!(d.motion.active() && d.st.flowing());
        let before = d.st.phases[&(1, 2)];
        d.frames(&views(&s, &[], Some(&loud)), 1);
        assert_ne!(before, d.st.phases[&(1, 2)], "the light travels");
        // It falls away and comes to rest.
        d.frames(&views(&s, &[], Some(&levels(&[f32::NEG_INFINITY; 2]))), 120);
        assert!(!d.motion.active() && !d.st.flowing() && d.st.levels.is_empty());
    }

    #[test]
    fn reduced_motion_shows_the_level_without_travel() {
        let s = two_devices(vec![point(0, 0)]);
        let mut d = Desk::new();
        d.motion.reduce = true;
        let loud = levels(&[-6.0, -6.0]);
        d.frames(&views(&s, &[], Some(&loud)), 3);
        assert!(!d.motion.active() && !d.st.flowing(), "nothing travels, no frames are asked for");
        assert!(d.st.levels[&(0, 0)] > 0.8, "the level is there");
        d.frames(&views(&s, &[], Some(&levels(&[-40.0, 0.0]))), 1);
        assert!((d.st.levels[&(0, 0)] - 1.0 / 3.0).abs() < 0.02, "and lands at once");
    }

    #[test]
    fn the_pointer_opens_a_ribbon_and_its_click_selects_a_route() {
        let s = two_devices(vec![point(0, 0), point(1, 1)]);
        let mut d = Desk::new();
        let v = views(&s, &[], None);
        d.frames(&v, 2);
        assert_eq!(d.st.open, None);
        // Midway between the two ports' heights, off the exact middle.
        let height = |d: &Desk, input, ch: u32| {
            d.ctx.read_response(Id::new(("flow-port", input, ch))).expect("a port").rect.center().y
        };
        let (y0, y1) = (height(&d, true, 0), height(&d, true, 1));
        let x = d.ctx.read_response(Id::new(("flow-edge", 0u32, 0u32))).expect("the route").rect.center().x;
        let to = |x, y| vec![egui::Event::PointerMoved(Pos2::new(x, y))];
        d.frame(&v, to(x + 40.0, (y0 + y1) / 2.0));
        d.frames(&v, 30);
        assert_eq!(d.st.open, Some((1, 2)));
        // On to the second route, well away from its middle; it takes the click there.
        d.frame(&v, to(x + 80.0, y1));
        d.frames(&v, 2);
        assert_eq!(d.st.open, Some((1, 2)), "it stays open among its strands");
        let click = |pressed| egui::Event::PointerButton {
            pos: Pos2::new(x + 80.0, y1),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        d.frame(&v, vec![click(true)]);
        let (_, actions) = d.frame(&v, vec![click(false)]);
        assert_eq!(actions, [FlowAction::Select(Selection::Cell { input: 1, output: 1 })]);
        d.frame(&v, to(x, y1 + 200.0));
        d.frames(&v, 30);
        assert_eq!(d.st.open, None, "and closes when the pointer leaves");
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
            ("1000 sounding, merged", 1000, true, Selection::None),
            ("1000 sounding, all open", 1000, true, Selection::Block { inputs: (0, 128), outputs: (0, 128) }),
        ] {
            let s = big(n);
            let v = Views { selection: select, ..views(&s, &[], loud.then_some(&m)) };
            let mut d = Desk::new();
            d.frames(&v, 30);
            let (mut ui, mut tess, mut verts) = (0.0, 0.0, 0);
            const N: usize = 100;
            for _ in 0..N {
                let t = std::time::Instant::now();
                let (out, _) = d.frame(&v, vec![]);
                ui += t.elapsed().as_secs_f64();
                let t = std::time::Instant::now();
                let prims = d.ctx.tessellate(out.shapes, 1.0);
                tess += t.elapsed().as_secs_f64();
                verts = prims
                    .iter()
                    .map(|p| match &p.primitive {
                        egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                        _ => 0,
                    })
                    .sum();
            }
            let ms = 1000.0 / N as f64;
            println!("{what}: ui {:.2} ms, tessellate {:.2} ms, {verts} vertices", ui * ms, tess * ms);
        }
    }
}
