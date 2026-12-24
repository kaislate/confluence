//! Undo and redo. A step is found by comparing the desk before and after a
//! command, not by inverting the command: a ganged fader, a scene recall and a
//! pasted block of routes all come back whole, whatever they moved.
//!
//! The desk is taken as the journal's own records, one per thing that can
//! change, so putting a thing back is running its record. Of the devices only
//! one that was taken away is part of it (the engine process adds it): opening
//! and closing drivers is not something to do on Ctrl+Z otherwise.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use confluence_api::{BusRef, Command, EffectSource, MidiControl, PosId};

use crate::engine::Engine;

/// Steps kept; the oldest falls off.
pub const MAX_STEPS: usize = 200;
/// Moves of the same things closer together than this are one step (a drag).
const RUN: Duration = Duration::from_millis(900);

/// One thing on the desk. The order is the order things are put back in: a bus
/// before its effects, the effects before their parameters, and what is recalled by
/// name before what refers to it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    /// The device at a position. First: its routes need its channels.
    Device(PosId),
    /// An insert bus, by its first send column.
    Bus(u32),
    /// Its whole chain of effects, with their insides.
    Chain(u32),
    /// The order of the effects in its chain.
    Order(u32),
    /// An effect's bypass, by its bus and key.
    Bypass(u32, u32),
    /// A parameter, by bus, effect key and id.
    Param(u32, u32, u32),
    /// A macro, by its bus and index. After the parameters: it is put back
    /// without moving them.
    Macro(u32, u8),
    /// A modulator, by its bus and index.
    Modulator(u32, u8),
    /// Which notes a bus plays.
    Notes(u32),
    Color(String),
    Label(String),
    Point(u32, u32),
    Scene(String),
    RecallSafe,
    Binding(String, u8, u8),
    /// A control bound to something on a bus: the bus, then the control.
    Control(u32, MidiControl),
    Curve(String, u8, u8),
    Group(String),
    Rig(String),
    ActionList(String),
    Setlist,
    Script(String),
    Scriptlets,
    Tail,
    Pad(u32),
    Ducking,
}

/// The records that put one thing back as it was.
pub type Desk = BTreeMap<Item, Vec<Command>>;

/// What a command can change beyond the quick things, which are always
/// compared: a plugin's state takes a round trip to the plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Everything but the insides of plugins.
    Desk,
    /// One bus and its effects, by first send column.
    Bus(u32),
    /// A bus made by the command, with its effects: it has this slot id or a
    /// later one.
    Made(u32),
    /// Two buses an effect goes between, by first send column.
    Between(u32, u32),
    /// The bus an effect leaves, by first send column, and the one made for
    /// it: it has the slot id `made` or a later one.
    Out { of: u32, made: u32 },
}

/// True for commands whose effect can be taken back.
pub fn undoable(cmd: &Command) -> bool {
    match cmd {
        // Moving through a show, and what is played, is performance: not a change to the desk.
        Command::SetSongPart { .. } => false,
        Command::AddBus { .. } | Command::Batch { .. } => true,
        // A bus, or a device at a position: see `forgets`.
        Command::RemoveSlot { .. } | Command::ClearPosition { .. } => true,
        Command::ExtractEffect { .. } | Command::MoveEffectTo { .. } => true,
        Command::SpliceEffect { .. } | Command::HealBus { .. } | Command::CloneBus { .. } => true,
        c => c.is_mutation(),
    }
}

/// True for commands after which older steps make no sense: they name channels
/// that belong to something else now. Taking a device away is not one of them
/// if it can be put back on its channels: ask the devices first.
pub fn forgets(engine: &Engine, cmd: &Command) -> bool {
    match cmd {
        Command::AddDevice { .. } | Command::FillPosition { .. } | Command::SetVirtual { .. } => true,
        Command::RemoveSlot { id } => !engine.slots().iter().any(|s| s.id == *id && s.is_bus()),
        _ => false,
    }
}

/// How far `cmd` reaches.
pub fn reach(engine: &Engine, cmd: &Command) -> Reach {
    let bus = match cmd {
        Command::LoadPlugin { bus, .. }
        | Command::LoadBuiltin { bus, .. }
        | Command::UnloadPlugin { bus }
        | Command::SetPluginState { bus, .. }
        | Command::InsertEffect { bus, .. }
        | Command::CopyEffect { to: bus, .. }
        | Command::ClearChain { bus }
        | Command::LoadEffectPreset { bus, .. }
        | Command::HealBus { bus }
        | Command::LoadChainPreset { bus, .. } => *bus,
        Command::SpliceEffect { .. } | Command::CloneBus { .. } => return Reach::Made(engine.next_slot_id()),
        Command::RemoveSlot { id } => BusRef::Id(*id),
        Command::ExtractEffect { effect, .. } => {
            let made = engine.next_slot_id();
            return engine.bus_column(effect).map_or(Reach::Made(made), |of| Reach::Out { of, made });
        }
        Command::MoveEffectTo { effect, to, .. } => {
            return match (engine.bus_column(effect), engine.bus_column(to)) {
                (Some(a), Some(b)) if a != b => Reach::Between(a, b),
                _ => Reach::Desk,
            };
        }
        _ => return Reach::Desk,
    };
    engine.bus_column(&bus).map_or(Reach::Desk, Reach::Bus)
}

