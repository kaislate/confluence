//! The network host: one UDP socket and one thread per engine. Received
//! packets go through each added stream's [`Receiver`] to its slot; audio from
//! send slots is packetized and sent. Streams nobody added are only listed.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use confluence_api::NetStats;
use confluence_core::bridge::InputDeviceSide;
use confluence_core::buffer::PlanarBuffer;
use rtrb::{Consumer, Producer, RingBuffer};
use x25519_dalek::PublicKey;

use crate::identity::{fingerprint, Identity};
use crate::noise::{self, Handshake, Keys, SessionKeys};
use crate::packet::{self, Format, Header};
use crate::receiver::{Receiver, ReceiverStats};
use crate::secure::{Opener, Sealer};

/// A stream not heard for this long drops off the list.
const HEARD_FOR: Duration = Duration::from_secs(5);
/// Most streams listed (a flood of names cannot grow it further).
const MAX_HEARD: usize = 64;
/// The socket thread wakes at least this often (concealment, sending).
pub(crate) const TICK: Duration = Duration::from_millis(1);
/// The same while nothing streams: how late the first packet of a new stream
/// may be.
const QUIET_TICK: Duration = Duration::from_millis(20);
/// Socket buffers: a stalled network thread (a busy PC) loses nothing for
/// tens of milliseconds even on wide streams.
const SOCKET_BUFFER: i32 = 1 << 20;
/// Frames a send slot may queue before the network thread takes them.
pub(crate) const SEND_RING_FRAMES: usize = 16_384;
/// Most pairing sessions at once: an unsolicited handshake cannot grow it further.
const MAX_PAIRINGS: usize = 16;
/// A pairing that makes no progress for this long is dropped (a person may be slow).
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
/// A keyless reconnect that makes no progress is retried after this long.
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Both ends bind their handshake to this; anything else cannot finish.
const PAIR_PROLOGUE: &[u8] = b"confluence pairing";
/// One address may start a first-contact handshake this often at most.
const HELLO_INTERVAL: Duration = Duration::from_secs(2);
/// An address's last attempt is forgotten after this long.
const HELLO_FORGET: Duration = Duration::from_secs(60);
/// How often an unanswered pairing message is sent again.
const RESEND: Duration = Duration::from_millis(1000);

/// Where a receive stream's audio goes: the slot's bridge (or a test tap).
pub trait FrameSink: Send {
    fn write(&mut self, data: &[f32], time: f64);
    /// The receiver may hold audio back this many frames (waiting for a late packet).
    fn set_latency_floor(&self, frames: f64);
    /// The times written from now on are on another base (see
    /// `InputDeviceSide::restart_clock`).
    fn restart_clock(&mut self) {}
}

impl FrameSink for InputDeviceSide {
    fn write(&mut self, data: &[f32], time: f64) {
        self.write_interleaved(data, time);
    }
    fn set_latency_floor(&self, frames: f64) {
        InputDeviceSide::set_latency_floor(self, frames);
    }
    fn restart_clock(&mut self) {
        InputDeviceSide::restart_clock(self);
    }
}

/// A stream being received or not, as last heard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub from: IpAddr,
    pub stream: String,
    pub channels: u8,
    pub rate: u32,
}

pub struct SendSpec {
    pub dest: SocketAddr,
    pub stream: String,
    pub channels: usize,
    pub rate: u32,
}

#[derive(Default)]
struct RecvShared {
    stats: ReceiverStats,
    malformed: u64,
    last_packet: Option<Instant>,
}

struct RecvEntry {
    id: u64,
    from: IpAddr,
    stream: String,
    receiver: Receiver,
    sink: Box<dyn FrameSink>,
    shared: Arc<Mutex<RecvShared>>,
}

struct SendEntry {
    id: u64,
    spec: SendSpec,
    audio: Consumer<f32>,
    ssrc: u32,
    seq: u16,
    timestamp: u32,
    block: Vec<f32>,
    part: Vec<f32>,
    datagram: Vec<u8>,
    packets: Arc<AtomicU64>,
    /// Blocks not sent because the peer is paired but has no keys yet.
    blocked: Arc<AtomicU64>,
    sealed: Vec<u8>,
}

/// How far a pairing session has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairState {
    /// Handshake messages going both ways.
    Handshaking,
    /// The handshake proved the peer's key: a person is asked about it.
    Asking,
    /// Approved: our seed is sent, waiting for the peer's.
    Seeding,
}

/// A pairing session waiting for a person, as the control side sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairRequest {
    pub addr: SocketAddr,
    /// The peer's static public key.
    pub peer: [u8; 32],
    /// What to compare with the other machine's screen.
    pub fingerprint: String,
    pub state: PairState,
}

/// A peer both ends approved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedPeer {
    pub key: [u8; 32],
    pub addr: SocketAddr,
}

impl PairedPeer {
    /// What the peer's own screen shows as its fingerprint.
    pub fn fingerprint(&self) -> String {
        fingerprint(&PublicKey::from(self.key))
    }
}

/// One pairing in progress: the Noise handshake, then the seed exchange.
struct PairSession {
    state: PairState,
    /// Which Noise pattern this is (matters for telling a first message apart).
    pattern: noise::Pattern,
    /// Our turn to write a handshake message.
    my_turn: bool,
    /// We started it: our outgoing stream uses the initiator key.
    initiator: bool,
    /// No person needed (a reconnect to an already paired peer).
    auto: bool,
    /// Finished: its last messages still have to go out before it is dropped.
    done: bool,
    handshake: Option<Handshake>,
    /// After approval: the exchange that makes the audio keys.
    keys: Option<Keys>,
    /// The peer approved first and its seed message is waiting.
    peer_seed: Option<Vec<u8>>,
    /// The peer's static key, once the handshake has carried it.
    peer: Option<[u8; 32]>,
    outbox: Vec<Vec<u8>>,
    updated: Instant,
    /// The last message sent, and when to send it again if nothing answers:
    /// UDP loses datagrams and a pairing must not stall on one.
    last_out: Option<Vec<u8>>,
    resend_at: Option<Instant>,
    /// The last message taken in, so its retransmission is not read twice.
    last_in: Option<Vec<u8>>,
}

