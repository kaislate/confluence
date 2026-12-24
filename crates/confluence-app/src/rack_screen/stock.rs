//! What the gallery offers: the built-in effects and the plugins the engine
//! found, how a search finds them, and what is remembered of their use.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use confluence_api::{Command, EffectSource, Keep, LibraryPlugin, PluginInfo, State};
use confluence_builtin::EffectInfo;
use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};

use super::Pick;
use crate::faces::picture::{maker_color, Portrait};
use crate::faces::plan::{self, Category};
use crate::library::{kind_by_name, kind_of, Kind};

/// How many effects "Recent" remembers.
const RECENTS: usize = 12;

/// What the gallery knows of the user's plugins beyond their names. Effects
/// are named by [`Item::key`].
///
/// [`LocalLibrary`] keeps it in the preferences; a plugin library that knows
/// more can stand in for it.
pub trait Library {
    /// Changes whenever anything below would answer differently.
    fn stamp(&self) -> u64;
    fn starred(&self, key: &str) -> bool;
    fn star(&mut self, key: &str, on: bool);
    /// The last effects added, newest first.
    fn recent(&self) -> Vec<String>;
    fn uses(&self, key: &str) -> u32;
    /// The effect was put into a rack.
    fn used(&mut self, key: &str);
    /// The user's own shelves: each a name and what is on it, by key or by
    /// file (all that is in it).
    fn shelves(&self) -> Vec<(String, Vec<String>)>;
    /// Whether the plugin is offered at all.
    fn offers(&self, _plugin: &PluginInfo) -> bool {
        true
    }
    /// What the plugin does.
    fn kind(&self, plugin: &PluginInfo) -> Kind {
        kind_by_name(&plugin.name)
    }
    /// How it stands with the photo of a plugin; `None`: none can be asked for.
    fn photo(&self, _key: &str) -> Option<Photo> {
        None
    }
    /// Has the plugin photographed.
    fn take_photo(&mut self, _key: &str) {}
    /// Whether there is a screen to choose plugins on.
    fn can_open(&self) -> bool {
        false
    }
    fn open_library(&mut self, _ctx: &egui::Context) {}
}

/// How it stands with a plugin's photo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Photo {
    /// There is none; why, if one was tried.
    Missing(Option<String>),
    /// It is about to be taken.
    Coming,
    Taken,
}

/// The library as the app keeps it by itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalLibrary {
    pub favourites: BTreeSet<String>,
    /// Newest first.
    pub recents: Vec<String>,
    pub uses: BTreeMap<String, u32>,
    pub shelves: BTreeMap<String, Vec<String>>,
}

impl Library for LocalLibrary {
    fn stamp(&self) -> u64 {
        let uses: u64 = self.uses.values().map(|n| u64::from(*n)).sum();
        // A star moved from one effect to another between two frames is the
        // only change this misses.
        (self.favourites.len() as u64) << 48 ^ (self.shelves.len() as u64) << 40 ^ uses
    }

    fn starred(&self, key: &str) -> bool {
        self.favourites.contains(key)
    }

    fn star(&mut self, key: &str, on: bool) {
        if on {
            self.favourites.insert(key.to_string());
        } else {
            self.favourites.remove(key);
        }
    }

    fn recent(&self) -> Vec<String> {
        self.recents.clone()
    }

    fn uses(&self, key: &str) -> u32 {
        self.uses.get(key).copied().unwrap_or(0)
    }

    fn used(&mut self, key: &str) {
        self.recents.retain(|k| k != key);
        self.recents.insert(0, key.to_string());
        self.recents.truncate(RECENTS);
        *self.uses.entry(key.to_string()).or_default() += 1;
    }

    fn shelves(&self) -> Vec<(String, Vec<String>)> {
        self.shelves.iter().map(|(n, k)| (n.clone(), k.clone())).collect()
    }
}

/// The plugin library's stars and shelves for plugins, the preferences' for
/// the built-in effects, and what was used from both.
pub struct Stock<'a> {
    local: &'a mut LocalLibrary,
    /// The engine's library, once it answered.
    library: Option<&'a confluence_api::Library>,
    by_file: HashMap<&'a str, &'a LibraryPlugin>,
    /// The engine keeps a library.
    known: bool,
    /// Photos are being taken.
    busy: bool,
    /// What to tell the engine.
    pub commands: Vec<Command>,
}

