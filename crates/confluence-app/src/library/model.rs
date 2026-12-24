//! What the library's screens (and any plugin browser) know about plugins:
//! their kind, their colour, what a search finds and how they are grouped.

use std::collections::{BTreeMap, HashMap};

use confluence_api::{FileScan, Keep, Library, LibraryPlugin};
use eframe::egui::ecolor::Hsva;
use eframe::egui::Color32;

/// What a plugin does, in one word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Instrument,
    Dynamics,
    Eq,
    Filter,
    Reverb,
    Delay,
    Distortion,
    Modulation,
    Pitch,
    Spatial,
    Channel,
    Meter,
    Restoration,
    Utility,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 15] = [
        Kind::Instrument,
        Kind::Dynamics,
        Kind::Eq,
        Kind::Filter,
        Kind::Reverb,
        Kind::Delay,
        Kind::Distortion,
        Kind::Modulation,
        Kind::Pitch,
        Kind::Spatial,
        Kind::Channel,
        Kind::Meter,
        Kind::Restoration,
        Kind::Utility,
        Kind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Instrument => "Instrument",
            Kind::Dynamics => "Dynamics",
            Kind::Eq => "EQ",
            Kind::Filter => "Filter",
            Kind::Reverb => "Reverb",
            Kind::Delay => "Delay",
            Kind::Distortion => "Distortion",
            Kind::Modulation => "Modulation",
            Kind::Pitch => "Pitch",
            Kind::Spatial => "Spatial",
            Kind::Channel => "Channel strip",
            Kind::Meter => "Meter",
            Kind::Restoration => "Restoration",
            Kind::Utility => "Utility",
            Kind::Other => "Not said",
        }
    }

    pub fn color(self) -> Color32 {
        let hue = match self {
            Kind::Instrument => 0.88,
            Kind::Dynamics => 0.08,
            Kind::Eq => 0.55,
            Kind::Filter => 0.47,
            Kind::Reverb => 0.62,
            Kind::Delay => 0.42,
            Kind::Distortion => 0.02,
            Kind::Modulation => 0.78,
            Kind::Pitch => 0.94,
            Kind::Spatial => 0.70,
            Kind::Channel => 0.12,
            Kind::Meter => 0.33,
            Kind::Restoration => 0.50,
            Kind::Utility => 0.58,
            Kind::Other => return Color32::from_rgb(0x9c, 0xa4, 0xb4),
        };
        neon(hue)
    }
}

/// A bright colour of `hue`, about equally bright whichever it is.
fn neon(hue: f32) -> Color32 {
    let blue = 1.0 - ((hue - 0.67).abs() * 5.0).min(1.0);
    Hsva::new(hue, 0.74 - 0.18 * blue, 0.96, 1.0).into()
}

/// Words that say a kind, in the order they are tried.
const SAYS: [(Kind, &[&str]); 14] = [
    (Kind::Instrument, &["instrument", "synth", "synthesizer", "sampler", "piano", "drum", "organ"]),
    (Kind::Channel, &["channel strip", "channelstrip", "console", "strip"]),
    (Kind::Reverb, &["reverb", "verb", "room", "plate", "hall", "spring"]),
    (Kind::Delay, &["delay", "echo", "echoes"]),
    (Kind::Eq, &["eq", "equalizer", "equaliser", "pro-q", "pultec"]),
    (
        Kind::Dynamics,
        &["dynamics", "compressor", "comp", "limiter", "gate", "expander", "transient", "de-esser", "deesser", "maximizer"],
    ),
    (Kind::Distortion, &["distortion", "saturation", "saturator", "drive", "tape", "amp", "fuzz", "clipper", "crusher"]),
    (Kind::Modulation, &["modulation", "chorus", "flanger", "phaser", "tremolo", "vibrato", "rotary"]),
    (Kind::Pitch, &["pitch shift", "pitch", "pitch-shifter", "pitch-correction", "tune", "harmony", "vocoder"]),
    (Kind::Filter, &["filter"]),
    (Kind::Spatial, &["spatial", "surround", "panner", "imager", "width", "stereo imager"]),
    (Kind::Restoration, &["restoration", "denoise", "de-noise", "declick", "repair"]),
    (Kind::Meter, &["analyzer", "analyser", "meter", "loudness", "scope", "spectrum"]),
    (Kind::Utility, &["tools", "utility", "gain", "network", "generator"]),
];

