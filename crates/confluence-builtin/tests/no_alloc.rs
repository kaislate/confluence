//! Proves a built-in effect's process path never allocates. `AllocDisabler`
//! only exists in debug builds, so this file is compiled there only.
#![cfg(debug_assertions)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use confluence_builtin::create;
use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::BusIo;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

/// Warms up `rounds` blocks, then checks that `rounds` more never allocate. A
/// loud 110 Hz sawtooth plays, so every detector and shaper has work to do.
fn no_alloc_after_warmup(name: &str, params: &[(u32, f64)], rounds: usize) {
    let (mut instance, mut processor) = create(name, 48_000.0, 256, 2).unwrap();
    for (id, value) in params {
        instance.set_param(*id, *value).unwrap();
    }
    let mut sends = PlanarBuffer::new(2, 256);
    for c in 0..2 {
        for (n, x) in sends.channel_mut(c).iter_mut().enumerate() {
            *x = (n as f32 * 110.0 / 48_000.0).fract() * 1.6 - 0.8;
        }
    }
    let mut returns = PlanarBuffer::new(2, 256);
    for _ in 0..rounds {
        processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
    }
    assert_no_alloc(|| {
        for _ in 0..rounds {
            processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
        }
    });
    processor.stop();
}

#[test]
fn prism_process_does_not_allocate() {
    // Move away from every default so the shifting, formant and harmony paths run.
    no_alloc_after_warmup("prism-shifter", &[(0, 7.0), (3, 80.0), (5, 60.0)], 32);
}

#[test]
fn membrane_process_does_not_allocate() {
    // Away from the defaults: morphing, bloom and a frozen tail all run.
    no_alloc_after_warmup("membrane-reverb", &[(0, 70.0), (1, 0.0), (2, 80.0), (4, 1.0), (5, 60.0), (6, 40.0)], 32);
}

#[test]
fn tesseract_process_does_not_allocate() {
    // A pitched tap with cross-feedback and a deja vu re-time.
    no_alloc_after_warmup("tesseract-delay", &[(0, 200.0), (2, 80.0), (3, 60.0), (5, 7.0), (6, 50.0)], 32);
}

#[test]
fn orbit_process_does_not_allocate() {
    // Doppler and air absorption on a fast orbit.
    no_alloc_after_warmup("orbit-spatial", &[(0, 0.5), (1, 5.0), (3, 100.0), (4, 80.0)], 32);
}

#[test]
fn infinity_comb_process_does_not_allocate() {
    // A deep sweep with feedback and the whole comb bank ringing.
    no_alloc_after_warmup("infinity-comb", &[(0, 2.0), (1, 90.0), (3, 85.0), (5, 8.0), (6, 80.0), (8, 100.0)], 32);
}

#[test]
fn choir_of_one_process_does_not_allocate() {
    // All eight voices, drifting, formant-shaped and spread.
    no_alloc_after_warmup("choir-of-one", &[(1, 90.0), (2, 90.0), (3, 100.0), (4, 3.0)], 32);
}

#[test]
fn morphing_ladder_process_does_not_allocate() {
    // A bent, driven ladder morphing toward the notch.
    no_alloc_after_warmup("morphing-ladder", &[(0, 5_000.0), (1, 95.0), (2, 80.0), (3, 90.0), (4, 80.0)], 32);
}

#[test]
fn variable_tape_process_does_not_allocate() {
    // Saturated, wobbling and mid motor-stop.
    no_alloc_after_warmup(
        "variable-tape",
        &[(0, 100.0), (1, 60.0), (2, 80.0), (3, 70.0), (4, 300.0), (5, 1.0), (6, 80.0), (7, 100.0), (8, 6.0)],
        32,
    );
}

#[test]
fn shards_process_does_not_allocate() {
    // All eight fold stages with the spectral scatter fully open.
    no_alloc_after_warmup("shards", &[(0, 80.0), (1, 60.0), (2, 8.0), (3, 100.0), (4, 30.0)], 32);
}

