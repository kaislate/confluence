//! MATRIX MUTATOR: a 4×4 crosspoint routing matrix with feedback.
//!
//! Four short delay lines are patched back into each other through an editable
//! 4×4 gain matrix, so a bus can hold a small feedback network: a line can feed
//! itself, two lines can trade energy, or a chain can rotate through all four.
//! The matrix is normalized by its largest row sum before it is applied, so it
//! is non-expansive in the infinity norm: a loop cannot grow through the matrix
//! alone. The hard bound is the tanh on every write; at Feedback near 100% the
//! loop can still ring indefinitely (bounded, but not decaying). The per-lane
//! DC blockers keep an offset from integrating, but their l1 gain is 2, so the
//! wet output itself is not hard-bounded by 1. `Feedback` scales the whole
//! loop, `Mix` crosses to the dry input and `Output` is the final gain.
//!
//! Everything is preallocated when the effect is made: the process path only
//! reads atomics, does arithmetic and pushes into fixed delay lines.

use std::sync::Arc;

use confluence_core::dsp::{flush_denormal, DelayLine, Smoothed};
use confluence_core::processor::{BusIo, ProcessError, Processor};

use crate::params::{Instance, ParamSpec, ParamValues};
use crate::util::{db_to_gain, read_frac};
use crate::EffectInfo;

pub(crate) const NAME: &str = "matrix-mutator";
const DISPLAY: &str = "Matrix Mutator";
const VENDOR: &str = "Confluence";
const DESCRIPTION: &str =
    "A 4×4 crosspoint feedback matrix: patch four short delay lines into each other to build routing networks per bus";

/// The lanes the matrix routes between.
pub(crate) const LANES: usize = 4;
const CELLS: usize = LANES * LANES;

// Parameter ids, in the order PARAMS lists them: the sixteen crosspoints,
// then the loop controls.
const P_FEEDBACK: u32 = CELLS as u32;
const P_MIX: u32 = CELLS as u32 + 1;
const P_OUTPUT: u32 = CELLS as u32 + 2;

/// Crosspoint names, `source→destination`: cell `row * LANES + col` routes
/// lane `col` into lane `row`.
const CELL_NAMES: [&str; CELLS] = [
    "1→1", "2→1", "3→1", "4→1", //
    "1→2", "2→2", "3→2", "4→2", //
    "1→3", "2→3", "3→3", "4→3", //
    "1→4", "2→4", "3→4", "4→4",
];

const DEFAULTS: [f64; CELLS] = [
    100.0, 0.0, 0.0, 0.0, //
    0.0, 100.0, 0.0, 0.0, //
    0.0, 0.0, 100.0, 0.0, //
    0.0, 0.0, 0.0, 100.0,
];

pub(crate) const PARAMS: &[ParamSpec] = &[
    ParamSpec::new(0, CELL_NAMES[0], -100.0, 100.0, DEFAULTS[0]).unit("%"),
    ParamSpec::new(1, CELL_NAMES[1], -100.0, 100.0, DEFAULTS[1]).unit("%"),
    ParamSpec::new(2, CELL_NAMES[2], -100.0, 100.0, DEFAULTS[2]).unit("%"),
    ParamSpec::new(3, CELL_NAMES[3], -100.0, 100.0, DEFAULTS[3]).unit("%"),
    ParamSpec::new(4, CELL_NAMES[4], -100.0, 100.0, DEFAULTS[4]).unit("%"),
    ParamSpec::new(5, CELL_NAMES[5], -100.0, 100.0, DEFAULTS[5]).unit("%"),
    ParamSpec::new(6, CELL_NAMES[6], -100.0, 100.0, DEFAULTS[6]).unit("%"),
    ParamSpec::new(7, CELL_NAMES[7], -100.0, 100.0, DEFAULTS[7]).unit("%"),
    ParamSpec::new(8, CELL_NAMES[8], -100.0, 100.0, DEFAULTS[8]).unit("%"),
    ParamSpec::new(9, CELL_NAMES[9], -100.0, 100.0, DEFAULTS[9]).unit("%"),
    ParamSpec::new(10, CELL_NAMES[10], -100.0, 100.0, DEFAULTS[10]).unit("%"),
    ParamSpec::new(11, CELL_NAMES[11], -100.0, 100.0, DEFAULTS[11]).unit("%"),
    ParamSpec::new(12, CELL_NAMES[12], -100.0, 100.0, DEFAULTS[12]).unit("%"),
    ParamSpec::new(13, CELL_NAMES[13], -100.0, 100.0, DEFAULTS[13]).unit("%"),
    ParamSpec::new(14, CELL_NAMES[14], -100.0, 100.0, DEFAULTS[14]).unit("%"),
    ParamSpec::new(15, CELL_NAMES[15], -100.0, 100.0, DEFAULTS[15]).unit("%"),
    // How much of the matrix output feeds back into the lines.
    ParamSpec::new(P_FEEDBACK, "Feedback", 0.0, 100.0, 35.0).unit("%"),
    ParamSpec::new(P_MIX, "Mix", 0.0, 100.0, 100.0).unit("%"),
    ParamSpec::new(P_OUTPUT, "Output", -24.0, 12.0, 0.0).unit("dB"),
];

