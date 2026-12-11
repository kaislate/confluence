//! The desk in pictures: renders each screen and finish to
//! `tests/snapshots/*.png`, a visual record of the look.
//!
//! Needs a GPU, so it is `#[ignore]`d by default and run on a workstation:
//!     $env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test shots -- --ignored
//!
//! It is a picture RECORD, not a gate: live meters and motion make two runs
//! differ by pixels, so it never asserts. The committed images are what the
//! desk looked like when they were last generated.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use confluence_api::{Command, DeviceKind, Response};
use confluence_app::gear::skins::Finish;
use egui_kittest::kittest::Queryable;
use support::*;

const LONG: std::time::Duration = std::time::Duration::from_secs(15);

#[test]
#[ignore = "renders with the GPU; run on a workstation"]
fn the_desk_in_pictures() {
    let d = EngineDir::new("shots");
    let _engine = Engine::spawn(&d);
    let mut c = client(&d);
    // Something to look at: a VASIO device and a few routes.
    let r = c.call(Command::AddDevice { kind: DeviceKind::Vasio, name: "1".into() }).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    for (i, o) in [(0u32, 1u32), (1, 0), (0, 0), (1, 1)] {
        let _ = c.call(Command::SetPoint { input: i, output: o, gain_db: -6.0 * o as f32, mute: false, invert: false });
    }

    for (finish, tag) in [(Finish::Graphite, "graphite"), (Finish::Silver, "silver"), (Finish::Broadcast, "broadcast")]
    {
        let mut app = app_for(&d);
        app.set_finish(finish);
        let mut h = harness(app);
        pump_until(&mut h, "Live", LONG, |h| h.query_by_label("Live").is_some());
        // The desk animates, so a frame at a time: `run()` never settles.
        settle(&mut h);
        h.snapshot(format!("matrix-{tag}"));
        h.get_by_label("Devices").click();
        settle(&mut h);
        h.snapshot(format!("devices-{tag}"));
        h.get_by_label("Settings").click();
        settle(&mut h);
        h.snapshot(format!("settings-{tag}"));
        // A record, not a gate: mismatches (live meters, motion) are expected,
        // so the collected errors are drained, never asserted.
        let _errors = h.take_snapshot_results().into_inner();
    }
    let _ = c.call(Command::Shutdown);
}
