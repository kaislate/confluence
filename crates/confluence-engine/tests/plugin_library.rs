//! The plugin library: only kept files are ever opened, choices and scans last
//! across engine starts. A script stands in for the engine's scan process and
//! writes down each file it is given.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use confluence_api::{FileScan, Keep, Library, LibraryPlugin, NewPlugins};
use confluence_engine::library::{Scanner, FILE, SCANS_FILE};

struct Desk {
    dir: tempfile::TempDir,
}

/// Prints one plugin named as its file; `Bad*` fails and `Synth*` is an
/// instrument.
const SCRIPT: &str = r#"@echo off
echo x> "%~dp0opened\%~n2-%random%%random%.txt"
set n=%~n2
if "%n:~0,3%"=="Bad" ( echo it is broken 1>&2 & exit /b 2 )
set k=Fx
if "%n:~0,5%"=="Synth" set k=Instrument
echo [{"path":"p","id":"id.%n%","name":"%n%","vendor":"%n:~-4%","version":"1","kinds":["%k%"]}]
"#;

impl Desk {
    fn new(files: &[&str]) -> Desk {
        let d = Desk { dir: tempfile::tempdir().unwrap() };
        for sub in ["opened", "plugins", "store"] {
            std::fs::create_dir(d.at(sub)).unwrap();
        }
        std::fs::write(d.at("scan.cmd"), SCRIPT.replace('\n', "\r\n")).unwrap();
        files.iter().for_each(|f| d.install(f));
        d
    }

    fn at(&self, sub: &str) -> PathBuf {
        self.dir.path().join(sub)
    }

    fn install(&self, file: &str) {
        let path = self.at("plugins").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"not run").unwrap();
    }

    fn path(&self, file: &str) -> String {
        self.at("plugins").join(file).display().to_string()
    }

    fn start(&self) -> Scanner {
        let (s, warning) = Scanner::open(self.at("scan.cmd"), vec![self.at("plugins")], Some(self.at("store")));
        assert_eq!(warning, None);
        s
    }

    /// The names of the files opened since last asked, sorted.
    fn opened(&self) -> Vec<String> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(self.at("opened")).unwrap().flatten() {
            out.push(e.file_name().to_string_lossy().split('-').next().unwrap().to_string());
            std::fs::remove_file(e.path()).unwrap();
        }
        out.sort();
        out
    }
}

fn library(s: &Scanner) -> Library {
    s.library(&HashMap::new())
}

fn wait(s: &Scanner, what: &str, ready: impl Fn(&Library) -> bool) -> Library {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let l = library(s);
        if ready(&l) {
            return l;
        }
        assert!(Instant::now() < deadline, "{what}: {l:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settled(l: &Library, files: usize) -> bool {
    l.plugins.len() == files && l.plugins.iter().all(|p| p.scan != FileScan::Waiting)
}

fn named<'a>(l: &'a Library, name: &str) -> &'a LibraryPlugin {
    l.plugins.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("no {name} in {l:#?}"))
}

