//! The pure diff between two published states and its inverse, shared by the
//! engine (which publishes diffs) and every client (which applies them).

use std::collections::BTreeMap;

use crate::{
    BusChain, BusControls, Change, LoadedPlugin, MidiMonitorEntry, PointState, ScriptletInfo, SlotState, State,
    MIDI_MONITOR_CAPACITY,
};

/// The changes that turn `old` into `new`. Version and status are not compared.
pub fn diff(old: &State, new: &State) -> Vec<Change> {
    let mut out = Vec::new();
    let old_slots: BTreeMap<u32, &SlotState> = old.slots.iter().map(|s| (s.id, s)).collect();
    let new_slots: BTreeMap<u32, &SlotState> = new.slots.iter().map(|s| (s.id, s)).collect();
    for (id, s) in &new_slots {
        match old_slots.get(id) {
            None => out.push(Change::SlotAdded((*s).clone())),
            Some(o) if o != s => out.push(Change::SlotChanged((*s).clone())),
            Some(_) => {}
        }
    }
    for id in old_slots.keys().filter(|id| !new_slots.contains_key(id)) {
        out.push(Change::SlotRemoved { id: *id });
    }
    let key = |p: &PointState| (p.input, p.output);
    let old_points: BTreeMap<(u32, u32), &PointState> = old.points.iter().map(|p| (key(p), p)).collect();
    let new_points: BTreeMap<(u32, u32), &PointState> = new.points.iter().map(|p| (key(p), p)).collect();
    for (k, p) in &new_points {
        if old_points.get(k) != Some(p) {
            out.push(Change::PointSet((*p).clone()));
        }
    }
    for (input, output) in old_points.keys().filter(|k| !new_points.contains_key(k)) {
        out.push(Change::PointRemoved { input: *input, output: *output });
    }
    if old.devices != new.devices {
        out.push(Change::DevicesChanged(new.devices.clone()));
    }
    if old.notices != new.notices {
        out.push(Change::NoticesChanged(new.notices.clone()));
    }
    if old.scenes != new.scenes || old.current_scene != new.current_scene || old.morphing != new.morphing {
        out.push(Change::ScenesChanged(new.scenes.clone(), new.current_scene.clone(), new.morphing));
    }
    if old.midi_inputs != new.midi_inputs
        || old.midi_bindings != new.midi_bindings
        || old.midi_learning != new.midi_learning
    {
        out.push(Change::MidiChanged(new.midi_inputs.clone(), new.midi_bindings.clone(), new.midi_learning));
    }
    if old.peers != new.peers {
        out.push(Change::PeersChanged(new.peers.clone()));
    }
    if old.positions != new.positions {
        out.push(Change::PositionsChanged(new.positions.clone()));
    }
    if old.scripts != new.scripts {
        out.push(Change::ScriptsChanged(new.scripts.clone()));
    }
    if old.midi_curves != new.midi_curves || old.widget_groups != new.widget_groups {
        out.push(Change::WidgetsChanged(new.midi_curves.clone(), new.widget_groups.clone()));
    }
    if old.action_lists != new.action_lists || old.setlist != new.setlist {
        out.push(Change::ActionsChanged(new.action_lists.clone(), new.setlist.clone()));
    }
    if old.midi_monitor != new.midi_monitor {
        out.push(monitor_change(&old.midi_monitor, &new.midi_monitor));
    }
    if old.rigs != new.rigs || old.current_rig != new.current_rig {
        out.push(Change::RigsChanged(new.rigs.clone(), new.current_rig.clone()));
    }
    if !same_scriptlets(&old.scriptlets, &new.scriptlets) || old.scriptlet_chain != new.scriptlet_chain {
        out.push(Change::ScriptletsChanged(new.scriptlets.clone(), new.scriptlet_chain.clone()));
    }
    if old.plugins != new.plugins || old.bad_plugins != new.bad_plugins {
        out.push(Change::PluginsChanged(new.plugins.clone(), new.bad_plugins.clone()));
    }
    let old_bp: BTreeMap<u32, &LoadedPlugin> = old.bus_plugins.iter().map(|p| (p.bus, p)).collect();
    for p in &new.bus_plugins {
        match old_bp.get(&p.bus) {
            None => out.push(Change::BusPluginSet(p.clone())),
            Some(o) if *o == p => {}
            Some(o) if only_values_differ(o, p) => {
                for (a, b) in o.params.iter().zip(&p.params) {
                    if a != b {
                        out.push(Change::ParamChanged { bus: p.bus, id: b.id, value: b.value, text: b.text.clone() });
                    }
                }
            }
            Some(_) => out.push(Change::BusPluginSet(p.clone())),
        }
    }
    for bus in old_bp.keys().filter(|b| !new.bus_plugins.iter().any(|p| p.bus == **b)) {
        out.push(Change::BusPluginRemoved { bus: *bus });
    }
    if old.tail != new.tail {
        out.push(Change::TailChanged(new.tail));
    }
    if old.soundboard.pads != new.soundboard.pads {
        out.push(Change::SoundPadsChanged(new.soundboard.pads.clone()));
    }
    if old.soundboard.playing != new.soundboard.playing {
        out.push(Change::SoundPlayingChanged(new.soundboard.playing.clone()));
    }
    if old.soundboard.ducking != new.soundboard.ducking {
        out.push(Change::DuckingChanged(new.soundboard.ducking));
    }
    if old.scene_routes != new.scene_routes || old.recall_safe != new.recall_safe {
        out.push(Change::SceneScopeChanged(new.scene_routes.clone(), new.recall_safe.clone()));
    }
    if old.undo != new.undo || old.redo != new.redo {
        out.push(Change::HistoryChanged(new.undo.clone(), new.redo.clone()));
    }
    let old_chains: BTreeMap<u32, &BusChain> = old.bus_chains.iter().map(|c| (c.bus, c)).collect();
    for c in &new.bus_chains {
        match old_chains.get(&c.bus) {
            Some(o) if *o == c => {}
            Some(o) if only_chain_values_differ(o, c) => {
                for (a, b) in o.effects.iter().zip(&c.effects) {
                    for (_, q) in a.plugin.params.iter().zip(&b.plugin.params).filter(|(p, q)| p != q) {
                        out.push(Change::EffectParamChanged {
                            bus: c.bus,
                            key: b.key,
                            id: q.id,
                            value: q.value,
                            text: q.text.clone(),
                        });
                    }
                }
            }
            _ => out.push(Change::BusChainSet(c.clone())),
        }
    }
    for bus in old_chains.keys().filter(|b| !new.bus_chains.iter().any(|c| c.bus == **b)) {
        out.push(Change::BusChainRemoved { bus: *bus });
    }
    let old_controls: BTreeMap<u32, &BusControls> = old.bus_controls.iter().map(|c| (c.bus, c)).collect();
    for c in &new.bus_controls {
        match old_controls.get(&c.bus) {
            Some(o) if *o == c => {}
            Some(o) if only_macro_values_differ(o, c) => {
                for (i, (_, m)) in o.macros.iter().zip(&c.macros).enumerate().filter(|(_, (a, b))| a != b) {
                    out.push(Change::MacroMoved { bus: c.bus, index: i as u8, value: m.value });
                }
            }
            _ => out.push(Change::BusControlsSet(c.clone())),
        }
    }
    for bus in old_controls.keys().filter(|b| !new.bus_controls.iter().any(|c| c.bus == **b)) {
        out.push(Change::BusControlsRemoved { bus: *bus });
    }
    if old.control_bindings != new.control_bindings || old.control_learning != new.control_learning {
        out.push(Change::ControlBindingsChanged(new.control_bindings.clone(), new.control_learning));
    }
    if old.library != new.library {
        out.push(Change::LibraryChanged(new.library.clone()));
    }
    if old.playing != new.playing {
        out.push(Change::PlayingChanged(new.playing.clone()));
    }
    out
}

