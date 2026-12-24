//! What else moves an effect's parameters besides their knobs: the macros and
//! modulators of its bus, and MIDI controls. Which of them hold a parameter,
//! the commands that tie and untie them, and the menu they are tied from.

use std::collections::BTreeMap;

use confluence_api::{
    BusControls, BusRef, Command, ControlBinding, ControlTarget, LfoShape, Macro, MacroLink, MidiControl, ModLink,
    ModSource, ModulatedParam, Modulator, ParamState, MACROS, MAX_MACRO_LINKS, MAX_MODULATOR_LINKS,
};
use eframe::egui::{Button, RichText, Ui};

use crate::faces::travel;

/// How far a modulator moves a parameter it has just been tied to.
const FIRST_DEPTH: f32 = 0.25;

/// The macros, modulators and MIDI bindings around one bus.
#[derive(Clone, Copy)]
pub struct Wires<'a> {
    pub controls: &'a BusControls,
    pub bindings: &'a [ControlBinding],
    /// What waits for a MIDI control to be moved.
    pub learning: Option<&'a ControlTarget>,
    pub modulated: &'a [ModulatedParam],
    /// Whether there is a MIDI input to learn from.
    pub midi: bool,
}

/// Whose controls a [`crate::faces::controls::Desk`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// The effect with this key.
    Effect(u32),
    /// The bus's macros: a control's id is the macro's index.
    Macros,
}

/// What a control shows of the things tied to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Marks {
    /// The macro that moves it, by its index.
    pub by_macro: Option<usize>,
    /// Where a modulator has it now.
    pub modulated: Option<f64>,
    pub midi: bool,
    pub learning: bool,
}

impl Wires<'_> {
    pub fn bus(&self) -> BusRef {
        BusRef::Id(self.controls.bus)
    }

    /// The effect `key` of this bus.
    pub fn effect(&self, key: u32) -> BusRef {
        BusRef::IdFx(self.controls.bus, key)
    }

    pub fn target(&self, on: On, id: u32) -> ControlTarget {
        match on {
            On::Effect(key) => ControlTarget::Param { effect: self.effect(key), param: id },
            On::Macros => ControlTarget::Macro { bus: self.bus(), index: id as u8 },
        }
    }

    pub fn marks(&self, on: On, id: u32) -> Marks {
        let target = self.target(on, id);
        let (by_macro, modulated) = match on {
            On::Effect(key) => (
                self.controls.macros.iter().position(|m| m.links.iter().any(|l| (l.key, l.param) == (key, id))),
                self.modulated
                    .iter()
                    .find(|m| (m.bus, m.key, m.param) == (self.controls.bus, key, id))
                    .map(|m| m.value),
            ),
            On::Macros => (None, None),
        };
        Marks {
            by_macro,
            modulated,
            midi: self.bindings.iter().any(|b| b.target == target),
            learning: self.learning == Some(&target),
        }
    }

    /// Whether something on the effect `key` waits for a MIDI control.
    pub fn learns_on(&self, key: u32) -> bool {
        self.learning.is_some_and(|t| t.place() == self.effect(key))
    }
}

/// A macro's name, or its number.
pub fn macro_name(m: &Macro, index: usize) -> String {
    m.name.clone().unwrap_or_else(|| format!("Macro {}", index + 1))
}

pub fn source_name(s: &ModSource) -> &'static str {
    match s {
        ModSource::Lfo { .. } => "LFO",
        ModSource::Envelope { .. } => "Envelope",
        ModSource::Steps { .. } => "Steps",
    }
}

/// One of each kind of source, as a new modulator starts.
pub fn sources() -> [ModSource; 3] {
    [
        ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 1.0, phase: 0.0 },
        ModSource::Envelope { attack_ms: 10.0, release_ms: 200.0, sensitivity_db: 0.0 },
        ModSource::Steps { steps: vec![0.0, 0.25, 0.5, 0.75, 1.0, 0.75, 0.5, 0.25], rate_hz: 4.0, smoothing: 0.0 },
    ]
}