#[test]
fn impact_process_does_not_allocate() {
    // A full hit and body shape with a punchy follower.
    no_alloc_after_warmup("impact", &[(0, 90.0), (1, 70.0), (2, 90.0), (3, 3_000.0)], 32);
}

#[test]
fn matrix_mutator_process_does_not_allocate() {
    // Every crosspoint open, a hot feedback loop and a wet-only output.
    no_alloc_after_warmup(
        "matrix-mutator",
        &[(0, 80.0), (1, -60.0), (4, 70.0), (7, 40.0), (10, -30.0), (13, 90.0), (16, 90.0), (17, 100.0)],
        32,
    );
}

#[test]
fn grain_constellation_process_does_not_allocate() {
    // Dense grains spawning, pitched, tilted and scattered across the field.
    no_alloc_after_warmup(
        "grain-constellation",
        &[(0, 200.0), (1, 120.0), (2, 7.0), (3, 60.0), (4, 2.0), (5, 80.0)],
        32,
    );
}

#[test]
fn spectral_memory_process_does_not_allocate() {
    // Frozen, blurred and holographic, so every frame path runs.
    no_alloc_after_warmup("spectral-memory", &[(0, 1.0), (1, 70.0), (2, 80.0), (3, 90.0)], 32);
}

#[test]
fn mimic_process_does_not_allocate() {
    // A full bank with the formant shifted and a fast envelope.
    no_alloc_after_warmup("mimic", &[(0, 12.0), (1, 7.0), (2, 5.0), (3, 120.0)], 32);
}

#[test]
fn equalizer_process_does_not_allocate() {
    // Every band working.
    no_alloc_after_warmup(
        "equalizer",
        &[(0, 80.0), (2, 6.0), (4, -9.0), (7, 12.0), (10, 3.0), (13, -6.0), (14, 9_000.0)],
        64,
    );
}

#[test]
fn compressor_process_does_not_allocate() {
    // Deep in compression, with the detector filtered.
    no_alloc_after_warmup("compressor", &[(0, -50.0), (1, 12.0), (4, 12.0), (6, 200.0), (7, 70.0)], 64);
}

#[test]
fn noise_gate_process_does_not_allocate() {
    // Opening and closing around the threshold.
    no_alloc_after_warmup("noise-gate", &[(0, -6.0), (3, 0.0), (4, 5.0)], 64);
}

#[test]
fn limiter_process_does_not_allocate() {
    // Driven far into the ceiling.
    no_alloc_after_warmup("limiter", &[(0, 24.0), (1, -6.0), (2, 5.0)], 64);
}

#[test]
fn drive_process_does_not_allocate() {
    // Folding hard, tightened and mixed.
    no_alloc_after_warmup("drive", &[(0, 3.0), (1, 90.0), (3, 200.0), (4, 60.0)], 64);
}

#[test]
fn chorus_process_does_not_allocate() {
    // Four voices with feedback.
    no_alloc_after_warmup("chorus", &[(0, 5.0), (1, 100.0), (2, 2.0), (3, 4.0), (5, 80.0)], 64);
}

#[test]
fn phaser_process_does_not_allocate() {
    // All twelve stages, resonant.
    no_alloc_after_warmup("phaser", &[(0, 5.0), (3, 5.0), (4, 90.0), (5, 100.0)], 64);
}

#[test]
fn tremolo_process_does_not_allocate() {
    // The harmonic shape, split in stereo.
    no_alloc_after_warmup("tremolo", &[(1, 100.0), (2, 3.0), (3, 180.0)], 64);
}

#[test]
fn amp_process_does_not_allocate() {
    // The heaviest voicing into a cabinet.
    no_alloc_after_warmup("amp", &[(0, 3.0), (1, 100.0), (6, 80.0), (7, 3.0)], 64);
}

#[test]
fn tuner_process_does_not_allocate() {
    // Tuning while muted: whole analyses run and are published.
    no_alloc_after_warmup("tuner", &[(0, 1.0), (1, 442.0)], 64);
}
