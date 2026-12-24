//! Finding other Confluence engines on the local network. Each engine says
//! every few seconds, in one small multicast packet that never leaves the
//! link, its name, its port and its key's fingerprint. Nobody answers: there
//! is nothing to make an engine send more, or anywhere else.
//!
//! What arrives is a claim, not a proof: names are cleaned, the address is
//! the packet's own source, everything is bounded, and who an engine really
//! is comes out of pairing.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use confluence_api::FoundPeer;
pub use confluence_api::Peer;

use crate::identity::fingerprint_text;

/// The multicast group (administratively scoped: local use).
pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 67, 70);
/// The UDP port engines announce to and listen on.
pub const PORT: u16 = 6991;
/// Between two announcements.
pub const ANNOUNCE_EVERY: Duration = Duration::from_secs(5);
/// A peer not heard from for this long is dropped.
pub const PEER_TTL: Duration = Duration::from_secs(20);
/// A known engine is believed to have a new address only once its old one has
/// been quiet this long, so a stranger cannot take over a live peer.
const MOVED_AFTER: Duration = Duration::from_secs(12);
/// Most peers kept, and most at one address.
const MAX_PEERS: usize = 64;
const MAX_PER_ADDRESS: usize = 4;
/// Longest name, in bytes.
const MAX_NAME: usize = 48;

const MAGIC: &[u8; 8] = b"CFLNPEER";
const VERSION: u8 = 1;
const FIXED: usize = 8 + 1 + 2 + 16 + 1;
/// The largest announcement.
pub const MAX_PACKET: usize = FIXED + MAX_NAME;

/// What an engine says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    pub name: String,
    /// The port its network audio and pairing listen on.
    pub port: u16,
    pub fingerprint: [u8; 16],
}

/// A name fit to show and to use in a stream's name (`<engine>/<stream>:<n>`):
/// no control or invisible characters, no separators, not too long.
pub fn clean_name(name: &str) -> Option<String> {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
            || matches!(c, '\u{e0000}'..='\u{e0fff}')
    };
    let mut out = String::new();
    for word in name.split(|c: char| c.is_whitespace() || invisible(c) || matches!(c, '/' | ':')) {
        for c in word.chars() {
            if out.len() + c.len_utf8() > MAX_NAME {
                return Some(out.trim_end().to_string());
            }
            out.push(c);
        }
        if !word.is_empty() && out.len() < MAX_NAME {
            out.push(' ');
        }
    }
    let out = out.trim_end();
    (!out.is_empty()).then(|| out.to_string())
}

pub fn encode(a: &Announcement) -> Vec<u8> {
    let name = clean_name(&a.name).unwrap_or_else(|| "Confluence".into());
    let mut out = Vec::with_capacity(FIXED + name.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&a.port.to_be_bytes());
    out.extend_from_slice(&a.fingerprint);
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
    out
}

/// Reads an announcement; anything else is `None`.
pub fn decode(data: &[u8]) -> Option<Announcement> {
    let rest = data.strip_prefix(MAGIC)?.strip_prefix(&[VERSION])?;
    let (port, rest) = rest.split_first_chunk::<2>()?;
    let (fingerprint, rest) = rest.split_first_chunk::<16>()?;
    let (len, name) = rest.split_first()?;
    let port = u16::from_be_bytes(*port);
    if port == 0 || name.len() != *len as usize || name.len() > MAX_NAME {
        return None;
    }
    let name = clean_name(std::str::from_utf8(name).ok()?)?;
    Some(Announcement { name, port, fingerprint: *fingerprint })
}

struct Seen {
    name: String,
    address: Ipv4Addr,
    port: u16,
    first: Instant,
    last: Instant,
}

/// Peers heard, by key fingerprint.
pub struct PeerTable {
    me: [u8; 16],
    by_key: HashMap<[u8; 16], Seen>,
}

impl PeerTable {
    pub fn new(me: [u8; 16]) -> PeerTable {
        PeerTable { me, by_key: HashMap::new() }
    }

    /// Takes an announcement that came from `address`.
    pub fn heard(&mut self, a: Announcement, address: Ipv4Addr, now: Instant) {
        if a.fingerprint == self.me {
            return;
        }
        self.forget_silent(now);
        if let Some(p) = self.by_key.get_mut(&a.fingerprint) {
            if p.address != address && now.saturating_duration_since(p.last) < MOVED_AFTER {
                return;
            }
            (p.name, p.address, p.port, p.last) = (a.name, address, a.port, now);
            return;
        }
        // A full table keeps who is there: a flood cannot push peers out.
        let here = self.by_key.values().filter(|p| p.address == address).count();
        if self.by_key.len() < MAX_PEERS && here < MAX_PER_ADDRESS {
            self.by_key.insert(a.fingerprint, Seen { name: a.name, address, port: a.port, first: now, last: now });
        }
    }

