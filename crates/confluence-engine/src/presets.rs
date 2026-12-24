//! Presets: the settings of one effect, or of a whole chain, under a name.
//! The user's are small JSON files in a `presets` folder next to the journal,
//! one each, so they can be read, copied and shared; the factory's are in
//! [`factory`] and read-only.
//!
//! A built-in effect's preset is its parameter values by id. A plugin's is its
//! own state chunk (in hex) as well, and only the plugin can read that.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use confluence_api::{
    BusControls, ChainPresetInfo, EffectPresetInfo, Macro, Modulator, PluginInfo, MAX_CHAIN, MAX_PRESET_NAME,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::EffectSetup;

mod factory;

/// The folder's name, next to the journal.
pub const DIR: &str = "presets";

const FORMAT: u32 = 1;

/// Larger files are not presets.
const MAX_FILE_BYTES: u64 = 64 << 20;

/// One effect in a preset file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedEffect {
    /// A built-in's name, or a plugin's id.
    effect: String,
    /// The name a person reads.
    title: String,
    /// A plugin's file; a built-in has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    bypassed: bool,
    /// Parameter values by id.
    #[serde(default)]
    values: BTreeMap<u32, f64>,
    /// A plugin's state chunk, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct EffectFile {
    format: u32,
    name: String,
    effect: SavedEffect,
}

#[derive(Debug, Serialize, Deserialize)]
struct ChainFile {
    format: u32,
    name: String,
    effects: Vec<SavedEffect>,
    /// The bus's macros and modulators. A file from before they existed has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    controls: Option<SavedControls>,
}

/// The macros and modulators that are set, by index. The key in a link is the
/// place of its effect in the file, counted from 0.
#[derive(Debug, Default, Serialize, Deserialize)]
struct SavedControls {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    macros: BTreeMap<usize, Macro>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    modulators: BTreeMap<usize, Modulator>,
}

impl SavedControls {
    fn new(c: &BusControls) -> SavedControls {
        let macros = c.macros.iter().cloned().enumerate().filter(|(_, m)| *m != Macro::default());
        let modulators = c.modulators.iter().cloned().enumerate().filter_map(|(i, m)| Some((i, m?)));
        SavedControls { macros: macros.collect(), modulators: modulators.collect() }
    }

    fn controls(self) -> Result<BusControls, String> {
        let mut c = BusControls::new(0);
        for (i, m) in self.macros {
            m.check()?;
            *c.macros.get_mut(i).ok_or_else(|| format!("there is no macro {i}"))? = m;
        }
        for (i, m) in self.modulators {
            m.check()?;
            *c.modulators.get_mut(i).ok_or_else(|| format!("there is no modulator {i}"))? = Some(m);
        }
        Ok(c)
    }
}

impl SavedEffect {
    fn new(s: &EffectSetup) -> SavedEffect {
        SavedEffect {
            effect: s.effect_type().to_string(),
            title: s.info.name.clone(),
            path: s.builtin.is_none().then(|| s.info.path.clone()),
            bypassed: s.bypassed,
            // JSON has no NaN or infinity; a parameter has no use for them.
            values: s.values.iter().copied().filter(|(_, v)| v.is_finite()).collect(),
            // A built-in's state is its values, and is refused by a version
            // with other parameters: the values are what lasts.
            state: s.state.as_ref().filter(|_| s.builtin.is_none()).map(|b| to_hex(b)),
        }
    }

    fn setup(&self) -> Result<EffectSetup, String> {
        let Some(path) = &self.path else {
            let info = confluence_builtin::effect(&self.effect)
                .ok_or_else(|| format!("no built-in effect named {}", self.effect))?;
            // A parameter the preset does not mention (it is newer) is at its default.
            let value = |id, default| self.values.get(&id).copied().unwrap_or(default);
            let settable = info.params.iter().filter(|p| !p.read_only);
            return Ok(EffectSetup {
                info: info.info(),
                builtin: Some(self.effect.clone()),
                bypassed: self.bypassed,
                state: None,
                values: settable.map(|p| (p.id, value(p.id, p.default))).collect(),
            });
        };
        Ok(EffectSetup {
            info: PluginInfo {
                path: path.clone(),
                id: self.effect.clone(),
                name: self.title.clone(),
                vendor: String::new(),
                version: String::new(),
            },
            builtin: None,
            bypassed: self.bypassed,
            state: self.state.as_deref().map(from_hex).transpose()?,
            values: self.values.iter().map(|(k, v)| (*k, *v)).collect(),
        })
    }
}