/// The file in a plugin's key; `None` for a built-in's.
fn file_of(key: &str) -> Option<&str> {
    key.rsplit_once('#').map(|(path, _)| path)
}

impl<'a> Stock<'a> {
    pub fn new(local: &'a mut LocalLibrary, library: Option<&'a confluence_api::Library>, known: bool) -> Stock<'a> {
        let by_file = library.iter().flat_map(|l| &l.plugins).map(|p| (p.path.as_str(), p)).collect();
        Stock { local, library, by_file, known, busy: false, commands: Vec::new() }
    }

    /// Whether the engine is taking photos now.
    pub fn photographing(self, busy: bool) -> Stock<'a> {
        Stock { busy, ..self }
    }

    fn entry(&self, key: &str) -> Option<&'a LibraryPlugin> {
        self.by_file.get(file_of(key)?).copied()
    }
}

impl Library for Stock<'_> {
    fn stamp(&self) -> u64 {
        self.local.stamp() ^ self.library.map_or(0, |l| l.revision.rotate_left(32) ^ stars(l))
    }

    fn starred(&self, key: &str) -> bool {
        self.entry(key).is_some_and(|p| p.star) || self.local.starred(key)
    }

    fn star(&mut self, key: &str, on: bool) {
        match self.entry(key) {
            Some(p) => {
                // One starred before there was a library has its star here.
                self.local.star(key, false);
                self.commands.push(Command::StarPlugins { paths: vec![p.path.clone()], on });
            }
            None => self.local.star(key, on),
        }
    }

    fn recent(&self) -> Vec<String> {
        self.local.recent()
    }

    fn uses(&self, key: &str) -> u32 {
        self.local.uses(key).saturating_add(self.entry(key).map_or(0, |p| p.projects))
    }

    fn used(&mut self, key: &str) {
        self.local.used(key);
    }

    fn shelves(&self) -> Vec<(String, Vec<String>)> {
        let mut out = self.local.shelves();
        if let Some(l) = self.library {
            for s in &l.shelves {
                let on = s.plugins.iter().filter_map(|i| l.plugins.get(*i as usize));
                out.push((s.name.clone(), on.map(|p| p.path.clone()).collect()));
            }
        }
        out
    }

    fn kind(&self, plugin: &PluginInfo) -> Kind {
        self.by_file.get(plugin.path.as_str()).map_or_else(|| kind_by_name(&plugin.name), |p| kind_of(p))
    }

    fn photo(&self, key: &str) -> Option<Photo> {
        let (_, id) = key.rsplit_once('#')?;
        let one = self.entry(key).filter(|p| p.keep == Keep::Kept)?;
        let photo = one.photos.iter().find(|p| p.id == id)?;
        Some(match photo.stamp {
            _ if self.busy => Photo::Coming,
            0 => Photo::Missing(photo.missed.clone()),
            _ => Photo::Taken,
        })
    }

    fn take_photo(&mut self, key: &str) {
        if let Some(p) = self.entry(key) {
            self.commands.push(Command::TakePhotos { paths: vec![p.path.clone()] });
        }
    }

    fn can_open(&self) -> bool {
        self.known
    }

    fn open_library(&mut self, ctx: &egui::Context) {
        crate::library::ask_open(ctx);
    }
}