    fn forget_silent(&mut self, now: Instant) {
        self.by_key.retain(|_, p| now.saturating_duration_since(p.last) < PEER_TTL);
    }

    /// Other engines heard within [`PEER_TTL`], sorted by name. A name already
    /// taken by an engine heard earlier gets the start of its fingerprint
    /// added: streams are addressed by name.
    pub fn list(&mut self, now: Instant) -> Vec<FoundPeer> {
        self.forget_silent(now);
        let mut seen: Vec<_> = self.by_key.iter().collect();
        seen.sort_by_key(|(key, p)| (p.first, **key));
        let mut out: Vec<FoundPeer> = Vec::with_capacity(seen.len());
        for (key, p) in seen {
            let fingerprint = fingerprint_text(key);
            let taken = |name: &str, out: &[FoundPeer]| out.iter().any(|q| q.peer.name.eq_ignore_ascii_case(name));
            let mut name = p.name.clone();
            if taken(&name, &out) {
                name = format!("{name} ({})", &fingerprint[..4]);
            }
            if taken(&name, &out) {
                name = format!("{} ({fingerprint})", p.name);
            }
            let peer = Peer { name, address: p.address.to_string(), port: p.port };
            out.push(FoundPeer { peer, fingerprint });
        }
        out.sort_by(|a, b| a.peer.name.cmp(&b.peer.name));
        out
    }
}

/// Something that finds other engines.
pub trait Discovery: Send {
    fn peers(&self) -> Vec<Peer>;

    /// The peers with their key fingerprints, as far as they are known.
    fn found(&self) -> Vec<FoundPeer> {
        Vec::new()
    }
}

/// Reports the peers it is given (tests), or none: an engine that stays on
/// this computer, or was started with `--no-net-discovery`.
#[derive(Clone, Default)]
pub struct FakeDiscovery(pub Arc<Mutex<Vec<Peer>>>);

impl Discovery for FakeDiscovery {
    fn peers(&self) -> Vec<Peer> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// A network this computer is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Interface {
    pub address: Ipv4Addr,
    /// Bits of the address that name the network.
    pub prefix: u8,
}

impl Interface {
    /// Whether `ip` is on this network (a sender elsewhere is not a neighbour).
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::MAX.checked_shl(32 - self.prefix.min(32) as u32).unwrap_or(0);
        u32::from(ip) & mask == u32::from(self.address) & mask
    }
}

#[cfg(windows)]
pub use lan::{interfaces, Interfaces, LanDiscovery};

#[cfg(windows)]
mod lan {
    use super::*;
    use std::net::{SocketAddr, UdpSocket};
    use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{
        setsockopt, WSASocketW, WSAStartup, AF_INET, IPPROTO_IP, IPPROTO_UDP, IP_MULTICAST_IF, SOCKADDR_IN, SOCKET,
        SOCK_DGRAM, SOL_SOCKET, SO_REUSEADDR, WSADATA, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
    };

    /// The loop's step.
    const STEP: Duration = Duration::from_millis(100);
    /// How often the interfaces are looked at again.
    const SCAN_EVERY: Duration = Duration::from_secs(3);
    /// A step that took this long: the computer slept. Everything is reopened.
    const SLEPT: Duration = Duration::from_secs(4);
    /// Announcements at the usual interval follow this many a second apart.
    const FIRST_ANNOUNCEMENTS: u32 = 3;
    /// Most packets looked at per interface and step.
    const MAX_READS: usize = 32;
    /// Most interfaces used.
    const MAX_INTERFACES: usize = 16;

    /// Lists the networks to use.
    pub type Interfaces = Box<dyn Fn() -> Vec<Interface> + Send>;