/// The presets of this engine.
#[derive(Clone, Debug)]
pub struct Presets {
    dir: PathBuf,
}

impl Presets {
    /// Presets kept in `dir`, which is made when the first one is saved.
    pub fn new(dir: PathBuf) -> Presets {
        Presets { dir }
    }

    fn effect_files(&self) -> Vec<(PathBuf, EffectFile)> {
        read_all(&self.dir.join("effects"), |f: &EffectFile| (f.format, &f.name))
    }

    fn chain_files(&self) -> Vec<(PathBuf, ChainFile)> {
        read_all(&self.dir.join("chains"), |f: &ChainFile| (f.format, &f.name))
    }

    /// The presets of one type of effect, or all: by effect, the factory's
    /// first, then by name.
    pub fn effects(&self, effect: Option<&str>) -> Vec<EffectPresetInfo> {
        let factory = factory::EFFECTS.iter().map(|p| EffectPresetInfo {
            effect: p.effect.into(),
            name: p.name.into(),
            factory: true,
        });
        let own = self.effect_files().into_iter().map(|(_, f)| EffectPresetInfo {
            effect: f.effect.effect,
            name: f.name,
            factory: false,
        });
        let mut out: Vec<_> = factory.chain(own).filter(|p| effect.is_none_or(|e| e == p.effect)).collect();
        out.sort_by_cached_key(|p| (p.effect.clone(), !p.factory, fold(&p.name)));
        out
    }

    pub fn effect(&self, effect: &str, name: &str) -> Result<EffectSetup, String> {
        if let Some(p) = factory::EFFECTS.iter().find(|p| p.effect == effect && same(p.name, name)) {
            return p.saved().setup();
        }
        let file = self.effect_files().into_iter().find(|(_, f)| f.effect.effect == effect && same(&f.name, name));
        file.ok_or_else(|| no_preset(name))?.1.effect.setup()
    }

    pub fn save_effect(&self, name: &str, setup: &EffectSetup) -> Result<(), String> {
        let name = check_name(name)?;
        let mut effect = SavedEffect::new(setup);
        effect.bypassed = false; // the chain's business, not the effect's
        if factory::EFFECTS.iter().any(|p| p.effect == effect.effect && same(p.name, &name)) {
            return Err(format!("{name} is a factory preset: choose another name"));
        }
        let files = self.effect_files();
        let old = files.into_iter().find(|(_, f)| f.effect.effect == effect.effect && same(&f.name, &name));
        let path = old.map_or_else(
            || self.dir.join("effects").join(file_name(&format!("{} {name}", effect.title), &effect.effect)),
            |(p, _)| p,
        );
        write(&path, &EffectFile { format: FORMAT, name, effect })
    }

    pub fn delete_effect(&self, effect: &str, name: &str) -> Result<(), String> {
        if factory::EFFECTS.iter().any(|p| p.effect == effect && same(p.name, name)) {
            return Err(format!("{name} is a factory preset"));
        }
        let files = self.effect_files();
        delete(files.into_iter().filter(|(_, f)| f.effect.effect == effect && same(&f.name, name)), name)
    }

    /// Chain presets, the factory's first, then by name.
    pub fn chains(&self) -> Vec<ChainPresetInfo> {
        let factory = factory::CHAINS.iter().map(|c| ChainPresetInfo {
            name: c.name.into(),
            factory: true,
            effects: c.saved().into_iter().map(|e| e.title).collect(),
        });
        let own = self.chain_files().into_iter().map(|(_, f)| ChainPresetInfo {
            name: f.name,
            factory: false,
            effects: f.effects.into_iter().map(|e| e.title).collect(),
        });
        let mut out: Vec<_> = factory.chain(own).collect();
        out.sort_by_cached_key(|p| (!p.factory, fold(&p.name)));
        out
    }

    /// The plugin files the user's presets load, with each preset's name.
    pub fn plugin_files(&self) -> Vec<(String, String)> {
        let effects = self.effect_files().into_iter().map(|(_, f)| (f.name, vec![f.effect]));
        let chains = self.chain_files().into_iter().map(|(_, f)| (f.name, f.effects));
        let each = effects
            .chain(chains)
            .flat_map(|(name, effects)| effects.into_iter().filter_map(move |e| Some((e.path?, name.clone()))));
        each.collect()
    }

