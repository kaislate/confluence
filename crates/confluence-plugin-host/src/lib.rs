//! Hosts CLAP and VST3 plugins on Confluence's insert buses.
//!
//! - [`PluginThread`] owns every plugin instance: plugins want all
//!   main-thread calls on one thread.
//! - Each loaded plugin is a [`Processor`](confluence_core::processor::Processor)
//!   for its bus (the audio side) and a [`PluginLink`] for the engine (its
//!   parameters, its state, and the rings between the two).
//! - [`describe`] and [`check`] are what the engine runs in a separate process
//!   before it loads a plugin file itself.

mod editor;
mod host;
mod photo;
mod processor;
mod thread;
mod through;
mod vst3;
mod wake;

use std::path::Path;

pub use confluence_api::{ParamState, PluginInfo};
use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::BusIo;
pub use photo::{photograph, Photo, Picture};
pub use thread::{PluginLink, PluginThread, Source};

/// Whether `path` names a VST3 bundle or module (anything else is CLAP).
pub(crate) fn is_vst3(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"))
}

/// A plugin in a file, and what it says it is (`Fx`, `Reverb`; `instrument`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Described {
    #[serde(flatten)]
    pub info: PluginInfo,
    #[serde(default)]
    pub kinds: Vec<String>,
}

/// Lists the plugins in a CLAP or VST3 file.
pub fn describe(path: &Path) -> Result<Vec<Described>, String> {
    if is_vst3(path) {
        return vst3::describe(path);
    }
    // SAFETY: runs the file's code; callers run this in a throwaway process.
    let entry = unsafe { clack_host::entry::PluginEntry::load(path) }
        .map_err(|e| format!("{} could not be loaded: {e}", path.display()))?;
    let factory = entry.get_plugin_factory().ok_or_else(|| format!("{} has no plugins", path.display()))?;
    let text = |s: Option<&std::ffi::CStr>| s.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(factory
        .plugin_descriptors()
        .filter_map(|d| {
            Some(Described {
                info: PluginInfo {
                    path: path.display().to_string(),
                    id: d.id()?.to_string_lossy().into_owned(),
                    name: text(d.name()),
                    vendor: text(d.vendor()),
                    version: text(d.version()),
                },
                kinds: d.features().map(|f| f.to_string_lossy().into_owned()).collect(),
            })
        })
        .collect())
}

/// Loads, activates and runs plugin `id` for one silent block, then destroys
/// it: the load check, run in a throwaway process so a crash cannot reach the
/// engine.
pub fn check(path: &Path, id: &str, rate: f64, block: u32) -> Result<(), String> {
    let thread = PluginThread::start().map_err(|e| e.to_string())?;
    let (link, mut processor) = thread.load(Source::File(path.to_path_buf()), id, rate, block, 2)?;
    let sends = PlanarBuffer::new(2, block as usize);
    let mut returns = PlanarBuffer::new(2, block as usize);
    let ran = processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2));
    processor.stop();
    thread.reclaim(processor);
    drop(link);
    ran.map_err(|_| format!("{id} reported an error while processing"))
}

#[cfg(test)]
mod tests {
    use super::is_vst3;

    #[test]
    fn vst3_is_recognized_by_extension_whatever_its_case() {
        assert!(is_vst3(std::path::Path::new("C:/plugins/Foo.vst3")));
        assert!(is_vst3(std::path::Path::new("C:/plugins/Foo.VST3")));
        assert!(!is_vst3(std::path::Path::new("C:/plugins/Foo.clap")));
        assert!(!is_vst3(std::path::Path::new("C:/plugins/Foo")));
    }
}