/// Line lengths, in seconds: short and mutually sparse, so the four lanes
/// decorrelate instead of stacking into one comb.
const DELAY_S: [f32; LANES] = [0.007, 0.011, 0.013, 0.017];

fn latency(_rate: f64) -> u32 {
    0
}

pub(crate) const MATRIX_MUTATOR: EffectInfo = EffectInfo {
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
    let effect = MatrixMutator::new(rate as f32, block, channels, values.clone());
    let instance = Instance::new(NAME, DISPLAY, VENDOR, latency(rate), values);
    (instance, Box::new(effect))
}

/// The effect itself: four delay lines wired through one matrix.
pub struct MatrixMutator {
    block: usize,
    values: Arc<ParamValues>,
    lines: [DelayLine; LANES],
    delays: [usize; LANES],
    /// The crosspoints, smoothed so a routing change glides instead of clicking.
    cells: [Smoothed; CELLS],
    feedback: Smoothed,
    mix: Smoothed,
    output: Smoothed,
    /// The normalized matrix, rebuilt once per block.
    matrix: [[f32; LANES]; LANES],
    /// Per-lane DC blockers: a feedback loop must not integrate an offset.
    dc_x: [f32; LANES],
    dc_y: [f32; LANES],
}

impl MatrixMutator {
    fn new(rate: f32, block: usize, _channels: usize, values: Arc<ParamValues>) -> Self {
        let rate = if rate > 0.0 { rate } else { 48_000.0 };
        let block = block.max(1);
        let delays = DELAY_S.map(|s| ((s * rate) as usize).max(1));
        let cap = delays.iter().copied().max().unwrap_or(1) + block + 4;
        let mut lines = std::array::from_fn(|_| DelayLine::new(cap));
        // A full line makes every read well defined from the first sample.
        for line in &mut lines {
            for _ in 0..cap {
                line.push(0.0);
            }
        }
        let mut cells = [Smoothed::new(0.0); CELLS];
        for (cell, spec) in cells.iter_mut().zip(PARAMS) {
            cell.snap(spec.default as f32);
            cell.set_time(20.0, rate);
        }
        let mut feedback = Smoothed::new(35.0);
        let mut mix = Smoothed::new(1.0);
        let mut output = Smoothed::new(1.0);
        for s in [&mut feedback, &mut mix, &mut output] {
            s.set_time(20.0, rate);
        }
        MatrixMutator {
            block,
            values,
            lines,
            delays,
            cells,
            feedback,
            mix,
            output,
            matrix: [[0.0; LANES]; LANES],
            dc_x: [0.0; LANES],
            dc_y: [0.0; LANES],
        }
    }

    /// Reads the parameters and rebuilds the normalized matrix for this block.
    fn update(&mut self, frames: usize) {
        for (i, cell) in self.cells.iter_mut().enumerate() {
            cell.set_target(self.values.get_f32(i as u32));
        }
        self.feedback.set_target(self.values.get_f32(P_FEEDBACK) / 100.0);
        self.mix.set_target(self.values.get_f32(P_MIX) / 100.0);
        self.output.set_target(db_to_gain(self.values.get_f32(P_OUTPUT)));
        for cell in &mut self.cells {
            cell.advance(frames);
        }
        self.feedback.advance(frames);
        self.mix.advance(frames);
        self.output.advance(frames);
        for (i, row) in self.matrix.iter_mut().enumerate() {
            for (j, gain) in row.iter_mut().enumerate() {
                *gain = self.cells[i * LANES + j].value() / 100.0;
            }
        }
        // Normalize by the largest row sum: every row then sums to at most
        // one, so the matrix is non-expansive in the infinity norm even with
        // every crosspoint at maximum. The tanh on write is the hard bound.
        let largest = self.matrix.iter().map(|row| row.iter().map(|g| g.abs()).sum::<f32>()).fold(0.0f32, f32::max);
        if largest > 1.0 {
            let scale = 1.0 / largest;
            for row in &mut self.matrix {
                for gain in row {
                    *gain *= scale;
                }
            }
        }
    }
}

