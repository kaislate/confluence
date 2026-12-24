//! What each effect does, as pure functions of its settings: the curves, taps
//! and positions its faceplate draws. They are worked out by the same maths
//! (and from the same tables) the audio half uses, so a screen cannot show
//! something the effect does not do.
//!
//! Every function takes the effect's values in id order (`v`); a missing
//! value counts as zero. Nothing here runs on the audio thread.

use std::f32::consts::TAU;
use std::f64::consts::TAU as TAU64;

use confluence_core::dsp::Complex;

use crate::filter::Coeffs;
use crate::params::{ParamSpec, ParamValues};
use crate::util::{db_to_gain, gain_to_db, lerp, one_pole, saturate};
use crate::{
    amp, choir_of_one, chorus, compressor, drive, equalizer, grain_constellation, impact, infinity_comb,
    matrix_mutator, membrane, mimic, morphing_ladder, orbit, phaser, prism, shards, tesseract, tremolo, variable_tape,
};

type Z = Complex<f64>;

/// The quietest a response is drawn, in dB.
const FLOOR_DB: f32 = -120.0;

fn at(v: &[f64], id: usize) -> f64 {
    v.get(id).copied().unwrap_or(0.0)
}

fn percent(v: &[f64], id: usize) -> f32 {
    at(v, id) as f32 / 100.0
}

/// The effect's own parameter store holding `v` (its defaults if `v` is not
/// this effect's).
fn store(specs: &'static [ParamSpec], v: &[f64]) -> ParamValues {
    let values = ParamValues::new(specs);
    let v: Vec<f32> = v.iter().map(|x| *x as f32).collect();
    let _ = values.set_values(&v);
    values
}

fn db(z: Z) -> f32 {
    (20.0 * z.norm().log10()).max(FLOOR_DB as f64) as f32
}

/// A delay of `seconds` as a steady tone at `hz` meets it.
fn delay(seconds: f64, hz: f64) -> Z {
    Complex::from_polar(1.0, -TAU64 * hz * seconds)
}

/// The one-pole lowpass `y += (x - y)·coeff` at `hz`.
fn smoother(coeff: f32, hz: f64, rate: f64) -> Z {
    let c = coeff as f64;
    Z::new(c, 0.0) / (Z::new(1.0, 0.0) - delay(1.0 / rate, hz) * (1.0 - c))
}

/// The bilinear circuit's `s` at `hz`.
fn warped(hz: f64, rate: f64) -> Z {
    Z::new(0.0, (std::f64::consts::PI * hz.min(rate * 0.49) / rate).tan())
}

/// Filters in a row, ready to be asked about any frequency.
pub struct Response {
    /// Each filter, its sample rate, and how much of it is heard (0..1).
    stages: Vec<(Coeffs, f32, f64)>,
    /// The level the whole curve is moved by, in dB.
    level: f32,
}

impl Response {
    fn stage(&self, (c, rate, heard): &(Coeffs, f32, f64), hz: f64) -> Z {
        (c.response(hz, *rate) - 1.0) * *heard + 1.0
    }

    /// The gain at `hz`, in dB.
    pub fn db(&self, hz: f64) -> f32 {
        db(self.stages.iter().map(|s| self.stage(s, hz)).product::<Z>()) + self.level
    }

    /// One filter's own gain at `hz`, in dB.
    pub fn band_db(&self, band: usize, hz: f64) -> f32 {
        self.stages.get(band).map_or(0.0, |s| db(self.stage(s, hz)))
    }
}

/// The equalizer's bands in the order they run: low cut, low shelf, the
/// three bells, high shelf, high cut.
pub fn equalizer(v: &[f64], rate: f32) -> Response {
    let values = store(equalizer::PARAMS, v);
    let band = |s: equalizer::Shape| {
        let target = s.target(&values);
        (s.coeffs(&target, rate), rate, target[3])
    };
    Response { stages: equalizer::SHAPES.map(band).to_vec(), level: at(v, 15) as f32 }
}

