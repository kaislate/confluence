//! Scenes: saved route and plugin-parameter values, recalled with a morph.
//! A scene that restores its routes makes the ones it holds and removes the
//! others; one saved before that existed (or set so) only changes routes that
//! exist now. No scene loads or unloads a plugin. Channels the user marked
//! safe keep their routes and parameters whatever is recalled.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use confluence_api::{
    BusRef, Command, PointState, RecallSafe, Response, Scene, SceneEffectParam, SceneInfo, SceneParam, MAX_MORPH_MS,
};
use confluence_core::gain::PointParams;

use super::chains::EffectPlugin;
use super::{Engine, EngineError, RackState};

/// Gain a muted route glides through: treated as silence.
const SILENT_DB: f32 = -100.0;

struct RouteGlide {
    input: u32,
    output: u32,
    from_db: f32,
    /// The scene's gain (kept on the route even when it ends muted).
    to_db: f32,
    to_mute: bool,
    invert: bool,
    /// The scene does not hold this route: it goes once it is silent.
    remove: bool,
}

struct ParamGlide {
    bus: u32,
    /// The effect's key in the bus's chain.
    key: u32,
    param: u32,
    from: f64,
    to: f64,
    /// The last value the plugin accepted: a value is sent only when it moves.
    sent: f64,
}

struct Morph {
    started: Instant,
    duration: Duration,
    routes: Vec<RouteGlide>,
    params: Vec<ParamGlide>,
}

/// The engine's scenes, the current one, and the running morph.
#[derive(Default)]
pub(super) struct Scenes {
    list: Vec<Scene>,
    /// The scenes that restore which routes exist, by name.
    full: BTreeSet<String>,
    /// Channels no recall touches.
    safe: RecallSafe,
    /// Values for effects other than the one with key 0 (whose are in the
    /// scene itself), by scene name.
    effects: std::collections::BTreeMap<String, Vec<SceneEffectParam>>,
    current: Option<String>,
    morph: Option<Morph>,
}

impl Scenes {
    /// Where a parameter is going, if a morph moves it.
    pub(super) fn param_target(&self, bus: u32, key: u32, param: u32) -> Option<f64> {
        self.morph.as_ref()?.params.iter().find(|g| (g.bus, g.key, g.param) == (bus, key, param)).map(|g| g.to)
    }

    /// A slot moved to other channels: its scene points, glides and bus
    /// parameters follow it.
    pub(super) fn remap(&mut self, mv: &super::ChannelMove) {
        for s in &mut self.list {
            for p in &mut s.points {
                (p.input, p.output) = (mv.input(p.input), mv.output(p.output));
            }
            for q in &mut s.params {
                q.bus_at = mv.output(q.bus_at);
            }
        }
        self.safe.inputs.iter_mut().for_each(|c| *c = mv.input(*c));
        self.safe.outputs.iter_mut().for_each(|c| *c = mv.output(*c));
        self.safe.inputs.sort_unstable();
        self.safe.outputs.sort_unstable();
        for q in self.effects.values_mut().flatten() {
            q.bus_at = mv.output(q.bus_at);
        }
        if let Some(m) = &mut self.morph {
            for r in &mut m.routes {
                (r.input, r.output) = (mv.input(r.input), mv.output(r.output));
            }
        }
    }

    /// Channels that are gone are safe no longer: whatever takes their place
    /// starts like any other channel.
    pub(super) fn channels_gone(&mut self, inputs: std::ops::Range<u32>, outputs: std::ops::Range<u32>) {
        self.safe.inputs.retain(|c| !inputs.contains(c));
        self.safe.outputs.retain(|c| !outputs.contains(c));
    }

    /// Whether recalling `scene` also makes and removes routes.
    pub(super) fn restores_routes(&self, scene: &str) -> bool {
        self.full.contains(scene)
    }

    /// Whether any scene has a route from one of these inputs or to one of
    /// these outputs.
    pub(super) fn routes_any(&self, inputs: &std::ops::Range<u32>, outputs: &std::ops::Range<u32>) -> bool {
        self.list.iter().flat_map(|s| &s.points).any(|p| inputs.contains(&p.input) || outputs.contains(&p.output))
    }

    pub(super) fn safe(&self) -> &RecallSafe {
        &self.safe
    }

