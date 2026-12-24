//! Moving the parameters of effects by other means than their own knobs: a
//! bus's macros and modulators, and MIDI controls bound to any of it.

use serde::{Deserialize, Serialize};

use crate::{BusRef, MidiControl};

/// How many macros every insert bus has.
pub const MACROS: usize = 8;
/// Most parameters one macro moves.
pub const MAX_MACRO_LINKS: usize = 32;
/// Most modulators on one insert bus.
pub const MAX_MODULATORS: usize = 4;
/// Most parameters one modulator moves.
pub const MAX_MODULATOR_LINKS: usize = 32;
/// The slowest and fastest an LFO or a step sequencer runs, in Hz.
pub const MOD_RATE_HZ: (f32, f32) = (0.01, 20.0);
/// The fewest and most steps of a step sequencer.
pub const MOD_STEPS: (usize, usize) = (2, 16);
/// An envelope follower's attack, in ms.
pub const MOD_ATTACK_MS: (f32, f32) = (1.0, 1_000.0);
/// An envelope follower's release, in ms.
pub const MOD_RELEASE_MS: (f32, f32) = (1.0, 5_000.0);
/// An envelope follower's sensitivity, in dB.
pub const MOD_SENSITIVITY_DB: (f32, f32) = (-24.0, 48.0);

/// A parameter a macro moves. `from` and `to` are where it is with the macro
/// at 0 and at 1, as fractions of the way from its lowest to its highest value
/// as its knob turns (see [`crate::travel`])
/// (`from` above `to`: it goes down as the macro goes up).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroLink {
    /// The effect, by its key in the bus's chain.
    pub key: u32,
    pub param: u32,
    pub from: f32,
    pub to: f32,
}

impl MacroLink {
    /// Where the parameter is, 0..=1, with the macro at `value`.
    pub fn position(&self, value: f32) -> f32 {
        (self.from + (self.to - self.from) * value).clamp(0.0, 1.0)
    }

    /// The macro value that puts the parameter at `position`; `None` when
    /// every value does.
    pub fn value(&self, position: f32) -> Option<f32> {
        let span = self.to - self.from;
        (span.abs() > f32::EPSILON).then(|| ((position - self.from) / span).clamp(0.0, 1.0))
    }
}

/// One knob that moves several parameters of a bus's effects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Macro {
    /// `None`: it is known by its number.
    pub name: Option<String>,
    /// 0..=1.
    pub value: f32,
    pub links: Vec<MacroLink>,
}

/// An LFO's shape. All swing between -1 and 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoShape {
    /// Starts at the middle, going up.
    #[default]
    Sine,
    /// Starts at the middle, going up.
    Triangle,
    /// Rises from the bottom to the top, then drops.
    Saw,
    /// The top for the first half, then the bottom.
    Square,
    /// Another random level every cycle.
    RandomHold,
}

impl LfoShape {
    /// Every shape, in the order a picker shows them.
    pub const ALL: [LfoShape; 5] =
        [LfoShape::Sine, LfoShape::Triangle, LfoShape::Saw, LfoShape::Square, LfoShape::RandomHold];

    /// Its name, as a person reads it.
    pub fn label(self) -> &'static str {
        match self {
            LfoShape::Sine => "Sine",
            LfoShape::Triangle => "Triangle",
            LfoShape::Saw => "Saw",
            LfoShape::Square => "Square",
            LfoShape::RandomHold => "Random",
        }
    }
}

/// What a modulator follows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ModSource {
    /// Goes from -1 to 1 and back, `rate_hz` times a second. `phase` (0..=1)
    /// shifts it by that part of a cycle.
    Lfo { shape: LfoShape, rate_hz: f32, phase: f32 },
    /// The level of what the bus receives, 0..=1: 1 is full scale, once turned
    /// up by the sensitivity.
    Envelope { attack_ms: f32, release_ms: f32, sensitivity_db: f32 },
    /// Goes through `steps` (each 0..=1), `rate_hz` steps a second. `smoothing`
    /// (0..=1) is the part of a step spent gliding there from the one before.
    Steps { steps: Vec<f32>, rate_hz: f32, smoothing: f32 },
}