/// Scriptlets as the diff sees them: their logs are runtime noise (a line per
/// MIDI event would resend the whole library), so only what a client draws
/// from counts as a change.
fn same_scriptlets(old: &[ScriptletInfo], new: &[ScriptletInfo]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(a, b)| {
            a.file == b.file
                && a.name == b.name
                && a.description == b.description
                && a.author == b.author
                && a.version == b.version
                && a.status == b.status
        })
}

/// The change that turns `old` into `new` for the MIDI monitor, which is a
/// ring: normally entries were only appended at the end and, once full, the
/// oldest fell off the front, so only the tail is sent instead of the whole
/// log at every publish. A clear or a wholesale replacement is sent whole.
fn monitor_change(old: &[MidiMonitorEntry], new: &[MidiMonitorEntry]) -> Change {
    if new.starts_with(old) {
        return Change::MidiMonitorAppended(new[old.len()..].to_vec());
    }
    // Full on both sides: old entries fell off the front. The first overlap
    // that starts `new` says how many; appending the rest and trimming to
    // capacity reproduces `new` exactly (any matching overlap does).
    if old.len() == MIDI_MONITOR_CAPACITY && new.len() == MIDI_MONITOR_CAPACITY {
        if let Some(dropped) = (1..=old.len()).find(|k| new.starts_with(&old[*k..])) {
            return Change::MidiMonitorAppended(new[old.len() - dropped..].to_vec());
        }
    }
    Change::MidiMonitorChanged(new.to_vec())
}

