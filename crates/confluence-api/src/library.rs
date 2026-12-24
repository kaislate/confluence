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
/// The folder with the plugins' photos, next to `library.json`.
pub const PHOTOS_DIR: &str = "plugin-photos";
/// No photo is wider or higher than this, in pixels.
pub const MAX_PHOTO: u32 = 1024;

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

/// The photo of one plugin in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPhoto {
    /// As in [`PluginInfo::id`](crate::PluginInfo::id).
    pub id: String,
    /// Another one for every photo taken; 0: there is none.
    pub stamp: u64,
    /// Why there is none, when one was asked for since the engine started.
    pub missed: Option<String>,
}

/// What a plugin's photo is found by: the same for each spelling of its path
/// (case, slashes) and in every version.
pub fn photo_key(path: &str, id: &str) -> u128 {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let path = path.chars().flat_map(char::to_lowercase).map(|c| if c == '/' { '\\' } else { c });
    let mut h = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128;
    let mut utf8 = [0; 4];
    for c in path.chain(['\0']).chain(id.chars()) {
        for b in c.encode_utf8(&mut utf8).bytes() {
            // FNV-1a.
            h = (h ^ u128::from(b)).wrapping_mul(0x0100_0000_0000_0000_0000_013b);
        }
    }
    h
}

/// The name of a photo's file in [`PHOTOS_DIR`].
pub fn photo_file(key: u128) -> String {
    format!("{key:032x}.png")
}

/// The key of the photo in the file `name`.
pub fn photo_key_of(name: &str) -> Option<u128> {
    let hex = name.strip_suffix(".png").filter(|h| h.len() == 32)?;
    u128::from_str_radix(hex, 16).ok()
}

/// Where a VST3 bundle has a picture of its class `id` made by its maker, the
/// sharper one first. The files need not be there.
pub fn snapshot_files(path: &str, id: &str) -> Vec<std::path::PathBuf> {
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    let bundle = std::path::Path::new(path)
        .ancestors()
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3")))
        .last();
    let Some(bundle) = bundle.filter(|_| plain) else { return Vec::new() };
    let dir = bundle.join("Contents").join("Resources").join("Snapshots");
    ["_snapshot_2.0x.png", "_snapshot.png"].map(|end| dir.join(format!("{id}{end}"))).to_vec()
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
    /// One for each plugin a scan found in it.
    pub photos: Vec<PluginPhoto>,
}

impl LibraryPlugin {
    /// Its plugins that could be photographed and have not been.
    pub fn without_photo(&self) -> impl Iterator<Item = &PluginPhoto> {
        let ready = self.keep == Keep::Kept && matches!(self.scan, FileScan::Done(_));
        self.photos.iter().filter(move |p| ready && p.stamp == 0)
    }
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
    /// The folder the photos are in, on the engine's computer; empty: none are kept.
    pub photos_dir: String,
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
    /// Photos being taken on request.
    pub photographing: Option<LibraryWork>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photos_name_is_the_same_everywhere_and_for_every_spelling_of_its_path() {
        let key = photo_key(r"C:\VST3\Verb.vst3", "ABC");
        // Names on disk: this number must never change.
        assert_eq!(photo_file(key), "3862dd28853f4977e7489b0fb1ab8f0d.png");
        assert_eq!(photo_key("c:/vst3/verb.VST3", "ABC"), key);
        assert_eq!(photo_key(r"\\?\C:\VST3\Verb.vst3", "ABC"), key);
        for (path, id) in [(r"C:\VST3\Verb.vst3", "abc"), (r"C:\VST3\Verb2.vst3", "ABC"), (r"C:\VST3\Verb.vst3A", "BC")]
        {
            assert_ne!(photo_key(path, id), key, "{path} {id}");
        }
        assert_eq!(photo_key_of(&photo_file(key)), Some(key));
        for other in ["readme.txt", "abc.png", "library.json"] {
            assert_eq!(photo_key_of(other), None);
        }
    }

    #[test]
    fn a_bundles_own_snapshots_are_named_by_its_class() {
        let id = "84E8DE5F92554F5396FAE4133C935A18";
        let dir = std::path::Path::new("C:/VST3/Verb.vst3/Contents/Resources/Snapshots");
        let want = vec![dir.join(format!("{id}_snapshot_2.0x.png")), dir.join(format!("{id}_snapshot.png"))];
        assert_eq!(snapshot_files("C:/VST3/Verb.vst3", id), want);
        assert_eq!(snapshot_files("C:/VST3/Verb.vst3/Contents/x86_64-win/Verb.vst3", id), want, "from its module");
        assert!(snapshot_files("C:/CLAP/Verb.clap", id).is_empty());
        assert!(snapshot_files("C:/VST3/Verb.vst3", "../../x").is_empty(), "only a class id is looked for");
    }

    #[test]
    fn only_kept_and_scanned_plugins_wait_for_a_photo() {
        let photo = |id: &str, stamp| PluginPhoto { id: id.into(), stamp, missed: None };
        let mut p = LibraryPlugin {
            scan: FileScan::Done(2),
            photos: vec![photo("a", 0), photo("b", 7)],
            ..LibraryPlugin::default()
        };
        assert_eq!(p.without_photo().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["a"]);
        p.keep = Keep::Resting;
        assert_eq!(p.without_photo().count(), 0);
    }
}