/// The desk now, as far as `reach` needs it.
pub fn capture(engine: &mut Engine, reach: Reach) -> Desk {
    let mut desk = Desk::new();
    let mut put = |item: Item, c: Command| desk.entry(item).or_default().push(c);
    for s in engine.slots().into_iter().filter(|s| s.is_bus()) {
        put(
            Item::Bus(s.first_output),
            Command::AddBus {
                name: s.name,
                channels: s.inputs,
                first_input: Some(s.first_input),
                first_output: Some(s.first_output),
            },
        );
    }
    for p in engine.settled_points() {
        put(
            Item::Point(p.input, p.output),
            Command::SetPoint { input: p.input, output: p.output, gain_db: p.gain_db, mute: p.mute, invert: p.invert },
        );
    }
    // The buses whose effects are taken with their insides.
    let made = |engine: &Engine, from: u32| -> Vec<u32> {
        engine.slots().iter().filter(|s| s.is_bus() && s.id >= from).map(|s| s.first_output).collect()
    };
    let whole = match reach {
        Reach::Desk => None,
        Reach::Bus(at) => Some(vec![at]),
        Reach::Made(from) => Some(made(engine, from)),
        Reach::Between(a, b) => Some(vec![a, b]),
        Reach::Out { of, made: from } => Some([vec![of], made(engine, from)].concat()),
    };
    match whole {
        // The effects' own records hold their parameters.
        Some(buses) => {
            for at in buses {
                for c in engine.plugin_commands_of(Some(at)) {
                    put(Item::Chain(at), c);
                }
            }
        }
        None => {
            for c in engine.quick_effect_commands() {
                let item = match c {
                    Command::SetParam { bus: BusRef::AtFx(at, key), param, .. } => Item::Param(at, key, param),
                    Command::SetEffectBypass { bus: BusRef::AtFx(at, key), .. } => Item::Bypass(at, key),
                    Command::MoveEffect { bus: BusRef::AtFx(at, _), .. } => Item::Order(at),
                    _ => continue,
                };
                put(item, c);
            }
        }
    }
    let rest = [
        engine.macro_commands(),
        engine.note_commands(),
        engine.scene_commands(),
        engine.midi_commands(),
        engine.control_commands(),
        engine.widget_commands(),
        engine.rig_commands(),
        engine.action_commands(),
        engine.script_commands(),
        engine.scriptlet_commands(),
        engine.color_commands(),
        engine.label_commands(),
        engine.soundboard_commands(),
    ];
    for c in rest.into_iter().flatten() {
        if let Some(item) = item_of(&c) {
            put(item, c);
        }
    }
    let tail = engine.tail();
    put(Item::Tail, Command::SetTail { enabled: tail.enabled, timeout_ms: tail.timeout_ms });
    desk
}

fn item_of(c: &Command) -> Option<Item> {
    Some(match c {
        Command::PutScene { scene } | Command::PutFullScene { scene } => Item::Scene(scene.name.clone()),
        Command::PutSceneEffects { name, .. } => Item::Scene(name.clone()),
        Command::SetRecallSafe { .. } => Item::RecallSafe,
        Command::SetMidiBinding { binding: b } => Item::Binding(b.device.clone(), b.channel, b.cc),
        Command::PutMacro { bus: BusRef::At(at), index, .. } => Item::Macro(*at, *index),
        Command::PutModulator { bus: BusRef::At(at), index, .. } => Item::Modulator(*at, *index),
        Command::SetNoteInput { bus: BusRef::At(at), .. } => Item::Notes(*at),
        Command::SetControlBinding { binding: b } => match b.target.place().bus() {
            BusRef::At(at) => Item::Control(at, b.control.clone()),
            _ => return None,
        },
        Command::SetMidiCurve { device, channel, cc, .. } => Item::Curve(device.clone(), *channel, *cc),
        Command::SetWidgetGroup { group } => Item::Group(group.name.clone()),
        Command::PutRig { rig } => Item::Rig(rig.name.clone()),
        Command::PutActionList { list } => Item::ActionList(list.name.clone()),
        Command::PutSetlist { .. } => Item::Setlist,
        Command::SetScript { name, .. } => Item::Script(name.clone()),
        Command::SetScriptletChain { .. } => Item::Scriptlets,
        Command::SetColor { key, .. } => Item::Color(key.clone()),
        Command::SetLabel { key, .. } => Item::Label(key.clone()),
        Command::PutSoundPad { pad } => Item::Pad(pad.id),
        Command::SetDucking { .. } => Item::Ducking,
        // Where the show is, and which rig is in force, follow from the rest.
        _ => return None,
    })
}

/// The command that removes `item`; `None` if it is never absent on its own.
fn removal(item: &Item) -> Option<Command> {
    Some(match item.clone() {
        // Bus ids change: the engine process turns this into its id.
        Item::Bus(_) => return None,
        Item::Device(pos) => Command::ClearPosition { pos },
        Item::Chain(at) => Command::ClearChain { bus: BusRef::At(at) },
        // They went with their effect.
        Item::Order(_) | Item::Bypass(..) | Item::Param(..) => return None,
        Item::Macro(at, index) => Command::PutMacro { bus: BusRef::At(at), index, to: Default::default() },
        Item::Modulator(at, index) => Command::PutModulator { bus: BusRef::At(at), index, to: None },
        Item::Notes(at) => Command::SetNoteInput { bus: BusRef::At(at), input: None },
        Item::Control(_, control) => Command::RemoveControlBinding { control },
        Item::Color(key) => Command::SetColor { key, color: None },
        Item::Label(key) => Command::SetLabel { key, name: None },
        Item::Point(input, output) => Command::RemovePoint { input, output },
        Item::Scene(name) => Command::DeleteScene { name },
        Item::RecallSafe => Command::SetRecallSafe { safe: Default::default() },
        Item::Binding(device, channel, cc) => Command::RemoveMidiBinding { device, channel, cc },
        Item::Curve(device, channel, cc) => Command::RemoveMidiCurve { device, channel, cc },
        Item::Group(name) => Command::RemoveWidgetGroup { name },
        Item::Rig(name) => Command::DeleteRig { name },
        Item::ActionList(name) => Command::DeleteActionList { name },
        Item::Setlist => Command::PutSetlist { setlist: Default::default() },
        Item::Script(name) => Command::DeleteScript { name },
        Item::Scriptlets => Command::SetScriptletChain { chain: Vec::new() },
        Item::Tail => return None,
        Item::Pad(id) => Command::RemoveSoundClip { id },
        Item::Ducking => Command::SetDucking { ducking: Default::default() },
    })
}

/// One effect as its records describe it.
struct Fx {
    key: u32,
    source: EffectSource,
    state: Option<Vec<u8>>,
    values: Vec<(u32, f64)>,
    bypass: bool,
}

/// The effects of a chain, in order, from the records that make it.
fn effects_in(records: &[Command]) -> Vec<Fx> {
    let mut out: Vec<Fx> = Vec::new();
    let new = |key, source| Fx { key, source, state: None, values: Vec::new(), bypass: false };
    for c in records {
        match c {
            Command::LoadBuiltin { name, .. } => out.push(new(0, EffectSource::Builtin { name: name.clone() })),
            Command::LoadPlugin { path, plugin_id, .. } => {
                out.push(new(0, EffectSource::Plugin { path: path.clone(), plugin_id: plugin_id.clone() }));
            }
            Command::InsertEffect { source, key: Some(key), .. } => out.push(new(*key, source.clone())),
            // What follows an effect's load is about that effect.
            Command::SetPluginState { state, .. } => {
                if let Some(e) = out.last_mut() {
                    e.state = Some(state.clone());
                }
            }
            Command::SetParam { param, value, .. } => {
                if let Some(e) = out.last_mut() {
                    e.values.push((*param, *value));
                }
            }
            Command::SetEffectBypass { bypass, .. } => {
                if let Some(e) = out.last_mut() {
                    e.bypass = *bypass;
                }
            }
            _ => {}
        }
    }
    out
}

