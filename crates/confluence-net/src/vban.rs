//! VBAN audio packets, written from the published protocol description: a
//! 28-byte header (rate, frames, channels, sample type, stream name, packet
//! counter) and interleaved little-endian PCM. Nothing in it is encrypted or
//! signed.

/// The UDP port VBAN uses unless told otherwise.
pub const DEFAULT_PORT: u16 = 6980;
/// Longest stream name, in ASCII characters.
pub const MAX_NAME: usize = 16;
/// Most channels a stream here has (a packet may carry more; they are ignored).
pub const MAX_CHANNELS: usize = 8;
/// Most frames in one packet.
pub const MAX_FRAMES: usize = 256;
/// Most bytes of samples in one packet.
pub const MAX_DATA: usize = 1436;
pub const HEADER: usize = 28;

/// The sample rates the header can name, by index.
const RATES: [u32; 21] = [
    6_000, 12_000, 24_000, 48_000, 96_000, 192_000, 384_000, 8_000, 16_000, 32_000, 64_000, 128_000, 256_000, 512_000,
    11_025, 22_050, 44_100, 88_200, 176_400, 352_800, 705_600,
];

/// Received floats are held within this (+18 dB): the sender is not trusted.
const FLOAT_LIMIT: f32 = 8.0;

/// Whether a stream here can run at `rate`.
pub fn supported_rate(rate: u32) -> bool {
    (44_100..=192_000).contains(&rate) && RATES.contains(&rate)
}

/// How samples are stored in a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    I16,
    I24,
    I32,
    F32,
}

impl SampleType {
    pub const ALL: [SampleType; 4] = [SampleType::I16, SampleType::I24, SampleType::I32, SampleType::F32];

    pub fn bytes(self) -> usize {
        match self {
            SampleType::I16 => 2,
            SampleType::I24 => 3,
            SampleType::I32 | SampleType::F32 => 4,
        }
    }

    /// What it is called in a device name.
    pub fn code(self) -> &'static str {
        match self {
            SampleType::I16 => "s16",
            SampleType::I24 => "s24",
            SampleType::I32 => "s32",
            SampleType::F32 => "f32",
        }
    }

    pub fn from_code(s: &str) -> Option<SampleType> {
        Self::ALL.into_iter().find(|t| t.code() == s)
    }

    fn wire(self) -> u8 {
        match self {
            SampleType::I16 => 1,
            SampleType::I24 => 2,
            SampleType::I32 => 3,
            SampleType::F32 => 4,
        }
    }
}

/// Why `name` cannot be a stream name, if it cannot.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(|b| (0x20..0x7F).contains(&b))
        && name.trim() == name;
    ok.then_some(()).ok_or_else(|| "a VBAN stream name is 1 to 16 plain ASCII characters".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Not VBAN, or VBAN that is not audio (its other sub-protocols).
    NotAudio,
    /// Truncated, or its size does not match its header.
    Size,
    /// A rate, sample type or codec streams here do not take.
    Unsupported,
    /// The stream name is not printable ASCII.
    Name,
}

/// A parsed packet borrowing its name and samples.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Packet<'a> {
    pub rate: u32,
    pub channels: usize,
    pub frames: usize,
    pub format: SampleType,
    pub stream: &'a str,
    pub counter: u32,
    data: &'a [u8],
}

/// Reads a packet; anything that is not well-formed PCM audio is an error.
pub fn parse(buf: &[u8]) -> Result<Packet<'_>, ParseError> {
    if !buf.starts_with(b"VBAN") {
        return Err(ParseError::NotAudio);
    }
    let (Some(h), Some(data)) = (buf.get(..HEADER), buf.get(HEADER..)) else { return Err(ParseError::Size) };
    if h[4] & 0xE0 != 0 {
        return Err(ParseError::NotAudio);
    }
    // The codec (high bits) and the reserved bit must be zero: plain PCM.
    let format = SampleType::ALL.into_iter().find(|t| t.wire() == h[7]).ok_or(ParseError::Unsupported)?;
    let rate = RATES.get((h[4] & 0x1F) as usize).copied().unwrap_or(0);
    if !supported_rate(rate) {
        return Err(ParseError::Unsupported);
    }
    let (frames, channels) = (h[5] as usize + 1, h[6] as usize + 1);
    if data.len() != frames * channels * format.bytes() {
        return Err(ParseError::Size);
    }
    let name = &h[8..8 + MAX_NAME];
    let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(MAX_NAME)];
    if name.is_empty() || !name.iter().all(|b| (0x20..0x7F).contains(b)) {
        return Err(ParseError::Name);
    }
    let stream = std::str::from_utf8(name).map_err(|_| ParseError::Name)?.trim();
    let counter = u32::from_le_bytes([h[24], h[25], h[26], h[27]]);
    Ok(Packet { rate, channels, frames, format, stream, counter, data })
}