/// The compressor's output level (dB) for a steady level in (dB), without
/// its makeup gain and mix.
pub fn compressor(v: &[f64], level: f32) -> f32 {
    level + compressor::reduction(level, at(v, 0) as f32, at(v, 1) as f32, at(v, 4) as f32)
}

/// The compressor's output level with everything on it: makeup and mix too.
pub fn compressor_out(v: &[f64], level: f32) -> f32 {
    let wet = db_to_gain(compressor(v, level) - level + at(v, 5) as f32);
    level + gain_to_db(lerp(1.0, wet, percent(v, 7)))
}

/// Where the gate opens and where it closes, in dB.
pub fn gate_levels(v: &[f64]) -> (f32, f32) {
    (at(v, 0) as f32, (at(v, 0) - at(v, 1)) as f32)
}

/// The limiter's output level (dB) for a peak level in (dB).
pub fn limiter(v: &[f64], level: f32) -> f32 {
    (level + at(v, 0) as f32).min(at(v, 1) as f32)
}

/// One sample through the overdrive's shape, above its midrange split.
pub fn drive(v: &[f64], x: f32) -> f32 {
    let drive_db = percent(v, 1) * drive::MAX_DRIVE_DB;
    let (pre, post) = (db_to_gain(drive_db), db_to_gain(drive_db * drive::MAKEUP));
    let wet = drive::shape(at(v, 0).max(0.0) as usize, x, 0.0, pre) * post;
    lerp(x, wet, percent(v, 4))
}

/// How long a chorus voice's delay is (ms) at `phase` cycles of its LFO, on
/// bus channel `channel`.
pub fn chorus_delay_ms(v: &[f64], voice: usize, channel: usize, phase: f32) -> f32 {
    let delay = at(v, 2) as f32;
    let swing = percent(v, 1) * chorus::MAX_SWING_MS.min(delay * chorus::SWING_OF_DELAY);
    let offset = phase + percent(v, 4) * 0.25 * (channel % 4) as f32 + chorus::PHASES[voice % chorus::PHASES.len()];
    delay + swing * (TAU * offset).sin()
}

/// Where the phaser's sweep stands (Hz) at `phase` cycles of its LFO, on bus
/// channel `channel`.
pub fn phaser_hz(v: &[f64], channel: usize, phase: f32) -> f32 {
    let lfo = (TAU * (phase + percent(v, 5) * 0.25 * (channel % 4) as f32)).sin();
    (at(v, 2).max(1.0).log2() as f32 + percent(v, 1) * phaser::OCTAVES * lfo).exp2()
}

/// The phaser's gain at `hz` (dB) while its sweep stands at `sweep` Hz.
pub fn phaser_db(v: &[f64], sweep: f32, hz: f64, rate: f64) -> f32 {
    let g = warped(sweep as f64, rate).im;
    let s = warped(hz, rate);
    let chain = ((Z::new(g, 0.0) - s) / (s + g)).powu(phaser::stage_count(at(v, 3).max(0.0) as usize) as u32);
    let wet = chain / (Z::new(1.0, 0.0) - chain * (at(v, 4) / 100.0));
    let mix = at(v, 6) / 100.0;
    db(wet * mix + (1.0 - mix))
}

/// The tremolo's gain at `phase` cycles of its LFO on bus channel `channel`:
/// what its lows get, and what its highs get (the same, but for Harmonic).
pub fn tremolo_gain(v: &[f64], channel: usize, phase: f32) -> (f32, f32) {
    let (depth, kind) = (percent(v, 1), at(v, 2).max(0.0) as usize);
    let phase = phase + (channel % 2) as f32 * at(v, 3) as f32 / 360.0;
    let gain = |phase| 1.0 - depth * tremolo::dip(kind, phase);
    (gain(phase), gain(if kind == tremolo::HARMONIC { phase + 0.5 } else { phase }))
}

