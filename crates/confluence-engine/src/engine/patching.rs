//! Putting a bus in between and taking one out: `SpliceEffect`, `HealBus` and
//! `CloneBus`. Each is one change to the desk: it is made whole or not at all.
//! Taking an effect to another bus is in `transfer`.

use std::collections::{BTreeMap, BTreeSet};

use confluence_api::{BusRef, Command, EffectSource, PointState, Response};

use super::{BusSpec, Engine, PluginParts, PointParams, MAX_BUS_CHANNELS};

/// Below this a sum of routes is silence (−100 dB).
const SILENT: f32 = 1e-5;
/// The most gain a route has.
const MAX_DB: f32 = 24.0;

/// Where a splice puts its new bus: its width, and each route's way in and
/// out by lane.
#[derive(Clone, Debug, PartialEq)]
pub struct SplicePlan {
    pub channels: u32,
    /// (input, lane, what the route there has).
    into: Vec<(u32, u32, PointParams)>,
    /// (lane, output, what the route there has).
    out: Vec<(u32, u32, PointParams)>,
}

/// What a new bus stands between: the routes it goes into, and the channels
/// that feed and hear it besides.
#[derive(Clone, Copy, Debug)]
pub struct Ends<'a> {
    pub routes: &'a [(u32, u32)],
    pub from: &'a [u32],
    pub to: &'a [u32],
}

/// Which of `ends` lane `k` has: its own, or the only one.
fn end(ends: &[u32], k: u32) -> Option<u32> {
    match ends {
        [one] => Some(*one),
        all => all.get(k as usize).copied(),
    }
}

const PLAIN: PointParams = PointParams { gain_db: 0.0, mute: false, invert: false };

/// How `routes` go through a bus so that what is heard stays the same: a lane
/// per output, each fed by that output's routes with their gains, or a lane
/// per input with the gains after it, whichever is stereo, else narrower.
fn plan(routes: &[PointState]) -> SplicePlan {
    let inputs: Vec<u32> = routes.iter().map(|p| p.input).collect::<BTreeSet<_>>().into_iter().collect();
    let outputs: Vec<u32> = routes.iter().map(|p| p.output).collect::<BTreeSet<_>>().into_iter().collect();
    let per_output = match (inputs.len(), outputs.len()) {
        (_, 2) => true,
        (2, _) => false,
        (i, o) => o <= i,
    };
    let lanes = if per_output { &outputs } else { &inputs };
    let lane = |ch: u32| lanes.iter().position(|c| *c == ch).unwrap_or(0) as u32;
    let own = |p: &PointState| PointParams { gain_db: p.gain_db, mute: p.mute, invert: p.invert };
    let (into, out) = if per_output {
        let into = routes.iter().map(|p| (p.input, lane(p.output), own(p))).collect();
        (into, lanes.iter().map(|c| (lane(*c), *c, PLAIN)).collect())
    } else {
        let out = routes.iter().map(|p| (lane(p.input), p.output, own(p))).collect();
        (lanes.iter().map(|c| (*c, lane(*c), PLAIN)).collect(), out)
    };
    SplicePlan { channels: lanes.len() as u32, into, out }
}

/// Several ways from one input to one output as a single route: what is heard
/// adds up with its polarity; muted ways count only when there is no other.
fn sum(ways: &[PointParams]) -> PointParams {
    let mute = ways.iter().all(|w| w.mute);
    if let [one] = ways {
        return PointParams { gain_db: one.gain_db.clamp(-100.0, MAX_DB), ..*one };
    }
    let total: f32 =
        ways.iter().filter(|w| mute || !w.mute).map(|w| PointParams { mute: false, ..*w }.effective_gain()).sum();
    let gain_db = if total.abs() <= SILENT { -100.0 } else { (20.0 * total.abs().log10()).min(MAX_DB) };
    PointParams { gain_db, mute, invert: total < 0.0 }
}

impl Engine {
    /// The id the next slot gets: everything made from now on has it or a
    /// later one.
    pub fn next_slot_id(&self) -> u32 {
        self.next_id
    }

    /// Where `routes` would go if an effect came in between.
    pub fn splice_plan(&self, ends: Ends) -> Result<SplicePlan, String> {
        self.plan_between(ends, 0)
    }

    /// As [`splice_plan`](Self::splice_plan), for a bus of at least `least`
    /// channels.
    pub(super) fn plan_between(&self, ends: Ends, least: u32) -> Result<SplicePlan, String> {
        let points: BTreeMap<(u32, u32), PointState> =
            self.settled_points().into_iter().map(|p| ((p.input, p.output), p)).collect();
        let asked: BTreeSet<(u32, u32)> = ends.routes.iter().copied().collect();
        let found: Vec<PointState> = asked
            .iter()
            .map(|r| points.get(r).cloned().ok_or_else(|| format!("no route from input {} to output {}", r.0, r.1)))
            .collect::<Result<_, _>>()?;
        let mut plan = plan(&found);
        let widest = ends.from.len().max(ends.to.len()) as u32;
        plan.channels = match plan.channels.max(widest).max(least) {
            0 => 2,
            n => n,
        };
        if plan.channels > MAX_BUS_CHANNELS {
            return Err(format!("these need {} channels; a bus has at most {MAX_BUS_CHANNELS}", plan.channels));
        }
        for k in 0..plan.channels {
            let (from, to) = (end(ends.from, k), end(ends.to, k));
            // A route that goes this way already keeps its own gain.
            let from = from.filter(|i| !plan.into.iter().any(|w| (w.0, w.1) == (*i, k)));
            let to = to.filter(|o| !plan.out.iter().any(|w| (w.0, w.1) == (k, *o)));
            plan.into.extend(from.map(|i| (i, k, PLAIN)));
            plan.out.extend(to.map(|o| (k, o, PLAIN)));
        }
        Ok(plan)
    }