    /// The user changed a route: its glide stops, and the mix no longer
    /// matches the current scene.
    pub(super) fn route_changed(&mut self, input: u32, output: u32) {
        if let Some(m) = &mut self.morph {
            m.routes.retain(|g| (g.input, g.output) != (input, output));
        }
        self.current = None;
    }

    /// Whether a morph is moving this parameter.
    pub(super) fn is_gliding(&self, bus: u32, key: u32, param: u32) -> bool {
        self.morph.as_ref().is_some_and(|m| m.params.iter().any(|g| (g.bus, g.key, g.param) == (bus, key, param)))
    }

    /// The effect was replaced, unloaded or given a new state: the morph no
    /// longer moves its parameters.
    pub(super) fn effect_changed(&mut self, bus: u32, key: u32) {
        if let Some(m) = &mut self.morph {
            m.params.retain(|g| (g.bus, g.key) != (bus, key));
        }
    }

    /// The highest effect key any scene has values for on the bus at `at`.
    pub(super) fn last_key(&self, at: u32) -> Option<u32> {
        self.effects.values().flatten().filter(|q| q.bus_at == at).map(|q| q.key).max()
    }

    /// An effect is on another bus now: (its place, the bus's send column)
    /// before and after. What the scenes hold for it, and a morph that moves
    /// it, go along.
    pub(super) fn effect_renamed(&mut self, (from, at): ((u32, u32), u32), (to, new_at): ((u32, u32), u32)) {
        if let Some(m) = &mut self.morph {
            for g in m.params.iter_mut().filter(|g| (g.bus, g.key) == from) {
                (g.bus, g.key) = to;
            }
        }
        for i in 0..self.list.len() {
            let mut values = self.values(&self.list[i]);
            if !values.iter().any(|v| (v.bus_at, v.key) == (at, from.1)) {
                continue;
            }
            // Left over from an effect that is gone.
            values.retain(|v| (v.bus_at, v.key) != (new_at, to.1));
            for v in values.iter_mut().filter(|v| (v.bus_at, v.key) == (at, from.1)) {
                (v.bus_at, v.key) = (new_at, to.1);
            }
            let (first, others): (Vec<_>, Vec<_>) = values.into_iter().partition(|v| v.key == 0);
            let scene = &mut self.list[i];
            scene.params =
                first.iter().map(|v| SceneParam { bus_at: v.bus_at, param: v.param, value: v.value }).collect();
            if others.is_empty() {
                self.effects.remove(&scene.name);
            } else {
                self.effects.insert(scene.name.clone(), others);
            }
        }
    }

    /// Every parameter value of a scene, each with its effect's key.
    fn values(&self, scene: &Scene) -> Vec<SceneEffectParam> {
        let first =
            scene.params.iter().map(|q| SceneEffectParam { bus_at: q.bus_at, key: 0, param: q.param, value: q.value });
        first.chain(self.effects.get(&scene.name).into_iter().flatten().copied()).collect()
    }

    /// The mix changed by other means than a recall.
    pub(super) fn mix_changed(&mut self) {
        self.current = None;
    }

    /// The user changed a plugin parameter.
    pub(super) fn param_changed(&mut self, bus: u32, key: u32, param: u32) {
        if let Some(m) = &mut self.morph {
            m.params.retain(|g| (g.bus, g.key, g.param) != (bus, key, param));
        }
        self.current = None;
    }
}

fn check(name: &str, morph_ms: u32) -> Result<String, EngineError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EngineError::SceneName);
    }
    if morph_ms > MAX_MORPH_MS {
        return Err(EngineError::MorphTime);
    }
    Ok(name.to_string())
}

