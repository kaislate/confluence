//! Scriptlets: small Luau MIDI processors with a manifest, chained in order
//! on the MIDI input path. A scriptlet is a file in the library folder that
//! returns a table:
//!
//! ```lua
//! return {
//!   name = "Transpose", description = "...", author = "...", version = "1.0.0",
//!   process = function(e) ... return { e } end,
//! }
//! ```
//!
//! `process` gets one event (`device`, `channel`, `kind`, `number`, `value`,
//! and the raw `bytes`) and returns a list of events (`{}` drops it). Like
//! scripts, each runs in its own sandbox with a memory limit and a time
//! budget shared by the whole chain; a scriptlet that fails is stopped and
//! reported, a stopped one is bypassed, and the rest of MIDI carries on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub use confluence_api::{ScriptletInfo, ScriptletStatus, MAX_SCRIPTLET_CHAIN, MAX_SCRIPTLET_NAME};
use mlua::{Function, Lua, Table, Value, VmState};

use crate::{push_log, Log, MidiMessage, BUSY_BUDGET, CALL_BUDGET, MEMORY_LIMIT};

/// Longest scriptlet source accepted, in bytes.
pub const MAX_SOURCE: usize = confluence_api::MAX_SCRIPT_BYTES;
/// How often the library folder is checked for changes, while MIDI flows.
pub const RELOAD: Duration = Duration::from_secs(1);
/// Most events one MIDI message may produce on its way through the chain:
/// a scriptlet call stops converting past this (a multiplying chain cannot
/// outgrow it).
pub const MAX_OUTPUTS: usize = 64;
/// Longest device name kept on an event a scriptlet returns, in characters.
pub const MAX_DEVICE: usize = 128;

/// Example scriptlets, written into the library folder when it is first made
/// (an existing folder is left as the user keeps it).
pub const EXAMPLES: [(&str, &str); 2] = [("transpose.luau", TRANSPOSE), ("filter.luau", FILTER)];

const TRANSPOSE: &str = r#"-- A scriptlet: a small MIDI processor. It returns a table with its manifest
-- and its process function. process gets one event and returns a list of
-- events ({} drops it), so the chain passes them on in order.
local state = { semitones = 0, offsets = {} }

return {
  name = "Transpose",
  description = "Moves notes by CC 20's offset from 64 semitones.",
  author = "Confluence",
  version = "1.0.0",

  -- An event: device, channel (1-16), kind ("note_on", "note_off", "cc" or
  -- "other"), number (note or CC), value (velocity or CC value), bytes.
  process = function(e)
    if e.kind == "cc" and e.number == 20 then
      state.semitones = e.value - 64
      return {}
    end
    if e.kind == "note_on" then
      -- The offset is remembered per note: a note-off follows its note-on
      -- even when the control moved in between (or the note would hang).
      local n = math.max(0, math.min(127, e.number + state.semitones))
      state.offsets[e.number] = n - e.number
      e.number = n
    elseif e.kind == "note_off" then
      local offset = state.offsets[e.number] or 0
      state.offsets[e.number] = nil
      e.number = math.max(0, math.min(127, e.number + offset))
    end
    return { e }
  end,
}
"#;

const FILTER: &str = r#"-- Drops notes below a floor, set with CC 21 (36 to begin with).
local state = { floor = 36 }

return {
  name = "Filter",
  description = "Drops notes below CC 21's value (36 by default).",
  author = "Confluence",
  version = "1.0.0",
  process = function(e)
    if e.kind == "cc" and e.number == 21 then
      state.floor = e.value
      return {}
    end
    -- Note-offs always pass: a note-on let through by an older floor must
    -- still be able to end (or it would hang).
    if e.kind == "note_on" and e.number < state.floor then
      return {}
    end
    return { e }
  end,
}
"#;

/// A file's size and modification time: what says it changed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(Stamp { len: meta.len(), modified: meta.modified().ok() })
}

/// What a scriptlet's returned table says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Manifest {
    name: String,
    description: String,
    author: String,
    version: String,
}

struct Scriptlet {
    file: String,
    manifest: Manifest,
    status: ScriptletStatus,
    log: Log,
    lua: Option<Lua>,
    process: Option<Function>,
    /// When the current call must stop: nanoseconds after `epoch`.
    deadline: Arc<AtomicU64>,
    /// The host's clock: every scriptlet in a chain shares one, so one
    /// deadline covers the whole chain.
    epoch: Instant,
    stamp: Option<Stamp>,
}

