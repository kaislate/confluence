//! The Confluence engine: real-time audio side, control side, simulation,
//! journal, and (on Windows) the internal clock and named-pipe server.

pub mod alloc;
pub mod audio;
mod chain;
#[cfg(windows)]
pub mod clock;
#[cfg(windows)]
pub mod devices;
pub mod engine;
pub mod handshake;
#[cfg(windows)]
pub mod ipc;
pub mod journal;
#[cfg(windows)]
pub mod library;
pub mod midi;
#[cfg(windows)]
pub mod migrate;
#[cfg(windows)]
pub mod plugins;
pub mod positions;
pub mod presets;
#[cfg(windows)]
pub mod publish;
pub mod settings;
pub mod sim;
pub mod soundboard;
mod tap;
pub mod undo;

#[cfg(windows)]
pub use confluence_rt as rt;

pub use audio::{AudioEngine, StrictSide, MAX_BUSES};
pub use engine::{
    load_builtin, BusSpec, EffectSetup, Ends, Engine, EngineConfig, EngineError, MasterChannels, MasterSlotSpec,
    OfflineSlotSpec, ParamRange, PluginControl, PluginParts, SoftSlotSpec, StrictSlotSpec, StrictStats,
};