/// A parameter a modulator moves around the user's value: by `depth` times
/// what the source gives, in parts of the way its knob turns (see
/// [`crate::travel`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModLink {
    /// The effect, by its key in the bus's chain.
    pub key: u32,
    pub param: u32,
    /// -1..=1.
    pub depth: f32,
}

/// Something that keeps moving parameters of a bus's effects by itself. The
/// parameters' own values, as set and as saved, stay what they are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Modulator {
    pub on: bool,
    pub source: ModSource,
    pub links: Vec<ModLink>,
}

/// An insert bus's macros and modulators.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BusControls {
    /// The bus's slot id.
    pub bus: u32,
    /// Always [`MACROS`] of them.
    pub macros: Vec<Macro>,
    /// Always [`MAX_MODULATORS`] places; `None`: nothing there.
    pub modulators: Vec<Option<Modulator>>,
}

impl BusControls {
    /// Those of a bus nobody has set any on (which the state does not list).
    pub fn new(bus: u32) -> BusControls {
        BusControls { bus, macros: vec![Macro::default(); MACROS], modulators: vec![None; MAX_MODULATORS] }
    }

    /// Whether there is nothing here to list or save.
    pub fn is_blank(&self) -> bool {
        self.modulators.iter().all(Option::is_none) && self.macros.iter().all(|m| *m == Macro::default())
    }
}

/// What a MIDI control can move besides a route. A `BusRef` to an effect
/// without a key means the first in the chain; the state always names the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlTarget {
    /// A parameter of an effect, over its whole range.
    Param { effect: BusRef, param: u32 },
    /// A macro of a bus, by its index.
    Macro { bus: BusRef, index: u8 },
    /// An effect's bypass: on from the middle of the control's travel (64) up.
    Bypass { effect: BusRef },
}

impl ControlTarget {
    /// The bus or effect it is on.
    pub fn place(&self) -> BusRef {
        match self {
            ControlTarget::Param { effect, .. } | ControlTarget::Bypass { effect } => *effect,
            ControlTarget::Macro { bus, .. } => *bus,
        }
    }
}

/// A MIDI control bound to something other than a route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlBinding {
    pub control: MidiControl,
    pub target: ControlTarget,
}

/// Where a modulator has a parameter now.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModulatedParam {
    pub bus: u32,
    pub key: u32,
    pub param: u32,
    /// In the parameter's own unit, like its value.
    pub value: f64,
}

fn within(what: &str, v: f32, (min, max): (f32, f32)) -> Result<(), String> {
    // A NaN is in no range.
    if (min..=max).contains(&v) {
        Ok(())
    } else {
        Err(format!("{what} must be {min} to {max}, not {v}"))
    }
}

/// Whether these can be a macro's links.
pub fn check_macro_links(links: &[MacroLink]) -> Result<(), String> {
    if links.len() > MAX_MACRO_LINKS {
        return Err(format!("a macro moves at most {MAX_MACRO_LINKS} parameters"));
    }
    for (i, l) in links.iter().enumerate() {
        within("a macro link's end", l.from, (0.0, 1.0))?;
        within("a macro link's end", l.to, (0.0, 1.0))?;
        if links[..i].iter().any(|x| (x.key, x.param) == (l.key, l.param)) {
            return Err(format!("parameter {} of effect {} is linked twice", l.param, l.key));
        }
    }
    Ok(())
}

impl Macro {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        within("a macro", self.value, (0.0, 1.0))?;
        check_macro_links(&self.links)
    }
}

impl ModSource {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        match self {
            ModSource::Lfo { rate_hz, phase, .. } => {
                within("an LFO's rate (Hz)", *rate_hz, MOD_RATE_HZ)?;
                within("an LFO's phase", *phase, (0.0, 1.0))
            }
            ModSource::Envelope { attack_ms, release_ms, sensitivity_db } => {
                within("the attack (ms)", *attack_ms, MOD_ATTACK_MS)?;
                within("the release (ms)", *release_ms, MOD_RELEASE_MS)?;
                within("the sensitivity (dB)", *sensitivity_db, MOD_SENSITIVITY_DB)
            }
            ModSource::Steps { steps, rate_hz, smoothing } => {
                if !(MOD_STEPS.0..=MOD_STEPS.1).contains(&steps.len()) {
                    return Err(format!("a step sequencer has {} to {} steps", MOD_STEPS.0, MOD_STEPS.1));
                }
                steps.iter().try_for_each(|s| within("a step", *s, (0.0, 1.0)))?;
                within("a step sequencer's rate (Hz)", *rate_hz, MOD_RATE_HZ)?;
                within("the smoothing", *smoothing, (0.0, 1.0))
            }
        }
    }
}

