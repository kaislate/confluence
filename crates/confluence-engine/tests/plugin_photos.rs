//! Photos on request: the real engine binary opens the test plugins' editors
//! out of sight, one after another, and no plugin can hold up the rest.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use confluence_api::{photo_file, photo_key, FileScan, LibraryPlugin, PluginPhoto};
use confluence_engine::library::Scanner;
use windows::core::HSTRING;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsWindowVisible, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// The two windows the helper opens: the editor's, and what one plugin asks.
const TITLES: [&str; 2] = ["Confluence photo", "Confluence Test Question"];

fn library(files: &[&str]) -> (tempfile::TempDir, Scanner) {
    let engine = PathBuf::from(env!("CARGO_BIN_EXE_confluence-engine"));
    let plugin = engine.parent().unwrap().join("confluence_test_plugin.dll");
    assert!(plugin.is_file(), "run `cargo build --workspace` first");
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("plugins")).unwrap();
    for f in files {
        std::fs::copy(&plugin, dir.path().join("plugins").join(f)).unwrap();
    }
    let (s, _) = Scanner::open(engine, vec![dir.path().join("plugins")], Some(dir.path().to_path_buf()));
    wait(&s, |l| l.len() == files.len() && l.iter().all(|p| p.scan == FileScan::Done(6)));
    (dir, s)
}

fn plugins(s: &Scanner) -> Vec<LibraryPlugin> {
    s.library(&HashMap::new()).plugins
}

fn wait(s: &Scanner, ready: impl Fn(&[LibraryPlugin]) -> bool) -> Vec<LibraryPlugin> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let l = plugins(s);
        if ready(&l) {
            return l;
        }
        assert!(Instant::now() < deadline, "{:?} {l:#?}", s.status());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn photo<'a>(p: &'a LibraryPlugin, name: &str) -> &'a PluginPhoto {
    p.photos.iter().find(|p| p.id.ends_with(name)).unwrap()
}

/// Counts how often one of the windows is seen, and how often it is somewhere
/// a user would notice.
fn watch(stop: Arc<AtomicBool>, seen: Arc<[AtomicUsize; 3]>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            for (i, title) in TITLES.iter().enumerate() {
                // SAFETY: read-only queries; the window may go at any time.
                unsafe {
                    let Ok(w) = FindWindowW(None, &HSTRING::from(*title)) else { continue };
                    let mut r = RECT::default();
                    if !IsWindowVisible(w).as_bool() || GetWindowRect(w, &mut r).is_err() {
                        continue;
                    }
                    seen[i].fetch_add(1, Ordering::SeqCst);
                    let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
                    let (w_, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
                    let on_screen = r.right > x && r.left < x + w_ && r.bottom > y && r.top < y + h;
                    if on_screen || GetForegroundWindow() == w {
                        seen[2].fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })
}

#[test]
fn each_plugin_is_photographed_out_of_sight_and_a_bad_one_only_misses_its_photo() {
    let (dir, s) = library(&["Test.clap"]);
    s.set_photo_limit(Duration::from_secs(12));
    let (stop, seen) = (Arc::new(AtomicBool::new(false)), Arc::new([const { AtomicUsize::new(0) }; 3]));
    let watching = watch(stop.clone(), seen.clone());

    s.take_photos(&[]).unwrap();
    let work = s.status().photographing.expect("progress is shown");
    assert_eq!((work.done, work.total), (0, 6));
    let l = wait(&s, |_| s.status().photographing.is_none());
    stop.store(true, Ordering::SeqCst);
    watching.join().unwrap();

    let [p] = l.as_slice() else { panic!() };
    let good = photo(p, "gain");
    assert!(good.stamp > 0 && good.missed.is_none(), "{good:?}");
    for (name, why) in [("crash", "crashed"), ("exit", "ended"), ("plain", "no editor"), ("stuck", "not ready in 12 s")]
    {
        let missed = photo(p, name);
        assert_eq!(missed.stamp, 0, "{missed:?}");
        assert!(missed.missed.as_ref().unwrap().contains(why), "{missed:?}");
    }
    let folder = dir.path().join("plugin-photos");
    let file = folder.join(photo_file(photo_key(&p.path, &good.id)));
    let img = image::open(file).unwrap().to_rgb8();
    // Larger on a display with larger text.
    assert!(img.width() >= 320 && img.width() * 9 == img.height() * 16, "{:?}", img.dimensions());
    let knob = img.get_pixel(img.width() * 68 / 320, img.height() * 48 / 180).0;
    if img.width() == 320 {
        assert_eq!(knob, [250, 190, 40], "the first knob");
    }
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "nothing else is left there");

    let seen: Vec<usize> = seen.iter().map(|n| n.load(Ordering::SeqCst)).collect();
    assert!(seen[0] > 0 && seen[1] > 0, "both windows were there: {seen:?}");
    assert_eq!(seen[2], 0, "and never on a monitor or in front: {seen:?}");

    // All have been tried: only by name again.
    assert!(s.take_photos(&[]).is_err());
    assert!(s.take_photos(&["C:/no/such.clap".into()]).is_err());
}

#[test]
fn a_run_can_be_stopped_and_what_was_not_reached_stays_to_be_taken() {
    let (_dir, s) = library(&["One.clap", "Two.clap"]);
    s.take_photos(&[]).unwrap();
    // It would sit there for its whole time limit.
    wait(&s, |_| s.status().photographing.is_some_and(|w| w.name.ends_with("Stuck") && w.done >= 10));
    std::thread::sleep(Duration::from_millis(500));
    s.stop_photos();
    let asked = Instant::now();
    let l = wait(&s, |_| s.status().photographing.is_none());
    assert!(asked.elapsed() < Duration::from_secs(5), "it does not wait for the plugin");
    let left: Vec<&PluginPhoto> = l.iter().flat_map(|p| p.without_photo()).filter(|p| p.missed.is_none()).collect();
    assert_eq!(left.len(), 2, "being stopped is no failure: {left:?}");
    s.take_photos(&[]).unwrap();
    assert_eq!(s.status().photographing.unwrap().total, 2);
    s.stop_photos();
}