/// What turns the chain on the bus at `at` from one set of records into
/// another: only the effects that differ are touched.
fn chain_changes(at: u32, from: &[Command], to: &[Command]) -> Vec<Command> {
    let (from, to) = (effects_in(from), effects_in(to));
    let kept = |e: &Fx, list: &[Fx]| list.iter().any(|x| x.key == e.key && x.source == e.source);
    let mut out: Vec<Command> =
        from.iter().filter(|e| !kept(e, &to)).map(|e| Command::UnloadPlugin { bus: BusRef::AtFx(at, e.key) }).collect();
    let mut order: Vec<u32> = from.iter().filter(|e| kept(e, &to)).map(|e| e.key).collect();
    for (i, e) in to.iter().enumerate() {
        let (bus, position) = (BusRef::AtFx(at, e.key), i as u32);
        match order.iter().position(|k| *k == e.key) {
            None => {
                let (bus, source, key) = (BusRef::At(at), e.source.clone(), Some(e.key));
                out.push(Command::InsertEffect { bus, position, source, key });
                order.insert(i.min(order.len()), e.key);
            }
            Some(was) if was != i => {
                out.push(Command::MoveEffect { bus, position });
                let key = order.remove(was);
                order.insert(i, key);
            }
            Some(_) => {}
        }
        let old = from.iter().find(|x| x.key == e.key && x.source == e.source);
        // A state brings its own values along: then all of them are set.
        let state = e.state.clone().filter(|s| old.is_none_or(|o| o.state.as_ref() != Some(s)));
        let all = old.is_none() || state.is_some();
        out.extend(state.map(|state| Command::SetPluginState { bus, state }));
        for (param, value) in &e.values {
            if all || old.is_some_and(|o| !o.values.contains(&(*param, *value))) {
                out.push(Command::SetParam { bus, param: *param, value: *value });
            }
        }
        if e.bypass != old.is_some_and(|o| o.bypass) {
            out.push(Command::SetEffectBypass { bus, bypass: e.bypass });
        }
    }
    out
}

/// One change to a thing: its records before and after (none: it was not there).
#[derive(Clone, Debug, PartialEq)]
struct Move {
    before: Option<Vec<Command>>,
    after: Option<Vec<Command>>,
}

/// One undoable step.
#[derive(Clone, Debug)]
pub struct Step {
    label: String,
    moves: BTreeMap<Item, Move>,
    at: Instant,
}

/// One thing to do to put a step's side back.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    /// Remove the insert bus at this first send column.
    RemoveBus(u32),
    Run(Command),
}

impl Step {
    fn new(label: String, mut before: Desk, mut after: Desk, reach: Reach, at: Instant) -> Option<Step> {
        // Another client, a MIDI controller or a morph may move other things
        // while a plugin loads: a step about one bus takes only what is its own.
        if let Reach::Bus(at) = reach {
            let bus_gone = before.contains_key(&Item::Bus(at)) != after.contains_key(&Item::Bus(at));
            let own = |i: &Item| match i {
                Item::Bus(b) | Item::Chain(b) => *b == at,
                Item::Macro(b, _) | Item::Modulator(b, _) | Item::Control(b, _) | Item::Notes(b) => *b == at,
                Item::Point(..) | Item::Pad(_) => bus_gone,
                _ => false,
            };
            before.retain(|i, _| own(i));
            after.retain(|i, _| own(i));
        }
        // An effect that goes to another bus takes along what the scenes and
        // the action lists say about it.
        let named = |i: &Item| matches!(i, Item::Scene(_) | Item::ActionList(_));
        let bus_of = |i: &Item| match i {
            Item::Bus(b) | Item::Chain(b) | Item::Notes(b) => Some(*b),
            Item::Macro(b, _) | Item::Modulator(b, _) | Item::Control(b, _) => Some(*b),
            _ => None,
        };
        if let Reach::Between(a, b) = reach {
            let own = |i: &Item| named(i) || bus_of(i).is_some_and(|at| at == a || at == b);
            before.retain(|i, _| own(i));
            after.retain(|i, _| own(i));
        }
        // The same for a bus that was made: what is its own is on it, and the
        // routes that went are the ones that moved through it.
        if let Reach::Made(_) | Reach::Out { .. } = reach {
            let from = if let Reach::Out { of, .. } = reach { Some(of) } else { None };
            let made = |i: &Item| match i {
                Item::Bus(b) => !before.contains_key(&Item::Bus(*b)),
                _ => false,
            };
            // Each bus made: its send column, its first return and its width.
            let buses: Vec<(u32, u32, u32)> = after
                .iter()
                .filter(|(i, _)| made(i))
                .filter_map(|(_, records)| match records.first()? {
                    Command::AddBus { channels, first_input: Some(i), first_output: Some(o), .. } => {
                        Some((*o, *i, *channels))
                    }
                    _ => None,
                })
                .collect();
            let on = |at: &u32| buses.iter().any(|(o, ..)| o == at);
            let touches = |i: &u32, o: &u32| {
                buses.iter().any(|(at, ret, n)| (*at..at + n).contains(o) || (*ret..ret + n).contains(i))
            };
            let gone: Vec<Item> = before.keys().filter(|i| !after.contains_key(i)).cloned().collect();
            let own = |item: &Item| match item {
                Item::Point(i, o) => touches(i, o) || gone.contains(item),
                i if from.is_some() && named(i) => true,
                i => bus_of(i).is_some_and(|b| on(&b) || from == Some(b)),
            };
            before.retain(|i, _| own(i));
            after.retain(|i, _| own(i));
        }
        let mut moves = BTreeMap::new();
        for (item, b) in before {
            let a = after.remove(&item);
            if a.as_ref() != Some(&b) {
                moves.insert(item, Move { before: Some(b), after: a });
            }
        }
        moves.extend(after.into_iter().map(|(item, a)| (item, Move { before: None, after: Some(a) })));
        (!moves.is_empty()).then_some(Step { label, moves, at })
    }

