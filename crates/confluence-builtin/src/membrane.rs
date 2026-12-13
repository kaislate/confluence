//! MEMBRANE: a morphing feedback-delay-network reverb.
//!
//! Eight delay lines feed back through an 8×8 orthogonal matrix. `Morph`
//! blends both the line lengths and the matrix between four room archetypes
//! (tight room, hall, cathedral, plate); a blend of orthogonal matrices is
//! itself a contraction, so morphing can never make the loop grow. `Material`
//! (steel, glass, felt) sets how fast the loop's lowpass eats the highs, which
//! is what makes one room ring bright and another die away dark. `Freeze` pins
//! the decay and stops new input; `Bloom` re-injects the tail as a slow swell.
//! Everything is preallocated, every feedback value is clamped, and every
//! state is denormal-guarded.

use std::f32::consts::TAU;
use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, read_frac};
use crate::EffectInfo;

pub(crate) const NAME: &str = "membrane-reverb";
const DISPLAY: &str = "Membrane Reverb";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A feedback-delay-network reverb morphing between room archetypes, with material-shaped decay, freeze and bloom";

// Parameter ids, in the order PARAMS lists them.
const P_MORPH: u32 = 0;
const P_MATERIAL: u32 = 1;
const P_DECAY: u32 = 2;
const P_DAMPING: u32 = 3;
const P_FREEZE: u32 = 4;
const P_BLOOM: u32 = 5;
const P_WIDTH: u32 = 6;
const P_MIX: u32 = 7;
const P_OUTPUT: u32 = 8;

const MATERIAL_NAMES: &[&str] = &["Steel", "Glass", "Felt"];