impl Scriptlet {
    fn new(file: &str, log: Log, stamp: Option<Stamp>, epoch: Instant) -> Scriptlet {
        Scriptlet {
            file: file.to_string(),
            manifest: Manifest {
                name: file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file).to_string(),
                ..Manifest::default()
            },
            status: ScriptletStatus::Stopped("not loaded yet".into()),
            log,
            lua: None,
            process: None,
            deadline: Arc::new(AtomicU64::new(0)),
            epoch,
            stamp,
        }
    }

    fn running(&self) -> bool {
        self.lua.is_some() && self.process.is_some()
    }

    fn arm(&self, until: u64) {
        self.deadline.store(until, Ordering::Relaxed);
    }

    fn stop(&mut self, why: String) {
        let why = crate::cut_line(why);
        push_log(&self.log, format!("stopped: {why}"));
        self.lua = None;
        self.process = None;
        self.status = ScriptletStatus::Stopped(why);
    }

    /// Reads and runs the file's top level; a failure is kept as its status.
    fn load(&mut self, path: &Path) {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() > MAX_SOURCE => self.stop("scriptlets are at most 256 KB".into()),
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(source) => match self.start(&source) {
                    Ok(()) => self.status = ScriptletStatus::Running,
                    Err(e) => self.stop(e),
                },
                Err(_) => self.stop("a scriptlet must be text".into()),
            },
            Err(e) => self.stop(format!("it could not be read: {e}")),
        }
    }

    fn start(&mut self, source: &str) -> Result<(), String> {
        let lua = Lua::new();
        lua.set_memory_limit(MEMORY_LIMIT).map_err(|e| e.to_string())?;
        let (deadline, epoch) = (self.deadline.clone(), self.epoch);
        lua.set_interrupt(move |_| {
            if epoch.elapsed().as_nanos() as u64 > deadline.load(Ordering::Relaxed) {
                Err(mlua::Error::runtime("the scriptlet took too long"))
            } else {
                Ok(VmState::Continue)
            }
        });
        // Sandboxing freezes the tables that exist now; the API goes in after.
        lua.sandbox(true).map_err(|e| e.to_string())?;
        let log = self.log.clone();
        let say = lua
            .create_function(move |lua, args: mlua::MultiValue| {
                let tostring: Function = lua.globals().get("tostring")?;
                let parts: Vec<String> = args
                    .into_iter()
                    .map(|v| match &v {
                        Value::String(s) => s.to_string_lossy(),
                        _ => tostring.call::<String>(v).unwrap_or_else(|_| "?".into()),
                    })
                    .collect();
                push_log(&log, parts.join("\t"));
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let confluence = lua.create_table().map_err(|e| e.to_string())?;
        confluence.set("log", say.clone()).map_err(|e| e.to_string())?;
        lua.globals().set("print", say).map_err(|e| e.to_string())?;
        lua.globals().set("confluence", confluence).map_err(|e| e.to_string())?;
        self.arm(self.epoch.elapsed().as_nanos() as u64 + CALL_BUDGET.as_nanos() as u64);
        let table: Table = lua.load(source).set_name(&self.file).eval().map_err(|e| e.to_string())?;
        let field = |name: &str| table.get::<Option<String>>(name).map_err(|e| e.to_string());
        if let Some(name) = clean(field("name")?, MAX_SCRIPTLET_NAME) {
            self.manifest.name = name;
        }
        self.manifest.description = clean(field("description")?, 512).unwrap_or_default();
        self.manifest.author = clean(field("author")?, 128).unwrap_or_default();
        self.manifest.version = clean(field("version")?, 64).unwrap_or_default();
        let process: Function =
            table.get("process").map_err(|_| "a scriptlet returns a table with a process function".to_string())?;
        self.lua = Some(lua);
        self.process = Some(process);
        Ok(())
    }

    /// Feeds one event through `process`; its outputs, or why it failed.
    /// `until` is the chain's deadline, in nanoseconds after the shared epoch.
    fn run(&mut self, msg: &MidiMessage, until: u64) -> Result<Vec<MidiMessage>, String> {
        if !self.running() {
            return Ok(Vec::new());
        }
        self.arm(until);
        match (&self.lua, &self.process) {
            (Some(lua), Some(process)) => call_process(lua, process, msg).map_err(|e| e.to_string()),
            _ => Ok(Vec::new()),
        }
    }
}

/// A manifest field as kept: trimmed, at most `max` characters, blank is none.
fn clean(text: Option<String>, max: usize) -> Option<String> {
    let text: String = text?.trim().chars().take(max).collect();
    (!text.is_empty()).then_some(text)
}

/// A message's (channel, kind, number, value) as scriptlets see it.
fn describe(bytes: &[u8]) -> (u8, &'static str, u8, u8) {
    let status = bytes.first().copied().unwrap_or(0);
    let channel = if status < 0xF0 { (status & 0x0F) + 1 } else { 0 };
    let number = bytes.get(1).copied().unwrap_or(0) & 0x7F;
    let value = bytes.get(2).copied().unwrap_or(0) & 0x7F;
    match status & 0xF0 {
        0x80 => (channel, "note_off", number, value),
        0x90 if value == 0 => (channel, "note_off", number, value),
        0x90 => (channel, "note_on", number, value),
        0xB0 => (channel, "cc", number, value),
        _ => (channel, "other", number, value),
    }
}

fn event_table(lua: &Lua, msg: &MidiMessage) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let (channel, kind, number, value) = describe(&msg.bytes);
    t.set("device", msg.device.as_str())?;
    t.set("channel", channel)?;
    t.set("kind", kind)?;
    t.set("number", number)?;
    t.set("value", value)?;
    t.set("bytes", lua.create_sequence_from(msg.bytes.iter().copied())?)?;
    Ok(t)
}