impl Engine {
    /// Captures every route's values and every loaded plugin's settable
    /// parameters as scene `name` (replacing a scene with that name).
    pub fn save_scene(&mut self, name: &str, morph_ms: u32) -> Result<(), EngineError> {
        let name = check(name, morph_ms)?;
        // A route on its way out is not part of the mix any more.
        let leaving: BTreeSet<(u32, u32)> = self
            .scenes
            .morph
            .iter()
            .flat_map(|m| m.routes.iter().filter(|g| g.remove).map(|g| (g.input, g.output)))
            .collect();
        let points = self
            .matrix
            .points()
            .into_iter()
            .filter(|(input, output, _)| !leaving.contains(&(*input, *output)))
            .map(|(input, output, p)| PointState { input, output, gain_db: p.gain_db, mute: p.mute, invert: p.invert })
            .collect();
        let (mut params, mut effects) = (Vec::new(), Vec::new());
        for (bus, chain) in &self.chains {
            let Some((bus_at, _)) = self.bus_place(*bus) else { continue };
            for e in &chain.effects {
                let EffectPlugin::Loaded(control) = &e.plugin else { continue };
                for q in control.params().into_iter().filter(|q| !q.read_only) {
                    match e.key {
                        0 => params.push(SceneParam { bus_at, param: q.id, value: q.value }),
                        key => effects.push(SceneEffectParam { bus_at, key, param: q.id, value: q.value }),
                    }
                }
            }
        }
        // Updating a scene keeps how it recalls; a new one restores its routes.
        let known = self.scene(&name).is_some();
        self.put_scene(Scene { name: name.clone(), morph_ms, points, params })?;
        self.put_scene_effects(&name, effects)?;
        if !known {
            self.scenes.full.insert(name);
        }
        Ok(())
    }

    /// Stores a scene's values for effects other than those with key 0.
    fn put_scene_effects(&mut self, name: &str, params: Vec<SceneEffectParam>) -> Result<(), EngineError> {
        if self.scene(name).is_none() {
            return Err(EngineError::NoScene(name.into()));
        }
        if params.is_empty() {
            self.scenes.effects.remove(name);
        } else {
            self.scenes.effects.insert(name.into(), params);
        }
        Ok(())
    }

    /// The record that follows a scene's `PutScene`, if it needs one.
    pub fn scene_effects_command(&self, name: &str) -> Option<Command> {
        let params = self.scenes.effects.get(name)?.clone();
        Some(Command::PutSceneEffects { name: name.into(), params })
    }

    /// Whether recalling scene `name` also makes and removes routes.
    pub fn set_scene_routes(&mut self, name: &str, restore: bool) -> Result<(), EngineError> {
        if self.scene(name).is_none() {
            return Err(EngineError::NoScene(name.to_string()));
        }
        if restore {
            self.scenes.full.insert(name.to_string());
        } else {
            self.scenes.full.remove(name);
        }
        Ok(())
    }

    /// The scenes that restore their routes, by name.
    pub fn scene_routes(&self) -> Vec<String> {
        self.scenes.full.iter().cloned().collect()
    }

    /// Channels no recall touches.
    pub fn recall_safe(&self) -> &RecallSafe {
        &self.scenes.safe
    }

    pub fn set_recall_safe(&mut self, mut safe: RecallSafe) -> Result<(), EngineError> {
        // The soundboard's rows sit after the device rows.
        let rows = self.cfg.max_inputs + crate::soundboard::CHANNELS;
        for (list, max) in [(&mut safe.inputs, rows), (&mut safe.outputs, self.cfg.max_outputs)] {
            list.sort_unstable();
            list.dedup();
            if list.last().is_some_and(|c| *c as usize >= max) {
                return Err(EngineError::OutOfRange);
            }
        }
        self.scenes.safe = safe;
        Ok(())
    }

    /// Stores a scene as given (replacing one with its name).
    pub fn put_scene(&mut self, mut scene: Scene) -> Result<(), EngineError> {
        scene.name = check(&scene.name, scene.morph_ms)?;
        self.scenes.effects.remove(&scene.name);
        match self.scenes.list.iter_mut().find(|s| s.name == scene.name) {
            Some(s) => *s = scene,
            None => self.scenes.list.push(scene),
        }
        Ok(())
    }

    pub fn delete_scene(&mut self, name: &str) -> Result<(), EngineError> {
        let before = self.scenes.list.len();
        self.scenes.list.retain(|s| s.name != name);
        if self.scenes.list.len() == before {
            return Err(EngineError::NoScene(name.to_string()));
        }
        self.scenes.full.remove(name);
        self.scenes.effects.remove(name);
        if self.scenes.current.as_deref() == Some(name) {
            self.scenes.current = None;
        }
        Ok(())
    }

