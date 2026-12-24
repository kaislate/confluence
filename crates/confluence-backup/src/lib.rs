//! Backup and restore of a whole Confluence setup.
//!
//! A setup is in the data directory (`%LOCALAPPDATA%\Confluence` by
//! default): `devices.json`, the device bindings and positions, and
//! `journal.bin`, the engine's state as replayed commands - routes, buses,
//! plugins, scenes (with their routes and parameters), scripts, MIDI bindings,
//! colours and labels - and `presets`, the effect and chain presets saved by
//! name. A bundle holds them in one versioned JSON file, so a person can look
//! inside it; the journal is binary and therefore base64.
//!
//! Restoring validates the whole bundle before touching anything, previews the
//! difference with [`restore`]'s dry run, and replaces the files through a
//! staging directory, keeping the old ones as `.previous`. It refuses while an
//! engine holds the journal (it would write over the restore on exit) and
//! refuses a bundle from a newer format.
//!
//! This needs no Control API commands: a backup only reads the files (safe
//! while the engine runs), and a restore is deliberately refused while one is
//! up, because the engine saves its own state over the files on exit. The
//! engine's journal lock is the check, so it need not cooperate.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use confluence_api::{read_envelope_since, Command, DeviceKind, FrameError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The bundle format this build writes and reads. A bundle from a newer one is
/// refused instead of being half understood.
pub const BUNDLE_FORMAT: u32 = 1;

/// The newest `devices.json` layout this build knows (see
/// `crates/confluence-engine/src/devices.rs`, `Saved`/`SavedV2`).
pub const DEVICES_FORMAT: u64 = 2;

/// The files a bundle holds.
pub const DEVICES_FILE: &str = "devices.json";
pub const JOURNAL_FILE: &str = "journal.bin";

/// The folder of saved presets, and the folders in it (see
/// `crates/confluence-engine/src/presets.rs`).
pub const PRESETS_DIR: &str = "presets";
const PRESET_KINDS: [&str; 2] = ["effects", "chains"];

/// Preset files by path within [`PRESETS_DIR`]: `effects/warm-1a2b.json`.
pub type PresetFiles = BTreeMap<String, Value>;

/// Where a restore stages the new files before committing them.
const STAGING_DIR: &str = "restore-staging";

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the bundle is corrupt: {0}")]
    Corrupt(String),
    #[error("the bundle was written by a newer Confluence (format {found}; this build reads up to {BUNDLE_FORMAT})")]
    NewerFormat { found: u32 },
    #[error("devices.json was written by a newer Confluence (version {0}; this build reads up to {DEVICES_FORMAT})")]
    NewerDevices(u64),
    #[error("the journal was written by a newer Confluence (protocol version {0})")]
    NewerJournal(u16),
    #[error("the engine is running (it holds {}): stop it before restoring", .0.display())]
    EngineRunning(PathBuf),
}

/// One bundle: its own format version, `devices.json` as it was (absent when
/// the file was), and `journal.bin` base64.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    /// [`BUNDLE_FORMAT`] when written.
    pub format: u32,
    /// The parsed `devices.json` (`None`: there was no file).
    #[serde(default)]
    pub devices: Option<Value>,
    /// `journal.bin`, base64 (it is binary).
    pub journal: String,
    /// Every preset file. `None` in a bundle from before presets were part of
    /// one: restoring it leaves the presets alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presets: Option<PresetFiles>,
}

impl Bundle {
    /// A bundle of `devices` and `journal`, in this build's format.
    pub fn new(devices: Option<Value>, journal: &[u8]) -> Bundle {
        Bundle { format: BUNDLE_FORMAT, devices, journal: base64_encode(journal), presets: None }
    }

    /// Reads a bundle and checks all of it (format, base64, every journal
    /// frame, the devices layout).
    pub fn read(path: &Path) -> Result<Bundle, BackupError> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidData {
                BackupError::Corrupt("not a Confluence bundle (not UTF-8 JSON)".into())
            } else {
                BackupError::Io(e)
            }
        })?;
        Bundle::from_json(&text)
    }

    pub fn from_json(text: &str) -> Result<Bundle, BackupError> {
        let bundle: Bundle = serde_json::from_str(text)?;
        bundle.check()?;
        Ok(bundle)
    }

    /// Refuses a bundle from a newer format, or one whose parts do not read.
    pub fn check(&self) -> Result<(), BackupError> {
        if self.format > BUNDLE_FORMAT {
            return Err(BackupError::NewerFormat { found: self.format });
        }
        if self.format == 0 {
            return Err(BackupError::Corrupt("format version 0".into()));
        }
        let journal = self.journal_bytes()?;
        validate_journal(&journal)?;
        if let Some(devices) = &self.devices {
            let obj = devices.as_object().ok_or_else(|| BackupError::Corrupt("devices is not a JSON object".into()))?;
            if let Some(version) = obj.get("version").and_then(Value::as_u64) {
                if version > DEVICES_FORMAT {
                    return Err(BackupError::NewerDevices(version));
                }
            }
        }
        // These become file names: nothing may name a file anywhere else.
        for (path, preset) in self.presets.iter().flatten() {
            if !preset_path(path) || !preset.is_object() {
                return Err(BackupError::Corrupt(format!("{path:?} is not a preset")));
            }
        }
        Ok(())
    }

    /// The journal's bytes, decoded.
    pub fn journal_bytes(&self) -> Result<Vec<u8>, BackupError> {
        base64_decode(&self.journal).map_err(|e| BackupError::Corrupt(format!("journal is not valid base64: {e}")))
    }
}

/// What a backup wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackupSummary {
    pub devices: usize,
    pub journal_bytes: usize,
    pub presets: usize,
}

/// A setup as the diff compares it: its devices, routes, scene and script
/// names, and the journal's size.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedState {
    pub devices: Vec<DeviceEntry>,
    /// Live routes at the end of the journal.
    pub routes: usize,
    pub scenes: BTreeSet<String>,
    pub scripts: BTreeSet<String>,
    /// The names of the saved presets. `None`: the bundle says nothing of them.
    pub presets: Option<BTreeSet<String>>,
    pub journal_bytes: usize,
    /// What a person should know about how this was read (an unreadable file
    /// counted as empty, the engine running while it was read).
    pub notes: Vec<String>,
}