/// One returned event table as a message: a field left out keeps the incoming
/// message's value; channel, number and value are kept in range.
fn event_message(t: &Table, original: &MidiMessage) -> mlua::Result<MidiMessage> {
    let (channel, kind, number, value) = describe(&original.bytes);
    let device: Option<String> = t.get("device")?;
    let device = device.filter(|d| !d.trim().is_empty()).unwrap_or_else(|| original.device.clone());
    // Scripts can build any string: keep a bounded name, like the manifest's.
    let device: String = device.chars().take(MAX_DEVICE).collect();
    let named: Option<String> = t.get("kind")?;
    let named = named.unwrap_or_else(|| kind.to_string());
    let channel = t.get::<Option<i64>>("channel")?.unwrap_or(i64::from(channel)).clamp(1, 16) as u8;
    let number = t.get::<Option<i64>>("number")?.unwrap_or(i64::from(number)).clamp(0, 127) as u8;
    let value = t.get::<Option<i64>>("value")?.unwrap_or(i64::from(value)).clamp(0, 127) as u8;
    let bytes = match named.as_str() {
        "note_on" => vec![0x90 | (channel - 1), number, value],
        "note_off" => vec![0x80 | (channel - 1), number, value],
        "cc" => vec![0xB0 | (channel - 1), number, value],
        "other" => t.get::<Option<Vec<u8>>>("bytes")?.unwrap_or_else(|| original.bytes.clone()),
        other => {
            return Err(mlua::Error::runtime(format!(
                "an event's kind is note_on, note_off, cc or other, not {other:?}"
            )))
        }
    };
    if bytes.is_empty() || bytes.len() > 3 {
        return Err(mlua::Error::runtime("a MIDI message is 1 to 3 bytes"));
    }
    Ok(MidiMessage { device, bytes })
}

fn call_process(lua: &Lua, process: &Function, msg: &MidiMessage) -> mlua::Result<Vec<MidiMessage>> {
    let out: Value = process.call(event_table(lua, msg)?)?;
    let t = match out {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        other => {
            return Err(mlua::Error::runtime(format!("process returns a list of events, not {}", other.type_name())))
        }
    };
    // A single event table is accepted as well as a list of them: one that
    // names its event, or an empty list with any event field set (an empty
    // table is still "drop it").
    let kind: Value = t.get("kind")?;
    let bytes: Value = t.get("bytes")?;
    let fields = ["device", "channel", "number", "value"];
    let mut named = false;
    for field in fields {
        named |= !matches!(t.raw_get::<Value>(field)?, Value::Nil);
    }
    if !matches!(kind, Value::Nil) || !matches!(bytes, Value::Nil) || (t.raw_len() == 0 && named) {
        return Ok(vec![event_message(&t, msg)?]);
    }
    let mut out = Vec::new();
    for i in 1..=t.raw_len() {
        if out.len() == MAX_OUTPUTS {
            break;
        }
        let Value::Table(e) = t.get::<Value>(i)? else {
            return Err(mlua::Error::runtime(format!("event {i} is not a table")));
        };
        out.push(event_message(&e, msg)?);
    }
    Ok(out)
}

