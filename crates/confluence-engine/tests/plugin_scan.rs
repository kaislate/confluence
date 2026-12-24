//! Plugin discovery and the load check, run as subprocesses of the real engine
//! binary on the real test-plugin file.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use confluence_engine::plugins::{self, Scanner};

fn engine() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_confluence-engine"))
}

/// `target/debug/confluence_test_plugin.dll`, built by `cargo build --workspace`.
fn test_plugin() -> PathBuf {
    let path = engine().parent().unwrap().join("confluence_test_plugin.dll");
    assert!(path.is_file(), "{} is missing: run `cargo build --workspace` first", path.display());
    path
}

#[test]
fn scanning_the_file_lists_the_test_plugins() {
    let found = plugins::describe(&engine(), &test_plugin()).unwrap();
    let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Confluence Test Gain",
            "Confluence Test Crash",
            "Confluence Test Exit",
            "Confluence Test Plain",
            "Confluence Test Echo",
            "Confluence Test Stuck",
            "Confluence Test Synth",
            "Confluence Test Raw Synth"
        ]
    );
    assert!(found.iter().all(|p| p.vendor == "Confluence" && p.path.ends_with("confluence_test_plugin.dll")));
}

#[test]
fn the_load_check_passes_a_good_plugin_and_catches_a_crashing_one() {
    let file = test_plugin();
    plugins::check(&engine(), &file, "dev.confluence.test.gain", 48_000.0, 256).unwrap();
    let err = plugins::check(&engine(), &file, "dev.confluence.test.crash", 48_000.0, 256).unwrap_err();
    assert!(err.contains("crashed while loading; it was not loaded"), "{err}");
    // Ending the process "successfully" during the check is not a pass.
    let err = plugins::check(&engine(), &file, "dev.confluence.test.exit", 48_000.0, 256).unwrap_err();
    assert!(err.contains("it was not loaded"), "{err}");
    let err = plugins::check(&engine(), &file, "no.such.plugin", 48_000.0, 256).unwrap_err();
    assert!(err.contains("has no plugin no.such.plugin"), "{err}");
}

#[test]
fn the_scanner_finds_clap_files_and_vst3_bundles_and_lists_bad_ones() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("Vendor");
    std::fs::create_dir(&sub).unwrap();
    std::fs::copy(test_plugin(), sub.join("Test.clap")).unwrap();
    std::fs::write(dir.path().join("bad.clap"), b"not a plugin").unwrap();
    std::fs::write(dir.path().join("readme.txt"), b"ignored").unwrap();
    // A bundle is one plugin entry; this one has no binary, so it is listed as bad.
    let broken = dir.path().join("Broken.vst3");
    std::fs::create_dir_all(broken.join("Contents").join("x86_64-win")).unwrap();
    let scanner = Scanner::start(engine(), vec![dir.path().to_path_buf()]);
    let deadline = Instant::now() + Duration::from_secs(30);
    let (found, bad) = loop {
        let (found, bad) = scanner.list();
        if found.len() == 6 && bad.len() == 2 {
            break (found, bad);
        }
        assert!(Instant::now() < deadline, "scan did not finish: {found:?} {bad:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(found[0].name, "Confluence Test Crash", "sorted by name");
    assert!(bad.iter().any(|(path, _)| path.ends_with("bad.clap")), "{bad:?}");
    assert!(bad.iter().any(|(path, _)| path.ends_with("Broken.vst3")), "{bad:?}");
}

#[test]
fn default_folders_follow_clap_and_vst3_paths() {
    std::env::set_var("CLAP_PATH", r"C:\one;C:\two");
    std::env::set_var("VST3_PATH", r"C:\three");
    let dirs = plugins::default_dirs();
    assert!(dirs.contains(&PathBuf::from(r"C:\one")) && dirs.contains(&PathBuf::from(r"C:\two")), "{dirs:?}");
    assert!(dirs.contains(&PathBuf::from(r"C:\three")), "{dirs:?}");
    assert!(dirs.iter().any(|d| d.ends_with(r"Common Files\CLAP") || d.ends_with("CLAP")), "{dirs:?}");
    assert!(dirs.iter().any(|d| d.ends_with(r"Common Files\VST3") || d.ends_with("VST3")), "{dirs:?}");
}

/// Scans real VST3 bundles: set `CONFLUENCE_VST3_DIR` to a folder of them (a
/// vendor folder is enough) and run with `--ignored`.
#[test]
#[ignore = "needs installed VST3 plugins: set CONFLUENCE_VST3_DIR"]
fn the_scanner_lists_real_vst3_bundles() {
    let Ok(dir) = std::env::var("CONFLUENCE_VST3_DIR") else { return };
    let scanner = Scanner::start(engine(), vec![PathBuf::from(dir)]);
    let deadline = Instant::now() + Duration::from_secs(120);
    let found = loop {
        let (found, bad) = scanner.list();
        if !found.is_empty() {
            break found;
        }
        assert!(Instant::now() < deadline, "no VST3 plugin found: {bad:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(found.iter().all(|p| p.path.ends_with(".vst3") && p.id.len() == 32), "{found:?}");
    assert!(found.iter().any(|p| !p.name.is_empty()));
}