impl Modulator {
    /// Why it cannot be used, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        self.source.check()?;
        if self.links.len() > MAX_MODULATOR_LINKS {
            return Err(format!("a modulator moves at most {MAX_MODULATOR_LINKS} parameters"));
        }
        for (i, l) in self.links.iter().enumerate() {
            within("a modulation depth", l.depth, (-1.0, 1.0))?;
            if self.links[..i].iter().any(|x| (x.key, x.param) == (l.key, l.param)) {
                return Err(format!("parameter {} of effect {} is linked twice", l.param, l.key));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_turns_a_macro_into_a_position_and_back() {
        let up = MacroLink { key: 0, param: 1, from: 0.2, to: 0.6 };
        let down = MacroLink { from: 1.0, to: 0.0, ..up };
        assert!((up.position(0.5) - 0.4).abs() < 1e-6);
        assert_eq!((down.position(0.0), down.position(1.0)), (1.0, 0.0));
        assert!((up.value(0.4).unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(up.value(0.9), Some(1.0), "past its end");
        assert_eq!(MacroLink { to: 0.2, ..up }.value(0.2), None, "it stands still");
    }

    #[test]
    fn what_cannot_be_used_is_refused() {
        let link = MacroLink { key: 0, param: 1, from: 0.0, to: 1.0 };
        let with = |links: Vec<MacroLink>| Macro { links, ..Macro::default() }.check();
        assert!(with(vec![link]).is_ok());
        assert!(with(vec![link, link]).is_err(), "one parameter twice");
        assert!(with(vec![MacroLink { to: f32::NAN, ..link }]).is_err());
        assert!(with(vec![MacroLink { from: -0.1, ..link }]).is_err());
        let many = |n: u32| (0..n).map(|param| MacroLink { param, ..link }).collect::<Vec<_>>();
        assert!(with(many(32)).is_ok() && with(many(33)).is_err());
        assert!(Macro { value: f32::INFINITY, ..Macro::default() }.check().is_err());

        let lfo = |rate_hz, phase| ModSource::Lfo { shape: LfoShape::Saw, rate_hz, phase }.check().is_ok();
        assert!(lfo(0.01, 0.0) && lfo(20.0, 1.0));
        assert!(!lfo(0.0, 0.0) && !lfo(21.0, 0.0) && !lfo(f32::NAN, 0.0) && !lfo(1.0, 2.0));
        let steps = |n, level| ModSource::Steps { steps: vec![level; n], rate_hz: 1.0, smoothing: 0.0 }.check().is_ok();
        assert!(steps(2, 0.0) && steps(16, 1.0));
        assert!(!steps(1, 0.0) && !steps(17, 0.0) && !steps(4, 1.5) && !steps(4, f32::NAN));
        let env = |a, r, s| ModSource::Envelope { attack_ms: a, release_ms: r, sensitivity_db: s }.check().is_ok();
        assert!(env(5.0, 100.0, 0.0));
        assert!(!env(0.0, 100.0, 0.0) && !env(5.0, f32::INFINITY, 0.0) && !env(5.0, 100.0, 99.0));
        let depth = |depth| {
            let source = ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 1.0, phase: 0.0 };
            Modulator { on: true, source, links: vec![ModLink { key: 0, param: 0, depth }] }.check().is_ok()
        };
        assert!(depth(-1.0) && depth(1.0) && !depth(1.1) && !depth(f32::NAN));
    }

    #[test]
    fn a_blank_bus_has_every_macro_and_no_modulator() {
        let mut b = BusControls::new(3);
        assert_eq!((b.macros.len(), b.modulators.len()), (MACROS, MAX_MODULATORS));
        assert!(b.is_blank());
        b.macros[7].value = 0.5;
        assert!(!b.is_blank());
    }
}
