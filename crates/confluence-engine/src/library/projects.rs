//! Learning which plugins the user's own music projects use. Project files are
//! only read, only on this computer, and only up to a size; all that is kept
//! is how many projects name each plugin and when the latest was saved.
//!
//! What a file is, is decided by how it begins: gzip or plain XML, a text
//! project, a zip container, or a binary searched for the plugins' names.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use aho_corasick::{AhoCorasick, MatchKind};
use confluence_api::PluginFormat;
use flate2::read::{DeflateDecoder, MultiGzDecoder};

/// Files with these extensions are looked into.
const PROJECTS: [&str; 24] = [
    "als",
    "alc",
    "adg",
    "adv",
    "rpp",
    "rfxchain",
    "rtracktemplate",
    "song",
    "project",
    "dawproject",
    "flp",
    "cpr",
    "npr",
    "bwproject",
    "ptx",
    "ptf",
    "cwp",
    "reason",
    "ardour",
    "tracktionedit",
    "mmp",
    "mmpz",
    "trackpreset",
    "xrns",
];
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 500_000;
const MAX_FILES: usize = 50_000;
/// Most bytes read of one project, after unpacking: a file that unpacks to
/// more is not a project.
const MAX_UNPACKED: u64 = 256 << 20;
const MAX_TEXT: u64 = 64 << 20;
const MAX_ZIP_DIRECTORY: usize = 16 << 20;
/// A longer XML tag holds no plugin's name.
const MAX_TAG: usize = 64 << 10;
const CHUNK: usize = 1 << 20;

/// Names that are ordinary words in a project: they count only where the file
/// says it is a plugin.
const ORDINARY: [&str; 40] = [
    "arp",
    "bass",
    "bitcrusher",
    "bus",
    "chorus",
    "clip",
    "clipper",
    "comp",
    "compressor",
    "delay",
    "distortion",
    "drive",
    "drums",
    "echo",
    "eq",
    "expander",
    "filter",
    "flanger",
    "gain",
    "gate",
    "guitar",
    "keys",
    "kick",
    "limiter",
    "master",
    "maximizer",
    "meter",
    "mixer",
    "organ",
    "pan",
    "phaser",
    "piano",
    "reverb",
    "room",
    "sampler",
    "saturator",
    "strings",
    "synth",
    "tremolo",
    "vocal",
];

/// One installed plugin file, as projects may name it.
#[derive(Clone, Debug)]
pub struct Installed {
    pub format: PluginFormat,
    /// `Pro-Q 3.vst3`
    pub file: String,
    pub names: Vec<String>,
}

/// How many projects use each plugin asked about and when the latest was
/// saved (Unix seconds), in the order asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Uses {
    pub uses: Vec<(u32, u64)>,
    pub files: u32,
    pub unreadable: u32,
}

/// Reads every project under `folders`. `None` when stopped. `at` is told how
/// far it is: done, of how many, and the file's name.
pub fn learn(
    folders: &[PathBuf],
    installed: &[Installed],
    stop: &AtomicBool,
    mut at: impl FnMut(u32, u32, &str),
) -> Option<Uses> {
    let files = project_files(folders, stop)?;
    let names = Names::new(installed);
    let mut out = Uses { uses: vec![(0, 0); installed.len()], ..Uses::default() };
    for (i, (path, saved)) in files.iter().enumerate() {
        at(i as u32, files.len() as u32, &path.file_name().unwrap_or_default().to_string_lossy());
        let used = read_project(path, &names, stop);
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match used {
            Ok(used) => {
                out.files += 1;
                for i in used {
                    let (count, last) = &mut out.uses[i];
                    *count += 1;
                    *last = (*last).max(*saved);
                }
            }
            Err(_) => out.unreadable += 1,
        }
    }
    Some(out)
}

