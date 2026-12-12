//! The soundboard: clip pads are decoded on the control side and mixed into
//! the soundboard's own matrix input channels on the audio thread.
//!
//! The control side keeps each pad (its path and settings), decodes the file
//! to interleaved stereo at the engine rate and hands the PCM to the audio
//! side through the mailbox. The audio side only mixes: its clips and voices
//! live in vectors reserved when the engine starts, so starting, mixing and
//! ending a clip never allocates, locks or frees. A clip that is removed goes
//! back to the control side to be dropped there.

use std::path::{Component, Path, PathBuf};

use confluence_api::{
    Command, DuckSettings, MidiControl, PlayMode, SoundPad, SoundboardState, MAX_SOUND_CATEGORY, MAX_SOUND_NAME,
    MAX_SOUND_PADS, SOUNDBOARD_CHANNELS,
};
use confluence_core::buffer::PlanarBuffer;
use confluence_core::mailbox::Sender;

use crate::audio::{AudioMsg, Returned};
use crate::engine::EngineError;

/// The soundboard's matrix input channels (stereo pairs).
pub const CHANNELS: usize = SOUNDBOARD_CHANNELS as usize;
/// Voices that can sound at once.
pub const MAX_VOICES: usize = 64;
/// Longest clip kept, in engine-rate frames (twenty minutes at 48 kHz).
pub const MAX_CLIP_FRAMES: u64 = 48_000 * 60 * 20;
/// PCM the whole soundboard keeps, in bytes: interleaved stereo `f32`, so
/// eight bytes a frame. Every loaded pad counts against it, and a clip that
/// would go over is refused before it is decoded into memory.
pub const MAX_PCM_BYTES: u64 = 512 * 1024 * 1024;
/// The same budget in `f32` samples.
const MAX_PCM_SAMPLES: u64 = MAX_PCM_BYTES / 4;
/// Peak buckets in a pad's waveform.
pub const PEAKS: usize = 256;
/// Longest fade a pad can set, in milliseconds.
pub const MAX_FADE_MS: u32 = 10_000;
/// Longest duck attack or release, in milliseconds.
pub const MAX_DUCK_MS: u32 = 5_000;

/// Windows device names open the device, not a file, wherever they appear.
const DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Confines a clip path to an ordinary file: absolute, with no device or
/// verbatim prefix (which bypass normal path handling), no Windows device
/// name, and resolved (so `.`/`..`, links and the current directory cannot
/// point it somewhere else) to a regular file. Returns the resolved path.
fn checked_path(path: &str) -> Result<PathBuf, String> {
    let shown = path.trim();
    let p = Path::new(shown);
    if shown.is_empty() {
        return Err("the clip path is empty".into());
    }
    if !p.is_absolute() {
        return Err(format!("{}: the clip path must be absolute", p.display()));
    }
    for c in p.components() {
        // A disk or a share is a place; a device or verbatim prefix is not.
        #[cfg(windows)]
        if let Component::Prefix(prefix) = c {
            match prefix.kind() {
                std::path::Prefix::Disk(_) | std::path::Prefix::UNC(_, _) | std::path::Prefix::VerbatimUNC(_, _) => {}
                _ => return Err(format!("{}: not a file path", p.display())),
            }
        }
        if let Component::Normal(name) = c {
            let name = name.to_string_lossy();
            let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_uppercase();
            if DEVICE_NAMES.contains(&stem.as_str()) {
                return Err(format!("{}: not a file path", p.display()));
            }
        }
    }
    let full = p.canonicalize().map_err(|e| format!("{}: {e}", p.display()))?;
    if !full.is_file() {
        return Err(format!("{}: not a file", p.display()));
    }
    Ok(full)
}

/// A decoded clip: interleaved stereo at the engine rate, and its waveform.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedClip {
    pub frames: u64,
    pub samples: Box<[f32]>,
    pub peaks: Vec<u8>,
}

/// Decodes an audio file to interleaved stereo at `target_rate`.
///
/// `symphonia` reads MP3, WAV, OGG/Vorbis, M4A/AAC and FLAC with one API and
/// no unsafe code of ours; WMA has no decoder there and is refused by name.
/// Everything happens on the control side, once per load: the audio thread
/// only ever sees finished PCM at its own rate.
///
/// The limits are on the *output*: the file is capped at [`MAX_CLIP_FRAMES`]
/// engine-rate frames and [`MAX_PCM_BYTES`] of PCM, checked from the source
/// rate before the stereo conversion and resampling allocate anything.
pub fn decode_clip(path: &str, target_rate: f64) -> Result<DecodedClip, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error as SymError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    if !target_rate.is_finite() || target_rate <= 0.0 {
        return Err("the engine's sample rate is 0".into());
    }
    let p = checked_path(path)?;
    if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wma")) {
        return Err("WMA is not supported: convert it to another format".into());
    }
    // A WAV header with a 0 sample rate makes symphonia panic while it builds
    // the track's time base, before its codec parameters can be checked: the
    // header is read here first.
    if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        if let Some(rate) = wav_rate(&p) {
            if rate == 0 {
                return Err(format!("{}: the file's sample rate is 0", p.display()));
            }
        }
    }
    let file = std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
        .map_err(|e| format!("{}: {e}", p.display()))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("the file has no audio track")?;
    let track_id = track.id;
    let src_rate = track.codec_params.sample_rate.ok_or("the file does not say its sample rate")? as f64;
    // A 0 Hz file (a malformed WAV header) divided the ratio below by zero,
    // and symphonia panicked on it: it is refused before any decoder sees it.
    if !src_rate.is_finite() || src_rate <= 0.0 {
        return Err(format!("{}: the file's sample rate is 0", p.display()));
    }
    let ratio = target_rate / src_rate;
    // What the output would be at most, from the source rate alone: reading
    // stops as soon as the file cannot fit, so a long low-rate file is not
    // decoded to the end first.
    let max_src_frames = (MAX_CLIP_FRAMES as f64 / ratio).ceil().max(1.0) as u64 + 1;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("{}: {e}", p.display()))?;
    let mut raw: Vec<f32> = Vec::new();
    let mut src_channels = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(format!("{}: {e}", p.display())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let spec = *buf.spec();
                src_channels = spec.channels.count();
                let mut samples = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
                samples.copy_interleaved_ref(buf);
                let budget = MAX_PCM_SAMPLES.min(max_src_frames.saturating_mul(src_channels as u64));
                if raw.len() as u64 + samples.samples().len() as u64 > budget {
                    return Err(format!("the clip is longer than {MAX_CLIP_FRAMES} frames at the engine rate"));
                }
                raw.extend_from_slice(samples.samples());
            }
            // One bad packet does not lose the rest of the clip.
            Err(SymError::DecodeError(_)) => continue,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    if raw.is_empty() || src_channels == 0 {
        return Err("the file holds no audio".into());
    }
    let src_frames = raw.len() / src_channels;
    // The output length is known before anything is converted: refusing here
    // keeps a low-rate file from growing six times over in memory first.
    let out_frames = ((src_frames as f64) * ratio).round().max(1.0) as u64;
    if out_frames > MAX_CLIP_FRAMES {
        return Err(format!("the clip is longer than {MAX_CLIP_FRAMES} frames at the engine rate"));
    }
    // To stereo: mono is centred, the first two channels of a wider file are
    // kept (a clip, not a mix).
    let mut stereo: Vec<f32> = Vec::with_capacity(src_frames * 2);
    for f in 0..src_frames {
        let at = f * src_channels;
        let l = raw[at];
        let r = if src_channels > 1 { raw[at + 1] } else { l };
        stereo.push(l);
        stereo.push(r);
    }
    let out = if (ratio - 1.0).abs() < 1e-9 { stereo } else { resample(&stereo, ratio, out_frames as usize) };
    let frames = out.len() / 2;
    if frames == 0 {
        return Err("the file holds no audio".into());
    }
    let peaks = peaks_of(&out, frames);
    Ok(DecodedClip { frames: frames as u64, samples: out.into_boxed_slice(), peaks })
}

