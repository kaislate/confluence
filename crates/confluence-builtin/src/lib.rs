//! Confluence's first-party built-in effects: the registry ([`effects`],
//! [`create`]) and the shared parameter model. Their DSP runs on the engine's
//! audio thread through the same `Processor` interface as a hosted plugin;
//! their parameters reach the inspector through the same control surface.

mod amp;
mod choir_of_one;
mod chorus;
mod compressor;
pub mod curves;
mod drive;
mod equalizer;
mod filter;
mod grain_constellation;
mod impact;
mod infinity_comb;
mod limiter;
mod matrix_mutator;
mod membrane;
mod mimic;
mod morphing_ladder;
mod noise_gate;
mod orbit;
mod oversample;
pub mod params;
mod phaser;
mod prism;
mod shards;
mod spectral_memory;
mod tesseract;
#[cfg(test)]
mod testkit;
mod tremolo;
mod tuner;
mod util;
mod variable_tape;

use confluence_api::PluginInfo;
use confluence_core::processor::Processor;

pub use crate::params::{Instance, ParamSpec};

/// A built-in effect's control half (what the engine and inspector talk to)
/// and its audio half (what the bus runs).
pub type BuiltinParts = (Instance, Box<dyn Processor>);

/// What the engine and the UI need to know about a built-in effect.
pub struct EffectInfo {
    /// The registry name a `LoadBuiltin` command carries.
    pub name: &'static str,
    /// The name a person reads.
    pub display: &'static str,
    pub vendor: &'static str,
    /// What it does, in a sentence.
    pub description: &'static str,
    /// Its parameters, in id order.
    pub params: &'static [ParamSpec],
    /// The latency it reports (in frames) at a given sample rate.
    pub latency: fn(f64) -> u32,
    /// Makes its control half and its audio half for a bus of `channels`
    /// channels, running at `rate` with blocks of up to `block` frames.
    pub make: fn(f64, usize, usize) -> BuiltinParts,
}

impl EffectInfo {
    /// How the control API lists it: no file, an id in Confluence's namespace.
    pub fn info(&self) -> PluginInfo {
        PluginInfo {
            path: String::new(),
            id: format!("confluence.{}", self.name),
            name: self.display.to_string(),
            vendor: self.vendor.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Every built-in effect, in the order a picker shows them.
pub const EFFECTS: &[EffectInfo] = &[
    prism::PRISM_SHIFTER,
    membrane::MEMBRANE,
    tesseract::TESSERACT,
    orbit::ORBIT,
    infinity_comb::INFINITY_COMB,
    choir_of_one::CHOIR_OF_ONE,
    morphing_ladder::MORPHING_LADDER,
    variable_tape::VARIABLE_TAPE,
    shards::SHARDS,
    impact::IMPACT,
    matrix_mutator::MATRIX_MUTATOR,
    grain_constellation::GRAIN_CONSTELLATION,
    spectral_memory::SPECTRAL_MEMORY,
    mimic::MIMIC,
    equalizer::EQUALIZER,
    compressor::COMPRESSOR,
    noise_gate::NOISE_GATE,
    limiter::LIMITER,
    drive::DRIVE,
    chorus::CHORUS,
    phaser::PHASER,
    tremolo::TREMOLO,
    amp::AMP,
    tuner::TUNER,
];

/// Every built-in effect.
pub fn effects() -> &'static [EffectInfo] {
    EFFECTS
}

/// The effect named `name`, if there is one.
pub fn effect(name: &str) -> Option<&'static EffectInfo> {
    EFFECTS.iter().find(|e| e.name == name)
}

/// Makes the effect named `name` for a bus of `channels` channels at `rate`
/// with blocks of up to `block` frames: its control half and its audio half.
/// `None` for an unknown name.
pub fn create(name: &str, rate: f64, block: usize, channels: usize) -> Option<BuiltinParts> {
    Some((effect(name)?.make)(rate, block, channels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_effect_is_found_by_its_name_with_ordered_unique_params() {
        assert!(!EFFECTS.is_empty());
        for e in EFFECTS {
            assert_eq!(effect(e.name).map(|x| x.name), Some(e.name));
            let ids: Vec<u32> = e.params.iter().map(|p| p.id).collect();
            assert_eq!(ids, (0..e.params.len() as u32).collect::<Vec<_>>(), "{}: ids in order", e.name);
            assert!(e.params.iter().all(|p| p.min <= p.default && p.default <= p.max));
            assert!(!e.description.is_empty() && !e.display.is_empty());
            assert_eq!(e.info().name, e.display);
        }
        assert!(effect("no-such-effect").is_none());
        assert!(create("no-such-effect", 48_000.0, 64, 2).is_none());
    }

    #[test]
    fn an_effect_is_made_with_its_params_and_a_processor() {
        let e = &EFFECTS[0];
        let (instance, _processor) = create(e.name, 48_000.0, 64, 2).unwrap();
        assert_eq!(instance.name(), e.name);
        assert_eq!(instance.params().len(), e.params.len());
        assert_eq!(instance.latency(), (e.latency)(48_000.0));
    }
}