/// Project files under `folders` and when each was saved. Links are not
/// followed, and a DAW's own backups are not projects of their own.
fn project_files(folders: &[PathBuf], stop: &AtomicBool) -> Option<Vec<(PathBuf, u64)>> {
    let mut out = Vec::new();
    let mut left = MAX_ENTRIES;
    let mut stack: Vec<(PathBuf, usize)> = folders.iter().map(|f| (f.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if left == 0 || out.len() >= MAX_FILES {
                break;
            }
            left -= 1;
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            if kind.is_dir() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if depth < MAX_DEPTH && !name.starts_with("backup") && !name.starts_with('$') {
                    stack.push((path, depth + 1));
                }
            } else if kind.is_file() {
                let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                if PROJECTS.contains(&ext.as_str()) {
                    let saved = e.metadata().and_then(|m| m.modified()).ok();
                    let saved = saved.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                    out.push((path, saved));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    Some(out)
}

/// A file that is only a stand-in for one in the cloud: reading it would
/// download it.
#[cfg(windows)]
fn is_elsewhere(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    m.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn is_elsewhere(_: &std::fs::Metadata) -> bool {
    false
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// The plugins (places in the list asked about) one project names.
fn read_project(path: &Path, names: &Names, stop: &AtomicBool) -> io::Result<BTreeSet<usize>> {
    if is_elsewhere(&std::fs::symlink_metadata(path)?) {
        return Err(bad("not on this computer"));
    }
    let mut file = File::open(path)?;
    let mut head = [0u8; 256];
    let mut got = 0;
    while got < head.len() {
        match file.read(&mut head[got..])? {
            0 => break,
            n => got += n,
        }
    }
    let head = &head[..got];
    file.seek(SeekFrom::Start(0))?;
    let text = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head).trim_ascii_start();
    let mut used = BTreeSet::new();
    if head.starts_with(&[0x1f, 0x8b]) {
        xml(&mut Capped::new(MultiGzDecoder::new(BufReader::new(file)), stop), names, &mut used)?;
    } else if head.starts_with(b"PK\x03\x04") {
        zip(&mut file, names, stop, &mut used)?;
    } else if text.starts_with(b"<REAPER") || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rfxchain")) {
        let mut all = Vec::new();
        file.take(MAX_TEXT).read_to_end(&mut all)?;
        rpp(&String::from_utf8_lossy(&all), names, &mut used);
    } else if text.starts_with(b"<?xml") || text.starts_with(b"<!DOCTYPE") {
        xml(&mut Capped::new(file, stop), names, &mut used)?;
    } else {
        binary(&mut Capped::new(file, stop), names, &mut used)?;
    }
    Ok(used)
}

/// Reads at most [`MAX_UNPACKED`] bytes, then fails; also when stopped.
struct Capped<'a, R> {
    inner: R,
    left: u64,
    stop: &'a AtomicBool,
}

impl<'a, R> Capped<'a, R> {
    fn new(inner: R, stop: &'a AtomicBool) -> Self {
        Capped { inner, left: MAX_UNPACKED, stop }
    }
}

impl<R: Read> Read for Capped<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(bad("too large for a project"));
        }
        if self.stop.load(Ordering::Relaxed) {
            return Err(bad("stopped"));
        }
        let most = buf.len().min(self.left as usize);
        let n = self.inner.read(&mut buf[..most])?;
        self.left -= n as u64;
        Ok(n)
    }
}

/// The names of the installed plugins, to look up and to search for.
struct Names {
    formats: Vec<PluginFormat>,
    by_name: HashMap<String, Vec<usize>>,
    by_file: HashMap<String, Vec<usize>>,
    /// Finds names in binary projects; each pattern's plugins and its width in
    /// bytes per character.
    search: Option<AhoCorasick>,
    patterns: Vec<(Vec<usize>, usize)>,
}

fn fold(name: &str) -> String {
    let mut n = name.trim().to_lowercase();
    for tail in ["(x64)", "_x64", " x64", "-x64", "(64 bit)"] {
        if let Some(head) = n.strip_suffix(tail) {
            n = head.trim_end().to_string();
        }
    }
    n
}

