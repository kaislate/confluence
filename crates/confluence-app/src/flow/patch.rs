//! Cables: which routes lie in one, and what connecting, moving, cutting and
//! rerouting them asks of the engine. No drawing and no state of its own.

use std::collections::{HashMap, HashSet};

use confluence_api::{PointState, SlotState, State};

use super::model::{can_route, channel_slot};
use crate::commands::Edit;

/// A socket on a module: one channel, or a stereo pair of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Jack {
    /// An engine input channel (a device's input or a bus's return): sound
    /// comes out of this socket.
    pub source: bool,
    /// The first engine channel, and how many (1 or 2).
    pub first: u32,
    pub wide: u32,
}

impl Jack {
    pub fn channels(self) -> std::ops::Range<u32> {
        self.first..self.first + self.wide
    }
}

/// The pair channel `k` of a slot with `n` channels belongs to: 1/2, 3/4 and
/// so on; an odd last one is alone.
pub fn pair_of(first: u32, n: u32, channel: u32) -> (u32, u32) {
    let at = first + (channel - first) / 2 * 2;
    (at, if at + 1 < first + n { 2 } else { 1 })
}

/// A cable: one route, or the two of a stereo pair with the same settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Cable {
    pub from: Jack,
    pub to: Jack,
    /// Its routes, left first. Never empty.
    pub routes: Vec<PointState>,
}

/// What tells a cable from the others: its first route and its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CableId {
    pub input: u32,
    pub output: u32,
    pub stereo: bool,
}

impl Cable {
    pub fn id(&self) -> CableId {
        CableId { input: self.routes[0].input, output: self.routes[0].output, stereo: self.routes.len() > 1 }
    }

    pub fn stereo(&self) -> bool {
        self.routes.len() > 1
    }

    pub fn gain(&self) -> f32 {
        self.routes[0].gain_db
    }

    pub fn mute(&self) -> bool {
        self.routes[0].mute
    }

    pub fn invert(&self) -> bool {
        self.routes[0].invert
    }

    pub fn ends(&self) -> Vec<(u32, u32)> {
        self.routes.iter().map(|p| (p.input, p.output)).collect()
    }

    /// Its routes with `change` made to each.
    pub fn with(&self, change: impl Fn(&mut PointState)) -> Vec<Edit> {
        let set = |p: &PointState| {
            let mut p = p.clone();
            change(&mut p);
            set(&p)
        };
        self.routes.iter().map(set).collect()
    }

    pub fn cut(&self) -> Vec<Edit> {
        self.routes.iter().map(|p| Edit::RemovePoint { input: p.input, output: p.output }).collect()
    }
}

fn set(p: &PointState) -> Edit {
    Edit::SetPoint { input: p.input, output: p.output, gain_db: p.gain_db, mute: p.mute, invert: p.invert }
}

/// The slots by their channels, for looking up many.
pub struct Owners {
    inputs: Vec<(u32, u32, u32)>,
    outputs: Vec<(u32, u32, u32)>,
}

impl Owners {
    pub fn new(slots: &[SlotState]) -> Owners {
        let mut inputs: Vec<_> = slots.iter().map(|s| (s.first_input, s.inputs, s.id)).filter(|s| s.1 > 0).collect();
        let mut outputs: Vec<_> = slots.iter().map(|s| (s.first_output, s.outputs, s.id)).filter(|s| s.1 > 0).collect();
        inputs.sort_unstable();
        outputs.sort_unstable();
        Owners { inputs, outputs }
    }

    /// The slot `channel` belongs to: its first channel, its count, its id.
    pub fn of(&self, source: bool, channel: u32) -> Option<(u32, u32, u32)> {
        let all = if source { &self.inputs } else { &self.outputs };
        let at = all.partition_point(|s| s.0 <= channel).checked_sub(1)?;
        Some(all[at]).filter(|s| channel < s.0 + s.1)
    }
}

/// The cables that show `points`: the left and right of a pair are one cable
/// while they are set alike, and routes with an end nowhere are left out.
pub fn cables(slots: &[SlotState], points: &[PointState]) -> Vec<Cable> {
    let own = Owners::new(slots);
    let at: HashMap<(u32, u32), &PointState> = points.iter().map(|p| ((p.input, p.output), p)).collect();
    let mut second = HashSet::new();
    let mut out = Vec::with_capacity(points.len());
    for p in points {
        let (Some(i), Some(o)) = (own.of(true, p.input), own.of(false, p.output)) else { continue };
        let (ip, op) = (pair_of(i.0, i.1, p.input), pair_of(o.0, o.1, p.output));
        let alike = |q: &PointState| q.gain_db == p.gain_db && q.mute == p.mute && q.invert == p.invert;
        let stereo = ip.1 == 2 && op.1 == 2;
        if stereo && p.input == ip.0 && p.output == op.0 {
            if let Some(q) = at.get(&(p.input + 1, p.output + 1)).filter(|q| alike(q)) {
                second.insert((q.input, q.output));
                out.push(Cable {
                    from: Jack { source: true, first: ip.0, wide: 2 },
                    to: Jack { source: false, first: op.0, wide: 2 },
                    routes: vec![p.clone(), (*q).clone()],
                });
                continue;
            }
        }
        out.push(Cable {
            from: Jack { source: true, first: p.input, wide: 1 },
            to: Jack { source: false, first: p.output, wide: 1 },
            routes: vec![p.clone()],
        });
    }
    out.retain(|c| c.stereo() || !second.contains(&(c.routes[0].input, c.routes[0].output)));
    out
}

/// Several edits made as one step, and what the step is called.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Deed {
    pub label: String,
    pub edits: Vec<Edit>,
}

