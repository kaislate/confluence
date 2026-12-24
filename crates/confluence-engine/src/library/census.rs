//! The census: every plugin file in the plugin folders and what can be known
//! about it from the outside. Nothing here runs or loads a plugin's code.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use confluence_api::{PluginFormat, MAX_LIBRARY};
use serde::{Deserialize, Serialize};

use super::pe;

/// How deep plugin folders are searched, and how many entries are looked at: a
/// folder linked into itself must end.
const MAX_DEPTH: usize = 12;
const MAX_ENTRIES: usize = 200_000;
const MAX_MODULE_INFO: u64 = 1 << 20;

/// A module's size and modified time (in milliseconds): when either changes
/// the file is looked at and scanned again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    pub bytes: u64,
    pub modified_ms: u64,
}

/// A plugin file found, and the folder it is in below the one searched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub folder: String,
    pub stamp: Stamp,
}

/// What a file says about itself without being run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub name: String,
    pub maker: String,
    pub version: String,
    pub kinds: Vec<String>,
}

fn has_extension(path: &Path, wanted: &str) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case(wanted))
}

pub fn format_of(path: &Path) -> PluginFormat {
    if has_extension(path, "vst3") {
        PluginFormat::Vst3
    } else {
        PluginFormat::Clap
    }
}

/// The module in a `.vst3` bundle; any other file is its own.
pub fn module_file(path: &Path) -> PathBuf {
    if !path.is_dir() {
        return path.to_path_buf();
    }
    let name = path.file_name().unwrap_or_default();
    path.join("Contents").join("x86_64-win").join(name)
}

/// The stamp of the file's module, or of a bundle that has none.
pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(module_file(path)).or_else(|_| std::fs::metadata(path)).ok()?;
    Some(stamp_of(&m))
}

fn stamp_of(m: &std::fs::Metadata) -> Stamp {
    let since = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    Stamp { bytes: m.len(), modified_ms: since.map_or(0, |d| d.as_millis() as u64) }
}

