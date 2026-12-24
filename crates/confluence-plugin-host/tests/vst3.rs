//! VST3 handling without a real plugin: clean refusals and, ignored by
//! default, a run against a plugin installed on this machine.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use confluence_core::buffer::PlanarBuffer;
use confluence_core::processor::BusIo;
use confluence_plugin_host::{PluginThread, Source};

#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn temp(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("confluence-vst3-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_broken_vst3_file_is_refused_cleanly() {
    let root = temp("broken");
    let file = root.join("Broken.vst3");
    std::fs::write(&file, b"this is not a plugin").unwrap();
    let error = confluence_plugin_host::describe(&file).unwrap_err();
    assert!(error.contains("could not be loaded") || error.contains("not a VST3 plugin"), "{error}");
    // The plugin thread refuses it the same way, and stays usable.
    let thread = PluginThread::start().unwrap();
    let error = thread
        .load(Source::File(file.clone()), "00000000000000000000000000000000", 48_000.0, 64, 2)
        .map(|_| ())
        .unwrap_err();
    assert!(error.contains("could not be loaded") || error.contains("not a VST3 plugin"), "{error}");
    drop(thread);
    std::fs::remove_dir_all(root).unwrap();
}

/// Runs a real plugin: set `CONFLUENCE_VST3_PLUGIN` to a `.vst3` bundle (or
/// module file) and run with `--ignored`.
#[test]
#[ignore = "needs a real VST3 plugin: set CONFLUENCE_VST3_PLUGIN"]
fn a_real_vst3_plugin_loads_processes_and_round_trips_state() {
    let Ok(path) = std::env::var("CONFLUENCE_VST3_PLUGIN") else { return };
    let path = PathBuf::from(path);
    let plugins = confluence_plugin_host::describe(&path).unwrap();
    assert!(!plugins.is_empty(), "no plugin class in {}", path.display());
    let info = &plugins.first().unwrap().info;
    let thread = PluginThread::start().unwrap();
    let (mut link, mut processor) = thread.load(Source::File(path.clone()), &info.id, 48_000.0, 64, 2).unwrap();
    assert_eq!(link.info().id, info.id);
    let mut sends = PlanarBuffer::new(2, 64);
    let mut returns = PlanarBuffer::new(2, 64);
    sends.channel_mut(0).fill(0.1);
    sends.channel_mut(1).fill(0.1);
    assert_no_alloc::assert_no_alloc(|| {
        processor.midi(&[0x90, 60, 100]);
        processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
        processor.midi(&[0x80, 60, 0]);
        processor.process(BusIo::new(&sends, 0, &mut returns, 0, 2)).unwrap();
    });
    assert!(link.params().iter().all(|p| !p.text.is_empty() || !p.name.is_empty()));
    let saved = link.save_state().unwrap();
    assert!(!saved.is_empty());
    link.load_state(&saved).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while link.texts_pending() && Instant::now() < deadline {
        link.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    if link.has_editor() {
        link.show_editor("Confluence VST3 test").unwrap();
        assert!(link.editor_open());
        std::thread::sleep(Duration::from_millis(100));
        link.hide_editor();
        assert!(!link.editor_open());
    }
    processor.stop();
    thread.reclaim(processor);
    drop(link);
}
