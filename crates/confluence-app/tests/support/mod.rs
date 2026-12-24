//! Helpers for UI tests: a real engine in a temp dir, and the app in a headless harness.
#![allow(dead_code)]

use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use confluence_api::{Command, Response, SlotState};
use confluence_app::app::{AppConfig, ConfluenceApp};
use confluence_client::Client;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

/// The workspace root (this crate is `crates/confluence-app`).
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `target/debug`: where cargo puts the engine and the test plugin, next to
/// this test's `deps` folder. Honors a custom `CARGO_TARGET_DIR` because it is
/// read from the running executable's own path.
fn debug_dir() -> PathBuf {
    std::env::current_exe().unwrap().parent().and_then(|d| d.parent()).unwrap().to_path_buf()
}

/// Builds the engine and the CLAP test plugin, so a fresh `cargo test
/// --workspace` works without a separate `cargo build --workspace` first - and
/// so a stale `confluence-engine.exe` (built before an API change) is never
/// used by a newer test binary. Runs once per test process; cargo's own
/// target-dir lock serialises the (sequential) test binaries.
fn ensure_binaries() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("cargo"));
        // The same profile as this test binary: under `cargo test --release`,
        // building debug artifacts would leave the very staleness this avoids.
        let mut build: Vec<String> =
            ["build", "-p", "confluence-engine", "-p", "confluence-test-plugin"].iter().map(|s| s.to_string()).collect();
        let dir = debug_dir();
        if dir.file_name().is_some_and(|n| n == "release") {
            build.push("--release".into());
        }
        // ...and the same target, when one was given: target/<triple>/<profile>.
        let mut at = dir.as_path();
        while let Some(parent) = at.parent() {
            if parent.file_name().is_some_and(|n| n == "target") {
                if at != dir {
                    if let Some(triple) = at.file_name().and_then(|n| n.to_str()) {
                        build.push("--target".into());
                        build.push(triple.to_string());
                    }
                }
                break;
            }
            at = parent;
        }
        // Extra arguments (features, say) for a developer who needs them: no
        // crate here has a feature that changes the engine binary today.
        if let Some(extra) = std::env::var_os("CONFLUENCE_TEST_BUILD_ARGS") {
            build.extend(extra.to_string_lossy().split_whitespace().map(str::to_string));
        }
        let out = Process::new(cargo).args(build).current_dir(workspace_root()).output();
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => panic!(
                "building the engine and test plugin failed:\n{}",
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(e) => panic!("cannot run cargo to build the engine and test plugin ({e}): build with `cargo build --workspace` first"),
        }
    });
}

/// `target/debug/confluence-engine.exe`, next to this test's `deps` folder.
pub fn engine_exe() -> PathBuf {
    ensure_binaries();
    let path = debug_dir().join("confluence-engine.exe");
    assert!(path.is_file(), "{} is missing after building the workspace", path.display());
    path
}

/// A pipe name and a temp dir for one test's engine.
pub struct EngineDir {
    pub dir: tempfile::TempDir,
    pub pipe: String,
}

impl EngineDir {
    pub fn new(tag: &str) -> Self {
        confluence_provider_vasio::isolate_for_tests(); // inherited by every engine started from here
        EngineDir { dir: tempfile::tempdir().unwrap(), pipe: format!("confluence-ui-{tag}-{}", std::process::id()) }
    }

    pub fn args(&self) -> Vec<String> {
        vec![
            "--pipe".into(),
            self.pipe.clone(),
            "--journal".into(),
            self.dir.path().join("journal.bin").display().to_string(),
            "--devices".into(),
            self.dir.path().join("devices.json").display().to_string(),
            // Never the user's own identity key.
            "--identity".into(),
            self.dir.path().join("identity.key").display().to_string(),
            // Never the user's own plugins: only what a test puts in this folder.
            "--clap-path".into(),
            self.clap_dir().display().to_string(),
            // Never this PC's MIDI devices (tests inject MIDI over the pipe).
            "--no-midi".into(),
            // Loopback only, any free port, never advertised on the network.
            "--no-net-discovery".into(),
            "--net-bind".into(),
            "127.0.0.1".into(),
            "--net-port".into(),
            "0".into(),
        ]
    }

    /// This test's plugin folder (created on first use).
    pub fn clap_dir(&self) -> PathBuf {
        let d = self.dir.path().join("clap");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    /// Puts the test plugin file (built on demand) in the plugin folder.
    pub fn add_test_plugin(&self) {
        ensure_binaries();
        let dll = debug_dir().join("confluence_test_plugin.dll");
        assert!(dll.is_file(), "{} is missing after building the workspace", dll.display());
        std::fs::copy(dll, self.clap_dir().join("ConfluenceTest.clap")).unwrap();
    }
}

/// An engine process, killed when dropped.
pub struct Engine(Option<Child>);

impl Engine {
    pub fn spawn(d: &EngineDir) -> Engine {
        Self::spawn_with(d, &[])
    }

