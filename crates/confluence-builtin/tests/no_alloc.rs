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

/// Warms up `rounds` blocks, then checks that `rounds` more never allocate.
fn no_alloc_after_warmup(name: &str, params: &[(u32, f64)], rounds: usize) {
    let (mut instance, mut processor) = create(name, 48_000.0, 256, 2).unwrap();
    for (id, value) in params {
        instance.set_param(*id, *value).unwrap();
    }
    let sends = PlanarBuffer::new(2, 256);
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
