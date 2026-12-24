//! What the everyday effects' tests share: signals, measurements and the
//! rules every effect must hold on the audio thread.

use std::f64::consts::TAU;
use std::sync::Arc;

use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::{BusIo, Processor};

use crate::params::ParamValues;
use crate::BuiltinParts;

pub(crate) const RATE: f32 = 48_000.0;
pub(crate) const BLOCK: usize = 256;

/// Every channel of `input` through `p`, `block` frames at a time.
pub(crate) fn run(p: &mut dyn Processor, input: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
    let (channels, frames) = (input.len(), input[0].len());
    let mut out = vec![Vec::with_capacity(frames); channels];
    let mut sends = PlanarBuffer::new(channels, block);
    let mut rets = PlanarBuffer::new(channels, block);
    let mut at = 0;
    while at < frames {
        let n = block.min(frames - at);
        sends.set_frames(n);
        rets.set_frames(n);
        for (c, x) in input.iter().enumerate() {
            sends.channel_mut(c).copy_from_slice(&x[at..at + n]);
        }
        p.process(BusIo::new(&sends, 0, &mut rets, 0, channels)).unwrap();
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(rets.channel(c));
        }
        at += n;
    }
    out
}

/// One channel through `p`.
pub(crate) fn run_mono(p: &mut dyn Processor, input: &[f32]) -> Vec<f32> {
    run(p, &[input.to_vec()], BLOCK).remove(0)
}

/// Sets several parameters.
pub(crate) fn set(values: &Arc<ParamValues>, settings: &[(u32, f64)]) {
    for (id, v) in settings {
        values.set(*id, *v).unwrap();
    }
}

pub(crate) fn sine_at(hz: f64, amp: f32, n: usize, rate: f32) -> Vec<f32> {
    (0..n).map(|i| (TAU * hz * i as f64 / rate as f64).sin() as f32 * amp).collect()
}

pub(crate) fn sine(hz: f64, amp: f32, n: usize) -> Vec<f32> {
    sine_at(hz, amp, n, RATE)
}

pub(crate) fn noise(n: usize) -> Vec<f32> {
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

pub(crate) fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

pub(crate) fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt() as f32
}

pub(crate) fn db(gain: f32) -> f32 {
    20.0 * gain.max(1.0e-9).log10()
}

/// The amplitude of the sine at `hz` in `x` (Hann-windowed, so other tones a
/// few cycles away do not leak in).
pub(crate) fn tone(x: &[f32], hz: f64, rate: f32) -> f32 {
    let n = x.len() as f64;
    let (mut re, mut im, mut sum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / n).cos();
        let p = TAU * hz * i as f64 / rate as f64;
        re += *v as f64 * w * p.cos();
        im += *v as f64 * w * p.sin();
        sum += w;
    }
    (2.0 * re.hypot(im) / sum) as f32
}

/// The settled gain of `p` at `hz` in dB, for a quiet tone.
pub(crate) fn gain_at(p: &mut dyn Processor, hz: f64) -> f32 {
    let input = sine(hz, 0.1, 24_000);
    let out = run_mono(p, &input);
    db(tone(&out[12_000..], hz, RATE) / 0.1)
}

/// The rules of the audio thread, checked with `settings` at once: silence
/// stays silent, loud noise comes out finite and under `limit`, what was
/// ringing dies away, non-finite input does no lasting harm, and any channel
/// count, rate and block size works.
pub(crate) fn holds_the_rules(make: fn(f64, usize, usize) -> BuiltinParts, settings: &[(u32, f64)], limit: f32) {
    let make = |rate: f64, block: usize, channels: usize| {
        let (mut instance, p) = make(rate, block, channels);
        for (id, v) in settings {
            instance.set_param(*id, *v).unwrap();
        }
        p
    };
    let mut p = make(RATE as f64, BLOCK, 2);
    let quiet = vec![vec![0.0f32; 24_000]; 2];
    for ch in run(&mut *p, &quiet, BLOCK) {
        assert_eq!(peak(&ch), 0.0, "silence in, silence out");
    }

    let loud: Vec<f32> = noise(24_000).iter().map(|x| x * 4.0).collect();
    let out = run(&mut *p, &[loud.clone(), loud.clone()], BLOCK);
    for ch in &out {
        assert!(ch.iter().all(|x| x.is_finite()), "loud noise stays finite");
        assert!(peak(ch) < limit, "loud noise comes out at {}", peak(ch));
    }
    let tail = run(&mut *p, &vec![vec![0.0; 96_000]; 2], BLOCK);
    let late = peak(&tail[0][88_000..]);
    assert!(late < 1.0e-5, "the tail still rings at {late}");

    let mut bad: Vec<f32> = noise(12_000);
    for (i, x) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN].into_iter().enumerate() {
        bad[100 + i * 50] = x;
    }
    let out = run(&mut *p, &[bad.clone(), bad], BLOCK);
    assert!(out.iter().flatten().all(|x| x.is_finite()), "no NaN or infinity escapes");
    // A fresh instance and the poisoned one agree again once it has died away.
    run(&mut *p, &vec![vec![0.0; 144_000]; 2], BLOCK);
    let out = run(&mut *p, &[loud.clone(), loud.clone()], BLOCK);
    assert!(out.iter().flatten().all(|x| x.is_finite()) && peak(&out[0]) < limit, "it recovers");

    for (rate, block, channels) in [(8_000.0, 7, 1), (48_000.0, 512, 8), (192_000.0, 64, 1), (44_100.0, 1, 3)] {
        let mut p = make(rate, block, channels);
        let input: Vec<Vec<f32>> = (0..channels).map(|_| noise(4_800)).collect();
        for (c, ch) in run(&mut *p, &input, block).iter().enumerate() {
            assert!(ch.iter().all(|x| x.is_finite()), "{rate} Hz, channel {c}");
            assert!(peak(ch) < limit, "{rate} Hz, channel {c}: {}", peak(ch));
        }
    }
}

/// A saved state restores every setting into a fresh instance.
pub(crate) fn state_round_trips(make: fn(f64, usize, usize) -> BuiltinParts, settings: &[(u32, f64)]) {
    let (mut one, _p) = make(RATE as f64, BLOCK, 2);
    for (id, v) in settings {
        one.set_param(*id, *v).unwrap();
    }
    let (mut two, _q) = make(RATE as f64, BLOCK, 2);
    assert_ne!(two.params(), one.params(), "the settings differ from the defaults");
    two.load_state(&one.save_state()).unwrap();
    assert_eq!(two.params(), one.params());
    assert!(two.load_state(b"junk").is_err());
}