    /// With more arguments (later ones override `d.args()`).
    pub fn spawn_with(d: &EngineDir, extra: &[&str]) -> Engine {
        let child = Process::new(engine_exe()).args(d.args()).args(extra).stderr(Stdio::null()).spawn().unwrap();
        Engine(Some(child))
    }

    /// It ended by itself.
    pub fn ended(&mut self) -> bool {
        self.0.as_mut().is_none_or(|c| matches!(c.try_wait(), Ok(Some(_))))
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Shuts down whatever engine serves the pipe (one the GUI started has no handle here).
pub struct ShutdownOnDrop(pub String);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        if let Ok(mut c) = Client::connect(&self.0, Duration::from_millis(500)) {
            let _ = c.call(Command::Shutdown);
        }
    }
}

pub fn client(d: &EngineDir) -> Client {
    Client::connect(&d.pipe, Duration::from_secs(10)).unwrap()
}

pub fn slots(c: &mut Client) -> Vec<SlotState> {
    match c.call(Command::ListSlots).unwrap() {
        Response::Slots(s) => s,
        other => panic!("{other:?}"),
    }
}

pub fn app_for(d: &EngineDir) -> ConfluenceApp {
    app_with_skin(d, None)
}

pub fn app_with_skin(d: &EngineDir, skin: Option<PathBuf>) -> ConfluenceApp {
    ConfluenceApp::new(AppConfig { pipe: d.pipe.clone(), engine_exe: engine_exe(), engine_args: d.args(), skin })
}

pub fn harness(app: ConfluenceApp) -> Harness<'static, ConfluenceApp> {
    harness_sized(app, 1200.0, 800.0)
}

/// One frame as eframe runs it: `logic`, then `ui`.
fn frame(ui: &mut eframe::egui::Ui, app: &mut ConfluenceApp) {
    let ctx = ui.ctx().clone();
    // Pictures are lit, as the window is.
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        confluence_app::gear::lit::enable(&ctx, eframe::egui_wgpu::wgpu::TextureFormat::Rgba8Unorm, 1);
    }
    app.tick(&ctx);
    app.draw(ui);
}

/// A harness with a small window, so the grid scrolls.
pub fn harness_sized(app: ConfluenceApp, w: f32, h: f32) -> Harness<'static, ConfluenceApp> {
    Harness::builder().with_size([w, h]).build_ui_state(frame, app)
}

/// A harness whose frames are 1/60 s apart (the default is 1/4 s, so the
/// clicks of a double-click, a frame per event, would be too far apart).
pub fn harness_fast(app: ConfluenceApp) -> Harness<'static, ConfluenceApp> {
    Harness::builder().with_size([1200.0, 800.0]).with_step_dt(1.0 / 60.0).build_ui_state(frame, app)
}

/// Runs frames until `cond` holds, failing after `timeout`.
pub fn pump_until(
    h: &mut Harness<'static, ConfluenceApp>,
    what: &str,
    timeout: Duration,
    mut cond: impl FnMut(&Harness<'static, ConfluenceApp>) -> bool,
) {
    let start = Instant::now();
    loop {
        h.step();
        if cond(h) {
            return;
        }
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A few frames, for clicks to be processed.
pub fn settle(h: &mut Harness<'static, ConfluenceApp>) {
    for _ in 0..3 {
        h.step();
    }
}

/// Clicks the widget labelled `label` once it has stopped moving (panels
/// and dialogs animate into place; a busy machine could otherwise click
/// where it was a frame earlier).
pub fn click_when_still(h: &mut Harness<'static, ConfluenceApp>, label: &str) {
    // Ten unchanged frames in a row: two equal frames can come just before an
    // animation starts, and the click would land where the widget was.
    let mut last = h.get_by_label(label).rect();
    let mut still = 0;
    pump_until(h, label, Duration::from_secs(15), |h| {
        let now = h.get_by_label(label).rect();
        still = if now == last { still + 1 } else { 0 };
        last = now;
        still >= 10
    });
    h.get_by_label(label).click();
}

/// Opens one of the rail's tools from its menu.
pub fn open_tool(h: &mut Harness<'static, ConfluenceApp>, label: &str) {
    h.get_by_label("Tools").click();
    pump_until(h, label, Duration::from_secs(15), |h| h.query_by_label(label).is_some());
    // The menu is measured on its first frame and placed on the next.
    settle(h);
    h.get_by_label(label).click();
    settle(h);
}

/// A minimal 16-bit PCM WAV file.
pub fn write_wav(path: &std::path::Path, rate: u32, frames: usize) {
    let samples: Vec<i16> = (0..frames)
        .map(|i| {
            // A decaying tone, so its waveform has a shape.
            let t = i as f32 / frames as f32;
            ((i as f32 * 0.06).sin() * (1.0 - t) * 20_000.0) as i16
        })
        .collect();
    let data = (samples.len() * 2) as u32;
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in &samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}
