//! Effect chains: an insert bus runs its sends through up to [`MAX_CHAIN`]
//! effects in order. Each effect has a key that stays with it for as long as
//! it is in the chain, wherever it moves.

use serde::{Deserialize, Serialize};

use crate::LoadedPlugin;

/// Most effects in one chain.
pub const MAX_CHAIN: usize = 8;

/// Longest preset name, in characters.
pub const MAX_PRESET_NAME: usize = 64;

/// What to put into a chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectSource {
    /// A built-in effect, by its name (e.g. `equalizer`).
    Builtin { name: String },
    /// A CLAP or VST3 plugin, named as in [`Command::LoadPlugin`](crate::Command::LoadPlugin).
    Plugin { path: String, plugin_id: String },
}

/// One effect of a chain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainEffect {
    /// Names the effect in a [`BusRef`](crate::BusRef). The first effect put on
    /// an empty bus gets 0. A key is not given to another effect while the
    /// chain has effects, and an effect loaded in another's place keeps the key.
    pub key: u32,
    pub bypassed: bool,
    /// The effect itself, in the form a bus's first effect always had.
    pub plugin: LoadedPlugin,
}

/// The effects on an insert bus, in the order the sound goes through them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BusChain {
    /// The bus's slot id.
    pub bus: u32,
    /// The whole chain's latency in frames, bypassed effects included.
    pub latency: u32,
    pub effects: Vec<ChainEffect>,
}

impl BusChain {
    pub fn effect(&self, key: u32) -> Option<&ChainEffect> {
        self.effects.iter().find(|e| e.key == key)
    }

    pub(crate) fn effect_mut(&mut self, key: u32) -> Option<&mut ChainEffect> {
        self.effects.iter_mut().find(|e| e.key == key)
    }
}

/// A scene's value for a parameter of an effect other than the one with key 0
/// (that one's are [`SceneParam`](crate::SceneParam)s).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneEffectParam {
    /// The bus's first send column.
    pub bus_at: u32,
    pub key: u32,
    pub param: u32,
    pub value: f64,
}

/// A preset for one type of effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectPresetInfo {
    /// The type: a built-in's name (e.g. `equalizer`), or a plugin's id.
    pub effect: String,
    pub name: String,
    /// It came with Confluence and cannot be changed.
    pub factory: bool,
}

/// A preset for a whole chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainPresetInfo {
    pub name: String,
    pub factory: bool,
    /// The names of its effects, in order.
    pub effects: Vec<String>,
}