    /// What puts back the state before (`undo`) or after the step.
    fn puts(&self, undo: bool) -> Vec<Put> {
        let side = |m: &Move| if undo { m.before.clone() } else { m.after.clone() };
        // First what goes, in reverse: a route before the bus it feeds.
        let gone = self.moves.iter().rev().filter(|(_, m)| side(m).is_none()).filter_map(|(item, _)| match item {
            Item::Bus(at) => Some(Put::RemoveBus(*at)),
            item => removal(item).map(Put::Run),
        });
        let back = self.moves.iter().filter_map(|(item, m)| Some((item, m, side(m)?))).flat_map(|(item, m, to)| {
            // What the chain keeps stays loaded and plays on.
            match (item, if undo { &m.after } else { &m.before }) {
                (Item::Chain(at), Some(from)) => chain_changes(*at, from, &to),
                _ => to,
            }
        });
        let back = back.map(Put::Run);
        gone.chain(back).collect()
    }

    /// Only values moved (faders, knobs, colours): nothing appeared, went, or
    /// was switched. Such steps in quick succession are one drag.
    fn is_travel(&self) -> bool {
        self.moves.iter().all(|(item, m)| {
            // One put back at 0 without a name or links leaves no record.
            let (Some(b), Some(a)) = (&m.before, &m.after) else {
                return matches!(item, Item::Color(_) | Item::Macro(..));
            };
            match (&b[..], &a[..]) {
                (
                    [Command::SetPoint { mute, invert, .. }],
                    [Command::SetPoint { mute: mute2, invert: invert2, .. }],
                ) => (mute, invert) == (mute2, invert2),
                ([Command::PutModulator { to: Some(b), .. }], [Command::PutModulator { to: Some(a), .. }]) => {
                    b.on == a.on && b.links.len() == a.links.len()
                }
                _ => matches!(
                    item,
                    Item::Param(..) | Item::Macro(..) | Item::Color(_) | Item::Pad(_) | Item::Ducking | Item::Tail
                ),
            }
        })
    }
}

/// The steps taken and taken back.
#[derive(Default)]
pub struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
}

impl History {
    /// Remembers what changed between `before` and `after`.
    pub fn record(&mut self, label: String, before: Desk, after: Desk, reach: Reach, now: Instant) {
        let Some(step) = Step::new(label, before, after, reach, now) else { return };
        let redone = !self.undone.is_empty();
        self.undone.clear();
        if let Some(last) = self.done.last_mut().filter(|_| !redone) {
            // A macro reaches the end of one parameter's travel before another's.
            let one_macro = |s: &Step| s.moves.keys().find(|i| matches!(i, Item::Macro(..))).cloned();
            let same = last.label == step.label
                && (last.moves.keys().eq(step.moves.keys())
                    || one_macro(last).is_some_and(|m| one_macro(&step) == Some(m)));
            if same && now.saturating_duration_since(last.at) < RUN && last.is_travel() && step.is_travel() {
                last.at = now;
                for (item, m) in step.moves {
                    match last.moves.entry(item) {
                        Entry::Occupied(mut l) => l.get_mut().after = m.after,
                        Entry::Vacant(l) => {
                            l.insert(m);
                        }
                    }
                }
                return;
            }
        }
        if self.done.len() == MAX_STEPS {
            self.done.remove(0);
        }
        self.done.push(step);
    }

    /// Takes the step to undo (or redo) and what to run for it. It counts as
    /// done: call [`History::undo_label`] afterwards for what is next.
    pub fn take(&mut self, undo: bool) -> Option<(String, Vec<Put>)> {
        let step = if undo { self.done.pop() } else { self.undone.pop() }?;
        let out = (step.label.clone(), step.puts(undo));
        // Not joined by the next drag: taking back starts afresh.
        if undo { &mut self.undone } else { &mut self.done }.push(step);
        Some(out)
    }

    /// Forgets everything: channels now belong to something else.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
    }

    /// What undo would take back.
    pub fn undo_label(&self) -> Option<String> {
        self.done.last().map(|s| s.label.clone())
    }

    /// What redo would make again.
    pub fn redo_label(&self) -> Option<String> {
        self.undone.last().map(|s| s.label.clone())
    }
}