impl PairSession {
    fn start(handshake: Handshake, initiator: bool, auto: bool) -> Self {
        Self {
            state: PairState::Handshaking,
            pattern: handshake.pattern(),
            my_turn: initiator,
            initiator,
            auto,
            done: false,
            handshake: Some(handshake),
            keys: None,
            peer_seed: None,
            peer: None,
            outbox: Vec::new(),
            updated: Instant::now(),
            last_out: None,
            resend_at: None,
            last_in: None,
        }
    }

    /// Queues `msg` and remembers it to send again if the peer stays quiet.
    fn queue(&mut self, msg: Vec<u8>) {
        self.last_out = Some(msg.clone());
        self.resend_at = Some(Instant::now() + RESEND);
        self.outbox.push(msg);
    }

    /// Sends the last message again when nothing has come back.
    fn resend(&mut self, now: Instant) {
        if self.done {
            return;
        }
        if let (Some(at), Some(last)) = (self.resend_at, &self.last_out) {
            if now >= at {
                self.outbox.push(last.clone());
                self.resend_at = Some(now + RESEND);
            }
        }
    }

    /// Queues the next handshake message if it is our turn, moves to Asking
    /// once the handshake is finished, and completes at once when no person is
    /// needed (a reconnect).
    fn pump(&mut self) -> Result<Option<SessionKeys>, String> {
        let mut written = None;
        let finished = {
            let Some(h) = self.handshake.as_mut() else { return Ok(None) };
            if !h.is_finished() && self.my_turn {
                let msg = h.write().map_err(|e| e.to_string())?;
                written = Some(noise::frame(h.pattern(), &msg));
                self.my_turn = false;
            }
            h.is_finished()
        };
        if let Some(msg) = written {
            self.queue(msg);
        }
        if finished {
            self.state = PairState::Asking;
            self.peer = self.handshake.as_ref().and_then(|h| h.peer_static()).map(|k| k.to_bytes());
            if self.auto {
                return self.approve();
            }
        }
        Ok(None)
    }

    /// True when this is the peer's first message while we are an initiator
    /// that has sent ours and heard nothing: both ends started at once. For XX
    /// the first message is the bare ephemeral key (32 bytes); every later one
    /// carries ciphertext and is longer.
    fn is_glare(&self, msg: &[u8]) -> bool {
        self.pattern == noise::Pattern::Xx
            && self.initiator
            && self.state == PairState::Handshaking
            && !self.my_turn
            && self.last_in.is_none()
            && msg.len() == 32
    }

    /// Handles one framed message; `Some(keys)` when the exchange completes.
    fn receive(&mut self, msg: &[u8]) -> Result<Option<SessionKeys>, String> {
        self.updated = Instant::now();
        if self.last_in.as_deref() == Some(msg) {
            // The peer missed our last message and repeated its own: repeat ours.
            if let Some(last) = self.last_out.clone() {
                self.outbox.push(last);
                self.resend_at = Some(Instant::now() + RESEND);
            }
            return Ok(None);
        }
        self.last_in = Some(msg.to_vec());
        match self.state {
            PairState::Asking => {
                // Only a seed is expected now (32 bytes and a tag); an older
                // handshake message repeated by a retransmit is not one.
                if msg.len() == 48 {
                    // The peer approved first: keep its seed until we do.
                    self.peer_seed = Some(msg.to_vec());
                }
                Ok(None)
            }
            PairState::Seeding => {
                let keys = self.keys.take().ok_or("no seed exchange in progress")?;
                keys.finish(msg).map(Some).map_err(|e| e.to_string())
            }
            PairState::Handshaking => {
                let h = self.handshake.as_mut().ok_or("no handshake in progress")?;
                h.read(msg).map_err(|e| e.to_string())?;
                self.my_turn = true;
                self.pump()
            }
        }
    }

    /// The user approved: queues our seed message, and completes at once if
    /// the peer's is already here.
    fn approve(&mut self) -> Result<Option<SessionKeys>, String> {
        if self.state != PairState::Asking {
            return Err("nothing to approve".into());
        }
        let h = self.handshake.take().ok_or("no handshake to finish")?;
        let pattern = h.pattern();
        let seed = noise::random_seed().map_err(|e| e.to_string())?;
        let (keys, msg) = h.exchange(seed).map_err(|e| e.to_string())?;
        self.queue(noise::frame(pattern, &msg));
        self.keys = Some(keys);
        self.state = PairState::Seeding;
        match self.peer_seed.take() {
            Some(peer) => {
                let keys = self.keys.take().ok_or("no seed exchange in progress")?;
                keys.finish(&peer).map(Some).map_err(|e| e.to_string())
            }
            None => Ok(None),
        }
    }

    fn request(&self, addr: SocketAddr) -> Option<PairRequest> {
        if self.state != PairState::Asking {
            return None;
        }
        let peer = self.peer?;
        Some(PairRequest { addr, peer, fingerprint: fingerprint(&PublicKey::from(peer)), state: self.state })
    }
}

/// One stream's cipher state, kept for the session: a stream that is closed
/// and reopened continues its sequence and its replay window instead of
/// starting a nonce (or a window) over.
struct StreamCrypto {
    sealer: Sealer,
    opener: Opener,
}

/// A peer both ends approved, and this session's keys once a handshake has
/// run since the engine started.
struct PairedEntry {
    info: PairedPeer,
    keys: Option<SessionKeys>,
    /// We started the pairing: our outgoing stream uses the first key.
    initiator: bool,
    /// Per stream, by the stream's name.
    streams: HashMap<String, StreamCrypto>,
}