pub(crate) const PARAMS: &[ParamSpec] = &[
    // Where between tight room (0), hall (33), cathedral (66) and plate (100).
    ParamSpec::new(P_MORPH, "Morph", 0.0, 100.0, 33.0).unit("%"),
    // What the walls are made of: how fast the highs die.
    ParamSpec::stepped(P_MATERIAL, "Material", 0.0, (MATERIAL_NAMES.len() - 1) as f64, 1.0).labels(MATERIAL_NAMES),
    // Overall tail length.
    ParamSpec::new(P_DECAY, "Decay", 0.0, 100.0, 50.0).unit("%"),
    // Extra high-frequency loss in the loop.
    ParamSpec::new(P_DAMPING, "Damping", 0.0, 100.0, 40.0).unit("%"),
    // Holds the tail and stops listening.
    ParamSpec::stepped(P_FREEZE, "Freeze", 0.0, 1.0, 0.0).labels(&["Off", "On"]),
    // Re-injects the tail as a swelling impulse.
    ParamSpec::new(P_BLOOM, "Bloom", 0.0, 100.0, 0.0).unit("%"),
    // Stereo width of the tail.
    ParamSpec::new(P_WIDTH, "Width", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 30.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

const LINES: usize = 8;
type Matrix = [[f32; LINES]; LINES];

/// A blend of orthogonal matrices is a contraction: its norm is at most one.
/// The four archetypes are the same Hadamard matrix under different signs and
/// line orders, so each is orthogonal on its own.
const SIGN_PATTERNS: [[f32; LINES]; 4] = [
    [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
    [-1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
    [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0],
    [-1.0, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0],
];
const PERMUTATIONS: [[usize; LINES]; 4] =
    [[0, 1, 2, 3, 4, 5, 6, 7], [2, 0, 6, 4, 7, 1, 5, 3], [5, 3, 0, 6, 1, 7, 2, 4], [7, 2, 5, 0, 3, 6, 1, 4]];

/// Line lengths per archetype, in milliseconds (prime-ish, mutually sparse).
const ROOM_MS: [f32; LINES] = [13.7, 17.3, 19.9, 23.1, 26.3, 29.7, 33.1, 37.3];
const HALL_MS: [f32; LINES] = [31.1, 37.3, 41.9, 47.9, 53.3, 59.9, 67.1, 71.9];
const CATHEDRAL_MS: [f32; LINES] = [67.1, 79.7, 89.3, 101.3, 113.9, 127.7, 139.9, 151.1];
const PLATE_MS: [f32; LINES] = [23.9, 29.3, 34.7, 39.1, 43.3, 47.9, 53.9, 59.3];
const ARCHETYPE_MS: [&[f32; LINES]; 4] = [&ROOM_MS, &HALL_MS, &CATHEDRAL_MS, &PLATE_MS];

/// Input and output sign patterns: they excite and read every mode.
const INJECT: [f32; LINES] = [1.0, -1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0];
const OUT_L: [f32; LINES] = [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0, -1.0];
const OUT_R: [f32; LINES] = [1.0, 1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0];
const SCALE: f32 = 0.353_553_39; // 1/sqrt(8)
/// The most a line may hold: a hard guard on top of the contraction.
const LIMIT: f32 = 16.0;

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const MEMBRANE: EffectInfo = EffectInfo {
    name: NAME,
    display: DISPLAY,
    vendor: VENDOR,
    description: DESCRIPTION,
    params: PARAMS,
    latency,
    make,
};

fn make(rate: f64, block: usize, channels: usize) -> (Instance, Box<dyn Processor>) {
    let values = Arc::new(ParamValues::new(PARAMS));
    let effect = MembraneReverb::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

fn hadamard() -> Matrix {
    let mut h = [[0.0f32; LINES]; LINES];
    let scale = 1.0 / (LINES as f32).sqrt();
    for (i, row) in h.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = if (i & j).count_ones() % 2 == 0 { scale } else { -scale };
        }
    }
    h
}

/// The Hadamard matrix with row `i` taken from `perm[i]` and flipped by
/// `signs[i]`: still orthogonal.
fn compose(h: &Matrix, signs: [f32; LINES], perm: [usize; LINES]) -> Matrix {
    let mut m = [[0.0f32; LINES]; LINES];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = signs[i] * h[perm[i]][j];
        }
    }
    m
}

/// The effect itself.
pub struct MembraneReverb {
    rate: f32,
    stereo: bool,
    values: Arc<ParamValues>,
    lines: [DelayLine; LINES],
    /// Current line delays, in samples (morphed every block).
    delays: [f32; LINES],
    /// Per-line lowpass state (the material's frequency-dependent decay).
    lp: [f32; LINES],
    /// Per-line DC blocker, so a frozen tail cannot sit on a DC offset.
    dc_x: [f32; LINES],
    dc_y: [f32; LINES],
    matrix: Matrix,
    archetypes: [Matrix; 4],
    /// Smoothed loop values, derived once per block.
    damp: f32,
    loop_gain: f32,
    input_gain: f32,
    bloom: f32,
    bloom_phase: f32,
    width: f32,
    smooth: Smooth,
    block: usize,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

impl MembraneReverb {
    fn new(rate: f32, block: usize, channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let cap = (151.1 * 0.001 * rate) as usize + block + 8;
        let mut lines = std::array::from_fn(|_| DelayLine::new(cap));
        for line in &mut lines {
            // Full lines make every fractional read well defined from the start.
            for _ in 0..cap {
                line.push(0.0);
            }
        }
        let h = hadamard();
        let archetypes: [Matrix; 4] = std::array::from_fn(|a| compose(&h, SIGN_PATTERNS[a], PERMUTATIONS[a]));
        MembraneReverb {
            rate,
            stereo: channels > 1,
            values,
            lines,
            delays: [0.0; LINES],
            lp: [0.0; LINES],
            dc_x: [0.0; LINES],
            dc_y: [0.0; LINES],
            matrix: [[0.0; LINES]; LINES],
            archetypes,
            damp: 0.5,
            loop_gain: 0.8,
            input_gain: 1.0,
            bloom: 0.0,
            bloom_phase: 0.0,
            width: 1.0,
            smooth: Smooth::new(rate),
            block,
            in_l: vec![0.0; block],
            in_r: vec![0.0; block],
            out_l: vec![0.0; block],
            out_r: vec![0.0; block],
        }
    }

    /// Re-derives the matrix, delays and loop values from the parameters.
    fn update(&mut self, frames: usize) {
        self.smooth.target(&self.values);
        self.smooth.advance(frames);

        let morph = (self.smooth.morph.value().clamp(0.0, 100.0) / 100.0) * 3.0;
        let lower = morph.floor().min(3.0) as usize;
        let frac = morph - lower as f32;
        let mut weights = [0.0f32; 4];
        weights[lower] += 1.0 - frac;
        weights[(lower + 1).min(3)] += frac;

        for (a, row) in self.matrix.iter_mut().enumerate() {
            for (b, cell) in row.iter_mut().enumerate() {
                *cell = (0..4).map(|k| weights[k] * self.archetypes[k][a][b]).sum();
            }
        }
        for (i, delay) in self.delays.iter_mut().enumerate() {
            let ms: f32 = (0..4).map(|k| weights[k] * ARCHETYPE_MS[k][i]).sum();
            *delay = ms * 0.001 * self.rate;
        }

        let material = (self.values.get(P_MATERIAL).round().max(0.0) as usize).min(MATERIAL_NAMES.len() - 1);
        let base = [0.85, 0.6, 0.3][material];
        let damping = self.smooth.damping.value() / 100.0;
        self.damp = (base * (1.0 - damping * 0.85)).clamp(0.02, 0.98);

        let decay = self.smooth.decay.value() / 100.0;
        let freeze = self.values.get(P_FREEZE) >= 0.5;
        self.loop_gain = if freeze { 0.999_95 } else { 0.55 + 0.4495 * decay.sqrt() };
        self.input_gain = if freeze { 0.0 } else { 1.0 };
        self.bloom = self.smooth.bloom.value() / 100.0;
        self.width = self.smooth.width.value() / 100.0;
    }
}

impl Processor for MembraneReverb {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.in_l[..frames].copy_from_slice(&io.send(0)[..frames]);
        if channels > 1 {
            self.in_r[..frames].copy_from_slice(&io.send(1)[..frames]);
        } else {
            self.in_r[..frames].copy_from_slice(&self.in_l[..frames]);
        }
        self.update(frames);
        for n in 0..frames {
            self.tick(n);
        }
        io.ret(0)[..frames].copy_from_slice(&self.out_l[..frames]);
        if channels > 1 {
            io.ret(1)[..frames].copy_from_slice(&self.out_r[..frames]);
        }
        for c in 2..channels {
            self.in_l[..frames].copy_from_slice(&io.send(c)[..frames]);
            io.ret(c)[..frames].copy_from_slice(&self.in_l[..frames]);
        }
        Ok(())
    }
}

impl MembraneReverb {
    fn tick(&mut self, n: usize) {
        let rate = self.rate;
        let dry_l = if self.in_l[n].is_finite() { self.in_l[n] } else { 0.0 };
        let dry_r = if self.in_r[n].is_finite() { self.in_r[n] } else { 0.0 };
        let x = 0.5 * (dry_l + dry_r) * self.input_gain;

        // Read the lines, losing highs (material) and DC.
        let mut y = [0.0f32; LINES];
        for (i, out) in y.iter_mut().enumerate() {
            let raw = read_frac(&self.lines[i], self.delays[i]);
            self.lp[i] += (raw - self.lp[i]) * self.damp;
            self.lp[i] = flush_denormal(self.lp[i]);
            let hp = self.lp[i] - self.dc_x[i] + 0.999 * self.dc_y[i];
            self.dc_x[i] = self.lp[i];
            self.dc_y[i] = flush_denormal(hp);
            *out = self.dc_y[i];
        }

        let tail: f32 = y.iter().sum::<f32>() / LINES as f32;
        // Bloom: a slow swell that folds the tail back in, so the tail grows
        // instead of merely ringing out.
        let swell = if self.bloom > 0.0 {
            let s = 0.5 - 0.5 * (TAU * self.bloom_phase).cos();
            self.bloom_phase = (self.bloom_phase + 0.25 / rate).fract();
            s * s
        } else {
            0.0
        };
        let gain = (self.loop_gain * (1.0 + self.bloom * swell * 0.5)).min(0.999_95);
        let inject = x + self.bloom * swell * tail * 0.5;

        for (i, line) in self.lines.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (j, value) in y.iter().enumerate() {
                sum += self.matrix[i][j] * value;
            }
            let v = sum * gain + inject * INJECT[i] * SCALE;
            line.push(v.clamp(-LIMIT, LIMIT));
        }

        let mut l = 0.0;
        let mut r = 0.0;
        for (i, value) in y.iter().enumerate() {
            l += value * OUT_L[i];
            r += value * OUT_R[i];
        }
        l *= SCALE;
        r *= SCALE;
        let mid = 0.5 * (l + r);
        let side = 0.5 * (l - r) * self.width;
        l = mid + side;
        r = mid - side;

        let mix = self.smooth.mix.value();
        let output = self.smooth.output.value();
        if self.stereo {
            self.out_l[n] = flush_denormal((dry_l * (1.0 - mix) + l * mix) * output);
            self.out_r[n] = flush_denormal((dry_r * (1.0 - mix) + r * mix) * output);
        } else {
            let wet = 0.5 * (l + r);
            self.out_l[n] = flush_denormal((dry_l * (1.0 - mix) + wet * mix) * output);
        }
    }
}