fn stars(l: &confluence_api::Library) -> u64 {
    l.plugins
        .iter()
        .enumerate()
        .filter(|(_, p)| p.star)
        .fold(0, |h, (i, _)| h ^ (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// One effect the gallery offers.
#[derive(Clone, Copy)]
pub struct Item<'a> {
    pub what: What<'a>,
    pub name: &'a str,
    pub maker: &'a str,
    /// What it does, in a word or two.
    pub kind: &'static str,
    pub category: Option<Category>,
    pub accent: Color32,
}

#[derive(Clone, Copy)]
pub enum What<'a> {
    Builtin(&'static EffectInfo),
    Plugin(&'a PluginInfo),
}

fn plugin_key(path: &str, id: &str) -> String {
    format!("{path}#{id}")
}

/// The key of what an engine loads.
pub fn source_key(s: &EffectSource) -> String {
    match s {
        EffectSource::Builtin { name } => name.clone(),
        EffectSource::Plugin { path, plugin_id } => plugin_key(path, plugin_id),
    }
}

impl<'a> Item<'a> {
    fn builtin(e: &'static EffectInfo) -> Option<Item<'a>> {
        let p = plan::plan(e.name)?;
        let kind = p.category.title();
        let what = What::Builtin(e);
        Some(Item { what, name: e.display, maker: e.vendor, kind, category: Some(p.category), accent: p.accent })
    }

    fn plugin(p: &'a PluginInfo, kind: Kind) -> Item<'a> {
        Item {
            what: What::Plugin(p),
            name: &p.name,
            maker: &p.vendor,
            kind: if kind == Kind::Other { "Plugin" } else { kind.label() },
            category: category(kind),
            accent: maker_color(&p.vendor),
        }
    }

    /// Its name in a [`Library`]: the built-in's, or the plugin's file and id.
    pub fn key(&self) -> String {
        match self.what {
            What::Builtin(e) => e.name.to_string(),
            What::Plugin(p) => plugin_key(&p.path, &p.id),
        }
    }

    pub fn pick(&self) -> Pick {
        match self.what {
            What::Builtin(e) => Pick::Builtin(e.name),
            What::Plugin(p) => Pick::Plugin { path: p.path.clone(), id: p.id.clone() },
        }
    }

    pub fn is_plugin(&self) -> bool {
        matches!(self.what, What::Plugin(_))
    }

    /// Who makes it, as a heading.
    pub fn by(&self) -> &'a str {
        if self.maker.trim().is_empty() {
            "Maker not said"
        } else {
            self.maker
        }
    }

    pub fn portrait(&self) -> Portrait {
        match self.what {
            What::Builtin(e) => Portrait::effect(e),
            What::Plugin(p) => Portrait::plugin(&p.path, &p.id, &p.name, &p.vendor),
        }
    }

    /// What it does, in a sentence.
    pub fn about(&self) -> String {
        match self.what {
            What::Builtin(e) => format!("{}.", e.description),
            What::Plugin(p) => {
                let format = self.format();
                let version = if p.version.is_empty() { String::new() } else { format!(", version {}", p.version) };
                format!("A {format} plugin{version}.")
            }
        }
    }

    pub fn format(&self) -> &'static str {
        match self.what {
            What::Builtin(_) => "Built in",
            What::Plugin(p) if p.path.to_ascii_lowercase().ends_with(".clap") => "CLAP",
            What::Plugin(_) => "VST3",
        }
    }
}

/// Words a built-in is also found by.
fn feel(name: &str) -> &'static str {
    match name {
        "equalizer" => "eq equaliser tone bright dark shape cut boost filter",
        "morphing-ladder" => "filter lowpass highpass resonance sweep warm acid synth",
        "compressor" => "glue punch level squash even smooth vocal",
        "noise-gate" => "gate noise hum silence clean tight",
        "limiter" => "loud loudness ceiling master safe maximizer",
        "impact" => "transient punch attack drums snap",
        "drive" => "overdrive distortion warm crunch guitar grit dirt",
        "amp" => "guitar amplifier cabinet warm tube valve crunch",
        "shards" => "wavefolder distortion harsh crystal metallic",
        "variable-tape" => "tape warm saturation lofi vintage wobble",
        "chorus" => "wide lush warm detune thick",
        "phaser" => "swirl sweep vintage",
        "tremolo" => "pulse wobble pan vintage",
        "infinity-comb" => "flanger comb jet metallic resonator",
        "membrane-reverb" => "reverb room hall plate ambient",
        "tesseract-delay" => "delay echo rhythm tap",
        "orbit-spatial" => "spatial 3d rotate doppler pan surround",
        "grain-constellation" => "granular texture cloud ambient",
        "spectral-memory" => "freeze spectral ambient pad blur",
        "matrix-mutator" => "feedback network chaos metallic",
        "prism-shifter" => "pitch harmony shift voice formant",
        "choir-of-one" => "choir ensemble voices unison wide vocal",
        "mimic" => "vocoder robot voice synth",
        "tuner" => "tune pitch guitar note mute",
        _ => "",
    }
}

/// The part of the gallery a plugin's kind belongs to.
fn category(kind: Kind) -> Option<Category> {
    match kind {
        Kind::Eq | Kind::Filter | Kind::Channel => Some(Category::Tone),
        Kind::Dynamics | Kind::Restoration => Some(Category::Dynamics),
        Kind::Distortion => Some(Category::Drive),
        Kind::Modulation => Some(Category::Movement),
        Kind::Reverb | Kind::Delay | Kind::Spatial => Some(Category::Space),
        Kind::Pitch => Some(Category::Pitch),
        Kind::Meter | Kind::Utility => Some(Category::Utility),
        Kind::Instrument | Kind::Other => None,
    }
}

/// Everything there is to add: the built-ins by category, then the plugins.
pub fn all<'a>(state: &'a State, builtins: bool, library: &dyn Library) -> Vec<Item<'a>> {
    let mut out = Vec::with_capacity(state.plugins.len() + 24);
    if builtins {
        let own = || confluence_builtin::effects().iter().filter_map(Item::builtin);
        for c in Category::ALL {
            out.extend(own().filter(|i| i.category == Some(c)));
        }
    }
    out.extend(state.plugins.iter().filter(|p| library.offers(p)).map(|p| Item::plugin(p, library.kind(p))));
    out
}