impl Names {
    fn new(installed: &[Installed]) -> Names {
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_file: HashMap<String, Vec<usize>> = HashMap::new();
        // As written: a binary search minds the case, which spares it many
        // ordinary words.
        let mut written: HashMap<String, Vec<usize>> = HashMap::new();
        let put = |m: &mut HashMap<String, Vec<usize>>, k: String, i: usize| {
            let v = m.entry(k).or_default();
            if v.last() != Some(&i) {
                v.push(i);
            }
        };
        for (i, p) in installed.iter().enumerate() {
            put(&mut by_file, p.file.to_lowercase(), i);
            put(&mut written, p.file.clone(), i);
            for n in p.names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
                put(&mut by_name, fold(n), i);
                if n.chars().count() >= 4 && !is_ordinary(&fold(n)) {
                    put(&mut written, n.to_string(), i);
                }
            }
        }
        let mut bytes: Vec<Vec<u8>> = Vec::new();
        let mut patterns = Vec::new();
        for (text, who) in written {
            bytes.push(text.encode_utf16().flat_map(u16::to_le_bytes).collect());
            patterns.push((who.clone(), 2));
            bytes.push(text.into_bytes());
            patterns.push((who, 1));
        }
        let search = AhoCorasick::builder().match_kind(MatchKind::LeftmostLongest).build(&bytes).ok();
        Names { formats: installed.iter().map(|p| p.format).collect(), by_name, by_file, search, patterns }
    }

    /// Adds the plugins that go by `text`, of format `hint` where both are
    /// installed. `sure`: the project says it is a plugin.
    fn note(&self, text: &str, sure: bool, hint: Option<PluginFormat>, used: &mut BTreeSet<usize>) {
        let text = text.trim();
        let file = text.rsplit(['/', '\\']).next().unwrap_or(text).to_lowercase();
        let (found, hint) = if let Some(f) = self.by_file.get(&file) {
            (Some(f), hint)
        } else if let Some(stem) = file.strip_suffix(".dll") {
            (self.by_name.get(&fold(stem)), hint)
        } else {
            let name = fold(text);
            (self.by_name.get(&name).filter(|_| sure || (name.chars().count() >= 3 && !is_ordinary(&name))), hint)
        };
        let Some(found) = found else { return };
        let of = |i: &&usize| hint.is_none_or(|h| self.formats[**i] == h);
        if found.iter().any(|i| of(&i)) {
            used.extend(found.iter().filter(of));
        } else {
            used.extend(found);
        }
    }
}

fn is_ordinary(folded: &str) -> bool {
    ORDINARY.contains(&folded)
}

fn format_in(text: &str) -> Option<PluginFormat> {
    let text = text.to_ascii_lowercase();
    if text.contains("vst3") {
        Some(PluginFormat::Vst3)
    } else if text.contains("clap") {
        Some(PluginFormat::Clap)
    } else {
        None
    }
}

/// Reads the tags of an XML project; its text is passed over.
fn xml(r: &mut impl Read, names: &Names, used: &mut BTreeSet<usize>) -> io::Result<()> {
    let mut buf = vec![0u8; 64 << 10];
    let mut tag: Vec<u8> = Vec::new();
    let mut in_tag = false;
    let mut quote = 0u8;
    let mut state = XmlState::default();
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        let mut rest = &buf[..n];
        while !rest.is_empty() {
            if !in_tag {
                match rest.iter().position(|b| *b == b'<') {
                    Some(i) => {
                        rest = &rest[i + 1..];
                        in_tag = true;
                        quote = 0;
                        tag.clear();
                    }
                    None => break,
                }
                continue;
            }
            let b = rest[0];
            rest = &rest[1..];
            match b {
                b'>' if quote == 0 => {
                    in_tag = false;
                    if tag.len() < MAX_TAG {
                        state.tag(&String::from_utf8_lossy(&tag), names, used);
                    }
                    continue;
                }
                b'"' | b'\'' if quote == 0 && tag.contains(&b'=') => quote = b,
                q if q == quote => quote = 0,
                _ => {}
            }
            if tag.len() < MAX_TAG {
                tag.push(b);
            }
        }
    }
}

