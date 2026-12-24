//! VBAN streams of one engine: a socket per listen port, open only while a
//! stream uses it, one socket to send from, and one thread. A packet is taken
//! only from the address a stream names; everything else is dropped unread.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use confluence_api::NetStats;
use rtrb::{Consumer, RingBuffer};

use crate::host::{prepare_socket, wait_readable, FineTimer, FrameSink, SendSide, SEND_RING_FRAMES, TICK};
use crate::packet::{Format, Header};
use crate::receiver::{Receiver, ReceiverStats};
use crate::vban::{self, SampleType, Timeline};

/// Packets read from one socket before the rest of the work gets its turn.
const MAX_READS: usize = 256;
/// A stream arriving only at another rate for this long has changed its rate.
const NEW_RATE_AFTER: Duration = Duration::from_millis(500);
/// How far a paced send may fall behind before it skips ahead (seconds).
const MAX_BEHIND_S: f64 = 0.1;
/// The thread looks for work this often while there are no streams.
const IDLE: Duration = Duration::from_millis(200);

/// A stream to receive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiveSpec {
    /// The only address it is taken from.
    pub from: Ipv4Addr,
    /// The UDP port listened on.
    pub port: u16,
    pub stream: String,
    pub channels: usize,
    pub rate: u32,
}

/// A stream to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendSpec {
    pub dest: SocketAddrV4,
    pub stream: String,
    pub channels: usize,
    pub rate: u32,
    pub format: SampleType,
}

/// Fills a block of interleaved frames due at a time (a resampling bridge).
pub type Pull = Box<dyn FnMut(&mut [f32], f64) + Send>;

enum Source {
    /// Frames already at the stream's rate, sent as they come.
    Ring(Consumer<f32>),
    /// Frames fetched on time; `next`: when the next packet is due.
    Pull { pull: Pull, next: Option<f64> },
}

#[derive(Default)]
struct RecvShared {
    stats: ReceiverStats,
    /// Late packets and duplicates without a place on the timeline.
    unplaced: u64,
    malformed: u64,
    wrong_rate: u64,
    /// The last packet this stream could play.
    played: Option<Instant>,
    /// The last packet at another rate, and since when there were only those.
    other_rate: Option<(u32, Instant, Instant)>,
}

struct RecvEntry {
    id: u64,
    spec: ReceiveSpec,
    receiver: Receiver,
    timeline: Timeline,
    sink: Box<dyn FrameSink>,
    shared: Arc<Mutex<RecvShared>>,
}

struct SendEntry {
    id: u64,
    spec: SendSpec,
    source: Source,
    counter: u32,
    block: Vec<f32>,
    datagram: Vec<u8>,
    packets: Arc<AtomicU64>,
    failed: Arc<AtomicU64>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    receivers: Vec<RecvEntry>,
    senders: Vec<SendEntry>,
    /// Listening sockets, by port.
    sockets: HashMap<u16, Arc<UdpSocket>>,
    /// The socket sends leave from.
    out: Option<Arc<UdpSocket>>,
}

