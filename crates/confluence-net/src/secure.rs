//! Packet protection for paired Confluence streams (spec §9.3).
//!
//! A sealed packet is `key id (8 bytes) || sequence (8 bytes) || ciphertext ||
//! tag`, encrypted with ChaCha20-Poly1305, with the key id as associated data.
//! The key id names the key without revealing it, so a receiver with several
//! paired peers (two engines on one machine) picks the right one in one look
//! instead of trying them all. The nonce is the sequence in a 96-bit counter
//! (four zero bytes, then the sequence), so one key must never seal two packets
//! with the same sequence: a key belongs to one stream direction of one pairing
//! session. The receiver keeps a sliding window, so packets may arrive late or
//! out of order, but each is accepted at most once, and a packet that fails its
//! tag never uses up its sequence.
//!
//! The key id is stable for one stream direction of one session: an observer of
//! the wire can group packets by stream (not hear them, and not learn the key).
//! That is the cost of not trial-decrypting.

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce, Tag};

/// What a sealed packet adds to the plaintext: the key id, the sequence and the tag.
pub const SEAL_OVERHEAD: usize = 8 + 8 + 16;

/// A name for `key` that is safe to put on the wire: HKDF(key, "key id"),
/// first 8 bytes. It identifies without revealing.
pub fn key_id(key: &[u8; 32]) -> u64 {
    match crate::identity::derive_key(key, b"packet key id") {
        Ok(k) => {
            let mut id = [0u8; 8];
            id.copy_from_slice(&k[..8]);
            u64::from_be_bytes(id)
        }
        // Unreachable for 32 bytes; 0 matches no real key and drops the packet.
        Err(_) => 0,
    }
}

/// How far behind the newest accepted packet a late one may still be.
pub const REPLAY_WINDOW: u64 = 128;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the packet is too long")]
    TooLong,
    #[error("the sequence is exhausted: this key must not be used again")]
    Exhausted,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("packet too short")]
    Short,
    #[error("packet is for another key")]
    NotMine,
    #[error("packet already seen")]
    Replay,
    #[error("packet failed its check")]
    Tampered,
}

fn nonce(seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&seq.to_be_bytes());
    Nonce::from(n)
}

/// The sending half of one stream direction.
pub struct Sealer {
    cipher: ChaCha20Poly1305,
    next: u64,
    id: u64,
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self::with_sequence(key, 0)
    }

    /// Starts at `sequence`. A stream reopened with the same key must not
    /// reuse a nonce, so callers give each instance a fresh random start.
    pub fn with_sequence(key: &[u8; 32], sequence: u64) -> Self {
        Sealer { cipher: ChaCha20Poly1305::new(key.into()), next: sequence, id: key_id(key) }
    }

    /// The sequence the next packet carries.
    pub fn sequence(&self) -> u64 {
        self.next
    }

    /// What goes in the packet header (see [`key_id`]).
    pub fn key_id(&self) -> u64 {
        self.id
    }

    /// Seals `plaintext` into `out` (cleared first) and returns its length.
    /// `out` keeps its allocation across calls.
    pub fn seal(&mut self, plaintext: &[u8], out: &mut Vec<u8>) -> Result<usize, SealError> {
        let seq = self.next;
        let next = seq.checked_add(1).ok_or(SealError::Exhausted)?;
        let id = self.id.to_be_bytes();
        out.clear();
        out.extend_from_slice(&id);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(plaintext);
        let tag =
            self.cipher.encrypt_in_place_detached(&nonce(seq), &id, &mut out[16..]).map_err(|_| SealError::TooLong)?;
        out.extend_from_slice(&tag);
        self.next = next;
        Ok(out.len())
    }
}

/// The receiving half of one stream direction.
pub struct Opener {
    cipher: ChaCha20Poly1305,
    window: ReplayWindow,
    id: u64,
}

impl Opener {
    pub fn new(key: &[u8; 32]) -> Self {
        Opener { cipher: ChaCha20Poly1305::new(key.into()), window: ReplayWindow::default(), id: key_id(key) }
    }

    /// The key id its packets carry (see [`key_id`]).
    pub fn key_id(&self) -> u64 {
        self.id
    }

    /// Checks and decrypts one packet.
    pub fn open(&mut self, packet: &[u8]) -> Result<Vec<u8>, OpenError> {
        let mut out = Vec::new();
        self.open_into(packet, &mut out)?;
        Ok(out)
    }

    /// As [`open`](Self::open), reusing `out`'s allocation.
    pub fn open_into(&mut self, packet: &[u8], out: &mut Vec<u8>) -> Result<(), OpenError> {
        if packet.len() < SEAL_OVERHEAD {
            return Err(OpenError::Short);
        }
        let id = u64::from_be_bytes(packet[..8].try_into().map_err(|_| OpenError::Short)?);
        if id != self.id {
            return Err(OpenError::NotMine);
        }
        let seq = u64::from_be_bytes(packet[8..16].try_into().map_err(|_| OpenError::Short)?);
        if !self.window.would_accept(seq) {
            return Err(OpenError::Replay);
        }
        let body = &packet[16..];
        let (cipher, tag) = body.split_at(body.len() - 16);
        out.clear();
        out.extend_from_slice(cipher);
        self.cipher
            .decrypt_in_place_detached(&nonce(seq), &id.to_be_bytes(), out, Tag::from_slice(tag))
            .map_err(|_| OpenError::Tampered)?;
        // It would accept, and opening did not touch the window.
        self.window.accept(seq);
        Ok(())
    }
}