/// One part of the gallery.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// Everything (only where there is room to show it).
    All,
    Favourites,
    Recent,
    Built(Category),
    Plugins,
    /// A shelf of the user's own.
    Own(String),
}

impl Place {
    /// The keys of the docked gallery's rail.
    pub fn rail(builtins: bool) -> Vec<Place> {
        let mut out = vec![Place::Favourites, Place::Recent];
        if builtins {
            out.extend(Category::ALL.map(Place::Built));
        }
        out.push(Place::Plugins);
        out
    }

    pub fn title(&self) -> &str {
        match self {
            Place::All => "All",
            Place::Favourites => "Favourites",
            Place::Recent => "Recent",
            Place::Built(c) => c.title(),
            Place::Plugins => "Plugins",
            Place::Own(name) => name,
        }
    }
}

/// The order cards stand in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sort {
    /// By category, then by maker, each under its own heading.
    #[default]
    Shelves,
    Use,
    Name,
    /// The plugins installed last come first.
    New,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Shelves, Sort::Use, Sort::Name, Sort::New];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Shelves => "Shelves",
            Sort::Use => "Most used",
            Sort::Name => "Name",
            Sort::New => "Newest",
        }
    }
}

/// What is asked of the gallery.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asked {
    pub place: Place,
    pub query: String,
    pub maker: Option<String>,
    pub sort: Sort,
    /// Of the plugins in a category, only those used or starred before.
    pub few: bool,
}

/// How well `word` fits `item`; `None`: not at all.
fn fits(word: &str, name: &str, maker: &str, words: &str, about: &str) -> Option<f32> {
    let parts = |s: &'_ str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    };
    let own = parts(name);
    if name.starts_with(word) {
        return Some(40.0);
    }
    if own.iter().any(|w| w.starts_with(word)) {
        return Some(30.0);
    }
    if name.contains(word) {
        return Some(20.0);
    }
    if parts(maker).iter().any(|w| w.starts_with(word)) || maker.starts_with(word) {
        return Some(16.0);
    }
    if parts(words).iter().any(|w| w.starts_with(word)) {
        return Some(13.0);
    }
    if maker.contains(word) {
        return Some(10.0);
    }
    if word.chars().count() >= 3 && parts(about).iter().any(|w| w.starts_with(word)) {
        return Some(6.0);
    }
    if word.chars().count() >= 4 && own.iter().chain(parts(maker).iter()).any(|w| one_slip(word, w)) {
        return Some(5.0);
    }
    // `peq` finds Parametric EQ: the letters in order, the first of a word.
    let mut left = word.chars().peekable();
    for (i, c) in name.char_indices() {
        let starts = name[..i].chars().next_back().is_none_or(|b| !b.is_alphanumeric());
        if left.peek() == Some(&c) && (starts || left.clone().count() < word.chars().count()) {
            left.next();
        }
    }
    (word.chars().count() >= 2 && left.peek().is_none()).then_some(3.0)
}