/// Ties `p` of the effect `key` to macro `index`, or unties it when it is.
/// The first parameter a macro gets lends it its position, so that turning
/// the macro goes on from there; `None` when the macro moves enough already.
pub fn toggle_macro(c: &BusControls, index: usize, key: u32, p: &ParamState) -> Option<Command> {
    let m = c.macros.get(index)?;
    let (bus, place) = (BusRef::Id(c.bus), index as u8);
    let mut links = m.links.clone();
    links.retain(|l| (l.key, l.param) != (key, p.id));
    if links.len() < m.links.len() {
        return Some(Command::EditMacro { bus, index: place, name: m.name.clone(), links });
    }
    if links.len() >= MAX_MACRO_LINKS {
        return None;
    }
    let first = links.is_empty();
    links.push(MacroLink { key, param: p.id, from: 0.0, to: 1.0 });
    Some(if first {
        let to = Macro { name: m.name.clone(), value: travel::position(p, p.value), links };
        Command::PutMacro { bus, index: place, to }
    } else {
        Command::EditMacro { bus, index: place, name: m.name.clone(), links }
    })
}

/// The same for the modulator in place `index`.
pub fn toggle_modulator(c: &BusControls, index: usize, key: u32, param: u32) -> Option<Command> {
    let mut m = c.modulators.get(index)?.clone()?;
    let before = m.links.len();
    m.links.retain(|l| (l.key, l.param) != (key, param));
    if m.links.len() == before {
        if before >= MAX_MODULATOR_LINKS {
            return None;
        }
        m.links.push(ModLink { key, param, depth: FIRST_DEPTH });
    }
    Some(Command::PutModulator { bus: BusRef::Id(c.bus), index: index as u8, to: Some(m) })
}

/// A new modulator in the first free place, tied to `on` (an effect's key and
/// a parameter) if that is given.
pub fn new_modulator(c: &BusControls, source: ModSource, on: Option<(u32, u32)>) -> Option<Command> {
    let index = c.modulators.iter().position(Option::is_none)? as u8;
    let links = on.map(|(key, param)| ModLink { key, param, depth: FIRST_DEPTH }).into_iter().collect();
    Some(Command::PutModulator { bus: BusRef::Id(c.bus), index, to: Some(Modulator { on: true, source, links }) })
}

/// Which macro or modulator an edit is about. Edits of the same kind about the
/// same thing replace each other while they wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WireKey {
    pub bus: u32,
    pub modulator: bool,
    pub index: u8,
    /// The whole thing, a macro's links, or its value: in this order they are
    /// laid over what the engine says.
    kind: u8,
}

impl WireKey {
    pub fn of(c: &Command) -> Option<WireKey> {
        let (bus, modulator, index, kind) = match c {
            Command::PutMacro { bus: BusRef::Id(b), index, .. } => (*b, false, *index, 0),
            Command::EditMacro { bus: BusRef::Id(b), index, .. } => (*b, false, *index, 1),
            Command::SetMacro { bus: BusRef::Id(b), index, .. } => (*b, false, *index, 2),
            Command::PutModulator { bus: BusRef::Id(b), index, .. } => (*b, true, *index, 0),
            _ => return None,
        };
        Some(WireKey { bus, modulator, index, kind })
    }

    /// Whether both are about the same macro or modulator.
    pub fn same_thing(&self, other: &WireKey) -> bool {
        (self.bus, self.modulator, self.index) == (other.bus, other.modulator, other.index)
    }
}

/// The controls of `bus` with the edits still on their way on top.
pub fn shown(known: &[BusControls], bus: u32, pending: &BTreeMap<WireKey, Command>) -> BusControls {
    let mut c = known.iter().find(|c| c.bus == bus).cloned().unwrap_or_else(|| BusControls::new(bus));
    for (k, command) in pending.iter().filter(|(k, _)| k.bus == bus) {
        let i = k.index as usize;
        match command {
            Command::PutModulator { to, .. } => {
                if let Some(m) = c.modulators.get_mut(i) {
                    *m = to.clone();
                }
            }
            Command::SetMacro { value, .. } => {
                if let Some(m) = c.macros.get_mut(i) {
                    m.value = *value;
                }
            }
            Command::EditMacro { name, links, .. } => {
                if let Some(m) = c.macros.get_mut(i) {
                    (m.name, m.links) = (name.clone(), links.clone());
                }
            }
            Command::PutMacro { to, .. } => {
                if let Some(m) = c.macros.get_mut(i) {
                    *m = to.clone();
                }
            }
            _ => {}
        }
    }
    c
}

