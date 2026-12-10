//! Pairing two engines (spec §9.3): first contact with a fingerprint the
//! people at both machines approve, then per-session keys.
//!
//! The exchange is four messages over any transport (the host carries them as
//! UDP datagrams):
//!
//! 1. **Hello** (initiator → responder): its public key and a nonce.
//! 2. **Ready** (responder → initiator), after its user approved: its key and nonce.
//! 3. **Confirm** (initiator → responder), after its user approved: a tag proving
//!    possession of its key and that it saw the responder's.
//! 4. **Finish** (responder → initiator): a tag proving the responder accepted it.
//!
//! Both then derive the same two directional keys from X25519 and the whole
//! transcript. The fingerprints are of the public keys: each user compares the
//! peer's fingerprint on their screen with the same fingerprint on the peer's
//! screen before approving. Nothing here is trusted before the tags verify.

use serde::{Deserialize, Serialize};
use x25519_dalek::PublicKey;

use crate::identity::{derive_key, fingerprint, Identity};

/// The first bytes of every pairing datagram (RTP packets never start like it).
pub const MAGIC: [u8; 6] = *b"CFPAIR";
/// Bumped when the messages change shape.
pub const VERSION: u8 = 1;
/// Longest accepted pairing packet.
pub const MAX_PACKET: usize = 256;

/// One pairing message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Initiator to responder: this key, this nonce.
    Hello { key: [u8; 32], nonce: [u8; 32] },
    /// Responder to initiator, after its user approved.
    Ready { key: [u8; 32], nonce: [u8; 32] },
    /// Initiator to responder, after its user approved.
    Confirm { tag: [u8; 32] },
    /// Responder to initiator: the responder accepted the confirmation.
    Finish { tag: [u8; 32] },
    /// Either side: no pairing (0: the user said no, 1: something was wrong).
    Deny { reason: u8 },
}