/// Every plugin file under `dirs`, recursively and sorted: `.clap` files,
/// `.vst3` module files, and `.vst3` bundles (not descended into: their binary
/// has the same extension).
pub fn walk(dirs: &[PathBuf]) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut left = MAX_ENTRIES;
    let mut stack: Vec<(PathBuf, String, usize)> = dirs.iter().map(|d| (d.clone(), String::new(), 0)).collect();
    while let Some((dir, folder, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if left == 0 || out.len() >= MAX_LIBRARY {
                stack.clear();
                break;
            }
            left -= 1;
            let path = e.path();
            // What the listing itself says costs nothing, and a plugin folder
            // holds tens of thousands of files that are not plugins. Links are
            // followed: plugin folders are often moved to another drive.
            let listed = e.metadata().ok().filter(|m| !m.file_type().is_symlink());
            let is_dir = listed.as_ref().map_or_else(|| path.is_dir(), std::fs::Metadata::is_dir);
            if has_extension(&path, "vst3") || (!is_dir && has_extension(&path, "clap")) {
                let stamp = match listed {
                    Some(m) if !is_dir => Some(stamp_of(&m)),
                    _ => stamp(&path),
                };
                if let Some(stamp) = stamp {
                    out.push(Found { path, folder: folder.clone(), stamp });
                }
            } else if is_dir && depth < MAX_DEPTH {
                let name = e.file_name().to_string_lossy().into_owned();
                let below = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                stack.push((path, below, depth + 1));
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// What the file says about itself: its bundle's `moduleinfo.json`, else its
/// module's version resource, else the folder it is in.
pub fn facts(found: &Found) -> Facts {
    let mut out = module_info(&found.path).unwrap_or_default();
    if out.maker.is_empty() || out.version.is_empty() {
        let v = File::open(module_file(&found.path)).ok().and_then(|mut f| pe::version(&mut f)).unwrap_or_default();
        if out.maker.is_empty() {
            out.maker = clean_maker(&v.company);
        }
        if out.version.is_empty() {
            out.version = clip(&v.version, 24);
        }
    }
    if out.maker.is_empty() {
        out.maker = clean_maker(found.folder.split('/').next().unwrap_or_default());
    }
    if out.name.is_empty() {
        out.name = clip(&found.path.file_stem().unwrap_or_default().to_string_lossy(), 80);
    }
    out
}

/// Plain text of at most `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// A maker's name without what only its lawyers use; empty for one that was
/// never filled in.
pub fn clean_maker(name: &str) -> String {
    let mut name = clip(name, 60);
    if name.to_ascii_lowercase().contains("todo:") {
        return String::new();
    }
    const TAILS: [&str; 14] =
        ["inc", "llc", "ltd", "limited", "gmbh", "corp", "corporation", "co", "bv", "b.v", "ab", "oy", "s.r.l", "srl"];
    while let Some((head, tail)) = name.rsplit_once([' ', ',']) {
        let tail = tail.trim_matches(['.', ',']).to_ascii_lowercase();
        let head = head.trim_end_matches([' ', ',']);
        if head.is_empty() || !TAILS.contains(&tail.as_str()) {
            break;
        }
        name = head.to_string();
    }
    name
}

/// Facts from the `moduleinfo.json` of a VST3 bundle.
fn module_info(bundle: &Path) -> Option<Facts> {
    if format_of(bundle) != PluginFormat::Vst3 {
        return None;
    }
    let contents = bundle.join("Contents");
    let file = File::open(contents.join("Resources").join("moduleinfo.json"))
        .or_else(|_| File::open(contents.join("moduleinfo.json")))
        .ok()?;
    let mut text = String::new();
    file.take(MAX_MODULE_INFO).read_to_string(&mut text).ok()?;
    parse_module_info(&text)
}

fn parse_module_info(text: &str) -> Option<Facts> {
    let v: serde_json::Value = serde_json::from_str(&plain_json(text)).ok()?;
    let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    let none = Vec::new();
    let classes: Vec<_> = v
        .get("Classes")
        .and_then(|c| c.as_array())
        .unwrap_or(&none)
        .iter()
        .filter(|c| text(c, "Category") == "Audio Module Class")
        .collect();
    let mut out = Facts { version: clip(&text(&v, "Version"), 24), ..Facts::default() };
    // A module with one plugin goes by its name, one with several by its file's.
    if let [only] = classes.as_slice() {
        out.name = clip(&text(only, "Name"), 80);
    }
    let class_maker = classes.first().map(|c| text(c, "Vendor")).unwrap_or_default();
    let factory = v.get("Factory Info").map(|f| text(f, "Vendor")).unwrap_or_default();
    out.maker = clean_maker(if class_maker.is_empty() { &factory } else { &class_maker });
    out.kinds = kinds(classes.iter().filter_map(|c| c.get("Sub Categories")?.as_array()).map(|a| {
        let all: Vec<String> = a.iter().filter_map(|k| Some(k.as_str()?.to_string())).collect();
        all
    }));
    Some(out)
}

/// The kinds of a file's plugins together, each once, in order. One that is an
/// instrument beside effects does not make the file an instrument.
pub fn kinds(each: impl Iterator<Item = Vec<String>>) -> Vec<String> {
    let each: Vec<Vec<String>> = each.collect();
    let all_play = !each.is_empty() && each.iter().all(|k| says_instrument(k));
    let mut out: Vec<String> = Vec::new();
    for k in each.iter().flatten() {
        let k = clip(k, 32);
        let skip = k.is_empty() || (!all_play && k.eq_ignore_ascii_case("instrument"));
        if !skip && out.len() < 12 && !out.iter().any(|o| o.eq_ignore_ascii_case(&k)) {
            out.push(k);
        }
    }
    out
}

pub fn says_instrument(kinds: &[String]) -> bool {
    kinds.iter().any(|k| k.eq_ignore_ascii_case("instrument"))
}

/// JSON5 as plugin makers write it (comments, a comma after the last item) as
/// plain JSON.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => while chars.next().is_some_and(|c| c != '\n') {},
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (']' | '}', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            _ => {
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = r#"{
      "Name": "", // the module's own
      "Version": "3.21.0",
      "Factory Info": { "Vendor": "Fab, Inc.", "Flags": { "Unicode": true, }, },
      /* one class of each */
      "Classes": [
        { "CID": "00", "Category": "Audio Module Class", "Name": "Pro \"Verb\", 2",
          "Sub Categories": [ "Fx", "Reverb", ], },
        { "CID": "01", "Category": "Component Controller Class", "Name": "Control" },
      ],
    }"#;

    #[test]
    fn module_info_is_read_as_makers_write_it() {
        let f = parse_module_info(INFO).unwrap();
        assert_eq!(f.name, "Pro \"Verb\", 2");
        assert_eq!((f.maker.as_str(), f.version.as_str()), ("Fab", "3.21.0"));
        assert_eq!(f.kinds, ["Fx", "Reverb"]);
        assert_eq!(parse_module_info("{ nonsense"), None);
        assert_eq!(parse_module_info("[1, 2]").unwrap(), Facts::default());
    }

    #[test]
    fn makers_lose_their_legal_tails_and_placeholders() {
        for (from, to) in [
            ("FabFilter", "FabFilter"),
            ("Plugin Alliance, LLC", "Plugin Alliance"),
            ("Steinberg Media Technologies GmbH", "Steinberg Media Technologies"),
            ("Acme Audio Co., Ltd.", "Acme Audio"),
            ("Inc", "Inc"),
            ("TODO: <Company name>", ""),
            ("  ", ""),
        ] {
            assert_eq!(clean_maker(from), to, "{from}");
        }
    }

    #[test]
    fn a_file_is_an_instrument_only_when_all_in_it_are() {
        let k = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(kinds([k(&["Instrument", "Synth"])].into_iter()), ["Instrument", "Synth"]);
        let mixed = kinds([k(&["Instrument", "Synth"]), k(&["Fx", "Delay"])].into_iter());
        assert_eq!(mixed, ["Synth", "Fx", "Delay"]);
        assert!(!says_instrument(&mixed));
    }

    #[test]
    fn the_walk_finds_clap_files_and_vst3_bundles_without_descending_into_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Acme/Verbs")).unwrap();
        std::fs::write(root.join("direct.clap"), b"x").unwrap();
        std::fs::write(root.join("Acme/Verbs/inside.CLAP"), b"xy").unwrap();
        let bundle = root.join("Effect.vst3");
        let binary = bundle.join("Contents/x86_64-win/Effect.vst3");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"xyz").unwrap();
        std::fs::write(root.join("Single.vst3"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        let found = walk(&[root.to_path_buf(), root.to_path_buf()]);
        let names: Vec<_> = found.iter().map(|f| f.path.strip_prefix(root).unwrap().display().to_string()).collect();
        assert_eq!(names, [r"Acme\Verbs\inside.CLAP", "Effect.vst3", "Single.vst3", "direct.clap"]);
        assert_eq!(found[0].folder, "Acme/Verbs");
        assert_eq!(found[1].stamp.bytes, 3, "a bundle's stamp is its module's");
        // Nothing says who made it but the folder.
        let f = facts(&found[0]);
        assert_eq!((f.name.as_str(), f.maker.as_str()), ("inside", "Acme"));
        // An update inside the bundle changes the stamp.
        std::fs::write(&binary, b"wxyz").unwrap();
        assert_ne!(stamp(&bundle), Some(found[1].stamp));
    }
}