impl PairedEntry {
    /// The crypto for `stream`, made from the session keys on first use.
    /// `None` while there are no keys (the streams stay silent).
    fn stream(&mut self, stream: &str) -> Option<&mut StreamCrypto> {
        if !self.streams.contains_key(stream) {
            let keys = self.keys.as_ref()?;
            let (out, inp) = if self.initiator {
                (&keys.initiator_to_responder, &keys.responder_to_initiator)
            } else {
                (&keys.responder_to_initiator, &keys.initiator_to_responder)
            };
            let ctx = format!("stream {stream}");
            let out = crate::identity::derive_key(out, ctx.as_bytes()).ok()?;
            let inp = crate::identity::derive_key(inp, ctx.as_bytes()).ok()?;
            self.streams
                .insert(stream.to_string(), StreamCrypto { sealer: Sealer::new(&out), opener: Opener::new(&inp) });
        }
        self.streams.get_mut(stream)
    }
}

/// The paired peer a stream at `addr` belongs to: the exact address first
/// (two engines can share one IP), then the only peer on that IP. Ambiguous
/// is refused rather than guessed - the wrong key is silence, not a downgrade.
fn peer_at(paired: &mut HashMap<[u8; 32], PairedEntry>, addr: SocketAddr) -> Option<&mut PairedEntry> {
    if paired.values().any(|p| p.info.addr == addr) {
        return paired.values_mut().find(|p| p.info.addr == addr);
    }
    if paired.values().filter(|p| p.info.addr.ip() == addr.ip()).count() == 1 {
        paired.values_mut().find(|p| p.info.addr.ip() == addr.ip())
    } else {
        None
    }
}

#[derive(Default)]
struct Inner {
    /// The socket's own port: the tie-break when both ends start a pairing.
    local_port: u16,
    next_id: u64,
    receivers: Vec<RecvEntry>,
    senders: Vec<SendEntry>,
    heard: HashMap<(IpAddr, String), (u8, u32, Instant)>,
    /// The engine's identity, when pairing is available.
    identity: Option<Identity>,
    /// Pairings in progress, by peer address.
    pairings: HashMap<SocketAddr, PairSession>,
    /// Peers both ends approved, by their static public key.
    paired: HashMap<[u8; 32], PairedEntry>,
    /// Until when unsolicited first-contact handshakes are answered at all
    /// (pairing is something a person opens, not something that just listens).
    pairing_until: Option<Instant>,
    /// When each address last started one, for the rate limit.
    hello_at: HashMap<IpAddr, Instant>,
}