/// The continuous parameters, smoothed once per block.
struct Smooth {
    morph: Smoothed,
    decay: Smoothed,
    damping: Smoothed,
    bloom: Smoothed,
    width: Smoothed,
    mix: Smoothed,
    output: Smoothed,
}

impl Smooth {
    fn new(rate: f32) -> Self {
        let mut s = Smooth {
            morph: Smoothed::new(33.0),
            decay: Smoothed::new(50.0),
            damping: Smoothed::new(40.0),
            bloom: Smoothed::new(0.0),
            width: Smoothed::new(1.0),
            mix: Smoothed::new(0.3),
            output: Smoothed::new(1.0),
        };
        for x in [&mut s.morph, &mut s.decay, &mut s.damping, &mut s.bloom, &mut s.width, &mut s.mix, &mut s.output] {
            x.set_time(20.0, rate);
        }
        s
    }

    fn target(&mut self, values: &ParamValues) {
        self.morph.set_target(values.get_f32(P_MORPH));
        self.decay.set_target(values.get_f32(P_DECAY));
        self.damping.set_target(values.get_f32(P_DAMPING));
        self.bloom.set_target(values.get_f32(P_BLOOM));
        self.width.set_target(values.get_f32(P_WIDTH));
        self.mix.set_target(values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(values.get_f32(P_OUTPUT)));
    }