/// Same plugin, status and parameter list; only values and their texts differ.
fn only_values_differ(a: &LoadedPlugin, b: &LoadedPlugin) -> bool {
    a.info == b.info
        && a.status == b.status
        && a.latency == b.latency
        && a.has_editor == b.has_editor
        && a.editor_open == b.editor_open
        && a.params.len() == b.params.len()
        && a.params.iter().zip(&b.params).all(|(x, y)| {
            let (mut x, mut y) = (x.clone(), y.clone());
            (x.value, x.text, y.value, y.text) = (0.0, String::new(), 0.0, String::new());
            x == y
        })
}

/// Same effects in the same order; only their values and texts differ.
fn only_chain_values_differ(a: &BusChain, b: &BusChain) -> bool {
    a.latency == b.latency
        && a.effects.len() == b.effects.len()
        && a.effects
            .iter()
            .zip(&b.effects)
            .all(|(x, y)| x.key == y.key && x.bypassed == y.bypassed && only_values_differ(&x.plugin, &y.plugin))
}

/// Same modulators and macros; only how far macros are turned differs.
fn only_macro_values_differ(a: &BusControls, b: &BusControls) -> bool {
    a.modulators == b.modulators
        && a.macros.len() == b.macros.len()
        && a.macros.iter().zip(&b.macros).all(|(x, y)| x.name == y.name && x.links == y.links)
}