#[derive(Default)]
struct XmlState {
    begun: bool,
    /// A set whose devices are in `...PluginInfo` elements: only there does a
    /// name mean a plugin.
    strict: bool,
    inside: Option<Option<PluginFormat>>,
}

impl XmlState {
    fn tag(&mut self, tag: &str, names: &Names, used: &mut BTreeSet<usize>) {
        if tag.starts_with(['?', '!']) {
            return;
        }
        let name_end = tag.find(|c: char| c.is_whitespace() || c == '/').filter(|i| *i > 0).unwrap_or(tag.len());
        if let Some(closed) = tag.strip_prefix('/') {
            if closed.trim_end().ends_with("PluginInfo") {
                self.inside = None;
            }
            return;
        }
        let (name, rest) = tag.split_at(name_end);
        if !self.begun {
            self.begun = true;
            self.strict = name == "Ableton";
        }
        if name.ends_with("PluginInfo") && !rest.trim_end().ends_with('/') {
            self.inside = Some(format_in(name));
        }
        if self.strict {
            let Some(hint) = self.inside else { return };
            if matches!(name, "Name" | "PlugName") {
                for (k, v) in attributes(rest) {
                    if k == "Value" {
                        names.note(&v, true, hint, used);
                    }
                }
            }
            return;
        }
        let low = name.to_ascii_lowercase();
        if ["track", "channel", "clip", "event", "region", "marker"].iter().any(|w| low.contains(w)) {
            return;
        }
        let sure = low.contains("plugin");
        let all: Vec<(&str, String)> = attributes(rest).collect();
        let hint = format_in(name).or_else(|| {
            all.iter()
                .filter(|(k, _)| matches!(k.to_ascii_lowercase().as_str(), "type" | "format"))
                .find_map(|(_, v)| format_in(v))
        });
        for (k, v) in &all {
            let k = k.to_ascii_lowercase();
            let is_file = [".vst3", ".clap", ".dll"].iter().any(|x| v.to_ascii_lowercase().ends_with(x));
            if k.ends_with("name") || is_file {
                names.note(v, sure, hint, used);
            }
        }
    }
}

/// `key="value"` pairs, with XML's five entities put back.
fn attributes(text: &str) -> impl Iterator<Item = (&str, String)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let eq = rest.find('=')?;
        let key = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let q = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let end = after[1..].find(q)?;
        let value = &after[1..1 + end];
        rest = &after[end + 2..];
        let plain = if value.contains('&') {
            let v = value.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">");
            v.replace("&amp;", "&")
        } else {
            value.to_string()
        };
        Some((key, plain))
    })
}

/// `<VST "VST3: Pro-Q 3 (Maker)" "Pro-Q 3.vst3" ...` lines of a text project.
fn rpp(text: &str, names: &Names, used: &mut BTreeSet<usize>) {
    for line in text.lines() {
        let line = line.trim_start();
        if !line.starts_with("<VST") && !line.starts_with("<CLAP") {
            continue;
        }
        let mut quoted = line.split('"').skip(1).step_by(2);
        let Some(title) = quoted.next() else { continue };
        let (kind, title) = title.split_once(": ").unwrap_or(("", title));
        let hint = format_in(kind);
        let before = used.len();
        if let Some(file) = quoted.next().filter(|f| !f.is_empty()) {
            names.note(file, false, hint, used);
        }
        // The maker, and how many channels, come after it in brackets.
        let mut name = title.trim();
        while used.len() == before {
            names.note(name, true, hint, used);
            match name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")) {
                Some((head, _)) => name = head.trim_end(),
                None => break,
            }
        }
    }
}