/// The scriptlet library and the chain, by file name.
pub struct ScriptletHost {
    library: Option<PathBuf>,
    scriptlets: BTreeMap<String, Scriptlet>,
    chain: Vec<String>,
    /// When the library was last checked.
    scanned: Option<Instant>,
    /// The clock chain deadlines are measured on.
    epoch: Instant,
    /// Time the chain used since `busy_window` began (reset each second).
    busy: Duration,
    busy_window: Instant,
}

impl Default for ScriptletHost {
    fn default() -> Self {
        let now = Instant::now();
        ScriptletHost {
            library: None,
            scriptlets: BTreeMap::new(),
            chain: Vec::new(),
            scanned: None,
            epoch: now,
            busy: Duration::ZERO,
            busy_window: now,
        }
    }
}

impl ScriptletHost {
    pub fn new() -> ScriptletHost {
        ScriptletHost::default()
    }

    /// Uses `dir` as the library folder: a new folder is made with the
    /// example scriptlets in it; an existing one is left as the user keeps it
    /// (deleted examples stay deleted). Then it is loaded. The chain is kept
    /// as it is.
    pub fn open(&mut self, dir: &Path) -> Result<(), String> {
        if self.library.as_deref() != Some(dir) {
            self.scriptlets.clear();
            self.scanned = None;
            self.library = Some(dir.to_path_buf());
        }
        if !dir.exists() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            for (name, source) in EXAMPLES {
                let path = dir.join(name);
                std::fs::write(&path, source).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        self.reload();
        Ok(())
    }

    /// Checks the folder for new, changed and removed files, at most once
    /// per [`RELOAD`]. A scriptlet's own edits are picked up the same way.
    pub fn reload_if_stale(&mut self, now: Instant) {
        if self.scanned.is_some_and(|t| now.saturating_duration_since(t) < RELOAD) {
            return;
        }
        self.scan(false);
    }

    /// Loads the folder again now, restarting scriptlets that stopped (a
    /// fixed file with the same size and time is still picked up).
    pub fn reload(&mut self) {
        self.scan(true);
    }

    fn scan(&mut self, force: bool) {
        self.scanned = Some(Instant::now());
        let Some(dir) = self.library.clone() else { return };
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let mut seen: Vec<String> = Vec::new();
        for path in entries.flatten().map(|e| e.path()) {
            let scriptlet = path.is_file()
                && matches!(path.extension().and_then(|e| e.to_str()), Some(e) if e.eq_ignore_ascii_case("luau") || e.eq_ignore_ascii_case("lua"));
            let Some(file) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if !scriptlet || file.chars().count() > MAX_SCRIPTLET_NAME {
                continue;
            }
            let file = file.to_string();
            seen.push(file.clone());
            let stamp = stamp(&path);
            if !force && stamp.is_some() && self.scriptlets.get(&file).is_some_and(|s| s.stamp == stamp) {
                continue;
            }
            let log = self.scriptlets.get(&file).map(|s| s.log.clone()).unwrap_or_default();
            let mut s = Scriptlet::new(&file, log, stamp, self.epoch);
            s.load(&path);
            self.scriptlets.insert(file, s);
        }
        self.scriptlets.retain(|file, _| seen.contains(file));
    }

    /// Sets the chain, in order. Names are kept as given (a file that is not
    /// there yet is skipped when it runs), so a saved chain survives the
    /// library changing between runs.
    pub fn set_chain(&mut self, chain: Vec<String>) -> Result<(), String> {
        if chain.len() > MAX_SCRIPTLET_CHAIN {
            return Err(format!("the scriptlet chain is at most {MAX_SCRIPTLET_CHAIN} long"));
        }
        let mut out: Vec<String> = Vec::new();
        for file in chain {
            let file = file.trim().to_string();
            if file.is_empty() {
                return Err("a scriptlet needs a file name".into());
            }
            if file.chars().count() > MAX_SCRIPTLET_NAME {
                return Err(format!("scriptlet names are at most {MAX_SCRIPTLET_NAME} characters"));
            }
            if file.chars().any(char::is_control) {
                return Err("scriptlet names are one line of text".into());
            }
            if out.contains(&file) {
                return Err(format!("{file} is in the chain twice"));
            }
            out.push(file);
        }
        self.chain = out;
        Ok(())
    }

    pub fn chain(&self) -> &[String] {
        &self.chain
    }

    /// The library, sorted by file name.
    pub fn infos(&self) -> Vec<ScriptletInfo> {
        self.scriptlets
            .values()
            .map(|s| ScriptletInfo {
                file: s.file.clone(),
                name: s.manifest.name.clone(),
                description: s.manifest.description.clone(),
                author: s.manifest.author.clone(),
                version: s.manifest.version.clone(),
                status: s.status.clone(),
                log: s.log.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default(),
            })
            .collect()
    }

    /// Runs one MIDI message through the chain, in order; each scriptlet gets
    /// the events the one before it returned. One deadline covers the whole
    /// chain, so its length cannot multiply the time a message takes. A
    /// scriptlet that fails is stopped (its status says why) and the events so
    /// far carry on to the rest; a stopped one is bypassed, its input passing
    /// unchanged, so it never blackholes MIDI.
    pub fn process(&mut self, msg: &MidiMessage) -> Vec<MidiMessage> {
        self.reload_if_stale(Instant::now());
        let now = Instant::now();
        if now.duration_since(self.busy_window) >= Duration::from_secs(1) {
            (self.busy_window, self.busy) = (now, Duration::ZERO);
        }
        let deadline = now + CALL_BUDGET;
        let until = deadline.saturating_duration_since(self.epoch).as_nanos() as u64;
        let mut events = vec![msg.clone()];
        'chain: for file in self.chain.clone() {
            if Instant::now() >= deadline {
                break;
            }
            let Some(s) = self.scriptlets.get_mut(&file) else { continue };
            if !s.running() {
                continue;
            }
            let mut next = Vec::new();
            for e in &events {
                if Instant::now() >= deadline || next.len() >= MAX_OUTPUTS {
                    break;
                }
                let started = Instant::now();
                let r = s.run(e, until);
                self.busy += started.elapsed();
                match r {
                    Ok(mut out) => {
                        if self.busy > BUSY_BUDGET {
                            s.stop(format!("the scriptlet used more than {} ms of a second", BUSY_BUDGET.as_millis()));
                            break 'chain;
                        }
                        next.append(&mut out);
                    }
                    Err(reason) => {
                        s.stop(reason);
                        break;
                    }
                }
            }
            events = next;
            if events.is_empty() {
                break;
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(n: u8) -> MidiMessage {
        MidiMessage { device: "Pad".into(), bytes: vec![0x90, n, 100] }
    }

    fn cc(cc: u8, value: u8) -> MidiMessage {
        MidiMessage { device: "Pad".into(), bytes: vec![0xB0, cc, value] }
    }

    /// The library inside a test's folder: a new folder, so examples appear.
    fn library(dir: &Path) -> PathBuf {
        dir.join("library")
    }

    fn write(dir: &Path, file: &str, source: &str) {
        std::fs::create_dir_all(library(dir)).unwrap();
        std::fs::write(library(dir).join(file), source).unwrap();
    }

    fn host(dir: &Path, chain: &[&str]) -> ScriptletHost {
        let mut h = ScriptletHost::new();
        h.open(&library(dir)).unwrap();
        h.set_chain(chain.iter().map(|s| s.to_string()).collect()).unwrap();
        h
    }

    fn notes(out: &[MidiMessage]) -> Vec<u8> {
        out.iter().map(|m| m.bytes[1]).collect()
    }

    #[test]
    fn an_example_library_is_made_and_a_passthrough_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = ScriptletHost::new();
        h.open(&library(dir.path())).unwrap();
        let files: Vec<String> = h.infos().into_iter().map(|s| s.file).collect();
        assert_eq!(files, ["filter.luau", "transpose.luau"]);
        assert!(h.infos().iter().all(|s| s.status == ScriptletStatus::Running));
        write(dir.path(), "pass.luau", "return { name = 'Pass', process = function(e) return { e } end }");
        h.reload();
        h.set_chain(vec!["pass.luau".into()]).unwrap();
        let out = h.process(&note(60));
        assert_eq!(out, [note(60)]);
        assert_eq!(h.process(&cc(7, 1)), [cc(7, 1)], "CCs pass too");
        let other = MidiMessage { device: "Pad".into(), bytes: vec![0xF8] };
        assert_eq!(h.process(&other), [other], "and everything else, bytes kept");
    }

    #[test]
    fn the_transpose_example_moves_notes_by_its_control() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = host(dir.path(), &["transpose.luau"]);
        assert_eq!(notes(&h.process(&note(60))), [60], "no offset yet");
        assert!(h.process(&cc(20, 64 + 12)).is_empty(), "the control itself is consumed");
        assert_eq!(notes(&h.process(&note(60))), [72]);
        assert_eq!(notes(&h.process(&note(120))), [127], "kept in range");
        h.process(&cc(20, 64 - 24));
        assert_eq!(notes(&h.process(&note(10))), [0]);
    }

    #[test]
    fn the_filter_example_drops_notes_below_its_floor() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = host(dir.path(), &["filter.luau"]);
        assert!(h.process(&note(35)).is_empty(), "below 36");
        assert_eq!(notes(&h.process(&note(36))), [36]);
        h.process(&cc(21, 60));
        assert!(h.process(&note(59)).is_empty());
        assert_eq!(notes(&h.process(&note(60))), [60]);
    }

