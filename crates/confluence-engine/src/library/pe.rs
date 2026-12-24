//! The version resource of a Windows module (who made it, its version), read
//! from the file as data: nothing of it is loaded or run.

use std::io::{self, Read, Seek, SeekFrom};

/// What the resource says; empty where it says nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Version {
    pub company: String,
    pub product: String,
    pub version: String,
}

/// Larger version resources are not real ones.
const MAX_RESOURCE: u32 = 64 << 10;
const MAX_ENTRIES: u16 = 4096;
const RT_VERSION: u32 = 16;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn read_at(f: &mut (impl Read + Seek), at: u64, len: usize) -> io::Result<Vec<u8>> {
    let mut b = vec![0; len];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut b)?;
    Ok(b)
}

/// The version resource of the module in `f`; `None` when it has none.
pub fn version(f: &mut (impl Read + Seek)) -> Option<Version> {
    let dos = read_at(f, 0, 64).ok()?;
    if !dos.starts_with(b"MZ") {
        return None;
    }
    let pe = u64::from(u32_at(&dos, 0x3c)?);
    let head = read_at(f, pe, 24).ok()?;
    if !head.starts_with(b"PE\0\0") {
        return None;
    }
    let (sections, optional) = (u16_at(&head, 6)?, u16_at(&head, 20)?);
    let opt = read_at(f, pe + 24, optional as usize).ok()?;
    // The data directories come after a header that differs by word size.
    let dirs = match u16_at(&opt, 0)? {
        0x20b => 112,
        0x10b => 96,
        _ => return None,
    };
    let resources = u32_at(&opt, dirs + 2 * 8)?;
    if resources == 0 {
        return None;
    }
    let table = read_at(f, pe + 24 + u64::from(optional), usize::from(sections.min(96)) * 40).ok()?;
    let place = |rva: u32| -> Option<u64> {
        table.chunks_exact(40).find_map(|s| {
            let (size, at, raw) = (u32_at(s, 16)?, u32_at(s, 12)?, u32_at(s, 20)?);
            let into = rva.checked_sub(at)?;
            (into < size).then(|| u64::from(raw) + u64::from(into))
        })
    };
    let root = place(resources)?;
    // Three levels: the type, the name, the language. Any language will do.
    let mut at = child(f, root, 0, Some(RT_VERSION))?;
    for _ in 0..2 {
        if at & 0x8000_0000 == 0 {
            break;
        }
        at = child(f, root, at & 0x7fff_ffff, None)?;
    }
    if at & 0x8000_0000 != 0 {
        return None;
    }
    let entry = read_at(f, root + u64::from(at), 8).ok()?;
    let (rva, size) = (u32_at(&entry, 0)?, u32_at(&entry, 4)?);
    if size > MAX_RESOURCE {
        return None;
    }
    let data = read_at(f, place(rva)?, size as usize).ok()?;
    let mut out = Version::default();
    walk(&data, 0, &mut out);
    Some(out)
}

/// Where entry `id` (or the first) of the resource directory at `dir` points.
fn child(f: &mut (impl Read + Seek), root: u64, dir: u32, id: Option<u32>) -> Option<u32> {
    let head = read_at(f, root + u64::from(dir), 16).ok()?;
    let count = u16_at(&head, 12)?.checked_add(u16_at(&head, 14)?)?.min(MAX_ENTRIES);
    let entries = read_at(f, root + u64::from(dir) + 16, usize::from(count) * 8).ok()?;
    entries.chunks_exact(8).find_map(|e| (id.is_none_or(|id| u32_at(e, 0) == Some(id))).then(|| u32_at(e, 4))?)
}

/// Reads the nested blocks of a version resource: a length, a value's length,
/// a type, a name, then the value and further blocks, each on 4 bytes.
fn walk(b: &[u8], depth: u32, out: &mut Version) {
    let mut at = 0;
    while let (Some(len), Some(value_len)) = (u16_at(b, at), u16_at(b, at + 2)) {
        let len = usize::from(len);
        let Some(block) = (len >= 6).then(|| b.get(at..at + len)).flatten() else { return };
        let (name, end) = text(block, 6);
        let value = (end + 3) & !3;
        let known = match name.as_str() {
            "CompanyName" => Some(&mut out.company),
            "ProductName" => Some(&mut out.product),
            "ProductVersion" => Some(&mut out.version),
            "FileVersion" if out.version.is_empty() => Some(&mut out.version),
            _ => None,
        };
        if let Some(known) = known {
            *known = text(block, value).0.trim().to_string();
        } else if depth < 3 {
            // Only the root's value is bytes, and only it has both.
            let skip = if depth == 0 { (value + usize::from(value_len) + 3) & !3 } else { value };
            if let Some(inner) = block.get(skip..) {
                walk(inner, depth + 1, out);
            }
        }
        at += (len + 3) & !3;
    }
}

/// The UTF-16 text at `at` up to its end mark, and where that ends.
fn text(b: &[u8], at: usize) -> (String, usize) {
    let mut units = Vec::new();
    let mut at = at;
    while let Some(u) = u16_at(b, at) {
        at += 2;
        if u == 0 {
            break;
        }
        units.push(u);
    }
    (String::from_utf16_lossy(&units), at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_real_module_says_who_made_it() {
        let system = std::env::var("SystemRoot").unwrap();
        let mut f = std::fs::File::open(format!("{system}/System32/kernel32.dll")).unwrap();
        let v = version(&mut f).unwrap();
        assert_eq!(v.company, "Microsoft Corporation");
        assert!(v.product.contains("Windows") && v.version.starts_with("10."), "{v:?}");
    }

    #[test]
    fn damaged_modules_say_nothing() {
        let system = std::env::var("SystemRoot").unwrap();
        let whole = std::fs::read(format!("{system}/System32/version.dll")).unwrap();
        assert!(version(&mut Cursor::new(&whole)).is_some());
        for bad in [&b""[..], b"MZ", b"not a module at all", &[0xff; 4096]] {
            assert_eq!(version(&mut Cursor::new(bad)), None);
        }
        // Cut anywhere, or with any byte of its headers changed: never a panic.
        for cut in (0..whole.len()).step_by(97) {
            let _ = version(&mut Cursor::new(&whole[..cut]));
        }
        let mut hurt = whole.clone();
        for at in 0..1024 {
            for v in [0x00, 0x7f, 0xff] {
                hurt[at] = v;
                let _ = version(&mut Cursor::new(&hurt));
            }
            hurt[at] = whole[at];
        }
    }
}