/// Searches a binary for the plugins' names, whole words only.
fn binary(r: &mut impl Read, names: &Names, used: &mut BTreeSet<usize>) -> io::Result<()> {
    let Some(search) = &names.search else { return Ok(()) };
    // Kept from one read to the next, so no name is cut in two.
    let keep = search.max_pattern_len() + 4;
    let mut buf: Vec<u8> = Vec::with_capacity(CHUNK + keep);
    loop {
        let old = buf.len();
        let read = r.by_ref().take(CHUNK as u64).read_to_end(&mut buf)?;
        for m in search.find_iter(&buf) {
            let (who, width) = &names.patterns[m.pattern().as_usize()];
            // A match at the very end may go on in the next read, which sees it again.
            if read > 0 && m.end() + 2 > buf.len() {
                continue;
            }
            let letter = |at: Option<usize>| {
                let wide = |at: usize| *width == 1 || buf.get(at + 1) == Some(&0);
                at.and_then(|at| Some(buf.get(at)?.is_ascii_alphanumeric() && wide(at))).unwrap_or(false)
            };
            if !letter(m.start().checked_sub(*width)) && !letter(Some(m.end())) {
                used.extend(who);
            }
        }
        if read == 0 {
            return Ok(());
        }
        debug_assert!(buf.len() >= old);
        let cut = buf.len().saturating_sub(keep);
        buf.drain(..cut);
    }
}