/// The kind the plugin says it is, else the one its name suggests.
pub fn kind_of(p: &LibraryPlugin) -> Kind {
    if p.instrument {
        return Kind::Instrument;
    }
    let told: Vec<String> = p.kinds.iter().map(|k| k.to_lowercase()).collect();
    // An effect that lists a synth word is still an effect.
    let said = SAYS[1..].iter().find(|(_, w)| told.iter().any(|t| w.contains(&t.as_str())));
    if let Some((kind, _)) = said {
        return *kind;
    }
    let name = format!(" {} ", p.name.to_lowercase().replace(['-', '_'], " "));
    let guess = SAYS.iter().find(|(_, words)| words.iter().any(|w| name.contains(&format!(" {} ", w.replace('-', " ")))));
    let guess = guess.or_else(|| {
        // Run together, as names are: `ValhallaRoom`, `TAL-Reverb4`.
        let long = |w: &&&str| w.len() >= 5;
        SAYS.iter().find(|(_, words)| words.iter().filter(long).any(|w| name.contains(*w)))
    });
    match guess {
        // Only the plugin itself can say it has no input.
        Some((Kind::Instrument, _)) if !told.is_empty() => Kind::Other,
        Some((kind, _)) => *kind,
        None => Kind::Other,
    }
}

/// A maker's own colour, the same every time.
pub fn maker_color(maker: &str) -> Color32 {
    if maker.is_empty() {
        return Kind::Other.color();
    }
    let h = maker.to_lowercase().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let h = (h ^ (h >> 15)).wrapping_mul(0x85eb_ca6b);
    neon((h >> 8) as f32 / (1u32 << 24) as f32)
}

/// One or two letters for a name's badge.
pub fn monogram(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let first = |w: &str| w.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => {
            // `FabFilter` is FF.
            let upper = one.chars().skip(1).find(|c| c.is_uppercase());
            let second = upper.filter(|_| one.chars().any(char::is_lowercase));
            format!("{}{}", first(one), second.map(String::from).unwrap_or_default())
        }
        [a, b, ..] => format!("{}{}", first(a), first(b)),
    }
}

/// Which plugins are shown up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Chip {
    #[default]
    All,
    Kept,
    Resting,
    /// Waiting for a choice.
    New,
    Failed,
    Instruments,
    Starred,
    InUse,
    Shelf(String),
}

impl Chip {
    pub fn label(&self) -> String {
        match self {
            Chip::All => "All".into(),
            Chip::Kept => "Kept".into(),
            Chip::Resting => "Resting".into(),
            Chip::New => "New".into(),
            Chip::Failed => "Failed".into(),
            Chip::Instruments => "Instruments".into(),
            Chip::Starred => "Starred".into(),
            Chip::InUse => "In use".into(),
            Chip::Shelf(name) => name.clone(),
        }
    }

    pub fn holds(&self, lib: &Library, i: usize) -> bool {
        let p = &lib.plugins[i];
        match self {
            Chip::All => true,
            Chip::Kept => p.keep == Keep::Kept,
            Chip::Resting => p.keep == Keep::Resting,
            Chip::New => p.keep == Keep::Undecided,
            Chip::Failed => p.keep == Keep::Kept && matches!(p.scan, FileScan::Failed(_)),
            Chip::Instruments => p.instrument,
            Chip::Starred => p.star,
            Chip::InUse => !p.in_use.is_empty(),
            Chip::Shelf(name) => {
                lib.shelves.iter().any(|s| &s.name == name && s.plugins.binary_search(&(i as u32)).is_ok())
            }
        }
    }
}

