//! The parameter model shared by every built-in effect: a fixed table of
//! parameter descriptions and their live values, exchanged between the control
//! side (which draws and sets them) and the audio thread (which reads them)
//! through atomics, so neither ever locks.

use std::sync::atomic::{AtomicU32, Ordering};

use confluence_api::{ParamState, PluginInfo};

/// One parameter of a built-in effect, as the inspector shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    pub id: u32,
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Whole numbers only (a switch or a choice).
    pub stepped: bool,
    /// Suffix for the value's text ("dB", "%", "st"); empty for a plain number.
    pub unit: &'static str,
    /// The names of a stepped choice, when it has them; empty otherwise.
    pub labels: &'static [&'static str],
}

impl ParamSpec {
    /// A continuous parameter.
    pub const fn new(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> Self {
        ParamSpec { id, name, min, max, default, stepped: false, unit: "", labels: &[] }
    }

    /// A whole-number parameter (a switch or a choice).
    pub const fn stepped(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> Self {
        ParamSpec { stepped: true, ..ParamSpec::new(id, name, min, max, default) }
    }

    /// The same parameter, its value shown with `unit`.
    pub const fn unit(self, unit: &'static str) -> Self {
        ParamSpec { unit, ..self }
    }

    /// The same stepped parameter, each value named.
    pub const fn labels(self, labels: &'static [&'static str]) -> Self {
        ParamSpec { labels, ..self }
    }

    /// `value` inside the range (stepped values rounded); a non-finite value
    /// becomes the default.
    pub fn clamp(&self, value: f64) -> f64 {
        let v = if value.is_finite() { value.clamp(self.min, self.max) } else { self.default };
        if self.stepped {
            v.round()
        } else {
            v
        }
    }

    /// The value as a person reads it.
    pub fn text(&self, value: f64) -> String {
        if !self.labels.is_empty() {
            let i = (value.round().max(0.0) as usize).min(self.labels.len() - 1);
            return self.labels[i].to_string();
        }
        match self.unit {
            "dB" => format!("{value:+.1} dB"),
            "st" => format!("{value:+.1} st"),
            "%" => format!("{value:.0}%"),
            "Hz" => format!("{value:.2} Hz"),
            "ms" => format!("{value:.0} ms"),
            "m" => format!("{value:.1} m"),
            _ if self.stepped => format!("{value:.0}"),
            _ => format!("{value:.2}"),
        }
    }

    /// The parameter with a live value, as the control API shows it.
    pub fn state(&self, value: f64) -> ParamState {
        ParamState {
            id: self.id,
            name: self.name.to_string(),
            module: String::new(),
            min: self.min,
            max: self.max,
            default: self.default,
            value,
            text: self.text(value),
            stepped: self.stepped,
            read_only: false,
        }
    }
}

/// A built-in effect's live parameter values, shared by its control half and
/// its audio half. Every cell is an independent atomic: `Relaxed` suffices.
pub struct ParamValues {
    specs: &'static [ParamSpec],
    cells: Box<[AtomicU32]>,
}

impl ParamValues {
    /// Every parameter at its default.
    pub fn new(specs: &'static [ParamSpec]) -> Self {
        let cells = specs.iter().map(|s| AtomicU32::new((s.default as f32).to_bits())).collect();
        ParamValues { specs, cells }
    }

    pub fn specs(&self) -> &'static [ParamSpec] {
        self.specs
    }

    fn spec(&self, id: u32) -> Option<&'static ParamSpec> {
        self.specs.get(id as usize).filter(|s| s.id == id)
    }

    /// The value of parameter `id` (0 for an unknown one).
    pub fn get(&self, id: u32) -> f64 {
        match self.spec(id) {
            Some(s) => f32::from_bits(self.cells[s.id as usize].load(Ordering::Relaxed)) as f64,
            None => 0.0,
        }
    }

    /// The value as `f32`, for the audio thread.
    pub fn get_f32(&self, id: u32) -> f32 {
        self.get(id) as f32
    }

    /// Sets parameter `id`, clamped to its range.
    pub fn set(&self, id: u32, value: f64) -> Result<(), String> {
        let Some(spec) = self.spec(id) else {
            return Err(format!("no parameter {id}"));
        };
        self.cells[id as usize].store((spec.clamp(value) as f32).to_bits(), Ordering::Relaxed);
        Ok(())
    }

    /// Every parameter with its value, in id order.
    pub fn states(&self) -> Vec<ParamState> {
        self.specs.iter().map(|s| s.state(self.get(s.id))).collect()
    }

    /// Every value, raw f32 bits in id order (the payload of a state chunk).
    pub fn values(&self) -> Vec<f32> {
        self.cells.iter().map(|c| f32::from_bits(c.load(Ordering::Relaxed))).collect()
    }

    /// Replaces every value from a raw payload (see [`values`](Self::values)),
    /// each clamped to its parameter's range; a short or long payload is
    /// refused.
    ///
    /// Each cell is stored atomically, but the payload is not applied as one
    /// transaction: a reader on another thread can see some parameters new and
    /// some old for a moment. The audio thread only smooths toward whatever it
    /// reads, so a mixed snapshot is a brief intermediate setting, never a
    /// corrupt one; a state load while audio runs is safe, if not sample-exact.
    pub fn set_values(&self, values: &[f32]) -> Result<(), String> {
        if values.len() != self.cells.len() {
            return Err(format!("expected {} values, got {}", self.cells.len(), values.len()));
        }
        for ((cell, spec), v) in self.cells.iter().zip(self.specs).zip(values) {
            cell.store((spec.clamp(*v as f64) as f32).to_bits(), Ordering::Relaxed);
        }
        Ok(())
    }

    /// Every parameter back to its default.
    pub fn reset(&self) {
        for (cell, spec) in self.cells.iter().zip(self.specs) {
            cell.store((spec.default as f32).to_bits(), Ordering::Relaxed);
        }
    }
}