    /// Makes the bus of a splice with `parts` in it and moves the routes
    /// through it; the bus's id.
    pub fn splice(&mut self, ends: Ends, name: &str, parts: PluginParts) -> Result<u32, String> {
        // Asked again: the routes may have changed while the effect loaded.
        let plan = self.splice_plan(ends)?;
        let mut parts = Some(parts);
        let made = self.put_between(plan, ends, name, |engine, id| match parts.take() {
            Some(p) => engine.insert_effect(&BusRef::Id(id), 0, None, p).map(|_| ()).map_err(|e| e.to_string()),
            None => Ok(()),
        });
        self.unused(parts);
        made
    }

    /// Makes a bus as `plan` says, has `fill` put its effect in, and moves the
    /// routes through it; the bus's id. If anything fails nothing has changed.
    pub(super) fn put_between(
        &mut self,
        plan: SplicePlan,
        ends: Ends,
        name: &str,
        fill: impl FnOnce(&mut Engine, u32) -> Result<(), String>,
    ) -> Result<u32, String> {
        let spec = BusSpec { name: name.to_string(), channels: plan.channels, first_input: None, first_output: None };
        let id = self.add_bus(&spec).map_err(|e| e.to_string())?;
        let Some((ret, send)) =
            self.slots.iter().find(|s| s.state.id == id).map(|s| &s.state).map(|s| (s.first_input, s.first_output))
        else {
            return Err("the bus is gone".into());
        };
        // The new way first: both are faded, so one takes over from the other.
        let ways = plan.into.iter().map(|&(i, lane, p)| (i, send + lane, p));
        let ways: Vec<_> = ways.chain(plan.out.iter().map(|&(lane, o, p)| (ret + lane, o, p))).collect();
        for (i, o, p) in ways {
            if let Err(e) = self.set_point(i, o, p) {
                let _ = self.remove_slot(id);
                return Err(e.to_string());
            }
            self.scenes.route_changed(i, o);
        }
        if let Err(e) = fill(self, id) {
            let _ = self.remove_slot(id);
            return Err(e);
        }
        for &(i, o) in ends.routes {
            let _ = self.matrix.remove_point(i, o);
            self.scenes.route_changed(i, o);
        }
        self.plan_dirty = true;
        self.reconcile_racks();
        Ok(id)
    }

    /// The routes that take a bus's place: every feeder to every destination
    /// of its lane, joined with a route that is there already.
    fn healed(&self, bus: u32) -> Option<Vec<PointState>> {
        let s = self.slots.iter().find(|s| s.state.id == bus).map(|s| &s.state)?;
        let points = self.settled_points();
        let mut ways: BTreeMap<(u32, u32), Vec<PointParams>> = BTreeMap::new();
        for lane in 0..s.inputs.min(s.outputs) {
            let feeds = points.iter().filter(|p| p.output == s.first_output + lane);
            for a in feeds {
                for b in points.iter().filter(|p| p.input == s.first_input + lane) {
                    ways.entry((a.input, b.output)).or_default().push(PointParams {
                        gain_db: a.gain_db + b.gain_db,
                        mute: a.mute || b.mute,
                        invert: a.invert != b.invert,
                    });
                }
            }
        }
        Some(
            ways.into_iter()
                .map(|((input, output), mut ways)| {
                    let there = points.iter().find(|p| (p.input, p.output) == (input, output));
                    ways.extend(there.map(|p| PointParams { gain_db: p.gain_db, mute: p.mute, invert: p.invert }));
                    let p = sum(&ways);
                    PointState { input, output, gain_db: p.gain_db, mute: p.mute, invert: p.invert }
                })
                .collect(),
        )
    }