#[test]
fn until_a_first_choice_all_is_kept_and_a_second_start_scans_nothing() {
    let d = Desk::new(&["One Acme.clap", "Acme/Two Acme.vst3", "Bad Zeta.clap"]);
    let s = d.start();
    let l = wait(&s, "scanned", |l| settled(l, 3));
    assert!(!l.chosen && l.plugins.iter().all(|p| p.keep == Keep::Kept && !p.decided));
    assert_eq!(named(&l, "One Acme").scan, FileScan::Done(1));
    assert_eq!(named(&l, "Bad Zeta").scan, FileScan::Failed("it is broken".into()));
    let (good, bad) = s.list();
    assert_eq!(good.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["One Acme", "Two Acme"]);
    assert_eq!(bad, [(d.path("Bad Zeta.clap"), "it is broken".to_string())]);
    assert_eq!(d.opened(), ["Bad Zeta", "One Acme", "Two Acme"]);
    let st = s.status();
    assert_eq!((st.kept, st.failed, st.scanning), (3, 1, None));
    wait_for_file(&d.at("store").join(SCANS_FILE));
    drop(s);

    let s = d.start();
    let l = wait(&s, "remembered", |l| settled(l, 3));
    assert_eq!(l.unchanged, 3);
    assert_eq!(s.list().0.len(), 2);
    assert!(d.opened().is_empty(), "nothing changed, so nothing is opened");
    // Only the file that changed is opened, and the one tried again.
    std::fs::write(d.path("One Acme.clap"), b"an update").unwrap();
    s.rescan(&[]);
    wait(&s, "the update", |l| settled(l, 3) && l.unchanged == 2);
    s.rescan(&[d.path("Bad Zeta.clap")]);
    wait(&s, "the retry", |l| settled(l, 3) && l.unchanged == 1);
    assert_eq!(d.opened(), ["Bad Zeta", "One Acme"]);
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !path.is_file() {
        assert!(Instant::now() < deadline, "{} was not written", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn resting_and_undecided_files_are_never_opened() {
    let d = Desk::new(&["One Acme.clap", "Two Acme.clap"]);
    let s = d.start();
    wait(&s, "scanned", |l| settled(l, 2));
    s.choose_plugins(&[(d.path("Two Acme.clap"), Keep::Resting)]).unwrap();
    assert_eq!(s.list().0.len(), 1, "a resting plugin is not offered");
    d.opened();
    // Both change; one arrives. The one at rest and the new one stay shut.
    for f in ["One Acme.clap", "Two Acme.clap"] {
        std::fs::write(d.path(f), b"changed on disk").unwrap();
    }
    d.install("Three Zeta.clap");
    s.rescan(&[]);
    let l = wait(&s, "the arrival", |l| l.plugins.len() == 3 && settled(l, 3));
    let new = named(&l, "Three Zeta");
    assert_eq!((new.keep, new.scan.clone(), new.decided), (Keep::Undecided, FileScan::No, false));
    assert!(new.added > 0);
    assert_eq!((s.status().kept, s.status().resting, s.status().undecided), (1, 1, 1));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(d.opened(), ["One Acme"]);
    // The same after a restart, and until it is kept.
    drop(s);
    let s = d.start();
    wait(&s, "counted", |l| settled(l, 3));
    std::thread::sleep(Duration::from_millis(300));
    assert!(d.opened().is_empty());
    s.choose_plugins(&[(d.path("Three Zeta.clap"), Keep::Kept)]).unwrap();
    let l = wait(&s, "kept", |l| settled(l, 3) && named(l, "Three Zeta").scan == FileScan::Done(1));
    assert!(named(&l, "Three Zeta").decided);
    assert_eq!(d.opened(), ["Three Zeta"]);
}

#[test]
fn what_comes_later_follows_the_policy() {
    let d = Desk::new(&["One Acme.clap", "Two Beta.clap"]);
    let s = d.start();
    wait(&s, "scanned", |l| settled(l, 2));
    s.choose_plugins(&[(d.path("Two Beta.clap"), Keep::Resting)]).unwrap();
    s.set_new_plugins(NewPlugins::KeepKnownMakers).unwrap();
    // Nothing in these files says who made them but their folder.
    d.install("Acme/New.clap");
    d.install("Beta/Other.clap");
    s.rescan(&[]);
    let l = wait(&s, "arrivals", |l| settled(l, 4));
    let keep = |l: &Library, file: &str| l.plugins.iter().find(|p| p.path == d.path(file)).unwrap().keep;
    assert_eq!(keep(&l, "Acme\\New.clap"), Keep::Kept, "its maker is kept");
    assert_eq!(keep(&l, "Beta\\Other.clap"), Keep::Undecided, "its maker rests");
    s.set_new_plugins(NewPlugins::KeepAll).unwrap();
    d.install("Gamma/Last.clap");
    s.rescan(&[]);
    let l = wait(&s, "the last", |l| settled(l, 5));
    assert_eq!(keep(&l, "Gamma\\Last.clap"), Keep::Kept);
}

#[test]
fn stars_and_shelves_last_and_bad_requests_change_nothing() {
    let d = Desk::new(&["One Acme.clap", "Synth Acme.clap"]);
    let s = d.start();
    let l = wait(&s, "scanned", |l| settled(l, 2));
    assert!(named(&l, "Synth Acme").instrument && !named(&l, "One Acme").instrument);
    s.star(&[d.path("One Acme.clap"), "C:/elsewhere.clap".into()], true).unwrap();
    s.put_shelf(" Vocals ", &[d.path("Synth Acme.clap"), "C:/elsewhere.clap".into()]).unwrap();
    s.put_shelf("VOCALS", &[d.path("One Acme.clap"), d.path("One Acme.clap")]).unwrap();
    assert!(s.put_shelf("", &[]).is_err() && s.delete_shelf("none").is_err());
    assert!(s.choose_plugins(&[("C:/elsewhere.clap".into(), Keep::Resting)]).is_err());
    assert!(s.learn(&[]).is_err() && s.learn(&["music".into()]).is_err());
    assert!(!library(&s).chosen, "a star is not a choice, nor is a refused one");
    drop(s);
    let s = d.start();
    let l = wait(&s, "again", |l| settled(l, 2));
    assert!(named(&l, "One Acme").star);
    assert_eq!(l.shelves.len(), 1);
    assert_eq!((l.shelves[0].name.as_str(), l.shelves[0].plugins.as_slice()), ("VOCALS", &[0][..]));
    s.delete_shelf("vocals").unwrap();
    assert!(library(&s).shelves.is_empty());
}

#[test]
fn damaged_choices_are_put_aside_and_said() {
    let d = Desk::new(&["One Acme.clap"]);
    std::fs::write(d.at("store").join(FILE), b"{ broken").unwrap();
    std::fs::write(d.at("store").join(SCANS_FILE), b"nonsense").unwrap();
    let (s, warning) = Scanner::open(d.at("scan.cmd"), vec![d.at("plugins")], Some(d.at("store")));
    assert!(warning.unwrap().contains("could not be read"));
    assert!(d.at("store").join("library.json.unusable").is_file());
    wait(&s, "scanned", |l| settled(l, 1));
}

#[test]
fn projects_say_what_is_used() {
    let d = Desk::new(&["One Acme.clap", "Two Acme.clap"]);
    let music = d.at("music");
    std::fs::create_dir(&music).unwrap();
    for (name, plugin) in [("a.rpp", "One Acme"), ("b.rpp", "One Acme")] {
        let mut f = std::fs::File::create(music.join(name)).unwrap();
        write!(f, "<REAPER_PROJECT\n<CLAP \"CLAP: {plugin} (X)\" id \"\"\n").unwrap();
    }
    let s = d.start();
    wait(&s, "scanned", |l| settled(l, 2));
    let folder = music.display().to_string();
    s.learn(std::slice::from_ref(&folder)).unwrap();
    let l = wait(&s, "learnt", |l| l.learned.at > 0);
    assert_eq!((l.learned.files, l.learned.folders.as_slice()), (2, &[folder][..]));
    assert_eq!(named(&l, "One Acme").projects, 2);
    assert!(named(&l, "One Acme").last_used > 0);
    assert_eq!(named(&l, "Two Acme").projects, 0);
    drop(s);
    let l = wait(&d.start(), "again", |l| settled(l, 2));
    assert_eq!(named(&l, "One Acme").projects, 2);
}

#[test]
fn hundreds_of_files_are_counted_fast() {
    let d = Desk::new(&[]);
    for i in 0..1000 {
        d.install(&format!("Maker {}/Plugin {i}.clap", i % 40));
    }
    // All at rest, or the script would be run a thousand times.
    let choices: String = (0..1000)
        .map(|i| format!("{:?}:{{\"keep\":\"Resting\"}},", d.path(&format!("Maker {}\\Plugin {i}.clap", i % 40))))
        .collect();
    let text = format!("{{\"format\":1,\"chosen\":true,\"files\":{{{}}}}}", choices.trim_end_matches(','));
    std::fs::write(d.at("store").join(FILE), text).unwrap();
    let started = Instant::now();
    let s = d.start();
    wait(&s, "counted", |l| l.plugins.len() == 1000);
    println!("1000 files counted in {:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(s.status().resting, 1000);
    assert!(d.opened().is_empty());
}