impl Deed {
    pub fn new(label: impl Into<String>, edits: Vec<Edit>) -> Deed {
        Deed { label: label.into(), edits }
    }
}

/// What letting a cable go on a jack would do.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub deed: Deed,
    /// The cable's ends as they will be (a pair, when Shift widened them).
    pub from: Jack,
    pub to: Jack,
    /// It takes the connection away.
    pub cuts: bool,
}

/// `j`, or the pair it is in.
fn widened(state: &State, j: Jack) -> Jack {
    let Some(s) = channel_slot(state, j.source, j.first) else { return j };
    let (first, n) = if j.source { (s.first_input, s.inputs) } else { (s.first_output, s.outputs) };
    let (first, wide) = pair_of(first, n, j.first);
    Jack { first, wide, ..j }
}

/// Which source channel goes to which destination channel.
fn lanes(from: Jack, to: Jack) -> Vec<(u32, u32)> {
    let n = from.wide.max(to.wide);
    (0..n).map(|k| (from.first + k.min(from.wide - 1), to.first + k.min(to.wide - 1))).collect()
}

/// Connects two jacks, whichever was grabbed first. `pair` (Shift) takes the
/// whole stereo pair at both ends, and takes it apart when it is connected.
pub fn connect(state: &State, points: &[PointState], a: Jack, b: Jack, pair: bool) -> Result<Link, &'static str> {
    if a.source == b.source {
        return Err(if a.source { "Both are sources: end on an input" } else { "Both are inputs: end on a source" });
    }
    let (mut from, mut to) = if a.source { (a, b) } else { (b, a) };
    if pair {
        (from, to) = (widened(state, from), widened(state, to));
    }
    let ways = lanes(from, to);
    for (i, o) in &ways {
        can_route(state, *i, *o)?;
    }
    let there = |w: &(u32, u32)| points.iter().any(|p| (p.input, p.output) == *w);
    let missing: Vec<_> = ways.iter().filter(|w| !there(w)).collect();
    if missing.is_empty() {
        if !pair {
            return Err("Already connected");
        }
        let edits = ways.iter().map(|(input, output)| Edit::RemovePoint { input: *input, output: *output }).collect();
        return Ok(Link { deed: Deed::new("disconnecting", edits), from, to, cuts: true });
    }
    // The missing side of a pair is set like the side that is there.
    let like = ways.iter().find_map(|w| points.iter().find(|p| (p.input, p.output) == *w));
    let edits = missing
        .into_iter()
        .map(|(input, output)| {
            let (gain_db, mute, invert) = like.map_or((0.0, false, false), |p| (p.gain_db, p.mute, p.invert));
            Edit::SetPoint { input: *input, output: *output, gain_db, mute, invert }
        })
        .collect();
    Ok(Link { deed: Deed::new("connecting", edits), from, to, cuts: false })
}

/// Puts one end of a cable onto `to`: its settings go with it.
pub fn move_end(state: &State, points: &[PointState], c: &Cable, to: Jack, pair: bool) -> Result<Link, &'static str> {
    let stays = if to.source { c.to } else { c.from };
    let link = connect(state, &[], stays, to, pair || c.stereo())?;
    if (link.from, link.to) == (c.from, c.to) {
        return Err("Back where it was");
    }
    let mut edits = c.cut();
    for (k, (input, output)) in lanes(link.from, link.to).into_iter().enumerate() {
        if points.iter().any(|p| (p.input, p.output) == (input, output)) && !c.ends().contains(&(input, output)) {
            return Err("There is a cable already");
        }
        let was = &c.routes[k.min(c.routes.len() - 1)];
        edits.retain(|e| *e != Edit::RemovePoint { input, output });
        edits.push(set(&PointState { input, output, ..was.clone() }));
    }
    Ok(Link { deed: Deed::new("moving a cable", edits), ..link })
}

/// Sends `routes` through a bus that is there: into its sends with their
/// settings, and on from its returns.
pub fn through(points: &[PointState], routes: &[PointState], bus: &SlotState) -> Result<Deed, &'static str> {
    let own = |p: &PointState| {
        (bus.first_input..bus.first_input + bus.inputs).contains(&p.input)
            || (bus.first_output..bus.first_output + bus.outputs).contains(&p.output)
    };
    if routes.is_empty() || routes.iter().any(own) {
        return Err("This cable is the bus's own");
    }
    let mut outputs: Vec<u32> = routes.iter().map(|p| p.output).collect();
    outputs.sort_unstable();
    outputs.dedup();
    if outputs.len() as u32 > bus.outputs.min(bus.inputs) {
        return Err("The bus has too few channels");
    }
    let there = |i: u32, o: u32| points.iter().any(|p| (p.input, p.output) == (i, o));
    let mut edits: Vec<Edit> = Vec::new();
    for p in routes {
        let lane = outputs.iter().position(|o| *o == p.output).unwrap_or(0) as u32;
        let (send, back) = (bus.first_output + lane, bus.first_input + lane);
        if !there(p.input, send) {
            edits.push(set(&PointState { output: send, ..p.clone() }));
        }
        let onward = PointState { input: back, output: p.output, gain_db: 0.0, mute: false, invert: false };
        if !there(back, p.output) && !edits.contains(&set(&onward)) {
            edits.push(set(&onward));
        }
        edits.push(Edit::RemovePoint { input: p.input, output: p.output });
    }
    Ok(Deed::new("putting a bus in between", edits))
}

/// A short name for the channels of a jack: "1/2", "3".
pub fn numbers(j: Jack, first: u32) -> String {
    let k = j.first.saturating_sub(first) + 1;
    if j.wide == 2 {
        format!("{k}/{}", k + 1)
    } else {
        format!("{k}")
    }
}