impl Message {
    /// The datagram for this message.
    pub fn encode(&self) -> Result<Vec<u8>, PairError> {
        let body = postcard::to_allocvec(self).map_err(|_| PairError::Malformed)?;
        let mut out = Vec::with_capacity(MAGIC.len() + 1 + body.len());
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes a pairing datagram; `Ok(None)` if it is not one (an RTP packet,
    /// say), so a shared socket can dispatch on it.
    pub fn decode(bytes: &[u8]) -> Result<Option<Message>, PairError> {
        if !bytes.starts_with(&MAGIC) {
            return Ok(None);
        }
        let Some((&version, body)) = bytes.get(MAGIC.len()).map(|v| (v, &bytes[MAGIC.len() + 1..])) else {
            return Err(PairError::Malformed);
        };
        if version != VERSION {
            return Err(PairError::Version(version));
        }
        if bytes.len() > MAX_PACKET {
            return Err(PairError::Malformed);
        }
        postcard::from_bytes(body).map(Some).map_err(|_| PairError::Malformed)
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PairError {
    #[error("not a pairing packet")]
    Malformed,
    #[error("pairing protocol version {0} is not supported")]
    Version(u8),
    #[error("unexpected message in this state")]
    Unexpected,
    #[error("the peer's key is not usable")]
    LowOrder,
    #[error("the peer's confirmation does not match")]
    BadTag,
    #[error("key derivation failed")]
    Derive,
    #[error("no randomness: {0}")]
    Random(String),
}

/// Which end of the exchange this engine is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

/// What the user or the protocol is waiting on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Initiator: Hello sent, waiting for Ready.
    AwaitingReply,
    /// The peer is known: the user is asked to approve its fingerprint.
    Asking,
    /// Responder: Ready sent, waiting for the initiator's Confirm.
    AwaitingConfirm,
    /// Initiator: Confirm sent, waiting for Finish.
    AwaitingFinish,
    /// Both approved; the keys are ready.
    Established,
    /// The user or the peer said no.
    Denied,
}

/// What a user is asked about, on either machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairRequest {
    /// The peer's X25519 public key.
    pub peer: [u8; 32],
    /// What to compare with the other machine's screen.
    pub fingerprint: String,
}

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

/// The pairing state machine for one peer.
pub struct Pairing {
    role: Role,
    state: State,
    local: PublicKey,
    peer: Option<PublicKey>,
    nonce_local: [u8; 32],
    nonce_peer: Option<[u8; 32]>,
    keys: Option<SessionKeys>,
}

/// A nonce from the OS.
pub fn random_nonce() -> Result<[u8; 32], PairError> {
    let mut n = [0u8; 32];
    getrandom::fill(&mut n).map_err(|e| PairError::Random(e.to_string()))?;
    Ok(n)
}

/// Compares two tags without stopping at the first differing byte.
fn tag_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Pairing {
    /// Starts an exchange to `peer`'s machine: the state and the Hello to send.
    pub fn start(identity: &Identity, nonce: [u8; 32]) -> (Self, Message) {
        let me = Self {
            role: Role::Initiator,
            state: State::AwaitingReply,
            local: identity.public(),
            peer: None,
            nonce_local: nonce,
            nonce_peer: None,
            keys: None,
        };
        let hello = Message::Hello { key: me.local.to_bytes(), nonce };
        (me, hello)
    }

    /// The responder's side of a Hello: the peer is known, the user is asked.
    pub fn answer(identity: &Identity, hello: &Message, nonce: [u8; 32]) -> Result<Self, PairError> {
        let Message::Hello { key, nonce: peer_nonce } = hello else {
            return Err(PairError::Unexpected);
        };
        Ok(Self {
            role: Role::Responder,
            state: State::Asking,
            local: identity.public(),
            peer: Some(PublicKey::from(*key)),
            nonce_local: nonce,
            nonce_peer: Some(*peer_nonce),
            keys: None,
        })
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The keys, once both sides approved.
    pub fn keys(&self) -> Option<&SessionKeys> {
        self.keys.as_ref()
    }

    /// What the user is being asked to approve, if anyone is.
    pub fn request(&self) -> Option<PairRequest> {
        if self.state != State::Asking {
            return None;
        }
        let peer = self.peer?;
        Some(PairRequest { peer: peer.to_bytes(), fingerprint: fingerprint(&peer) })
    }

    /// The user approved the peer: the next message to send.
    pub fn approve(&mut self, identity: &Identity) -> Result<Option<Message>, PairError> {
        if self.state != State::Asking {
            return Err(PairError::Unexpected);
        }
        match self.role {
            Role::Responder => {
                self.state = State::AwaitingConfirm;
                Ok(Some(Message::Ready { key: self.local.to_bytes(), nonce: self.nonce_local }))
            }
            Role::Initiator => {
                // The keys are only kept once the responder's Finish verifies.
                let (_, confirm, _) = self.derive(identity)?;
                self.state = State::AwaitingFinish;
                Ok(Some(Message::Confirm { tag: confirm }))
            }
        }
    }

    /// The user said no: what to send and the state to keep.
    pub fn deny(&mut self) -> Message {
        self.state = State::Denied;
        self.keys = None;
        Message::Deny { reason: 0 }
    }

    /// Handles one message from the peer; returns what to send back.
    pub fn handle(&mut self, identity: &Identity, msg: &Message) -> Result<Vec<Message>, PairError> {
        if let Message::Deny { .. } = msg {
            self.state = State::Denied;
            self.keys = None;
            return Ok(Vec::new());
        }
        match (self.role, self.state, msg) {
            (Role::Initiator, State::AwaitingReply, Message::Ready { key, nonce }) => {
                self.peer = Some(PublicKey::from(*key));
                self.nonce_peer = Some(*nonce);
                self.state = State::Asking;
                Ok(Vec::new())
            }
            (Role::Responder, State::AwaitingConfirm, Message::Confirm { tag }) => {
                let (keys, confirm, finish) = self.derive(identity)?;
                if !tag_eq(&confirm, tag) {
                    return Err(PairError::BadTag);
                }
                self.keys = Some(keys);
                self.state = State::Established;
                Ok(vec![Message::Finish { tag: finish }])
            }
            (Role::Initiator, State::AwaitingFinish, Message::Finish { tag }) => {
                let (keys, _, finish) = self.derive(identity)?;
                if !tag_eq(&finish, tag) {
                    return Err(PairError::BadTag);
                }
                self.keys = Some(keys);
                self.state = State::Established;
                Ok(Vec::new())
            }
            _ => Err(PairError::Unexpected),
        }
    }

    /// The transcript both ends build: version, initiator key, responder key,
    /// initiator nonce, responder nonce.
    fn transcript(&self) -> Option<Vec<u8>> {
        let peer = self.peer?;
        let peer_nonce = self.nonce_peer?;
        let (a, b, na, nb) = match self.role {
            Role::Initiator => (self.local, peer, self.nonce_local, peer_nonce),
            Role::Responder => (peer, self.local, peer_nonce, self.nonce_local),
        };
        let mut t = b"confluence pairing v1".to_vec();
        t.extend_from_slice(a.as_bytes());
        t.extend_from_slice(b.as_bytes());
        t.extend_from_slice(&na);
        t.extend_from_slice(&nb);
        Some(t)
    }

    /// The session keys and both confirmation tags. None of it is trusted
    /// until the peer's tag matches.
    fn derive(&self, identity: &Identity) -> Result<(SessionKeys, [u8; 32], [u8; 32]), PairError> {
        let peer = self.peer.ok_or(PairError::Unexpected)?;
        let shared = identity.agree(&peer).ok_or(PairError::LowOrder)?;
        let transcript = self.transcript().ok_or(PairError::Unexpected)?;
        let master = derive_key(&shared, &transcript).map_err(|_| PairError::Derive)?;
        let k = |ctx: &[u8]| derive_key(&master, ctx).map_err(|_| PairError::Derive);
        Ok((
            SessionKeys {
                initiator_to_responder: k(b"audio initiator to responder")?,
                responder_to_initiator: k(b"audio responder to initiator")?,
            },
            k(b"confirm initiator")?,
            k(b"confirm responder")?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> Identity {
        let path = std::env::temp_dir().join(format!("confluence-pair-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Identity::load_or_create(&path).unwrap()
    }

    /// Runs both ends to Established, returning both key sets.
    fn pair(a: &Identity, b: &Identity) -> (SessionKeys, SessionKeys) {
        let (mut init, hello) = Pairing::start(a, [1; 32]);
        let mut resp = Pairing::answer(b, &hello, [2; 32]).unwrap();
        assert_eq!(resp.request().unwrap().fingerprint, a.fingerprint(), "the responder is shown the initiator");
        let ready = resp.approve(b).unwrap().unwrap();
        assert!(init.handle(a, &ready).unwrap().is_empty());
        assert_eq!(init.request().unwrap().fingerprint, b.fingerprint(), "the initiator is shown the responder");
        let confirm = init.approve(a).unwrap().unwrap();
        let finish = resp.handle(b, &confirm).unwrap();
        assert_eq!(finish.len(), 1);
        assert!(init.handle(a, &finish[0]).unwrap().is_empty());
        assert_eq!((init.state(), resp.state()), (State::Established, State::Established));
        (init.keys().unwrap().clone(), resp.keys().unwrap().clone())
    }

    #[test]
    fn both_ends_approve_and_derive_the_same_keys() {
        let (a, b) = (identity("a"), identity("b"));
        let (ka, kb) = pair(&a, &b);
        assert_eq!(ka, kb);
        assert_ne!(ka.initiator_to_responder, ka.responder_to_initiator, "directions differ");
    }

    #[test]
    fn a_tampered_tag_establishes_nothing() {
        let (a, b) = (identity("a2"), identity("b2"));
        let (mut init, hello) = Pairing::start(&a, [3; 32]);
        let mut resp = Pairing::answer(&b, &hello, [4; 32]).unwrap();
        let ready = resp.approve(&b).unwrap().unwrap();
        init.handle(&a, &ready).unwrap();
        let confirm = init.approve(&a).unwrap().unwrap();
        let Message::Confirm { mut tag } = confirm else { panic!() };
        tag[0] ^= 1;
        assert_eq!(resp.handle(&b, &Message::Confirm { tag }), Err(PairError::BadTag));
        assert_eq!(resp.state(), State::AwaitingConfirm, "still waiting for the real one");
        assert!(resp.keys().is_none());
    }

    #[test]
    fn a_denial_ends_it_and_a_low_order_key_is_refused() {
        let (a, b) = (identity("a3"), identity("b3"));
        let (mut init, hello) = Pairing::start(&a, [5; 32]);
        let mut resp = Pairing::answer(&b, &hello, [6; 32]).unwrap();
        let deny = resp.deny();
        init.handle(&a, &deny).unwrap();
        assert_eq!(init.state(), State::Denied);

        // A low-order peer key is caught where the secret would be derived.
        let bad = Message::Hello { key: [0; 32], nonce: [0; 32] };
        let mut resp = Pairing::answer(&b, &bad, [7; 32]).unwrap();
        assert!(resp.approve(&b).unwrap().is_some(), "the responder still offers its key");
        assert_eq!(resp.handle(&b, &Message::Confirm { tag: [0; 32] }), Err(PairError::LowOrder));
    }

    #[test]
    fn messages_go_out_of_order_and_out_of_place() {
        let (a, b) = (identity("a4"), identity("b4"));
        let (mut init, _hello) = Pairing::start(&a, [8; 32]);
        let confirm = Message::Confirm { tag: [9; 32] };
        assert_eq!(init.handle(&a, &confirm), Err(PairError::Unexpected), "nothing was sent yet");
        let ready = Message::Ready { key: b.public().to_bytes(), nonce: [9; 32] };
        assert!(matches!(Pairing::answer(&b, &ready, [9; 32]), Err(PairError::Unexpected)));
    }

    #[test]
    fn packets_round_trip_and_non_pairing_bytes_are_not_ours() {
        let messages = [
            Message::Hello { key: [1; 32], nonce: [2; 32] },
            Message::Ready { key: [3; 32], nonce: [4; 32] },
            Message::Confirm { tag: [5; 32] },
            Message::Finish { tag: [6; 32] },
            Message::Deny { reason: 1 },
        ];
        for m in messages {
            let bytes = m.encode().unwrap();
            assert_eq!(Message::decode(&bytes).unwrap(), Some(m));
        }
        let rtp = [0x80, 0x60, 0x00, 0x01];
        assert_eq!(Message::decode(&rtp).unwrap(), None);
        let mut bad = MAGIC.to_vec();
        bad.push(VERSION);
        bad.extend_from_slice(&[0xff; 8]);
        assert_eq!(Message::decode(&bad), Err(PairError::Malformed));
        let mut future = MAGIC.to_vec();
        future.push(VERSION + 1);
        assert_eq!(Message::decode(&future), Err(PairError::Version(VERSION + 1)));
    }
}
