//! The plugin library: which plugin files there are, which of them the user
//! keeps, and what is in those. Files are found and described without running
//! them ([`census`]); only kept ones are opened, each in a helper process, and
//! what that finds is remembered on disk until the file changes.
//!
//! Loading a plugin into a chain goes by its path and does not come through
//! here: resting a plugin never takes it out of a mix.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use confluence_api::{
    shelf_name, FileScan, Keep, Library, LibraryPlugin, LibraryShelf, LibraryStatus, LibraryWork, NewPlugins,
    PluginInfo, ProjectsLearned, MAX_LIBRARY, MAX_PROJECT_FOLDERS, MAX_SHELVES,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::plugins::{describe_kinds, Described, NOT_STARTED, TOO_SLOW};

pub mod census;
mod pe;
pub mod photos;
pub mod projects;
mod watch;

pub use census::{stamp, Stamp};

/// The user's choices, next to `devices.json`.
pub const FILE: &str = "library.json";
/// What the files were found to hold. Can be deleted: it is found out again.
pub const SCANS_FILE: &str = "plugin-scans.json";

const FORMAT: u32 = 1;
/// How often the plugin folders are looked at again when nothing says that
/// they changed (a folder on a network drive, or behind a link, does not).
const RESCAN: Duration = Duration::from_secs(15 * 60);
/// Folders that could not be watched are looked at this often.
const RESCAN_UNWATCHED: Duration = Duration::from_secs(2 * 60);
/// How long the folders must have been quiet after a change: an installer
/// writes many files.
const SETTLE: Duration = Duration::from_secs(2);
/// The least time between two looks at folders that keep changing.
const LEAST: Duration = Duration::from_secs(20);
/// How often the watched folders are asked whether they changed.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// Scans are written down at least this often while there are more to come.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// Choices remembered for files that are gone (a drive that is not connected).
const MAX_CHOICES: usize = 2 * MAX_LIBRARY;