/// The sample rate a RIFF/WAVE header declares, if it is one. Only the head of
/// the file is read; anything that does not parse is left to symphonia.
fn wav_rate(path: &Path) -> Option<u32> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 4096];
    let n = file.read(&mut head).ok()?;
    let b = &head[..n];
    if !b.starts_with(b"RIFF") || b.get(8..12) != Some(b"WAVE".as_slice()) {
        return None;
    }
    let mut at = 12usize;
    while at + 8 <= b.len() {
        let size = u32::from_le_bytes([*b.get(at + 4)?, *b.get(at + 5)?, *b.get(at + 6)?, *b.get(at + 7)?]) as usize;
        if b[at..].starts_with(b"fmt ") {
            // audio format (2), channels (2), then the sample rate (4).
            return Some(u32::from_le_bytes([*b.get(at + 12)?, *b.get(at + 13)?, *b.get(at + 14)?, *b.get(at + 15)?]));
        }
        at = at.checked_add(8 + size + (size & 1))?;
    }
    None
}

/// Linear-interpolation resampling of interleaved stereo to `out_frames`
/// frames. It runs once per load on the control side; playback then sees
/// plain engine-rate PCM.
///
/// Linear interpolation has no low-pass before it, so when it *downsamples*
/// (ratio below 1) frequencies above the new Nyquist fold back as aliasing.
/// That is a knowing trade here: a one-off load, pure and cheap, on material
/// that is usually a short effect; the streaming resamplers (`asrc`) are the
/// band-limited ones, for the audio path.
fn resample(stereo: &[f32], ratio: f64, out_frames: usize) -> Vec<f32> {
    let src_frames = stereo.len() / 2;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = (i as f64 / ratio).min((src_frames - 1) as f64);
        let at = pos.floor() as usize;
        let next = (at + 1).min(src_frames - 1);
        let frac = (pos - at as f64) as f32;
        for c in 0..2 {
            let a = stereo[at * 2 + c];
            let b = stereo[next * 2 + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

/// A pad's waveform: `PEAKS` buckets of the loudest sample, 0..=255.
fn peaks_of(stereo: &[f32], frames: usize) -> Vec<u8> {
    let mut peaks = Vec::with_capacity(PEAKS);
    for k in 0..PEAKS {
        let from = k * frames / PEAKS;
        let to = ((k + 1) * frames / PEAKS).max(from + 1).min(frames);
        let mut peak = 0.0f32;
        for f in from..to {
            peak = peak.max(stereo[f * 2].abs()).max(stereo[f * 2 + 1].abs());
        }
        peaks.push((peak.min(1.0) * 255.0).round() as u8);
    }
    peaks
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A clip as the audio side holds it: PCM plus the settings a playing voice
/// copies when it starts.
pub(crate) struct SoundClipEntry {
    pub pad: u32,
    /// Interleaved stereo.
    pub data: Box<[f32]>,
    pub frames: u64,
    pub start: u64,
    pub end: u64,
    pub gain_db: f32,
    pub pan: f32,
    pub fade_in: u32,
    pub fade_out: u32,
    pub mode: PlayMode,
    pub speed: f32,
    /// Stereo pair within the soundboard's channels.
    pub pair: u32,
    pub duck: bool,
}

/// One sounding clip.
struct Voice {
    pad: u32,
    /// The play request it came from, reported with its end so the control
    /// side can tell voices of a pad apart.
    gen: u64,
    /// Source frame, fractional for speed.
    pos: f64,
    /// Output frames rendered (fade-in).
    rendered: u64,
    /// Fade multiplier while stopping.
    stop_gain: f32,
    stopping: bool,
    /// Started by the queue: its end starts the next one.
    queued: bool,
    looped: bool,
    pair: usize,
    gain_l: f32,
    gain_r: f32,
    fade_in: u32,
    fade_out: u32,
    speed: f64,
    ducks: bool,
}

/// How far to turn the ducked input down and how fast.
pub(crate) struct DuckAudio {
    enabled: bool,
    first: usize,
    channels: usize,
    /// Target gain while a clip plays (linear).
    depth: f32,
    attack: f32,
    release: f32,
    gain: f32,
}

impl DuckAudio {
    pub(crate) fn new(d: &DuckSettings, first_limit: usize, rate: f64) -> DuckAudio {
        let first = (d.first_input as usize).min(first_limit.saturating_sub(1));
        let channels = (d.channels as usize).clamp(1, 64).min(first_limit.saturating_sub(first).max(1));
        DuckAudio {
            enabled: d.enabled,
            first,
            channels,
            depth: db_to_gain(d.depth_db.clamp(-60.0, 0.0)),
            attack: coeff(d.attack_ms, rate),
            release: coeff(d.release_ms, rate),
            gain: 1.0,
        }
    }

    /// One block's envelope on the ducked channels. `active`: a ducking clip
    /// plays.
    fn apply(&mut self, inputs: &mut PlanarBuffer, active: bool) {
        if !self.enabled {
            self.gain = 1.0;
            return;
        }
        let target = if active { self.depth } else { 1.0 };
        let k = if target < self.gain { self.attack } else { self.release };
        let frames = inputs.frames();
        let mut gain = self.gain;
        for f in 0..frames {
            gain += k * (target - gain);
            for ch in self.first..self.first + self.channels {
                if let Some(s) = inputs.channel_mut(ch).get_mut(f) {
                    *s *= gain;
                }
            }
        }
        self.gain = gain;
    }
}

/// A one-pole coefficient at `rate`: a step is 63 % done after `ms`.
fn coeff(ms: u32, rate: f64) -> f32 {
    if ms == 0 {
        1.0
    } else {
        // One sample covers 1/rate of a second; over `ms` the time constant is
        // ms/1000*rate samples, so the per-sample step is 1 - e^(-1/that).
        let samples = ms as f64 / 1000.0 * rate;
        (1.0 - (-1.0 / samples.max(1.0)).exp()) as f32
    }
}

/// The audio-thread end: preallocated clips, voices and queue.
pub(crate) struct SoundboardAudio {
    first_channel: usize,
    channels: usize,
    /// Sorted by pad id. Boxed so a removed clip moves back to the control
    /// side as a pointer instead of being freed here.
    #[allow(clippy::vec_box)]
    clips: Vec<Box<SoundClipEntry>>,
    voices: Vec<Voice>,
    /// Pads waiting for a queue voice to end, with their play generation.
    queue: Vec<(u32, u64)>,
    duck: DuckAudio,
}

impl SoundboardAudio {
    pub(crate) fn new(
        first_channel: usize,
        channels: usize,
        ducking: &DuckSettings,
        duck_limit: usize,
        rate: f64,
    ) -> Self {
        SoundboardAudio {
            first_channel,
            channels,
            clips: Vec::with_capacity(MAX_SOUND_PADS),
            voices: Vec::with_capacity(MAX_VOICES),
            queue: Vec::with_capacity(MAX_SOUND_PADS),
            duck: DuckAudio::new(ducking, duck_limit, rate),
        }
    }

    fn pair_channels(&self, pair: usize) -> Option<(usize, usize)> {
        let a = self.first_channel + pair * 2;
        (pair < self.channels / 2 && a + 1 < self.first_channel + self.channels).then_some((a, a + 1))
    }

    /// Stores a clip, returning the one it replaced (to be dropped on the
    /// control side).
    pub(crate) fn set_clip(&mut self, entry: Box<SoundClipEntry>) -> Option<Box<SoundClipEntry>> {
        match self.clips.binary_search_by_key(&entry.pad, |c| c.pad) {
            Ok(i) => Some(std::mem::replace(&mut self.clips[i], entry)),
            Err(i) => {
                if self.clips.len() < self.clips.capacity() {
                    self.clips.insert(i, entry);
                    None
                } else {
                    // No room: hand it back rather than free it here.
                    Some(entry)
                }
            }
        }
    }

    /// Changes a loaded clip's settings in place; a clip that is not here is
    /// ignored. Its PCM is kept (only the settings change).
    pub(crate) fn update_clip(&mut self, entry: Box<SoundClipEntry>) -> Box<SoundClipEntry> {
        if let Ok(i) = self.clips.binary_search_by_key(&entry.pad, |c| c.pad) {
            let c = &mut self.clips[i];
            c.frames = entry.frames;
            c.start = entry.start;
            c.end = entry.end;
            c.gain_db = entry.gain_db;
            c.pan = entry.pan;
            c.fade_in = entry.fade_in;
            c.fade_out = entry.fade_out;
            c.mode = entry.mode;
            c.speed = entry.speed;
            c.pair = entry.pair;
            c.duck = entry.duck;
        }
        entry
    }

    /// Removes a clip, returning it to be dropped on the control side. Its
    /// voices end without a fade (the clip's samples go away with it).
    pub(crate) fn remove_clip(&mut self, pad: u32) -> Option<Box<SoundClipEntry>> {
        self.voices.retain(|v| v.pad != pad);
        self.queue.retain(|(q, _)| *q != pad);
        match self.clips.binary_search_by_key(&pad, |c| c.pad) {
            Ok(i) => Some(self.clips.remove(i)),
            Err(_) => None,
        }
    }

    pub(crate) fn set_duck(&mut self, duck: DuckAudio) {
        // The envelope keeps its place: only the settings change.
        let gain = self.duck.gain;
        self.duck = duck;
        self.duck.gain = gain;
    }

    fn clip(&self, pad: u32) -> Option<&SoundClipEntry> {
        self.clips.binary_search_by_key(&pad, |c| c.pad).ok().map(|i| &*self.clips[i])
    }

    /// A voice that still sounds (a fading-out one does not count: pressing
    /// again starts afresh).
    fn has_voice(&self, pad: u32) -> bool {
        self.voices.iter().any(|v| v.pad == pad && !v.stopping)
    }

    /// Drops a pad's voices at once (a restart), telling the control side they
    /// ended: it would otherwise show the pad playing forever.
    fn kill(&mut self, pad: u32, returns: &mut Sender<Returned>) {
        let gen = self.voices.iter().filter(|v| v.pad == pad).map(|v| v.gen).max();
        self.voices.retain(|v| v.pad != pad);
        if let Some(gen) = gen {
            let _ = returns.try_send(Returned::SoundFinished { pad, gen, remaining: 0 });
        }
    }

    fn start(&mut self, pad: u32, queued: bool, gen: u64) -> bool {
        if self.voices.len() >= self.voices.capacity() {
            return false;
        }
        let Some(c) = self.clip(pad) else { return false };
        if self.pair_channels(c.pair as usize).is_none() {
            return false;
        }
        // Balance, not equal-power pan: a centred clip keeps its level, and
        // turning it fully one way leaves that side at full level.
        let pan = c.pan.clamp(-1.0, 1.0);
        let gain = db_to_gain(c.gain_db);
        let looped = c.mode == PlayMode::Loop;
        self.voices.push(Voice {
            pad,
            gen,
            pos: c.start as f64,
            rendered: 0,
            stop_gain: 1.0,
            stopping: false,
            queued,
            looped,
            pair: c.pair as usize,
            gain_l: gain * (1.0 - pan).min(1.0),
            gain_r: gain * (1.0 + pan).min(1.0),
            fade_in: c.fade_in,
            fade_out: c.fade_out,
            speed: f64::from(c.speed.clamp(0.5, 2.0)),
            ducks: c.duck,
        });
        true
    }

    /// Tells the control side a voice started: only then does the pad show as
    /// playing (a queued or refused request does not).
    fn started(returns: &mut Sender<Returned>, pad: u32, gen: u64) {
        let _ = returns.try_send(Returned::SoundStarted { pad, gen });
    }

    /// Tells the control side a request ended without a voice: it was refused,
    /// or a restart killed the old one and could not start another.
    fn failed(&self, returns: &mut Sender<Returned>, pad: u32, gen: u64) {
        let remaining = self.voices.iter().filter(|v| v.pad == pad).count() as u16;
        let _ = returns.try_send(Returned::SoundFinished { pad, gen, remaining });
    }

    /// A pad was triggered: what its mode says. The control side learns what
    /// happened from the returned started/finished notices.
    pub(crate) fn play(&mut self, pad: u32, gen: u64, returns: &mut Sender<Returned>) {
        let Some(mode) = self.clip(pad).map(|c| c.mode) else {
            return self.failed(returns, pad, gen);
        };
        match mode {
            PlayMode::OneShot => {
                if !self.has_voice(pad) {
                    if self.start(pad, false, gen) {
                        Self::started(returns, pad, gen);
                    } else {
                        self.failed(returns, pad, gen);
                    }
                }
            }
            PlayMode::PlayStop | PlayMode::Loop => {
                if self.has_voice(pad) {
                    for v in self.voices.iter_mut().filter(|v| v.pad == pad) {
                        v.stopping = true;
                    }
                } else if self.start(pad, false, gen) {
                    Self::started(returns, pad, gen);
                } else {
                    self.failed(returns, pad, gen);
                }
            }
            PlayMode::Restart => {
                self.kill(pad, returns);
                if self.start(pad, false, gen) {
                    Self::started(returns, pad, gen);
                } else {
                    self.failed(returns, pad, gen);
                }
            }
            PlayMode::Overlap => {
                if self.start(pad, false, gen) {
                    Self::started(returns, pad, gen);
                } else {
                    self.failed(returns, pad, gen);
                }
            }
            PlayMode::Queue => {
                if self.voices.iter().any(|v| v.queued) || !self.queue.is_empty() {
                    if !self.queue.iter().any(|(q, _)| *q == pad) && self.queue.len() < self.queue.capacity() {
                        self.queue.push((pad, gen));
                    }
                } else if self.start(pad, true, gen) {
                    Self::started(returns, pad, gen);
                } else {
                    self.failed(returns, pad, gen);
                }
            }
        }
    }

    /// Stops a pad's voices (they fade out) and takes it out of the queue.
    pub(crate) fn stop(&mut self, pad: u32) {
        self.queue.retain(|(q, _)| *q != pad);
        for v in self.voices.iter_mut().filter(|v| v.pad == pad) {
            v.stopping = true;
        }
    }

    pub(crate) fn stop_all(&mut self) {
        self.queue.clear();
        for v in &mut self.voices {
            v.stopping = true;
        }
    }

    /// Mixes every voice into the soundboard's channels and ducks. No
    /// allocation, locking or freeing; finished voices go back through
    /// `returns` as plain notices.
    pub(crate) fn process(&mut self, inputs: &mut PlanarBuffer, returns: &mut Sender<Returned>) {
        let frames = inputs.frames();
        for ch in self.first_channel..self.first_channel + self.channels {
            inputs.channel_mut(ch).fill(0.0);
        }
        let mut queue_finished = false;
        let mut ducking = false;
        let (first_channel, channels) = (self.first_channel, self.channels);
        let SoundboardAudio { voices, clips, .. } = self;
        let mut i = 0;
        while i < voices.len() {
            let v = &mut voices[i];
            let Some(c) = clips.binary_search_by_key(&v.pad, |c| c.pad).ok().map(|k| &clips[k]) else {
                voices.swap_remove(i);
                continue;
            };
            let pair_start = first_channel + v.pair * 2;
            if v.pair >= channels / 2 || pair_start + 1 >= first_channel + channels {
                voices.swap_remove(i);
                continue;
            }
            if v.ducks && !v.stopping {
                ducking = true;
            }
            let (l, r) = inputs.channel_pair_mut(pair_start, pair_start + 1);
            let end = c.end.min(c.frames);
            let span = end.saturating_sub(c.start).max(1);
            let mut finished = false;
            let fade_in = v.fade_in;
            let fade_out = v.fade_out;
            for f in 0..frames {
                if v.pos >= end as f64 {
                    if v.looped {
                        v.pos = c.start as f64 + (v.pos - end as f64) % span as f64;
                    } else {
                        finished = true;
                        break;
                    }
                }
                let at = v.pos.floor() as usize;
                let next = (at + 1).min(c.frames.saturating_sub(1) as usize);
                let frac = (v.pos - at as f64) as f32;
                let sl = c.data.get(at * 2).copied().unwrap_or(0.0) * (1.0 - frac)
                    + c.data.get(next * 2).copied().unwrap_or(0.0) * frac;
                let sr = c.data.get(at * 2 + 1).copied().unwrap_or(0.0) * (1.0 - frac)
                    + c.data.get(next * 2 + 1).copied().unwrap_or(0.0) * frac;
                let mut env = 1.0f32;
                if fade_in > 0 && v.rendered < fade_in as u64 {
                    env *= v.rendered as f32 / fade_in as f32;
                }
                if !v.looped && fade_out > 0 {
                    let left_to_end = ((end as f64 - v.pos) / v.speed) as f32;
                    if left_to_end < fade_out as f32 {
                        env *= (left_to_end / fade_out as f32).clamp(0.0, 1.0);
                    }
                }
                if v.stopping {
                    v.stop_gain = (v.stop_gain - if fade_out > 0 { 1.0 / fade_out as f32 } else { 1.0 }).max(0.0);
                    env *= v.stop_gain;
                    if v.stop_gain <= 0.0 {
                        finished = true;
                    }
                }
                l[f] += sl * v.gain_l * env;
                r[f] += sr * v.gain_r * env;
                v.pos += v.speed;
                v.rendered += 1;
                if finished {
                    break;
                }
            }
            if finished {
                let pad = v.pad;
                let gen = v.gen;
                let queued = v.queued;
                voices.swap_remove(i);
                let remaining = voices.iter().filter(|v| v.pad == pad).count() as u16;
                let _ = returns.try_send(Returned::SoundFinished { pad, gen, remaining });
                queue_finished |= queued;
            } else {
                i += 1;
            }
        }
        // A queued clip ended: the next one starts where it left off.
        if queue_finished {
            if let Some((next, gen)) = self.queue.first().copied() {
                self.queue.remove(0);
                if self.start(next, true, gen) {
                    Self::started(returns, next, gen);
                } else {
                    self.failed(returns, next, gen);
                }
            }
        }
        self.duck.apply(inputs, ducking);
    }
}

/// The control side's soundboard: pads, what plays, ducking and MIDI learn.
pub(crate) struct Soundboard {
    pads: Vec<SoundPad>,
    /// Pads with a voice sounding, sorted: what the audio side reported
    /// started and has not reported finished.
    playing: Vec<u32>,
    next_gen: u64,
    ducking: DuckSettings,
    learning: Option<u32>,
    next_id: u32,
    first_input: u32,
    rate: f64,
    notices: Vec<String>,
}

impl Soundboard {
    pub(crate) fn new(rate: f64, first_input: u32) -> Soundboard {
        Soundboard {
            pads: Vec::new(),
            playing: Vec::new(),
            next_gen: 1,
            ducking: DuckSettings::default(),
            learning: None,
            next_id: 1,
            first_input,
            rate,
            notices: Vec::new(),
        }
    }

    pub(crate) fn active(&self) -> bool {
        !self.pads.is_empty()
    }

    pub(crate) fn pads(&self) -> &[SoundPad] {
        &self.pads
    }

    pub(crate) fn pad(&self, id: u32) -> Option<&SoundPad> {
        self.pads.iter().find(|p| p.id == id)
    }

    pub(crate) fn ducking(&self) -> DuckSettings {
        self.ducking
    }

    pub(crate) fn learning(&self) -> Option<u32> {
        self.learning
    }

    pub(crate) fn notices(&self) -> &[String] {
        &self.notices
    }

    pub(crate) fn state(&self) -> SoundboardState {
        SoundboardState { pads: self.pads.clone(), playing: self.playing.clone(), ducking: self.ducking }
    }

    /// Everything the soundboard holds, as journal records.
    pub(crate) fn commands(&self) -> Vec<confluence_api::Command> {
        let mut out: Vec<confluence_api::Command> =
            self.pads.iter().cloned().map(|pad| confluence_api::Command::PutSoundPad { pad: Box::new(pad) }).collect();
        out.push(confluence_api::Command::SetDucking { ducking: self.ducking });
        out
    }

    /// The audio side started a voice: only now does the pad show as playing.
    pub(crate) fn started(&mut self, pad: u32, _gen: u64) {
        if !self.playing.contains(&pad) {
            self.playing.push(pad);
            self.playing.sort_unstable();
        }
    }

    /// A voice ended. `remaining` is how many voices of the pad were left when
    /// it ended, counted by the audio side after the removal: the last one
    /// takes the pad out of "playing", and a finish that still has voices
    /// behind it cannot clear a newer start. Notices arrive in the order the
    /// audio side sent them, so a start after this one is applied after it.
    pub(crate) fn finished(&mut self, pad: u32, _gen: u64, remaining: u16) {
        if remaining == 0 {
            self.playing.retain(|p| *p != pad);
        } else if !self.playing.contains(&pad) {
            self.playing.push(pad);
            self.playing.sort_unstable();
        }
    }

    fn check(pad: &SoundPad) -> Result<(), EngineError> {
        if pad.name.chars().count() > MAX_SOUND_NAME {
            return Err(EngineError::SoundName);
        }
        if pad.category.chars().count() > MAX_SOUND_CATEGORY {
            return Err(EngineError::SoundCategory);
        }
        if pad.path.trim().is_empty() {
            return Err(EngineError::SoundPath);
        }
        if !(pad.gain_db.is_finite()
            && (-60.0..=24.0).contains(&pad.gain_db)
            && pad.pan.is_finite()
            && (-1.0..=1.0).contains(&pad.pan)
            && pad.send_db.is_finite()
            && (-60.0..=24.0).contains(&pad.send_db))
        {
            return Err(EngineError::SoundValue("gain, pan or send"));
        }
        if pad.fade_in_ms > MAX_FADE_MS || pad.fade_out_ms > MAX_FADE_MS {
            return Err(EngineError::SoundValue("fade"));
        }
        if !pad.speed.is_finite() || !(0.5..=2.0).contains(&pad.speed) {
            return Err(EngineError::SoundValue("speed"));
        }
        if pad.channel >= SOUNDBOARD_CHANNELS / 2 {
            return Err(EngineError::SoundChannel);
        }
        Ok(())
    }

    fn clean(mut pad: SoundPad) -> SoundPad {
        pad.name = pad.name.trim().chars().take(MAX_SOUND_NAME).collect();
        if pad.name.is_empty() {
            pad.name = Path::new(&pad.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Clip")
                .chars()
                .take(MAX_SOUND_NAME)
                .collect();
        }
        pad.category = pad.category.trim().chars().take(MAX_SOUND_CATEGORY).collect();
        pad.emoji = pad.emoji.trim().chars().take(8).collect();
        pad.shortcut =
            pad.shortcut.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(16).collect());
        pad.image = pad.image.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
        pad.pan = pad.pan.clamp(-1.0, 1.0);
        pad.speed = pad.speed.clamp(0.5, 2.0);
        pad
    }

    /// An id for a new pad: the next one, skipping ids still in use. The
    /// counter wraps at u32::MAX instead of overflowing.
    fn take_id(&mut self) -> u32 {
        let mut id = self.next_id.max(1);
        for _ in 0..=MAX_SOUND_PADS {
            if !self.pads.iter().any(|p| p.id == id) {
                self.next_id = id.wrapping_add(1).max(1);
                return id;
            }
            id = id.wrapping_add(1).max(1);
        }
        id
    }

    /// Stores a pad by id, sorted; returns the pad it replaced.
    fn store(&mut self, mut pad: SoundPad) -> Option<SoundPad> {
        if pad.id == 0 {
            pad.id = self.take_id();
        } else {
            self.next_id = self.next_id.max(pad.id.saturating_add(1));
        }
        match self.pads.binary_search_by_key(&pad.id, |p| p.id) {
            Ok(i) => Some(std::mem::replace(&mut self.pads[i], pad)),
            Err(i) => {
                self.pads.insert(i, pad);
                None
            }
        }
    }

    /// Keeps a pad whose clip could not be loaded: silent, with a notice, for
    /// when the file returns. A clip an earlier record loaded goes too, so a
    /// stale one does not hold its memory or play under the wrong pad.
    fn keep_silent(&mut self, mut pad: SoundPad, why: String, to_audio: &mut Sender<AudioMsg>) -> SoundPad {
        self.notices.retain(|n| !n.starts_with(&format!("{}:", pad.name)));
        self.notices.push(format!("{}: {why}", pad.name));
        pad.frames = 0;
        pad.peaks = Vec::new();
        let _ = to_audio.try_send(AudioMsg::RemoveSoundClip(pad.id));
        let _ = self.store(pad.clone());
        pad
    }

    /// Loads a pad: decodes its file (or uses the clip already decoded outside
    /// the state lock) and hands the PCM to the audio side.
    /// `strict`: a file that cannot be read is an error (a person asked); at
    /// replay it is a notice and the pad is kept, silent, for when it returns.
    pub(crate) fn put(
        &mut self,
        pad: SoundPad,
        decoded: Option<Result<DecodedClip, String>>,
        to_audio: &mut Sender<AudioMsg>,
        strict: bool,
    ) -> Result<SoundPad, EngineError> {
        if self.pads.len() >= MAX_SOUND_PADS && !self.pads.iter().any(|p| p.id == pad.id) {
            return Err(EngineError::TooManySoundPads);
        }
        let mut pad = Self::clean(pad);
        Self::check(&pad)?;
        // The id is fixed before the clip is built: the audio side finds a
        // clip by the pad id it plays.
        if pad.id == 0 {
            pad.id = self.take_id();
        }
        let clip = match decoded.unwrap_or_else(|| decode_clip(&pad.path, self.rate)) {
            Ok(c) => c,
            Err(why) if strict => return Err(EngineError::SoundFile(why)),
            Err(why) => return Ok(self.keep_silent(pad, why, to_audio)),
        };
        // The PCM budget spans every pad: a replacement gives back what it
        // held, and a clip that would go over is refused before it is kept.
        let held: u64 = self.pads.iter().filter(|p| p.id != pad.id).map(|p| p.frames * 8).sum();
        if held + clip.frames * 8 > MAX_PCM_BYTES {
            if strict {
                return Err(EngineError::SoundMemory);
            }
            return Ok(self.keep_silent(pad, "the soundboard's clip memory is full".into(), to_audio));
        }
        pad.frames = clip.frames;
        pad.peaks = clip.peaks;
        if pad.end_frame.is_none() || pad.end_frame.is_some_and(|e| e > clip.frames) {
            pad.end_frame = None;
        }
        pad.start_frame = pad.start_frame.min(clip.frames.saturating_sub(1));
        let entry = self.entry(&pad, clip.samples);
        // The audio side must take it before the pad says it is loaded: a
        // dropped message would leave a pad that looks loaded and is silent.
        to_audio.try_send(AudioMsg::SetSoundClip(Box::new(entry))).map_err(|_| EngineError::Busy)?;
        let _ = self.store(pad.clone());
        Ok(pad)
    }

    fn entry(&self, pad: &SoundPad, data: Box<[f32]>) -> SoundClipEntry {
        let frames = pad.frames;
        let start = pad.start_frame.min(frames.saturating_sub(1));
        let end = pad.end_frame.unwrap_or(frames).clamp(start + 1, frames.max(start + 1));
        SoundClipEntry {
            pad: pad.id,
            data,
            frames,
            start,
            end,
            gain_db: pad.gain_db,
            pan: pad.pan,
            fade_in: (pad.fade_in_ms as f64 * self.rate / 1000.0).round() as u32,
            fade_out: (pad.fade_out_ms as f64 * self.rate / 1000.0).round() as u32,
            mode: pad.mode,
            speed: pad.speed,
            pair: pad.channel,
            duck: pad.duck,
        }
    }

    /// Changes a loaded pad's settings without decoding again (unless its file
    /// changed: then it is a load, with `decoded` if it was done outside the
    /// state lock).
    pub(crate) fn edit(
        &mut self,
        pad: SoundPad,
        decoded: Option<Result<DecodedClip, String>>,
        to_audio: &mut Sender<AudioMsg>,
    ) -> Result<(), EngineError> {
        let pad = Self::clean(pad);
        Self::check(&pad)?;
        let Some(old) = self.pads.iter().find(|p| p.id == pad.id).cloned() else {
            return Err(EngineError::NoSoundPad(pad.id));
        };
        if pad.path != old.path {
            // A new file is a load, not an edit.
            self.put(pad, decoded, to_audio, true)?;
            return Ok(());
        }
        let mut pad = pad;
        pad.frames = old.frames;
        pad.peaks = old.peaks;
        let entry = self.entry(&pad, Box::default());
        if let Some(p) = self.pads.iter_mut().find(|p| p.id == pad.id) {
            *p = pad;
        }
        if to_audio.try_send(AudioMsg::UpdateSoundClip(Box::new(entry))).is_err() {
            return Err(EngineError::Busy);
        }
        Ok(())
    }

    pub(crate) fn remove(&mut self, id: u32, to_audio: &mut Sender<AudioMsg>) -> Result<(), EngineError> {
        let Some(i) = self.pads.iter().position(|p| p.id == id) else {
            return Err(EngineError::NoSoundPad(id));
        };
        self.pads.remove(i);
        self.playing.retain(|p| *p != id);
        if self.learning == Some(id) {
            self.learning = None;
        }
        let _ = to_audio.try_send(AudioMsg::RemoveSoundClip(id));
        Ok(())
    }

    pub(crate) fn play(&mut self, id: u32, to_audio: &mut Sender<AudioMsg>) -> Result<(), EngineError> {
        let Some(pad) = self.pad(id) else {
            return Err(EngineError::NoSoundPad(id));
        };
        if pad.frames == 0 {
            return Err(EngineError::SoundFile(format!("{}: the clip is not loaded", pad.name)));
        }
        let gen = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1);
        if to_audio.try_send(AudioMsg::PlaySoundClip { id, gen }).is_err() {
            return Err(EngineError::Busy);
        }
        // `playing` follows the audio side's start notice, not this request:
        // a queued or refused play is not playing.
        Ok(())
    }

    pub(crate) fn stop(&mut self, id: u32, to_audio: &mut Sender<AudioMsg>) -> Result<(), EngineError> {
        if self.pad(id).is_none() {
            return Err(EngineError::NoSoundPad(id));
        }
        let _ = to_audio.try_send(AudioMsg::StopSoundClip(id));
        // The pad stays "playing" until its voices' fade ends and the audio
        // side says so.
        Ok(())
    }

    pub(crate) fn stop_all(&mut self, to_audio: &mut Sender<AudioMsg>) {
        let _ = to_audio.try_send(AudioMsg::StopAllSounds);
    }

    pub(crate) fn set_ducking(
        &mut self,
        ducking: DuckSettings,
        to_audio: &mut Sender<AudioMsg>,
        limit: usize,
    ) -> Result<(), EngineError> {
        if !ducking.depth_db.is_finite()
            || !(-60.0..=0.0).contains(&ducking.depth_db)
            || !(1..=64).contains(&ducking.channels)
            || ducking.attack_ms > MAX_DUCK_MS
            || ducking.release_ms > MAX_DUCK_MS
            || ducking.first_input as usize + ducking.channels as usize > limit
        {
            return Err(EngineError::SoundDucking);
        }
        if to_audio.try_send(AudioMsg::SetDucking(DuckAudio::new(&ducking, limit, self.rate))).is_err() {
            return Err(EngineError::Busy);
        }
        self.ducking = ducking;
        Ok(())
    }

    pub(crate) fn learn(&mut self, id: u32) -> Result<(), EngineError> {
        if self.pad(id).is_none() {
            return Err(EngineError::NoSoundPad(id));
        }
        self.learning = Some(id);
        Ok(())
    }

    pub(crate) fn cancel_learn(&mut self) {
        self.learning = None;
    }

    /// A control change: a learned one binds to the pad being learned (as
    /// journal records), else a pad's trigger plays or stops it. `Some` means
    /// the soundboard took the control: the commands to journal (possibly
    /// none), and it goes no further (it does not move routes too).
    pub(crate) fn midi(
        &mut self,
        control: &MidiControl,
        value: u8,
        to_audio: &mut Sender<AudioMsg>,
    ) -> Option<Vec<Command>> {
        if let Some(id) = self.learning.take() {
            let mut out = Vec::new();
            // A control triggers one pad: every other pad lets it go.
            for pad in self.pads.iter_mut().filter(|p| p.id != id) {
                if pad.midi.as_ref() == Some(control) {
                    pad.midi = None;
                    out.push(Command::PutSoundPad { pad: Box::new(pad.clone()) });
                }
            }
            if let Some(pad) = self.pads.iter_mut().find(|p| p.id == id) {
                pad.midi = Some(control.clone());
                out.push(Command::PutSoundPad { pad: Box::new(pad.clone()) });
            }
            return Some(out);
        }
        let id = self.pads.iter().find(|p| p.midi.as_ref() == Some(control)).map(|p| p.id)?;
        if value > 0 {
            let _ = self.play(id, to_audio);
        } else {
            let _ = self.stop(id, to_audio);
        }
        Some(Vec::new())
    }

    /// The bus at `column` is gone: pads sending to it forget it (their route
    /// goes with the bus, so a compacted journal cannot recreate it).
    pub(crate) fn clear_send(&mut self, column: u32) -> usize {
        let mut n = 0;
        for pad in &mut self.pads {
            if pad.send_bus == Some(column) {
                pad.send_bus = None;
                n += 1;
            }
        }
        n
    }

    /// Where the soundboard's channels start.
    pub(crate) fn first_input(&self) -> u32 {
        self.first_input
    }

    /// Where a pad's sound leaves: a stereo pair of the soundboard's inputs.
    pub(crate) fn pad_input(&self, pad: &SoundPad) -> u32 {
        self.first_input + pad.channel.min(SOUNDBOARD_CHANNELS / 2 - 1) * 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{Command, MidiControl, Response};
    use confluence_core::mailbox;
    use std::path::PathBuf;

    /// A minimal 16-bit PCM WAV file.
    fn write_wav(path: &Path, rate: u32, channels: u16, samples: &[i16]) {
        let data = (samples.len() * 2) as u32;
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        b.extend_from_slice(&(channels * 2).to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    fn ramp_wav(dir: &Path, rate: u32, frames: usize) -> PathBuf {
        let path = dir.join(format!("ramp-{rate}.wav"));
        let samples: Vec<i16> = (0..frames).map(|i| ((i as f32 / frames as f32) * 20_000.0) as i16).collect();
        write_wav(&path, rate, 1, &samples);
        path
    }

    #[test]
    fn a_wav_is_decoded_to_stereo_at_the_engine_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 8_000, 800);
        let clip = decode_clip(path.to_str().unwrap(), 48_000.0).unwrap();
        assert_eq!(clip.frames, 4_800, "0.1 s at 8 kHz becomes 0.1 s at 48 kHz");
        assert_eq!(clip.samples.len(), 4_800 * 2);
        assert_eq!(clip.samples[0], clip.samples[1], "mono is centred");
        assert!(clip.samples[clip.samples.len() - 2] > 0.5, "the ramp ends high");
        assert_eq!(clip.peaks.len(), PEAKS);
        assert!(clip.peaks[0] < clip.peaks[PEAKS - 1], "the waveform follows the ramp");
        // At the same rate nothing is resampled.
        let same = decode_clip(path.to_str().unwrap(), 8_000.0).unwrap();
        assert_eq!(same.frames, 800);
    }

    #[test]
    fn a_zero_hz_wav_is_refused_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zero.wav");
        write_wav(&path, 0, 1, &[1, 2, 3, 4]);
        let err = decode_clip(path.to_str().unwrap(), 48_000.0).unwrap_err();
        assert!(err.contains("sample rate"), "{err}");
    }

    /// The cap is on what is kept (engine-rate stereo frames), not on the
    /// source samples: 1.2 M frames at 1 kHz become more than twenty minutes
    /// at 48 kHz, and the refusal comes before the resampling allocates them.
    #[test]
    fn a_low_rate_clip_is_capped_at_the_engine_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 1_000, 1_200_001);
        let err = decode_clip(path.to_str().unwrap(), 48_000.0).unwrap_err();
        assert!(err.contains("longer than"), "{err}");
    }

    #[test]
    fn a_clip_path_is_confined_to_a_plain_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 8);
        assert!(checked_path(path.to_str().unwrap()).is_ok());
        assert!(checked_path("clip.wav").is_err(), "relative");
        assert!(checked_path(dir.path().to_str().unwrap()).is_err(), "a directory");
        assert!(checked_path("C:/CON").is_err(), "a device name");
        assert!(checked_path("").is_err());
    }

    #[test]
    fn a_stereo_clip_keeps_its_two_channels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let mut samples = Vec::new();
        for i in 0..100 {
            samples.push(10_000i16 + i);
            samples.push(-10_000i16 - i);
        }
        write_wav(&path, 48_000, 2, &samples);
        let clip = decode_clip(path.to_str().unwrap(), 48_000.0).unwrap();
        assert_eq!(clip.frames, 100);
        assert!(clip.samples[0] > 0.0 && clip.samples[1] < 0.0, "left and right differ");
    }

    #[test]
    fn unreadable_files_are_refused_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.wav");
        assert!(decode_clip(missing.to_str().unwrap(), 48_000.0).unwrap_err().contains("nope.wav"));
        let wma = dir.path().join("clip.wma");
        std::fs::write(&wma, b"not really").unwrap();
        assert!(decode_clip(wma.to_str().unwrap(), 48_000.0).unwrap_err().contains("WMA"));
    }

    fn clip(pad: u32, mode: PlayMode, frames: u64, ramp: bool) -> Box<SoundClipEntry> {
        let data: Vec<f32> = (0..frames * 2).map(|i| if ramp { (i / 2) as f32 / frames as f32 } else { 0.5 }).collect();
        Box::new(SoundClipEntry {
            pad,
            data: data.into_boxed_slice(),
            frames,
            start: 0,
            end: frames,
            gain_db: 0.0,
            pan: 0.0,
            fade_in: 0,
            fade_out: 0,
            mode,
            speed: 1.0,
            pair: 0,
            duck: false,
        })
    }

    /// The finish notices received so far, as (pad, generation, remaining);
    /// start notices are passed over.
    fn finishes(rx: &mut mailbox::Receiver<Returned>) -> Vec<(u32, u64, u16)> {
        let mut out = Vec::new();
        while let Some(r) = rx.try_recv() {
            if let Returned::SoundFinished { pad, gen, remaining } = r {
                out.push((pad, gen, remaining));
            }
        }
        out
    }

    #[test]
    fn one_shot_plays_once_and_reports_its_end() {
        let (mut tx, mut rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        assert!(sb.set_clip(clip(1, PlayMode::OneShot, 100, false)).is_none());
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().any(|s| s.abs() > 0.1), "it sounds");
        sb.process(&mut buf, &mut tx);
        assert_eq!(finishes(&mut rx), [(1, 1, 0)]);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().all(|s| *s == 0.0), "it is over");
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().any(|s| s.abs() > 0.1), "and can play again");
    }

    #[test]
    fn play_stop_stops_and_restart_starts_over() {
        let (mut tx, _rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::PlayStop, 100_000, false));
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0)[0] > 0.1);
        sb.play(1, 1, &mut tx); // stop
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().all(|s| *s == 0.0), "stopped");

        sb.set_clip(clip(2, PlayMode::Restart, 512, true));
        sb.play(2, 2, &mut tx);
        for _ in 0..4 {
            sb.process(&mut buf, &mut tx);
        }
        let late = buf.channel(0)[0];
        assert!(late > 0.1);
        sb.play(2, 2, &mut tx);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0)[0] < late, "restart went back to the start: {} then {}", late, buf.channel(0)[0]);
    }

    #[test]
    fn overlap_stacks_voices_and_loop_repeats() {
        let (mut tx, _rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::Overlap, 100_000, false));
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        let one = buf.channel(0)[0];
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        let two = buf.channel(0)[0];
        assert!(two > one * 1.7, "two copies: {one} then {two}");
        sb.stop_all();
        sb.process(&mut buf, &mut tx);

        sb.set_clip(clip(2, PlayMode::Loop, 100, false));
        sb.play(2, 2, &mut tx);
        for _ in 0..4 {
            sb.process(&mut buf, &mut tx);
        }
        assert!(buf.channel(0).iter().any(|s| s.abs() > 0.1), "still playing after its end");
        sb.play(2, 2, &mut tx); // stop
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn queue_plays_the_next_clip_when_one_ends() {
        let (mut tx, mut rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::Queue, 64, false));
        sb.set_clip(clip(2, PlayMode::Queue, 64, false));
        sb.play(1, 1, &mut tx);
        sb.play(2, 2, &mut tx); // waits behind 1
        sb.process(&mut buf, &mut tx); // 1 plays its 64 frames
        sb.process(&mut buf, &mut tx); // 1 ends, 2 starts
        assert_eq!(finishes(&mut rx), [(1, 1, 0)]);
        sb.process(&mut buf, &mut tx);
        assert!(buf.channel(0).iter().any(|s| s.abs() > 0.1), "2 took over");
        sb.process(&mut buf, &mut tx);
        assert_eq!(finishes(&mut rx), [(2, 2, 0)]);
    }

    #[test]
    fn a_clip_mixes_into_its_target_pair_only() {
        let (mut tx, _rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        let mut c = clip(1, PlayMode::OneShot, 100_000, false);
        c.pair = 3;
        sb.set_clip(c);
        sb.play(1, 1, &mut tx);
        sb.process(&mut buf, &mut tx);
        for ch in 0..CHANNELS {
            let loud = buf.channel(ch).iter().any(|s| s.abs() > 0.1);
            assert_eq!(loud, ch == 6 || ch == 7, "channel {ch}");
        }
    }

    #[test]
    fn ducking_turns_the_input_down_while_a_ducking_clip_plays() {
        let (mut tx, _rx) = mailbox::channel::<Returned>(16);
        // The ducked input is a device channel, before the soundboard's.
        let mut buf = PlanarBuffer::new(CHANNELS * 2, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(CHANNELS, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        let duck =
            DuckSettings { enabled: true, first_input: 0, channels: 1, depth_db: -40.0, attack_ms: 1, release_ms: 1 };
        sb.set_duck(DuckAudio::new(&duck, 8, 48_000.0));
        let mut c = clip(1, PlayMode::Loop, 100, false);
        c.duck = true;
        sb.set_clip(c);
        sb.play(1, 1, &mut tx);
        for _ in 0..100 {
            buf.channel_mut(0).fill(1.0);
            sb.process(&mut buf, &mut tx);
        }
        let ducked = buf.channel(0)[0];
        assert!(ducked < 0.2, "ducked to {ducked}");
        sb.stop(1);
        for _ in 0..200 {
            buf.channel_mut(0).fill(1.0);
            sb.process(&mut buf, &mut tx);
        }
        assert!(buf.channel(0)[0] > 0.9, "and back: {}", buf.channel(0)[0]);
    }

    #[test]
    fn a_removed_clip_comes_back_to_the_control_side() {
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::OneShot, 10, false));
        let back = sb.remove_clip(1).unwrap();
        assert_eq!(back.pad, 1);
        assert!(sb.remove_clip(1).is_none());
    }

    #[test]
    fn midi_learn_binds_a_pad_and_then_triggers_it() {
        let (mut to_audio, mut inbox) = mailbox::channel::<AudioMsg>(16);
        let mut s = Soundboard::new(48_000.0, 0);
        let mut pad = SoundPad::new("Horn", "horn.wav");
        pad.id = 7;
        pad.frames = 100;
        let _ = s.store(pad);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 36 };
        s.learn(7).unwrap();
        let cmds = s.midi(&control, 127, &mut to_audio).unwrap();
        assert!(matches!(cmds[0], Command::PutSoundPad { .. }));
        assert_eq!(s.pad(7).unwrap().midi, Some(control.clone()));
        // The pad's control is not a fader: it is taken, with nothing to journal.
        assert!(s.midi(&control, 127, &mut to_audio).unwrap().is_empty());
        assert!(matches!(inbox.try_recv(), Some(AudioMsg::PlaySoundClip { id: 7, .. })));
        s.midi(&control, 0, &mut to_audio);
        assert!(matches!(inbox.try_recv(), Some(AudioMsg::StopSoundClip(7))));
    }

    #[test]
    fn learning_a_control_takes_it_from_every_other_pad() {
        let (mut to_audio, _inbox) = mailbox::channel::<AudioMsg>(16);
        let mut s = Soundboard::new(48_000.0, 0);
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 36 };
        let mut first = SoundPad::new("First", "a.wav");
        first.id = 1;
        first.midi = Some(control.clone());
        let mut second = SoundPad::new("Second", "b.wav");
        second.id = 2;
        let _ = s.store(first);
        let _ = s.store(second);
        s.learn(2).unwrap();
        let cmds = s.midi(&control, 127, &mut to_audio).unwrap();
        assert_eq!(cmds.len(), 2, "one pad lets it go, one takes it");
        assert_eq!(s.pad(1).unwrap().midi, None);
        assert_eq!(s.pad(2).unwrap().midi, Some(control));
    }

    #[test]
    fn a_pad_replays_from_the_journal_and_comes_back_in_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 400);
        let mut cfg = crate::EngineConfig::new(48_000.0, 64);
        cfg.max_inputs = 16;
        cfg.max_outputs = 16;
        let (mut engine, _audio) = crate::Engine::new(cfg);
        let pad = SoundPad::new("Horn", path.to_str().unwrap());
        assert_eq!(engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) }), Response::Ok);
        assert_eq!(engine.soundboard_pads().len(), 1);
        let saved = engine.soundboard_pads()[0].clone();
        assert_eq!(saved.frames, 400);
        assert!(!saved.peaks.is_empty());
        assert!(engine.slots().iter().any(|s| s.name == "Soundboard"), "shown in the matrix");
        assert_eq!(engine.soundboard_state().pads, vec![saved.clone()]);

        // A new engine replays what the journal holds.
        let commands = engine.soundboard_commands();
        let (mut again, _audio) = crate::Engine::new(confluence_engine_cfg());
        for c in commands {
            assert_eq!(again.handle(&c), Response::Ok, "{c:?}");
        }
        assert_eq!(again.soundboard_pads(), &[saved]);
    }

    fn confluence_engine_cfg() -> crate::EngineConfig {
        let mut cfg = crate::EngineConfig::new(48_000.0, 64);
        cfg.max_inputs = 16;
        cfg.max_outputs = 16;
        cfg
    }

    #[test]
    fn a_clip_decoded_outside_the_lock_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 400);
        let (mut engine, _audio) = crate::Engine::new(confluence_engine_cfg());
        let pad = SoundPad::new("Horn", path.to_str().unwrap());
        let decoded = decode_clip(&pad.path, 48_000.0);
        let cmd = Command::LoadSoundClip { pad: Box::new(pad) };
        assert_eq!(engine.handle_decoded(&cmd, Some(decoded)), Response::Ok);
        assert_eq!(engine.soundboard_pads()[0].frames, 400);
    }

    #[test]
    fn an_id_at_the_top_of_the_range_does_not_overflow() {
        let mut s = Soundboard::new(48_000.0, 0);
        let mut top = SoundPad::new("Top", "x.wav");
        top.id = u32::MAX;
        let _ = s.store(top);
        let _ = s.store(SoundPad::new("Next", "y.wav"));
        assert_eq!(s.pads.len(), 2);
        assert_eq!(s.pads.iter().filter(|p| p.id == u32::MAX).count(), 1);
        assert_eq!(s.pads[0].id, 1, "the next id wraps to a free one");
    }

    #[test]
    fn a_missing_clip_replays_as_a_silent_kept_pad() {
        let (mut engine, _audio) = crate::Engine::new(confluence_engine_cfg());
        let pad = SoundPad::new("Gone", "Z:/nowhere/gone.wav");
        assert_eq!(engine.handle(&Command::PutSoundPad { pad: Box::new(pad) }), Response::Ok, "replay keeps going");
        assert_eq!(engine.soundboard_pads().len(), 1);
        assert_eq!(engine.soundboard_pads()[0].frames, 0);
        assert!(engine.soundboard_notices()[0].contains("Gone"));
        // A person loading it is told.
        let err =
            engine.handle(&Command::LoadSoundClip { pad: Box::new(SoundPad::new("Gone", "Z:/nowhere/gone.wav")) });
        assert!(matches!(err, Response::Error(_)), "{err:?}");
    }

    #[test]
    fn a_pad_plays_into_its_channel_and_reaches_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 4_800);
        let (mut engine, mut audio) = crate::Engine::new(confluence_engine_cfg());
        let mut pad = SoundPad::new("Horn", path.to_str().unwrap());
        pad.channel = 1;
        assert_eq!(engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) }), Response::Ok);
        let id = engine.soundboard_pads()[0].id;
        // The soundboard's pair 1 is input (max_inputs + 2).
        let input = engine.soundboard_pads()[0].channel * 2 + 16;
        assert_eq!(
            engine.handle(&Command::SetPoint { input, output: 0, gain_db: 0.0, mute: false, invert: false }),
            Response::Ok
        );
        engine.tick();
        assert_eq!(engine.handle(&Command::PlaySoundClip { id }), Response::Ok);
        assert!(!engine.soundboard_state().playing.contains(&id), "not playing until the audio side starts it");
        let mut heard = 0.0f32;
        for _ in 0..4 {
            audio.process_block(0.0);
            heard = heard.max(audio.outputs().channel(0).iter().fold(0.0, |a, s| a.max(s.abs())));
        }
        engine.tick();
        assert!(engine.soundboard_state().playing.contains(&id), "the audio side took it");
        assert!(heard > 0.01, "the clip reached the output: {heard}");
    }

    /// Storing a clip takes an already allocated entry into reserved room:
    /// nothing is allocated or freed on the audio thread.
    #[test]
    fn setting_a_clip_does_not_allocate() {
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        let c = clip(1, PlayMode::OneShot, 32, false);
        assert_no_alloc::assert_no_alloc(|| {
            sb.set_clip(c);
        });
    }

    #[test]
    fn speed_shortens_the_clip() {
        let (mut tx, mut rx) = mailbox::channel::<Returned>(8);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        let mut c = clip(1, PlayMode::OneShot, 1000, false);
        c.speed = 2.0;
        sb.set_clip(c);
        sb.play(1, 1, &mut tx);
        for n in 0..8 {
            sb.process(&mut buf, &mut tx);
            if n < 7 {
                assert!(finishes(&mut rx).is_empty(), "500 frames at speed 2 need eight blocks of 64");
            }
        }
        assert_eq!(finishes(&mut rx), [(1, 1, 0)]);
    }

    #[test]
    fn a_pads_send_becomes_a_route_to_its_bus_and_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 400);
        let (mut engine, _audio) = crate::Engine::new(confluence_engine_cfg());
        let bus = engine
            .add_bus(&crate::BusSpec { name: "Verb".into(), channels: 2, first_input: None, first_output: None })
            .unwrap();
        let send = engine.slots().into_iter().find(|s| s.id == bus).unwrap().first_output;
        let mut pad = SoundPad::new("Horn", path.to_str().unwrap());
        pad.send_bus = Some(send);
        pad.send_db = -6.0;
        assert_eq!(engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) }), Response::Ok);
        let at = engine.soundboard_pads()[0].channel * 2 + 16;
        let points = |e: &mut crate::Engine| match e.handle(&Command::ListPoints) {
            Response::Points(p) => p,
            other => panic!("{other:?}"),
        };
        let p = points(&mut engine).into_iter().find(|p| p.input == at && p.output == send).unwrap();
        assert_eq!(p.gain_db, -6.0);
        // Moving the send moves the route; removing the pad removes it.
        let mut moved = engine.soundboard_pads()[0].clone();
        moved.send_bus = None;
        assert_eq!(engine.handle(&Command::EditSoundPad { pad: Box::new(moved) }), Response::Ok);
        assert!(points(&mut engine).iter().all(|p| p.output != send));
        let id = engine.soundboard_pads()[0].id;
        assert_eq!(engine.handle(&Command::RemoveSoundClip { id }), Response::Ok);
        assert!(engine.soundboard_pads().is_empty());
    }

    #[test]
    fn a_send_to_something_that_is_not_a_bus_makes_no_route() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 400);
        let (mut engine, _audio) = crate::Engine::new(confluence_engine_cfg());
        let mut pad = SoundPad::new("Horn", path.to_str().unwrap());
        pad.send_bus = Some(9_999);
        assert_eq!(engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) }), Response::Ok);
        let Response::Points(points) = engine.handle(&Command::ListPoints) else { panic!() };
        assert!(points.iter().all(|p| p.output != 9_999), "no phantom route");
    }

    #[test]
    fn removing_a_bus_clears_the_pads_sending_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 400);
        let (mut engine, _audio) = crate::Engine::new(confluence_engine_cfg());
        let bus = engine
            .add_bus(&crate::BusSpec { name: "Verb".into(), channels: 2, first_input: None, first_output: None })
            .unwrap();
        let send = engine.slots().into_iter().find(|s| s.id == bus).unwrap().first_output;
        let mut pad = SoundPad::new("Horn", path.to_str().unwrap());
        pad.send_bus = Some(send);
        assert_eq!(engine.handle(&Command::LoadSoundClip { pad: Box::new(pad) }), Response::Ok);
        assert_eq!(engine.handle(&Command::RemoveSlot { id: bus }), Response::Ok);
        assert_eq!(engine.soundboard_pads()[0].send_bus, None, "the pad no longer names the gone bus");
        let Response::Points(points) = engine.handle(&Command::ListPoints) else { panic!() };
        assert!(points.iter().all(|p| p.output != send));
    }

    #[test]
    fn the_duck_envelope_follows_its_attack_time() {
        let rate = 48_000.0;
        let duck = DuckSettings {
            enabled: true,
            first_input: 0,
            channels: 1,
            depth_db: -60.0,
            attack_ms: 50,
            release_ms: 300,
        };
        let mut d = DuckAudio::new(&duck, 8, rate);
        let mut buf = PlanarBuffer::new(1, 64);
        buf.set_frames(64);
        // Fifty milliseconds is the time constant: 63 % of the way down, not
        // all of it (the old rate-free formula was a hundred times too fast).
        for _ in 0..(rate as usize * 50 / 1000 / 64) {
            d.apply(&mut buf, true);
        }
        let reached = d.gain;
        assert!((reached - 0.37).abs() < 0.02, "after 50 ms: {reached}");
    }

    #[test]
    fn a_finish_with_voices_left_does_not_clear_a_newer_start() {
        let mut s = Soundboard::new(48_000.0, 0);
        s.started(1, 5);
        s.started(1, 6);
        assert!(s.playing.contains(&1));
        // The older voice ends first; the audio side counts the newer one.
        s.finished(1, 5, 1);
        assert!(s.playing.contains(&1), "a voice still sounds");
        s.finished(1, 6, 0);
        assert!(!s.playing.contains(&1));
        // A start after the last finish shows again.
        s.started(1, 7);
        assert!(s.playing.contains(&1));
    }

    #[test]
    fn a_restart_with_no_room_reports_the_pad_stopped() {
        let (mut tx, mut rx) = mailbox::channel::<Returned>(256);
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::Restart, 1_000, false));
        sb.set_clip(clip(2, PlayMode::Overlap, 1_000, false));
        for _ in 0..MAX_VOICES {
            sb.play(2, 1, &mut tx);
        }
        sb.play(1, 9, &mut tx);
        let ended = finishes(&mut rx);
        assert!(ended.contains(&(1, 9, 0)), "a restart that could not start says it ended: {ended:?}");
    }

    #[test]
    fn a_full_return_mailbox_drops_a_notice_without_allocating() {
        let (mut tx, _rx) = mailbox::channel::<Returned>(1);
        assert!(tx.try_send(Returned::SoundStarted { pad: 99, gen: 1 }).is_ok());
        let mut buf = PlanarBuffer::new(CHANNELS, 64);
        buf.set_frames(64);
        let mut sb = SoundboardAudio::new(0, CHANNELS, &DuckSettings::default(), 8, 48_000.0);
        sb.set_clip(clip(1, PlayMode::OneShot, 8, false));
        sb.play(1, 1, &mut tx);
        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..3 {
                sb.process(&mut buf, &mut tx);
            }
        });
        assert!(sb.voices.is_empty(), "the voice still ran to its end");
    }

    #[test]
    fn the_pcm_budget_spans_the_pads() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 8);
        let mut s = Soundboard::new(48_000.0, 0);
        // A pad that already holds the whole budget (stored directly: a real
        // one that big is not needed to check the sum).
        let mut big = SoundPad::new("Big", "x.wav");
        big.id = 1;
        big.frames = MAX_PCM_BYTES / 8;
        let _ = s.store(big);
        let (mut tx, _rx) = mailbox::channel::<AudioMsg>(8);
        let err = s.put(SoundPad::new("New", path.to_str().unwrap()), None, &mut tx, true).unwrap_err();
        assert!(matches!(err, EngineError::SoundMemory), "{err:?}");
    }

    /// A journal of one load and hundreds of edits replays (collapsed) and
    /// every pad still has its clip on the audio side: a drain after replay
    /// takes every message, so none is dropped.
    #[test]
    fn hundreds_of_edits_replay_and_every_pad_still_plays() {
        let dir = tempfile::tempdir().unwrap();
        let path = ramp_wav(dir.path(), 48_000, 4_800);
        let mut records = Vec::new();
        for id in 1..=8u32 {
            let mut pad = SoundPad::new(format!("Pad {id}"), path.to_str().unwrap());
            pad.id = id;
            records.push(Command::PutSoundPad { pad: Box::new(pad.clone()) });
            for i in 0..100 {
                pad.gain_db = (i % 20) as f32 - 10.0;
                records.push(Command::PutSoundPad { pad: Box::new(pad.clone()) });
            }
        }
        let (mut engine, mut audio) = crate::Engine::new(confluence_engine_cfg());
        let route = Command::SetPoint { input: 16, output: 0, gain_db: 0.0, mute: false, invert: false };
        assert_eq!(engine.handle(&route), Response::Ok);
        engine.tick();
        for c in crate::journal::collapse_soundboard(records) {
            engine.handle(&c);
        }
        audio.drain_messages();
        for pad in engine.soundboard_pads().to_vec() {
            assert_eq!(engine.handle(&Command::PlaySoundClip { id: pad.id }), Response::Ok);
            let mut heard = 0.0f32;
            for _ in 0..2 {
                audio.process_block(0.0);
                heard = heard.max(audio.outputs().channel(0).iter().fold(0.0, |a, s| a.max(s.abs())));
            }
            assert!(heard > 0.01, "pad {} still plays: {heard}", pad.id);
            assert_eq!(engine.handle(&Command::StopSoundClip { id: pad.id }), Response::Ok);
            audio.process_block(0.0);
        }
    }
}
