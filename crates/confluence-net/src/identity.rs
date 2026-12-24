//! The engine's long-term identity (spec §9.3): an X25519 key kept in a file,
//! its public key, and the short fingerprint people compare out loud.
//!
//! The key file is 32 raw bytes. It is written with `create_new`, so two
//! engines starting together agree on one key instead of overwriting each
//! other, and it lives in the user's own data directory - never in a
//! repository. The matching public key is what peers pin after pairing.

use std::io::Write;
use std::path::Path;

use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: expected 32 bytes of key, found {found}")]
    Size { path: String, found: usize },
    #[error("{path}: another process created it and it cannot be read")]
    Race { path: String },
    #[error("no randomness: {0}")]
    Randomness(String),
    #[error("key derivation failed")]
    Derive,
}

fn io_error(path: &Path, source: std::io::Error) -> IdentityError {
    IdentityError::Io { path: path.display().to_string(), source }
}

/// This engine's long-term key. The secret is zeroized on drop.
pub struct Identity {
    secret: StaticSecret,
}

impl Identity {
    /// Reads the key at `path`, or makes one and writes it first.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        if let Some(id) = Self::load(path)? {
            return Ok(id);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| IdentityError::Randomness(e.to_string()))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| io_error(path, e))?;
        }
        // Written beside its place and then put there whole: neither a reader
        // nor a crash ever finds half a key.
        let mut fresh = path.as_os_str().to_owned();
        fresh.push(format!(".{}-{}.new", std::process::id(), to_hex(&bytes_of_chance()?)));
        let fresh = std::path::PathBuf::from(fresh);
        let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&fresh).and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()
        });
        // Unlike a rename, a link never takes the place of a key that is there.
        let placed = written.and_then(|()| match std::fs::hard_link(&fresh, path) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists && !path.exists() => std::fs::rename(&fresh, path),
            r => r,
        });
        let _ = std::fs::remove_file(&fresh);
        match placed {
            Ok(()) => Ok(Self { secret: StaticSecret::from(bytes) }),
            // Another process won the race: use what it wrote.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Self::load(path)?.ok_or_else(|| IdentityError::Race { path: path.display().to_string() })
            }
            Err(e) => Err(io_error(path, e)),
        }
    }

    /// The key at `path`, if there is one. A file of the wrong size is an error,
    /// never silently replaced: it may be a key someone else still trusts.
    pub fn load(path: &Path) -> Result<Option<Self>, IdentityError> {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() == 32 => {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                Ok(Some(Self { secret: StaticSecret::from(key) }))
            }
            Ok(bytes) => Err(IdentityError::Size { path: path.display().to_string(), found: bytes.len() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(path, e)),
        }
    }

    pub fn public(&self) -> PublicKey {
        PublicKey::from(&self.secret)
    }

    /// Runs `f` with the secret key bytes, for a handshake library that needs
    /// them (Noise). The copy is zeroized afterwards; prefer [`agree`](Self::agree).
    pub fn with_secret<R>(&self, f: impl FnOnce(&[u8; 32]) -> R) -> R {
        use zeroize::Zeroize;
        let mut bytes = self.secret.to_bytes();
        let out = f(&bytes);
        bytes.zeroize();
        out
    }

    /// The raw shared secret with `peer`, or `None` if it is a low-order point
    /// (which would make the secret all zeros).
    pub fn agree(&self, peer: &PublicKey) -> Option<[u8; 32]> {
        let shared = self.secret.diffie_hellman(peer);
        shared.was_contributory().then(|| shared.to_bytes())
    }

    /// What people compare out loud (see [`fingerprint`]).
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public())
    }
}

fn bytes_of_chance() -> Result<[u8; 4], IdentityError> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).map_err(|e| IdentityError::Randomness(e.to_string()))?;
    Ok(b)
}

/// The first 128 bits of SHA-256 of the public key.
pub fn fingerprint_bytes(peer: &PublicKey) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&Sha256::digest(peer.as_bytes())[..16]);
    out
}

/// A key's fingerprint as eight groups of four hex digits: short enough to
/// read, long enough that a different key cannot collide by accident.
pub fn fingerprint(peer: &PublicKey) -> String {
    fingerprint_text(&fingerprint_bytes(peer))
}

/// How a fingerprint is written on screens.
pub fn fingerprint_text(bytes: &[u8; 16]) -> String {
    bytes.chunks(2).map(to_hex).collect::<Vec<_>>().join(" ")
}

/// Bytes as lowercase hex (keys, tags, fingerprints).
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A 32-byte key from 64 hex digits.
pub fn key_from_hex(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

/// One 32-byte key from a shared secret and a context: the transcript of who
/// is talking to whom, in which direction. Both sides must build the same
/// context for the same key.
pub fn derive_key(shared: &[u8; 32], context: &[u8]) -> Result<[u8; 32], IdentityError> {
    let hk = Hkdf::<Sha256>::new(Some(b"confluence-pairing"), shared);
    let mut key = [0u8; 32];
    hk.expand(context, &mut key).map_err(|_| IdentityError::Derive)?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_made_once_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.key");
        let a = Identity::load_or_create(&path).unwrap();
        let b = Identity::load_or_create(&path).unwrap();
        assert_eq!(a.public(), b.public(), "the same file is the same identity");
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
    }

    #[test]
    fn a_damaged_key_file_is_an_error_not_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.key");
        std::fs::write(&path, [1, 2, 3]).unwrap();
        assert!(matches!(Identity::load(&path), Err(IdentityError::Size { found: 3, .. })));
        assert!(Identity::load_or_create(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [1, 2, 3], "left for its owner to inspect");
    }

    #[test]
    fn engines_starting_together_share_one_whole_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.key");
        let keys: Vec<_> = std::thread::scope(|s| {
            let all: Vec<_> = (0..8).map(|_| s.spawn(|| Identity::load_or_create(&path).unwrap().public())).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(keys.iter().all(|k| k.as_bytes() == keys[0].as_bytes()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is left beside it");
    }

    #[test]
    fn two_identities_agree_on_one_secret_and_look_different() {
        let dir = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(&dir.path().join("a")).unwrap();
        let b = Identity::load_or_create(&dir.path().join("b")).unwrap();
        let ab = a.agree(&b.public()).unwrap();
        let ba = b.agree(&a.public()).unwrap();
        assert_eq!(ab, ba, "both ends derive the same secret");
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint().len(), 8 * 4 + 7, "eight groups of four");
        // A low-order point gives no usable secret.
        assert_eq!(a.agree(&PublicKey::from([0u8; 32])), None);
    }

    #[test]
    fn a_context_makes_a_different_key() {
        let shared = [9u8; 32];
        let one = derive_key(&shared, b"a to b").unwrap();
        let two = derive_key(&shared, b"b to a").unwrap();
        assert_ne!(one, two, "directions never share a key");
        assert_eq!(one, derive_key(&shared, b"a to b").unwrap(), "deterministic");
    }
}