/// What the user wants of one file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Choice {
    keep: Keep,
    decided: bool,
    star: bool,
    added: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Choices {
    format: u32,
    chosen: bool,
    new_plugins: NewPlugins,
    files: BTreeMap<String, Choice>,
    shelves: Vec<(String, Vec<String>)>,
    learned: ProjectsLearned,
    /// By file: how many projects use it, and when the latest was saved.
    uses: BTreeMap<String, (u32, u64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Scan {
    plugins: Result<Vec<Described>, String>,
    took_ms: u64,
    /// Read from disk rather than found out by this engine.
    #[serde(skip)]
    remembered: bool,
}

/// What is known about a file at one stamp.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Known {
    stamp: Stamp,
    facts: census::Facts,
    #[serde(default)]
    scan: Option<Scan>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Scans {
    format: u32,
    files: BTreeMap<String, Known>,
}

struct Entry {
    path: PathBuf,
    folder: String,
    known: Known,
    /// A worker is at it.
    busy: bool,
}

#[derive(Default)]
struct Inner {
    /// Files there now, by path.
    files: BTreeMap<String, Entry>,
    choices: Choices,
    /// Scans of files that are not there now, kept in case they come back.
    absent: BTreeMap<String, Known>,
    revision: u64,
    /// The folders were looked at at least once.
    counted: bool,
    look_now: bool,
    scans_changed: bool,
    /// Scans finished since there was last nothing to do.
    done: u32,
    learning: Option<(LibraryWork, Arc<AtomicBool>)>,
    /// For the revision they were made at.
    listed: Option<(u64, Listed)>,
    photos: photos::Photos,
}

type Listed = (Vec<PluginInfo>, Vec<(String, String)>);

struct Shared {
    exe: PathBuf,
    dirs: Vec<PathBuf>,
    /// Where the two files are; `None` keeps nothing.
    store: Option<PathBuf>,
    inner: Mutex<Inner>,
    wake: Condvar,
    stop: AtomicBool,
    /// Held while writing, so a later state is never overwritten by an older.
    writing: Mutex<()>,
    /// Held while a photo takes its place.
    developing: Mutex<()>,
    photo_limit: Mutex<Duration>,
}

/// The library at work: looks at the plugin folders at start and when they change,
/// and scans what is kept and new or changed. Stops when dropped.
pub struct Scanner {
    shared: Arc<Shared>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many files are scanned at once: a few, so the audio keeps its cores.
fn workers() -> usize {
    match std::thread::available_parallelism().map_or(1, usize::from) {
        0..=3 => 1,
        4..=7 => 2,
        _ => 3,
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Written whole or not at all.
fn write<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| e.to_string())
}

impl Scanner {
    /// A library of the plugins in `dirs` that remembers nothing.
    pub fn start(exe: PathBuf, dirs: Vec<PathBuf>) -> Scanner {
        Scanner::open(exe, dirs, None).0
    }

    /// A library that keeps its two files in `store`, and a warning to show if
    /// they could not be read.
    pub fn open(exe: PathBuf, dirs: Vec<PathBuf>, store: Option<PathBuf>) -> (Scanner, Option<String>) {
        let mut warning = None;
        // Starts where no earlier engine's revisions were.
        let mut inner = Inner { revision: now() * 1000, ..Inner::default() };
        if let Some(dir) = &store {
            let path = dir.join(FILE);
            match read::<Choices>(&path) {
                Ok(Some(c)) if c.format <= FORMAT => inner.choices = c,
                Ok(None) => {}
                other => {
                    let why = other.err().unwrap_or_else(|| "it is from a newer version".into());
                    let aside = path.with_extension("json.unusable");
                    let kept = std::fs::rename(&path, &aside).is_ok();
                    let kept = if kept { format!("; it was put aside as {}", aside.display()) } else { String::new() };
                    warning = Some(format!("the plugin choices could not be read ({why}){kept}: all plugins are kept"));
                }
            }
            // Damaged scans are only scans to do again.
            if let Ok(Some(s)) = read::<Scans>(&dir.join(SCANS_FILE)) {
                if s.format == FORMAT {
                    inner.absent = s.files;
                    for k in inner.absent.values_mut() {
                        k.scan.iter_mut().for_each(|s| s.remembered = true);
                    }
                }
            }
        }
        let shared = Arc::new(Shared {
            exe,
            dirs,
            store,
            inner: Mutex::new(inner),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            writing: Mutex::new(()),
            developing: Mutex::new(()),
            photo_limit: Mutex::new(photos::LIMIT),
        });
        let spawn = |name: &str, work: fn(&Shared)| {
            let s = shared.clone();
            if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || work(&s)) {
                eprintln!("confluence-engine: warning: plugin scan not started: {e}");
            }
        };
        spawn("confluence-plugin-census", Shared::keep_counting);
        spawn("confluence-plugin-photos", Shared::keep_photographing);
        for _ in 0..workers() {
            spawn("confluence-plugin-scan", Shared::keep_scanning);
        }
        (Scanner { shared }, warning)
    }

    /// Rises with every change of what the library lists.
    pub fn revision(&self) -> u64 {
        lock(&self.shared.inner).revision
    }

    /// Kept plugins found (sorted by name), and kept files that failed: (path, why).
    pub fn list(&self) -> Listed {
        let mut s = lock(&self.shared.inner);
        if let Some((at, listed)) = &s.listed {
            if *at == s.revision {
                return listed.clone();
            }
        }
        let mut plugins = Vec::new();
        let mut bad = Vec::new();
        for (key, e) in &s.files {
            if s.choices.keep(key) != Keep::Kept {
                continue;
            }
            match e.known.scan.as_ref().map(|s| &s.plugins) {
                Some(Ok(list)) => plugins.extend(list.iter().map(|d| d.info.clone())),
                Some(Err(why)) => bad.push((key.clone(), why.clone())),
                None => {}
            }
        }
        plugins.sort_by_cached_key(|p: &PluginInfo| (p.name.to_lowercase(), p.id.clone()));
        s.listed = Some((s.revision, (plugins.clone(), bad.clone())));
        (plugins, bad)
    }

    pub fn status(&self) -> LibraryStatus {
        let s = lock(&self.shared.inner);
        let mut out = LibraryStatus { revision: s.revision, ..LibraryStatus::default() };
        let (mut left, mut at) = (0, None);
        for (key, e) in &s.files {
            match s.choices.keep(key) {
                Keep::Kept => {
                    out.kept += 1;
                    match &e.known.scan {
                        None => left += 1,
                        Some(s) if s.plugins.is_err() => out.failed += 1,
                        Some(_) => {}
                    }
                }
                Keep::Resting => out.resting += 1,
                Keep::Undecided => out.undecided += 1,
            }
            if e.busy {
                at = Some(&e.known.facts.name);
            }
        }
        out.scanning = (left > 0).then(|| LibraryWork {
            done: s.done,
            total: s.done + left,
            name: at.cloned().unwrap_or_default(),
        });
        out.learning = s.learning.as_ref().map(|(w, _)| w.clone());
        out.photographing = s.photos.work();
        out
    }

    /// The whole library. `in_use` says where the mix uses a file, by its path.
    pub fn library(&self, in_use: &HashMap<String, Vec<String>>) -> Library {
        let s = lock(&self.shared.inner);
        let makers = s.makers();
        let mut out = Library {
            revision: s.revision,
            chosen: s.choices.chosen,
            new_plugins: s.choices.new_plugins,
            learned: s.choices.learned.clone(),
            photos_dir: self.shared.photos_dir().map(|d| d.display().to_string()).unwrap_or_default(),
            ..Library::default()
        };
        for (key, e) in &s.files {
            let choice = s.choices.files.get(key).cloned().unwrap_or_default();
            let facts = &e.known.facts;
            let scan = e.known.scan.as_ref();
            let described = scan.and_then(|s| s.plugins.as_ref().ok());
            let said = census::kinds(described.into_iter().flatten().map(|d| d.kinds.clone()));
            let kinds = if said.is_empty() { facts.kinds.clone() } else { said };
            let only = described.and_then(|d| if let [d] = d.as_slice() { Some(&d.info) } else { None });
            let (projects, last_used) = s.choices.uses.get(key).copied().unwrap_or_default();
            if choice.keep == Keep::Kept {
                if let Some(scan) = scan.filter(|s| s.remembered) {
                    out.unchanged += 1;
                    out.saved_ms += scan.took_ms;
                }
            }
            out.plugins.push(LibraryPlugin {
                path: key.clone(),
                name: only.map(|p| p.name.trim()).filter(|n| !n.is_empty()).unwrap_or(&facts.name).to_string(),
                maker: makers.of(e),
                version: only.map(|p| p.version.trim()).filter(|v| !v.is_empty()).unwrap_or(&facts.version).to_string(),
                format: census::format_of(&e.path),
                folder: e.folder.clone(),
                bytes: e.known.stamp.bytes,
                modified: e.known.stamp.modified_ms / 1000,
                instrument: census::says_instrument(&kinds),
                kinds,
                keep: choice.keep,
                decided: choice.decided,
                star: choice.star,
                added: choice.added,
                photos: photos::of_file(&s.photos, key, e),
                scan: match scan.map(|s| &s.plugins) {
                    _ if choice.keep != Keep::Kept => FileScan::No,
                    None => FileScan::Waiting,
                    Some(Ok(list)) => FileScan::Done(list.len() as u32),
                    Some(Err(why)) => FileScan::Failed(why.clone()),
                },
                projects,
                last_used,
                in_use: in_use.get(key).cloned().unwrap_or_default(),
            });
        }
        out.plugins.sort_by_cached_key(|p| (p.name.to_lowercase(), p.path.clone()));
        let at: HashMap<&str, u32> = out.plugins.iter().enumerate().map(|(i, p)| (p.path.as_str(), i as u32)).collect();
        out.shelves = s
            .choices
            .shelves
            .iter()
            .map(|(name, paths)| {
                let mut plugins: Vec<u32> = paths.iter().filter_map(|p| at.get(p.as_str()).copied()).collect();
                plugins.sort_unstable();
                LibraryShelf { name: name.clone(), plugins }
            })
            .collect();
        out
    }

    /// Changes the choices with `change` and writes them down.
    fn choose(&self, change: impl FnOnce(&mut Inner) -> Result<(), String>) -> Result<(), String> {
        {
            let mut s = lock(&self.shared.inner);
            change(&mut s)?;
            s.revision += 1;
        }
        self.shared.wake.notify_all();
        self.shared.save_choices().map_err(|e| format!("applied but not saved: {e}"))
    }

    /// Keeps, rests or sets back files. The first choice ever makes what is
    /// there now the user's own set: only what comes later is new.
    pub fn choose_plugins(&self, choices: &[(String, Keep)]) -> Result<(), String> {
        if choices.len() > MAX_LIBRARY {
            return Err("that is more plugins than the library holds".into());
        }
        self.choose(|s| {
            if !choices.iter().any(|(p, _)| s.files.contains_key(p)) {
                return Err("none of these plugins is in the library".into());
            }
            if !s.choices.chosen {
                s.choices.chosen = true;
                for key in s.files.keys() {
                    s.choices.files.entry(key.clone()).or_default();
                }
            }
            for (path, keep) in choices {
                if s.files.contains_key(path) {
                    let c = s.choices.files.entry(path.clone()).or_default();
                    (c.keep, c.decided) = (*keep, *keep != Keep::Undecided);
                }
            }
            Ok(())
        })
    }

    pub fn star(&self, paths: &[String], on: bool) -> Result<(), String> {
        self.choose(|s| {
            for p in paths.iter().filter(|p| s.files.contains_key(*p)) {
                s.choices.files.entry(p.clone()).or_default().star = on;
            }
            Ok(())
        })
    }

    pub fn set_new_plugins(&self, policy: NewPlugins) -> Result<(), String> {
        self.choose(|s| {
            s.choices.new_plugins = policy;
            Ok(())
        })
    }

    pub fn put_shelf(&self, name: &str, paths: &[String]) -> Result<(), String> {
        let name = shelf_name(name)?;
        self.choose(|s| {
            let mut seen = HashSet::new();
            let paths: Vec<String> =
                paths.iter().filter(|p| s.files.contains_key(*p) && seen.insert(*p)).cloned().collect();
            let shelves = &mut s.choices.shelves;
            let full = shelves.len() >= MAX_SHELVES;
            match shelves.iter_mut().find(|(n, _)| n.to_lowercase() == name.to_lowercase()) {
                Some(shelf) => *shelf = (name, paths),
                None if full => {
                    return Err(format!("there are {MAX_SHELVES} shelves already"));
                }
                None => shelves.push((name, paths)),
            }
            Ok(())
        })
    }

    pub fn delete_shelf(&self, name: &str) -> Result<(), String> {
        let name = shelf_name(name)?.to_lowercase();
        self.choose(|s| {
            let before = s.choices.shelves.len();
            s.choices.shelves.retain(|(n, _)| n.to_lowercase() != name);
            if s.choices.shelves.len() == before {
                Err("there is no such shelf".into())
            } else {
                Ok(())
            }
        })
    }

    /// Scans the kept files among `paths` again; with none, looks at the
    /// plugin folders now.
    pub fn rescan(&self, paths: &[String]) {
        {
            let mut s = lock(&self.shared.inner);
            if paths.is_empty() {
                s.look_now = true;
            }
            for p in paths {
                if s.choices.keep(p) == Keep::Kept {
                    if let Some(e) = s.files.get_mut(p) {
                        e.known.scan = None;
                    }
                }
            }
            s.revision += 1;
        }
        self.shared.wake.notify_all();
    }

    /// Reads the projects in `folders` in the background.
    pub fn learn(&self, folders: &[String]) -> Result<(), String> {
        if folders.is_empty() || folders.len() > MAX_PROJECT_FOLDERS {
            return Err(format!("name 1 to {MAX_PROJECT_FOLDERS} folders of projects"));
        }
        for f in folders {
            let p = Path::new(f);
            if !p.is_absolute() || !p.is_dir() {
                return Err(format!("{f} is not a folder on this computer"));
            }
        }
        let (stop, installed) = {
            let mut s = lock(&self.shared.inner);
            if s.learning.is_some() {
                return Err("projects are being read already".into());
            }
            if !s.counted {
                return Err("the plugin folders are still being looked at; try again in a moment".into());
            }
            let stop = Arc::new(AtomicBool::new(false));
            s.learning = Some((LibraryWork::default(), stop.clone()));
            (stop, s.installed())
        };
        let shared = self.shared.clone();
        let folders = folders.to_vec();
        let work = move || {
            lower_this_thread();
            let (keys, installed): (Vec<_>, Vec<_>) = installed.into_iter().unzip();
            let dirs: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
            let learnt = projects::learn(&dirs, &installed, &stop, |done, total, name| {
                if shared.stop.load(Ordering::SeqCst) {
                    stop.store(true, Ordering::SeqCst);
                }
                if let Some((w, _)) = &mut lock(&shared.inner).learning {
                    *w = LibraryWork { done, total, name: census::clip(name, 80) };
                }
            });
            // Held from before anyone sees the result until it is saved, so that
            // a shutdown in between waits for it.
            let writing = lock(&shared.writing);
            {
                let mut s = lock(&shared.inner);
                s.learning = None;
                let Some(l) = learnt else { return };
                s.choices.learned = ProjectsLearned { folders, at: now(), files: l.files, unreadable: l.unreadable };
                s.choices.uses = keys.into_iter().zip(l.uses).filter(|(_, u)| u.0 > 0).collect();
                s.revision += 1;
            }
            if let Err(e) = shared.write_choices(&writing) {
                eprintln!("confluence-engine: warning: what projects use was not saved: {e}");
            }
        };
        std::thread::Builder::new().name("confluence-projects".into()).spawn(work).map(drop).map_err(|e| {
            lock(&self.shared.inner).learning = None;
            format!("projects could not be read: {e}")
        })
    }

    pub fn stop_learning(&self) {
        if let Some((_, stop)) = &lock(&self.shared.inner).learning {
            stop.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        drop(lock(&self.shared.writing));
    }
}

/// Reading projects gives way to everything else, on the disk as well.
fn lower_this_thread() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
    // SAFETY: the pseudo handle of this thread, which ends with its work.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

impl Choices {
    fn keep(&self, key: &str) -> Keep {
        self.files.get(key).map_or(Keep::Kept, |c| c.keep)
    }
}

/// One spelling of each maker's name, whichever source a file's came from.
struct Makers {
    /// What a scanned plugin of the same maker calls it, by the folded name
    /// its files give.
    said: HashMap<String, String>,
}

impl Makers {
    fn vendor(e: &Entry) -> Option<String> {
        let plugins = e.known.scan.as_ref()?.plugins.as_ref().ok()?;
        plugins.iter().map(|d| census::clean_maker(&d.info.vendor)).find(|v| !v.is_empty())
    }

    fn of(&self, e: &Entry) -> String {
        let own = Self::vendor(e).unwrap_or_else(|| e.known.facts.maker.clone());
        self.said.get(&own.to_lowercase()).cloned().unwrap_or(own)
    }
}

impl Inner {
    fn makers(&self) -> Makers {
        let mut votes: HashMap<String, BTreeMap<String, u32>> = HashMap::new();
        for e in self.files.values() {
            let maker = &e.known.facts.maker;
            let said = Makers::vendor(e).unwrap_or_else(|| maker.clone());
            if said.is_empty() {
                continue;
            }
            // A name also stands for itself, so spellings by case come together.
            for from in [maker, &said] {
                if !from.is_empty() {
                    *votes.entry(from.to_lowercase()).or_default().entry(said.clone()).or_default() += 1;
                }
            }
        }
        let most = |v: BTreeMap<String, u32>| v.into_iter().rev().max_by_key(|(_, n)| *n).map(|(name, _)| name);
        Makers { said: votes.into_iter().filter_map(|(k, v)| Some((k, most(v)?))).collect() }
    }

    fn installed(&self) -> Vec<(String, projects::Installed)> {
        let one = |(key, e): (&String, &Entry)| {
            let stem = e.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let mut names = vec![stem, e.known.facts.name.clone()];
            if let Some(Ok(list)) = e.known.scan.as_ref().map(|s| &s.plugins) {
                names.extend(list.iter().map(|d| d.info.name.clone()));
            }
            names.dedup();
            let file = e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (key.clone(), projects::Installed { format: census::format_of(&e.path), file, names })
        };
        self.files.iter().map(one).collect()
    }

    /// Gives files that are new their place, by the user's policy.
    fn welcome(&mut self, keys: &[String]) {
        if !self.choices.chosen {
            return;
        }
        let new: Vec<&String> = keys.iter().filter(|k| !self.choices.files.contains_key(*k)).collect();
        if new.is_empty() {
            return;
        }
        let makers = self.makers();
        let kept: HashSet<String> = self
            .files
            .iter()
            .filter(|(k, _)| self.choices.files.get(*k).is_some_and(|c| c.keep == Keep::Kept))
            .map(|(_, e)| makers.of(e).to_lowercase())
            .filter(|m| !m.is_empty())
            .collect();
        let added = now();
        for key in new {
            let known = || self.files.get(key).is_some_and(|e| kept.contains(&makers.of(e).to_lowercase()));
            let keep = match self.choices.new_plugins {
                NewPlugins::KeepAll => Keep::Kept,
                NewPlugins::KeepKnownMakers if known() => Keep::Kept,
                _ => Keep::Undecided,
            };
            self.choices.files.insert(key.clone(), Choice { keep, added, ..Choice::default() });
        }
        if self.choices.files.len() > MAX_CHOICES {
            let files = &self.files;
            self.choices.files.retain(|k, _| files.contains_key(k));
        }
    }

    /// The next kept file to scan, marked as being worked on.
    fn next(&mut self) -> Option<(String, PathBuf, Stamp)> {
        let choices = &self.choices;
        let (key, e) =
            self.files.iter_mut().find(|(k, e)| !e.busy && e.known.scan.is_none() && choices.keep(k) == Keep::Kept)?;
        e.busy = true;
        Some((key.clone(), e.path.clone(), e.known.stamp))
    }

    fn waiting(&self) -> bool {
        self.files.iter().any(|(k, e)| e.known.scan.is_none() && self.choices.keep(k) == Keep::Kept)
    }
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn save_choices(&self) -> Result<(), String> {
        self.write_choices(&lock(&self.writing))
    }

    /// As [`save_choices`](Self::save_choices), for who holds `writing`.
    fn write_choices(&self, _writing: &MutexGuard<'_, ()>) -> Result<(), String> {
        let Some(dir) = &self.store else { return Ok(()) };
        let mut c = lock(&self.inner).choices.clone();
        c.format = FORMAT;
        write(&dir.join(FILE), &c)
    }

    fn save_scans(&self) {
        let Some(dir) = &self.store else { return };
        let _writing = lock(&self.writing);
        let files = {
            let mut s = lock(&self.inner);
            if !std::mem::take(&mut s.scans_changed) {
                return;
            }
            let there = s.files.iter().map(|(k, e)| (k.clone(), e.known.clone()));
            let mut files: BTreeMap<String, Known> = there.collect();
            for (k, known) in s.absent.iter().take(MAX_LIBRARY) {
                files.entry(k.clone()).or_insert_with(|| known.clone());
            }
            files
        };
        let mut files = files;
        for k in files.values_mut() {
            // Says nothing about the plugin: tried again next time.
            if k.scan.as_ref().is_some_and(|s| s.plugins.as_ref().is_err_and(|e| e.contains(NOT_STARTED))) {
                k.scan = None;
            }
        }
        if let Err(e) = write(&dir.join(SCANS_FILE), &Scans { format: FORMAT, files }) {
            eprintln!("confluence-engine: warning: the plugin scans were not saved: {e}");
        }
    }

    /// Looks at the plugin folders when they change, and now and then.
    fn keep_counting(&self) {
        while !self.stopped() {
            // Watched before they are read, so no change falls in between.
            let mut watch = watch::Folders::new(&self.dirs);
            let began = Instant::now();
            self.count_photos();
            self.count();
            // However large the folders, looking takes a few percent at most.
            let least = LEAST.max(began.elapsed() * 50);
            let began = Instant::now();
            let last = began + if watch.all() { RESCAN } else { RESCAN_UNWATCHED };
            let mut changed: Option<Instant> = None;
            let mut s = lock(&self.inner);
            loop {
                let now = Instant::now();
                if watch.changed() {
                    changed = Some(now);
                }
                let due = changed.map_or(last, |c| (c + SETTLE).max(began + least).min(last));
                if self.stopped() || s.look_now || now >= due {
                    break;
                }
                let wait = due.saturating_duration_since(now).min(WATCH_EVERY);
                s = self.wake.wait_timeout(s, wait).unwrap_or_else(PoisonError::into_inner).0;
            }
            s.look_now = false;
        }
    }

    /// The census: what came, went or changed.
    fn count(&self) {
        let found = census::walk(&self.dirs);
        // What is known is taken over; only new and changed files are read.
        let mut entries: Vec<(String, census::Found, Option<Known>)> = {
            let s = lock(&self.inner);
            let known = |key: &str, stamp: Stamp| {
                let k = s.files.get(key).map(|e| &e.known).or_else(|| s.absent.get(key));
                k.filter(|k| k.stamp == stamp).cloned()
            };
            found
                .into_iter()
                .map(|f| {
                    let key = f.path.display().to_string();
                    let k = known(&key, f.stamp);
                    (key, f, k)
                })
                .collect()
        };
        let unread: Vec<&mut (String, census::Found, Option<Known>)> =
            entries.iter_mut().filter(|(_, _, k)| k.is_none()).collect();
        let changed = !unread.is_empty();
        let mut unread = unread;
        // Mostly waiting for the disk: a few at once.
        let share = unread.len().div_ceil(8).max(1);
        std::thread::scope(|scope| {
            for part in unread.chunks_mut(share) {
                scope.spawn(move || {
                    for (_, found, known) in part.iter_mut().map(|e| &mut **e) {
                        if self.stopped() {
                            return;
                        }
                        *known = Some(Known { stamp: found.stamp, facts: census::facts(found), scan: None });
                    }
                });
            }
        });
        if self.stopped() {
            return;
        }
        let new_choices = {
            let mut s = lock(&self.inner);
            let mut before = std::mem::take(&mut s.files);
            let mut came = Vec::new();
            for (key, f, known) in entries {
                let Some(mut known) = known else { continue };
                let old = before.remove(&key);
                let busy = old.as_ref().is_some_and(|e| e.busy);
                // A scan or a request to repeat one may have come meanwhile.
                if let Some(old) = old.filter(|e| e.known.stamp == known.stamp) {
                    known = old.known;
                } else {
                    came.push(key.clone());
                }
                s.absent.remove(&key);
                s.files.insert(key, Entry { path: f.path, folder: f.folder, known, busy });
            }
            let differs = !came.is_empty() || !before.is_empty() || !s.counted;
            s.absent.extend(before.into_iter().map(|(k, e)| (k, e.known)));
            let choices = s.choices.files.len();
            s.welcome(&came);
            s.counted = true;
            s.scans_changed |= changed;
            if differs {
                s.revision += 1;
            }
            s.choices.files.len() != choices
        };
        self.wake.notify_all();
        if new_choices {
            if let Err(e) = self.save_choices() {
                eprintln!("confluence-engine: warning: the plugin choices were not saved: {e}");
            }
        }
        self.save_scans();
    }

    /// Scans kept files one after another; sleeps while there are none.
    fn keep_scanning(&self) {
        let mut saved = Instant::now();
        while !self.stopped() {
            let next = {
                let mut s = lock(&self.inner);
                match s.next() {
                    Some(n) => n,
                    None => {
                        let _ = self.wake.wait_timeout(s, RESCAN);
                        continue;
                    }
                }
            };
            let (key, path, at) = next;
            let started = Instant::now();
            let mut plugins = describe_kinds(&self.exe, &path);
            // Its first start may set it up, and this computer may be busy.
            if plugins.as_ref().is_err_and(|e| e.contains(TOO_SLOW)) && !self.stopped() {
                plugins = describe_kinds(&self.exe, &path);
            }
            let scan = Scan { plugins, took_ms: started.elapsed().as_millis() as u64, remembered: false };
            let more = {
                let mut s = lock(&self.inner);
                if let Some(e) = s.files.get_mut(&key) {
                    e.busy = false;
                    if e.known.stamp == at {
                        e.known.scan = Some(scan);
                    }
                }
                s.revision += 1;
                s.scans_changed = true;
                let more = s.waiting();
                s.done = if more { s.done + 1 } else { 0 };
                more
            };
            if !more || saved.elapsed() > SAVE_EVERY {
                self.save_scans();
                saved = Instant::now();
            }
        }
    }
}