    /// A chain's effects, in order, and the macros and modulators that go with
    /// them (`None`: it says nothing about those), linked to effects by their
    /// places in the chain.
    pub fn chain(&self, name: &str) -> Result<(Vec<EffectSetup>, Option<BusControls>), String> {
        let (effects, controls) = match factory::CHAINS.iter().find(|c| same(c.name, name)) {
            Some(c) => (c.saved(), None),
            None => {
                let file = self.chain_files().into_iter().find(|(_, f)| same(&f.name, name));
                let file = file.ok_or_else(|| no_preset(name))?.1;
                (file.effects, file.controls.map(SavedControls::controls).transpose()?)
            }
        };
        if effects.len() > MAX_CHAIN {
            return Err(format!("{name} has more than {MAX_CHAIN} effects"));
        }
        Ok((effects.iter().map(SavedEffect::setup).collect::<Result<_, _>>()?, controls))
    }

    pub fn save_chain(&self, name: &str, setups: &[EffectSetup], controls: &BusControls) -> Result<(), String> {
        let name = check_name(name)?;
        if setups.is_empty() {
            return Err("this bus has no effects to save".into());
        }
        if factory::CHAINS.iter().any(|c| same(c.name, &name)) {
            return Err(format!("{name} is a factory preset: choose another name"));
        }
        let old = self.chain_files().into_iter().find(|(_, f)| same(&f.name, &name));
        let path = old.map_or_else(|| self.dir.join("chains").join(file_name(&name, "")), |(p, _)| p);
        let effects = setups.iter().map(SavedEffect::new).collect();
        write(&path, &ChainFile { format: FORMAT, name, effects, controls: Some(SavedControls::new(controls)) })
    }

    pub fn delete_chain(&self, name: &str) -> Result<(), String> {
        if factory::CHAINS.iter().any(|c| same(c.name, name)) {
            return Err(format!("{name} is a factory preset"));
        }
        delete(self.chain_files().into_iter().filter(|(_, f)| same(&f.name, name)), name)
    }
}

fn no_preset(name: &str) -> String {
    format!("no preset named {name}")
}

fn fold(name: &str) -> String {
    name.trim().to_lowercase()
}

fn same(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

fn check_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a preset needs a name".into());
    }
    if name.chars().count() > MAX_PRESET_NAME {
        return Err(format!("a preset's name is at most {MAX_PRESET_NAME} characters"));
    }
    if name.chars().any(char::is_control) {
        return Err("a preset's name cannot have control characters".into());
    }
    Ok(name.to_string())
}

/// A file name for `title`, safe whatever it holds: its letters and digits,
/// then a hash of all of it (and of `kind`), so different names never share a
/// file and none is one Windows keeps for itself.
fn file_name(title: &str, kind: &str) -> String {
    let title = fold(title);
    let mut slug = String::new();
    for c in title.chars().take(MAX_PRESET_NAME) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // FNV-1a: stable across builds, unlike the standard library's hasher.
    let hash = title
        .bytes()
        .chain([0])
        .chain(kind.bytes())
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let sep = if slug.is_empty() || slug.ends_with('-') { "" } else { "-" };
    format!("{slug}{sep}{hash:016x}.json")
}

/// Every preset file in `dir` that can be read; others are not presets (or
/// come from a newer version) and are left alone.
fn read_all<T: DeserializeOwned>(dir: &Path, about: impl Fn(&T) -> (u32, &String)) -> Vec<(PathBuf, T)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for path in entries.flatten().map(|e| e.path()) {
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        if std::fs::metadata(&path).map_or(true, |m| !m.is_file() || m.len() > MAX_FILE_BYTES) {
            continue;
        }
        let Ok(text) = std::fs::read(&path) else { continue };
        let Ok(file) = serde_json::from_slice::<T>(&text) else { continue };
        let (format, name) = about(&file);
        if format == FORMAT && check_name(name).is_ok() {
            out.push((path, file));
        }
    }
    // The same order every time, whatever the file system's.
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Written whole or not at all.
fn write<T: Serialize>(path: &Path, file: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    let dir = path.parent().unwrap_or(Path::new("."));
    let done = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, path));
    done.map_err(|e| format!("the preset could not be saved: {e}"))
}