/// What a step made by `cmd` is called.
pub fn label(cmd: &Command) -> String {
    let named = |what: &str, name: &str| format!("{what} {name}");
    match cmd {
        Command::Batch { label, .. } => label.clone(),
        Command::SetPoint { .. } => "route change".into(),
        Command::RemovePoint { .. } => "route removal".into(),
        Command::AddBus { name, .. } => named("new bus", name),
        Command::RemoveSlot { .. } | Command::HealBus { .. } => "bus removal".into(),
        Command::SpliceEffect { name, .. } => named("splice of", name),
        Command::CloneBus { name, .. } => named("new bus", name),
        Command::LoadPlugin { .. } | Command::LoadBuiltin { .. } => "effect load".into(),
        Command::UnloadPlugin { .. } => "effect removal".into(),
        Command::SetParam { .. } => "effect setting".into(),
        Command::InsertEffect { .. } | Command::CopyEffect { .. } => "new effect".into(),
        Command::MoveEffect { .. } | Command::MoveEffectTo { .. } => "effect move".into(),
        Command::ExtractEffect { name, .. } => named("extraction of", name),
        Command::SetNoteInput { .. } => "keys of a bus".into(),
        Command::ClearPosition { .. } => "device removal".into(),
        Command::SetEffectBypass { .. } => "effect bypass".into(),
        Command::ClearChain { .. } => "removal of all effects".into(),
        Command::LoadEffectPreset { name, .. } | Command::LoadChainPreset { name, .. } => named("preset", name),
        Command::SetPluginState { .. } => "effect state".into(),
        Command::SaveScene { name, .. } => named("save of scene", name),
        Command::RecallScene { name } => named("recall of scene", name),
        Command::DeleteScene { name } => named("removal of scene", name),
        Command::SetSceneMorph { name, .. } | Command::SetSceneRoutes { name, .. } => named("scene", name),
        Command::PutScene { scene } | Command::PutFullScene { scene } => named("scene", &scene.name),
        Command::SetRecallSafe { .. } => "recall-safe channels".into(),
        Command::SetSlotColor { .. } | Command::SetColor { .. } => "colour".into(),
        Command::SetSlotLabel { .. } | Command::SetLabel { .. } => "rename".into(),
        Command::SetMidiBinding { .. } | Command::RemoveMidiBinding { .. } => "MIDI binding".into(),
        Command::SetControlBinding { .. } | Command::RemoveControlBinding { .. } => "MIDI binding".into(),
        Command::SetMacro { .. } => "macro".into(),
        Command::EditMacro { .. } | Command::PutMacro { .. } => "macro setup".into(),
        Command::PutModulator { .. } => "modulator".into(),
        Command::SetMidiCurve { .. } | Command::RemoveMidiCurve { .. } => "MIDI curve".into(),
        Command::SetWidgetGroup { .. } | Command::RemoveWidgetGroup { .. } => "fader group".into(),
        Command::RecallRig { name } => named("recall of rig", name),
        Command::SaveRig { name } | Command::DeleteRig { name } => named("rig", name),
        Command::SetScript { name, .. } | Command::DeleteScript { name } => named("script", name),
        Command::SetScriptletChain { .. } => "scriptlet chain".into(),
        Command::PutActionList { .. } | Command::DeleteActionList { .. } => "action list".into(),
        Command::PutSetlist { .. } => "setlist".into(),
        Command::LoadSoundClip { .. } => "new sound".into(),
        Command::PutSoundPad { .. } | Command::EditSoundPad { .. } => "sound pad".into(),
        Command::RemoveSoundClip { .. } => "sound removal".into(),
        Command::SetDucking { .. } => "ducking".into(),
        Command::SetTail { .. } => "tail setting".into(),
        _ => "change".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineConfig;
    use confluence_api::Response;

    /// An engine with its history, run the way the engine process does it.
    struct Bench {
        engine: Engine,
        audio: crate::audio::AudioEngine,
        history: History,
        now: Instant,
    }

    impl Bench {
        fn new() -> Bench {
            let (engine, audio) = Engine::new(EngineConfig::new(48_000.0, 64));
            Bench { engine, audio, history: History::default(), now: Instant::now() }
        }

        /// Runs `cmd` a while after the one before it.
        fn run(&mut self, cmd: Command) {
            self.run_after(cmd, 5_000);
        }

        /// Lets the audio side do what it was told.
        fn play(&mut self) {
            for _ in 0..40 {
                self.audio.process_block(0.0);
                self.engine.tick();
            }
        }

        fn run_after(&mut self, cmd: Command, ms: u64) {
            self.now += Duration::from_millis(ms);
            let reach = reach(&self.engine, &cmd);
            let before = capture(&mut self.engine, reach);
            let r = self.engine.handle(&cmd);
            assert!(
                matches!(r, Response::Ok | Response::SlotsAdded(_) | Response::EffectAdded { .. }),
                "{cmd:?}: {r:?}"
            );
            let after = capture(&mut self.engine, reach);
            self.history.record(label(&cmd), before, after, reach, self.now);
        }

        fn step(&mut self, undo: bool) -> bool {
            let Some((_, puts)) = self.history.take(undo) else { return false };
            for p in puts {
                let cmd = match p {
                    Put::Run(c) => c,
                    Put::RemoveBus(at) => Command::RemoveSlot { id: self.engine.resolve_bus(&BusRef::At(at)).unwrap() },
                };
                let r = self.engine.handle(&cmd);
                assert!(
                    matches!(r, Response::Ok | Response::SlotsAdded(_) | Response::EffectAdded { .. }),
                    "{cmd:?}: {r:?}"
                );
            }
            true
        }

        fn desk(&mut self) -> Desk {
            let mut d = capture(&mut self.engine, Reach::Desk);
            for bus in self.engine.slots().into_iter().filter(|s| s.is_bus()) {
                let at = bus.first_output;
                for c in self.engine.plugin_commands_of(Some(at)) {
                    d.entry(Item::Chain(at)).or_default().push(c);
                }
            }
            d
        }
    }

    fn point(input: u32, output: u32, gain_db: f32, mute: bool) -> Command {
        Command::SetPoint { input, output, gain_db, mute, invert: false }
    }

    #[test]
    fn every_step_goes_back_and_forth_exactly() {
        let mut b = Bench::new();
        let mut desks = vec![b.desk()];
        let bus = BusRef::At(0);
        let steps = [
            point(0, 1, -6.0, false),
            point(0, 1, -6.0, true),
            Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(0), first_output: Some(0) },
            Command::AddBus { name: "Out".into(), channels: 2, first_input: Some(4), first_output: Some(4) },
            Command::LoadBuiltin { bus, name: "prism-shifter".into() },
            Command::SetParam { bus, param: 0, value: 1.0 },
            point(0, 5, 0.0, false),
            Command::SaveScene { name: "Verse".into(), morph_ms: 0 },
            Command::RemovePoint { input: 0, output: 5 },
            Command::SetLabel { key: "pos:asio:1".into(), name: Some("Desk".into()) },
            Command::SetColor { key: "pos:asio:1".into(), color: Some([1, 2, 3]) },
            Command::RecallScene { name: "Verse".into() },
            Command::DeleteScene { name: "Verse".into() },
            Command::UnloadPlugin { bus },
            Command::LoadBuiltin { bus, name: "orbit-spatial".into() },
        ];
        for c in steps {
            b.run(c);
            desks.push(b.desk());
        }
        // The bus goes with its effect and its routes, and comes back with them.
        let id = b.engine.resolve_bus(&bus).unwrap();
        b.run(Command::RemoveSlot { id });
        assert!(!b.desk().contains_key(&Item::Bus(0)));
        desks.push(b.desk());
        for want in desks.iter().rev().skip(1) {
            assert!(b.step(true));
            assert_eq!(&b.desk(), want);
        }
        assert!(!b.step(true), "nothing is left");
        for want in &desks[1..] {
            assert!(b.step(false));
            assert_eq!(&b.desk(), want);
        }
        assert!(!b.step(false));
    }

    #[test]
    fn every_change_to_a_chain_goes_back_and_forth_exactly() {
        let mut b = Bench::new();
        // The keys the engine will give are known: 0, 1, 2 and so on.
        let (bus, fx) = (BusRef::At(0), |key| BusRef::AtFx(0, key));
        let builtin = |name: &str| EffectSource::Builtin { name: name.into() };
        let insert = |position, name| Command::InsertEffect { bus, position, source: builtin(name), key: None };
        let steps = [
            Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(0), first_output: Some(0) },
            insert(0, "orbit-spatial"),
            insert(9, "equalizer"),
            insert(0, "compressor"),
            Command::SetParam { bus: fx(1), param: 0, value: 200.0 },
            Command::SetEffectBypass { bus: fx(1), bypass: true },
            Command::SaveScene { name: "Verse".into(), morph_ms: 0 },
            Command::SetParam { bus: fx(1), param: 0, value: 300.0 },
            Command::RecallScene { name: "Verse".into() },
            Command::MoveEffect { bus: fx(2), position: 9 },
            Command::CopyEffect { from: fx(1), to: bus, position: 1 },
            // The effect with key 0 is replaced by another kind, in its place.
            Command::LoadBuiltin { bus: fx(0), name: "prism-shifter".into() },
            Command::UnloadPlugin { bus: fx(0) },
            Command::ClearChain { bus },
            insert(0, "equalizer"),
        ];
        let mut desks = vec![b.desk()];
        for c in steps {
            b.run(c.clone());
            desks.push(b.desk());
            assert_ne!(desks[desks.len() - 1], desks[desks.len() - 2], "{c:?} did something");
        }
        for _ in 0..2 {
            for want in desks.iter().rev().skip(1) {
                assert!(b.step(true));
                assert_eq!(&b.desk(), want);
            }
            for want in &desks[1..] {
                assert!(b.step(false));
                assert_eq!(&b.desk(), want);
            }
        }
    }

    #[test]
    fn macros_modulators_and_their_controls_go_back_and_forth_exactly() {
        use confluence_api::{
            ControlBinding, ControlTarget, LfoShape, MacroLink, MidiBinding, ModLink, ModSource, Modulator,
        };
        let mut b = Bench::new();
        let (bus, fx) = (BusRef::At(0), |key| BusRef::AtFx(0, key));
        let insert = |name: &str| {
            let source = EffectSource::Builtin { name: name.into() };
            Command::InsertEffect { bus, position: 9, source, key: None }
        };
        let link = |key, param, to| MacroLink { key, param, from: 0.0, to };
        let edit = |index, links| Command::EditMacro { bus, index, name: Some(format!("M{index}")), links };
        let turn = |index, value| Command::SetMacro { bus, index, value };
        let modulator = |rate_hz| {
            let source = ModSource::Lfo { shape: LfoShape::Sine, rate_hz, phase: 0.0 };
            let links = vec![ModLink { key: 1, param: 0, depth: 0.5 }];
            Command::PutModulator { bus, index: 1, to: Some(Modulator { on: true, source, links }) }
        };
        let control = |cc| MidiControl { device: "Pad".into(), channel: 1, cc };
        let bind = |cc, target| Command::SetControlBinding { binding: ControlBinding { control: control(cc), target } };
        let route = MidiBinding { device: "Pad".into(), channel: 1, cc: 1, input: 0, output: 1 };
        let steps = [
            Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(0), first_output: Some(0) },
            insert("limiter"),
            insert("tremolo"),
            edit(0, vec![link(0, 0, 1.0), link(1, 1, 0.5)]),
            turn(0, 0.5),
            // Takes a link from the other macro.
            edit(1, vec![link(1, 1, 1.0)]),
            turn(1, 1.0),
            turn(0, 0.0),
            modulator(1.0),
            modulator(2.0),
            Command::SetMidiBinding { binding: route },
            // The control leaves its route for the macro.
            bind(1, ControlTarget::Macro { bus, index: 0 }),
            bind(2, ControlTarget::Param { effect: fx(1), param: 0 }),
            bind(2, ControlTarget::Bypass { effect: fx(0) }),
            Command::SaveScene { name: "Verse".into(), morph_ms: 0 },
            turn(0, 0.75),
            Command::RecallScene { name: "Verse".into() },
            // Its links and bindings go with an effect, and come back with it.
            Command::UnloadPlugin { bus: fx(0) },
            Command::LoadBuiltin { bus: fx(1), name: "equalizer".into() },
            Command::RemoveControlBinding { control: control(1) },
            Command::PutModulator { bus, index: 1, to: None },
            Command::ClearChain { bus },
        ];
        let mut desks = vec![b.desk()];
        for c in steps {
            b.run(c.clone());
            desks.push(b.desk());
            assert_ne!(desks[desks.len() - 1], desks[desks.len() - 2], "{c:?} did something");
        }
        let id = b.engine.resolve_bus(&bus).unwrap();
        b.run(Command::RemoveSlot { id });
        desks.push(b.desk());
        for _ in 0..2 {
            for (i, want) in desks.iter().enumerate().rev().skip(1) {
                assert!(b.step(true));
                assert_eq!(&b.desk(), want, "back to {i}");
            }
            for (i, want) in desks.iter().enumerate().skip(1) {
                assert!(b.step(false));
                assert_eq!(&b.desk(), want, "forth to {i}");
            }
        }
    }

    #[test]
    fn a_drag_of_a_macro_is_one_step_whatever_it_reaches() {
        use confluence_api::MacroLink;
        let mut b = Bench::new();
        let bus = BusRef::At(0);
        b.run(Command::AddBus { name: "FX".into(), channels: 2, first_input: Some(0), first_output: Some(0) });
        b.run(Command::LoadBuiltin { bus, name: "tremolo".into() });
        // The depth, and a choice that moves only now and then.
        let links = [1, 2].map(|param| MacroLink { key: 0, param, from: 0.0, to: 1.0 }).to_vec();
        b.run(Command::EditMacro { bus, index: 0, name: None, links });
        let before = b.desk();
        for i in 1..=20 {
            b.run_after(Command::SetMacro { bus, index: 0, value: i as f32 / 20.0 }, 30);
        }
        let after = b.desk();
        assert_eq!(b.history.undo_label().as_deref(), Some("macro"));
        b.step(true);
        assert_eq!(b.desk(), before);
        b.step(false);
        assert_eq!(b.desk(), after);
    }

    #[test]
    fn splicing_healing_and_cloning_go_back_and_forth_exactly() {
        let mut b = Bench::new();
        let source = || EffectSource::Builtin { name: "equalizer".into() };
        let splice = |routes: &[(u32, u32)], name: &str| Command::SpliceEffect {
            routes: routes.to_vec(),
            from: vec![],
            to: vec![],
            source: source(),
            name: name.into(),
        };
        b.run(point(20, 100, -6.0, false));
        b.run(Command::SetPoint { input: 21, output: 101, gain_db: 2.0, mute: true, invert: true });
        b.run(point(25, 105, 0.0, false));
        let mut desks = vec![b.desk()];
        let mut go = |b: &mut Bench, c: Command| {
            b.run(c);
            desks.push(b.desk());
        };
        go(&mut b, splice(&[(20, 100), (21, 101)], "EQ"));
        let eq = b.engine.slots().iter().find(|s| s.name == "EQ").unwrap().clone();
        assert_eq!(eq.inputs, 2);
        let (send, ret) = (eq.first_output, eq.first_input);
        let points = |b: &Bench| {
            let mut v: Vec<_> =
                b.engine.settled_points().iter().map(|p| (p.input, p.output, p.gain_db, p.mute, p.invert)).collect();
            v.sort_by_key(|p| (p.0, p.1));
            v
        };
        let mut want = vec![
            (20, send, -6.0, false, false),
            (21, send + 1, 2.0, true, true),
            (25, 105, 0.0, false, false),
            (ret, 100, 0.0, false, false),
            (ret + 1, 101, 0.0, false, false),
        ];
        want.sort_by_key(|p| (p.0, p.1));
        assert_eq!(points(&b), want);
        let on_eq = BusRef::At(send);
        go(&mut b, Command::SetParam { bus: on_eq, param: 0, value: 200.0 });
        go(&mut b, Command::CloneBus { bus: on_eq, name: "EQ 2".into() });
        go(&mut b, point(ret, 100, -3.0, false));
        // The clone returns nowhere: it goes without a trace.
        let clone = b.engine.slots().iter().find(|s| s.name == "EQ 2").unwrap().id;
        go(&mut b, Command::HealBus { bus: BusRef::Id(clone) });
        go(&mut b, Command::HealBus { bus: BusRef::Id(eq.id) });
        assert_eq!(
            points(&b),
            [(20, 100, -9.0, false, false), (21, 101, 2.0, true, true), (25, 105, 0.0, false, false)],
            "gains added, mutes and inverts kept"
        );
        for _ in 0..2 {
            for (i, want) in desks.iter().enumerate().rev().skip(1) {
                assert!(b.step(true));
                assert_eq!(&b.desk(), want, "back to {i}");
            }
            for (i, want) in desks.iter().enumerate().skip(1) {
                assert!(b.step(false));
                assert_eq!(&b.desk(), want, "forth to {i}");
            }
        }
    }

    #[test]
    fn a_splice_connects_what_it_is_given_and_goes_back_without_a_trace() {
        let mut b = Bench::new();
        b.run(point(20, 100, -6.0, false));
        let was = b.desk();
        let splice = |from: &[u32], to: &[u32], name: &str| Command::SpliceEffect {
            routes: vec![],
            from: from.to_vec(),
            to: to.to_vec(),
            source: EffectSource::Builtin { name: "tremolo".into() },
            name: name.into(),
        };
        for (from, to, wide) in [(&[][..], &[][..], 2), (&[24, 25], &[], 2), (&[24], &[108, 109], 2), (&[24], &[], 1)] {
            b.run(splice(from, to, "T"));
            let bus = b.engine.slots().iter().find(|s| s.name == "T").unwrap().clone();
            assert_eq!(bus.inputs, wide, "{from:?} {to:?}");
            let mut ways: Vec<_> = b.engine.settled_points().iter().map(|p| (p.input, p.output)).collect();
            ways.sort_unstable();
            let mut want = vec![(20, 100)];
            for k in 0..wide {
                want.extend(from.get(k as usize).or(from.first()).map(|i| (*i, bus.first_output + k)));
                want.extend(to.get(k as usize).map(|o| (bus.first_input + k, *o)));
            }
            want.sort_unstable();
            assert_eq!(ways, want);
            assert!(b.step(true));
            assert_eq!(b.desk(), was);
        }
    }

    #[test]
    fn a_splice_leaves_what_moved_meanwhile_alone_and_a_refused_one_changes_nothing() {
        let mut b = Bench::new();
        b.run(point(0, 1, 0.0, false));
        let source = EffectSource::Builtin { name: "tremolo".into() };
        let splice = |routes: Vec<(u32, u32)>, source: &EffectSource| Command::SpliceEffect {
            routes,
            from: vec![],
            to: vec![],
            source: source.clone(),
            name: "T".into(),
        };
        let was = b.desk();
        let none = EffectSource::Builtin { name: "nothing".into() };
        for bad in [splice(vec![(0, 2)], &source), splice(vec![(0, 1)], &none)] {
            assert!(matches!(b.engine.handle(&bad), Response::Error(_)));
        }
        assert_eq!(b.desk(), was);
        let cmd = splice(vec![(0, 1)], &source);
        let r = reach(&b.engine, &cmd);
        let before = capture(&mut b.engine, r);
        // A controller moves a fader while the effect loads.
        b.engine.handle(&point(3, 4, -9.0, false));
        b.engine.handle(&cmd);
        let after = capture(&mut b.engine, r);
        b.history.record(label(&cmd), before, after, r, b.now);
        assert_eq!(b.history.undo_label().as_deref(), Some("splice of T"));
        b.step(true);
        let left: Vec<_> = b.engine.settled_points().iter().map(|p| (p.input, p.output)).collect();
        assert_eq!(left, [(0, 1), (3, 4)]);
    }

    #[test]
    fn taking_an_effect_to_another_bus_goes_back_and_forth_exactly() {
        use confluence_api::{ControlBinding, ControlTarget, MacroLink, MidiControl};
        let mut b = Bench::new();
        let (first, other) = (BusRef::At(0), BusRef::At(4));
        let add = |name: &str, channels, at| Command::AddBus {
            name: name.into(),
            channels,
            first_input: Some(at),
            first_output: Some(at),
        };
        let insert = |bus, name: &str| Command::InsertEffect {
            bus,
            position: 9,
            source: EffectSource::Builtin { name: name.into() },
            key: None,
        };
        let eq = BusRef::AtFx(0, 1);
        let links =
            |param, keys: &[u32]| keys.iter().map(|k| MacroLink { key: *k, param, from: 0.0, to: 1.0 }).collect();
        let edit = |index: u8, keys: &[u32]| Command::EditMacro {
            bus: first,
            index,
            name: None,
            links: links(index.into(), keys),
        };
        let control = MidiControl { device: "Keys".into(), channel: 1, cc: 20 };
        for c in [
            add("One", 2, 0),
            add("Two", 2, 4),
            add("Mono", 1, 8),
            insert(first, "compressor"),
            insert(first, "limiter"),
            insert(other, "tremolo"),
            point(20, 0, 0.0, false),
            point(0, 100, -3.0, false),
            Command::SetParam { bus: eq, param: 0, value: 7.0 },
            Command::SetEffectBypass { bus: eq, bypass: true },
            edit(0, &[1]),
            edit(1, &[0, 1]),
            Command::SetControlBinding {
                binding: ControlBinding { control, target: ControlTarget::Param { effect: eq, param: 0 } },
            },
            Command::SaveScene { name: "Verse".into(), morph_ms: 0 },
        ] {
            b.run(c);
        }
        let mut desks = vec![b.desk()];
        let mut go = |b: &mut Bench, c: Command| {
            b.run(c);
            b.play(); // what moves has arrived
            desks.push(b.desk());
        };
        go(&mut b, Command::MoveEffectTo { effect: eq, to: other, position: 0 });
        let there = BusRef::AtFx(4, 1);
        go(&mut b, Command::MoveEffectTo { effect: there, to: BusRef::At(8), position: 0 });
        let mono = BusRef::AtFx(8, 0);
        assert_eq!(b.engine.effect_setup(&mono).unwrap().values[0], (0, 7.0), "made again with its settings");
        go(&mut b, Command::MoveEffectTo { effect: mono, to: first, position: 0 });
        let extract = |effect| Command::ExtractEffect {
            effect,
            routes: vec![(0, 100)],
            from: vec![],
            to: vec![],
            name: "Own".into(),
        };
        go(&mut b, extract(BusRef::At(0)));
        go(&mut b, Command::MoveEffect { bus: BusRef::At(4), position: 3 });
        assert_eq!(b.history.undo_label().as_deref(), Some("extraction of Own"), "a move to where it is is no step");
        desks.pop();
        for _ in 0..2 {
            for (i, want) in desks.iter().enumerate().rev().skip(1) {
                assert!(b.step(true));
                b.play();
                assert_eq!(&b.desk(), want, "back to {i}");
            }
            for (i, want) in desks.iter().enumerate().skip(1) {
                assert!(b.step(false));
                b.play();
                assert_eq!(&b.desk(), want, "forth to {i}");
            }
        }
    }

    #[test]
    fn a_note_input_goes_back_and_forth_and_comes_back_with_its_bus() {
        use confluence_api::NoteInput;
        let mut b = Bench::new();
        let bus = BusRef::At(0);
        let set = |input| Command::SetNoteInput { bus, input };
        let split = NoteInput { high: 59, transpose: -12, ..Default::default() };
        let mut desks = vec![b.desk()];
        for c in [
            Command::AddBus { name: "Bass".into(), channels: 2, first_input: Some(0), first_output: Some(0) },
            set(Some(split.clone())),
            set(Some(NoteInput { off: true, ..split.clone() })),
            set(None),
            set(Some(split)),
        ] {
            b.run(c);
            desks.push(b.desk());
        }
        let id = b.engine.resolve_bus(&bus).unwrap();
        b.run(Command::RemoveSlot { id });
        assert!(b.engine.note_commands().is_empty());
        for want in desks.iter().rev() {
            assert!(b.step(true));
            assert_eq!(&b.desk(), want);
        }
        for want in &desks[1..] {
            assert!(b.step(false));
            assert_eq!(&b.desk(), want);
        }
    }

    #[test]
    fn taking_back_one_effect_leaves_the_others_loaded() {
        let eq = |at: u32, bypass: bool| {
            let source = EffectSource::Builtin { name: "equalizer".into() };
            let bus = BusRef::At(0);
            let mut v = vec![Command::InsertEffect { bus, position: at, source, key: Some(at + 3) }];
            v.extend(bypass.then_some(Command::SetEffectBypass { bus: bus.effect(at + 3), bypass: true }));
            v
        };
        let (one, two) = (eq(0, false), [eq(0, false), eq(1, true)].concat());
        assert_eq!(chain_changes(0, &two, &one), [Command::UnloadPlugin { bus: BusRef::AtFx(0, 4) }]);
        assert_eq!(chain_changes(0, &one, &two).len(), 2, "the second and its bypass");
        assert!(chain_changes(0, &two, &two).is_empty());
    }

    #[test]
    fn a_drag_is_one_step_and_a_switch_is_its_own() {
        let mut b = Bench::new();
        b.run(point(0, 1, 0.0, false));
        for g in 1..20 {
            b.run_after(point(0, 1, -(g as f32), false), 30);
        }
        b.run_after(point(0, 1, -19.0, true), 30);
        b.run_after(point(0, 1, -19.0, false), 30);
        assert_eq!(b.history.done.len(), 4, "made, dragged, muted, unmuted");
        for want in [Some(true), Some(false), None] {
            b.step(true);
            let p = b.engine.settled_points()[0].clone();
            assert_eq!(p.mute, want == Some(true));
            assert_eq!(p.gain_db, if want.is_none() { 0.0 } else { -19.0 });
        }
        b.step(true);
        assert!(b.engine.settled_points().is_empty());
        // A new change after undoing forgets what was undone.
        b.run(point(2, 3, 0.0, false));
        assert_eq!(b.history.redo_label(), None);
    }

    #[test]
    fn a_step_on_one_bus_leaves_what_moved_meanwhile_alone() {
        let mut b = Bench::new();
        b.run(Command::AddBus { name: "FX".into(), channels: 1, first_input: Some(0), first_output: Some(0) });
        let load = Command::LoadBuiltin { bus: BusRef::At(0), name: "orbit-spatial".into() };
        let r = reach(&b.engine, &load);
        assert_eq!(r, Reach::Bus(0));
        let before = capture(&mut b.engine, r);
        // A controller moves a fader while the effect loads.
        b.engine.handle(&point(3, 4, -9.0, false));
        b.engine.handle(&load);
        let after = capture(&mut b.engine, r);
        b.history.record("effect load".into(), before, after, r, b.now);
        b.step(true);
        assert!(b.engine.plugin_commands().is_empty());
        assert_eq!(b.engine.settled_points().len(), 1, "not this step's");
    }

    #[test]
    fn nothing_changed_is_no_step_and_old_steps_fall_off() {
        let mut b = Bench::new();
        b.run(point(0, 1, 0.0, false));
        b.run(point(0, 1, 0.0, false));
        assert_eq!(b.history.done.len(), 1);
        for g in 0..MAX_STEPS as u32 {
            b.run(point(0, 1, -1.0 - g as f32 / 4.0, false));
        }
        assert_eq!(b.history.done.len(), MAX_STEPS);
    }

    #[test]
    fn a_devices_going_forgets_and_a_buss_does_not() {
        let mut b = Bench::new();
        b.run(Command::AddBus { name: "FX".into(), channels: 1, first_input: None, first_output: None });
        let id = b.engine.slots()[0].id;
        assert!(!forgets(&b.engine, &Command::RemoveSlot { id }));
        assert!(forgets(&b.engine, &Command::RemoveSlot { id: 999 }));
        assert!(!undoable(&Command::SetSongPart { song: "a".into(), part: "b".into() }));
        assert!(!undoable(&Command::Status));
    }
}