/// One sample through the amplifier's gain stages, its tone controls flat.
pub fn amp(v: &[f64], x: f32) -> f32 {
    let values = store(amp::PARAMS, v);
    let s = amp::Settings::new(&amp::amp_target(&values), 48_000.0);
    let rest = saturate(s.bias);
    let one = saturate(x * s.first + s.bias) - rest;
    let two = saturate(-one * s.second + s.bias) - rest;
    amp::POWER_LEVEL * saturate(two * amp::master_gain(&values) * s.level)
}

/// The amplifier's tone for a quiet signal: its input filters, tone stack,
/// presence and cabinet, without its gain.
pub fn amp_tone(v: &[f64], rate: f32) -> Response {
    let values = store(amp::PARAMS, v);
    let s = amp::Settings::new(&amp::amp_target(&values), rate);
    let cabinet = amp::cabinet_target(&values, &[1.0; 9]);
    let over = rate * crate::oversample::FACTOR as f32;
    let mut stages = vec![(s.tight, rate, 1.0), (s.bright, rate, 1.0), (s.presence, rate, 1.0)];
    stages.extend(s.stack.map(|c| (c, over, 1.0)));
    if cabinet[8] > 0.0 {
        stages.extend(amp::cabinet_coeffs(&cabinet, rate).map(|c| (c, rate, 1.0)));
    }
    Response { stages, level: 0.0 }
}

/// How much of band `band` (low, mid, high) the prism shifter hears at `hz`.
pub fn prism_weight(band: usize, hz: f32) -> f32 {
    prism::band_weight(band, hz)
}

/// The semitones the prism shifter's chord adds above the note.
pub fn prism_chord(v: &[f64]) -> &'static [i32] {
    prism::CHORDS.get(at(v, 6).max(0.0) as usize).copied().unwrap_or(&[])
}

/// How many echo paths the membrane reverb's surface has.
pub const MEMBRANE_LINES: usize = membrane::LINES;

/// The length of each echo path of the membrane reverb, in milliseconds.
pub fn membrane_lines_ms(v: &[f64]) -> [f32; MEMBRANE_LINES] {
    let morph = percent(v, 0).clamp(0.0, 1.0) * 3.0;
    let k = (morph.floor() as usize).min(2);
    std::array::from_fn(|i| lerp(membrane::ARCHETYPE_MS[k][i], membrane::ARCHETYPE_MS[k + 1][i], morph - k as f32))
}

/// How much of the membrane reverb's sound is left after each pass (1 while
/// frozen).
pub fn membrane_loop_gain(v: &[f64]) -> f32 {
    membrane::loop_gain(percent(v, 2), at(v, 4) >= 0.5)
}

/// The tesseract delay's taps: when each sounds (ms), how loud, and how its
/// pitch is shifted (as a ratio).
pub fn tesseract_taps(v: &[f64]) -> [(f32, f32, f32); 4] {
    let pattern = tesseract::PATTERNS[(at(v, 1).max(0.0) as usize).min(tesseract::PATTERNS.len() - 1)];
    std::array::from_fn(|k| {
        let (when, gain) = pattern.get(k).copied().unwrap_or((0.0, 0.0));
        (when * at(v, 0) as f32, gain, tesseract::tap_ratio(at(v, 5) as f32, k))
    })
}

/// Where the orbiting source is at `angle` radians, in metres: right,
/// forward, up.
pub fn orbit(v: &[f64], angle: f32) -> [f32; 3] {
    orbit::position(at(v, 1) as f32, at(v, 2) as f32, angle)
}

/// The flanger's swept delay (ms) at `phase` cycles of its LFO, on bus
/// channel `channel`.
pub fn comb_delay_ms(v: &[f64], channel: usize, phase: f32) -> f32 {
    let lfo = (TAU * (phase + percent(v, 8) * 0.5 * channel as f32)).sin();
    (at(v, 2) as f32 + percent(v, 1) * infinity_comb::MAX_DEPTH_S * 1_000.0 * lfo).max(0.0)
}