impl State {
    /// Applies `changes` (from [`diff`]), keeping slots sorted by id and
    /// points by (input, output). Does not touch `version` or `status`.
    pub fn apply(&mut self, changes: &[Change]) {
        for c in changes {
            match c {
                Change::SlotAdded(s) | Change::SlotChanged(s) => match self.slots.binary_search_by_key(&s.id, |x| x.id)
                {
                    Ok(i) => self.slots[i] = s.clone(),
                    Err(i) => self.slots.insert(i, s.clone()),
                },
                Change::SlotRemoved { id } => self.slots.retain(|s| s.id != *id),
                Change::PointSet(p) => {
                    match self.points.binary_search_by_key(&(p.input, p.output), |x| (x.input, x.output)) {
                        Ok(i) => self.points[i] = p.clone(),
                        Err(i) => self.points.insert(i, p.clone()),
                    }
                }
                Change::PointRemoved { input, output } => {
                    self.points.retain(|p| (p.input, p.output) != (*input, *output));
                }
                Change::DevicesChanged(d) => self.devices = d.clone(),
                Change::NoticesChanged(n) => self.notices = n.clone(),
                Change::ScenesChanged(scenes, current, morphing) => {
                    self.scenes = scenes.clone();
                    self.current_scene = current.clone();
                    self.morphing = *morphing;
                }
                Change::MidiChanged(inputs, bindings, learning) => {
                    self.midi_inputs = inputs.clone();
                    self.midi_bindings = bindings.clone();
                    self.midi_learning = *learning;
                }
                Change::ScriptsChanged(scripts) => self.scripts = scripts.clone(),
                Change::WidgetsChanged(curves, groups) => {
                    self.midi_curves = curves.clone();
                    self.widget_groups = groups.clone();
                }
                Change::ActionsChanged(lists, setlist) => {
                    self.action_lists = lists.clone();
                    self.setlist = setlist.clone();
                }
                Change::MidiMonitorChanged(entries) => self.midi_monitor = entries.clone(),
                Change::MidiMonitorAppended(entries) => {
                    self.midi_monitor.extend(entries.iter().cloned());
                    let excess = self.midi_monitor.len().saturating_sub(MIDI_MONITOR_CAPACITY);
                    self.midi_monitor.drain(..excess);
                }
                Change::RigsChanged(rigs, current) => {
                    self.rigs = rigs.clone();
                    self.current_rig = current.clone();
                }
                Change::ScriptletsChanged(scriptlets, chain) => {
                    self.scriptlets = scriptlets.clone();
                    self.scriptlet_chain = chain.clone();
                }
                Change::PeersChanged(peers) => self.peers = peers.clone(),
                Change::PositionsChanged(p) => self.positions = p.clone(),
                Change::PluginsChanged(found, bad) => {
                    self.plugins = found.clone();
                    self.bad_plugins = bad.clone();
                }
                Change::BusPluginSet(p) => match self.bus_plugins.binary_search_by_key(&p.bus, |x| x.bus) {
                    Ok(i) => self.bus_plugins[i] = p.clone(),
                    Err(i) => self.bus_plugins.insert(i, p.clone()),
                },
                Change::BusPluginRemoved { bus } => self.bus_plugins.retain(|p| p.bus != *bus),
                Change::ParamChanged { bus, id, value, text } => {
                    if let Some(p) = self.bus_plugins.iter_mut().find(|p| p.bus == *bus) {
                        if let Some(q) = p.params.iter_mut().find(|q| q.id == *id) {
                            q.value = *value;
                            q.text = text.clone();
                        }
                    }
                }
                Change::TailChanged(t) => self.tail = *t,
                Change::SoundPadsChanged(pads) => self.soundboard.pads = pads.clone(),
                Change::SoundPlayingChanged(playing) => self.soundboard.playing = playing.clone(),
                Change::DuckingChanged(ducking) => self.soundboard.ducking = *ducking,
                Change::SceneScopeChanged(routes, safe) => {
                    (self.scene_routes, self.recall_safe) = (routes.clone(), safe.clone());
                }
                Change::HistoryChanged(undo, redo) => (self.undo, self.redo) = (undo.clone(), redo.clone()),
                Change::BusChainSet(c) => match self.bus_chains.binary_search_by_key(&c.bus, |x| x.bus) {
                    Ok(i) => self.bus_chains[i] = c.clone(),
                    Err(i) => self.bus_chains.insert(i, c.clone()),
                },
                Change::BusChainRemoved { bus } => self.bus_chains.retain(|c| c.bus != *bus),
                Change::EffectParamChanged { bus, key, id, value, text } => {
                    let effect = self.bus_chains.iter_mut().find(|c| c.bus == *bus).and_then(|c| c.effect_mut(*key));
                    if let Some(q) = effect.and_then(|e| e.plugin.params.iter_mut().find(|q| q.id == *id)) {
                        q.value = *value;
                        q.text = text.clone();
                    }
                }
                Change::BusControlsSet(c) => match self.bus_controls.binary_search_by_key(&c.bus, |x| x.bus) {
                    Ok(i) => self.bus_controls[i] = c.clone(),
                    Err(i) => self.bus_controls.insert(i, c.clone()),
                },
                Change::BusControlsRemoved { bus } => self.bus_controls.retain(|c| c.bus != *bus),
                Change::MacroMoved { bus, index, value } => {
                    let c = self.bus_controls.iter_mut().find(|c| c.bus == *bus);
                    if let Some(m) = c.and_then(|c| c.macros.get_mut(*index as usize)) {
                        m.value = *value;
                    }
                }
                Change::ControlBindingsChanged(bindings, learning) => {
                    self.control_bindings = bindings.clone();
                    self.control_learning = *learning;
                }
                Change::LibraryChanged(l) => self.library = l.clone(),
                Change::PlayingChanged(p) => self.playing = p.clone(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ClockRole, DeviceInfo, DeviceKind, EngineStatus, PointState, PositionState, PositionStatus, SlotState, State,
    };
    use proptest::prelude::*;

    fn status() -> EngineStatus {
        EngineStatus {
            master: "internal".into(),
            sample_rate: 48_000.0,
            block: 256,
            blocks: 0,
            dsp_load: 0.0,
            xruns: 0,
        }
    }

    fn slot(id: u32, online: bool) -> SlotState {
        SlotState {
            input_names: Vec::new(),
            output_names: Vec::new(),
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            id,
            name: format!("slot {id}"),
            device: String::new(),
            role: ClockRole::Soft,
            online,
            first_input: id * 2,
            inputs: 2,
            first_output: id * 2,
            outputs: 2,
            color: None,
        }
    }

    fn point(input: u32, output: u32, gain_db: f32) -> PointState {
        PointState { input, output, gain_db, mute: false, invert: false }
    }

    fn state(slots: Vec<SlotState>, points: Vec<PointState>) -> State {
        State {
            version: 0,
            status: status(),
            slots,
            points,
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
            setlist: crate::SetlistState::default(),
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: crate::TailState::default(),
            soundboard: crate::SoundboardState::default(),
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

    fn plugin(bus: u32, gain: f64) -> crate::LoadedPlugin {
        crate::LoadedPlugin {
            bus,
            info: crate::PluginInfo {
                path: "t.clap".into(),
                id: "t".into(),
                name: "T".into(),
                vendor: "V".into(),
                version: "1".into(),
            },
            status: crate::PluginStatus::Running,
            latency: 0,
            has_editor: true,
            editor_open: false,
            params: vec![crate::ParamState {
                id: 1,
                name: "Gain".into(),
                module: String::new(),
                min: -60.0,
                max: 12.0,
                default: 0.0,
                value: gain,
                text: format!("{gain:.1} dB"),
                stepped: false,
                read_only: false,
            }],
        }
    }

    #[test]
    fn tail_changes_are_found_and_applied() {
        let a = state(vec![], vec![]);
        let mut b = a.clone();
        b.tail = crate::TailState { enabled: false, timeout_ms: 2500 };
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::TailChanged(b.tail)]);
        let mut applied = a;
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(diff(&b, &b).is_empty());
    }

    #[test]
    fn peer_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.peers = vec![crate::Peer { name: "Lilith".into(), address: "192.168.50.12".into(), port: 6990 }];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::PeersChanged(b.peers.clone())]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
    }

    #[test]
    fn script_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.scripts = vec![crate::ScriptInfo {
            name: "mute".into(),
            source: "function on_midi(m) end".into(),
            enabled: true,
            status: crate::ScriptStatus::Stopped("boom".into()),
            log: vec!["hello".into()],
        }];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::ScriptsChanged(b.scripts.clone())]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
    }

    #[test]
    fn scriptlet_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.scriptlets = vec![crate::ScriptletInfo {
            file: "transpose.luau".into(),
            name: "Transpose".into(),
            description: "Moves notes".into(),
            author: "Confluence".into(),
            version: "1.0.0".into(),
            status: crate::ScriptletStatus::Running,
            log: Vec::new(),
        }];
        b.scriptlet_chain = vec!["transpose.luau".into()];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::ScriptletsChanged(b.scriptlets.clone(), b.scriptlet_chain.clone())]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(diff(&b, &b).is_empty());
        // A log line alone is not a state change: it would resend the library
        // on every MIDI event.
        let mut logged = b.clone();
        logged.scriptlets[0].log = vec!["a line".into()];
        assert!(diff(&b, &logged).is_empty());
        // Its status still is.
        let mut stopped = b.clone();
        stopped.scriptlets[0].status = crate::ScriptletStatus::Stopped("boom".into());
        assert_eq!(diff(&b, &stopped).len(), 1);
    }

    #[test]
    fn midi_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.midi_inputs = vec!["nanoKONTROL2".into()];
        b.midi_bindings =
            vec![crate::MidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7, input: 0, output: 0 }];
        b.midi_learning = Some((0, 1));
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::MidiChanged(b.midi_inputs.clone(), b.midi_bindings.clone(), Some((0, 1)))]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
    }

    #[test]
    fn changes_of_what_plays_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        let input = crate::NoteInput { low: 60, ..Default::default() };
        b.playing.instruments = vec![(1, 0)];
        b.playing.inputs = vec![crate::BusNotes { bus: 1, input: input.clone() }];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::PlayingChanged(b.playing.clone())]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(applied.playing.is_instrument(1, 0) && !applied.playing.is_instrument(1, 1));
        assert!(applied.playing.plays(1) && !applied.playing.plays(2));
        assert_eq!((applied.playing.input(1), applied.playing.input(2)), (Some(&input), None));
    }

    #[test]
    fn action_and_monitor_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.action_lists = vec![crate::ActionList {
            name: "Intro".into(),
            trigger: crate::Trigger::Marker("Start".into()),
            actions: vec![crate::Action::Wait { ms: 100 }],
        }];
        b.setlist = crate::SetlistState {
            songs: vec![crate::Song { name: "One".into(), parts: vec!["Verse".into()] }],
            song: Some("One".into()),
            part: Some("Verse".into()),
        };
        b.midi_monitor = vec![crate::MidiMonitorEntry {
            at_ms: 5,
            device: "Pad".into(),
            channel: 1,
            kind: crate::MidiKind::NoteOn,
            number: 36,
            value: 100,
        }];
        let changes = diff(&a, &b);
        assert_eq!(
            changes,
            vec![
                Change::ActionsChanged(b.action_lists.clone(), b.setlist.clone()),
                Change::MidiMonitorAppended(b.midi_monitor.clone()),
            ]
        );
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(diff(&b, &b).is_empty());
    }

    fn monitor_entry(i: u64) -> crate::MidiMonitorEntry {
        crate::MidiMonitorEntry {
            at_ms: i,
            device: "Pad".into(),
            channel: 1,
            kind: crate::MidiKind::NoteOn,
            number: 36,
            value: i as u8,
        }
    }

    #[test]
    fn the_monitor_sends_only_its_new_tail() {
        let mut a = state(vec![], vec![]);
        a.midi_monitor = vec![monitor_entry(1), monitor_entry(2)];
        let mut b = a.clone();
        b.midi_monitor.extend([monitor_entry(3), monitor_entry(4)]);
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::MidiMonitorAppended(vec![monitor_entry(3), monitor_entry(4)])]);
        a.apply(&changes);
        assert_eq!(a.midi_monitor, b.midi_monitor);
        assert_eq!(diff(&b, &b), Vec::new());
    }

    #[test]
    fn a_full_monitor_sends_only_what_was_appended() {
        let mut a = state(vec![], vec![]);
        a.midi_monitor = (0..MIDI_MONITOR_CAPACITY as u64).map(monitor_entry).collect();
        let mut b = a.clone();
        b.midi_monitor.push(monitor_entry(MIDI_MONITOR_CAPACITY as u64 + 1));
        b.midi_monitor.remove(0);
        let changes = diff(&a, &b);
        assert_eq!(
            changes,
            vec![Change::MidiMonitorAppended(vec![monitor_entry(MIDI_MONITOR_CAPACITY as u64 + 1)])],
            "one entry fell off the front and one was added: only the new one is sent"
        );
        a.apply(&changes);
        assert_eq!(a.midi_monitor, b.midi_monitor);
    }

    #[test]
    fn clearing_the_monitor_is_sent_whole() {
        let mut a = state(vec![], vec![]);
        a.midi_monitor = vec![monitor_entry(1), monitor_entry(2)];
        let mut b = a.clone();
        b.midi_monitor.clear();
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::MidiMonitorChanged(Vec::new())]);
        a.apply(&changes);
        assert!(a.midi_monitor.is_empty());
    }

    #[test]
    fn appended_state_fields_stay_at_the_end() {
        let a = state(vec![slot(1, true)], vec![point(0, 0, 0.0)]);
        let mut b = a.clone();
        b.midi_curves = vec![crate::MidiCurve {
            control: crate::MidiControl { device: "Pad".into(), channel: 1, cc: 7 },
            curve: crate::ScaleCurve::SCurve,
        }];
        b.widget_groups = vec![crate::WidgetGroup::new(
            "G",
            crate::WidgetKind::Gang,
            crate::WidgetMember::direct(crate::MidiControl { device: "Pad".into(), channel: 1, cc: 7 }),
        )];
        b.action_lists = vec![crate::ActionList {
            name: "Intro".into(),
            trigger: crate::Trigger::Marker("Start".into()),
            actions: vec![crate::Action::Wait { ms: 100 }],
        }];
        b.setlist = crate::SetlistState {
            songs: vec![crate::Song { name: "One".into(), parts: vec!["Verse".into()] }],
            song: Some("One".into()),
            part: Some("Verse".into()),
        };
        b.midi_monitor = vec![monitor_entry(5)];
        b.rigs = vec![crate::RigInfo { name: "Main".into(), bindings: 1, curves: 0, groups: 0 }];
        b.current_rig = Some("Main".into());
        b.scene_routes = vec!["Verse".into()];
        b.recall_safe = crate::RecallSafe { inputs: vec![1], outputs: vec![2, 3] };
        b.undo = Some("route change".into());
        b.redo = Some("rename".into());
        b.library = crate::LibraryStatus { revision: 4, kept: 2, ..Default::default() };
        b.playing = crate::Playing { instruments: vec![(1, 2)], ..Default::default() };
        let mut followed = a.clone();
        followed.apply(&diff(&a, &b));
        assert_eq!((followed.scene_routes, followed.recall_safe), (b.scene_routes.clone(), b.recall_safe.clone()));
        assert_eq!((followed.library, followed.playing), (b.library.clone(), b.playing.clone()));
        assert_eq!((followed.undo, followed.redo), (b.undo.clone(), b.redo.clone()));
        let ea = postcard::to_allocvec(&a).unwrap();
        let eb = postcard::to_allocvec(&b).unwrap();
        // The fields added since are exactly the encoding's tail, in order,
        // and everything before them encodes the same: an older client decodes
        // its own fields and stops, a newer one reads the tail it knows.
        let tail = postcard::to_allocvec(&(
            a.midi_curves.clone(),
            a.widget_groups.clone(),
            a.action_lists.clone(),
            a.setlist.clone(),
            a.midi_monitor.clone(),
            a.rigs.clone(),
            a.current_rig.clone(),
            a.scriptlets.clone(),
            a.scriptlet_chain.clone(),
            a.tail,
            a.soundboard.clone(),
            (a.scene_routes.clone(), a.recall_safe.clone(), a.undo.clone(), a.redo.clone()),
            a.bus_chains.clone(),
            (a.bus_controls.clone(), a.control_bindings.clone(), a.control_learning),
            (a.library.clone(), a.playing.clone()),
        ))
        .unwrap();
        assert!(ea.ends_with(&tail), "the appended fields are the last bytes");
        let old = ea.len() - tail.len();
        assert_eq!(ea[..old], eb[..old], "the fields before them encode the same");
        assert_eq!(postcard::from_bytes::<State>(&ea).unwrap(), a);
        assert_eq!(postcard::from_bytes::<State>(&eb).unwrap(), b);
    }

    #[test]
    fn scene_changes_are_found_and_applied() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.scenes = vec![crate::SceneInfo { name: "Verse".into(), morph_ms: 500, routes: 3, params: 1 }];
        b.current_scene = Some("Verse".into());
        b.morphing = true;
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::ScenesChanged(b.scenes.clone(), Some("Verse".into()), true)]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied, b);
        assert!(diff(&b, &b).is_empty());
    }

    #[test]
    fn a_value_change_is_sent_alone_and_other_changes_resend_the_plugin() {
        let mut a = state(vec![slot(1, true)], vec![]);
        a.bus_plugins = vec![plugin(1, 0.0)];
        let mut b = a.clone();
        b.bus_plugins = vec![plugin(1, -6.0)];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::ParamChanged { bus: 1, id: 1, value: -6.0, text: "-6.0 dB".into() }]);
        let mut applied = a.clone();
        applied.apply(&changes);
        assert_eq!(applied.bus_plugins, b.bus_plugins);

        let mut opened = b.clone();
        opened.bus_plugins[0].editor_open = true;
        assert_eq!(diff(&b, &opened), vec![Change::BusPluginSet(opened.bus_plugins[0].clone())], "editor opened");
        let mut c = b.clone();
        c.bus_plugins[0].status = crate::PluginStatus::Faulted;
        assert_eq!(diff(&b, &c), vec![Change::BusPluginSet(c.bus_plugins[0].clone())]);
        let mut d = c.clone();
        d.bus_plugins.clear();
        d.plugins = vec![plugin(1, 0.0).info];
        let changes = diff(&c, &d);
        assert!(changes.contains(&Change::BusPluginRemoved { bus: 1 }));
        assert!(changes.contains(&Change::PluginsChanged(d.plugins.clone(), Vec::new())));
        let mut applied = c.clone();
        applied.apply(&changes);
        assert_eq!(applied, d);
    }

    #[test]
    fn a_chain_is_sent_whole_when_it_changes_and_by_value_when_only_values_do() {
        let effect = |key, gain| crate::ChainEffect { key, bypassed: false, plugin: plugin(1, gain) };
        let mut a = state(vec![slot(1, true)], vec![]);
        a.bus_chains = vec![BusChain { bus: 1, latency: 0, effects: vec![effect(0, 0.0), effect(1, 0.0)] }];
        let mut b = a.clone();
        b.bus_chains[0].effects[1] = effect(1, -6.0);
        let check = |a: &State, b: &State, want: Vec<Change>| {
            let changes = diff(a, b);
            assert_eq!(changes, want);
            let mut applied = a.clone();
            applied.apply(&changes);
            assert_eq!(&applied, b);
        };
        let value = Change::EffectParamChanged { bus: 1, key: 1, id: 1, value: -6.0, text: "-6.0 dB".into() };
        check(&a, &b, vec![value]);
        let mut moved = b.clone();
        moved.bus_chains[0].effects.swap(0, 1);
        check(&b, &moved, vec![Change::BusChainSet(moved.bus_chains[0].clone())]);
        let mut bypassed = moved.clone();
        bypassed.bus_chains[0].effects[0].bypassed = true;
        check(&moved, &bypassed, vec![Change::BusChainSet(bypassed.bus_chains[0].clone())]);
        let mut gone = bypassed.clone();
        gone.bus_chains.clear();
        check(&bypassed, &gone, vec![Change::BusChainRemoved { bus: 1 }]);
    }

    #[test]
    fn macros_are_sent_whole_when_they_change_and_by_value_when_only_values_do() {
        let a = state(vec![slot(1, true)], vec![]);
        let mut b = a.clone();
        b.bus_controls = vec![BusControls::new(1)];
        b.bus_controls[0].macros[0].name = Some("Air".into());
        let check = |a: &State, b: &State, want: Vec<Change>| {
            let changes = diff(a, b);
            assert_eq!(changes, want);
            let mut applied = a.clone();
            applied.apply(&changes);
            assert_eq!(&applied, b);
        };
        check(&a, &b, vec![Change::BusControlsSet(b.bus_controls[0].clone())]);
        let mut moved = b.clone();
        moved.bus_controls[0].macros[0].value = 0.25;
        moved.bus_controls[0].macros[7].value = 1.0;
        let to = |index, value| Change::MacroMoved { bus: 1, index, value };
        check(&b, &moved, vec![to(0, 0.25), to(7, 1.0)]);
        check(&moved, &a, vec![Change::BusControlsRemoved { bus: 1 }]);
        let target = crate::ControlTarget::Bypass { effect: crate::BusRef::IdFx(1, 0) };
        let control = crate::MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        let mut bound = a.clone();
        bound.control_bindings = vec![crate::ControlBinding { control, target }];
        bound.control_learning = Some(target);
        check(&a, &bound, vec![Change::ControlBindingsChanged(bound.control_bindings.clone(), Some(target))]);
    }

    #[test]
    fn a_snapshot_for_an_older_client_leaves_out_what_it_does_not_know() {
        let mut s = state(vec![slot(1, true)], vec![]);
        s.bus_chains = vec![BusChain { bus: 1, latency: 0, effects: Vec::new() }];
        s.bus_controls = vec![BusControls::new(1)];
        s.control_learning = Some(crate::ControlTarget::Macro { bus: crate::BusRef::Id(1), index: 0 });
        let sent = |version| match crate::shape(crate::Response::Snapshot(s.clone()), version) {
            crate::Response::Snapshot(s) => s,
            other => panic!("{other:?}"),
        };
        assert_eq!(sent(32), s);
        let v31 = sent(31);
        assert_eq!((v31.bus_chains.len(), v31.bus_controls.len(), v31.control_learning), (1, 0, None));
        assert!(sent(30).bus_chains.is_empty());
    }

    #[test]
    fn each_kind_of_change_is_found_and_applied() {
        let a = state(vec![slot(1, true), slot(2, true)], vec![point(0, 0, 0.0), point(1, 1, -6.0)]);
        let mut b = state(vec![slot(1, false), slot(3, true)], vec![point(0, 0, -3.0), point(2, 2, 0.0)]);
        b.devices = vec![DeviceInfo { kind: DeviceKind::Vaio, name: "1".into(), inputs: 2, outputs: 0 }];
        b.notices = vec!["n".into()];
        let changes = diff(&a, &b);
        assert!(changes.contains(&Change::SlotChanged(slot(1, false))));
        assert!(changes.contains(&Change::SlotRemoved { id: 2 }));
        assert!(changes.contains(&Change::SlotAdded(slot(3, true))));
        assert!(changes.contains(&Change::PointSet(point(0, 0, -3.0))));
        assert!(changes.contains(&Change::PointRemoved { input: 1, output: 1 }));
        assert!(changes.contains(&Change::PointSet(point(2, 2, 0.0))));
        assert!(changes.iter().any(|c| matches!(c, Change::DevicesChanged(d) if d.len() == 1)));
        assert!(changes.contains(&Change::NoticesChanged(vec!["n".into()])));
        let mut c = a.clone();
        c.apply(&changes);
        assert_eq!((c.slots, c.points, c.devices, c.notices), (b.slots, b.points, b.devices, b.notices));
    }

    #[test]
    fn identical_states_have_no_diff() {
        let a = state(vec![slot(1, true)], vec![point(0, 0, 0.0)]);
        assert!(diff(&a, &a.clone()).is_empty());
    }

    #[test]
    fn version_and_status_are_not_part_of_the_diff() {
        let a = state(vec![], vec![]);
        let mut b = a.clone();
        b.version = 9;
        b.status.blocks = 1000;
        assert!(diff(&a, &b).is_empty());
    }

    fn arb_state() -> impl Strategy<Value = State> {
        let slots = prop::collection::btree_map(0u32..8, any::<bool>(), 0..6)
            .prop_map(|m| m.into_iter().map(|(id, on)| slot(id, on)).collect::<Vec<_>>());
        let points = prop::collection::btree_map((0u32..6, 0u32..6), -60i32..12, 0..12)
            .prop_map(|m| m.into_iter().map(|((i, o), g)| point(i, o, g as f32)).collect::<Vec<_>>());
        let notices = prop::collection::vec("[a-z]{1,4}", 0..3);
        (slots, points, notices).prop_map(|(s, p, n)| {
            let mut st = state(s, p);
            st.notices = n;
            st
        })
    }

    proptest! {
        #[test]
        fn applying_the_diff_reproduces_the_new_state(a in arb_state(), b in arb_state()) {
            let mut c = a.clone();
            c.apply(&diff(&a, &b));
            prop_assert_eq!(c.slots, b.slots);
            prop_assert_eq!(c.points, b.points);
            prop_assert_eq!(c.notices, b.notices);
        }
    }
    #[test]
    fn position_changes_are_diffed_and_applied() {
        let mut a = state(vec![], vec![]);
        let mut b = a.clone();
        b.positions = vec![PositionState {
            pos: "vasio:A".parse().unwrap(),
            status: PositionStatus::On { online: false },
            device: None,
            shape: Some((8, 8)),
            daw: None,
            master: false,
            color: None,
            slots: vec![3],
        }];
        let changes = diff(&a, &b);
        assert_eq!(changes, vec![Change::PositionsChanged(b.positions.clone())]);
        a.apply(&changes);
        assert_eq!(a.positions, b.positions);
        assert!(diff(&b, &b).is_empty());
    }
}