/// True if a first-contact Hello from a source may be answered now: a window
/// is open and that source has not just tried. A flood then costs one reply
/// per address per [`HELLO_INTERVAL`], and only while someone is pairing.
fn may_accept_hello(open_until: Option<Instant>, last: Option<Instant>, now: Instant) -> bool {
    open_until.is_some_and(|t| now < t) && last.is_none_or(|t| now.saturating_duration_since(t) >= HELLO_INTERVAL)
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// FNV-1a: the stream's RTP SSRC, from the engine id and stream name.
fn ssrc(engine_id: u64, stream: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in engine_id.to_le_bytes().iter().chain(stream.as_bytes()) {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The engine's network host. Dropping it stops the thread.
pub struct NetHost {
    port: u16,
    engine_id: u64,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    socket: UdpSocket,
}

#[cfg(windows)]
fn socket_option(socket: &UdpSocket, option: i32, value: Option<i32>) -> i32 {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{getsockopt, setsockopt, SOCKET, SOL_SOCKET};
    let s = SOCKET(socket.as_raw_socket() as usize);
    // SAFETY: a live socket we own; option buffers are i32-sized.
    unsafe {
        if let Some(v) = value {
            setsockopt(s, SOL_SOCKET, option, Some(&v.to_ne_bytes()));
        }
        let mut out = [0u8; 4];
        let mut len = 4i32;
        getsockopt(s, SOL_SOCKET, option, windows::core::PSTR(out.as_mut_ptr()), &mut len);
        i32::from_ne_bytes(out)
    }
}

/// Makes a stream socket non-blocking and gives it room for a stall.
pub(crate) fn prepare_socket(socket: &UdpSocket) -> std::io::Result<()> {
    // Waited on with a poll: a receive timeout (SO_RCVTIMEO) leaves a
    // Windows socket in an undefined state.
    socket.set_nonblocking(true)?;
    #[cfg(windows)]
    {
        use windows::Win32::Networking::WinSock::{SO_RCVBUF, SO_SNDBUF};
        socket_option(socket, SO_RCVBUF, Some(SOCKET_BUFFER));
        socket_option(socket, SO_SNDBUF, Some(SOCKET_BUFFER));
    }
    Ok(())
}

impl NetHost {
    /// Binds `bind` (port 0: any free port) and starts the network thread.
    pub fn start(bind: SocketAddr, engine_id: u64) -> std::io::Result<NetHost> {
        let socket = UdpSocket::bind(bind)?;
        prepare_socket(&socket)?;
        let query = socket.try_clone()?;
        let port = socket.local_addr()?.port();
        let inner = Arc::new(Mutex::new(Inner { local_port: port, ..Inner::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (i, s) = (inner.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("confluence-net".into()).spawn(move || run(socket, i, s))?;
        Ok(NetHost { port, engine_id, inner, stop, thread: Some(thread), socket: query })
    }

    /// The socket's receive buffer, in bytes.
    pub fn receive_buffer_bytes(&self) -> usize {
        #[cfg(windows)]
        {
            socket_option(&self.socket, windows::Win32::Networking::WinSock::SO_RCVBUF, None).max(0) as usize
        }
        #[cfg(not(windows))]
        {
            let _ = &self.socket;
            SOCKET_BUFFER as usize
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The address listened on.
    pub fn bind_ip(&self) -> IpAddr {
        self.socket.local_addr().map_or(std::net::Ipv4Addr::LOCALHOST.into(), |a| a.ip())
    }

    /// Plays stream `stream` from `from` into `sink` (`channels` wide). The
    /// stream stops when the handle is dropped.
    pub fn add_receiver(
        &self,
        from: IpAddr,
        stream: &str,
        channels: usize,
        rate: u32,
        sink: Box<dyn FrameSink>,
    ) -> ReceiveHandle {
        let shared = Arc::new(Mutex::new(RecvShared::default()));
        let mut g = lock(&self.inner);
        g.next_id += 1;
        let id = g.next_id;
        // A paired peer's stream gets its cipher state (kept across reopens).
        if let Some(p) = g.paired.values_mut().find(|p| p.info.addr.ip() == from) {
            let _ = p.stream(stream);
        }
        g.receivers.push(RecvEntry {
            id,
            from,
            stream: stream.to_string(),
            receiver: Receiver::new(channels, rate),
            sink,
            shared: shared.clone(),
        });
        ReceiveHandle { id, inner: self.inner.clone(), shared }
    }

    /// Sends what is written to the returned side to `spec.dest`, until the handle is dropped.
    pub fn add_sender(&self, spec: SendSpec) -> (SendSide, SendHandle) {
        let channels = spec.channels.max(1);
        let (audio_in, audio) = RingBuffer::new(SEND_RING_FRAMES * channels);
        let blocked = Arc::new(AtomicU64::new(0));
        let packets = Arc::new(AtomicU64::new(0));
        let mut g = lock(&self.inner);
        g.next_id += 1;
        let id = g.next_id;
        let frames = (spec.rate / 1000).max(1) as usize;
        // A paired peer's stream gets its cipher state (kept across reopens).
        if let Some(p) = peer_at(&mut g.paired, spec.dest) {
            let _ = p.stream(&spec.stream);
        }
        g.senders.push(SendEntry {
            id,
            ssrc: ssrc(self.engine_id, &spec.stream),
            spec,
            audio,
            seq: 0,
            timestamp: 0,
            block: vec![0.0; frames * channels],
            part: Vec::with_capacity(frames * channels),
            datagram: Vec::with_capacity(packet::MAX_DATAGRAM),
            packets: packets.clone(),
            blocked: blocked.clone(),
            sealed: Vec::with_capacity(packet::MAX_DATAGRAM + crate::secure::SEAL_OVERHEAD),
        });
        let side = SendSide::new(audio_in, channels);
        let dropped = side.dropped_counter();
        (side, SendHandle { id, inner: self.inner.clone(), packets, dropped, blocked })
    }

    /// Streams heard in the last few seconds, added or not.
    pub fn heard(&self) -> Vec<Heard> {
        let g = lock(&self.inner);
        let mut v: Vec<Heard> = g
            .heard
            .iter()
            .filter(|(_, (_, _, at))| at.elapsed() < HEARD_FOR)
            .map(|((from, stream), (channels, rate, _))| Heard {
                from: *from,
                stream: stream.clone(),
                channels: *channels,
                rate: *rate,
            })
            .collect();
        v.sort_by(|a, b| (a.from, &a.stream).cmp(&(b.from, &b.stream)));
        v
    }

    /// Gives the host the engine's identity: pairing is unavailable without it.
    pub fn set_identity(&self, identity: Identity) {
        lock(&self.inner).identity = Some(identity);
    }

    /// Answers first-contact pairing requests for `seconds` (0 closes the
    /// window). Reconnects to already paired peers never need it.
    pub fn open_pairing_window(&self, seconds: u32) -> Result<(), String> {
        if seconds > 0 && !(5..=600).contains(&seconds) {
            return Err("a pairing window is 5 to 600 seconds (0 closes it)".into());
        }
        let mut g = lock(&self.inner);
        g.pairing_until = (seconds > 0).then(|| Instant::now() + Duration::from_secs(seconds.into()));
        Ok(())
    }

    /// Whether first-contact pairing is being answered right now.
    pub fn pairing_window_open(&self) -> bool {
        lock(&self.inner).pairing_until.is_some_and(|t| Instant::now() < t)
    }

    /// This engine's public key and fingerprint, if it has an identity.
    pub fn identity(&self) -> Option<([u8; 32], String)> {
        let g = lock(&self.inner);
        let id = g.identity.as_ref()?;
        Some((id.public().to_bytes(), id.fingerprint()))
    }

    /// Starts a first-contact (XX) pairing with `addr`. Each side approves the
    /// other's fingerprint with [`pair_approve`](Self::pair_approve).
    pub fn pair_with(&self, addr: SocketAddr) -> Result<(), String> {
        let mut g = lock(&self.inner);
        if g.pairings.contains_key(&addr) {
            return Err(format!("{addr} is already being paired"));
        }
        if g.pairings.len() >= MAX_PAIRINGS {
            return Err("too many pairings at once".into());
        }
        let identity = g.identity.as_ref().ok_or("this engine has no identity")?;
        let h = Handshake::xx(identity, PAIR_PROLOGUE).map_err(|e| e.to_string())?;
        let mut session = PairSession::start(h, true, false);
        let _ = session.pump()?;
        g.pairings.insert(addr, session);
        Ok(())
    }

    /// Reconnects to a peer both ends approved: an IK handshake with no person
    /// needed, deriving fresh stream keys. Does nothing if one is already
    /// running for that address.
    pub fn pair_reconnect(&self, addr: SocketAddr, peer: [u8; 32]) -> Result<(), String> {
        let mut g = lock(&self.inner);
        if g.pairings.contains_key(&addr) || g.pairings.len() >= MAX_PAIRINGS {
            return Ok(());
        }
        let identity = g.identity.as_ref().ok_or("this engine has no identity")?;
        // Both ends starting at once would make both handshakes fail: the
        // lower static key initiates, the other answers.
        if identity.public().as_bytes() >= &peer {
            return Ok(());
        }
        let h = Handshake::ik(identity, &PublicKey::from(peer), PAIR_PROLOGUE).map_err(|e| e.to_string())?;
        let mut session = PairSession::start(h, true, true);
        let _ = session.pump()?;
        g.pairings.insert(addr, session);
        Ok(())
    }

    /// Pairings waiting for a person, on either side.
    pub fn pair_requests(&self) -> Vec<PairRequest> {
        let g = lock(&self.inner);
        let mut v: Vec<_> = g.pairings.iter().filter_map(|(addr, s)| s.request(*addr)).collect();
        v.sort_by_key(|r| r.addr);
        v
    }

    /// Approves the peer at `addr` whose key is `peer` (as shown with its
    /// fingerprint): sends our seed. True when the exchange completed at once
    /// (the peer had approved first).
    pub fn pair_approve(&self, addr: SocketAddr, peer: [u8; 32]) -> Result<bool, String> {
        let mut g = lock(&self.inner);
        let Some(session) = g.pairings.get_mut(&addr) else {
            return Err(format!("no pairing with {addr}"));
        };
        if session.peer != Some(peer) {
            return Err(format!("{addr} is not the peer whose fingerprint was approved"));
        }
        let keys = session.approve()?;
        let (peer, initiator) = (session.peer, session.initiator);
        let done = keys.is_some();
        if let (Some(peer), Some(keys)) = (peer, keys) {
            pair_complete(&mut g, addr, peer, initiator, keys);
            // Kept until its last message (our seed) has gone out.
            if let Some(s) = g.pairings.get_mut(&addr) {
                s.done = true;
            }
        }
        Ok(done)
    }

    /// Refuses the pairing with `addr` (true if there was one).
    pub fn pair_deny(&self, addr: SocketAddr) -> bool {
        lock(&self.inner).pairings.remove(&addr).is_some()
    }

    /// Forgets a paired peer (true if there was one). Its streams go back to
    /// being unpaired.
    pub fn unpair(&self, peer: [u8; 32]) -> bool {
        lock(&self.inner).paired.remove(&peer).is_some()
    }

    /// Starts a reconnect to every paired peer that has no keys yet and no
    /// handshake running. The engine calls it periodically; the lower key
    /// initiates, so two engines never glare.
    pub fn retry_reconnects(&self) {
        let pending: Vec<(SocketAddr, [u8; 32])> = {
            let g = lock(&self.inner);
            g.paired.values().filter(|p| p.keys.is_none()).map(|p| (p.info.addr, p.info.key)).collect()
        };
        for (addr, peer) in pending {
            let _ = self.pair_reconnect(addr, peer);
        }
    }

    /// Peers both ends approved.
    pub fn paired_peers(&self) -> Vec<PairedPeer> {
        let g = lock(&self.inner);
        let mut v: Vec<_> = g.paired.values().map(|p| p.info.clone()).collect();
        v.sort_by_key(|p| p.key);
        v
    }

    /// Remembers a peer both ends approved (e.g. read from disk at startup).
    /// Its stream keys come from the next handshake.
    pub fn add_paired(&self, key: [u8; 32], addr: SocketAddr) {
        lock(&self.inner).paired.insert(
            key,
            PairedEntry { info: PairedPeer { key, addr }, keys: None, initiator: false, streams: HashMap::new() },
        );
    }
}

impl Drop for NetHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A receive stream; dropping it removes the stream.
pub struct ReceiveHandle {
    id: u64,
    inner: Arc<Mutex<Inner>>,
    shared: Arc<Mutex<RecvShared>>,
}

impl ReceiveHandle {
    pub fn stats(&self) -> NetStats {
        let s = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        NetStats {
            packets: s.stats.packets,
            lost: s.stats.lost,
            late: s.stats.late,
            reordered: s.stats.reordered,
            malformed: s.malformed,
            mismatched: s.stats.mismatched,
            silent_ms: s.last_packet.map_or(u64::MAX, |t| t.elapsed().as_millis() as u64),
        }
    }
}

impl Drop for ReceiveHandle {
    fn drop(&mut self) {
        lock(&self.inner).receivers.retain(|r| r.id != self.id);
    }
}

/// The audio-thread end of a send stream.
pub struct SendSide {
    audio: Producer<f32>,
    channels: usize,
    scratch: Vec<f32>,
    dropped: Arc<AtomicU64>,
}

impl SendSide {
    pub(crate) fn new(audio: Producer<f32>, channels: usize) -> SendSide {
        SendSide { audio, channels, scratch: vec![0.0; 8192 * channels], dropped: Arc::default() }
    }

    /// Counts the blocks the network thread could not keep up with.
    pub(crate) fn dropped_counter(&self) -> Arc<AtomicU64> {
        self.dropped.clone()
    }

    /// Queues `block`'s channels `first..first + channels` (no allocation).
    pub fn write(&mut self, block: &PlanarBuffer, first: usize) {
        let c = self.channels;
        let frames = block.frames().min(self.scratch.len() / c);
        for ch in 0..c {
            let src = if first + ch < block.channels() { Some(block.channel(first + ch)) } else { None };
            for f in 0..frames {
                self.scratch[f * c + ch] = src.map_or(0.0, |s| s[f]);
            }
        }
        if self.audio.push_entire_slice(&self.scratch[..frames * c]).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A send stream; dropping it stops sending.
pub struct SendHandle {
    id: u64,
    inner: Arc<Mutex<Inner>>,
    packets: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    blocked: Arc<AtomicU64>,
}

impl SendHandle {
    pub fn packets(&self) -> u64 {
        self.packets.load(Ordering::Relaxed)
    }
    /// Blocks the network thread could not keep up with.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
    /// Blocks not sent because the peer is paired but its keys are not ready:
    /// silence by policy, never plaintext.
    pub fn blocked(&self) -> u64 {
        self.blocked.load(Ordering::Relaxed)
    }
}

impl Drop for SendHandle {
    fn drop(&mut self) {
        lock(&self.inner).senders.retain(|s| s.id != self.id);
    }
}

/// Asks Windows for 1 ms timer resolution while it lives: on the default
/// 15.6 ms timer the thread would send and read packets in clumps (receivers
/// cope, at the cost of latency).
pub(crate) struct FineTimer;

impl FineTimer {
    pub(crate) fn start() -> FineTimer {
        #[cfg(windows)]
        // SAFETY: plain call; undone in Drop.
        unsafe {
            windows::Win32::Media::timeBeginPeriod(1);
        }
        FineTimer
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: undoes the call in `start`.
        unsafe {
            windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// Waits until one of the sockets is readable or `tick` has passed.
#[cfg(windows)]
pub(crate) fn wait_readable(sockets: &[&UdpSocket], tick: Duration) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, SOCKET, WSAPOLLFD};
    if sockets.is_empty() {
        return std::thread::sleep(tick);
    }
    let mut fds: Vec<WSAPOLLFD> = sockets
        .iter()
        .map(|s| WSAPOLLFD { fd: SOCKET(s.as_raw_socket() as usize), events: POLLRDNORM, revents: Default::default() })
        .collect();
    // SAFETY: valid descriptors for sockets borrowed for the call.
    unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, tick.as_millis() as i32) };
}

#[cfg(not(windows))]
pub(crate) fn wait_readable(_sockets: &[&UdpSocket], tick: Duration) {
    std::thread::sleep(tick);
}

fn run(socket: UdpSocket, inner: Arc<Mutex<Inner>>, stop: Arc<AtomicBool>) {
    #[cfg(windows)]
    let _mmcss = confluence_rt::ProAudioThread::enter().ok();
    let mut timer = None;
    let mut buf = [0u8; 2048];
    let mut samples = vec![0.0f32; 64 * 2048];
    let mut opened = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // Nothing streams and nobody pairs: only a packet needs an answer soon,
        // and one wakes the wait.
        let quiet = {
            let g = lock(&inner);
            g.senders.is_empty() && g.receivers.is_empty() && g.pairings.is_empty()
        };
        if quiet {
            timer = None;
        } else {
            timer.get_or_insert_with(FineTimer::start);
        }
        wait_readable(&[&socket], if quiet { QUIET_TICK } else { TICK });
        let mut g = lock(&inner);
        // Everything waiting, then the periodic work.
        loop {
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let now = confluence_rt::now_seconds();
                    receive(&mut g, &buf[..n], from, now, &mut samples, &mut opened);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                // Windows reports an ICMP "port unreachable" from an earlier send this way.
                Err(e) if e.kind() == ErrorKind::ConnectionReset => continue,
                Err(_) => break,
            }
        }
        let now = confluence_rt::now_seconds();
        for r in &mut g.receivers {
            let sink = &mut r.sink;
            r.receiver.poll(now, &mut |d, t| sink.write(d, t));
            if r.receiver.take_discontinuity() {
                r.sink.restart_clock();
            }
        }
        {
            let Inner { senders, paired, .. } = &mut *g;
            for s in senders {
                send(&socket, s, paired);
            }
        }
        // Pairing: repeat what was not answered, send what the sessions queued,
        // and forget the stalled ones.
        for (addr, session) in &mut g.pairings {
            session.resend(Instant::now());
            for msg in session.outbox.drain(..) {
                let _ = socket.send_to(&msg, addr);
            }
        }
        g.pairings.retain(|_, s| {
            let timeout = if s.auto { RECONNECT_TIMEOUT } else { PAIR_TIMEOUT };
            !(s.done && s.outbox.is_empty()) && s.updated.elapsed() < timeout
        });
        g.hello_at.retain(|_, t| t.elapsed() < HELLO_FORGET);
    }
}

fn receive(g: &mut Inner, data: &[u8], from: SocketAddr, now: f64, samples: &mut [f32], plain: &mut Vec<u8>) {
    if let Some((pattern, msg)) = noise::unframe(data) {
        pairing_receive(g, pattern, msg, from);
        return;
    }
    if data.starts_with(&noise::MAGIC) {
        // A pairing packet of a version this build does not speak.
        return;
    }
    let ip = from.ip();
    // A paired peer speaks only sealed packets: never fall back to plaintext
    // for it, even before its keys arrive (that would be a downgrade).
    let paired_here = g.paired.values().any(|p| p.info.addr.ip() == ip);
    let mut opened = false;
    if paired_here {
        // The key id in the header picks the stream's opener without decrypting.
        let id = data.get(..8).and_then(|b| b.try_into().ok()).map(u64::from_be_bytes);
        for p in g.paired.values_mut().filter(|p| p.info.addr.ip() == ip) {
            for c in p.streams.values_mut() {
                if Some(c.opener.key_id()) == id && c.opener.open_into(data, plain).is_ok() {
                    opened = true;
                    break;
                }
            }
            if opened {
                break;
            }
        }
        if !opened {
            for r in g.receivers.iter().filter(|r| r.from == ip) {
                r.shared.lock().unwrap_or_else(|p| p.into_inner()).malformed += 1;
            }
            return;
        }
    }
    let data = if opened { &plain[..] } else { data };
    let from = ip;
    let p = match packet::parse(data) {
        Ok(p) => p,
        Err(_) => {
            for r in g.receivers.iter().filter(|r| r.from == from) {
                r.shared.lock().unwrap_or_else(|p| p.into_inner()).malformed += 1;
            }
            return;
        }
    };
    let h = &p.header;
    let key = (from, h.stream.clone());
    if g.heard.len() < MAX_HEARD || g.heard.contains_key(&key) {
        g.heard.insert(key, (h.total_channels, h.rate, Instant::now()));
    } else {
        g.heard.retain(|_, (_, _, at)| at.elapsed() < HEARD_FOR);
    }
    let Some(r) = g.receivers.iter_mut().find(|r| r.from == from && r.stream == h.stream) else { return };
    let n = p.frames() * h.channels as usize;
    p.decode(&mut samples[..n]);
    let sink = &mut r.sink;
    let refused = r.receiver.stats().mismatched;
    r.receiver.push(h, &samples[..n], now, &mut |d, t| sink.write(d, t));
    r.sink.set_latency_floor(r.receiver.latency_floor());
    if r.receiver.take_discontinuity() {
        r.sink.restart_clock();
    }
    let mut s = r.shared.lock().unwrap_or_else(|p| p.into_inner());
    s.stats = r.receiver.stats();
    // A packet this stream cannot play is no sign of life.
    if s.stats.mismatched == refused {
        s.last_packet = Some(Instant::now());
    }
}

/// Records a finished pairing and hands its keys to the streams.
fn pair_complete(g: &mut Inner, from: SocketAddr, peer: [u8; 32], initiator: bool, keys: SessionKeys) {
    // One peer per address: a stale record there would keep streams keyless.
    g.paired.retain(|k, p| *k == peer || p.info.addr.ip() != from.ip());
    // New keys, so the streams' cipher state starts over (a nonce is never reused).
    g.paired.insert(
        peer,
        PairedEntry {
            info: PairedPeer { key: peer, addr: from },
            keys: Some(keys),
            initiator,
            streams: HashMap::new(),
        },
    );
    for s in &mut g.senders {
        if let Some(p) = peer_at(&mut g.paired, s.spec.dest) {
            let _ = p.stream(&s.spec.stream);
        }
    }
    for r in &mut g.receivers {
        if let Some(p) = g.paired.values_mut().find(|p| p.info.addr.ip() == r.from) {
            let _ = p.stream(&r.stream);
        }
    }
}

/// One framed Noise message from `from`: advances that pairing, or answers an
/// unsolicited message as the responder.
fn pairing_receive(g: &mut Inner, pattern: noise::Pattern, msg: &[u8], from: SocketAddr) {
    let mut handled = None;
    let mut answered_glare = false;
    if let Some(session) = g.pairings.get_mut(&from) {
        if session.done {
            return;
        }
        if session.is_glare(msg) {
            // Both ends pressed Pair at once. The lower port keeps initiating
            // (and ignores this message, which is the peer's first); the higher
            // one drops its attempt and answers instead, so exactly one
            // handshake survives.
            if g.local_port < from.port() {
                return;
            }
            g.pairings.remove(&from);
            answered_glare = true;
        } else {
            handled = Some((session.receive(msg), session.peer, session.initiator));
        }
    }
    if let Some((outcome, peer, initiator)) = handled {
        match outcome {
            Ok(Some(keys)) => {
                if let Some(peer) = peer {
                    pair_complete(g, from, peer, initiator, keys);
                }
                // Kept until its last message (our seed) has gone out.
                if let Some(s) = g.pairings.get_mut(&from) {
                    s.done = true;
                }
            }
            Ok(None) => {}
            // A broken exchange is dropped; the people can start again.
            Err(_) => {
                g.pairings.remove(&from);
            }
        }
        return;
    }
    if g.pairings.len() >= MAX_PAIRINGS {
        return;
    }
    if pattern == noise::Pattern::Xx && !answered_glare {
        // First contact is answered only while a person has pairing open,
        // and one address at a time: an unauthenticated flood must not do
        // X25519 work on the network thread or fill the session table.
        // Glare is already a pairing this person started, so it is exempt.
        let now = Instant::now();
        if !may_accept_hello(g.pairing_until, g.hello_at.get(&from.ip()).copied(), now) {
            return;
        }
        g.hello_at.insert(from.ip(), now);
    }
    let Some(identity) = g.identity.as_ref() else { return };
    let (mut h, auto) = match pattern {
        noise::Pattern::Xx => match Handshake::xx_responder(identity, PAIR_PROLOGUE) {
            Ok(h) => (h, false),
            Err(_) => return,
        },
        noise::Pattern::Ik => match Handshake::ik_responder(identity, PAIR_PROLOGUE) {
            Ok(h) => (h, true),
            Err(_) => return,
        },
    };
    if h.read(msg).is_err() {
        return;
    }
    if auto {
        // A reconnect is only for a peer we already trust.
        let Some(peer) = h.peer_static().map(|k| k.to_bytes()) else { return };
        if !g.paired.contains_key(&peer) {
            return;
        }
    }
    let mut session = PairSession::start(h, false, auto);
    session.my_turn = true;
    if let Ok(keys) = session.pump() {
        if let Some(keys) = keys {
            if let Some(peer) = session.peer {
                pair_complete(g, from, peer, false, keys);
            }
            session.done = true;
        }
        g.pairings.insert(from, session);
    }
}

fn send(socket: &UdpSocket, s: &mut SendEntry, paired: &mut HashMap<[u8; 32], PairedEntry>) {
    let c = s.spec.channels.max(1);
    let frames = s.block.len() / c;
    while s.audio.slots() >= s.block.len() {
        let Ok(chunk) = s.audio.read_chunk(s.block.len()) else { break };
        let (a, b) = chunk.as_slices();
        s.block[..a.len()].copy_from_slice(a);
        s.block[a.len()..].copy_from_slice(b);
        chunk.commit_all();
        for (first, count) in packet::split(c as u8, frames, Format::L24, &s.spec.stream) {
            s.part.clear();
            for f in 0..frames {
                let row = &s.block[f * c..(f + 1) * c];
                s.part.extend_from_slice(&row[first as usize..(first + count) as usize]);
            }
            let h = Header {
                seq: s.seq,
                timestamp: s.timestamp,
                ssrc: s.ssrc,
                format: Format::L24,
                total_channels: c as u8,
                first_channel: first,
                channels: count,
                rate: s.spec.rate,
                stream: s.spec.stream.clone(),
            };
            packet::build(&h, &s.part, &mut s.datagram);
            let paired_here = paired.values().any(|p| p.info.addr.ip() == s.spec.dest.ip());
            let crypto = peer_at(paired, s.spec.dest).and_then(|p| p.stream(&s.spec.stream));
            let sent = match crypto {
                Some(c) => {
                    c.sealer.seal(&s.datagram, &mut s.sealed).is_ok() && socket.send_to(&s.sealed, s.spec.dest).is_ok()
                }
                None if paired_here => {
                    // Paired but keyless: silence, never plaintext.
                    s.blocked.fetch_add(1, Ordering::Relaxed);
                    false
                }
                None => socket.send_to(&s.datagram, s.spec.dest).is_ok(),
            };
            if sent {
                s.packets.fetch_add(1, Ordering::Relaxed);
            }
            s.seq = s.seq.wrapping_add(1);
        }
        s.timestamp = s.timestamp.wrapping_add(frames as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_message_is_sent_again_and_a_repeat_is_not_read_twice() {
        let id = |n: &str| {
            let path = std::env::temp_dir().join(format!("confluence-resend-{n}-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Identity::load_or_create(&path).unwrap()
        };
        let (a, b) = (id("a"), id("b"));
        let mut sa = PairSession::start(Handshake::xx(&a, PAIR_PROLOGUE).unwrap(), true, false);
        let mut sb = PairSession::start(Handshake::xx_responder(&b, PAIR_PROLOGUE).unwrap(), false, false);
        let _ = sa.pump().unwrap();
        let framed = sa.outbox.remove(0);
        let m1 = noise::unframe(&framed).unwrap().1.to_vec();
        // Lost: nothing comes back, so it goes again.
        sa.resend(Instant::now() + RESEND);
        assert_eq!(sa.outbox.pop(), Some(framed), "the same message again");
        // The responder reads it once; the repeat gets its answer again, not a re-read.
        assert_eq!(sb.receive(&m1).unwrap(), None);
        let m2 = sb.outbox.pop().unwrap();
        assert_eq!(sb.receive(&m1).unwrap(), None);
        assert_eq!(sb.outbox.pop(), Some(m2), "it repeats its own answer");
    }

    #[test]
    fn a_first_contact_needs_an_open_window_and_a_quiet_source() {
        let now = Instant::now();
        let open = Some(now + Duration::from_secs(60));
        assert!(!may_accept_hello(None, None, now), "no window, no answer");
        assert!(!may_accept_hello(Some(now - Duration::from_secs(1)), None, now), "expired");
        assert!(may_accept_hello(open, None, now));
        assert!(!may_accept_hello(open, Some(now - Duration::from_millis(500)), now), "just tried");
        assert!(may_accept_hello(open, Some(now - HELLO_INTERVAL), now), "after the interval");
    }

    #[test]
    fn a_sender_finds_its_peer_by_address_before_ip() {
        let entry = |port: u16, key: [u8; 32]| PairedEntry {
            info: PairedPeer { key, addr: format!("127.0.0.1:{port}").parse().unwrap() },
            keys: None,
            initiator: false,
            streams: HashMap::new(),
        };
        let mut paired = HashMap::from([([1u8; 32], entry(7001, [1; 32])), ([2u8; 32], entry(7002, [2; 32]))]);
        let at = |p: &mut HashMap<[u8; 32], PairedEntry>, a: &str| peer_at(p, a.parse().unwrap()).map(|p| p.info.key);
        assert_eq!(at(&mut paired, "127.0.0.1:7002"), Some([2; 32]), "the exact address wins");
        // One peer on an IP: any port there is it.
        paired.remove(&[2u8; 32]);
        assert_eq!(at(&mut paired, "127.0.0.1:5555"), Some([1; 32]));
        // Two peers, neither at that port: refuse rather than guess.
        paired.insert([2u8; 32], entry(7002, [2; 32]));
        assert_eq!(at(&mut paired, "127.0.0.1:5555"), None);
    }

    #[test]
    fn a_streams_two_ends_seal_and_open_each_other() {
        let addr: SocketAddr = "127.0.0.1:6990".parse().unwrap();
        let keys = SessionKeys { initiator_to_responder: [1; 32], responder_to_initiator: [2; 32] };
        let entry = |initiator, key| PairedEntry {
            info: PairedPeer { key, addr },
            keys: Some(keys.clone()),
            initiator,
            streams: HashMap::new(),
        };
        let (mut a, mut b) = (entry(true, [3; 32]), entry(false, [4; 32]));
        let (mut sealed, mut plain) = (Vec::new(), Vec::new());

        a.stream("Main").unwrap().sealer.seal(b"a says", &mut sealed).unwrap();
        b.stream("Main").unwrap().opener.open_into(&sealed, &mut plain).unwrap();
        assert_eq!(plain, b"a says");
        assert!(b.stream("Other").unwrap().opener.open_into(&sealed, &mut plain).is_err(), "streams never share a key");
        // The receiver keeps its window across calls, so the next sequence opens too.
        a.stream("Main").unwrap().sealer.seal(b"again", &mut sealed).unwrap();
        b.stream("Main").unwrap().opener.open_into(&sealed, &mut plain).unwrap();
        assert_eq!(plain, b"again");
        // The other direction uses the other key.
        b.stream("Main").unwrap().sealer.seal(b"b says", &mut sealed).unwrap();
        a.stream("Main").unwrap().opener.open_into(&sealed, &mut plain).unwrap();
        assert_eq!(plain, b"b says");
    }
}