/// Which sequences have been accepted, as a window over the newest one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayWindow {
    highest: Option<u64>,
    /// Bit `i`: `highest - i` was accepted (only the first [`REPLAY_WINDOW`] bits).
    bits: [u64; 2],
}

impl ReplayWindow {
    /// True if `seq` is new and close enough to the newest one; changes nothing.
    pub fn would_accept(&self, seq: u64) -> bool {
        match self.highest {
            None => true,
            Some(h) if seq > h => true,
            Some(h) => {
                let back = h - seq;
                back < REPLAY_WINDOW && !self.seen(back as usize)
            }
        }
    }

    /// Marks `seq` accepted (true), or refuses it as seen or too old (false).
    pub fn accept(&mut self, seq: u64) -> bool {
        if !self.would_accept(seq) {
            return false;
        }
        match self.highest {
            Some(h) if seq <= h => self.mark((h - seq) as usize),
            _ => {
                self.shift(match self.highest {
                    Some(h) => seq - h,
                    None => 0,
                });
                self.highest = Some(seq);
                self.mark(0);
            }
        }
        true
    }

    fn seen(&self, i: usize) -> bool {
        self.bits[i / 64] >> (i % 64) & 1 == 1
    }

    fn mark(&mut self, i: usize) {
        self.bits[i / 64] |= 1 << (i % 64);
    }

    /// Moves every bit `n` places further back (n < REPLAY_WINDOW here).
    fn shift(&mut self, n: u64) {
        if n == 0 {
            return;
        }
        if n >= REPLAY_WINDOW {
            self.bits = [0, 0];
            return;
        }
        let n = n as u32;
        let (lo, hi) = (self.bits[0], self.bits[1]);
        if n >= 64 {
            self.bits[0] = 0;
            self.bits[1] = lo << (n - 64);
        } else {
            self.bits[0] = lo << n;
            self.bits[1] = (hi << n) | (lo >> (64 - n));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    #[test]
    fn sealed_packets_open_in_order_and_carry_their_sequence() {
        let (mut s, mut o) = (Sealer::new(&KEY), Opener::new(&KEY));
        let mut out = Vec::new();
        for i in 0..3u64 {
            s.seal(format!("packet {i}").as_bytes(), &mut out).unwrap();
            assert_eq!(u64::from_be_bytes(out[..8].try_into().unwrap()), s.key_id(), "the header names the key");
            assert_eq!(u64::from_be_bytes(out[8..16].try_into().unwrap()), i);
            assert_eq!(o.open(&out).unwrap(), format!("packet {i}").into_bytes());
        }
        assert_eq!(s.sequence(), 3);
    }

    #[test]
    fn a_changed_byte_is_refused_and_does_not_use_up_its_sequence() {
        let (mut s, mut o) = (Sealer::new(&KEY), Opener::new(&KEY));
        let mut out = Vec::new();
        s.seal(b"hello", &mut out).unwrap();
        let good = out.clone();
        out[20] ^= 1; // inside the ciphertext
        assert_eq!(o.open(&out), Err(OpenError::Tampered));
        assert_eq!(o.open(&good).unwrap(), b"hello", "the real packet still opens");
        assert_eq!(o.open(&good), Err(OpenError::Replay));
        assert_eq!(o.open(&[0; 8]), Err(OpenError::Short));
    }

    #[test]
    fn another_key_is_recognised_as_not_its_own() {
        let mut s = Sealer::new(&KEY);
        let mut o = Opener::new(&[8; 32]);
        assert_ne!(s.key_id(), o.key_id(), "two keys, two ids");
        assert_eq!(s.key_id(), key_id(&KEY), "stable for one key");
        let mut out = Vec::new();
        s.seal(b"secret", &mut out).unwrap();
        assert_eq!(o.open(&out), Err(OpenError::NotMine), "refused before any decrypting");
    }

    #[test]
    fn the_window_keeps_late_packets_and_forgets_old_ones() {
        let mut w = ReplayWindow::default();
        assert!(w.accept(200));
        assert!(!w.accept(200), "seen");
        assert!(w.accept(73), "127 behind the newest: inside the window");
        assert!(!w.accept(72), "128 behind: outside");
        assert!(w.accept(1000), "far ahead moves the window");
        assert!(!w.accept(73), "now far behind");
    }

    #[test]
    fn the_window_slides_across_both_words() {
        let mut w = ReplayWindow::default();
        assert!(w.accept(0));
        assert!(w.accept(64));
        assert!(w.accept(1), "a bit moved from the second word to the first");
        assert!(!w.accept(1));
        assert!(w.accept(63));
        assert!(!w.accept(0), "still remembered");
        assert!(w.accept(u64::MAX));
        assert!(!w.accept(u64::MAX));
        assert!(w.accept(u64::MAX - 1));
    }
}