impl Processor for MatrixMutator {
    fn process(&mut self, mut io: BusIo<'_>) -> Result<(), ProcessError> {
        let frames = io.frames().min(self.block);
        let channels = io.channels();
        if frames == 0 || channels == 0 {
            return Ok(());
        }
        self.update(frames);
        let feedback = self.feedback.value().clamp(0.0, 0.999);
        let mix = self.mix.value().clamp(0.0, 1.0);
        let gain = self.output.value();
        for n in 0..frames {
            let mut y = [0.0f32; LANES];
            for (i, out) in y.iter_mut().enumerate() {
                // `get` counts from the oldest sample and the lines are kept
                // full, so read a delay back from the newest instead.
                let raw = read_frac(&self.lines[i], self.delays[i] as f32);
                let raw = if raw.is_finite() { raw } else { 0.0 };
                // A DC blocker on each lane: a closed loop would otherwise
                // keep any offset alive forever.
                let hp = raw - self.dc_x[i] + 0.999 * self.dc_y[i];
                self.dc_x[i] = raw;
                self.dc_y[i] = flush_denormal(hp);
                *out = self.dc_y[i];
            }
            for i in 0..LANES {
                let mut sum = 0.0;
                for (j, value) in y.iter().enumerate() {
                    sum += self.matrix[i][j] * value;
                }
                let input = io.send(i % channels)[n];
                let input = if input.is_finite() { input } else { 0.0 };
                // The soft clip is the hard bound on what enters the lines:
                // the normalized matrix is non-expansive, and tanh catches
                // rounding or a sum that lands just over it. The wet output
                // is not bounded by it: the DC blocker has l1 gain 2.
                self.lines[i].push((sum * feedback + input * 0.5).tanh());
            }
            for c in 0..channels {
                let mut sum = 0.0;
                let mut count = 0usize;
                for (j, value) in y.iter().enumerate() {
                    if j % channels == c {
                        sum += value;
                        count += 1;
                    }
                }
                let dry = io.send(c)[n];
                let dry = if dry.is_finite() { dry } else { 0.0 };
                let wet = if count > 0 { sum / count as f32 } else { dry };
                io.ret(c)[n] = flush_denormal((dry * (1.0 - mix) + wet * mix) * gain);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    const RATE: f32 = 48_000.0;
    const BLOCK: usize = 256;

    fn mutator(channels: usize) -> (MatrixMutator, Arc<ParamValues>) {
        let values = Arc::new(ParamValues::new(PARAMS));
        (MatrixMutator::new(RATE, BLOCK, channels, values.clone()), values)
    }

    fn run(m: &mut MatrixMutator, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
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

    /// Runs four independent channels through the matrix in blocks of
    /// `block`, returning each channel's output.
    fn run4(m: &mut MatrixMutator, input: &[f32], block: usize) -> Vec<Vec<f32>> {
        let mut out: Vec<Vec<f32>> = (0..LANES).map(|_| Vec::with_capacity(input.len())).collect();
        for start in (0..input.len()).step_by(block) {
            let n = (input.len() - start).min(block);
            let mut sends = PlanarBuffer::new(LANES, n);
            let mut rets = PlanarBuffer::new(LANES, n);
            sends.set_frames(n);
            rets.set_frames(n);
            let chunk = &input[start..start + n];
            for c in 0..LANES {
                sends.channel_mut(c).copy_from_slice(chunk);
            }
            m.process(BusIo::new(&sends, 0, &mut rets, 0, LANES)).unwrap();
            for (c, channel) in out.iter_mut().enumerate() {
                channel.extend_from_slice(rets.channel(c));
            }
        }
        out
    }

    #[test]
    fn the_line_lengths_are_the_delays_at_any_block_size() {
        // Identity matrix, no feedback: each lane is one delay line, so an
        // impulse in every channel comes back exactly one line length later.
        let at = |block: usize| {
            let values = Arc::new(ParamValues::new(PARAMS));
            let mut m = MatrixMutator::new(RATE, block, LANES, values.clone());
            values.set(P_FEEDBACK, 0.0).unwrap();
            let mut input = vec![0.0f32; 12_000];
            input[4_800] = 1.0;
            let out = run4(&mut m, &input, block);
            let first: Vec<usize> =
                out.iter().map(|x| x.iter().position(|v| v.abs() > 1.0e-3).unwrap_or(usize::MAX)).collect();
            (first, m.delays)
        };
        let (first64, delays) = at(64);
        let (first1024, _) = at(1024);
        for lane in 0..LANES {
            assert!(first64[lane] >= 4_800, "lane {lane} responded before the impulse");
            // The line is read before the write, so the impulse surfaces one
            // sample after the line length.
            let measured = first64[lane] - 4_800;
            assert_eq!(measured, delays[lane] + 1, "lane {lane} reads its own line length");
            let ms = measured as f32 * 1_000.0 / RATE;
            let expected = DELAY_S[lane] * 1_000.0;
            assert!((ms - expected).abs() < 0.05, "lane {lane}: {ms} ms, expected {expected}");
            assert_eq!(first1024[lane], first64[lane], "lane {lane} does not depend on the host block size");
        }
    }

    #[test]
    fn an_impulse_echoes_through_the_feedback_loop() {
        let (mut m, values) = mutator(2);
        values.set(P_FEEDBACK, 80.0).unwrap();
        let mut input = vec![0.0; 24_000];
        input[0] = 1.0;
        let (l, _) = run(&mut m, &input, &input);
        // The diagonal loop repeats the impulse every line length.
        let echoes = (l[100..]).iter().filter(|x| x.abs() > 0.01).count();
        assert!(echoes > 3, "the loop repeats: {echoes} loud samples");
        assert!(rms(&l[12_000..]) > 0.0, "and it is still ringing later");
    }

    #[test]
    fn a_crosspoint_moves_one_channel_into_another() {
        let (mut m, values) = mutator(2);
        // Only lane 1 (the right output) is fed from lane 0 (the left input).
        for cell in 0..CELLS as u32 {
            values.set(cell, 0.0).unwrap();
        }
        values.set(4, 100.0).unwrap(); // row 1, column 0: 1→2
        values.set(P_FEEDBACK, 60.0).unwrap();
        // The impulse comes long after the 20 ms smoothing has settled, so
        // this proves the routing rather than the transient from the
        // defaults.
        let mut input = vec![0.0; 24_000];
        input[4_800] = 1.0;
        let (l, r) = run(&mut m, &input, &vec![0.0; input.len()]);
        let first = |x: &[f32]| x.iter().position(|v| v.abs() > 0.01).unwrap_or(usize::MAX);
        assert!(first(&r) < usize::MAX, "the left impulse reaches the right lane");
        // The right lane is two hops away (left line, then matrix, then right
        // line); the left lane hears its own line after one.
        assert!(first(&r) > first(&l), "the crosspoint adds a hop: {} vs {}", first(&l), first(&r));
        assert!(l.iter().any(|x| x.abs() > 0.01), "the left lane still hears itself");
    }

    #[test]
    fn maximum_feedback_stays_bounded() {
        let (mut m, values) = mutator(2);
        for cell in 0..CELLS as u32 {
            values.set(cell, 100.0).unwrap();
        }
        for (p, v) in [(P_FEEDBACK, 100.0), (P_MIX, 100.0), (P_OUTPUT, 12.0)] {
            values.set(p, v).unwrap();
        }
        let input = noise(48_000 * 4);
        let (l, r) = run(&mut m, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()), "no NaN or infinity escapes");
        let peak = l.iter().chain(&r).fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(peak < 4.5, "peak {peak}");
        // A bounded loop at saturation neither runs away nor dies: the last
        // second is not louder than the first full one.
        let early = rms(&l[24_000..48_000]);
        let late = rms(&l[l.len() - 24_000..]);
        assert!(late < early * 1.5 + 0.01, "the loop does not grow: {early} -> {late}");
    }

    #[test]
    fn a_non_finite_input_does_not_poison_the_matrix() {
        let (mut m, _values) = mutator(2);
        let mut input = noise(24_000);
        input[1000] = f32::NAN;
        input[2000] = f32::INFINITY;
        input[3000] = f32::NEG_INFINITY;
        let (l, r) = run(&mut m, &input, &input);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        assert!(rms(&l[4096..]) > 0.0, "the network recovers");
    }

    #[test]
    fn state_round_trips_through_cfb2() {
        let (mut one, _p) = make(RATE as f64, BLOCK, 2);
        one.set_param(4, -60.0).unwrap();
        one.set_param(P_FEEDBACK, 75.0).unwrap();
        one.set_param(P_MIX, 40.0).unwrap();
        let state = one.save_state();
        assert_eq!(&state[..4], b"CFB2");
        let (mut two, _q) = make(RATE as f64, BLOCK, 2);
        two.load_state(&state).unwrap();
        assert_eq!(two.params(), one.params());
        assert!(two.load_state(b"junk").is_err());
    }
}
