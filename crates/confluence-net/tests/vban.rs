//! VBAN streams over loopback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use confluence_core::buffer::PlanarBuffer;
use confluence_net::host::FrameSink;
use confluence_net::vban::{self, SampleType};
use confluence_net::vban_host::{ReceiveSpec, SendSpec, VbanHost};

const HERE: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Vec<f32>>>);

impl FrameSink for Tap {
    fn write(&mut self, data: &[f32], _: f64) {
        self.0.lock().unwrap().extend_from_slice(data);
    }
    fn set_latency_floor(&self, _: f64) {}
}

fn free_port() -> u16 {
    UdpSocket::bind((HERE, 0)).unwrap().local_addr().unwrap().port()
}

fn from(from: Ipv4Addr, port: u16, stream: &str) -> ReceiveSpec {
    ReceiveSpec { from, port, stream: stream.into(), channels: 2, rate: 48_000 }
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A stereo packet of 48 frames whose samples all hold `value`.
fn packet(stream: &str, rate: u32, counter: u32, value: f32) -> Vec<u8> {
    let mut b = Vec::new();
    assert!(vban::build(stream, rate, 2, SampleType::F32, counter, &[value; 96], &mut b));
    b
}

#[test]
fn a_stream_sent_is_received_as_it_was() {
    let (mut a, mut b) = (VbanHost::new(HERE.into()), VbanHost::new(HERE.into()));
    let port = free_port();
    let tap = Tap::default();
    let r = b.add_receiver(from(HERE, port, "Mix"), Box::new(tap.clone())).unwrap();
    let spec = SendSpec {
        dest: SocketAddrV4::new(HERE, port),
        stream: "Mix".into(),
        channels: 2,
        rate: 48_000,
        format: SampleType::I24,
    };
    let (mut side, s) = a.add_sender(spec).unwrap();
    let mut block = PlanarBuffer::new(3, 480);
    for f in 0..480 {
        // Only the columns asked for (1 and 2) are sent.
        block.channel_mut(0)[f] = 1.0;
        block.channel_mut(1)[f] = f as f32 / 1000.0;
        block.channel_mut(2)[f] = -0.25;
    }
    for _ in 0..20 {
        side.write(&block, 1);
        std::thread::sleep(Duration::from_millis(5));
    }
    wait("the packets", || r.stats().packets == 100);
    let got = tap.0.lock().unwrap();
    for (i, f) in got[..960].chunks(2).enumerate() {
        assert!((f[0] - i as f32 / 1000.0).abs() < 1e-6 && f[1] == -0.25, "frame {i}: {f:?}");
    }
    let st = r.stats();
    assert_eq!((st.lost, st.late, st.reordered, st.malformed, st.mismatched), (0, 0, 0, 0, 0));
    assert_eq!((s.packets(), s.dropped()), (100, 0));
}

#[test]
fn only_the_named_stream_from_the_named_address_is_taken() {
    let port = free_port();
    let mut h = VbanHost::new(HERE.into());
    let tap = Tap::default();
    let r = h.add_receiver(from(HERE, port, "Mix"), Box::new(tap.clone())).unwrap();
    // Another loopback address stands for a stranger.
    let stranger = UdpSocket::bind("127.0.0.2:0").unwrap();
    let friend = UdpSocket::bind((HERE, 0)).unwrap();
    for i in 0..50 {
        stranger.send_to(&packet("Mix", 48_000, i, 0.9), (HERE, port)).unwrap();
        stranger.send_to(b"VBAN junk", (HERE, port)).unwrap();
        friend.send_to(&packet("Other", 48_000, i, 0.8), (HERE, port)).unwrap();
    }
    for i in 0..5 {
        friend.send_to(&packet("Mix", 48_000, i, 0.5), (HERE, port)).unwrap();
    }
    friend.send_to(&packet("Mix", 48_000, 5, 0.5)[..100], (HERE, port)).unwrap();
    // The text sub-protocol on the same port is not an error.
    let mut text = packet("Mix", 48_000, 6, 0.5);
    text[4] |= 0x40;
    friend.send_to(&text, (HERE, port)).unwrap();
    wait("the stream", || r.stats().malformed == 1 && r.stats().packets == 5);
    assert!(tap.0.lock().unwrap().iter().all(|v| *v == 0.5));
}

#[test]
fn losses_are_filled_and_packets_out_of_order_put_back() {
    let port = free_port();
    let mut h = VbanHost::new(HERE.into());
    let tap = Tap::default();
    let r = h.add_receiver(from(HERE, port, "Mix"), Box::new(tap.clone())).unwrap();
    let s = UdpSocket::bind((HERE, 0)).unwrap();
    // 7 never comes; 11 and 12 swap; 13 comes twice.
    for i in [0u32, 1, 2, 3, 4, 5, 6, 8, 9, 10, 12, 11, 13, 13, 14, 15] {
        s.send_to(&packet("Mix", 48_000, i, i as f32 / 100.0), (HERE, port)).unwrap();
    }
    wait("all of it", || tap.0.lock().unwrap().len() >= 16 * 96);
    let st = r.stats();
    assert_eq!((st.lost, st.late, st.reordered), (1, 1, 1), "{st:?}");
    let got = tap.0.lock().unwrap();
    for i in [6usize, 9, 10, 11, 12, 13, 14, 15] {
        assert_eq!(got[i * 96 + 95], i as f32 / 100.0, "block {i} in its place");
    }
}

#[test]
fn a_sender_at_another_rate_is_noticed() {
    let port = free_port();
    let mut h = VbanHost::new(HERE.into());
    let r = h.add_receiver(from(HERE, port, "Mix"), Box::new(Tap::default())).unwrap();
    let s = UdpSocket::bind((HERE, 0)).unwrap();
    let mut i = 0;
    assert_eq!(r.new_rate(), None);
    wait("the new rate", || {
        i += 1;
        s.send_to(&packet("Mix", 44_100, i, 0.1), (HERE, port)).unwrap();
        r.new_rate() == Some(44_100)
    });
    assert!(r.stats().mismatched > 10 && r.stats().silent_ms == u64::MAX);
}

#[test]
fn ports_are_open_only_while_used_and_never_beyond_loopback() {
    let mut h = VbanHost::new(HERE.into());
    assert!(h.listening().is_empty());
    let far = Ipv4Addr::new(192, 168, 1, 20);
    let e = h.add_receiver(from(far, 6980, "Mix"), Box::new(Tap::default())).err().unwrap();
    assert!(e.contains("Settings"), "{e}");
    assert!(h.listening().is_empty(), "refused before anything is opened");
    let port = free_port();
    let one = h.add_receiver(from(HERE, port, "One"), Box::new(Tap::default())).unwrap();
    let two = h.add_receiver(from(HERE, port, "Two"), Box::new(Tap::default())).unwrap();
    assert_eq!(h.listening(), [(IpAddr::V4(HERE), port).into()], "one socket for both");
    // Another program has the port.
    let taken = UdpSocket::bind((HERE, 0)).unwrap();
    let theirs = taken.local_addr().unwrap().port();
    let e = h.add_receiver(from(HERE, theirs, "Three"), Box::new(Tap::default())).err().unwrap();
    assert!(e.contains("another program"), "{e}");
    drop(one);
    assert_eq!(h.listening().len(), 1);
    drop(two);
    assert!(h.listening().is_empty());
    // And it can be opened again at once.
    h.add_receiver(from(HERE, port, "One"), Box::new(Tap::default())).unwrap();
}

#[test]
fn a_pulled_stream_is_sent_at_its_own_pace() {
    let port = free_port();
    let (mut a, mut b) = (VbanHost::new(HERE.into()), VbanHost::new(HERE.into()));
    let r = b.add_receiver(from(HERE, port, "Mix"), Box::new(Tap::default())).unwrap();
    let spec = SendSpec {
        dest: SocketAddrV4::new(HERE, port),
        stream: "Mix".into(),
        channels: 2,
        rate: 48_000,
        format: SampleType::I16,
    };
    let start = Instant::now();
    let s = a.add_pulled_sender(spec, Box::new(|d: &mut [f32], _| d.fill(0.25))).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let (sent, took) = (s.packets() as f64, start.elapsed().as_secs_f64());
    // 96 frames each, 500 a second.
    assert!((sent - took * 500.0).abs() < 60.0, "{sent} in {took} s");
    wait("them all", || r.stats().packets > 100);
}