/// One device in a saved setup, as the diff compares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceEntry {
    /// What it fills: a position ("asio:2"), "master" or "unplaced".
    pub at: String,
    /// The kind's prefix ("asio", "wasapi-out", …).
    pub kind: String,
    pub name: String,
    pub first_input: u32,
    pub inputs: u32,
    pub first_output: u32,
    pub outputs: u32,
}

impl DeviceEntry {
    /// "asio:MOTU Gen 5".
    pub fn device(&self) -> String {
        format!("{}:{}", self.kind, self.name)
    }

    fn channels(&self) -> String {
        format!("in {}+{}  out {}+{}", self.first_input, self.inputs, self.first_output, self.outputs)
    }
}

/// A device that stayed but changed position or channel placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceMove {
    pub before: DeviceEntry,
    pub after: DeviceEntry,
}

/// What a restore would change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub devices_added: Vec<DeviceEntry>,
    pub devices_removed: Vec<DeviceEntry>,
    pub devices_moved: Vec<DeviceMove>,
    pub routes_before: usize,
    pub routes_after: usize,
    pub scenes_before: BTreeSet<String>,
    pub scenes_after: BTreeSet<String>,
    pub scripts_before: BTreeSet<String>,
    pub scripts_after: BTreeSet<String>,
    pub presets_before: BTreeSet<String>,
    pub presets_after: BTreeSet<String>,
    pub journal_before: usize,
    pub journal_after: usize,
    pub notes: Vec<String>,
}

impl Diff {
    /// True when the setup would be the same (notes aside).
    pub fn is_empty(&self) -> bool {
        self.devices_added.is_empty()
            && self.devices_removed.is_empty()
            && self.devices_moved.is_empty()
            && self.routes_before == self.routes_after
            && self.scenes_before == self.scenes_after
            && self.scripts_before == self.scripts_after
            && self.presets_before == self.presets_after
    }

    /// The human diff `restore --dry-run` prints.
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        if self.devices_added.is_empty() && self.devices_removed.is_empty() && self.devices_moved.is_empty() {
            lines.push("devices: unchanged".to_string());
        } else {
            lines.push("devices:".to_string());
            for d in &self.devices_added {
                lines.push(format!("  + {}  at {}  {}", d.device(), d.at, d.channels()));
            }
            for d in &self.devices_removed {
                lines.push(format!("  - {}  at {}  {}", d.device(), d.at, d.channels()));
            }
            for m in &self.devices_moved {
                lines.push(format!(
                    "  ~ {}  {} ({}) -> {} ({})",
                    m.after.device(),
                    m.before.at,
                    m.before.channels(),
                    m.after.at,
                    m.after.channels()
                ));
            }
        }
        lines.push(format!(
            "routes: {} -> {}{}",
            self.routes_before,
            self.routes_after,
            delta_suffix(self.routes_before, self.routes_after)
        ));
        lines.extend(set_lines("scenes", &self.scenes_before, &self.scenes_after));
        lines.extend(set_lines("scripts", &self.scripts_before, &self.scripts_after));
        lines.extend(set_lines("presets", &self.presets_before, &self.presets_after));
        lines.push(format!(
            "journal: {} -> {} bytes{}",
            self.journal_before,
            self.journal_after,
            delta_suffix(self.journal_before, self.journal_after)
        ));
        for note in &self.notes {
            lines.push(format!("note: {note}"));
        }
        lines.join("\n")
    }
}

/// What [`restore`] did.
pub enum RestoreOutcome {
    /// A dry run: the diff, and nothing was written.
    Preview(Diff),
    /// The files were replaced; the old ones are kept as `.previous`.
    Restored(Diff),
}