/// A search as typed: words that must all be found in a plugin's name, maker,
/// kind, format or folder, and `-words` that must not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    with: Vec<String>,
    without: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Query {
        let mut q = Query::default();
        for w in text.to_lowercase().split_whitespace() {
            match w.strip_prefix('-') {
                Some("") => {}
                Some(w) => q.without.push(w.into()),
                None => q.with.push(w.into()),
            }
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        self.with.is_empty() && self.without.is_empty()
    }

    pub fn finds(&self, p: &LibraryPlugin) -> bool {
        if self.is_empty() {
            return true;
        }
        let kinds = p.kinds.join("\n");
        let all = [&p.name, &p.maker, kind_of(p).label(), &kinds, p.format.label(), &p.folder].join("\n").to_lowercase();
        self.with.iter().all(|w| all.contains(w)) && !self.without.iter().any(|w| all.contains(w))
    }
}

/// What the wall is clustered by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Grouping {
    #[default]
    Maker,
    Kind,
    Use,
    Folder,
}

impl Grouping {
    pub const ALL: [Grouping; 4] = [Grouping::Maker, Grouping::Kind, Grouping::Use, Grouping::Folder];

    pub fn label(self) -> &'static str {
        match self {
            Grouping::Maker => "Maker",
            Grouping::Kind => "Kind",
            Grouping::Use => "Use",
            Grouping::Folder => "Folder",
        }
    }
}

/// Plugins that stand together, most used first.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub title: String,
    pub color: Color32,
    pub plugins: Vec<usize>,
}

/// The library's plugins in clusters, the largest first.
pub fn groups(lib: &Library, by: Grouping) -> Vec<Group> {
    let mut all: BTreeMap<(u8, String), (String, Color32, Vec<usize>)> = BTreeMap::new();
    for (i, p) in lib.plugins.iter().enumerate() {
        let maker = || if p.maker.is_empty() { "Maker not said".to_string() } else { p.maker.clone() };
        let (rank, title, color) = match by {
            Grouping::Maker => (0, maker(), maker_color(&p.maker)),
            Grouping::Kind => {
                let k = kind_of(p);
                (0, k.label().to_string(), k.color())
            }
            Grouping::Use => {
                let (rank, title, hue) = match (p.in_use.is_empty(), p.projects) {
                    (false, _) => (1, "In the mix now", 0.36),
                    (_, 20..) => (2, "In 20 projects or more", 0.02),
                    (_, 5..) => (3, "In 5 to 19 projects", 0.08),
                    (_, 1..) => (4, "In a few projects", 0.14),
                    _ if lib.learned.at == 0 => (5, "Projects not read yet", 0.58),
                    _ => (5, "In no project", 0.58),
                };
                (rank, title.to_string(), neon(hue))
            }
            Grouping::Folder => {
                let top = p.folder.split('/').next().unwrap_or_default();
                let title = if top.is_empty() { format!("{} folder", p.format.label()) } else { top.to_string() };
                let color = maker_color(&title);
                (0, title, color)
            }
        };
        let g = all.entry((rank, title.to_lowercase())).or_insert_with(|| (title, color, Vec::new()));
        g.2.push(i);
    }
    let mut out: Vec<(u8, Group)> =
        all.into_iter().map(|((rank, _), (title, color, plugins))| (rank, Group { title, color, plugins })).collect();
    for (_, g) in &mut out {
        g.plugins.sort_by_key(|i| (std::cmp::Reverse(lib.plugins[*i].projects), *i));
    }
    out.sort_by_key(|(rank, g)| (*rank, std::cmp::Reverse(g.plugins.len())));
    out.into_iter().map(|(_, g)| g).collect()
}

/// How large each plugin's tile is, 0..=2: by how many projects use it.
pub fn sizes(lib: &Library) -> Vec<u8> {
    let mut used: Vec<u32> = lib.plugins.iter().map(|p| p.projects).filter(|n| *n > 0).collect();
    used.sort_unstable_by_key(|n| std::cmp::Reverse(*n));
    let at = |share: f32| used.get((used.len() as f32 * share) as usize).copied().unwrap_or(u32::MAX);
    let (huge, large) = (at(0.12).max(3), at(0.45).max(2));
    let size = |p: &LibraryPlugin| {
        if p.projects >= huge {
            2
        } else if p.projects >= large || p.star || !p.in_use.is_empty() {
            1
        } else {
            0
        }
    };
    lib.plugins.iter().map(size).collect()
}