    pub fn set_scene_morph(&mut self, name: &str, morph_ms: u32) -> Result<(), EngineError> {
        check(name, morph_ms)?;
        let s =
            self.scenes.list.iter_mut().find(|s| s.name == name).ok_or_else(|| EngineError::NoScene(name.into()))?;
        s.morph_ms = morph_ms;
        Ok(())
    }

    pub fn scene(&self, name: &str) -> Option<&Scene> {
        self.scenes.list.iter().find(|s| s.name == name)
    }

    pub fn scene_infos(&self) -> Vec<SceneInfo> {
        self.scenes
            .list
            .iter()
            .map(|s| SceneInfo {
                name: s.name.clone(),
                morph_ms: s.morph_ms,
                routes: s.points.len() as u32,
                params: (s.params.len() + self.scenes.effects.get(&s.name).map_or(0, Vec::len)) as u32,
            })
            .collect()
    }

    /// The scene last recalled, while the mix still matches it.
    pub fn current_scene(&self) -> Option<&str> {
        self.scenes.current.as_deref()
    }

    pub fn morphing(&self) -> bool {
        self.scenes.morph.is_some()
    }

    /// Recalls scene `name` starting at `now`: glides over its morph time, or
    /// at once if `instant` (start-up replay) or its morph time is 0.
    pub fn recall_scene_at(&mut self, name: &str, now: Instant, instant: bool) -> Result<(), EngineError> {
        let mut scene = self.scene(name).cloned().ok_or_else(|| EngineError::NoScene(name.into()))?;
        let full = self.scenes.restores_routes(name);
        // What the user marked safe is as if the scene did not mention it.
        scene.points.retain(|p| !self.scenes.safe.covers(p.input, p.output));
        scene.params.retain(|p| !self.scenes.safe.outputs.contains(&p.bus_at));
        let mut values = self.scenes.values(&scene);
        values.retain(|v| !self.scenes.safe.outputs.contains(&v.bus_at));
        // Racks: what this scene feeds comes in, what it no longer feeds rings
        // out. A morph still feeds the outgoing racks while it runs, so they
        // drain at its end (the tick reconciles), not at its start.
        let before = self.fed_now();
        let after = self.fed_after(&scene);
        if instant || scene.morph_ms == 0 {
            self.switch_racks(&before, &after);
        } else {
            for &bus in after.difference(&before) {
                if self.racks.get(&bus).is_some_and(|s| *s != RackState::Active) {
                    self.activate_rack(bus);
                }
            }
        }
        // What a running morph was moving and this scene does not cover is
        // finished at once, not left part-way.
        if let Some(old) = self.scenes.morph.take() {
            for g in old.routes {
                let covered = scene.points.iter().any(|p| (p.input, p.output) == (g.input, g.output));
                if !covered && g.remove {
                    self.drop_route(g.input, g.output);
                } else if !covered && self.matrix.point(g.input, g.output).is_some() {
                    let end = PointParams { gain_db: g.to_db, mute: g.to_mute, invert: g.invert };
                    let _ = self.matrix.set_point(g.input, g.output, end);
                }
            }
            for g in old.params {
                let at = self.slots.iter().find(|s| s.state.id == g.bus).map(|s| s.state.first_output);
                let covered = values.iter().any(|v| (Some(v.bus_at), v.key, v.param) == (at, g.key, g.param));
                if !covered {
                    if let Some(control) = self.control_mut(g.bus, g.key) {
                        let _ = control.set_param(g.param, g.to);
                    }
                }
            }
        }
        // Editor changes waiting to be saved are superseded by the recall.
        for v in &values {
            self.edits_held.remove(&(v.bus_at, v.key, v.param));
        }
        let mut routes = Vec::new();
        if full {
            let held: BTreeSet<(u32, u32)> = scene.points.iter().map(|p| (p.input, p.output)).collect();
            for (input, output, cur) in self.matrix.points() {
                if held.contains(&(input, output)) || self.scenes.safe.covers(input, output) {
                    continue;
                }
                let from_db = if cur.mute { SILENT_DB } else { cur.gain_db.max(SILENT_DB) };
                routes.push(RouteGlide {
                    input,
                    output,
                    from_db,
                    to_db: SILENT_DB,
                    to_mute: true,
                    invert: cur.invert,
                    remove: true,
                });
            }
            for p in &scene.points {
                if self.matrix.point(p.input, p.output).is_some() || !self.has_channels(p.input, p.output) {
                    continue;
                }
                // Made silent; it glides up below.
                let start = PointParams { gain_db: SILENT_DB, mute: p.mute, invert: p.invert };
                if let Err(EngineError::BusLoop) = self.set_point(p.input, p.output, start) {
                    // A route that is leaving stands in its way: those go now.
                    for g in routes.extract_if(.., |g| g.remove) {
                        self.drop_route(g.input, g.output);
                    }
                    let _ = self.set_point(p.input, p.output, start);
                }
            }
        }
        for p in &scene.points {
            let Some(cur) = self.matrix.point(p.input, p.output) else { continue };
            if (cur.gain_db, cur.mute, cur.invert) == (p.gain_db, p.mute, p.invert) {
                continue; // already there
            }
            let from_db = if cur.mute { SILENT_DB } else { cur.gain_db.max(SILENT_DB) };
            if cur.mute || cur.invert != p.invert {
                // Unmute at silence (it glides up from there); phase switches now.
                let start = PointParams { gain_db: from_db, mute: false, invert: p.invert };
                let _ = self.matrix.set_point(p.input, p.output, start);
            }
            routes.push(RouteGlide {
                input: p.input,
                output: p.output,
                from_db,
                to_db: p.gain_db,
                to_mute: p.mute,
                invert: p.invert,
                remove: false,
            });
        }
        let mut params = Vec::new();
        for sp in &values {
            let Ok(bus) = self.resolve_bus(&BusRef::At(sp.bus_at)) else { continue };
            self.keep_failed_value(bus, sp.key, sp.param, sp.value);
            let Some(control) = self.control_mut(bus, sp.key) else { continue };
            let Some(q) = control.params().into_iter().find(|q| q.id == sp.param && !q.read_only) else { continue };
            if q.value == sp.value {
                continue; // already there
            }
            if q.stepped {
                let _ = control.set_param(sp.param, sp.value);
            } else {
                params.push(ParamGlide {
                    bus,
                    key: sp.key,
                    param: sp.param,
                    from: q.value,
                    to: sp.value,
                    sent: q.value,
                });
            }
        }
        let duration = if instant { Duration::ZERO } else { Duration::from_millis(u64::from(scene.morph_ms)) };
        self.scenes.morph = Some(Morph { started: now, duration, routes, params });
        self.scenes.current = Some(scene.name);
        self.macros_follow(&values);
        self.advance_morph(now);
        Ok(())
    }