    /// Takes a bus out and closes the gap.
    pub fn heal_bus(&mut self, r: &BusRef) -> Result<(), String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let routes = self.healed(bus).ok_or("the bus is gone")?;
        // Nothing can be refused once the bus is gone: the ways existed.
        self.remove_slot(bus).map_err(|e| e.to_string())?;
        for p in routes {
            let to = PointParams { gain_db: p.gain_db, mute: p.mute, invert: p.invert };
            self.set_point(p.input, p.output, to).map_err(|e| e.to_string())?;
            self.scenes.route_changed(p.input, p.output);
        }
        Ok(())
    }

    /// Makes a bus as wide as `r` and fed as it is, without effects.
    pub fn clone_bus_shell(&mut self, r: &BusRef, name: &str) -> Result<u32, String> {
        let bus = self.resolve_bus(r).map_err(|e| e.to_string())?;
        let (at, channels) = self.bus_place(bus).ok_or("the bus is gone")?;
        let feeds: Vec<PointState> =
            self.settled_points().into_iter().filter(|p| (at..at + channels).contains(&p.output)).collect();
        let spec = BusSpec { name: name.to_string(), channels, first_input: None, first_output: None };
        let id = self.add_bus(&spec).map_err(|e| e.to_string())?;
        self.copy_note_input(bus, id);
        let Some((send, _)) = self.bus_place(id) else { return Err("the bus is gone".into()) };
        for p in feeds {
            let (o, to) = (send + p.output - at, PointParams { gain_db: p.gain_db, mute: p.mute, invert: p.invert });
            self.set_point(p.input, o, to).map_err(|e| e.to_string())?;
            self.scenes.route_changed(p.input, o);
        }
        Ok(id)
    }

    /// The patching commands, for effects made here (the engine process loads
    /// plugins itself).
    pub(super) fn patch_command(&mut self, cmd: &Command) -> Response {
        const ELSEWHERE: &str = "plugins are loaded by the engine process";
        let made = match cmd {
            Command::MoveEffectTo { .. } => {
                // The engine process fills in the version once it has published.
                let done = self.transfer_command(cmd);
                return done.map_or_else(Response::Error, |key| Response::EffectAdded { key, version: 0 });
            }
            Command::ExtractEffect { .. } => self.transfer_command(cmd),
            Command::HealBus { bus } => return self.heal_bus(bus).map_or_else(Response::Error, |()| Response::Ok),
            Command::SpliceEffect { routes, from, to, source: EffectSource::Builtin { name: effect }, name } => {
                let ends = Ends { routes, from, to };
                self.splice_plan(ends).and_then(|plan| {
                    let parts =
                        super::load_builtin(effect, self.cfg.sample_rate, self.cfg.block, plan.channels as usize)?;
                    self.splice(ends, name, parts)
                })
            }
            Command::CloneBus { bus, name } => self.chain_setup(bus).and_then(|setups| {
                let controls = self.chain_controls(bus)?;
                if setups.iter().any(|s| s.builtin.is_none()) {
                    return Err(ELSEWHERE.into());
                }
                let id = self.clone_bus_shell(bus, name)?;
                let to = BusRef::Id(id);
                for setup in &setups {
                    let parts = self.make_builtin(&to, setup.effect_type())?;
                    let key = self.insert_effect(&to, u32::MAX, None, parts).map_err(|e| e.to_string())?;
                    self.apply_setup(&to.effect(key), setup)?;
                }
                self.apply_chain_controls(&to, &controls)?;
                Ok(id)
            }),
            _ => Err(ELSEWHERE.into()),
        };
        made.map_or_else(Response::Error, |id| Response::SlotsAdded(vec![id]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(input: u32, output: u32, gain_db: f32) -> PointState {
        PointState { input, output, gain_db, mute: false, invert: false }
    }

    #[test]
    fn a_splice_is_as_wide_as_what_it_carries() {
        let lanes = |routes: &[(u32, u32)]| {
            let r: Vec<_> = routes.iter().map(|&(i, o)| p(i, o, -3.0)).collect();
            plan(&r).channels
        };
        assert_eq!(lanes(&[(0, 5)]), 1);
        assert_eq!(lanes(&[(0, 5), (1, 6)]), 2, "a pair");
        assert_eq!(lanes(&[(0, 5), (0, 6)]), 2, "mono into a pair is worked on in stereo");
        assert_eq!(lanes(&[(0, 5), (1, 5)]), 2, "and a pair into mono");
        assert_eq!(lanes(&[(0, 5), (1, 6), (0, 8), (1, 9)]), 2, "a pair to two places");
        assert_eq!(lanes(&[(0, 5), (1, 6), (2, 7)]), 3);
        assert_eq!(lanes(&[(0, 5), (1, 5), (2, 5)]), 1);
    }

    #[test]
    fn ways_add_up_with_their_polarity() {
        let way = |gain_db, mute, invert| PointParams { gain_db, mute, invert };
        assert_eq!(sum(&[way(-6.0, true, true)]), way(-6.0, true, true));
        let two = sum(&[way(0.0, false, false), way(0.0, false, false)]);
        assert!((two.gain_db - 6.02).abs() < 0.01 && !two.mute, "{two:?}");
        let audible = sum(&[way(0.0, true, false), way(-3.0, false, true)]);
        assert!((audible.gain_db + 3.0).abs() < 1e-4 && audible.invert && !audible.mute, "{audible:?}");
        assert_eq!(sum(&[way(0.0, false, false), way(0.0, false, true)]).gain_db, -100.0, "they cancel");
        assert!(sum(&[way(0.0, true, false), way(0.0, true, false)]).mute);
        assert_eq!(sum(&[way(30.0, false, false)]).gain_db, MAX_DB);
    }
}