/// A MIDI control as it is told from others.
fn midi_text(c: &MidiControl) -> String {
    format!("CC {} \u{b7} channel {} \u{b7} {}", c.cc, c.channel, c.device)
}

/// The lines of a menu that tie `target` to a MIDI control.
pub fn midi_menu(ui: &mut Ui, w: &Wires, target: ControlTarget, out: &mut Vec<Command>) {
    if w.learning == Some(&target) {
        if ui.button("Stop learning").clicked() {
            out.push(Command::LearnControl { target: None });
        }
    } else {
        let learn = ui.add_enabled(w.midi, Button::new("Learn a MIDI control"));
        let learn = learn.on_disabled_hover_text("There is no MIDI input");
        if learn.on_hover_text("Then move a knob or fader on your controller").clicked() {
            out.push(Command::LearnControl { target: Some(target) });
        }
    }
    for b in w.bindings.iter().filter(|b| b.target == target) {
        if ui.button(format!("Forget {}", midi_text(&b.control))).clicked() {
            out.push(Command::RemoveControlBinding { control: b.control.clone() });
        }
    }
}

/// The menu of a control on an effect's faceplate.
pub fn param_menu(ui: &mut Ui, w: &Wires, key: u32, p: &ParamState, out: &mut Vec<Command>) {
    ui.set_min_width(170.0);
    ui.label(RichText::new(&p.name).small().weak());
    midi_menu(ui, w, w.target(On::Effect(key), p.id), out);
    ui.separator();
    ui.menu_button("Macro", |ui| {
        for (i, m) in w.controls.macros.iter().enumerate().take(MACROS) {
            let on = m.links.iter().any(|l| (l.key, l.param) == (key, p.id));
            let to = toggle_macro(w.controls, i, key, p);
            if ui.add_enabled(to.is_some(), Button::selectable(on, macro_name(m, i))).clicked() {
                out.extend(to);
            }
        }
    });
    ui.menu_button("Modulate", |ui| {
        for (i, m) in w.controls.modulators.iter().enumerate() {
            let Some(m) = m else { continue };
            let on = m.links.iter().any(|l| (l.key, l.param) == (key, p.id));
            let to = toggle_modulator(w.controls, i, key, p.id);
            let name = format!("{} \u{b7} {}", i + 1, source_name(&m.source));
            if ui.add_enabled(to.is_some(), Button::selectable(on, name)).clicked() {
                out.extend(to);
            }
        }
        let free = w.controls.modulators.iter().any(Option::is_none);
        for s in sources().into_iter().filter(|_| free) {
            if ui.button(format!("New {}", source_name(&s))).clicked() {
                out.extend(new_modulator(w.controls, s, Some((key, p.id))));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, value: f64) -> ParamState {
        ParamState {
            id,
            name: format!("P{id}"),
            module: String::new(),
            min: 0.0,
            max: 10.0,
            default: 0.0,
            value,
            text: String::new(),
            stepped: false,
            read_only: false,
        }
    }

    #[test]
    fn the_first_parameter_lends_a_macro_its_position_and_the_next_does_not() {
        let mut c = BusControls::new(3);
        let first = toggle_macro(&c, 1, 20, &param(4, 2.5)).unwrap();
        let link = |param| MacroLink { key: 20, param, from: 0.0, to: 1.0 };
        let want = Macro { name: None, value: 0.25, links: vec![link(4)] };
        assert_eq!(first, Command::PutMacro { bus: BusRef::Id(3), index: 1, to: want.clone() });
        c.macros[1] = want;
        let edit = |links| Command::EditMacro { bus: BusRef::Id(3), index: 1, name: None, links };
        assert_eq!(toggle_macro(&c, 1, 20, &param(5, 9.0)), Some(edit(vec![link(4), link(5)])));
        assert_eq!(toggle_macro(&c, 1, 20, &param(4, 2.5)), Some(edit(vec![])), "again: untied");
        c.macros[1].links = (0..MAX_MACRO_LINKS as u32).map(link).collect();
        assert_eq!(toggle_macro(&c, 1, 20, &param(99, 1.0)), None, "full");
        assert!(toggle_macro(&c, 1, 20, &param(0, 1.0)).is_some(), "but one can still go");
    }

    #[test]
    fn modulators_take_the_first_free_place_and_let_go_of_what_they_hold() {
        let mut c = BusControls::new(1);
        for i in 0..confluence_api::MAX_MODULATORS {
            let Some(Command::PutModulator { index, to: Some(m), .. }) =
                new_modulator(&c, sources()[i % 3].clone(), Some((7, 2)))
            else {
                panic!("place {i}")
            };
            assert_eq!((index as usize, m.on, m.links.len()), (i, true, 1));
            m.check().unwrap();
            c.modulators[i] = Some(m);
        }
        assert_eq!(new_modulator(&c, sources()[0].clone(), None), None, "no place left");
        let Some(Command::PutModulator { to: Some(m), .. }) = toggle_modulator(&c, 0, 7, 2) else { panic!() };
        assert!(m.links.is_empty());
        c.modulators[0] = None;
        assert_eq!(toggle_modulator(&c, 0, 7, 2), None);
    }

    #[test]
    fn edits_on_their_way_are_shown_on_top_of_what_the_engine_says() {
        let bus = BusRef::Id(1);
        let link = MacroLink { key: 0, param: 1, from: 0.0, to: 1.0 };
        let edits = [
            Command::SetMacro { bus, index: 0, value: 0.75 },
            Command::PutMacro { bus, index: 0, to: Macro { name: None, value: 0.5, links: vec![link] } },
            Command::SetMacro { bus: BusRef::Id(2), index: 0, value: 0.1 },
            Command::PutModulator { bus, index: 3, to: None },
        ];
        let mut known = BusControls::new(1);
        known.modulators[3] = Some(Modulator { on: true, source: sources()[1].clone(), links: vec![] });
        let pending = edits.into_iter().map(|c| (WireKey::of(&c).unwrap(), c)).collect();
        let c = shown(&[known], 1, &pending);
        assert_eq!((c.macros[0].value, c.macros[0].links.as_slice()), (0.75, &[link][..]));
        assert_eq!(c.modulators[3], None);
        assert_eq!(WireKey::of(&Command::Undo), None);
    }

    #[test]
    fn a_control_shows_what_holds_it() {
        let mut c = BusControls::new(1);
        c.macros[2].links.push(MacroLink { key: 5, param: 0, from: 0.0, to: 1.0 });
        let macro_target = ControlTarget::Macro { bus: BusRef::Id(1), index: 2 };
        let control = MidiControl { device: "Keys".into(), channel: 1, cc: 21 };
        let param = ControlTarget::Param { effect: BusRef::IdFx(1, 5), param: 0 };
        let w = Wires {
            controls: &c,
            bindings: &[ControlBinding { control, target: macro_target }],
            learning: Some(&param),
            modulated: &[ModulatedParam { bus: 1, key: 5, param: 0, value: 4.0 }],
            midi: true,
        };
        let want = Marks { by_macro: Some(2), modulated: Some(4.0), midi: false, learning: true };
        assert_eq!(w.marks(On::Effect(5), 0), want);
        assert_eq!(w.marks(On::Effect(6), 0), Marks::default(), "another effect's");
        assert_eq!(w.marks(On::Macros, 2), Marks { midi: true, ..Default::default() });
        assert!(w.learns_on(5) && !w.learns_on(6));
    }
}
