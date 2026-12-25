//! Wave Link-style diagnostics: the signal path as an editable graph
//! (inputs → insert buses → outputs), the issues the engine's own state really
//! shows, and the outputs ranked by availability and health. Nothing here is
//! invented: every node, edge and issue comes from `State`, the slot health or
//! the meter frame the window already holds.

use std::collections::HashMap;

use confluence_api::{
    byte_db, ClockRole, MeterFrame, PluginStatus, PosId, PositionState, PositionStatus, SlotHealth, SlotState, State,
};

use super::Views;
use crate::commands::Edit;
use crate::matrix::{point_label, Selection, CELL_DEFAULT};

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

const NO_DAW: &str = "no DAW attached";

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
                return Some((Some(p.pos), NO_DAW));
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
pub fn input_byte(meters: Option<&MeterFrame>, channel: u32) -> u8 {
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

// ---------------------------------------------------------------------------
// Potential issues, derived only from real State (plus health and meters)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Fault,
    Warning,
    Info,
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

/// How many things are wrong, and whether one of them is a fault.
pub fn ailing(v: &Views) -> (usize, bool) {
    let all = issues(v);
    let wrong = all.iter().filter(|i| i.severity != Severity::Info);
    (wrong.count(), all.iter().any(|i| i.severity == Severity::Fault))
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
            match off {
                Some(_) => Severity::Fault,
                // A DAW that is not open is no trouble.
                None if bad.iter().all(|(_, _, why)| *why == NO_DAW) => Severity::Info,
                None => Severity::Warning,
            },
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
        // An instrument needs no sound sent to it.
        if b.outputs > 0 && !fed && !state.playing.plays(b.id) {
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

pub fn output_health(health: &[&SlotHealth], master: bool) -> String {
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

/// The output most is heard on: one that is there, of this PC rather than
/// another program's, with the most routes.
pub fn heard_on(v: &Views) -> Option<u32> {
    let on = |o: &&OutputRank| {
        let p = v.state.positions.iter().find(|p| p.pos == o.pos);
        !o.slots.is_empty()
            && p.is_some_and(|p| {
                matches!(p.status, PositionStatus::Filled { online: true } | PositionStatus::On { online: true })
            })
    };
    let key = |o: &&OutputRank| {
        let real = matches!(o.pos.group, confluence_api::PosGroup::WinOut | confluence_api::PosGroup::Asio);
        (real && o.routes > 0, o.routes > 0, real, o.routes, o.score)
    };
    ranked_outputs(v).iter().filter(on).max_by_key(key)?.slots.first().copied()
}
