//! VST3 class ids as text: the 32-digit hexadecimal strings `.vstpreset`
//! files and the SDK's `FUID::toString` use.
//!
//! The in-memory byte order of a `TUID` differs between Windows and other
//! platforms; the string does not. This follows the VST3 SDK's `FUID`
//! conversion and the `vst3` crate's `uid` helper.

use std::ffi::c_char;

use vst3::Steinberg::TUID;

/// The canonical text of `tuid`: four 32-bit words, upper-case hexadecimal.
pub(crate) fn to_string(tuid: &TUID) -> String {
    let [a, b, c, d] = words(tuid);
    format!("{a:08X}{b:08X}{c:08X}{d:08X}")
}

/// Parses canonical text back into a `TUID`; `None` unless it is 32 hex digits.
pub(crate) fn from_string(text: &str) -> Option<TUID> {
    let text = text.trim();
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let word = |i: usize| u32::from_str_radix(&text[i * 8..i * 8 + 8], 16).ok();
    let (a, b, c, d) = (word(0)?, word(1)?, word(2)?, word(3)?);
    let mut bytes = [0u8; 16];
    if cfg!(target_os = "windows") {
        bytes[0..4].copy_from_slice(&a.to_le_bytes());
        let low = (b >> 16) as u16;
        let high = (b & 0xffff) as u16;
        bytes[4..6].copy_from_slice(&low.to_le_bytes());
        bytes[6..8].copy_from_slice(&high.to_le_bytes());
        bytes[8..12].copy_from_slice(&c.to_be_bytes());
        bytes[12..16].copy_from_slice(&d.to_be_bytes());
    } else {
        bytes[0..4].copy_from_slice(&a.to_be_bytes());
        bytes[4..8].copy_from_slice(&b.to_be_bytes());
        bytes[8..12].copy_from_slice(&c.to_be_bytes());
        bytes[12..16].copy_from_slice(&d.to_be_bytes());
    }
    Some(bytes.map(|b| b as c_char))
}

/// The four words of the canonical text, undoing the platform's storage order.
fn words(tuid: &TUID) -> [u32; 4] {
    let b: [u8; 16] = tuid.map(|byte| byte as u8);
    let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    if cfg!(target_os = "windows") {
        let le16 = |i: usize| u32::from(u16::from_le_bytes([b[i], b[i + 1]]));
        [u32::from_le_bytes([b[0], b[1], b[2], b[3]]), (le16(4) << 16) | le16(6), be(8), be(12)]
    } else {
        [be(0), be(4), be(8), be(12)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_through_a_tuid() {
        let tuid = vst3::uid(0x84E8DE5F, 0x92554F53, 0x96FAE413, 0x3C935A18);
        assert_eq!(to_string(&tuid), "84E8DE5F92554F5396FAE4133C935A18");
        assert_eq!(from_string("84E8DE5F92554F5396FAE4133C935A18"), Some(tuid));
        // Lower case and padding spaces are accepted; the result is canonical.
        assert_eq!(from_string(" 84e8de5f92554f5396fae4133c935a18 "), Some(tuid));
    }

    #[test]
    fn malformed_text_is_refused() {
        assert_eq!(from_string(""), None);
        assert_eq!(from_string("84E8DE5F"), None);
        assert_eq!(from_string("84E8DE5F92554F5396FAE4133C935A1Z"), None);
        assert_eq!(from_string("84E8DE5F92554F5396FAE4133C935A181"), None);
    }
}