/// Writes `devices.json`, `journal.bin` and the presets from `data_dir` into
/// `file`.
///
/// Safe while the engine runs: `devices.json` is replaced atomically by the
/// engine and the journal is append-only, so the copy is a valid earlier
/// moment; a torn last frame is cut off.
pub fn backup(data_dir: &Path, file: &Path) -> Result<BackupSummary, BackupError> {
    let devices = match std::fs::read_to_string(data_dir.join(DEVICES_FILE)) {
        Ok(text) => {
            let devices: Value = serde_json::from_str(&text)?;
            // A newer version is still backed up (a newer build can restore it);
            // anything that is not an object would never restore.
            if !devices.is_object() {
                return Err(BackupError::Corrupt(format!("{DEVICES_FILE} is not a JSON object")));
            }
            Some(devices)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let journal = match std::fs::read(data_dir.join(JOURNAL_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let journal = journal_prefix(&journal)?;
    let presets = read_presets(data_dir)?;
    let bundle = Bundle { presets: Some(presets), ..Bundle::new(devices, journal) };
    let text = serde_json::to_string_pretty(&bundle)?;
    write_atomic(file, text.as_bytes())?;
    Ok(BackupSummary {
        devices: device_entries(bundle.devices.as_ref()).map(|d| d.len()).unwrap_or(0),
        journal_bytes: journal.len(),
        presets: bundle.presets.as_ref().map_or(0, |p| p.len()),
    })
}

/// Reads the setup in `data_dir`, tolerating an unreadable file (it is counted
/// as empty and said in `notes`): a restore is often needed over one.
pub fn read_saved(data_dir: &Path) -> Result<SavedState, BackupError> {
    let mut notes = Vec::new();
    if engine_running(data_dir) {
        notes.push("the engine is running: its files may change under this preview".to_string());
    }
    let devices = match std::fs::read_to_string(data_dir.join(DEVICES_FILE)) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => Some(v),
            Err(e) => {
                notes.push(format!("the current {DEVICES_FILE} is not valid ({e}); counted as no devices"));
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let journal = match std::fs::read(data_dir.join(JOURNAL_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let presets = read_presets(data_dir)?;
    Ok(SavedState { presets: Some(preset_names(&presets)), ..state_of(devices.as_ref(), &journal, notes) })
}

/// The setup a checked bundle holds.
pub fn bundle_state(bundle: &Bundle) -> Result<SavedState, BackupError> {
    let journal = bundle.journal_bytes()?;
    let devices = device_entries(bundle.devices.as_ref())?;
    let summary = journal_summary(&journal);
    Ok(SavedState {
        devices,
        routes: summary.routes.len(),
        scenes: summary.scenes,
        scripts: summary.scripts,
        presets: bundle.presets.as_ref().map(preset_names),
        journal_bytes: journal.len(),
        notes: Vec::new(),
    })
}

/// The difference between two saved setups.
pub fn diff(before: &SavedState, after: &SavedState) -> Diff {
    let (devices_added, devices_removed, devices_moved) = diff_devices(&before.devices, &after.devices);
    let mut notes = before.notes.clone();
    notes.extend(after.notes.iter().cloned());
    notes.dedup();
    Diff {
        devices_added,
        devices_removed,
        devices_moved,
        routes_before: before.routes,
        routes_after: after.routes,
        scenes_before: before.scenes.clone(),
        scenes_after: after.scenes.clone(),
        scripts_before: before.scripts.clone(),
        scripts_after: after.scripts.clone(),
        presets_before: before.presets.clone().unwrap_or_default(),
        // What a bundle does not mention stays as it is.
        presets_after: after.presets.clone().or_else(|| before.presets.clone()).unwrap_or_default(),
        journal_before: before.journal_bytes,
        journal_after: after.journal_bytes,
        notes,
    }
}

/// Restores a bundle into `data_dir`, or with `dry_run` only reports what it
/// would change.
///
/// A real restore is refused while the engine holds the journal, and writes
/// the new files in a staging directory first: the old ones become
/// `.previous` only when both are ready, and a failure puts them back.
pub fn restore(data_dir: &Path, file: &Path, dry_run: bool) -> Result<RestoreOutcome, BackupError> {
    let bundle = Bundle::read(file)?;
    let before = read_saved(data_dir)?;
    let after = bundle_state(&bundle)?;
    let d = diff(&before, &after);
    if dry_run {
        return Ok(RestoreOutcome::Preview(d));
    }
    if engine_running(data_dir) {
        return Err(BackupError::EngineRunning(data_dir.join(JOURNAL_FILE)));
    }
    let journal = bundle.journal_bytes()?;
    let devices = bundle.devices.as_ref().map(serde_json::to_string_pretty).transpose()?;
    write_restore(data_dir, devices.as_deref(), &journal, bundle.presets.as_ref())?;
    Ok(RestoreOutcome::Restored(d))
}

/// A path a preset may have in a bundle: one of the two folders, then a plain
/// file name.
fn preset_path(path: &str) -> bool {
    let Some((kind, name)) = path.split_once('/') else { return false };
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    PRESET_KINDS.contains(&kind)
        && name.strip_suffix(".json").is_some_and(|stem| !stem.is_empty() && stem.chars().all(plain))
}

/// The preset files in `data_dir`. One that is not JSON, or has a name the
/// engine would not give it, is not a preset: the engine ignores it as well.
fn read_presets(data_dir: &Path) -> Result<PresetFiles, BackupError> {
    let mut out = PresetFiles::new();
    for kind in PRESET_KINDS {
        let entries = match std::fs::read_dir(data_dir.join(PRESETS_DIR).join(kind)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let path = format!("{kind}/{}", entry.file_name().to_string_lossy());
            if !preset_path(&path) || !entry.file_type()?.is_file() {
                continue;
            }
            match serde_json::from_slice::<Value>(&std::fs::read(entry.path())?) {
                Ok(v) if v.is_object() => out.insert(path, v),
                _ => continue,
            };
        }
    }
    Ok(out)
}

/// What to call each preset in a diff: "Warm (effect)".
fn preset_names(presets: &PresetFiles) -> BTreeSet<String> {
    let name = |(path, v): (&String, &Value)| {
        let kind = if path.starts_with("chains/") { "chain" } else { "effect" };
        format!("{} ({kind})", v.get("name").and_then(Value::as_str).unwrap_or(path))
    };
    presets.iter().map(name).collect()
}

fn state_of(devices: Option<&Value>, journal: &[u8], mut notes: Vec<String>) -> SavedState {
    let devices = match device_entries(devices) {
        Ok(devices) => devices,
        Err(e) => {
            notes.push(format!("the current {DEVICES_FILE} cannot be read ({e}); counted as no devices"));
            Vec::new()
        }
    };
    let summary = journal_summary(journal);
    SavedState {
        devices,
        routes: summary.routes.len(),
        scenes: summary.scenes,
        scripts: summary.scripts,
        presets: None,
        journal_bytes: journal.len(),
        notes,
    }
}

fn diff_devices(
    before: &[DeviceEntry],
    after: &[DeviceEntry],
) -> (Vec<DeviceEntry>, Vec<DeviceEntry>, Vec<DeviceMove>) {
    let mut old: Vec<Option<&DeviceEntry>> = before.iter().map(Some).collect();
    let mut added = Vec::new();
    let mut moved = Vec::new();
    for new in after {
        let found = old.iter().position(|o| o.is_some_and(|o| o.kind == new.kind && o.name == new.name));
        match found.and_then(|i| old.get_mut(i)).and_then(Option::take) {
            Some(was) if *was != *new => moved.push(DeviceMove { before: was.clone(), after: new.clone() }),
            Some(_) => {}
            None => added.push(new.clone()),
        }
    }
    let removed = old.into_iter().flatten().cloned().collect();
    (added, removed, moved)
}

fn set_lines(label: &str, before: &BTreeSet<String>, after: &BTreeSet<String>) -> Vec<String> {
    let list = |s: &BTreeSet<String>| {
        if s.is_empty() {
            "none".to_string()
        } else {
            s.iter().cloned().collect::<Vec<_>>().join(", ")
        }
    };
    let mut lines = vec![if before == after {
        format!("{label}: {} (unchanged)", list(after))
    } else {
        format!("{label}: {} -> {}", list(before), list(after))
    }];
    lines.extend(after.difference(before).map(|a| format!("  + {a}")));
    lines.extend(before.difference(after).map(|r| format!("  - {r}")));
    lines
}

fn delta_suffix(before: usize, after: usize) -> String {
    match after.cmp(&before) {
        std::cmp::Ordering::Equal => String::new(),
        std::cmp::Ordering::Greater => format!(" (+{})", after - before),
        std::cmp::Ordering::Less => format!(" (-{})", before - after),
    }
}

/// The devices of a saved `devices.json` (version 2 by position, or the older
/// flat list), each with where it is.
pub fn device_entries(devices: Option<&Value>) -> Result<Vec<DeviceEntry>, BackupError> {
    let Some(devices) = devices else { return Ok(Vec::new()) };
    let obj = devices.as_object().ok_or_else(|| BackupError::Corrupt("devices is not a JSON object".into()))?;
    let version = obj.get("version").and_then(Value::as_u64);
    if let Some(version) = version.filter(|v| *v > DEVICES_FORMAT) {
        return Err(BackupError::NewerDevices(version));
    }
    let mut out = Vec::new();
    let mut push = |at: String, binding: &Value| -> Result<(), BackupError> {
        if !binding.is_null() {
            out.push(entry(at, binding)?);
        }
        Ok(())
    };
    if version == Some(2) {
        let master_at = obj
            .get("master")
            .and_then(Value::as_str)
            .map_or_else(|| "master".to_string(), |pos| format!("master ({pos})"));
        if let Some(master) = obj.get("master_binding") {
            push(master_at, master)?;
        }
        for p in obj.get("positions").and_then(Value::as_array).into_iter().flatten() {
            let at = p.get("pos").map(pos_label).unwrap_or_else(|| "?".into());
            if let Some(binding) = p.get("binding") {
                push(at, binding)?;
            }
        }
        for binding in obj.get("unplaced").and_then(Value::as_array).into_iter().flatten() {
            push("unplaced".into(), binding)?;
        }
    } else {
        if let Some(master) = obj.get("master") {
            push("master".into(), master)?;
        }
        for (i, binding) in obj.get("devices").and_then(Value::as_array).into_iter().flatten().enumerate() {
            push(format!("device {}", i + 1), binding)?;
        }
    }
    Ok(out)
}

fn pos_label(pos: &Value) -> String {
    match pos.as_str() {
        Some(s) => s.to_string(),
        None => pos.to_string(),
    }
}

fn entry(at: String, binding: &Value) -> Result<DeviceEntry, BackupError> {
    let obj =
        binding.as_object().ok_or_else(|| BackupError::Corrupt("a device binding is not a JSON object".into()))?;
    let missing = |what: &str| BackupError::Corrupt(format!("a device binding has no {what}"));
    let raw_kind = obj.get("kind").and_then(Value::as_str).ok_or_else(|| missing("kind"))?;
    let kind = serde_json::from_value::<DeviceKind>(Value::String(raw_kind.to_string()))
        .map_or_else(|_| raw_kind.to_ascii_lowercase(), |k| k.prefix().to_string());
    let name = obj.get("name").and_then(Value::as_str).ok_or_else(|| missing("name"))?.to_string();
    let num = |key: &str| obj.get(key).and_then(Value::as_u64).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    Ok(DeviceEntry {
        at,
        kind,
        name,
        first_input: num("first_input"),
        inputs: num("inputs"),
        first_output: num("first_output"),
        outputs: num("outputs"),
    })
}

/// Routes, scene names and script names at the end of a journal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JournalSummary {
    pub routes: BTreeSet<(u32, u32)>,
    pub scenes: BTreeSet<String>,
    pub scripts: BTreeSet<String>,
}

/// Replays a journal's commands for what the diff shows. A torn tail is
/// ignored. Route counting follows the `SetPoint`/`RemovePoint` records it can
/// see: the engine compacts its journal to one `SetPoint` per live route, so a
/// normal setup's count is exact.
pub fn journal_summary(journal: &[u8]) -> JournalSummary {
    let mut summary = JournalSummary::default();
    let mut reader = Cursor::new(journal);
    while let Ok(Some(env)) = read_envelope_since::<_, Command>(&mut reader, 1) {
        match env.body {
            Command::SetPoint { input, output, .. } => {
                summary.routes.insert((input, output));
            }
            Command::RemovePoint { input, output } => {
                summary.routes.remove(&(input, output));
            }
            Command::SaveScene { name, .. } => {
                summary.scenes.insert(name);
            }
            Command::PutScene { scene } => {
                summary.scenes.insert(scene.name);
            }
            Command::DeleteScene { name } => {
                summary.scenes.remove(&name);
            }
            Command::SetScript { name, .. } => {
                summary.scripts.insert(name);
            }
            Command::DeleteScript { name } => {
                summary.scripts.remove(&name);
            }
            _ => {}
        }
    }
    summary
}

/// The journal's bytes up to its last complete, readable frame: a copy taken
/// while the engine appends may end mid-frame, which is not corruption.
fn journal_prefix(journal: &[u8]) -> Result<&[u8], BackupError> {
    let mut reader = Cursor::new(journal);
    let mut good = 0;
    loop {
        match read_envelope_since::<_, Command>(&mut reader, 1) {
            Ok(Some(_)) => good = reader.position() as usize,
            Ok(None) => break,
            Err(FrameError::Version(version)) => return Err(BackupError::NewerJournal(version)),
            Err(_) => break,
        }
    }
    Ok(&journal[..good])
}

/// Refuses a journal that does not read to its end: a bundle is written whole.
fn validate_journal(journal: &[u8]) -> Result<(), BackupError> {
    let mut reader = Cursor::new(journal);
    loop {
        let at = reader.position() as usize;
        match read_envelope_since::<_, Command>(&mut reader, 1) {
            Ok(Some(_)) => {}
            Ok(None) if at == journal.len() => return Ok(()),
            // A short length prefix reads as a clean end: the bytes after the
            // last record are a torn frame.
            Ok(None) => return Err(BackupError::Corrupt("journal ends mid-record".into())),
            Err(FrameError::Version(version)) => return Err(BackupError::NewerJournal(version)),
            Err(e) => {
                return Err(BackupError::Corrupt(format!(
                    "journal: {e} (a torn or unknown record: it may be from a newer Confluence)"
                )))
            }
        }
    }
}

/// Whether an engine holds the journal (its lock file is open with no sharing,
/// as `confluence-engine`'s `journal::lock` does). Reads only: a missing lock
/// file is not created.
pub fn engine_running(data_dir: &Path) -> bool {
    let lock = data_dir.join(JOURNAL_FILE).with_extension("lock");
    if !lock.exists() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Windows ERROR_SHARING_VIOLATION: someone else holds it.
        const ERROR_SHARING_VIOLATION: i32 = 32;
        match std::fs::OpenOptions::new().read(true).share_mode(0).open(&lock) {
            Ok(_) => false,
            Err(e) => e.raw_os_error() == Some(ERROR_SHARING_VIOLATION),
        }
    }
    #[cfg(not(windows))]
    false
}

/// A file replacement a restore commits.
enum Op {
    Replace { staged: PathBuf, target: PathBuf },
    Remove { target: PathBuf },
}

impl Op {
    fn target(&self) -> &Path {
        match self {
            Op::Replace { target, .. } | Op::Remove { target } => target,
        }
    }
}

/// "devices.json" -> "devices.json.previous".
fn previous_path(target: &Path) -> PathBuf {
    let Some(name) = target.file_name() else { return target.to_path_buf() };
    let mut name = name.to_os_string();
    name.push(".previous");
    target.with_file_name(name)
}

/// Writes the new files in `data_dir/restore-staging`, then moves them in.
fn write_restore(
    data_dir: &Path,
    devices: Option<&str>,
    journal: &[u8],
    presets: Option<&PresetFiles>,
) -> Result<(), BackupError> {
    std::fs::create_dir_all(data_dir)?;
    let staging = data_dir.join(STAGING_DIR);
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir(&staging)?;
    let result = stage_and_commit(data_dir, &staging, devices, journal, presets);
    // Whatever is left in staging is not part of the setup: the next restore
    // clears it too.
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn stage_and_commit(
    data_dir: &Path,
    staging: &Path,
    devices: Option<&str>,
    journal: &[u8],
    presets: Option<&PresetFiles>,
) -> Result<(), BackupError> {
    let staged_journal = staging.join(JOURNAL_FILE);
    write_synced(&staged_journal, journal)?;
    let mut ops = Vec::new();
    if let Some(text) = devices {
        let staged = staging.join(DEVICES_FILE);
        write_synced(&staged, text.as_bytes())?;
        ops.push(Op::Replace { staged, target: data_dir.join(DEVICES_FILE) });
    } else {
        ops.push(Op::Remove { target: data_dir.join(DEVICES_FILE) });
    }
    ops.push(Op::Replace { staged: staged_journal, target: data_dir.join(JOURNAL_FILE) });
    if let Some(presets) = presets {
        let staged = staging.join(PRESETS_DIR);
        for kind in PRESET_KINDS {
            std::fs::create_dir_all(staged.join(kind))?;
        }
        for (path, preset) in presets {
            write_synced(&staged.join(path), &serde_json::to_vec_pretty(preset)?)?;
        }
        ops.push(Op::Replace { staged, target: data_dir.join(PRESETS_DIR) });
    }
    commit(&ops)?;
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Applies `ops`, keeping each replaced target as `.previous`. Any failure puts
/// every earlier one back, so the data directory is never half restored.
fn commit(ops: &[Op]) -> std::io::Result<()> {
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for op in ops {
        let target = op.target().to_path_buf();
        let previous = if target.exists() {
            let previous = previous_path(&target);
            if previous.exists() {
                if let Err(e) = remove(&previous) {
                    rollback(&done);
                    return Err(e);
                }
            }
            if let Err(e) = std::fs::rename(&target, &previous) {
                rollback(&done);
                return Err(e);
            }
            Some(previous)
        } else {
            None
        };
        done.push((target.clone(), previous));
        if let Op::Replace { staged, .. } = op {
            if let Err(e) = std::fs::rename(staged, &target) {
                rollback(&done);
                return Err(e);
            }
        }
    }
    Ok(())
}

fn remove(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn rollback(done: &[(PathBuf, Option<PathBuf>)]) {
    for (target, previous) in done.iter().rev() {
        let _ = remove(target);
        if let Some(previous) = previous {
            let _ = std::fs::rename(previous, target);
        }
    }
}

/// Writes `bytes` to `path` through a temporary file, replacing what was there.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = {
        let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".tmp");
        path.with_file_name(name)
    };
    write_synced(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        // Windows cannot rename over an existing file.
        Err(_) if path.exists() => {
            std::fs::remove_file(path)?;
            std::fs::rename(&tmp, path)
        }
        Err(e) => Err(e),
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let c = |shift: u32| char::from(BASE64[((n >> shift) & 63) as usize]);
        out.push(c(18));
        out.push(c(12));
        out.push(if chunk.len() > 1 { c(6) } else { '=' });
        out.push(if chunk.len() > 2 { c(0) } else { '=' });
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("length is not a multiple of 4".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let blocks = bytes.len() / 4;
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let last = i + 1 == blocks;
        let mut values = [0u8; 4];
        let mut padding = 0;
        for (j, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if !last || j < 2 {
                    return Err("padding is only allowed at the end".into());
                }
                padding += 1;
            } else {
                if padding > 0 {
                    return Err("data after padding".into());
                }
                values[j] = BASE64
                    .iter()
                    .position(|&b| b == c)
                    .ok_or_else(|| format!("invalid character {:?}", char::from(c)))? as u8;
            }
        }
        if padding > 2 {
            return Err("too much padding".into());
        }
        let n = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push((n >> 16) as u8);
        if padding < 2 {
            out.push((n >> 8) as u8);
        }
        if padding < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{Envelope, PosId};
    use serde_json::json;

    fn journal_of(cmds: &[Command]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, cmd) in cmds.iter().enumerate() {
            confluence_api::write_frame(&mut out, &Envelope { version: 1, id: i as u32, body: cmd.clone() }).unwrap();
        }
        out
    }

    fn point(input: u32, output: u32) -> Command {
        Command::SetPoint { input, output, gain_db: 0.0, mute: false, invert: false }
    }

    fn binding(kind: &str, name: &str, fi: u32, ins: u32, fo: u32, outs: u32) -> Value {
        json!({
            "kind": kind, "name": name,
            "first_input": fi, "inputs": ins,
            "first_output": fo, "outputs": outs,
        })
    }

    fn entry_of(at: &str, kind: &str, name: &str, fi: u32, ins: u32, fo: u32, outs: u32) -> DeviceEntry {
        DeviceEntry {
            at: at.into(),
            kind: kind.into(),
            name: name.into(),
            first_input: fi,
            inputs: ins,
            first_output: fo,
            outputs: outs,
        }
    }

    #[test]
    fn base64_round_trips_known_vectors() {
        for (raw, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(raw), text);
            assert_eq!(base64_decode(text).unwrap(), raw);
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
        assert!(base64_decode("abc").is_err(), "not a multiple of 4");
        assert!(base64_decode("ab$d").is_err(), "bad character");
        assert!(base64_decode("ab=c").is_err(), "padding in the middle");
        assert!(base64_decode("a===").is_err(), "too much padding");
    }

    #[test]
    fn a_bundle_round_trips_and_refuses_newer_or_corrupt_ones() {
        let journal = journal_of(&[point(1, 2), point(3, 4)]);
        let bundle = Bundle::new(Some(json!({ "version": 2, "positions": [] })), &journal);
        let text = serde_json::to_string(&bundle).unwrap();
        let back = Bundle::from_json(&text).unwrap();
        assert_eq!(back, bundle);
        assert_eq!(back.journal_bytes().unwrap(), journal);

        let mut newer = bundle.clone();
        newer.format = BUNDLE_FORMAT + 1;
        assert!(matches!(
            Bundle::from_json(&serde_json::to_string(&newer).unwrap()),
            Err(BackupError::NewerFormat { .. })
        ));

        let mut future_devices = bundle.clone();
        future_devices.devices = Some(json!({ "version": 99 }));
        assert!(matches!(
            Bundle::from_json(&serde_json::to_string(&future_devices).unwrap()),
            Err(BackupError::NewerDevices(99))
        ));

        let mut bad_base64 = bundle.clone();
        bad_base64.journal = "not base64!".into();
        assert!(matches!(
            Bundle::from_json(&serde_json::to_string(&bad_base64).unwrap()),
            Err(BackupError::Corrupt(_))
        ));

        let mut torn = bundle;
        let mut partial = journal_of(&[point(1, 2)]);
        partial.extend_from_slice(&journal_of(&[point(3, 4)])[..6]);
        torn.journal = base64_encode(&partial);
        assert!(matches!(Bundle::from_json(&serde_json::to_string(&torn).unwrap()), Err(BackupError::Corrupt(_))));

        assert!(matches!(Bundle::from_json("not json"), Err(BackupError::Json(_))));
        assert!(Bundle::from_json(r#"{ "format": 1, "journal": "" }"#).is_ok(), "no devices is valid");
    }

    #[test]
    fn device_entries_read_both_saved_layouts() {
        let v2 = json!({
            "version": 2,
            "master": "asio:1",
            "master_binding": binding("Asio", "MOTU", 0, 8, 0, 8),
            "positions": [
                { "pos": "win-out:1", "binding": binding("WasapiRender", "Speakers", 0, 0, 0, 2) },
                { "pos": "vasio:A", "on": true, "shape": [2, 8], "binding": binding("Vasio", "1:8x2", 0, 2, 0, 8) },
            ],
            "unplaced": [binding("AppCapture", "Discord.exe", 4, 2, 0, 0)],
        });
        let entries = device_entries(Some(&v2)).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].at, "master (asio:1)");
        assert_eq!(entries[0].device(), "asio:MOTU");
        assert_eq!(entries[1].at, "win-out:1");
        assert_eq!(entries[2].kind, "vasio");
        assert_eq!(entries[2].channels(), "in 0+2  out 0+8");
        assert_eq!(entries[3].at, "unplaced");

        let v1 = json!({
            "master": binding("Asio", "MOTU", 0, 8, 0, 8),
            "devices": [binding("WasapiCapture", "Mic", 2, 2, 0, 0)],
        });
        let entries = device_entries(Some(&v1)).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].at, "device 1");
        assert_eq!(entries[1].device(), "wasapi-in:Mic");

        assert!(device_entries(None).unwrap().is_empty());
        assert!(matches!(device_entries(Some(&json!({ "version": 3 }))), Err(BackupError::NewerDevices(3))));
        assert!(matches!(device_entries(Some(&json!([]))), Err(BackupError::Corrupt(_))));
    }

    #[test]
    fn journal_summary_follows_routes_scenes_and_scripts() {
        let journal = journal_of(&[
            point(1, 2),
            point(1, 3),
            Command::RemovePoint { input: 1, output: 2 },
            Command::PutScene {
                scene: confluence_api::Scene {
                    name: "Verse".into(),
                    morph_ms: 0,
                    points: Vec::new(),
                    params: Vec::new(),
                },
            },
            Command::SaveScene { name: "Chorus".into(), morph_ms: 500 },
            Command::DeleteScene { name: "Verse".into() },
            Command::SetScript { name: "mute".into(), source: "--".into(), enabled: true },
            Command::SetScript { name: "pad".into(), source: "--".into(), enabled: false },
            Command::DeleteScript { name: "mute".into() },
        ]);
        let s = journal_summary(&journal);
        assert_eq!(s.routes, [(1, 3)].into_iter().collect());
        assert_eq!(s.scenes, ["Chorus"].map(String::from).into_iter().collect());
        assert_eq!(s.scripts, ["pad"].map(String::from).into_iter().collect());
    }

    #[test]
    fn the_diff_names_devices_routes_scenes_and_scripts() {
        let before = SavedState {
            devices: vec![
                entry_of("asio:1", "asio", "MOTU", 0, 8, 0, 8),
                entry_of("win-out:1", "wasapi-out", "Speakers", 0, 0, 0, 2),
                entry_of("win-in:1", "wasapi-in", "Mic", 0, 2, 0, 0),
            ],
            routes: 3,
            scenes: ["Intro", "Verse"].map(String::from).into_iter().collect(),
            scripts: ["mute"].map(String::from).into_iter().collect(),
            presets: None,
            journal_bytes: 100,
            notes: vec!["old note".into()],
        };
        let after = SavedState {
            devices: vec![
                entry_of("asio:2", "asio", "MOTU", 8, 8, 0, 8),
                entry_of("win-out:1", "wasapi-out", "Speakers", 0, 0, 0, 2),
                entry_of("vasio:A", "vasio", "1:8x8", 0, 8, 0, 8),
            ],
            routes: 5,
            scenes: ["Intro", "Chorus"].map(String::from).into_iter().collect(),
            scripts: ["mute", "pad"].map(String::from).into_iter().collect(),
            presets: None,
            journal_bytes: 250,
            notes: Vec::new(),
        };
        let d = diff(&before, &after);
        assert_eq!(d.devices_added, [entry_of("vasio:A", "vasio", "1:8x8", 0, 8, 0, 8)]);
        assert_eq!(d.devices_removed, [entry_of("win-in:1", "wasapi-in", "Mic", 0, 2, 0, 0)]);
        assert_eq!(d.devices_moved.len(), 1);
        assert_eq!((d.devices_moved[0].before.at.as_str(), d.devices_moved[0].after.at.as_str()), ("asio:1", "asio:2"));
        assert!(!d.is_empty());

        let text = d.render();
        for wanted in [
            "+ vasio:1:8x8",
            "- wasapi-in:Mic",
            "~ asio:MOTU  asio:1 (in 0+8  out 0+8) -> asio:2 (in 8+8  out 0+8)",
            "routes: 3 -> 5 (+2)",
            "+ Chorus",
            "- Verse",
            "+ pad",
            "journal: 100 -> 250 bytes (+150)",
            "note: old note",
        ] {
            assert!(text.contains(wanted), "missing {wanted:?} in\n{text}");
        }

        let same = diff(&before, &before);
        assert!(same.is_empty());
        assert!(same.render().contains("devices: unchanged"));
        assert!(same.render().contains("routes: 3 -> 3\n"));
    }

    #[test]
    fn backup_then_restore_round_trips_and_keeps_the_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        let devices = json!({
            "version": 2,
            "master": null,
            "master_binding": null,
            "positions": [{ "pos": "asio:1", "binding": binding("Asio", "MOTU", 0, 8, 0, 8) }],
            "unplaced": [],
        });
        std::fs::write(data.join(DEVICES_FILE), serde_json::to_string_pretty(&devices).unwrap()).unwrap();
        let journal =
            journal_of(&[point(1, 2), Command::SetScript { name: "mute".into(), source: "--".into(), enabled: true }]);
        std::fs::write(data.join(JOURNAL_FILE), &journal).unwrap();

        let file = dir.path().join("setup.confluence.json");
        let summary = backup(&data, &file).unwrap();
        assert_eq!(summary, BackupSummary { devices: 1, journal_bytes: journal.len(), presets: 0 });
        assert!(file.exists());

        // Change the setup, then restore the backup over it.
        std::fs::write(data.join(DEVICES_FILE), "{\"devices\":[]}").unwrap();
        std::fs::write(data.join(JOURNAL_FILE), journal_of(&[point(9, 9)])).unwrap();
        let outcome = restore(&data, &file, false).unwrap();
        let RestoreOutcome::Restored(d) = outcome else { panic!("not a restore") };
        assert_eq!(d.routes_before, 1);
        assert_eq!(d.routes_after, 1);
        assert_eq!(std::fs::read(data.join(JOURNAL_FILE)).unwrap(), journal);
        let restored: Value = serde_json::from_str(&std::fs::read_to_string(data.join(DEVICES_FILE)).unwrap()).unwrap();
        assert_eq!(restored, devices);
        let previous: Value =
            serde_json::from_str(&std::fs::read_to_string(data.join(format!("{DEVICES_FILE}.previous"))).unwrap())
                .unwrap();
        assert_eq!(previous, json!({ "devices": [] }));
        assert_eq!(std::fs::read(data.join(format!("{JOURNAL_FILE}.previous"))).unwrap(), journal_of(&[point(9, 9)]));
        assert!(!data.join(STAGING_DIR).exists(), "nothing staged is left");
    }

    #[test]
    fn presets_are_backed_up_and_the_replaced_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        let presets = data.join(PRESETS_DIR);
        std::fs::create_dir_all(presets.join("effects")).unwrap();
        std::fs::create_dir_all(presets.join("chains")).unwrap();
        let warm = json!({ "format": 1, "name": "Warm", "values": [[3, 0.1]] });
        std::fs::write(presets.join("effects/warm-1a.json"), warm.to_string()).unwrap();
        std::fs::write(presets.join("chains/voice-2b.json"), json!({ "name": "Voice" }).to_string()).unwrap();
        std::fs::write(presets.join("effects/broken.json"), "{ nope").unwrap();
        std::fs::write(presets.join("effects/notes.txt"), "mine").unwrap();
        let file = dir.path().join("setup.json");
        assert_eq!(backup(&data, &file).unwrap().presets, 2, "only what the engine would read");

        std::fs::remove_file(presets.join("effects/warm-1a.json")).unwrap();
        std::fs::write(presets.join("effects/cold-3c.json"), json!({ "name": "Cold" }).to_string()).unwrap();
        let RestoreOutcome::Restored(d) = restore(&data, &file, false).unwrap() else { panic!("not a restore") };
        assert!(!d.is_empty());
        let text = d.render();
        assert!(text.contains("+ Warm (effect)") && text.contains("- Cold (effect)"), "{text}");
        assert_eq!(read_presets(&data).unwrap()["effects/warm-1a.json"], warm);
        assert!(!presets.join("effects/cold-3c.json").exists());
        let kept = data.join(format!("{PRESETS_DIR}.previous"));
        assert!(kept.join("effects/cold-3c.json").exists());
        assert!(kept.join("effects/notes.txt").exists(), "nothing of the person's is lost");
        // Again, over the last one's `.previous`.
        restore(&data, &file, false).unwrap();
        assert!(kept.join("effects/warm-1a.json").exists());
    }

    #[test]
    fn a_bundle_from_before_presets_leaves_them_alone() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        let one = data.join(PRESETS_DIR).join("effects/warm-1a.json");
        std::fs::create_dir_all(one.parent().unwrap()).unwrap();
        std::fs::write(&one, json!({ "name": "Warm" }).to_string()).unwrap();
        let file = dir.path().join("setup.json");
        std::fs::write(&file, json!({ "format": 1, "journal": "" }).to_string()).unwrap();
        let RestoreOutcome::Restored(d) = restore(&data, &file, false).unwrap() else { panic!("not a restore") };
        assert!(d.render().contains("presets: Warm (effect) (unchanged)"), "{}", d.render());
        assert!(one.exists());
    }

    #[test]
    fn a_bundle_cannot_write_anywhere_but_the_preset_folders() {
        let bad = [
            "../evil.json",
            "effects/../../evil.json",
            "effects/..json",
            "effects/a/b.json",
            "effects/C:x.json",
            "effects\\a.json",
            "/effects/a.json",
            "effects/a.exe",
            "effects/.json",
            "other/a.json",
            "a.json",
        ];
        for path in bad {
            let presets = Some(PresetFiles::from([(path.to_string(), json!({}))]));
            let bundle = Bundle { presets, ..Bundle::new(None, &[]) };
            assert!(matches!(bundle.check(), Err(BackupError::Corrupt(_))), "{path}");
        }
        let odd = Some(PresetFiles::from([("effects/a.json".to_string(), json!(3))]));
        assert!(Bundle { presets: odd, ..Bundle::new(None, &[]) }.check().is_err());
    }

    #[test]
    fn a_dry_run_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(DEVICES_FILE), "{\"devices\":[]}").unwrap();
        std::fs::write(data.join(JOURNAL_FILE), journal_of(&[point(1, 2)])).unwrap();
        let file = dir.path().join("setup.json");
        std::fs::write(
            &file,
            serde_json::to_string(&Bundle::new(
                Some(json!({ "version": 2, "positions": [{ "pos": "asio:2", "binding": binding("Asio", "X", 0, 2, 0, 2) }] })),
                &journal_of(&[point(1, 2), point(3, 4)]),
            ))
            .unwrap(),
        )
        .unwrap();
        let snapshot = |dir: &Path| -> Vec<(String, Vec<u8>)> {
            let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap())
                })
                .collect();
            v.sort();
            v
        };
        let before = snapshot(&data);
        let outcome = restore(&data, &file, true).unwrap();
        let RestoreOutcome::Preview(d) = outcome else { panic!("not a preview") };
        assert_eq!(d.routes_after, 2);
        assert_eq!(d.devices_added.len(), 1);
        assert_eq!(snapshot(&data), before, "dry run leaves the directory exactly as it was");
    }

    #[test]
    fn a_corrupt_or_newer_bundle_is_refused_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(DEVICES_FILE), "{\"devices\":[]}").unwrap();
        std::fs::write(data.join(JOURNAL_FILE), journal_of(&[point(1, 2)])).unwrap();
        let old = [DEVICES_FILE, JOURNAL_FILE].map(|f| std::fs::read(data.join(f)).unwrap());

        let corrupt = dir.path().join("corrupt.json");
        let mut bundle = Bundle::new(None, &journal_of(&[point(1, 2)]));
        bundle.journal = base64_encode(b"a broken frame");
        std::fs::write(&corrupt, serde_json::to_string(&bundle).unwrap()).unwrap();
        assert!(restore(&data, &corrupt, false).is_err());

        let newer = dir.path().join("newer.json");
        let mut bundle = Bundle::new(None, &journal_of(&[point(1, 2)]));
        bundle.format = BUNDLE_FORMAT + 1;
        std::fs::write(&newer, serde_json::to_string(&bundle).unwrap()).unwrap();
        assert!(matches!(restore(&data, &newer, false), Err(BackupError::NewerFormat { .. })));

        assert_eq!(std::fs::read(data.join(DEVICES_FILE)).unwrap(), old[0]);
        assert_eq!(std::fs::read(data.join(JOURNAL_FILE)).unwrap(), old[1]);
        assert!(!data.join(STAGING_DIR).exists());
    }

    #[test]
    fn a_backup_cuts_a_torn_journal_tail() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        let good = journal_of(&[point(1, 2)]);
        let mut torn = good.clone();
        torn.extend_from_slice(&[7, 0, 0, 0, 1, 2]);
        std::fs::write(data.join(JOURNAL_FILE), torn).unwrap();
        let file = dir.path().join("setup.json");
        backup(&data, &file).unwrap();
        let bundle = Bundle::read(&file).unwrap();
        assert_eq!(bundle.journal_bytes().unwrap(), good);
        assert_eq!(bundle.devices, None, "a missing devices file stays missing");
    }

    #[test]
    fn a_failed_commit_puts_everything_back() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join(STAGING_DIR);
        std::fs::create_dir(&staging).unwrap();
        let target = dir.path().join(DEVICES_FILE);
        std::fs::write(&target, "old devices").unwrap();
        std::fs::write(dir.path().join(JOURNAL_FILE), "old journal").unwrap();
        let staged = staging.join(DEVICES_FILE);
        std::fs::write(&staged, "new devices").unwrap();
        let ops = [
            Op::Replace { staged, target: target.clone() },
            // Missing staged file: this one fails after the first was committed.
            Op::Replace { staged: staging.join("missing"), target: dir.path().join(JOURNAL_FILE) },
        ];
        assert!(commit(&ops).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old devices", "the first file is back");
        assert_eq!(std::fs::read_to_string(dir.path().join(JOURNAL_FILE)).unwrap(), "old journal");
        assert!(!dir.path().join(format!("{DEVICES_FILE}.previous")).exists());
    }

    #[test]
    fn a_restore_over_an_unreadable_devices_file_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(DEVICES_FILE), "{ this is not json").unwrap();
        let file = dir.path().join("setup.json");
        std::fs::write(&file, serde_json::to_string(&Bundle::new(None, &[])).unwrap()).unwrap();
        let RestoreOutcome::Preview(d) = restore(&data, &file, true).unwrap() else { panic!("not a preview") };
        assert!(d.render().contains("is not valid"), "{}", d.render());
        let RestoreOutcome::Restored(_) = restore(&data, &file, false).unwrap() else { panic!("not a restore") };
        assert!(!data.join(DEVICES_FILE).exists(), "the bundle had no devices file");
        assert!(data.join(format!("{DEVICES_FILE}.previous")).exists(), "the unreadable one is kept");
    }

    #[cfg(windows)]
    #[test]
    fn a_restore_is_refused_while_the_engine_holds_the_journal() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Confluence");
        std::fs::create_dir_all(&data).unwrap();
        let file = dir.path().join("setup.json");
        std::fs::write(&file, serde_json::to_string(&Bundle::new(None, &[])).unwrap()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(data.join(JOURNAL_FILE).with_extension("lock"))
            .unwrap();
        assert!(engine_running(&data));
        assert!(matches!(restore(&data, &file, false), Err(BackupError::EngineRunning(_))));
        assert!(restore(&data, &file, true).is_ok(), "a preview only reads");
        drop(lock);
        assert!(!engine_running(&data));
    }

    #[test]
    fn a_position_is_the_same_whether_saved_as_text_or_a_value() {
        // devices.json writes PosId as its text form; the diff shows it as is.
        let pos: PosId = "vasio:B".parse().unwrap();
        assert_eq!(pos_label(&json!(pos)), "vasio:B");
    }
}