/// Whether `typed` is the start of `word` with one letter wrong, missing, too
/// many, or two swapped.
fn one_slip(typed: &str, word: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (typed.chars().collect(), word.chars().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if same == a.len() {
        return true;
    }
    if same == 0 {
        return false;
    }
    let starts = |a: &[char], b: &[char]| b.starts_with(a);
    let (ra, rb) = (&a[same..], &b[same..]);
    let swapped = ra.len() >= 2 && rb.len() >= 2 && ra[0] == rb[1] && ra[1] == rb[0] && starts(&ra[2..], &rb[2..]);
    swapped
        || (!rb.is_empty() && starts(&ra[1..], &rb[1..]))
        || starts(&ra[1..], rb)
        || (!rb.is_empty() && starts(ra, &rb[1..]))
}

fn score(item: &Item, words: &[String]) -> Option<f32> {
    let (name, maker) = (item.name.to_lowercase(), item.maker.to_lowercase());
    let (tags, about) = match item.what {
        What::Builtin(e) => (format!("{} {} built in", item.kind.to_lowercase(), feel(e.name)), e.description),
        What::Plugin(_) => (format!("{} {} plugin", item.kind.to_lowercase(), item.format().to_lowercase()), ""),
    };
    let about = about.to_lowercase();
    let whole = if name == words.join(" ") { 100.0 } else { 0.0 };
    let each: Option<Vec<f32>> = words.iter().map(|w| fits(w, &name, &maker, &tags, &about)).collect();
    each.map(|s| s.iter().sum::<f32>() + whole)
}

/// The items `asked` for, in order, as places in `items`.
pub fn find(items: &[Item], asked: &Asked, library: &dyn Library) -> Vec<usize> {
    let words: Vec<String> = asked.query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let keys: Vec<String> = items.iter().map(Item::key).collect();
    let listed =
        |of: &[String]| -> Vec<usize> { of.iter().filter_map(|k| keys.iter().position(|own| own == k)).collect() };
    let known = |i: usize| library.starred(&keys[i]) || library.uses(&keys[i]) > 0;
    let every = 0..items.len();
    // A docked search looks everywhere.
    let place = if asked.few && !words.is_empty() { &Place::All } else { &asked.place };
    let mut out: Vec<usize> = match place {
        Place::All => every.collect(),
        Place::Favourites => every.filter(|i| library.starred(&keys[*i])).collect(),
        Place::Recent => listed(&library.recent()),
        Place::Built(c) => every
            .filter(|i| items[*i].category == Some(*c) && (!asked.few || !items[*i].is_plugin() || known(*i)))
            .collect(),
        Place::Plugins => every.filter(|i| items[*i].is_plugin()).collect(),
        Place::Own(name) => {
            let on: HashSet<String> =
                library.shelves().into_iter().filter(|s| &s.0 == name).flat_map(|s| s.1).collect();
            every.filter(|i| on.contains(&keys[*i]) || file_of(&keys[*i]).is_some_and(|f| on.contains(f))).collect()
        }
    };
    if let Some(m) = &asked.maker {
        out.retain(|i| items[*i].by() == m);
    }
    if !words.is_empty() {
        let liked =
            |i: usize| (1.0 + library.uses(&keys[i]) as f32).ln() + if library.starred(&keys[i]) { 2.0 } else { 0.0 };
        let mut scored: Vec<(usize, f32)> =
            out.into_iter().filter_map(|i| Some((i, score(&items[i], &words)? + liked(i)))).collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        return scored.into_iter().map(|(i, _)| i).collect();
    }
    let name = |i: &usize| items[*i].name.to_lowercase();
    match asked.sort {
        Sort::Shelves if matches!(asked.place, Place::Recent | Place::Own(_)) => {}
        Sort::Shelves => {
            let own = |i: &usize| items[*i].category.map_or(9, |c| c as usize);
            out.sort_by_cached_key(|i| {
                let it = &items[*i];
                if it.is_plugin() {
                    (10, it.by().to_lowercase(), name(i))
                } else {
                    (own(i), String::new(), name(i))
                }
            });
        }
        Sort::Name => out.sort_by_cached_key(name),
        Sort::Use => out.sort_by_cached_key(|i| (std::cmp::Reverse(library.uses(&keys[*i])), name(i))),
        Sort::New => out.sort_by_cached_key(|i| {
            let at = match items[*i].what {
                What::Plugin(p) => std::fs::metadata(&p.path).and_then(|m| m.modified()).ok(),
                What::Builtin(_) => None,
            };
            (std::cmp::Reverse(at), name(i))
        }),
    }
    out
}

/// The heading `item` stands under when cards stand by shelves.
pub fn heading<'a>(item: &Item<'a>) -> (&'a str, Color32) {
    if item.is_plugin() {
        (item.by(), item.accent)
    } else {
        (item.kind, item.accent)
    }
}