impl Inner {
    /// Closes the sockets no stream uses.
    fn close_unused(&mut self) {
        let used = &self.receivers;
        self.sockets.retain(|port, _| used.iter().any(|r| r.spec.port == *port));
        if self.senders.is_empty() {
            self.out = None;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The engine's VBAN streams. Nothing is open and nothing runs until the
/// first one is added.
pub struct VbanHost {
    bind: IpAddr,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VbanHost {
    /// Streams listen on and leave from `bind`: a loopback address keeps them
    /// on this computer.
    pub fn new(bind: IpAddr) -> VbanHost {
        VbanHost { bind, inner: Arc::default(), stop: Arc::default(), thread: None }
    }

    /// Why `ip` cannot be at the other end of a stream, if it cannot.
    pub fn check_address(&self, ip: Ipv4Addr) -> Result<(), String> {
        if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
            return Err(format!("{ip} is not one computer's address"));
        }
        if self.bind.is_loopback() && !ip.is_loopback() {
            return Err("reaching other computers is off: turn it on in Settings, then restart the engine".into());
        }
        Ok(())
    }

    fn run(&mut self) -> std::io::Result<()> {
        if let Some(t) = &self.thread {
            t.thread().unpark();
            return Ok(());
        }
        let (inner, stop) = (self.inner.clone(), self.stop.clone());
        let thread = std::thread::Builder::new().name("confluence-vban".into()).spawn(move || run(&inner, &stop))?;
        self.thread = Some(thread);
        Ok(())
    }

    /// The listening socket for `port`, opened if there is none.
    fn listen(&self, port: u16) -> Result<Arc<UdpSocket>, String> {
        // The thread may still be letting go of a socket closed just now.
        let give_up = Instant::now() + Duration::from_millis(30);
        loop {
            if let Some(s) = lock(&self.inner).sockets.get(&port) {
                return Ok(s.clone());
            }
            match UdpSocket::bind((self.bind, port)).and_then(|s| prepare_socket(&s).map(|()| s)) {
                Ok(s) => return Ok(Arc::new(s)),
                Err(e) if e.kind() == ErrorKind::AddrInUse && Instant::now() < give_up => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) if e.kind() == ErrorKind::AddrInUse => {
                    return Err(format!("UDP port {port} is used by another program: choose another port"))
                }
                Err(e) => return Err(format!("UDP port {port} could not be opened: {e}")),
            }
        }
    }

    /// Plays a stream into `sink` until the handle is dropped.
    pub fn add_receiver(&mut self, spec: ReceiveSpec, sink: Box<dyn FrameSink>) -> Result<VbanReceive, String> {
        self.check_address(spec.from)?;
        vban::check_name(&spec.stream)?;
        let socket = self.listen(spec.port)?;
        let shared = Arc::new(Mutex::new(RecvShared::default()));
        let mut g = lock(&self.inner);
        g.next_id += 1;
        let id = g.next_id;
        g.sockets.insert(spec.port, socket);
        g.receivers.push(RecvEntry {
            id,
            receiver: Receiver::new(spec.channels, spec.rate),
            timeline: Timeline::new(spec.rate),
            spec,
            sink,
            shared: shared.clone(),
        });
        drop(g);
        let handle = VbanReceive { id, inner: self.inner.clone(), shared };
        self.run().map_err(|e| e.to_string())?;
        Ok(handle)
    }

    fn push_sender(&mut self, spec: SendSpec, source: Source) -> Result<VbanSend, String> {
        self.check_address(*spec.dest.ip())?;
        vban::check_name(&spec.stream)?;
        if !vban::supported_rate(spec.rate) || !(1..=vban::MAX_CHANNELS).contains(&spec.channels) {
            return Err(format!("VBAN has no {} channels at {} Hz", spec.channels, spec.rate));
        }
        let (packets, failed) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let mut g = lock(&self.inner);
        if g.out.is_none() {
            let s = UdpSocket::bind((self.bind, 0)).and_then(|s| prepare_socket(&s).map(|()| s));
            g.out = Some(Arc::new(s.map_err(|e| format!("no socket to send from: {e}"))?));
        }
        g.next_id += 1;
        let id = g.next_id;
        let frames = vban::packet_frames(spec.rate, spec.channels, spec.format);
        g.senders.push(SendEntry {
            id,
            block: vec![0.0; frames * spec.channels],
            datagram: Vec::with_capacity(vban::HEADER + vban::MAX_DATA),
            spec,
            source,
            counter: 0,
            packets: packets.clone(),
            failed: failed.clone(),
        });
        drop(g);
        let handle = VbanSend { id, inner: self.inner.clone(), packets, failed, dropped: Arc::default() };
        self.run().map_err(|e| e.to_string())?;
        Ok(handle)
    }

    /// Sends what is written to the returned side (at the stream's rate)
    /// until the handle is dropped.
    pub fn add_sender(&mut self, spec: SendSpec) -> Result<(SendSide, VbanSend), String> {
        let channels = spec.channels.max(1);
        let (audio_in, audio) = RingBuffer::new(SEND_RING_FRAMES * channels);
        let mut handle = self.push_sender(spec, Source::Ring(audio))?;
        let side = SendSide::new(audio_in, channels);
        handle.dropped = side.dropped_counter();
        Ok((side, handle))
    }

    /// Sends what `pull` gives, fetched packet by packet at the stream's rate.
    pub fn add_pulled_sender(&mut self, spec: SendSpec, pull: Pull) -> Result<VbanSend, String> {
        self.push_sender(spec, Source::Pull { pull, next: None })
    }

    /// The ports being listened on.
    pub fn listening(&self) -> Vec<SocketAddr> {
        let mut v: Vec<_> = lock(&self.inner).sockets.values().filter_map(|s| s.local_addr().ok()).collect();
        v.sort();
        v
    }
}

impl Drop for VbanHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// A stream being received; dropping it removes the stream.
pub struct VbanReceive {
    id: u64,
    inner: Arc<Mutex<Inner>>,
    shared: Arc<Mutex<RecvShared>>,
}

impl VbanReceive {
    pub fn stats(&self) -> NetStats {
        let s = lock(&self.shared);
        NetStats {
            packets: s.stats.packets + s.unplaced,
            lost: s.stats.lost,
            late: s.stats.late + s.unplaced,
            reordered: s.stats.reordered,
            malformed: s.malformed,
            mismatched: s.stats.mismatched + s.wrong_rate,
            silent_ms: s.played.map_or(u64::MAX, |t| t.elapsed().as_millis() as u64),
        }
    }

    /// The rate the sender uses now, once it is clear that it is not the one
    /// this stream was opened at: open it again at this rate.
    pub fn new_rate(&self) -> Option<u32> {
        let s = lock(&self.shared);
        let (rate, since, last) = s.other_rate?;
        (last - since >= NEW_RATE_AFTER && last.elapsed() < NEW_RATE_AFTER).then_some(rate)
    }
}

impl Drop for VbanReceive {
    fn drop(&mut self) {
        let mut g = lock(&self.inner);
        g.receivers.retain(|r| r.id != self.id);
        g.close_unused();
    }
}

/// A stream being sent; dropping it stops sending.
pub struct VbanSend {
    id: u64,
    inner: Arc<Mutex<Inner>>,
    packets: Arc<AtomicU64>,
    failed: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

impl VbanSend {
    pub fn packets(&self) -> u64 {
        self.packets.load(Ordering::Relaxed)
    }
    /// Blocks and packets that could not be sent.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed) + self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for VbanSend {
    fn drop(&mut self) {
        let mut g = lock(&self.inner);
        g.senders.retain(|s| s.id != self.id);
        g.close_unused();
    }
}

fn run(inner: &Mutex<Inner>, stop: &AtomicBool) {
    #[cfg(windows)]
    let _mmcss = confluence_rt::ProAudioThread::enter().ok();
    let mut timer = None;
    let mut buf = [0u8; 2048];
    let mut samples = vec![0.0f32; vban::MAX_FRAMES * vban::MAX_CHANNELS];
    while !stop.load(Ordering::Relaxed) {
        // Held only while waiting and reading, so a closed port is let go of.
        let (sockets, busy): (Vec<Arc<UdpSocket>>, bool) = {
            let g = lock(inner);
            (g.sockets.values().cloned().collect(), !g.receivers.is_empty() || !g.senders.is_empty())
        };
        if !busy {
            timer = None;
            std::thread::park_timeout(IDLE);
            continue;
        }
        timer.get_or_insert_with(FineTimer::start);
        let waiting: Vec<&UdpSocket> = sockets.iter().map(|s| &**s).collect();
        wait_readable(&waiting, TICK);
        let mut g = lock(inner);
        for s in &sockets {
            let Ok(port) = s.local_addr().map(|a| a.port()) else { continue };
            for _ in 0..MAX_READS {
                match s.recv_from(&mut buf) {
                    Ok((n, from)) => receive(&mut g, port, &buf[..n], from.ip(), &mut samples),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    // An oversized packet, or an earlier send refused: read on.
                    Err(_) => continue,
                }
            }
        }
        let now = confluence_rt::now_seconds();
        for r in &mut g.receivers {
            let sink = &mut r.sink;
            r.receiver.poll(now, &mut |d, t| sink.write(d, t));
            lock(&r.shared).stats = r.receiver.stats();
            if r.receiver.take_discontinuity() {
                r.sink.restart_clock();
            }
        }
        let Inner { senders, out, .. } = &mut *g;
        if let Some(out) = out {
            for s in senders {
                send(out, s, now);
            }
        }
    }
}

fn receive(g: &mut Inner, port: u16, data: &[u8], from: IpAddr, samples: &mut [f32]) {
    let ours = |r: &RecvEntry| r.spec.port == port && IpAddr::V4(r.spec.from) == from;
    // The source is checked before anything in the packet is.
    if !g.receivers.iter().any(ours) {
        return;
    }
    let p = match vban::parse(data) {
        Ok(p) => p,
        // The format's other uses share the port.
        Err(vban::ParseError::NotAudio) => return,
        Err(_) => {
            for r in g.receivers.iter().filter(|r| ours(r)) {
                lock(&r.shared).malformed += 1;
            }
            return;
        }
    };
    let Some(r) = g.receivers.iter_mut().find(|r| ours(r) && r.spec.stream == p.stream) else { return };
    let at = Instant::now();
    if p.rate != r.spec.rate {
        let mut s = lock(&r.shared);
        s.wrong_rate += 1;
        s.other_rate = match s.other_rate {
            Some((rate, since, last)) if rate == p.rate && last.elapsed() < NEW_RATE_AFTER => Some((rate, since, at)),
            _ => Some((p.rate, at, at)),
        };
        return;
    }
    let Some((timestamp, frames)) = r.timeline.place(p.counter, p.frames) else {
        lock(&r.shared).unplaced += 1;
        return;
    };
    let channels = p.channels.min(r.spec.channels).min(vban::MAX_CHANNELS);
    p.decode(channels, samples);
    let h = Header {
        seq: p.counter as u16,
        timestamp,
        ssrc: 0,
        format: Format::F32,
        total_channels: channels as u8,
        first_channel: 0,
        channels: channels as u8,
        rate: p.rate,
        stream: String::new(),
    };
    let sink = &mut r.sink;
    let now = confluence_rt::now_seconds();
    r.receiver.push(&h, &samples[..frames * channels], now, &mut |d, t| sink.write(d, t));
    r.sink.set_latency_floor(r.receiver.latency_floor());
    if r.receiver.take_discontinuity() {
        r.sink.restart_clock();
    }
    let mut s = lock(&r.shared);
    s.stats = r.receiver.stats();
    s.played = Some(at);
    s.other_rate = None;
}

fn send(socket: &UdpSocket, s: &mut SendEntry, now: f64) {
    let len = s.block.len();
    let packet = (len / s.spec.channels) as f64 / s.spec.rate as f64;
    loop {
        match &mut s.source {
            Source::Ring(audio) => {
                if audio.pop_entire_slice(&mut s.block).is_err() {
                    return;
                }
            }
            Source::Pull { pull, next } => {
                let mut due = next.unwrap_or(now);
                if due > now {
                    return;
                }
                if now - due > MAX_BEHIND_S {
                    due = now;
                }
                pull(&mut s.block, due);
                *next = Some(due + packet);
            }
        }
        let SendSpec { dest, stream, channels, rate, format } = &s.spec;
        let sent = vban::build(stream, *rate, *channels, *format, s.counter, &s.block, &mut s.datagram)
            && socket.send_to(&s.datagram, dest).is_ok();
        // Counted either way, so the receiver sees what is missing.
        s.counter = s.counter.wrapping_add(1);
        if sent { &s.packets } else { &s.failed }.fetch_add(1, Ordering::Relaxed);
    }
}