    /// Moves the running morph to where it should be at `now`.
    pub fn advance_morph(&mut self, now: Instant) {
        if self.scenes.morph.is_none() {
            return;
        }
        // Changes made in a plugin's own editor stop that parameter's glide.
        self.collect_plugin_edits();
        let Some(mut m) = self.scenes.morph.take() else { return };
        // A route removed meanwhile (by the user, a slot removal, a new bus)
        // stays removed.
        let matrix = &self.matrix;
        m.routes.retain(|g| matrix.point(g.input, g.output).is_some());
        let t = if m.duration.is_zero() {
            1.0
        } else {
            (now.saturating_duration_since(m.started).as_secs_f64() / m.duration.as_secs_f64()).min(1.0)
        };
        for g in &m.routes {
            let p = if t >= 1.0 {
                PointParams { gain_db: g.to_db, mute: g.to_mute, invert: g.invert }
            } else {
                let to = if g.to_mute { SILENT_DB } else { g.to_db.max(SILENT_DB) };
                let db = g.from_db + (to - g.from_db) * t as f32;
                PointParams { gain_db: db, mute: false, invert: g.invert }
            };
            let _ = self.matrix.set_point(g.input, g.output, p);
        }
        let mut unsent = false;
        for g in &mut m.params {
            let Some(control) = self.control_mut(g.bus, g.key) else { continue };
            let v = if t >= 1.0 { g.to } else { g.from + (g.to - g.from) * t };
            if v != g.sent {
                match control.set_param(g.param, v) {
                    Ok(()) => g.sent = v,
                    Err(_) => unsent = true,
                }
            }
            unsent |= g.sent != g.to && t >= 1.0;
        }
        if t >= 1.0 {
            // Silent now: the routes the scene does not hold go.
            let gone: Vec<(u32, u32)> = m.routes.extract_if(.., |g| g.remove).map(|g| (g.input, g.output)).collect();
            for (input, output) in gone {
                self.drop_route(input, output);
            }
        }
        // Done once every final value went through (a full queue: next tick).
        if t < 1.0 || unsent {
            self.scenes.morph = Some(m);
        } else {
            // A recalled scene can leave several members of a radio set on.
            self.settle_radios();
        }
    }