impl Packet<'_> {
    /// Writes the first `channels` channels, interleaved, into `out`
    /// (`frames × channels`; no more than the packet has).
    pub fn decode(&self, channels: usize, out: &mut [f32]) {
        let bytes = self.format.bytes();
        let rows = self.data.chunks_exact(bytes * self.channels);
        for (row, to) in rows.zip(out.chunks_exact_mut(channels.max(1))) {
            for (b, o) in row.chunks_exact(bytes).zip(to) {
                *o = match self.format {
                    SampleType::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
                    SampleType::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
                    SampleType::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
                    SampleType::F32 => {
                        let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                        if v.is_finite() {
                            v.clamp(-FLOAT_LIMIT, FLOAT_LIMIT)
                        } else {
                            0.0
                        }
                    }
                };
            }
        }
    }
}

/// Frames put in each packet sent: about 2 ms, or what fits.
pub fn packet_frames(rate: u32, channels: usize, format: SampleType) -> usize {
    let fits = MAX_DATA / (channels.max(1) * format.bytes());
    (rate as usize / 500).min(fits).clamp(1, MAX_FRAMES)
}

/// Writes a packet for `samples` (interleaved, whole frames, at most what
/// [`packet_frames`] says) to `out`. `false` if the header cannot say it.
pub fn build(
    stream: &str,
    rate: u32,
    channels: usize,
    format: SampleType,
    counter: u32,
    samples: &[f32],
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    let frames = samples.len() / channels.max(1);
    let Some(rate) = RATES.iter().position(|r| *r == rate) else { return false };
    if check_name(stream).is_err() || !(1..=256).contains(&channels) || !(1..=MAX_FRAMES).contains(&frames) {
        return false;
    }
    out.extend_from_slice(b"VBAN");
    out.extend_from_slice(&[rate as u8, (frames - 1) as u8, (channels - 1) as u8, format.wire()]);
    out.extend_from_slice(stream.as_bytes());
    out.resize(8 + MAX_NAME, 0);
    out.extend_from_slice(&counter.to_le_bytes());
    for &v in &samples[..frames * channels] {
        // `as` saturates and turns NaN into 0.
        let v = v as f64;
        match format {
            SampleType::I16 => out.extend_from_slice(&((v * 32_768.0).round() as i16).to_le_bytes()),
            SampleType::I24 => {
                let i = (v * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                out.extend_from_slice(&i.to_le_bytes()[..3]);
            }
            SampleType::I32 => out.extend_from_slice(&((v * 2_147_483_648.0).round() as i32).to_le_bytes()),
            SampleType::F32 => out.extend_from_slice(&(v as f32).to_le_bytes()),
        }
    }
    true
}

/// Packets remembered, to place one that comes late.
const PLACES: usize = 64;
/// Sizes remembered, to guess those of missing packets.
const SIZES: usize = 16;
/// This many packets in order, all behind the newest: the sender restarted.
const RESTART_RUN: u32 = 8;

#[derive(Clone, Copy, Default)]
struct Place {
    counter: u32,
    at: u32,
    frames: u16,
    /// Not arrived yet (its size is a guess).
    open: bool,
}

/// Turns packet counters into positions on a frame timeline, which is what
/// [`crate::receiver::Receiver`] orders by. Packets need not all be one size.
pub struct Timeline {
    newest: Option<u32>,
    /// Where the next packet goes.
    end: u32,
    rate: u32,
    places: [Place; PLACES],
    sizes: [u16; SIZES],
    seen: usize,
    /// The last packet behind the newest, and how many came in order.
    behind: (u32, u32),
}

impl Timeline {
    pub fn new(rate: u32) -> Timeline {
        Timeline {
            newest: None,
            end: 0,
            rate,
            places: [Place::default(); PLACES],
            sizes: [0; SIZES],
            seen: 0,
            behind: (0, 0),
        }
    }

    /// The size of the next packet: senders that split a block into unequal
    /// packets repeat a short pattern.
    fn guess(&self) -> u16 {
        let n = self.seen.min(SIZES);
        let back = |k: usize| self.sizes[(self.seen - k) % SIZES];
        if n == 0 {
            return 0;
        }
        back((1..=n / 2).find(|p| (1..=n - p).all(|k| back(k) == back(k + p))).unwrap_or(1))
    }

    fn put(&mut self, counter: u32, frames: u16, open: bool) -> u32 {
        let at = self.end;
        self.places[counter as usize % PLACES] = Place { counter, at, frames, open };
        self.end = at.wrapping_add(frames as u32);
        self.sizes[self.seen % SIZES] = frames;
        self.seen += 1;
        at
    }

    /// Where a packet goes, and how many of its frames to use. `None`: it is
    /// a duplicate, or too late to have a place.
    pub fn place(&mut self, counter: u32, frames: usize) -> Option<(u32, usize)> {
        let size = frames.min(MAX_FRAMES) as u16;
        let ahead = self.newest.map_or(1, |n| counter.wrapping_sub(n) as i32);
        if ahead <= 0 {
            let p = &mut self.places[counter as usize % PLACES];
            if p.counter == counter && p.open {
                p.open = false;
                return Some((p.at, frames.min(p.frames as usize)));
            }
            let run = if self.behind.0.wrapping_add(1) == counter { self.behind.1 + 1 } else { 1 };
            self.behind = (counter, run);
            if run < RESTART_RUN {
                return None;
            }
        }
        let missing = ahead - 1;
        let gap = missing as i64 * self.guess() as i64;
        if ahead <= 0 || gap > (self.rate / 5) as i64 {
            // Restarted, or too much is missing to fill: far enough ahead
            // that the receiver starts afresh from here.
            self.end = self.end.wrapping_add(self.rate);
            self.places = [Place::default(); PLACES];
        } else {
            for k in 0..missing as u32 {
                let guess = self.guess();
                self.put(counter.wrapping_sub(missing as u32 - k), guess, true);
            }
        }
        self.behind = (0, 0);
        self.newest = Some(counter);
        Some((self.put(counter, size, false), size as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i % 200) as f32 / 100.0) - 1.0).collect()
    }

    #[test]
    fn the_header_is_laid_out_as_published() {
        let mut b = Vec::new();
        assert!(build("Stream1", 48_000, 2, SampleType::I16, 0x0102_0304, &[0.5, -1.0, 1.0, 0.0], &mut b));
        assert_eq!(&b[..4], b"VBAN");
        assert_eq!(&b[4..8], [3, 1, 1, 1], "48 kHz is index 3; counts are one less; 16-bit is type 1");
        assert_eq!(&b[8..24], b"Stream1\0\0\0\0\0\0\0\0\0");
        assert_eq!(&b[24..28], [4, 3, 2, 1]);
        assert_eq!(&b[28..], [0x00, 0x40, 0x00, 0x80, 0xFF, 0x7F, 0, 0], "little-endian, clipped at full scale");
        assert!(build("a", 44_100, 1, SampleType::F32, 0, &[0.0], &mut b));
        assert_eq!((b[4], b[7]), (16, 4));
    }

    #[test]
    fn every_type_and_rate_round_trips() {
        let samples = ramp(32 * 3);
        for format in SampleType::ALL {
            assert_eq!(SampleType::from_code(format.code()), Some(format));
            for rate in [44_100, 48_000, 64_000, 88_200, 96_000, 128_000, 176_400, 192_000] {
                let mut b = Vec::new();
                assert!(build("Mix", rate, 3, format, 9, &samples, &mut b));
                let p = parse(&b).unwrap();
                assert_eq!((p.rate, p.channels, p.frames, p.format), (rate, 3, 32, format));
                assert_eq!((p.stream, p.counter), ("Mix", 9));
                let mut out = vec![0.0; 96];
                p.decode(3, &mut out);
                let step = if format == SampleType::I16 { 1.0 / 32_768.0 } else { 1e-6 };
                assert!(samples.iter().zip(&out).all(|(a, b)| (a - b).abs() <= step), "{format:?} {rate}");
                // Fewer channels than the packet has: the first ones.
                let mut left = vec![0.0; 32];
                p.decode(1, &mut left);
                assert!(left.iter().enumerate().all(|(i, v)| *v == out[i * 3]));
            }
        }
    }

    #[test]
    fn packets_sent_always_fit() {
        for rate in [44_100, 192_000] {
            for channels in 1..=MAX_CHANNELS {
                for format in SampleType::ALL {
                    let frames = packet_frames(rate, channels, format);
                    let mut b = Vec::new();
                    assert!(build("x", rate, channels, format, 0, &ramp(frames * channels), &mut b));
                    assert!(b.len() <= HEADER + MAX_DATA && parse(&b).is_ok(), "{rate} {channels} {format:?}");
                }
            }
        }
    }

    #[test]
    fn what_streams_do_not_take_is_refused() {
        let mut good = Vec::new();
        assert!(build("Mix", 48_000, 2, SampleType::I24, 1, &ramp(64), &mut good));
        let with = |i: usize, v: u8| {
            let mut b = good.clone();
            b[i] = v;
            parse(&b).err()
        };
        assert_eq!(with(0, b'X'), Some(ParseError::NotAudio));
        assert_eq!(with(4, 0x43), Some(ParseError::NotAudio), "the text sub-protocol");
        assert_eq!(with(4, 0), Some(ParseError::Unsupported), "6 kHz");
        assert_eq!(with(4, 31), Some(ParseError::Unsupported), "no such rate");
        assert_eq!(with(7, 0x12), Some(ParseError::Unsupported), "a codec");
        assert_eq!(with(7, 0x0A), Some(ParseError::Unsupported), "the reserved bit");
        assert_eq!(with(7, 0), Some(ParseError::Unsupported), "8-bit");
        assert_eq!(with(5, 200), Some(ParseError::Size), "more frames than it carries");
        assert_eq!(with(8, 0), Some(ParseError::Name), "no name");
        assert_eq!(with(9, 0xC3), Some(ParseError::Name));
        for n in 0..good.len() {
            assert!(parse(&good[..n]).is_err(), "truncated to {n}");
        }
        assert!(check_name("Sixteen chars ok").is_ok() && check_name("seventeen chars !").is_err());
        assert!(check_name("caf\u{e9}").is_err() && check_name("a\nb").is_err() && check_name("").is_err());
    }

    #[test]
    fn hostile_floats_are_tamed() {
        let mut b = Vec::new();
        let bad = [f32::NAN, f32::INFINITY, -1e30, 0.5];
        assert!(build("x", 48_000, 4, SampleType::F32, 0, &bad, &mut b));
        let mut out = [9.0; 4];
        parse(&b).unwrap().decode(4, &mut out);
        assert_eq!(out, [0.0, 0.0, -FLOAT_LIMIT, 0.5]);
        assert!(build("x", 48_000, 4, SampleType::I16, 0, &bad, &mut b), "nor do they break a send");
    }

    #[test]
    fn random_packets_never_panic() {
        let mut x: u64 = 0x1234_5678_9ABC_DEF1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut valid = Vec::new();
        assert!(build("Mix", 48_000, 2, SampleType::I16, 7, &ramp(64), &mut valid));
        let mut out = vec![0.0; MAX_FRAMES * MAX_CHANNELS];
        let mut t = Timeline::new(48_000);
        let mut read = 0;
        for round in 0..50_000 {
            let mut b: Vec<u8> =
                if round % 2 == 0 { (0..next() % 1500).map(|_| next() as u8).collect() } else { valid.clone() };
            // A few flipped bytes in the header make the parser go deeper.
            for _ in 0..next() % 4 {
                let i = next() as usize % HEADER;
                if let Some(v) = b.get_mut(i) {
                    *v = next() as u8;
                }
            }
            if let Ok(p) = parse(&b) {
                read += 1;
                p.decode(p.channels.min(MAX_CHANNELS), &mut out);
                if let Some((_, frames)) = t.place(p.counter, p.frames) {
                    assert!(frames <= p.frames);
                }
            }
        }
        assert!(read > 1000, "{read}");
    }

    #[test]
    fn counters_become_a_timeline() {
        let mut t = Timeline::new(48_000);
        assert_eq!(t.place(u32::MAX, 100), Some((0, 100)));
        assert_eq!(t.place(0, 100), Some((100, 100)), "the counter wraps");
        // 1 and 2 are missing.
        assert_eq!(t.place(3, 100), Some((400, 100)));
        assert_eq!(t.place(2, 100), Some((300, 100)), "late, into its gap");
        assert_eq!(t.place(2, 100), None, "a duplicate");
        assert_eq!(t.place(3, 100), None);
        assert_eq!(t.place(1, 120), Some((200, 100)), "never over the next packet");
        assert_eq!(t.place(4, 100), Some((500, 100)));
    }

    #[test]
    fn missing_packets_of_an_uneven_pattern_get_their_own_sizes() {
        // A 512-frame block sent as 239 + 239 + 34.
        let size = |i: u32| [239usize, 239, 34][i as usize % 3];
        let start = |i: u32| (0..i).map(|k| size(k) as u32).sum::<u32>();
        let mut t = Timeline::new(48_000);
        for i in (0..60).filter(|i| ![31, 32, 44, 59].contains(i)) {
            assert_eq!(t.place(i, size(i)), Some((start(i), size(i))), "packet {i}");
        }
        assert_eq!(t.place(44, 34), Some((start(44), 34)));
    }

    #[test]
    fn a_restarted_sender_is_followed() {
        let mut t = Timeline::new(48_000);
        for i in 0..5_000 {
            t.place(i, 96);
        }
        let end = 5_000 * 96;
        let placed: Vec<_> = (0..20).filter_map(|i| t.place(i, 96)).collect();
        assert_eq!(placed[0], (end + 48_000, 96), "a clean break, not a gap to fill");
        assert_eq!(placed.len(), 13);
        assert!(placed.windows(2).all(|w| w[1].0 - w[0].0 == 96));
        // A long silence with the counter running on is a break too.
        let (at, _) = t.place(100_000, 96).unwrap();
        assert!(at - placed[12].0 > 48_000);
    }
}