/// A filter a plugin browser can offer: its name, its colour if it has one,
/// and the kept plugins behind it.
#[derive(Clone, Debug)]
pub struct Shelf<'a> {
    pub name: String,
    pub what: ShelfKind,
    pub color: Option<Color32>,
    pub plugins: Vec<&'a LibraryPlugin>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShelfKind {
    Starred,
    /// The user's own.
    Own,
    Kind,
    Maker,
}

/// The kept plugins that can be loaded, most used first, then by name.
pub fn kept(lib: &Library) -> Vec<&LibraryPlugin> {
    let mut out: Vec<_> = lib.plugins.iter().filter(|p| offered(p)).collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.projects));
    out
}

fn offered(p: &LibraryPlugin) -> bool {
    p.keep == Keep::Kept && matches!(p.scan, FileScan::Done(n) if n > 0)
}

/// Every filter that finds a kept plugin: starred, the user's shelves, kinds,
/// then makers, the largest first.
pub fn shelves(lib: &Library) -> Vec<Shelf<'_>> {
    let all = kept(lib);
    let mut out = Vec::new();
    let mut add = |name: String, what, color, plugins: Vec<_>| {
        if !plugins.is_empty() {
            out.push(Shelf { name, what, color, plugins });
        }
    };
    add("Starred".into(), ShelfKind::Starred, None, all.iter().copied().filter(|p| p.star).collect());
    for s in &lib.shelves {
        let on = |p: &&LibraryPlugin| s.plugins.iter().any(|i| lib.plugins.get(*i as usize).is_some_and(|q| q.path == p.path));
        add(s.name.clone(), ShelfKind::Own, None, all.iter().copied().filter(on).collect());
    }
    for k in Kind::ALL {
        let of = all.iter().copied().filter(|p| kind_of(p) == k).collect();
        add(k.label().into(), ShelfKind::Kind, Some(k.color()), of);
    }
    let mut makers: HashMap<&str, Vec<&LibraryPlugin>> = HashMap::new();
    for p in all.iter().filter(|p| !p.maker.is_empty()) {
        makers.entry(&p.maker).or_default().push(p);
    }
    let mut makers: Vec<_> = makers.into_iter().collect();
    makers.sort_by_key(|(name, of)| (std::cmp::Reverse(of.len()), name.to_lowercase()));
    for (name, of) in makers {
        add(name.into(), ShelfKind::Maker, Some(maker_color(name)), of);
    }
    out
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// How long ago `then` was, both in Unix seconds.
pub fn ago(then: u64, now: u64) -> String {
    let days = now.saturating_sub(then) / 86_400;
    let many = |n: u64, what: &str| if n == 1 { format!("1 {what} ago") } else { format!("{n} {what}s ago") };
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=13 => many(days, "day"),
        14..=59 => many(days / 7, "week"),
        60..=729 => many(days / 30, "month"),
        _ => many(days / 365, "year"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::LibraryShelf;

    fn plugin(name: &str, maker: &str, kinds: &[&str]) -> LibraryPlugin {
        LibraryPlugin {
            path: format!("C:/{name}.vst3"),
            name: name.into(),
            maker: maker.into(),
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            scan: FileScan::Done(1),
            ..Default::default()
        }
    }

    #[test]
    fn kinds_are_told_before_they_are_guessed() {
        let kind = |name: &str, kinds: &[&str]| kind_of(&plugin(name, "X", kinds));
        assert_eq!(kind("Chorus Drive", &["Fx", "Reverb"]), Kind::Reverb);
        assert_eq!(kind("Anything", &["audio-effect", "equalizer"]), Kind::Eq);
        assert_eq!(kind("ValhallaRoom", &[]), Kind::Other, "four letters run together say too little");
        assert_eq!(kind("TAL-Reverb-4", &[]), Kind::Reverb);
        assert_eq!(kind("SuperCompressor", &["Fx"]), Kind::Dynamics);
        assert_eq!(kind("Whatever", &["Fx"]), Kind::Other);
        assert_eq!(kind("Bass Synth", &["Fx"]), Kind::Other, "it says it is an effect");
        assert_eq!(kind("Bass Synth", &[]), Kind::Instrument);
        assert_eq!(kind_of(&LibraryPlugin { instrument: true, ..plugin("Reverb", "", &[]) }), Kind::Instrument);
    }

    #[test]
    fn a_search_takes_makers_names_kinds_and_minus_words() {
        let finds = |q: &str, p: &LibraryPlugin| Query::new(q).finds(p);
        let r = plugin("Pro-R 2", "FabFilter", &["Fx", "Reverb"]);
        assert!(finds("", &r) && finds("reverb fab", &r) && finds("PRO vst3", &r) && finds("-", &r));
        assert!(finds("fab -mono", &r) && !finds("fab -reverb", &r) && !finds("reverb valhalla", &r));
    }

    #[test]
    fn monograms_and_colours_are_steady() {
        for (name, m) in [("FabFilter", "FF"), ("Plugin Alliance", "PA"), ("Waves", "W"), ("u-he", "UH"), ("", "?"), ("IK", "I")] {
            assert_eq!(monogram(name), m, "{name}");
        }
        assert_eq!(maker_color("Waves"), maker_color("WAVES"));
        assert_ne!(maker_color("Waves"), maker_color("FabFilter"));
    }

    #[test]
    fn groups_hold_every_plugin_once() {
        let mut lib = Library::default();
        for i in 0..50 {
            let mut p = plugin(&format!("P{i}"), ["A", "B", ""][i % 3], &[["Reverb", "EQ"][i % 2]]);
            p.projects = i as u32;
            p.folder = if i % 5 == 0 { String::new() } else { "A/Sub".into() };
            lib.plugins.push(p);
        }
        lib.learned.at = 1;
        for by in Grouping::ALL {
            let g = groups(&lib, by);
            let mut all: Vec<usize> = g.iter().flat_map(|g| g.plugins.clone()).collect();
            all.sort_unstable();
            assert_eq!(all, (0..50).collect::<Vec<_>>(), "{by:?}");
            assert!(g.len() > 1, "{by:?}");
        }
        let s = sizes(&lib);
        assert_eq!((s[49], s[0]), (2, 0), "size follows use");
    }

    #[test]
    fn a_browser_gets_only_what_is_kept_and_works() {
        let mut lib = Library::default();
        for n in ["A", "B", "C", "D"] {
            lib.plugins.push(plugin(n, "Maker", &["Delay"]));
        }
        lib.plugins[1].keep = Keep::Resting;
        lib.plugins[2].scan = FileScan::Failed("no".into());
        lib.plugins[3].star = true;
        lib.plugins[3].projects = 4;
        lib.shelves = vec![LibraryShelf { name: "Mine".into(), plugins: vec![0, 1] }];
        assert_eq!(kept(&lib).iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["D", "A"]);
        let s = shelves(&lib);
        let names: Vec<_> = s.iter().map(|s| (s.name.as_str(), s.plugins.len())).collect();
        assert_eq!(names, [("Starred", 1), ("Mine", 1), ("Delay", 2), ("Maker", 2)]);
    }

    #[test]
    fn ages_and_sizes_read_plainly() {
        let now = 1_700_000_000;
        assert_eq!(ago(now - 100, now), "today");
        assert_eq!(ago(now - 90_000, now), "yesterday");
        assert_eq!(ago(now - 40 * 86_400, now), "5 weeks ago");
        assert_eq!(ago(now - 800 * 86_400, now), "2 years ago");
        assert_eq!(size_text(3 << 20), "3.0 MB");
    }
}