    fn advance(&mut self, n: usize) {
        for x in [
            &mut self.morph,
            &mut self.decay,
            &mut self.damping,
            &mut self.bloom,
            &mut self.width,
            &mut self.mix,
            &mut self.output,
        ] {
            x.advance(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn membrane(channels: usize) -> (MembraneReverb, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (MembraneReverb::new(RATE, BLOCK, channels, values.clone()), values)
    }

    fn run(m: &mut MembraneReverb, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut out_l = Vec::with_capacity(left.len());
        let mut out_r = Vec::with_capacity(right.len());
        for (cl, cr) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
            let n = cl.len();
            let mut sends = PlanarBuffer::new(2, n);
            let mut rets = PlanarBuffer::new(2, n);
            sends.set_frames(n);
            rets.set_frames(n);
            sends.channel_mut(0).copy_from_slice(cl);
            sends.channel_mut(1).copy_from_slice(cr);
            m.process(BusIo::new(&sends, 0, &mut rets, 0, 2)).unwrap();
            out_l.extend_from_slice(rets.channel(0));
            out_r.extend_from_slice(rets.channel(1));
        }
        (out_l, out_r)
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut state = 0x1234_5678u32;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// The time for the tail to fall 60 dB below its loudest window, after the
    /// first 50 ms (the dry transient and the input's own attack).
    fn t60(out: &[f32]) -> Option<f32> {
        let win = 480; // 10 ms
        let env: Vec<f32> = out.chunks(win).map(rms).collect();
        let start = (0.05 * RATE / win as f32) as usize;
        let peak_at = env.iter().enumerate().skip(start).max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i)?;
        let peak = env[peak_at];
        if peak <= 0.0 {
            return None;
        }
        let below = env.iter().skip(peak_at).position(|e| *e < peak * 0.001)?;
        Some((peak_at + below) as f32 * win as f32 / RATE)
    }

    #[test]
    fn an_impulse_leaves_a_decaying_tail_with_a_plausible_t60() {
        let estimate = |decay: f64| {
            let (mut m, values) = membrane(1);
            values.set(P_MIX, 100.0).unwrap();
            values.set(P_DECAY, decay).unwrap();
            values.set(P_DAMPING, 20.0).unwrap();
            values.set(P_MORPH, 33.0).unwrap();
            let mut input = vec![0.0; 48_000 * 6];
            input[0] = 1.0;
            let (out, _) = run(&mut m, &input, &input);
            assert!(rms(&out[0..4800]) > rms(&out[24_000..28_800]), "the tail decays");
            t60(&out)
        };
        let short = estimate(30.0).expect("decay 30 decays within 6 s");
        let long = estimate(60.0).expect("decay 60 decays within 6 s");
        assert!(short > 0.05 && short < 5.0, "plausible short T60: {short}");
        assert!(long > short * 1.5, "more decay rings longer: {long} vs {short}");
    }

    #[test]
    fn freeze_holds_the_tail() {
        let (mut m, values) = membrane(1);
        values.set(P_MIX, 100.0).unwrap();
        values.set(P_DAMPING, 0.0).unwrap();
        values.set(P_MATERIAL, 0.0).unwrap();
        let mut input = vec![0.0; 48_000 * 3];
        input[0] = 1.0;
        // Excite for a fifth of a second, then freeze and keep running.
        let (early, _) = run(&mut m, &input[..9600], &input[..9600]);
        values.set(P_FREEZE, 1.0).unwrap();
        let (held, _) = run(&mut m, &input[9600..], &input[9600..]);
        let before = rms(&early[4800..]);
        let late = rms(&held[86_400..91_200]);
        assert!(before > 0.0, "the impulse rings");
        assert!(late > before * 0.2, "the tail is held: {late} vs {before}");
    }

    #[test]
    fn extreme_settings_stay_bounded_and_finite() {
        let (mut m, values) = membrane(2);
        for (p, v) in [
            (P_MORPH, 100.0),
            (P_MATERIAL, 0.0),
            (P_DECAY, 100.0),
            (P_DAMPING, 100.0),
            (P_FREEZE, 1.0),
            (P_BLOOM, 100.0),
            (P_WIDTH, 100.0),
            (P_MIX, 100.0),
            (P_OUTPUT, 12.0),
        ] {
            values.set(p, v).unwrap();
        }
        let mut input = noise(48_000 * 5);
        input[0] = 1.0;
        let (l, r) = run(&mut m, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(l.iter().chain(&r).all(|x| x.abs() < 1000.0));
        // The other corner: no freeze, no decay, no damping, no bloom.
        for (p, v) in [(P_FREEZE, 0.0), (P_DECAY, 0.0), (P_DAMPING, 0.0), (P_BLOOM, 0.0), (P_MATERIAL, 2.0)] {
            values.set(p, v).unwrap();
        }
        let (l, r) = run(&mut m, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 1000.0));
    }

    #[test]
    fn a_non_finite_input_does_not_escape() {
        let (mut m, _values) = membrane(2);
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let (l, r) = run(&mut m, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(rms(&l[4096..]) > 0.0);
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let values = Arc::new(ParamValues::new(PARAMS));
        values.set(P_DECAY, 80.0).unwrap();
        values.set(P_MATERIAL, 2.0).unwrap();
        values.set(P_BLOOM, 40.0).unwrap();
        let mut one = Instance::new(NAME, DISPLAY, VENDOR, 0, values);
        let state = one.save_state();
        let other = Arc::new(ParamValues::new(PARAMS));
        let mut two = Instance::new(NAME, DISPLAY, VENDOR, 0, other);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
    }

    #[test]
    fn morphing_blends_orthogonal_matrices_into_a_contraction() {
        // The blend the engine builds must never amplify: every row's energy
        // stays at or below one at every morph position.
        let h = hadamard();
        let archetypes: [Matrix; 4] = std::array::from_fn(|a| compose(&h, SIGN_PATTERNS[a], PERMUTATIONS[a]));
        for step in 0..=100 {
            let morph = (step as f32 / 100.0) * 3.0;
            let lower = morph.floor().min(3.0) as usize;
            let frac = morph - lower as f32;
            let mut weights = [0.0f32; 4];
            weights[lower] += 1.0 - frac;
            weights[(lower + 1).min(3)] += frac;
            let mut blended = [[0.0f32; LINES]; LINES];
            for (k, w) in weights.iter().enumerate() {
                for (to, from) in blended.iter_mut().zip(&archetypes[k]) {
                    for (cell, source) in to.iter_mut().zip(from) {
                        *cell += w * source;
                    }
                }
            }
            for (i, row) in blended.iter().enumerate() {
                let energy: f32 = row.iter().map(|x| x * x).sum();
                assert!(energy < 1.0 + 1.0e-5, "step {step}, row {i}: {energy}");
            }
        }
    }
}
