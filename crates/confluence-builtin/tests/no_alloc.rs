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

#[test]
fn prism_process_does_not_allocate() {
    let (mut instance, mut processor) = create("prism-shifter", 48_000.0, 256, 2).unwrap();
    // Move away from every default so the shifting, formant and harmony paths run.
    instance.set_param(0, 7.0).unwrap();
    instance.set_param(3, 80.0).unwrap();
    instance.set_param(5, 60.0).unwrap();
    let sends = PlanarBuffer::new(2, 256);
    let mut returns = PlanarBuffer::new(2, 256);
    // Warm up: the first frames prime the STFT and the latch.
    for _ in 0..32 {
        processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
    }
    assert_no_alloc(|| {
        for _ in 0..32 {
            processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
        }
    });
    processor.stop();
}