    /// Every IPv4 network this computer is connected to, loopback left out.
    pub fn interfaces() -> Vec<Interface> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut bytes = 16_384u32;
        let mut out = Vec::new();
        for _ in 0..4 {
            // u64s, so the records in it are aligned.
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let first: *mut IP_ADAPTER_ADDRESSES_LH = buf.as_mut_ptr().cast();
            // SAFETY: a buffer of at least `bytes` bytes.
            let status = unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(first), &mut bytes) };
            if status == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if status != ERROR_SUCCESS.0 {
                return out;
            }
            let mut next = first as *const IP_ADAPTER_ADDRESSES_LH;
            while !next.is_null() {
                // SAFETY: a list Windows wrote into `buf`, which outlives it.
                let a = unsafe { &*next };
                next = a.Next;
                if a.OperStatus != IfOperStatusUp || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                    continue;
                }
                let mut unicast = a.FirstUnicastAddress;
                while !unicast.is_null() {
                    // SAFETY: as above.
                    let u = unsafe { &*unicast };
                    unicast = u.Next;
                    let sa = u.Address.lpSockaddr;
                    // SAFETY: a socket address whose family says how to read it.
                    if sa.is_null() || unsafe { (*sa).sa_family } != AF_INET {
                        continue;
                    }
                    // SAFETY: AF_INET addresses are SOCKADDR_IN; network byte order.
                    let raw = unsafe { (*sa.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr };
                    let address = Ipv4Addr::from(raw.to_ne_bytes());
                    if !address.is_loopback() && !address.is_unspecified() {
                        out.push(Interface { address, prefix: u.OnLinkPrefixLength });
                    }
                }
            }
            break;
        }
        out.truncate(MAX_INTERFACES);
        out
    }

    /// A UDP socket on one interface that shares its port with other engines
    /// on this computer, in the group, sending no further than the link.
    fn open(on: Interface, port: u16) -> std::io::Result<UdpSocket> {
        // SAFETY: plain calls; the socket is handed to `UdpSocket`, which closes it.
        let socket = unsafe {
            // Sockets not made by the standard library need this; it counts.
            let mut data = WSADATA::default();
            if WSAStartup(0x0202, &mut data) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
            let s = WSASocketW(AF_INET.0 as i32, SOCK_DGRAM.0, IPPROTO_UDP.0, None, 0, flags)
                .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
            UdpSocket::from_raw_socket(s.0 as RawSocket)
        };
        let raw = SOCKET(socket.as_raw_socket() as usize);
        let set = |level: i32, option: i32, value: &[u8]| {
            // SAFETY: a live socket and a buffer that outlives the call.
            match unsafe { setsockopt(raw, level, option, Some(value)) } {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        };
        set(SOL_SOCKET, SO_REUSEADDR, &1i32.to_ne_bytes())?;
        let at = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: port.to_be(),
            sin_addr: windows::Win32::Networking::WinSock::IN_ADDR {
                S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(on.address.octets()),
                },
            },
            sin_zero: [0; 8],
        };
        // SAFETY: a valid address of the size given.
        let bound = unsafe {
            windows::Win32::Networking::WinSock::bind(
                raw,
                (&raw const at).cast(),
                std::mem::size_of::<SOCKADDR_IN>() as i32,
            )
        };
        if bound != 0 {
            return Err(std::io::Error::last_os_error());
        }
        set(IPPROTO_IP.0, IP_MULTICAST_IF, &on.address.octets())?;
        socket.set_multicast_ttl_v4(1)?;
        socket.set_multicast_loop_v4(true)?;
        socket.join_multicast_v4(&GROUP, &on.address)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    }

    /// Announces this engine and listens for others, until dropped.
    pub struct LanDiscovery {
        table: Arc<Mutex<PeerTable>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl LanDiscovery {
        /// On the networks `interfaces` lists, looked at again as they change.
        pub fn start(me: Announcement, port: u16, interfaces: Interfaces) -> std::io::Result<LanDiscovery> {
            let table = Arc::new(Mutex::new(PeerTable::new(me.fingerprint)));
            let stop = Arc::new(AtomicBool::new(false));
            let (t, s) = (table.clone(), stop.clone());
            let thread = std::thread::Builder::new()
                .name("confluence-discovery".into())
                .spawn(move || run(&encode(&me), port, &interfaces, &t, &s))?;
            Ok(LanDiscovery { table, stop, thread: Some(thread) })
        }

        fn list(&self) -> Vec<FoundPeer> {
            self.table.lock().unwrap_or_else(|p| p.into_inner()).list(Instant::now())
        }
    }

    impl Discovery for LanDiscovery {
        fn peers(&self) -> Vec<Peer> {
            self.list().into_iter().map(|f| f.peer).collect()
        }

        fn found(&self) -> Vec<FoundPeer> {
            self.list()
        }
    }

    impl Drop for LanDiscovery {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn run(packet: &[u8], port: u16, interfaces: &Interfaces, table: &Mutex<PeerTable>, stop: &AtomicBool) {
        let mut open_on: Vec<(Interface, UdpSocket)> = Vec::new();
        let group = SocketAddr::from((GROUP, port));
        let (mut next_scan, mut next_announce) = (Instant::now(), Instant::now());
        let mut announced = 0;
        let mut last = Instant::now();
        let mut buf = [0u8; MAX_PACKET + 1];
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now.duration_since(last) > SLEPT {
                open_on.clear();
                next_scan = now;
            }
            last = now;
            if now >= next_scan {
                next_scan = now + SCAN_EVERY;
                let current = interfaces();
                open_on.retain(|(i, _)| current.contains(i));
                for i in current {
                    if open_on.iter().any(|(o, _)| *o == i) {
                        continue;
                    }
                    // One that cannot be used now is tried again at the next look.
                    if let Ok(s) = open(i, port) {
                        open_on.push((i, s));
                        (announced, next_announce) = (0, now);
                    }
                }
            }
            if now >= next_announce {
                announced += 1;
                next_announce =
                    now + if announced < FIRST_ANNOUNCEMENTS { Duration::from_secs(1) } else { ANNOUNCE_EVERY };
                // An interface that cannot send is opened afresh.
                open_on.retain(|(_, s)| s.send_to(packet, group).is_ok());
            }
            for (on, socket) in &open_on {
                for _ in 0..MAX_READS {
                    match socket.recv_from(&mut buf) {
                        Ok((n, SocketAddr::V4(from))) if on.contains(*from.ip()) => {
                            if let Some(a) = decode(&buf[..n]) {
                                table.lock().unwrap_or_else(|p| p.into_inner()).heard(a, *from.ip(), now);
                            }
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        // Too large for an announcement: dropped.
                        Err(_) => {}
                    }
                }
            }
            std::thread::sleep(STEP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(name: &str, port: u16, key: u8) -> Announcement {
        Announcement { name: name.into(), port, fingerprint: [key; 16] }
    }

    fn ip(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 50, last)
    }

    fn names(t: &mut PeerTable, now: Instant) -> Vec<String> {
        t.list(now).into_iter().map(|p| p.peer.name).collect()
    }

    #[test]
    fn announcements_round_trip_and_carry_nothing_else() {
        let a = said("Studio PC", 6990, 0xAB);
        let b = encode(&a);
        assert_eq!(b.len(), FIXED + 9);
        assert_eq!(decode(&b), Some(a.clone()));
        for n in 0..b.len() {
            assert_eq!(decode(&b[..n]), None, "truncated to {n}");
        }
        assert_eq!(decode(&[&b[..], &[0]].concat()), None, "trailing bytes");
        assert_eq!(decode(&encode(&Announcement { port: 0, ..a.clone() })), None);
        let long = encode(&Announcement { name: "x".repeat(500), ..a });
        assert!(long.len() <= MAX_PACKET && decode(&long).is_some());
    }

    #[test]
    fn names_are_made_safe_to_show_and_to_address() {
        let ok = |s: &str, want: &str| assert_eq!(clean_name(s).as_deref(), Some(want), "{s:?}");
        ok(" Studio  PC ", "Studio PC");
        ok("a/b:c\nd", "a b c d");
        ok("ev\u{202e}il\u{200b}", "ev il");
        ok("Stu\u{308}dio", "Stu\u{308}dio");
        assert_eq!(clean_name("\u{200f}\t/ :"), None);
        // Cut between characters, never inside one.
        let cut = clean_name(&"\u{20ac}".repeat(40)).unwrap();
        assert!(cut.len() <= MAX_NAME && cut.chars().all(|c| c == '\u{20ac}'));
    }

    #[test]
    fn random_announcements_never_panic() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let valid = encode(&said("Studio PC", 6990, 1));
        let (now, mut t) = (Instant::now(), PeerTable::new([0; 16]));
        for round in 0..50_000 {
            let mut b = valid.clone();
            if round % 2 == 0 {
                b.truncate(9);
                b.extend((0..next() % 80).map(|_| next() as u8));
            } else {
                let i = 9 + next() as usize % (b.len() - 9);
                b[i] = next() as u8;
            }
            if let Some(a) = decode(&b) {
                assert_eq!(clean_name(&a.name).as_deref(), Some(a.name.as_str()), "clean already");
                t.heard(a, Ipv4Addr::from(next() as u32), now);
            }
        }
        assert_eq!(t.list(now).len(), MAX_PEERS, "bounded");
    }

    #[test]
    fn the_table_lists_others_sorted_and_forgets_the_silent() {
        let t0 = Instant::now();
        let mut t = PeerTable::new([42; 16]);
        t.heard(said("Zed", 6990, 7), ip(20), t0);
        t.heard(said("Lilith", 6990, 9), ip(12), t0);
        t.heard(said("Me", 6990, 42), ip(11), t0);
        assert_eq!(names(&mut t, t0), ["Lilith", "Zed"], "sorted, without this engine");
        t.heard(said("New", 6991, 9), ip(12), t0 + Duration::from_secs(15));
        let later = t.list(t0 + PEER_TTL + Duration::from_secs(1));
        assert_eq!(later.len(), 1, "Zed went quiet");
        assert_eq!(later[0].peer, Peer { name: "New".into(), address: "192.168.50.12".into(), port: 6991 });
        assert!(later[0].fingerprint.starts_with("0909 0909"));
    }

    #[test]
    fn a_stranger_cannot_take_over_a_live_peer_or_its_name() {
        let t0 = Instant::now();
        let mut t = PeerTable::new([0; 16]);
        t.heard(said("Lilith", 6990, 9), ip(12), t0);
        // The same key from elsewhere, while the first is still there.
        t.heard(said("Lilith", 6990, 9), ip(66), t0 + Duration::from_secs(5));
        assert_eq!(t.list(t0 + Duration::from_secs(5))[0].peer.address, "192.168.50.12");
        // The same name with another key.
        t.heard(said("LILITH", 6990, 5), ip(66), t0 + Duration::from_secs(6));
        assert_eq!(names(&mut t, t0 + Duration::from_secs(6)), ["LILITH (0505)", "Lilith"]);
        // It has really moved: the old address is quiet.
        t.heard(said("Lilith", 6990, 9), ip(13), t0 + Duration::from_secs(14));
        let moved = t.list(t0 + Duration::from_secs(14));
        assert_eq!(moved[1].peer.address, "192.168.50.13");
    }

    #[test]
    fn a_flood_stays_bounded_and_pushes_nobody_out() {
        let t0 = Instant::now();
        let mut t = PeerTable::new([0; 16]);
        t.heard(said("Lilith", 6990, 9), ip(12), t0);
        for k in 0..2_000u32 {
            let mut a = said("Flood", 1, 1);
            a.fingerprint[..4].copy_from_slice(&k.to_be_bytes());
            t.heard(a.clone(), ip(66), t0);
            a.fingerprint[4] = 2;
            t.heard(a, Ipv4Addr::from(0x0A00_0000 + k), t0);
        }
        let list = t.list(t0);
        assert_eq!(list.len(), MAX_PEERS);
        assert_eq!(list.iter().filter(|p| p.peer.address == "192.168.50.66").count(), MAX_PER_ADDRESS);
        assert!(list.iter().any(|p| p.peer.name == "Lilith"));
    }

    #[test]
    fn only_neighbours_are_on_an_interface() {
        let i = Interface { address: ip(10), prefix: 24 };
        assert!(i.contains(ip(200)) && !i.contains(Ipv4Addr::new(192, 168, 51, 10)));
        assert!(Interface { prefix: 0, ..i }.contains(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!Interface { prefix: 32, ..i }.contains(ip(11)));
    }

    #[cfg(windows)]
    mod loopback {
        use super::*;
        use std::sync::atomic::{AtomicBool, Ordering};

        const LOOP: Interface = Interface { address: Ipv4Addr::LOCALHOST, prefix: 8 };

        /// A port of its own, so other tests and real engines are not heard.
        fn free_port() -> u16 {
            std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
        }

        fn wait(what: &str, mut done: impl FnMut() -> bool) {
            let until = Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < until, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        #[test]
        fn two_engines_find_each_other_and_an_interface_can_come_and_go() {
            let port = free_port();
            let up = Arc::new(AtomicBool::new(false));
            let u = up.clone();
            let changing: Interfaces =
                Box::new(move || if u.load(Ordering::Relaxed) { vec![LOOP] } else { Vec::new() });
            let a = LanDiscovery::start(said("A", 7001, 1), port, changing).unwrap();
            let b = LanDiscovery::start(said("B", 7002, 2), port, Box::new(|| vec![LOOP])).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            assert!(a.peers().is_empty() && b.peers().is_empty(), "A is on no network yet");
            up.store(true, Ordering::Relaxed);
            wait("A and B to meet", || !a.peers().is_empty() && !b.peers().is_empty());
            assert_eq!(a.peers(), [Peer { name: "B".into(), address: "127.0.0.1".into(), port: 7002 }]);
            assert_eq!(b.found()[0].peer.port, 7001);
            assert!(b.found()[0].fingerprint.starts_with("0101"));
        }

        #[test]
        fn real_interfaces_never_include_loopback() {
            assert!(interfaces().iter().all(|i| !i.address.is_loopback() && i.prefix <= 32));
        }
    }
}