    /// Removes a route a recall does away with.
    fn drop_route(&mut self, input: u32, output: u32) {
        let _ = self.matrix.remove_point(input, output);
        self.plan_dirty |= self.buses > 0;
        self.reconcile_racks();
    }

    /// Whether something (a device, a bus, the soundboard) is at both ends of
    /// a route: a scene does not route channels that are not there.
    pub(super) fn has_channels(&self, input: u32, output: u32) -> bool {
        let within = |first: u32, count: u32, c: u32| c >= first && c - first < count;
        let slots = || self.slots.iter().map(|s| &s.state);
        (input as usize >= self.cfg.max_inputs || slots().any(|s| within(s.first_input, s.inputs, input)))
            && slots().any(|s| within(s.first_output, s.outputs, output))
    }

    /// The routes as they will be when the running morph ends (for saving).
    pub fn settled_points(&self) -> Vec<PointState> {
        self.matrix
            .points()
            .into_iter()
            .filter_map(|(input, output, p)| {
                let glide = self
                    .scenes
                    .morph
                    .as_ref()
                    .and_then(|m| m.routes.iter().find(|g| (g.input, g.output) == (input, output)));
                match glide {
                    Some(g) if g.remove => None,
                    Some(g) => Some(PointState { input, output, gain_db: g.to_db, mute: g.to_mute, invert: g.invert }),
                    None => Some(PointState { input, output, gain_db: p.gain_db, mute: p.mute, invert: p.invert }),
                }
            })
            .collect()
    }

    /// Every scene, as journal records.
    pub fn scene_commands(&self) -> Vec<Command> {
        let mut out: Vec<Command> = self
            .scenes
            .list
            .iter()
            .flat_map(|s| [Some(self.scene_record(s)), self.scene_effects_command(&s.name)])
            .flatten()
            .collect();
        if !self.scenes.safe.is_empty() {
            out.push(Command::SetRecallSafe { safe: self.scenes.safe.clone() });
        }
        out
    }

    /// The command that stores `scene` as it is, how it recalls included.
    pub fn scene_record(&self, scene: &Scene) -> Command {
        if self.scenes.restores_routes(&scene.name) {
            Command::PutFullScene { scene: scene.clone() }
        } else {
            Command::PutScene { scene: scene.clone() }
        }
    }

    pub(super) fn scene_command(&mut self, cmd: &Command) -> Response {
        let r = match cmd {
            Command::SaveScene { name, morph_ms } => self.save_scene(name, *morph_ms),
            // Says how it recalls too: a scene put back is as it was.
            Command::PutScene { scene } => self.put_scene(scene.clone()).map(|()| {
                self.scenes.full.remove(scene.name.trim());
            }),
            Command::PutFullScene { scene } => self.put_scene(scene.clone()).map(|()| {
                self.scenes.full.insert(scene.name.trim().to_string());
            }),
            Command::SetSceneRoutes { name, restore } => self.set_scene_routes(name, *restore),
            Command::SetRecallSafe { safe } => self.set_recall_safe(safe.clone()),
            Command::PutSceneEffects { name, params } => self.put_scene_effects(name, params.clone()),
            Command::DeleteScene { name } => self.delete_scene(name),
            Command::SetSceneMorph { name, morph_ms } => self.set_scene_morph(name, *morph_ms),
            Command::RecallScene { name } => {
                let now = Instant::now();
                let r = self.recall_scene_at(name, now, false);
                if r.is_ok() {
                    // A recall runs the action lists it triggers (journal replay
                    // recalls directly, so it runs their records instead).
                    self.fire_trigger(confluence_api::Trigger::Scene(name.clone()), now);
                }
                r
            }
            Command::ListScenes => return Response::Scenes(self.scene_infos()),
            _ => return Response::Error("not a scene command".into()),
        };
        match r {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error(e.to_string()),
        }
    }
}