/// The flanger and its comb bank at `hz` (dB) while the sweep's delay is
/// `delay_ms`.
pub fn comb_db(v: &[f64], delay_ms: f32, hz: f64, rate: f64) -> f32 {
    let one = Z::new(1.0, 0.0);
    let tap = delay(delay_ms as f64 / 1_000.0, hz);
    let flanged = tap / (one + tap * (at(v, 3) / 100.0));
    let damp = smoother(one_pole(300.0 + percent(v, 7) * 11_700.0, rate as f32), hz, rate);
    let count = (at(v, 5).round().max(1.0) as usize).min(infinity_comb::MAX_COMBS);
    let ring = |k: usize| {
        let d = delay(1.0 / (at(v, 4).max(1.0) * (k + 1) as f64), hz);
        d * 0.5 / (one - d * damp * infinity_comb::COMB_LOOP as f64)
    };
    let combs = (0..count).map(ring).sum::<Z>() / count as f64;
    let mix = at(v, 9) / 100.0;
    let wet = flanged + combs * (at(v, 6) / 100.0 * infinity_comb::COMB_GAIN as f64);
    db(wet * mix + (1.0 - mix))
}

/// One singer of the choir at `time` seconds.
pub struct Singer {
    /// How far it is behind the dry signal, in milliseconds.
    pub delay_ms: f32,
    /// The centre of its formant, in Hz.
    pub formant_hz: f32,
    /// How far its delay is from where it rests, -1..1.
    pub sway: f32,
}

/// The choir's singer `k` at `time` seconds (without its random wander).
pub fn singer(v: &[f64], k: usize, time: f64) -> Singer {
    use choir_of_one::{BASE_DELAY_S, DEPTH_S, DETUNE, FORMANT_OFFSET, FORMANT_SPREAD, PHASE_OFFSET, TIMING_OFFSET};
    let k = k % choir_of_one::MAX_VOICES;
    let (drift, formant) = (percent(v, 1), percent(v, 2));
    let detune = 1.0 + drift * (DETUNE[k] - 1.0) * 4.0;
    let phase = (time * at(v, 4) * detune.clamp(0.25, 4.0) as f64).fract() as f32;
    let sway = (TAU * (phase + PHASE_OFFSET[k])).sin();
    Singer {
        delay_ms: 1_000.0 * (BASE_DELAY_S + TIMING_OFFSET[k] + DEPTH_S * sway),
        formant_hz: 300.0 * 10f32.powf(formant) * (1.0 + FORMANT_SPREAD * formant * FORMANT_OFFSET[k]),
        sway,
    }
}

/// The ladder's gain at `hz` (dB) for a quiet signal, before its Drive.
pub fn ladder_db(v: &[f64], hz: f64, rate: f64) -> f32 {
    let g = warped(at(v, 0), rate).im;
    let k = 3.95 * (percent(v, 1).clamp(0.0, 1.0)).powf(0.75) + percent(v, 4) * 1.2;
    let p = Z::new(g, 0.0) / (warped(hz, rate) + g);
    let p2 = p * p;
    let one = Z::new(1.0, 0.0);
    let modes = [p2 * p2, (p - p2) * 2.0, (one - p).powu(4), one - (p - p2) * 2.0];
    let part = |f: fn(&Z) -> f64| {
        let [lp, bp, hp, notch] = modes.map(|m| f(&m) as f32);
        morphing_ladder::morph(lp, bp, hp, notch, percent(v, 2)) as f64
    };
    // The blend is linear, so it can be made of the two parts.
    let wet = Z::new(part(|z| z.re), part(|z| z.im)) / (p2 * p2 * k as f64 + 1.0);
    let mix = at(v, 5) / 100.0;
    db(wet * mix + (1.0 - mix))
}

