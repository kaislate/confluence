//! Hosting VST3 plugins on Confluence's insert buses.
//!
//! The module is loaded through the `vst3` bindings (the Steinberg SDK's COM
//! interfaces generated for Rust), the instance lives on the plugin thread,
//! and the processor runs on the audio thread with preallocated storage.

// VST3 enum constants are i32 on Windows and u32 elsewhere, so a cast needed
// on one platform is a no-op on the other.
#![allow(clippy::unnecessary_cast)]

mod host;
mod instance;
mod module;
mod processor;
mod uid;

pub(crate) use instance::Instance;
pub(crate) use module::describe;
pub(crate) use processor::Processor;
