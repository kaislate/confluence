//! The plugin library: every plugin file on this PC, known without running any
//! of its code, and which of them the user keeps. Only kept files are scanned
//! and offered; a resting one is never opened by the library.
//!
//! The library is asked for with [`Command::GetLibrary`](crate::Command::GetLibrary);
//! the state only carries [`LibraryStatus`], whose `revision` says when to ask again.

use serde::{Deserialize, Serialize};

/// Most plugin files the library holds.
pub const MAX_LIBRARY: usize = 8_000;
/// Most shelves, and the longest shelf name in characters.
pub const MAX_SHELVES: usize = 64;
pub const MAX_SHELF_NAME: usize = 40;
/// Most folders of music projects.
pub const MAX_PROJECT_FOLDERS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginFormat {
    #[default]
    Clap,
    Vst3,
}

impl PluginFormat {
    pub fn label(self) -> &'static str {
        match self {
            PluginFormat::Clap => "CLAP",
            PluginFormat::Vst3 => "VST3",
        }
    }
}

/// What the user wants of a plugin file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Keep {
    /// Scanned and offered.
    #[default]
    Kept,
    /// Never opened, never offered.
    Resting,
    /// Waiting for a choice: not scanned until then.
    Undecided,
}

/// What becomes of a plugin installed later, once a first choice was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NewPlugins {
    /// They wait, unscanned.
    #[default]
    Ask,
    /// Kept when another plugin of that maker is kept, else they wait.
    KeepKnownMakers,
    KeepAll,
}

/// Whether a file was scanned.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileScan {
    /// Not kept, so not scanned.
    #[default]
    No,
    /// Kept, and its turn is still to come.
    Waiting,
    /// It holds this many plugins.
    Done(u32),
    /// Why it cannot be used.
    Failed(String),
}

/// One plugin file: what is known about it without running it, what the user
/// chose, and how much their projects use it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPlugin {
    /// As in [`PluginInfo::path`](crate::PluginInfo::path).
    pub path: String,
    pub name: String,
    /// Empty when nothing says.
    pub maker: String,
    pub version: String,
    pub format: PluginFormat,
    /// The folder it is in, below the plugin folder that was searched
    /// (`Vendor/Reverbs`); empty at its top.
    pub folder: String,
    /// The module's size in bytes, and when it was last written (Unix seconds).
    pub bytes: u64,
    pub modified: u64,
    /// What the plugin says it is, e.g. `Fx`, `Reverb`. Empty until known.
    pub kinds: Vec<String>,
    /// It says it is an instrument: it has no audio input.
    pub instrument: bool,
    pub keep: Keep,
    /// The user chose this, rather than a policy or the way it was before.
    pub decided: bool,
    pub star: bool,
    /// When it was first seen (Unix seconds); 0 for one that was there from
    /// the start.
    pub added: u64,
    pub scan: FileScan,
    /// How many projects use it, and when the latest was saved (Unix seconds).
    pub projects: u32,
    pub last_used: u64,
    /// Where the mix uses it now: `FX 1`, `Preset Warm`. Resting does not
    /// take it from there.
    pub in_use: Vec<String>,
}

/// A named selection of plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryShelf {
    pub name: String,
    /// Places in [`Library::plugins`], ascending.
    pub plugins: Vec<u32>,
}

/// What was learnt from the user's own project files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectsLearned {
    pub folders: Vec<String>,
    /// When it was read (Unix seconds); 0: never.
    pub at: u64,
    /// Project files read, and those that could not be.
    pub files: u32,
    pub unreadable: u32,
}

/// The reply to [`Command::GetLibrary`](crate::Command::GetLibrary).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub revision: u64,
    /// A first choice was made. Until then every plugin is kept.
    pub chosen: bool,
    pub new_plugins: NewPlugins,
    /// Sorted by name, then path.
    pub plugins: Vec<LibraryPlugin>,
    pub shelves: Vec<LibraryShelf>,
    pub learned: ProjectsLearned,
    /// Files the last look did not have to scan again, and how long that
    /// would have taken in milliseconds, going by earlier scans.
    pub unchanged: u32,
    pub saved_ms: u64,
}

/// Work that is under way.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryWork {
    pub done: u32,
    pub total: u32,
    /// What it is at now.
    pub name: String,
}

/// The library in the state: small, for every client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryStatus {
    /// Rises whenever [`Library`] would read differently.
    pub revision: u64,
    pub kept: u32,
    pub resting: u32,
    pub undecided: u32,
    pub failed: u32,
    pub scanning: Option<LibraryWork>,
    /// Project files being read.
    pub learning: Option<LibraryWork>,
}

/// A shelf's name as it is kept.
pub fn shelf_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a shelf needs a name".into());
    }
    if name.chars().count() > MAX_SHELF_NAME || name.chars().any(char::is_control) {
        return Err(format!("a shelf's name has at most {MAX_SHELF_NAME} plain characters"));
    }
    Ok(name.to_string())
}
