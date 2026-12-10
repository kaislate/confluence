//! Noise handshakes for engine streams (spec §9.3): the ephemeral handshake
//! that gives forward secrecy.
//!
//! - [`Pattern::Xx`] for first contact: both static keys are exchanged (and
//!   hidden) inside the handshake, so each side can show the other's
//!   fingerprint for approval afterwards.
//! - [`Pattern::Ik`] once a peer's key is pinned: the initiator already knows
//!   the responder's static key, and the responder learns the initiator's.
//!
//! The handshake authenticates keys but does not decide trust: a user approves
//! the fingerprints, and only then should [`Handshake::exchange`] be called.
//! Each side sends one random seed through the resulting transport, and the
//! audio keys are derived from both seeds - so the keys are ephemeral even
//! though the identities are long-lived.

use sha2::{Digest, Sha256};
use snow::{params::NoiseParams, Builder, HandshakeState, TransportState};
use x25519_dalek::PublicKey;
use zeroize::Zeroize;

use crate::identity::{derive_key, Identity};

/// The two directions of one paired session. The initiator's stream uses the
/// first key to send and the second to receive; the responder the reverse.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionKeys {
    pub initiator_to_responder: [u8; 32],
    pub responder_to_initiator: [u8; 32],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionKeys").finish_non_exhaustive()
    }
}

impl Drop for SessionKeys {
    fn drop(&mut self) {
        self.initiator_to_responder.zeroize();
        self.responder_to_initiator.zeroize();
    }
}

/// First contact: both static keys inside the handshake.
pub const XX: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
/// Reconnect to a pinned peer.
pub const IK: &str = "Noise_IK_25519_ChaChaPoly_SHA256";

/// The same magic the static exchange uses; the version says which protocol.
pub const MAGIC: [u8; 6] = *b"CFPAIR";
/// Version of the Noise framing (1 was the retired static exchange, 2 the
/// first sealed-stream generation). Bumped whenever the sealed packet format
/// changes, so mixed builds refuse to pair instead of streaming silence.
pub const VERSION: u8 = 3;

/// Frames one Noise message (handshake or seed) for the pairing socket.
pub fn frame(pattern: Pattern, message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAGIC.len() + 2 + message.len());
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(match pattern {
        Pattern::Xx => 1,
        Pattern::Ik => 2,
    });
    out.extend_from_slice(message);
    out
}

