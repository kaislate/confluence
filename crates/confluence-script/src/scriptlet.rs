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
//! budget; a scriptlet that fails passes nothing on and is reported, and the
//! rest of MIDI carries on.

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

/// Example scriptlets, written into the library folder when it has none
/// (a folder the user keeps scriptlets in is left alone).
pub const EXAMPLES: [(&str, &str); 2] = [("transpose.luau", TRANSPOSE), ("filter.luau", FILTER)];

const TRANSPOSE: &str = r#"-- A scriptlet: a small MIDI processor. It returns a table with its manifest
-- and its process function. process gets one event and returns a list of
-- events ({} drops it), so the chain passes them on in order.
local state = { semitones = 0 }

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
    if e.kind == "note_on" or e.kind == "note_off" then
      e.number = math.max(0, math.min(127, e.number + state.semitones))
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
    if (e.kind == "note_on" or e.kind == "note_off") and e.number < state.floor then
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
    epoch: Instant,
    /// Time used since `window` began (reset each second).
    used: Duration,
    window: Instant,
    stamp: Option<Stamp>,
}

impl Scriptlet {
    fn new(file: &str, log: Log, stamp: Option<Stamp>) -> Scriptlet {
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
            epoch: Instant::now(),
            used: Duration::ZERO,
            window: Instant::now(),
            stamp,
        }
    }

    fn arm(&self) {
        let until = self.epoch.elapsed() + CALL_BUDGET;
        self.deadline.store(until.as_nanos() as u64, Ordering::Relaxed);
    }

    fn stop(&mut self, why: String) {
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
        self.arm();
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
    fn run(&mut self, msg: &MidiMessage) -> Result<Vec<MidiMessage>, String> {
        if self.lua.is_none() || self.process.is_none() {
            return Ok(Vec::new());
        }
        self.arm();
        let started = Instant::now();
        let r = match (&self.lua, &self.process) {
            (Some(lua), Some(process)) => call_process(lua, process, msg),
            _ => Ok(Vec::new()),
        };
        if started.duration_since(self.window) >= Duration::from_secs(1) {
            (self.window, self.used) = (started, Duration::ZERO);
        }
        self.used += started.elapsed();
        let out = r.map_err(|e| e.to_string())?;
        if self.used > BUSY_BUDGET {
            return Err(format!("the scriptlet used more than {} ms of a second", BUSY_BUDGET.as_millis()));
        }
        Ok(out)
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
    // A single event table is accepted as well as a list of them.
    let kind: Value = t.get("kind")?;
    let bytes: Value = t.get("bytes")?;
    if !matches!(kind, Value::Nil) || !matches!(bytes, Value::Nil) {
        return Ok(vec![event_message(&t, msg)?]);
    }
    let mut out = Vec::new();
    for i in 1..=t.raw_len() {
        let Value::Table(e) = t.get::<Value>(i)? else {
            return Err(mlua::Error::runtime(format!("event {i} is not a table")));
        };
        out.push(event_message(&e, msg)?);
    }
    Ok(out)
}

/// The scriptlet library and the chain, by file name.
#[derive(Default)]
pub struct ScriptletHost {
    library: Option<PathBuf>,
    scriptlets: BTreeMap<String, Scriptlet>,
    chain: Vec<String>,
    /// When the library was last checked.
    scanned: Option<Instant>,
}

impl ScriptletHost {
    pub fn new() -> ScriptletHost {
        ScriptletHost::default()
    }

    /// Uses `dir` as the library folder: it is made (with the example
    /// scriptlets) the first time, then loaded. The chain is kept as it is.
    pub fn open(&mut self, dir: &Path) -> Result<(), String> {
        if self.library.as_deref() != Some(dir) {
            self.scriptlets.clear();
            self.scanned = None;
            self.library = Some(dir.to_path_buf());
        }
        if !dir.exists() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // An empty library gets the examples; one with scriptlets in it is
        // left as the user keeps it (deleted examples stay deleted).
        let empty = std::fs::read_dir(dir).map(|entries| {
            !entries.flatten().any(|e| {
                matches!(e.path().extension().and_then(|x| x.to_str()), Some(x) if x.eq_ignore_ascii_case("luau") || x.eq_ignore_ascii_case("lua"))
            })
        });
        if empty.unwrap_or(false) {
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
            let mut s = Scriptlet::new(&file, log, stamp);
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
    /// the events the one before it returned. A scriptlet that fails passes
    /// nothing on, is stopped (its status says why), and the rest of MIDI is
    /// untouched.
    pub fn process(&mut self, msg: &MidiMessage) -> Vec<MidiMessage> {
        self.reload_if_stale(Instant::now());
        let mut events = vec![msg.clone()];
        for file in self.chain.clone() {
            let Some(s) = self.scriptlets.get_mut(&file) else { continue };
            let mut next = Vec::new();
            for e in &events {
                match s.run(e) {
                    Ok(mut out) => next.append(&mut out),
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

    fn write(dir: &Path, file: &str, source: &str) {
        std::fs::write(dir.join(file), source).unwrap();
    }

    fn host(dir: &Path, chain: &[&str]) -> ScriptletHost {
        let mut h = ScriptletHost::new();
        h.open(dir).unwrap();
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
        h.open(dir.path()).unwrap();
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
        std::fs::remove_file(dir.path().join("up.luau")).unwrap();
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
        assert!(h.process(&note(61)).is_empty(), "not called again");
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
        h.open(dir.path()).unwrap();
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