    #[test]
    fn the_chain_runs_in_order() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "up.luau",
            "return { process = function(e) if e.kind == 'note_on' then e.number = e.number + 12 end return { e } end }",
        );
        write(
            dir.path(),
            "floor.luau",
            "return { process = function(e) if e.number < 65 then return {} end return { e } end }",
        );
        let mut h = host(dir.path(), &["up.luau", "floor.luau"]);
        assert_eq!(notes(&h.process(&note(55))), [67], "55 is raised to 67, then kept");
        h.set_chain(vec!["floor.luau".into(), "up.luau".into()]).unwrap();
        assert!(h.process(&note(55)).is_empty(), "55 is dropped first");
        assert_eq!(notes(&h.process(&note(66))), [78], "66 passes the floor, then is raised");
    }

    #[test]
    fn a_failing_scriptlet_passes_nothing_and_does_not_stop_the_others() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "boom.luau", "return { process = function(e) error('boom') end }");
        write(dir.path(), "pass.luau", "return { process = function(e) return { e } end }");
        let mut h = host(dir.path(), &["boom.luau", "pass.luau"]);
        assert!(h.process(&note(60)).is_empty(), "the failing one passes nothing, so the next gets nothing");
        let boom = h.infos().into_iter().find(|s| s.file == "boom.luau").unwrap();
        assert!(matches!(&boom.status, ScriptletStatus::Stopped(why) if why.contains("boom")), "{:?}", boom.status);
        assert!(!boom.log.is_empty(), "reported in its log too");
        // MIDI carries on: another chain still runs.
        h.set_chain(vec!["pass.luau".into()]).unwrap();
        assert_eq!(notes(&h.process(&note(61))), [61]);
        assert_eq!(notes(&h.process(&note(62))), [62]);
    }

    #[test]
    fn a_failing_scriptlet_loads_again_when_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "bad.luau", "return {");
        let mut h = host(dir.path(), &["bad.luau"]);
        assert!(matches!(h.infos()[0].status, ScriptletStatus::Stopped(_)));
        write(dir.path(), "bad.luau", "return { process = function(e) return { e } end }");
        h.reload();
        assert_eq!(h.infos()[0].status, ScriptletStatus::Running);
        assert_eq!(notes(&h.process(&note(60))), [60]);
    }

    #[test]
    fn a_changed_file_is_picked_up_while_midi_flows() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "up.luau", "return { process = function(e) e.number = e.number + 12 return { e } end }");
        let mut h = host(dir.path(), &["up.luau"]);
        assert_eq!(notes(&h.process(&note(60))), [72]);
        write(dir.path(), "up.luau", "return { process = function(e) e.number = e.number + 24 return { e } end }");
        assert_eq!(notes(&h.process(&note(60))), [72], "not checked again yet");
        h.reload_if_stale(Instant::now() + RELOAD);
        assert_eq!(notes(&h.process(&note(60))), [84], "the new source runs");
        assert_eq!(h.infos()[0].status, ScriptletStatus::Running);
    }

    #[test]
    fn a_removed_file_leaves_the_chain_but_stops_running() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "up.luau", "return { process = function(e) e.number = e.number + 12 return { e } end }");
        let mut h = host(dir.path(), &["up.luau"]);
        std::fs::remove_file(library(dir.path()).join("up.luau")).unwrap();
        h.reload();
        assert!(h.infos().is_empty());
        assert_eq!(h.chain(), ["up.luau"], "the chain is kept");
        assert_eq!(notes(&h.process(&note(60))), [60], "skipped: the event passes unchanged");
    }

    #[test]
    fn a_runaway_scriptlet_is_stopped_without_hanging_midi() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "loop.luau", "return { process = function(e) while true do end end }");
        let mut h = host(dir.path(), &["loop.luau"]);
        let started = Instant::now();
        assert!(h.process(&note(60)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
        let info = &h.infos()[0];
        assert!(matches!(&info.status, ScriptletStatus::Stopped(why) if why.contains("too long")), "{:?}", info.status);
        assert_eq!(notes(&h.process(&note(61))), [61], "not called again: bypassed, MIDI carries on");
    }

    #[test]
    fn the_examples_keep_note_offs_paired() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = host(dir.path(), &["transpose.luau"]);
        h.process(&cc(20, 64 + 12));
        assert_eq!(notes(&h.process(&note(60))), [72]);
        h.process(&cc(20, 64 - 24)); // the control moves between the on and the off
        let off = MidiMessage { device: "Pad".into(), bytes: vec![0x80, 60, 0] };
        assert_eq!(h.process(&off)[0].bytes[1], 72, "the off follows its on, not the new offset");

        let dir = tempfile::tempdir().unwrap();
        let mut h = host(dir.path(), &["filter.luau"]);
        h.process(&cc(21, 60));
        assert!(h.process(&note(59)).is_empty(), "below the floor");
        h.process(&cc(21, 0)); // the floor drops
        let off = MidiMessage { device: "Pad".into(), bytes: vec![0x80, 59, 0] };
        assert_eq!(h.process(&off).len(), 1, "a note-off always passes");
    }

    #[test]
    fn a_stopped_scriptlet_is_bypassed_not_a_blackhole() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "boom.luau", "return { process = function(e) error('boom') end }");
        write(dir.path(), "pass.luau", "return { process = function(e) return { e } end }");
        let mut h = host(dir.path(), &["boom.luau", "pass.luau"]);
        assert!(h.process(&note(60)).is_empty(), "the failing one passes nothing on its own event");
        assert_eq!(notes(&h.process(&note(61))), [61], "once stopped it is bypassed: MIDI keeps flowing");
    }

    #[test]
    fn a_broken_chained_file_recovers_in_place_when_fixed() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "up.luau", "return { process = function(e) e.number = e.number + 12 return { e } end }");
        write(dir.path(), "pass.luau", "return { process = function(e) return { e } end }");
        let mut h = host(dir.path(), &["up.luau", "pass.luau"]);
        assert_eq!(notes(&h.process(&note(60))), [72]);
        write(dir.path(), "up.luau", "return { process = function(e) error('broken') end }");
        h.reload_if_stale(Instant::now() + RELOAD);
        assert!(h.process(&note(60)).is_empty());
        let up = h.infos().into_iter().find(|s| s.file == "up.luau").unwrap();
        assert!(matches!(up.status, ScriptletStatus::Stopped(_)), "{:?}", up.status);
        write(dir.path(), "up.luau", "return { process = function(e) e.number = e.number + 24 return { e } end }");
        h.reload_if_stale(Instant::now() + RELOAD);
        assert_eq!(notes(&h.process(&note(60))), [84], "the fixed file runs again, chain unchanged");
    }

    #[test]
    fn a_multiplying_chain_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let many = "return { process = function(e) local out = {} for i = 1, 500 do out[i] = e end return out end }";
        write(dir.path(), "a.luau", many);
        write(dir.path(), "b.luau", many);
        let mut h = host(dir.path(), &["a.luau", "b.luau"]);
        let started = Instant::now();
        let out = h.process(&note(60));
        assert_eq!(out.len(), MAX_OUTPUTS, "one message never becomes more than the cap");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(h.infos()[0].status, ScriptletStatus::Running, "capping is not a failure");
    }

    #[test]
    fn a_hostile_device_name_is_truncated() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "big.luau",
            "return { process = function(e) e.device = string.rep('x', 100000) return { e } end }",
        );
        let mut h = host(dir.path(), &["big.luau"]);
        assert_eq!(h.process(&note(60))[0].device.chars().count(), MAX_DEVICE);
    }

    #[test]
    fn one_deadline_covers_the_whole_chain() {
        let dir = tempfile::tempdir().unwrap();
        let busy = "return { process = function(e) local t = os.clock() while os.clock() - t < 0.015 do end return { e } end }";
        let files: Vec<String> = (0..64).map(|i| format!("busy{i}.luau")).collect();
        for file in &files {
            write(dir.path(), file, busy);
        }
        let chain: Vec<&str> = files.iter().map(String::as_str).collect();
        let mut h = host(dir.path(), &chain);
        let started = Instant::now();
        h.process(&note(60));
        // Per-scriptlet budgets would be 64 x 15 ms; one chain deadline is not.
        assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
        assert!(h
            .infos()
            .iter()
            .any(|s| matches!(&s.status, ScriptletStatus::Stopped(why) if why.contains("too long"))));
    }

    #[test]
    fn a_single_event_with_only_fields_set_is_one_event() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "n.luau", "return { process = function(e) return { number = 60 } end }");
        let mut h = host(dir.path(), &["n.luau"]);
        assert_eq!(h.process(&note(50)), [note(60)], "a lone table is one event, other fields kept");
        write(dir.path(), "drop.luau", "return { process = function(e) return {} end }");
        h.reload();
        h.set_chain(vec!["drop.luau".into()]).unwrap();
        assert!(h.process(&note(50)).is_empty(), "an empty table still drops it");
    }

    #[test]
    fn a_huge_error_is_cut_like_a_log_line() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "big.luau", "return { process = function(e) error(string.rep('x', 100000)) end }");
        let mut h = host(dir.path(), &["big.luau"]);
        h.process(&note(60));
        let info = &h.infos()[0];
        let ScriptletStatus::Stopped(why) = &info.status else { panic!("{:?}", info.status) };
        assert!(why.chars().count() <= crate::LOG_LINE_BYTES + 1, "{}", why.chars().count());
        assert!(why.ends_with('…'));
    }

    #[test]
    fn deleted_examples_stay_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = ScriptletHost::new();
        h.open(&library(dir.path())).unwrap();
        assert_eq!(h.infos().len(), EXAMPLES.len());
        for (name, _) in EXAMPLES {
            std::fs::remove_file(library(dir.path()).join(name)).unwrap();
        }
        let mut again = ScriptletHost::new();
        again.open(&library(dir.path())).unwrap();
        assert!(again.infos().is_empty(), "an existing folder is left as it is");
    }

    #[test]
    fn events_can_be_split_dropped_or_added() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "echo.luau",
            "return { process = function(e)
                if e.kind == 'note_on' then
                    local off = { device = e.device, channel = e.channel, kind = 'note_off', number = e.number, value = 0 }
                    return { e, off }
                end
                if e.kind == 'cc' and e.number == 1 then return {} end
                return { e }
            end }",
        );
        let mut h = host(dir.path(), &["echo.luau"]);
        let out = h.process(&note(60));
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].bytes, [0x80, 60, 0]);
        assert!(h.process(&cc(1, 5)).is_empty());
        assert_eq!(h.process(&cc(2, 5)).len(), 1);
        assert_eq!(out[0].device, "Pad", "fields left out keep the incoming ones");
    }

    #[test]
    fn a_bad_return_is_reported_and_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "bad.luau", "return { process = function(e) return 42 end }");
        let mut h = host(dir.path(), &["bad.luau"]);
        assert!(h.process(&note(60)).is_empty());
        assert!(matches!(&h.infos()[0].status, ScriptletStatus::Stopped(why) if why.contains("list of events")));
    }

    #[test]
    fn the_manifest_names_it_and_the_chain_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "anon.luau",
            "return { description = 'd', author = 'a', version = '2', process = function(e) return { e } end }",
        );
        let mut h = ScriptletHost::new();
        h.open(&library(dir.path())).unwrap();
        let info = h.infos().into_iter().find(|s| s.file == "anon.luau").unwrap();
        assert_eq!(
            (info.name.as_str(), info.description.as_str(), info.author.as_str(), info.version.as_str()),
            ("anon", "d", "a", "2")
        );
        assert_eq!(h.set_chain(vec![" ".into()]), Err("a scriptlet needs a file name".into()));
        assert_eq!(h.set_chain(vec!["a".into(), "a".into()]), Err("a is in the chain twice".into()));
        assert_eq!(h.set_chain(vec!["a\nb".into()]), Err("scriptlet names are one line of text".into()));
        let many: Vec<String> = (0..=MAX_SCRIPTLET_CHAIN).map(|i| format!("{i}.luau")).collect();
        assert_eq!(h.set_chain(many), Err(format!("the scriptlet chain is at most {MAX_SCRIPTLET_CHAIN} long")));
        let long = format!("{}.luau", "n".repeat(MAX_SCRIPTLET_NAME));
        assert!(h.set_chain(vec![long]).unwrap_err().contains("at most"));
        h.set_chain(vec!["later.luau".into()]).unwrap();
        assert_eq!(h.chain(), ["later.luau".to_string()], "a file that is not there yet can be chained");
    }

    #[test]
    fn logs_are_kept_per_scriptlet() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "talk.luau", "return { process = function(e) print('got', e.number) return { e } end }");
        let mut h = host(dir.path(), &["talk.luau"]);
        h.process(&note(7));
        assert_eq!(h.infos()[0].log, ["got\t7"]);
    }
}