/// One sample through the tape's saturation.
pub fn tape(v: &[f64], x: f32) -> f32 {
    let bias = percent(v, 1).clamp(-1.0, 1.0) * 2.0;
    (x * (1.0 + at(v, 0) as f32 * 0.15) + bias).tanh() - bias.tanh()
}

/// How far off its speed the tape runs `time` seconds in, as a fraction: wow
/// and flutter together.
pub fn tape_wobble(v: &[f64], time: f64) -> f32 {
    use variable_tape::{FLUTTER_DEPTH, FLUTTER_HZ, WOW_DEPTH, WOW_HZ};
    let speed = tape_speed(v) as f64;
    let turn = |hz: f32| (TAU * (time * hz as f64 * speed).fract() as f32).sin();
    percent(v, 2) * WOW_DEPTH * turn(WOW_HZ) + percent(v, 3) * FLUTTER_DEPTH * turn(FLUTTER_HZ)
}

/// The tape's speed as a ratio of normal.
pub fn tape_speed(v: &[f64]) -> f32 {
    percent(v, 4).clamp(0.25, 4.0)
}

/// One sample through every fold of the wavefolder.
pub fn shards(v: &[f64], x: f32) -> f32 {
    let bias = percent(v, 1).clamp(-1.0, 1.0) * 2.0;
    shards::fold_mix(x, at(v, 2).max(1.0) as f32, 1.0 + at(v, 0) as f32 * 0.1, bias)
}

/// A drum hit through the transient shaper, `n` points over `seconds`: its
/// envelope going in, and coming out of the high band's shaper.
pub fn impact_hit(v: &[f64], seconds: f32, n: usize) -> Vec<(f32, f32)> {
    let rate = n.max(2) as f32 / seconds.max(0.001);
    let ms = |ms: f32| impact::one_pole_ms(ms, rate);
    let (fast, rise, fall) = (ms(impact::FAST_RELEASE_MS), ms(impact::SLOW_ATTACK_MS), ms(impact::SLOW_RELEASE_MS));
    let lean = |id: usize| (at(v, id) as f32 / 50.0 - 1.0).clamp(-1.0, 1.0);
    let punch = 0.25 + percent(v, 2) * 3.75;
    let (mut peak, mut reference) = (0.0, 0.0);
    let start = seconds * 0.08;
    (0..n)
        .map(|i| {
            let t = i as f32 / rate - start;
            let x = if t < 0.0 { 0.0 } else { 0.5 * (-t / 0.09).exp() + 0.12 * (-t / 0.5).exp() };
            let p = impact::follow(&mut peak, x, 1.0, fast);
            let r = impact::follow(&mut reference, p, rise, fall);
            let wet = x * impact::band_gain(p, r, lean(0), lean(1) * 0.4, punch);
            (x, lerp(x, wet, percent(v, 4)))
        })
        .collect()
}

/// How many lanes the matrix mutator routes between.
pub const MUTATOR_LANES: usize = matrix_mutator::LANES;

/// The gain from lane `from` into lane `to`, as the loop applies it: every
/// crosspoint scaled so that the matrix can never add up to more than one.
pub fn mutator_gain(v: &[f64], from: usize, to: usize) -> f32 {
    let cell = |to: usize, from: usize| percent(v, to * MUTATOR_LANES + from);
    let row = |to: usize| (0..MUTATOR_LANES).map(|from| cell(to, from).abs()).sum::<f32>();
    let largest = (0..MUTATOR_LANES).map(row).fold(1.0f32, f32::max);
    cell(to, from) / largest * percent(v, MUTATOR_LANES * MUTATOR_LANES)
}

/// Where the `n`th grain is put, without its scatter: pan and spectral lean,
/// each -1..1.
pub fn grain_place(v: &[f64], n: u64) -> (f32, f32) {
    let p = ((n % 100_000) as f32 * grain_constellation::GOLDEN).fract();
    grain_constellation::pattern_pos(at(v, 4).max(0.0) as usize, p)
}

