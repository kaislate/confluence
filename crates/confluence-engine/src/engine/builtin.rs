//! Built-in effects on the engine's plugin surface: a built-in is hosted on a
//! bus exactly like a plugin (its processor runs on the audio thread, its
//! parameters and state go through [`PluginControl`]) but its control half is
//! made in-process, with no file, plugin thread or editor window.

use confluence_api::{ParamState, PluginInfo};
use confluence_builtin::Instance;
use confluence_core::processor::Processor;

use super::{ParamRange, PluginControl};

/// The control half of a built-in effect loaded on a bus.
pub struct BuiltinControl {
    name: &'static str,
    instance: Instance,
}

/// Makes built-in `name` for a bus of `channels` channels: its control half and
/// its processor. `None` for an unknown name.
pub fn load(name: &str, rate: f64, block: usize, channels: usize) -> Option<(BuiltinControl, Box<dyn Processor>)> {
    let effect = confluence_builtin::effect(name)?;
    let (instance, processor) = (effect.make)(rate, block, channels);
    Some((BuiltinControl { name: effect.name, instance }, processor))
}

impl PluginControl for BuiltinControl {
    fn info(&self) -> PluginInfo {
        self.instance.info()
    }

    fn latency(&self) -> u32 {
        self.instance.latency()
    }

    fn params(&self) -> Vec<ParamState> {
        self.instance.params()
    }

    fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
        self.instance.set_param(id, value)
    }

    fn param(&self, id: u32) -> Option<ParamRange> {
        let (spec, value) = self.instance.param(id)?;
        let (min, max, stepped, read_only) = (spec.min, spec.max, spec.stepped, spec.read_only);
        Some(ParamRange { value, min, max, stepped, read_only })
    }

    fn modulate(&mut self, id: u32, value: Option<f64>) -> Result<(), String> {
        self.instance.modulate(id, value)
    }

    fn poll(&mut self) -> bool {
        false
    }

    fn save_state(&mut self) -> Result<Vec<u8>, String> {
        Ok(self.instance.save_state())
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.instance.load_state(state)
    }

    fn builtin(&self) -> Option<&'static str> {
        Some(self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;
    use confluence_core::processor::BusIo;

    #[test]
    fn an_unknown_name_is_none_and_a_known_one_has_no_editor() {
        assert!(load("no-such-effect", 48_000.0, 64, 2).is_none());
        let (mut control, mut processor) = load("prism-shifter", 48_000.0, 64, 2).unwrap();
        assert_eq!(control.builtin(), Some("prism-shifter"));
        assert!(!control.has_editor());
        assert_eq!(control.latency(), 2048);
        assert_eq!(control.info().name, "Prism Shifter");
        let sends = PlanarBuffer::new(2, 64);
        let mut returns = PlanarBuffer::new(2, 64);
        assert!(processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).is_ok());
        let state = control.save_state().unwrap();
        assert!(control.load_state(&state).is_ok());
        assert!(control.load_state(b"nonsense").is_err());
    }
}