/// The four-byte marker at the start of a built-in's state chunk.
pub const STATE_MAGIC: [u8; 4] = *b"CFB2";

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv(mut h: u64, bytes: impl IntoIterator<Item = u8>) -> u64 {
    for b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// A small stable hash of an effect's registry name, so a state chunk is only
/// loaded into the effect it came from.
pub fn name_hash(name: &str) -> u64 {
    fnv(FNV_OFFSET, name.bytes())
}

/// A small stable hash of a parameter table: ids, names, ranges, defaults and
/// choices. A state chunk carries it, so values saved before a spec change
/// cannot be mapped onto the new parameters by position.
fn layout_hash(specs: &[ParamSpec]) -> u64 {
    let mut h = FNV_OFFSET;
    for s in specs {
        h = fnv(h, s.id.to_le_bytes());
        h = fnv(h, s.name.bytes());
        h = fnv(h, s.min.to_bits().to_le_bytes());
        h = fnv(h, s.max.to_bits().to_le_bytes());
        h = fnv(h, s.default.to_bits().to_le_bytes());
        h = fnv(h, [u8::from(s.stepped)]);
        for label in s.labels {
            h = fnv(h, label.bytes());
            h = fnv(h, [0]);
        }
    }
    h
}

/// One built-in effect's control-side handle: its description, its values and
/// its latency. The audio side shares the values through [`ParamValues`].
pub struct Instance {
    name: &'static str,
    display: &'static str,
    vendor: &'static str,
    latency: u32,
    values: std::sync::Arc<ParamValues>,
}

impl Instance {
    pub(crate) fn new(
        name: &'static str,
        display: &'static str,
        vendor: &'static str,
        latency: u32,
        values: std::sync::Arc<ParamValues>,
    ) -> Self {
        Instance { name, display, vendor, latency, values }
    }

    /// Its registry name (what [`crate::create`] takes).
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// How the control API describes it: no file, an id in Confluence's own
    /// namespace (path is empty: there is nothing on disk to load).
    pub fn info(&self) -> PluginInfo {
        PluginInfo {
            path: String::new(),
            id: format!("confluence.{}", self.name),
            name: self.display.to_string(),
            vendor: self.vendor.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    /// Samples of delay it reports (compensated by the engine like a plugin's).
    pub fn latency(&self) -> u32 {
        self.latency
    }

    pub fn params(&self) -> Vec<ParamState> {
        self.values.states()
    }

    pub fn set_param(&mut self, id: u32, value: f64) -> Result<(), String> {
        self.values.set(id, value)
    }

    /// The whole state: its effect's identity, its parameter layout and every
    /// value.
    pub fn save_state(&mut self) -> Vec<u8> {
        let values = self.values.values();
        let mut out = Vec::with_capacity(4 + 8 + 8 + 2 + values.len() * 4);
        out.extend_from_slice(&STATE_MAGIC);
        out.extend_from_slice(&name_hash(self.name).to_le_bytes());
        out.extend_from_slice(&layout_hash(self.values.specs()).to_le_bytes());
        out.extend_from_slice(&(values.len() as u16).to_le_bytes());
        for v in values {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    /// Restores a state saved by [`save_state`](Self::save_state). A chunk of
    /// another effect, of another parameter layout (a future spec change), or
    /// a damaged one, is refused whole.
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        const HEAD: usize = 4 + 8 + 8 + 2;
        let Some(head) = state.get(..HEAD) else {
            return Err("the state is too short".into());
        };
        if head[..4] != STATE_MAGIC {
            return Err("not a built-in effect's state".into());
        }
        let mut h = [0u8; 8];
        h.copy_from_slice(&head[4..12]);
        if u64::from_le_bytes(h) != name_hash(self.name) {
            return Err(format!("the state is for another effect, not {}", self.display));
        }
        h.copy_from_slice(&head[12..20]);
        if u64::from_le_bytes(h) != layout_hash(self.values.specs()) {
            return Err("the state was saved for a different parameter layout".into());
        }
        let mut n = [0u8; 2];
        n.copy_from_slice(&head[20..22]);
        let count = u16::from_le_bytes(n) as usize;
        if count != self.values.specs().len() || state.len() != HEAD + count * 4 {
            return Err("the state does not match this effect's parameters".into());
        }
        let mut values = Vec::with_capacity(count);
        for chunk in state[HEAD..].chunks_exact(4) {
            let mut b = [0u8; 4];
            b.copy_from_slice(chunk);
            values.push(f32::from_le_bytes(b));
        }
        self.values.set_values(&values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPECS: &[ParamSpec] = &[
        ParamSpec::new(0, "Gain", -60.0, 12.0, 0.0).unit("dB"),
        ParamSpec::stepped(1, "Mode", 0.0, 2.0, 0.0).labels(&["One", "Two", "Three"]),
        ParamSpec::new(2, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ];

    #[test]
    fn values_clamp_round_and_text() {
        let v = ParamValues::new(SPECS);
        assert_eq!(v.get(0), 0.0);
        v.set(0, 99.0).unwrap();
        assert_eq!(v.get(0), 12.0, "clamped");
        assert_eq!(SPECS[0].text(12.0), "+12.0 dB");
        v.set(1, 1.6).unwrap();
        assert_eq!((v.get(1), SPECS[1].text(v.get(1))), (2.0, "Three".to_string()), "stepped: rounded");
        v.set(2, -5.0).unwrap();
        assert_eq!((v.get(2), SPECS[2].text(v.get(2))), (0.0, "0%".to_string()));
        assert!(v.set(9, 1.0).is_err(), "no such parameter");
        assert_eq!(SPECS[0].clamp(f64::NAN), 0.0, "a NaN becomes the default");
    }

    #[test]
    fn a_state_chunk_round_trips_into_a_fresh_instance() {
        let a = std::sync::Arc::new(ParamValues::new(SPECS));
        a.set(0, -6.0).unwrap();
        a.set(1, 2.0).unwrap();
        a.set(2, 40.0).unwrap();
        let mut one = Instance::new("test", "Test", "Confluence", 128, a);
        let state = one.save_state();
        let b = std::sync::Arc::new(ParamValues::new(SPECS));
        let mut two = Instance::new("test", "Test", "Confluence", 128, b.clone());
        two.load_state(&state).unwrap();
        assert_eq!((b.get(0), b.get(1), b.get(2)), (-6.0, 2.0, 40.0));
        assert_eq!(two.params(), one.params());
    }

    #[test]
    fn a_state_of_another_effect_or_a_damaged_one_is_refused() {
        let values = std::sync::Arc::new(ParamValues::new(SPECS));
        let mut other = Instance::new("other", "Other", "Confluence", 0, values.clone());
        let mut mine = Instance::new("test", "Test", "Confluence", 0, values);
        let foreign = other.save_state();
        assert!(mine.load_state(&foreign).is_err());
        let mut damaged = mine.save_state();
        damaged.truncate(damaged.len() - 1);
        assert!(mine.load_state(&damaged).is_err());
        assert!(mine.load_state(b"junk").is_err());
        let mut short = mine.save_state();
        short[0] = b'X';
        assert!(mine.load_state(&short).is_err());
    }

    #[test]
    fn a_state_from_a_different_parameter_layout_is_refused() {
        // Same effect name and the same number of parameters, but a range
        // changed: the old values must not be mapped onto it by position.
        const OTHER: &[ParamSpec] = &[
            ParamSpec::new(0, "Gain", -24.0, 24.0, 0.0).unit("dB"),
            ParamSpec::stepped(1, "Mode", 0.0, 2.0, 0.0).labels(&["One", "Two", "Three"]),
            ParamSpec::new(2, "Mix", 0.0, 100.0, 100.0).unit("%"),
        ];
        let a = std::sync::Arc::new(ParamValues::new(SPECS));
        a.set(0, -6.0).unwrap();
        let mut one = Instance::new("test", "Test", "Confluence", 0, a);
        let state = one.save_state();
        let b = std::sync::Arc::new(ParamValues::new(OTHER));
        let mut two = Instance::new("test", "Test", "Confluence", 0, b);
        let err = two.load_state(&state).unwrap_err();
        assert!(err.contains("layout"), "{err}");
    }

    #[test]
    fn set_values_checks_the_count_clamps_and_resets() {
        let v = ParamValues::new(SPECS);
        assert!(v.set_values(&[1.0, 2.0]).is_err(), "short");
        assert!(v.set_values(&[1.0, 2.0, 3.0, 4.0]).is_err(), "long");
        v.set_values(&[99.0, 1.6, -5.0]).unwrap();
        assert_eq!((v.get(0), v.get(1), v.get(2)), (12.0, 2.0, 0.0), "each clamped to its spec");
        v.reset();
        assert_eq!(v.values(), vec![0.0, 0.0, 100.0]);
    }

    #[test]
    fn the_info_names_confluence_not_a_file() {
        let values = std::sync::Arc::new(ParamValues::new(SPECS));
        let i = Instance::new("prism-shifter", "Prism Shifter", "Confluence", 2048, values).info();
        assert_eq!(i.name, "Prism Shifter");
        assert_eq!(i.vendor, "Confluence");
        assert_eq!(i.id, "confluence.prism-shifter");
        assert!(i.path.is_empty(), "nothing on disk");
    }
}