/// The figure the grains walk, at `p` (0..1) along it: pan and spectral lean.
pub fn grain_figure(v: &[f64], p: f32) -> (f32, f32) {
    grain_constellation::pattern_pos(at(v, 4).max(0.0) as usize, p)
}

/// How long a frozen bin rings (seconds to fall to a third), `position` 0 at
/// the bottom of the spectrum and 1 at the top.
pub fn memory_seconds(v: &[f64], position: f32) -> f32 {
    crate::spectral_memory::ring_seconds(at(v, 1) as f32, position)
}

/// How many bands the mimic has.
pub const MIMIC_BANDS: usize = mimic::BANDS;

/// The centre of the mimic's band `band`, in Hz.
pub fn mimic_hz(band: usize) -> f32 {
    mimic::LOW_HZ * (mimic::HIGH_HZ / mimic::LOW_HZ).powf(band as f32 / (MIMIC_BANDS - 1) as f32)
}

/// Which of the mimic's bands are heard.
pub fn mimic_heard(v: &[f64]) -> [bool; MIMIC_BANDS] {
    let bands = (at(v, 0).round() as usize).clamp(4, MIMIC_BANDS);
    let mut heard = [false; MIMIC_BANDS];
    for b in 0..bands {
        heard[b * (MIMIC_BANDS - 1) / (bands - 1)] = true;
    }
    heard
}