fn delete<T>(files: impl Iterator<Item = (PathBuf, T)>, name: &str) -> Result<(), String> {
    let mut any = false;
    for (path, _) in files {
        std::fs::remove_file(&path).map_err(|e| format!("the preset could not be deleted: {e}"))?;
        any = true;
    }
    any.then_some(()).ok_or_else(|| no_preset(name))
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn from_hex(text: &str) -> Result<Vec<u8>, String> {
    let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let pairs = text.as_bytes().chunks(2);
    pairs
        .map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?))
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(|| "the preset's state is damaged".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(name: &str, values: &[(u32, f64)]) -> EffectSetup {
        let info = confluence_builtin::effect(name).unwrap().info();
        EffectSetup { info, builtin: Some(name.into()), bypassed: false, state: Some(vec![9]), values: values.to_vec() }
    }

    fn plugin() -> EffectSetup {
        let info = PluginInfo {
            path: "C:/x/Verb.clap".into(),
            id: "com.example.verb".into(),
            name: "Verb".into(),
            vendor: String::new(),
            version: String::new(),
        };
        EffectSetup { info, builtin: None, bypassed: true, state: Some(vec![0, 127, 255]), values: vec![(7, 0.25)] }
    }

    fn presets() -> (tempfile::TempDir, Presets) {
        let dir = tempfile::tempdir().unwrap();
        let p = Presets::new(dir.path().join(DIR));
        (dir, p)
    }

    #[test]
    fn an_effect_preset_comes_back_by_value_and_is_replaced_and_deleted() {
        let (_dir, p) = presets();
        p.save_effect(" My Voice ", &builtin("limiter", &[(0, 6.0)])).unwrap();
        let got = p.effect("limiter", "my voice").unwrap();
        assert_eq!(got.state, None, "a built-in's values are enough");
        assert_eq!(got.values, [(0, 6.0), (1, -1.0), (2, 100.0)], "what is not in the file is at its default");
        p.save_effect("MY VOICE", &builtin("limiter", &[(0, 9.0)])).unwrap();
        assert_eq!(p.effect("limiter", "My Voice").unwrap().values[0], (0, 9.0), "one name, whatever its case");
        let own: Vec<_> = p.effects(Some("limiter")).into_iter().filter(|i| !i.factory).collect();
        assert_eq!(own.len(), 1);
        assert!(p.effect("drive", "My Voice").is_err(), "presets belong to one type of effect");
        p.delete_effect("limiter", "My Voice").unwrap();
        assert_eq!(p.effect("limiter", "My Voice").unwrap_err(), "no preset named My Voice");
        assert!(p.delete_effect("limiter", "My Voice").is_err());
    }

    #[test]
    fn a_plugins_preset_keeps_its_state_chunk() {
        let (_dir, p) = presets();
        p.save_effect("Hall", &plugin()).unwrap();
        let got = p.effect("com.example.verb", "Hall").unwrap();
        assert_eq!((got.state, got.values), (Some(vec![0, 127, 255]), vec![(7, 0.25)]));
        assert!(!got.bypassed, "an effect's preset does not carry its bypass");
    }

    #[test]
    fn a_chain_preset_keeps_order_settings_and_bypass() {
        let (_dir, p) = presets();
        let chain = [builtin("limiter", &[(0, 3.0)]), plugin()];
        p.save_chain("Both", &chain, &BusControls::new(0)).unwrap();
        let (got, _) = p.chain("both").unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].values[0], (0, 3.0));
        assert_eq!(got[1], plugin());
        let listed = p.chains().into_iter().find(|c| !c.factory).unwrap();
        assert_eq!(listed.effects, ["Limiter", "Verb"]);
        p.delete_chain("Both").unwrap();
        assert!(p.chain("Both").is_err());
        assert!(p.save_chain("Nothing", &[], &BusControls::new(0)).is_err());
    }

    #[test]
    fn a_chain_preset_carries_macros_and_modulators_and_an_older_one_loads_without() {
        use confluence_api::{LfoShape, MacroLink, ModLink, ModSource};
        let (dir, p) = presets();
        let mut c = BusControls::new(0);
        let link = MacroLink { key: 0, param: 0, from: 0.2, to: 0.7 };
        c.macros[3] = Macro { name: Some("Push".into()), value: 0.5, links: vec![link] };
        let source = ModSource::Lfo { shape: LfoShape::Saw, rate_hz: 1.5, phase: 0.25 };
        c.modulators[1] = Some(Modulator { on: true, source, links: vec![ModLink { key: 0, param: 0, depth: -0.1 }] });
        let chain = [builtin("limiter", &[(0, 3.0)])];
        p.save_chain("Mine", &chain, &c).unwrap();
        assert_eq!(p.chain("Mine").unwrap().1, Some(c));

        let folder = dir.path().join(DIR).join("chains");
        let path = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
        let mut file: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut write = |change: &dyn Fn(&mut serde_json::Value)| {
            change(&mut file);
            std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        };
        write(&|f| f["controls"]["macros"]["3"]["value"] = 9.0.into());
        assert!(p.chain("Mine").is_err(), "a value out of range");
        write(&|f| {
            f.as_object_mut().unwrap().remove("controls");
        });
        let (effects, controls) = p.chain("Mine").unwrap();
        assert_eq!((effects.len(), controls), (1, None), "a file from before macros");
        assert_eq!(p.chain(factory::CHAINS[0].name).unwrap().1, None);
    }

    #[test]
    fn any_name_makes_a_safe_file_name() {
        let names = ["CON", "../../evil", "a/b\\c:d*?", "éàü", "...", "nul.txt", "x"];
        for n in names.map(String::from).into_iter().chain(["w".repeat(64)]) {
            let f = file_name(&n, "");
            assert!(f.len() < 100, "{f}");
            assert!(f.trim_end_matches(".json").chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{f}");
        }
        assert_ne!(file_name("a b", ""), file_name("a-b", ""), "names that read alike still get their own files");
        let (dir, p) = presets();
        p.save_chain("../../evil", &[plugin()], &BusControls::new(0)).unwrap();
        assert!(p.chain("../../evil").is_ok());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing outside the folder");
        assert!(p.save_chain(" ", &[plugin()], &BusControls::new(0)).is_err());
        assert!(p.save_chain(&"w".repeat(65), &[plugin()], &BusControls::new(0)).is_err());
        assert!(p.save_chain("a\nb", &[plugin()], &BusControls::new(0)).is_err());
    }

    #[test]
    fn a_damaged_file_is_left_out_and_left_alone() {
        let (dir, p) = presets();
        p.save_chain("Good", &[plugin()], &BusControls::new(0)).unwrap();
        let bad = dir.path().join(DIR).join("chains").join("bad.json");
        std::fs::write(&bad, "{ nonsense").unwrap();
        assert_eq!(p.chains().iter().filter(|c| !c.factory).count(), 1);
        assert!(bad.exists());
        assert!(from_hex("0g").is_err() && from_hex("012").is_err());
    }

    #[test]
    fn factory_presets_fit_their_effects_and_cannot_be_changed() {
        let (_dir, p) = presets();
        let check = |effect: &str, values: &[(u32, f64)]| {
            let info = confluence_builtin::effect(effect).unwrap();
            for &(id, v) in values {
                let spec = info.params.iter().find(|s| s.id == id && !s.read_only);
                let spec = spec.unwrap_or_else(|| panic!("{effect} has no settable parameter {id}"));
                assert!((spec.min..=spec.max).contains(&v), "{effect} {}: {v}", spec.name);
                assert!(!spec.stepped || v.fract() == 0.0, "{effect} {}: {v}", spec.name);
            }
        };
        for f in factory::EFFECTS {
            check(f.effect, f.values);
            assert!(p.effect(f.effect, f.name).is_ok());
            assert!(p.save_effect(f.name, &builtin(f.effect, &[])).unwrap_err().contains("factory"));
            assert!(p.delete_effect(f.effect, f.name).unwrap_err().contains("factory"));
        }
        for c in factory::CHAINS {
            assert!((1..=MAX_CHAIN).contains(&c.effects.len()));
            c.effects.iter().for_each(|(effect, values)| check(effect, values));
            assert_eq!(p.chain(c.name).unwrap().0.len(), c.effects.len());
            assert!(p.save_chain(c.name, &[plugin()], &BusControls::new(0)).unwrap_err().contains("factory"));
            assert!(p.delete_chain(c.name).unwrap_err().contains("factory"));
        }
        let mut names: Vec<_> = p.effects(None).into_iter().map(|i| (i.effect, i.name)).collect();
        let all = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all, "every name once per effect");
        for effect in
            ["equalizer", "compressor", "noise-gate", "limiter", "drive", "chorus", "phaser", "tremolo", "amp"]
        {
            assert!(!p.effects(Some(effect)).is_empty(), "{effect}");
        }
    }
}