/// The makers of `items`' plugins by name, with how many each has.
pub fn makers<'a>(items: &[Item<'a>]) -> Vec<(&'a str, usize)> {
    let mut all: BTreeMap<String, (&str, usize)> = BTreeMap::new();
    for i in items.iter().filter(|i| i.is_plugin()) {
        all.entry(i.by().to_lowercase()).or_insert((i.by(), 0)).1 += 1;
    }
    all.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn plugin(name: &str, vendor: &str) -> PluginInfo {
        PluginInfo {
            path: format!("C:/p/{name}.clap"),
            id: name.to_lowercase(),
            name: name.into(),
            vendor: vendor.into(),
            version: "1.0".into(),
        }
    }

    fn items(plugins: &[PluginInfo]) -> Vec<Item<'_>> {
        let own = confluence_builtin::effects().iter().filter_map(Item::builtin);
        own.chain(plugins.iter().map(|p| Item::plugin(p, kind_by_name(&p.name)))).collect()
    }

    fn ask(place: Place, query: &str) -> Asked {
        Asked { place, query: query.into(), maker: None, sort: Sort::Shelves, few: false }
    }

    fn names<'a>(items: &[Item<'a>], asked: &Asked, l: &LocalLibrary) -> Vec<&'a str> {
        find(items, asked, l).into_iter().map(|i| items[i].name).collect()
    }

    #[test]
    fn the_library_says_what_is_starred_shelved_and_used() {
        use confluence_api::{Library as Files, LibraryShelf};
        let found = [plugin("Plate Room", "Acme"), plugin("Tape Echo", "Acme")];
        let of = |p: &PluginInfo, star, projects| LibraryPlugin {
            path: p.path.clone(),
            star,
            projects,
            ..Default::default()
        };
        let files = Files {
            plugins: vec![of(&found[0], true, 7), of(&found[1], false, 0)],
            shelves: vec![LibraryShelf { name: "Vocals".into(), plugins: vec![1] }],
            ..Default::default()
        };
        let all = items(&found);
        let key = |i: usize| Item::plugin(&found[i], Kind::Other).key();
        let mut local = LocalLibrary::default();
        local.star(&key(1), true);
        let mut s = Stock::new(&mut local, Some(&files), true);
        assert!(s.starred(&key(0)) && s.starred(&key(1)) && s.can_open());
        assert_eq!((s.uses(&key(0)), s.uses(&key(1))), (7, 0));
        let on = find(&all, &ask(Place::Own("Vocals".into()), ""), &s);
        assert_eq!(on.iter().map(|i| all[*i].name).collect::<Vec<_>>(), ["Tape Echo"]);
        // The engine keeps a plugin's star, the preferences a built-in's.
        s.star(&key(1), false);
        s.star("tuner", true);
        assert!(!s.starred(&key(1)) && s.starred("tuner"));
        assert_eq!(s.commands, [Command::StarPlugins { paths: vec![found[1].path.clone()], on: false }]);
    }

    #[test]
    fn a_photo_is_asked_for_by_file_and_only_of_what_is_kept() {
        use confluence_api::{Library as Files, PluginPhoto};
        let found = [plugin("Plate Room", "Acme"), plugin("Tape Echo", "Acme")];
        let of = |p: &PluginInfo, keep, stamp| LibraryPlugin {
            path: p.path.clone(),
            keep,
            photos: vec![PluginPhoto { id: p.id.clone(), stamp, missed: None }],
            ..Default::default()
        };
        let files = Files {
            plugins: vec![of(&found[0], Keep::Kept, 0), of(&found[1], Keep::Resting, 4)],
            ..Default::default()
        };
        let key = |i: usize| Item::plugin(&found[i], Kind::Other).key();
        let mut local = LocalLibrary::default();
        let mut s = Stock::new(&mut local, Some(&files), true);
        assert_eq!((s.photo(&key(0)), s.photo(&key(1)), s.photo("amp")), (Some(Photo::Missing(None)), None, None));
        s.take_photo(&key(0));
        assert_eq!(s.commands, [Command::TakePhotos { paths: vec![found[0].path.clone()] }]);
        assert_eq!(s.photographing(true).photo(&key(0)), Some(Photo::Coming));
    }

    #[test]
    fn every_built_in_stands_in_one_category() {
        let all = items(&[]);
        let l = LocalLibrary::default();
        assert_eq!(all.len(), confluence_builtin::effects().len());
        let by_place: usize = Category::ALL.iter().map(|c| names(&all, &ask(Place::Built(*c), ""), &l).len()).sum();
        assert_eq!(by_place, all.len());
        for e in confluence_builtin::effects() {
            assert!(!feel(e.name).is_empty(), "{} is found by a feeling", e.name);
        }
    }

    #[test]
    fn a_search_finds_names_makers_kinds_feelings_and_slips() {
        let plugins = [plugin("Big Room", "Fern Audio"), plugin("Pro Glue", "Quartz"), plugin("Zed", "Fern Audio")];
        let all = items(&plugins);
        let l = LocalLibrary::default();
        let find = |q: &str| names(&all, &ask(Place::All, q), &l);
        assert_eq!(find("compressor")[0], "Compressor");
        assert_eq!(find("comperssor")[0], "Compressor", "two letters swapped");
        assert_eq!(find("limitr")[0], "Limiter", "a letter missing");
        assert_eq!(find("peq")[0], "Parametric EQ");
        assert!(find("warm").len() >= 4 && find("warm").contains(&"Variable Tape"));
        let fern = find("fern");
        assert_eq!(fern.len(), 2, "{fern:?}");
        assert!(find("reverb").contains(&"Big Room"), "known by its name's kind");
        assert_eq!(find("fern room"), ["Big Room"], "every word counts");
        assert!(find("xyzzy").is_empty());
    }

    #[test]
    fn a_kind_is_guessed_from_a_name() {
        assert_eq!(kind_by_name("GrandReverb"), Kind::Reverb);
        assert_eq!(kind_by_name("Fat EQ 3"), Kind::Eq);
        assert_eq!(kind_by_name("Clean De_Esser"), Kind::Dynamics);
        assert_eq!(kind_by_name("Sequencer"), Kind::Other, "`eq` inside a word is no equalizer");
        assert_eq!(kind_by_name("\u{c9}cho\u{e9}q"), Kind::Other);
    }

    #[test]
    fn use_is_counted_and_the_newest_comes_first() {
        let mut l = LocalLibrary::default();
        for k in ["drive", "amp", "drive"] {
            l.used(k);
        }
        assert_eq!((l.recent(), l.uses("drive")), (vec!["drive".into(), "amp".into()], 2));
        let all = items(&[]);
        assert_eq!(names(&all, &ask(Place::Recent, ""), &l), ["Overdrive", "Amp Stage"]);
        let by_use = Asked { sort: Sort::Use, ..ask(Place::All, "") };
        assert_eq!(names(&all, &by_use, &l)[..2], ["Overdrive", "Amp Stage"]);
        let before = l.stamp();
        l.star("tuner", true);
        assert_ne!(l.stamp(), before);
        assert_eq!(names(&all, &ask(Place::Favourites, ""), &l), ["Tuner"]);
        for i in 0..40 {
            l.used(&format!("p{i}"));
        }
        assert_eq!(l.recents.len(), RECENTS);
    }

    #[test]
    fn plugins_stand_by_maker_and_a_docked_category_shows_only_the_known_ones() {
        let plugins = [plugin("B Reverb", "Zeta"), plugin("A Reverb", "alpha"), plugin("C", "")];
        let all = items(&plugins);
        let mut l = LocalLibrary::default();
        assert_eq!(names(&all, &ask(Place::Plugins, ""), &l), ["A Reverb", "C", "B Reverb"]);
        let few = Asked { few: true, ..ask(Place::Built(Category::Space), "") };
        assert!(!names(&all, &few, &l).contains(&"A Reverb"));
        l.used(&all.iter().find(|i| i.name == "A Reverb").unwrap().key());
        assert!(names(&all, &few, &l).contains(&"A Reverb"));
        assert_eq!(makers(&all), [("alpha", 1), ("Maker not said", 1), ("Zeta", 1)]);
        let one = Asked { maker: Some("Zeta".into()), ..ask(Place::Plugins, "") };
        assert_eq!(names(&all, &one, &l), ["B Reverb"]);
    }
}