/// The (fractional) band whose level drives the mimic's band `band`.
pub fn mimic_source(v: &[f64], band: usize) -> f32 {
    let octaves = (mimic::HIGH_HZ / mimic::LOW_HZ).log2();
    let per_band = octaves / (MIMIC_BANDS - 1) as f32;
    (band as f32 - at(v, 1) as f32 / 12.0 / per_band).clamp(0.0, (MIMIC_BANDS - 1) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{self, run_mono, sine, tone, RATE};

    /// `effect`'s defaults with some values changed.
    fn with(effect: &str, changes: &[(usize, f64)]) -> Vec<f64> {
        let mut v: Vec<f64> = crate::effect(effect).unwrap().params.iter().map(|p| p.default).collect();
        for (id, x) in changes {
            v[*id] = *x;
        }
        v
    }

    /// The gain of a quiet tone through the real effect, in dB.
    fn measured(effect: &str, v: &[f64], hz: f64) -> f32 {
        let (mut control, mut audio) = crate::create(effect, RATE as f64, testkit::BLOCK, 1).unwrap();
        for (id, x) in v.iter().enumerate() {
            let _ = control.set_param(id as u32, *x);
        }
        let _ = run_mono(audio.as_mut(), &vec![0.0; 24_000]);
        let out = run_mono(audio.as_mut(), &sine(hz, 0.001, 48_000));
        testkit::db(tone(&out[24_000..], hz, RATE) / 0.001)
    }

    #[test]
    fn the_equalizer_curve_is_what_the_equalizer_does() {
        let v = with("equalizer", &[(0, 60.0), (2, 6.0), (4, -9.0), (5, 3.0), (7, 8.0), (13, -5.0), (15, -3.0)]);
        let curve = equalizer(&v, RATE);
        for hz in [40.0, 100.0, 250.0, 1_000.0, 3_000.0, 12_000.0] {
            let (drawn, real) = (curve.db(hz), measured("equalizer", &v, hz));
            assert!((drawn - real).abs() < 0.2, "{hz} Hz: drawn {drawn:.2} dB, measured {real:.2} dB");
        }
        assert!(curve.band_db(3, 1_000.0) > 7.9, "bell 2 on its own");
    }

    #[test]
    fn the_ladder_curve_is_what_the_ladder_does() {
        for morph in [0.0, 100.0 / 3.0, 200.0 / 3.0, 100.0] {
            let v = with("morphing-ladder", &[(1, 40.0), (2, morph), (3, 0.0), (5, 100.0)]);
            for hz in [200.0, 700.0, 1_500.0, 5_000.0] {
                let (drawn, real) = (ladder_db(&v, hz, RATE as f64), measured("morphing-ladder", &v, hz));
                assert!((drawn - real).abs() < 0.5, "morph {morph:.0}, {hz} Hz: drawn {drawn:.2}, measured {real:.2}");
            }
        }
    }

    #[test]
    fn the_phaser_curve_is_what_the_phaser_does() {
        // No depth: the sweep stands still and can be measured.
        let v = with("phaser", &[(1, 0.0)]);
        assert_eq!(phaser_hz(&v, 0, 0.3).round(), 800.0);
        for hz in [200.0, 500.0, 900.0, 2_500.0] {
            let (drawn, real) = (phaser_db(&v, 800.0, hz, RATE as f64), measured("phaser", &v, hz));
            assert!((drawn - real).abs() < 0.3, "{hz} Hz: drawn {drawn:.2} dB, measured {real:.2} dB");
        }
    }

    #[test]
    fn the_amp_tone_is_what_the_cabinet_does() {
        let (boxed, open) = (with("amp", &[(1, 0.0), (0, 0.0)]), with("amp", &[(1, 0.0), (0, 0.0), (7, 0.0)]));
        for hz in [60.0, 400.0, 2_800.0, 9_000.0] {
            let drawn = amp_tone(&boxed, RATE).db(hz) - amp_tone(&open, RATE).db(hz);
            let real = measured("amp", &boxed, hz) - measured("amp", &open, hz);
            assert!((drawn - real).abs() < 0.5, "{hz} Hz: drawn {drawn:.2} dB, measured {real:.2} dB");
        }
    }

    #[test]
    fn dynamics_curves_bend_where_they_say() {
        let v = with("compressor", &[(0, -20.0), (1, 4.0), (4, 0.0)]);
        assert_eq!(compressor(&v, -30.0), -30.0);
        assert!((compressor(&v, 0.0) + 15.0).abs() < 1e-3, "20 dB over at 4:1 leaves 5");
        assert!((compressor_out(&with("compressor", &[(7, 0.0)]), -3.0) + 3.0).abs() < 1e-3, "mix 0 is the input");
        let v = with("limiter", &[(0, 6.0), (1, -1.0)]);
        assert_eq!((limiter(&v, -20.0), limiter(&v, 0.0)), (-14.0, -1.0));
        assert_eq!(gate_levels(&with("noise-gate", &[])), (-45.0, -51.0));
    }

    #[test]
    fn shapes_are_finite_and_rest_at_zero() {
        type Shape = fn(&[f64], f32) -> f32;
        let shapes: [(&str, Shape); 4] = [("drive", drive), ("amp", amp), ("variable-tape", tape), ("shards", shards)];
        for (name, f) in shapes {
            let v = with(name, &[]);
            assert!(f(&v, 0.0).abs() < 1e-6, "{name} keeps silence silent");
            assert!((-50..=50).all(|i| f(&v, i as f32 / 25.0).is_finite()), "{name}");
        }
        for kind in 0..4 {
            let v = with("drive", &[(0, kind as f64), (1, 100.0)]);
            assert!((-50..=50).all(|i| drive(&v, i as f32 / 25.0).abs() < 2.0), "type {kind} is bounded");
        }
    }

    #[test]
    fn modulation_stays_inside_its_range() {
        let v = with("chorus", &[(1, 100.0)]);
        for i in 0..64 {
            let p = i as f32 / 64.0;
            assert!((7.0..=17.0).contains(&chorus_delay_ms(&v, 0, 0, p)), "12 ms, five either way");
            let (low, high) = tremolo_gain(&with("tremolo", &[(1, 100.0)]), 0, p);
            assert!(low == high && (0.0..=1.0).contains(&low));
            assert!(comb_delay_ms(&with("infinity-comb", &[]), 1, p) >= 0.0);
        }
        let (low, high) = tremolo_gain(&with("tremolo", &[(1, 100.0), (2, 3.0)]), 0, 0.0);
        assert_eq!((low, high), (1.0, 0.0), "Harmonic: one up while the other is down");
    }

    #[test]
    fn a_hit_is_sharpened_by_attack_and_left_alone_at_centre() {
        let hit = impact_hit(&with("impact", &[(4, 100.0)]), 0.4, 200);
        assert!(hit.iter().all(|(x, y)| (x - y).abs() < 1e-6), "both at centre");
        let peak = |v: &[f64]| impact_hit(v, 0.4, 200).iter().fold(0.0f32, |m, (_, y)| m.max(*y));
        let plain = peak(&with("impact", &[(4, 100.0)]));
        assert!(peak(&with("impact", &[(0, 90.0), (4, 100.0)])) > plain * 1.5);
        assert!(peak(&with("impact", &[(0, 10.0), (4, 100.0)])) < plain * 0.9);
    }

    #[test]
    fn the_mutator_never_adds_up_to_more_than_its_feedback() {
        let v = with("matrix-mutator", &(0..16).map(|i| (i, 100.0)).chain([(16, 80.0)]).collect::<Vec<_>>());
        for to in 0..MUTATOR_LANES {
            let sum: f32 = (0..MUTATOR_LANES).map(|from| mutator_gain(&v, from, to)).sum();
            assert!((sum - 0.8).abs() < 1e-5, "lane {to}: {sum}");
        }
    }

    #[test]
    fn the_tables_come_through() {
        assert_eq!(tesseract_taps(&with("tesseract-delay", &[])).map(|t| t.0), [375.0, 562.5, 843.75, 1265.625]);
        assert_eq!(prism_chord(&with("prism-shifter", &[(6, 2.0)])), &[4, 7]);
        let room = membrane_lines_ms(&with("membrane-reverb", &[(0, 0.0)]));
        let hall = membrane_lines_ms(&with("membrane-reverb", &[(0, 67.0)]));
        assert!(room.iter().zip(hall).all(|(r, h)| h > r * 2.0), "a cathedral is bigger than a room");
        assert!(membrane_loop_gain(&with("membrane-reverb", &[(4, 1.0)])) == 1.0, "frozen, nothing is lost");
        assert_eq!(mimic_heard(&with("mimic", &[])).iter().filter(|h| **h).count(), 16);
        assert_eq!(mimic_heard(&with("mimic", &[(0, 4.0)])).iter().filter(|h| **h).count(), 4);
        assert!((mimic_source(&with("mimic", &[]), 7) - 7.0).abs() < 1e-6);
        assert!(
            memory_seconds(&with("spectral-memory", &[]), 1.0) < memory_seconds(&with("spectral-memory", &[]), 0.0)
        );
        assert!((0..500).all(|n| {
            let (x, y) = grain_place(&with("grain-constellation", &[]), n);
            x.abs() <= 1.0 && y.abs() <= 1.0
        }));
    }

    #[test]
    fn every_curve_survives_an_empty_table() {
        // A plugin of another version may show fewer parameters.
        assert!(equalizer(&[], RATE).db(1_000.0).is_finite());
        assert!(amp_tone(&[], RATE).db(1_000.0).is_finite() && amp(&[], 0.5).is_finite());
        assert!(comb_db(&[], 0.0, 1_000.0, 48_000.0).is_finite() && ladder_db(&[], 1_000.0, 48_000.0).is_finite());
        assert!(phaser_db(&[], 800.0, 1_000.0, 48_000.0).is_finite() && drive(&[], 0.5).is_finite());
        assert!(orbit(&[], 1.0).iter().all(|x| x.is_finite()) && impact_hit(&[], 0.4, 32).len() == 32);
    }
}