/// The XML files in a zip container.
fn zip(f: &mut File, names: &Names, stop: &AtomicBool, used: &mut BTreeSet<usize>) -> io::Result<()> {
    let u16_at = |b: &[u8], at: usize| b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let len = f.seek(SeekFrom::End(0))?;
    // The directory's place is at the end, before a comment of up to 64 KiB.
    let tail_at = len.saturating_sub(22 + 0xffff);
    f.seek(SeekFrom::Start(tail_at))?;
    let mut tail = Vec::new();
    f.by_ref().take(22 + 0xffff).read_to_end(&mut tail)?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(|| bad("no zip directory"))?;
    let (size, at) = (u32_at(&tail, end + 12) as usize, u64::from(u32_at(&tail, end + 16)));
    if size > MAX_ZIP_DIRECTORY || at + size as u64 > len {
        return Err(bad("unusable zip directory"));
    }
    let mut dir = vec![0; size];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut dir)?;
    let mut left = MAX_UNPACKED;
    let mut e = &dir[..];
    while e.len() >= 46 && e.starts_with(b"PK\x01\x02") {
        let (method, packed, local) = (u16_at(e, 10), u32_at(e, 20), u32_at(e, 42));
        let name_len = usize::from(u16_at(e, 28));
        let next = 46 + name_len + usize::from(u16_at(e, 30)) + usize::from(u16_at(e, 32));
        let name = String::from_utf8_lossy(e.get(46..46 + name_len).unwrap_or_default()).to_lowercase();
        e = e.get(next..).unwrap_or_default();
        if !name.ends_with(".xml") {
            continue;
        }
        let mut head = [0; 30];
        f.seek(SeekFrom::Start(u64::from(local)))?;
        f.read_exact(&mut head)?;
        if !head.starts_with(b"PK\x03\x04") {
            return Err(bad("unusable zip entry"));
        }
        f.seek(SeekFrom::Current(i64::from(u16_at(&head, 26)) + i64::from(u16_at(&head, 28))))?;
        let packed = f.by_ref().take(u64::from(packed));
        // All entries share one limit.
        let mut r = Capped::new(packed, stop);
        r.left = left;
        left = match method {
            0 => {
                xml(&mut r, names, used)?;
                r.left
            }
            8 => {
                let mut r = Capped { inner: DeflateDecoder::new(BufReader::new(r.inner)), left, stop };
                xml(&mut r, names, used)?;
                r.left
            }
            _ => return Err(bad("unknown zip method")),
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{DeflateEncoder, GzEncoder};
    use flate2::Compression;
    use std::io::Write;

    fn installed() -> Vec<Installed> {
        let p = |format, file: &str, names: &[&str]| Installed {
            format,
            file: file.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
        };
        vec![
            p(PluginFormat::Vst3, "Pro-Q 3.vst3", &["Pro-Q 3"]),
            p(PluginFormat::Vst3, "Delay.vst3", &["Delay"]),
            p(PluginFormat::Clap, "Surge XT.clap", &["Surge XT"]),
            p(PluginFormat::Vst3, "Surge XT.vst3", &["Surge XT"]),
            p(PluginFormat::Vst3, "Pro-Q.vst3", &["Pro-Q"]),
            p(PluginFormat::Vst3, "Tom&Co.vst3", &["Tom & Co"]),
        ]
    }

    const Q3: usize = 0;
    const DELAY: usize = 1;
    const SURGE_CLAP: usize = 2;
    const SURGE_VST3: usize = 3;
    const Q: usize = 4;
    const TOM: usize = 5;

    fn uses(name: &str, bytes: &[u8]) -> io::Result<Vec<usize>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let used = read_project(&path, &Names::new(&installed()), &AtomicBool::new(false));
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "a project is never written to");
        used.map(|u| u.into_iter().collect())
    }

    fn gz(text: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::fast());
        e.write_all(text).unwrap();
        e.finish().unwrap()
    }

    /// A zip of `entries`, each with its method and what it says it unpacks to.
    fn zipped(entries: &[(&str, &[u8], u16)]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, data, method) in entries {
            let packed = if *method == 8 {
                let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let at = out.len() as u32;
            let mut common = Vec::new();
            for v in [20u16, 0, *method, 0, 0] {
                common.extend(v.to_le_bytes());
            }
            for v in [0u32, packed.len() as u32, data.len() as u32] {
                common.extend(v.to_le_bytes());
            }
            common.extend((name.len() as u16).to_le_bytes());
            common.extend(0u16.to_le_bytes());
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(&packed);
            dir.extend(b"PK\x01\x02\x14\0");
            dir.extend(&common);
            dir.extend([0; 10]);
            dir.extend(at.to_le_bytes());
            dir.extend(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend(&dir);
        out.extend(b"PK\x05\x06\0\0\0\0\0\0\0\0");
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn a_zipped_xml_set_names_plugins_only_where_it_describes_them() {
        let set = br#"<?xml version="1.0"?><Ableton Creator="x"><Track><Name Value="Pro-Q"/>
            <PluginDesc><Vst3PluginInfo Id="0"><Name Value="Surge XT" /></Vst3PluginInfo></PluginDesc>
            <VstPluginInfo><PlugName Value="Tom &amp; Co"/></VstPluginInfo><Name Value="Delay"/>
            <Vst3PluginInfo Id="1"><Name Value="Delay" /></Vst3PluginInfo></Track></Ableton>"#;
        assert_eq!(uses("a.als", &gz(set)).unwrap(), [DELAY, SURGE_VST3, TOM]);
    }

    #[test]
    fn a_text_project_names_plugins_by_title_and_file() {
        let text =
            "<REAPER_PROJECT 0.1\r\n  NAME Pro-Q\r\n    <VST \"VST3: Pro-Q 3 (Maker) (4ch)\" \"moved.vst3\" 0 \"\"\r\n\
                    <CLAP \"CLAP: Surge XT (Team)\" org.surge \"\"\r\n  <VST \"VSTi: Mine\" \"Delay.vst3\" 0\r\n>";
        assert_eq!(uses("a.rpp", text.as_bytes()).unwrap(), [Q3, DELAY, SURGE_CLAP]);
    }

    #[test]
    fn a_zip_project_is_read_entry_by_entry() {
        let one = br#"<Project><Track name="Pro-Q"><Vst3Plugin deviceName="Pro-Q 3" name="x"/><Device name="Delay"/></Track></Project>"#;
        let two = br#"<Song><Insert name="Surge XT" type="CLAP"/></Song>"#;
        let zip =
            zipped(&[("project.xml", one, 8), ("notes.txt", b"name=\"Pro-Q\"", 0), ("Devices/mixer.xml", two, 0)]);
        assert_eq!(uses("a.dawproject", &zip).unwrap(), [Q3, SURGE_CLAP]);
    }

    #[test]
    fn a_binary_project_is_searched_for_whole_names() {
        let mut b = vec![0u8, 1, 2, 3];
        b.extend(b"\x07Pro-Q 3\0 a Delay here, Pro-Qs, Tom & Co2");
        b.extend("  Surge XT ".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(uses("a.flp", &b).unwrap(), [Q3, SURGE_CLAP, SURGE_VST3]);
        // Across the edge of two reads, and by file name.
        for shift in 0..24 {
            let mut b = vec![1u8; CHUNK - shift];
            b.extend(b"\0Delay.vst3\0");
            b.extend(vec![1u8; 100]);
            assert_eq!(uses("a.cpr", &b).unwrap(), [DELAY], "{shift}");
        }
        assert_eq!(uses("a.cpr", b"\0Pro-Q\0").unwrap(), [Q]);
    }

    #[test]
    fn bombs_and_garbage_end_early_and_harm_nothing() {
        // 300 MiB of nothing in 300 KiB, in one element so nothing is stored.
        let mut e = GzEncoder::new(Vec::new(), Compression::fast());
        let block = vec![b' '; 1 << 20];
        for _ in 0..300 {
            e.write_all(&block).unwrap();
        }
        let bomb = e.finish().unwrap();
        assert!(uses("bomb.als", &bomb).unwrap_err().to_string().contains("too large"));
        let mut raw = DeflateEncoder::new(Vec::new(), Compression::fast());
        raw.write_all(&vec![b'<'; 4 << 20]).unwrap();
        let _ = raw.finish().unwrap();
        for bytes in [
            &b""[..],
            b"PK\x03\x04",
            b"\x1f\x8b",
            b"\x1f\x8bnonsense",
            b"<?xml",
            b"<?xml <<<<\"\"''=",
            b"<REAPER\n<VST \"",
        ] {
            for name in ["x.als", "x.rpp", "x.song", "x.flp"] {
                let _ = uses(name, bytes);
            }
        }
        // A good file cut anywhere, or with any byte changed: never a panic.
        let good = zipped(&[("a.xml", b"<P><Vst3Plugin name=\"Pro-Q 3\"/></P>", 8)]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.song");
        let names = Names::new(&installed());
        let stop = AtomicBool::new(false);
        for at in 0..good.len() {
            std::fs::write(&path, &good[..at]).unwrap();
            let _ = read_project(&path, &names, &stop);
            let mut hurt = good.clone();
            hurt[at] ^= 0xff;
            std::fs::write(&path, &hurt).unwrap();
            let _ = read_project(&path, &names, &stop);
        }
    }

    #[test]
    fn projects_are_counted_with_the_latest_date_and_backups_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Song/Backup")).unwrap();
        for f in ["Song/a.rpp", "Song/b.rpp", "Song/Backup/old.rpp", "Song/a.wav"] {
            std::fs::write(root.join(f), "<REAPER_PROJECT\n<VST \"VST3: Pro-Q 3 (M)\" \"Pro-Q 3.vst3\" 0\n").unwrap();
        }
        std::fs::write(root.join("broken.als"), b"\x1f\x8bno").unwrap();
        let mut told = Vec::new();
        let got = learn(&[root.to_path_buf()], &installed(), &AtomicBool::new(false), |d, t, n| {
            told.push((d, t, n.to_string()));
        })
        .unwrap();
        assert_eq!((got.files, got.unreadable), (2, 1));
        assert_eq!(got.uses[Q3].0, 2);
        assert!(got.uses[Q3].1 > 1_600_000_000);
        assert_eq!(got.uses[DELAY], (0, 0));
        assert_eq!(told.len(), 3);
        assert_eq!(told[1].1, 3);
        assert_eq!(learn(&[root.to_path_buf()], &installed(), &AtomicBool::new(true), |_, _, _| {}), None);
    }
}