/// The pattern and Noise message inside a pairing datagram, or `None` if it
/// is not one.
pub fn unframe(bytes: &[u8]) -> Option<(Pattern, &[u8])> {
    let header = MAGIC.len() + 2;
    if bytes.len() <= header || !bytes.starts_with(&MAGIC) || bytes[MAGIC.len()] != VERSION {
        return None;
    }
    let pattern = match bytes[MAGIC.len() + 1] {
        1 => Pattern::Xx,
        2 => Pattern::Ik,
        _ => return None,
    };
    Some((pattern, &bytes[header..]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    Xx,
    Ik,
}

impl Pattern {
    fn params(self) -> &'static str {
        match self {
            Pattern::Xx => XX,
            Pattern::Ik => IK,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NoiseError {
    #[error("noise: {0}")]
    Snow(#[from] snow::Error),
    #[error("no randomness: {0}")]
    Random(String),
    #[error("key derivation failed")]
    Derive,
    #[error("the handshake is not finished")]
    NotFinished,
    #[error("the handshake payload is not empty")]
    Payload,
    #[error("the peer's seed message is malformed")]
    BadSeed,
}

/// 32 random bytes for the seed exchange.
pub fn random_seed() -> Result<[u8; 32], NoiseError> {
    let mut n = [0u8; 32];
    getrandom::fill(&mut n).map_err(|e| NoiseError::Random(e.to_string()))?;
    Ok(n)
}

/// One Noise handshake in progress.
pub struct Handshake {
    state: HandshakeState,
    pattern: Pattern,
    initiator: bool,
}

fn handshake(
    pattern: Pattern,
    identity: &Identity,
    peer: Option<&PublicKey>,
    prologue: &[u8],
    initiator: bool,
) -> Result<Handshake, NoiseError> {
    let params: NoiseParams = pattern.params().parse()?;
    // The builder borrows the key bytes, so it is built and used inside
    // `with_secret`, which zeroizes them afterwards; the state keeps its own copy.
    let state = identity.with_secret(|secret| {
        let mut b = Builder::new(params).prologue(prologue)?;
        if let Some(p) = peer {
            b = b.remote_public_key(p.as_bytes())?;
        }
        let b = b.local_private_key(secret)?;
        if initiator {
            b.build_initiator()
        } else {
            b.build_responder()
        }
    })?;
    Ok(Handshake { state, pattern, initiator })
}

impl Handshake {
    /// First contact, initiator.
    pub fn xx(identity: &Identity, prologue: &[u8]) -> Result<Self, NoiseError> {
        handshake(Pattern::Xx, identity, None, prologue, true)
    }

    /// First contact, responder.
    pub fn xx_responder(identity: &Identity, prologue: &[u8]) -> Result<Self, NoiseError> {
        handshake(Pattern::Xx, identity, None, prologue, false)
    }

    /// Reconnect, initiator: `peer` is the pinned key.
    pub fn ik(identity: &Identity, peer: &PublicKey, prologue: &[u8]) -> Result<Self, NoiseError> {
        handshake(Pattern::Ik, identity, Some(peer), prologue, true)
    }

    /// Reconnect, responder.
    pub fn ik_responder(identity: &Identity, prologue: &[u8]) -> Result<Self, NoiseError> {
        handshake(Pattern::Ik, identity, None, prologue, false)
    }

    pub fn pattern(&self) -> Pattern {
        self.pattern
    }

    /// True on the end that started it.
    pub fn is_initiator(&self) -> bool {
        self.initiator
    }

    /// The next handshake message to send.
    pub fn write(&mut self) -> Result<Vec<u8>, NoiseError> {
        let mut buf = vec![0u8; 1024];
        let n = self.state.write_message(&[], &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Handles one handshake message.
    pub fn read(&mut self, message: &[u8]) -> Result<(), NoiseError> {
        let mut payload = vec![0u8; 1024];
        let n = self.state.read_message(message, &mut payload)?;
        if n != 0 {
            return Err(NoiseError::Payload);
        }
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// The peer's static public key, once the handshake has carried it: what
    /// the user's approval pins and what the fingerprint is of.
    pub fn peer_static(&self) -> Option<PublicKey> {
        let bytes = self.state.get_remote_static()?;
        let key: [u8; 32] = bytes.try_into().ok()?;
        Some(PublicKey::from(key))
    }

    /// Finishes the handshake and sends one random seed through the encrypted
    /// transport. The caller sends the returned message to the peer, then
    /// passes the peer's to [`Keys::finish`].
    pub fn exchange(self, seed: [u8; 32]) -> Result<(Keys, Vec<u8>), NoiseError> {
        if !self.state.is_handshake_finished() {
            return Err(NoiseError::NotFinished);
        }
        let hash = self.state.get_handshake_hash().to_vec();
        let mut transport = self.state.into_transport_mode()?;
        let mut msg = [0u8; 64];
        let n = transport.write_message(&seed, &mut msg)?;
        Ok((Keys { transport: Some(transport), seed, initiator: self.initiator, hash }, msg[..n].to_vec()))
    }
}

/// The seed exchange that turns a finished handshake into audio keys.
pub struct Keys {
    transport: Option<TransportState>,
    seed: [u8; 32],
    initiator: bool,
    /// The handshake hash: binds the audio keys to this exact exchange.
    hash: Vec<u8>,
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

impl Keys {
    /// Opens the peer's seed and derives the two directional audio keys.
    pub fn finish(mut self, peer_message: &[u8]) -> Result<SessionKeys, NoiseError> {
        let mut transport = self.transport.take().ok_or(NoiseError::NotFinished)?;
        let mut seed_peer = [0u8; 32];
        let n = transport.read_message(peer_message, &mut seed_peer)?;
        if n != seed_peer.len() {
            return Err(NoiseError::BadSeed);
        }
        let (a, b) = if self.initiator { (self.seed, seed_peer) } else { (seed_peer, self.seed) };
        // The handshake proved who the peer is; these seeds are fresh from both
        // ends, so the keys below are new for every session.
        let mut h = Sha256::new();
        h.update(a);
        h.update(b);
        h.update(&self.hash);
        h.update(b"confluence noise audio");
        let shared: [u8; 32] = h.finalize().into();
        let k = |ctx: &[u8]| derive_key(&shared, ctx).map_err(|_| NoiseError::Derive);
        Ok(SessionKeys {
            initiator_to_responder: k(b"noise audio initiator to responder")?,
            responder_to_initiator: k(b"noise audio responder to initiator")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> Identity {
        let path = std::env::temp_dir().join(format!("confluence-noise-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Identity::load_or_create(&path).unwrap()
    }

    /// Runs a handshake to completion, returning both ends.
    fn run(mut a: Handshake, mut b: Handshake) -> (Handshake, Handshake) {
        while !a.is_finished() || !b.is_finished() {
            if !a.is_finished() {
                let m = a.write().unwrap();
                b.read(&m).unwrap();
            }
            if !b.is_finished() {
                let m = b.write().unwrap();
                a.read(&m).unwrap();
            }
        }
        (a, b)
    }

    #[test]
    fn xx_exchanges_both_keys_and_one_set_of_audio_keys() {
        let (a, b) = (identity("xa"), identity("xb"));
        let (ha, hb) = run(Handshake::xx(&a, b"test").unwrap(), Handshake::xx_responder(&b, b"test").unwrap());
        assert_eq!(ha.peer_static().unwrap(), b.public());
        assert_eq!(hb.peer_static().unwrap(), a.public());
        let (ka, ma) = ha.exchange([1; 32]).unwrap();
        let (kb, mb) = hb.exchange([2; 32]).unwrap();
        assert_eq!(ka.finish(&mb).unwrap(), kb.finish(&ma).unwrap());
    }

    #[test]
    fn ik_authenticates_both_sides_against_a_pinned_key() {
        let (a, b) = (identity("ia"), identity("ib"));
        let (ha, hb) = run(Handshake::ik(&a, &b.public(), b"ik").unwrap(), Handshake::ik_responder(&b, b"ik").unwrap());
        assert_eq!(ha.peer_static().unwrap(), b.public(), "the pinned key");
        assert_eq!(hb.peer_static().unwrap(), a.public(), "learned inside");
    }

    #[test]
    fn a_changed_handshake_byte_is_refused() {
        let (a, b) = (identity("ta"), identity("tb"));
        let mut ha = Handshake::xx(&a, b"tamper").unwrap();
        let mut hb = Handshake::xx_responder(&b, b"tamper").unwrap();
        let m1 = ha.write().unwrap();
        hb.read(&m1).unwrap();
        let mut m2 = hb.write().unwrap();
        m2[5] ^= 1;
        assert!(ha.read(&m2).is_err());
    }

    #[test]
    fn framed_messages_name_their_pattern_and_rtp_is_not_ours() {
        for p in [Pattern::Xx, Pattern::Ik] {
            let bytes = frame(p, b"hello");
            assert_eq!(unframe(&bytes), Some((p, &b"hello"[..])));
        }
        assert_eq!(unframe(&[0x80, 0x60, 0, 1]), None, "RTP");
        let mut bad = frame(Pattern::Xx, b"x");
        bad[7] = 9;
        assert_eq!(unframe(&bad), None, "unknown pattern");
    }

    #[test]
    fn a_different_prologue_cannot_finish() {
        let (a, b) = (identity("pa"), identity("pb"));
        let mut ha = Handshake::xx(&a, b"one").unwrap();
        let mut hb = Handshake::xx_responder(&b, b"two").unwrap();
        let m1 = ha.write().unwrap();
        hb.read(&m1).unwrap();
        let m2 = hb.write().unwrap();
        assert!(ha.read(&m2).is_err());
    }
}
