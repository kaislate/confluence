//! Runs the real engine binary: control over the pipe, journal across restarts.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Child, Command as Process};
use std::time::Duration;

use confluence_api::{Capability, Command, PointState, Response};
use confluence_client::Client;

/// A running engine process, killed if the test ends (or fails) without
/// shutting it down, so no orphaned engine outlives the test run.
struct Engine(Option<Child>);

impl Engine {
    fn kill(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The engine binary with this test's journal and a devices file next to it,
/// so tests never open the devices saved in the user's own `devices.json`.
/// (Never this PC's MIDI devices.)
fn engine_command(pipe: &str, journal: &std::path::Path) -> Process {
    let mut cmd = Process::new(env!("CARGO_BIN_EXE_confluence-engine"));
    // Never the real VASIO streams or saved shapes (a fresh setup opens VASIO A).
    cmd.env(confluence_provider_vasio::NAMESPACE_VAR, format!("test-{}", std::process::id())).env(
        confluence_provider_vasio::config::ROOT_VAR,
        format!(r"Software\ConfluenceTest\VASIO.{}", std::process::id()),
    );
    cmd.args(["--pipe", pipe, "--journal"]).arg(journal).arg("--devices").arg(journal.with_file_name("devices.json"));
    cmd.arg("--no-midi");
    // Loopback only, any free port, never advertised: no test touches the LAN.
    cmd.args(["--no-net-discovery", "--net-bind", "127.0.0.1", "--net-port", "0"]);
    cmd
}

/// An empty plugin folder next to the journal: never this PC's own plugins.
fn no_plugins(journal: &std::path::Path) -> std::path::PathBuf {
    let d = journal.with_file_name("no-plugins");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn spawn(pipe: &str, journal: &std::path::Path) -> Engine {
    let mut cmd = engine_command(pipe, journal);
    cmd.arg("--clap-path").arg(no_plugins(journal));
    Engine(Some(cmd.spawn().unwrap()))
}

/// Runs a second engine that is expected to refuse to start. If it is still
/// running after 10 s it wrongly started: kill it and return `None`.
fn run_expecting_exit(pipe: &str, journal: &std::path::Path) -> Option<(std::process::ExitStatus, String)> {
    use std::io::Read;
    let mut cmd = engine_command(pipe, journal);
    cmd.arg("--clap-path").arg(no_plugins(journal));
    let mut child = cmd.stderr(std::process::Stdio::piped()).spawn().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
            return Some((status, err));
        }
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn shutdown(mut engine: Engine, client: &mut Client) {
    assert_eq!(client.call(Command::Shutdown).unwrap(), Response::Ok);
    let status = engine.0.take().unwrap().wait().unwrap();
    assert!(status.success(), "{status:?}");
}

/// Undo and redo over the pipe: a batch is one step, both ends of it are
/// saved, and a client sees what undo would do.
#[test]
fn a_batch_is_undone_as_one_step_and_the_undo_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-proc-undo-{}", std::process::id());
    let point = |input: u32| Command::SetPoint { input, output: 9, gain_db: -3.0, mute: false, invert: false };
    let count = |c: &mut Client| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p.len(),
        r => panic!("{r:?}"),
    };

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(matches!(c.call(Command::Undo).unwrap(), Response::Error(_)), "nothing to undo yet");
    let batch = Command::Batch { label: "paste".into(), commands: (0..40).map(point).collect() };
    assert!(matches!(c.call(batch).unwrap(), Response::Applied { .. }));
    assert_eq!(count(&mut c), 40);
    let sneaky = Command::Batch { label: "x".into(), commands: vec![point(50), Command::Shutdown] };
    assert!(matches!(c.call(sneaky).unwrap(), Response::Error(_)));
    assert_eq!(count(&mut c), 40, "refused whole");
    let bus = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(bus).unwrap() else { panic!() };
    let load = Command::LoadBuiltin { bus: confluence_api::BusRef::Id(ids[0]), name: "orbit-spatial".into() };
    assert!(matches!(c.call(load).unwrap(), Response::Applied { .. }));
    for _ in 0..2 {
        assert!(matches!(c.call(Command::Undo).unwrap(), Response::Applied { .. }));
    }
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    assert!(!slots.iter().any(|s| s.is_bus()), "{slots:?}");
    assert!(matches!(c.call(Command::Undo).unwrap(), Response::Applied { .. }));
    assert_eq!(count(&mut c), 0);
    assert!(matches!(c.call(Command::Redo).unwrap(), Response::Applied { .. }));
    assert_eq!(count(&mut c), 40);
    assert!(matches!(c.call(Command::Undo).unwrap(), Response::Applied { .. }));
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(count(&mut c), 0, "the undo was saved");
    shutdown(child, &mut c);
}

#[test]
fn control_journal_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-proc-test-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let set = Command::SetPoint { input: 2, output: 3, gain_db: -12.0, mute: false, invert: true };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    std::thread::sleep(Duration::from_millis(300));
    let Response::Health { blocks, .. } = c.call(Command::Health).unwrap() else { panic!() };
    assert!(blocks > 20, "internal clock is running: {blocks} blocks");
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let points = c.call(Command::ListPoints).unwrap();
    assert_eq!(
        points,
        Response::Points(vec![PointState { input: 2, output: 3, gain_db: -12.0, mute: false, invert: true }])
    );
    shutdown(child, &mut c);
}

#[test]
fn a_restart_request_saves_the_state_and_exits_with_the_restart_code() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-restart-test-{}", std::process::id());

    let engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let set = Command::SetPoint { input: 1, output: 2, gain_db: -6.0, mute: false, invert: false };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    assert_eq!(c.call(Command::RestartEngine).unwrap(), Response::Ok);
    let mut engine = engine;
    let status = engine.0.take().unwrap().wait().unwrap();
    assert_eq!(
        status.code(),
        Some(i32::from(confluence_api::RESTART_EXIT_CODE)),
        "the exit code says it may be started again"
    );

    // It stopped cleanly: the next engine replays what was saved.
    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(
        c.call(Command::ListPoints).unwrap(),
        Response::Points(vec![PointState { input: 1, output: 2, gain_db: -6.0, mute: false, invert: false }])
    );
    shutdown(child, &mut c);
}

#[test]
fn taps_are_created_listed_and_removed_over_the_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-tap-test-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Tap(t) =
        c.call(Command::CreateTap { source: confluence_api::TapSource::Outputs, first: 0, channels: 2 }).unwrap()
    else {
        panic!("CreateTap must be answered with the tap")
    };
    assert_eq!((t.id, t.source, t.first, t.channels, t.attached), (1, confluence_api::TapSource::Outputs, 0, 2, false));
    assert!(t.name.starts_with("confluence-tap-"), "{}", t.name);
    assert_eq!(c.call(Command::ListTaps).unwrap(), Response::Taps(vec![t.clone()]));
    assert_eq!(c.call(Command::RemoveTap { id: t.id }).unwrap(), Response::Ok);
    assert_eq!(c.call(Command::ListTaps).unwrap(), Response::Taps(Vec::new()));
    assert!(matches!(c.call(Command::RemoveTap { id: t.id }).unwrap(), Response::Error(_)), "no tap any more");

    // A tap with a chosen ring reports it (and no drops yet).
    let sized = Command::CreateTapSized {
        source: confluence_api::TapSource::Outputs,
        first: 0,
        channels: 2,
        capacity: confluence_api::TapCapacity::Millis(50),
    };
    let Response::Tap(sized) = c.call(sized).unwrap() else { panic!("CreateTapSized must be answered with the tap") };
    let Response::TapStats(stats) = c.call(Command::ListTapStats).unwrap() else { panic!("stats") };
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].id, sized.id);
    assert!(stats[0].capacity_frames > 0, "{stats:?}");
    assert_eq!(stats[0].dropped, 0);
    assert_eq!(c.call(Command::RemoveTap { id: sized.id }).unwrap(), Response::Ok);
    shutdown(child, &mut c);
}

#[test]
fn hello_reports_versions_and_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-hello-test-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Welcome(w) = c.call(Command::Hello { min_version: 1, max_version: u16::MAX }).unwrap() else {
        panic!("Hello must be answered with a Welcome")
    };
    assert_eq!(w.version, confluence_api::API_VERSION);
    assert!(w.min_version <= w.version && w.version <= w.max_version, "{w:?}");
    // The real list, not a copy: a capability added to the engine must be
    // advertised (and this test must see it).
    assert_eq!(w.capabilities, confluence_engine::handshake::CAPABILITIES);
    assert!(w.capabilities.contains(&Capability::Scriptlets));
    // A client that cannot possibly share a version is refused, not ignored.
    assert!(matches!(c.call(Command::Hello { min_version: 1000, max_version: 2000 }).unwrap(), Response::Error(_)));
    shutdown(child, &mut c);
}

/// An engine with its own files, network port, identity and VASIO namespace,
/// so two can run at once.
fn spawn_own(pipe: &str, dir: &std::path::Path, tag: &str, port: u16) -> Engine {
    let mut cmd = Process::new(env!("CARGO_BIN_EXE_confluence-engine"));
    cmd.env(confluence_provider_vasio::NAMESPACE_VAR, format!("test-{}-{tag}", std::process::id())).env(
        confluence_provider_vasio::config::ROOT_VAR,
        format!(r"Software\ConfluenceTest\VASIO.{}.{tag}", std::process::id()),
    );
    cmd.arg("--pipe").arg(pipe);
    cmd.arg("--journal").arg(dir.join(format!("{tag}-journal.bin")));
    cmd.arg("--devices").arg(dir.join(format!("{tag}-devices.json")));
    cmd.arg("--identity").arg(dir.join(format!("{tag}-identity.key")));
    cmd.args(["--no-midi", "--no-net-discovery", "--net-bind", "127.0.0.1"]);
    cmd.arg("--net-port").arg(port.to_string());
    Engine(Some(cmd.spawn().unwrap()))
}

fn wait_for(mut call: impl FnMut() -> Response, ok: impl Fn(&Response) -> bool) -> Response {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let r = call();
        if ok(&r) {
            return r;
        }
        assert!(std::time::Instant::now() < until, "timed out waiting for pairing, last: {r:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn two_engines_pair_over_the_control_api() {
    use confluence_net::identity::{fingerprint, Identity};

    let dir = tempfile::tempdir().unwrap();
    // Held together so the two ports differ, then released for the engines.
    let (s1, s2) =
        (std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
    let (port_a, port_b) = (s1.local_addr().unwrap().port(), s2.local_addr().unwrap().port());
    drop((s1, s2));
    let (pipe_a, pipe_b) =
        (format!("confluence-pair-a-{}", std::process::id()), format!("confluence-pair-b-{}", std::process::id()));

    let ea = spawn_own(&pipe_a, dir.path(), "a", port_a);
    let eb = spawn_own(&pipe_b, dir.path(), "b", port_b);
    let mut ca = Client::connect(&pipe_a, Duration::from_secs(10)).unwrap();
    let mut cb = Client::connect(&pipe_b, Duration::from_secs(10)).unwrap();
    let (addr_a, addr_b) = (format!("127.0.0.1:{port_a}"), format!("127.0.0.1:{port_b}"));

    // The engines write their identities as they start; wait for the files.
    let identity_file = |path: std::path::PathBuf| {
        let until = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(id) = Identity::load(&path).unwrap() {
                return id;
            }
            assert!(std::time::Instant::now() < until, "{} never appeared", path.display());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let ida = identity_file(dir.path().join("a-identity.key"));
    let idb = identity_file(dir.path().join("b-identity.key"));
    let (puba, pubb) = (ida.public(), idb.public());
    let (fa, fb) = (fingerprint(&puba), fingerprint(&pubb));

    // Each engine shows its own fingerprint and where pairing reaches it.
    let Response::Identity(ia) = ca.call(Command::Identity).unwrap() else { panic!() };
    assert_eq!((ia.public, ia.fingerprint.as_str()), (puba.to_bytes(), fa.as_str()));
    // A real address, not just the string the test would build the same way.
    let net: std::net::SocketAddr = ia.net.as_deref().unwrap().parse().unwrap();
    assert_eq!(net, std::net::SocketAddr::from(([127, 0, 0, 1], port_a)));

    // The receiving side answers first contact only while its window is open.
    assert_eq!(cb.call(Command::OpenPairingWindow { seconds: 60 }).unwrap(), Response::Ok);
    assert!(matches!(ca.call(Command::OpenPairingWindow { seconds: 1 }).unwrap(), Response::Error(_)));
    assert_eq!(ca.call(Command::StartPairing { address: addr_b.clone() }).unwrap(), Response::Ok);
    let Response::Pairings(rb) =
        wait_for(|| cb.call(Command::ListPairings).unwrap(), |r| matches!(r, Response::Pairings(p) if !p.is_empty()))
    else {
        panic!()
    };
    assert_eq!((rb[0].address.as_str(), rb[0].fingerprint.as_str()), (addr_a.as_str(), fa.as_str()));
    assert_eq!(
        cb.call(Command::ApprovePairing { address: addr_a.clone(), peer: puba.to_bytes() }).unwrap(),
        Response::Ok
    );

    let Response::Pairings(ra) =
        wait_for(|| ca.call(Command::ListPairings).unwrap(), |r| matches!(r, Response::Pairings(p) if !p.is_empty()))
    else {
        panic!()
    };
    assert_eq!((ra[0].address.as_str(), ra[0].fingerprint.as_str()), (addr_b.as_str(), fb.as_str()));
    assert_eq!(
        ca.call(Command::ApprovePairing { address: addr_b.clone(), peer: pubb.to_bytes() }).unwrap(),
        Response::Ok
    );

    let Response::Paired(pa) =
        wait_for(|| ca.call(Command::ListPaired).unwrap(), |r| matches!(r, Response::Paired(p) if !p.is_empty()))
    else {
        panic!()
    };
    assert_eq!(pa[0].peer, pubb.to_bytes(), "a pinned b's key");
    let Response::Paired(pb) =
        wait_for(|| cb.call(Command::ListPaired).unwrap(), |r| matches!(r, Response::Paired(p) if !p.is_empty()))
    else {
        panic!()
    };
    assert_eq!(pb[0].peer, puba.to_bytes(), "b pinned a's key");

    // Unpairing forgets it on this end.
    assert_eq!(ca.call(Command::Unpair { peer: pubb.to_bytes() }).unwrap(), Response::Ok);
    assert_eq!(ca.call(Command::ListPaired).unwrap(), Response::Paired(Vec::new()));

    shutdown(ea, &mut ca);
    shutdown(eb, &mut cb);
}

#[test]
fn an_older_client_gets_replies_in_its_own_version() {
    use std::fs::OpenOptions;

    use confluence_api::{read_frame, write_frame, Envelope};

    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-version-test-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    // A raw connection, so the request can claim an older version than the crate.
    // The engine may still be starting: wait for its pipe like the client does.
    let until = std::time::Instant::now() + Duration::from_secs(10);
    let mut f = loop {
        match OpenOptions::new().read(true).write(true).open(confluence_client::pipe_path(&pipe)) {
            Ok(f) => break f,
            Err(_) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => panic!("{e}"),
        }
    };
    let old = confluence_api::MIN_API_VERSION;
    write_frame(&mut f, &Envelope { version: old, id: 7, body: Command::Health }).unwrap();
    let env = read_frame::<_, Envelope<Response>>(&mut f).unwrap().unwrap();
    assert_eq!((env.version, env.id), (old, 7), "the reply speaks the client's version");
    assert!(matches!(env.body, Response::Health { .. }));
    // Hello is the negotiation command: its reply must also fit the old client.
    let hello = Command::Hello { min_version: old, max_version: confluence_api::API_VERSION };
    write_frame(&mut f, &Envelope { version: old, id: 9, body: hello }).unwrap();
    let env = read_frame::<_, Envelope<Response>>(&mut f).unwrap().unwrap();
    let Response::Welcome(w) = env.body else { panic!() };
    assert_eq!(w.version, old, "the reply says which version it speaks");
    assert!(w.capabilities.iter().all(|c| c.since() <= old), "only what it can decode: {:?}", w.capabilities);
    // A version outside the window is refused, not served.
    write_frame(&mut f, &Envelope { version: 1, id: 8, body: Command::Health }).unwrap();
    let env = read_frame::<_, Envelope<Response>>(&mut f).unwrap().unwrap();
    assert!(matches!(env.body, Response::Error(_)));
    drop(f);
    // The engine is still there for the next client.
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    shutdown(child, &mut c);
}

#[test]
fn a_master_that_is_not_connected_falls_back_to_the_internal_clock() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-master-away-test-{}", std::process::id());

    // An ASIO master that cannot open (unplugged, driver not running) used to
    // stop the whole engine at startup. It must run on the internal clock.
    let mut cmd = engine_command(&pipe, &journal);
    cmd.arg("--clap-path").arg(no_plugins(&journal));
    cmd.args(["--master", "asio:No Such ASIO Driver"]);
    let child = Engine(Some(cmd.spawn().unwrap()));
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Status(st) = c.call(Command::Status).unwrap() else { panic!() };
    assert_eq!(st.master, "internal", "the internal clock runs while the master is away");
    shutdown(child, &mut c);
}

#[test]
fn killed_engine_keeps_acknowledged_changes() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-kill-test-{}", std::process::id());

    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    for i in 0..5 {
        let set = Command::SetPoint { input: i, output: i, gain_db: -1.0, mute: false, invert: false };
        assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    }
    child.kill(); // no clean shutdown

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Points(points) = c.call(Command::ListPoints).unwrap() else { panic!() };
    assert_eq!(points.len(), 5, "every acknowledged change survived");
    shutdown(child, &mut c);
}

#[test]
fn second_instance_on_the_same_pipe_exits_with_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-dup-test-{}", std::process::id());
    let mut first = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let set = |i: u32| Command::SetPoint { input: i, output: i, gain_db: 0.0, mute: false, invert: false };
    assert!(matches!(c.call(set(1)).unwrap(), Response::Applied { .. }));

    // Same pipe and same journal, as with two default-configured engines.
    let (status, stderr) = run_expecting_exit(&pipe, &journal).expect("second instance must not keep running");
    assert!(!status.success(), "second instance must refuse to start");
    assert!(stderr.contains("already running"), "clear message, got: {stderr}");

    // The first engine is unaffected and its journal still records changes.
    assert!(matches!(c.call(set(2)).unwrap(), Response::Applied { .. }));
    first.kill();
    let restarted = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Points(points) = c.call(Command::ListPoints).unwrap() else { panic!() };
    assert_eq!(points.len(), 2, "both acknowledged changes survived: {points:?}");
    shutdown(restarted, &mut c);
}

#[test]
fn second_engine_on_another_pipe_cannot_share_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe_a = format!("confluence-share-a-{}", std::process::id());
    let pipe_b = format!("confluence-share-b-{}", std::process::id());
    let first = spawn(&pipe_a, &journal);
    let mut c = Client::connect(&pipe_a, Duration::from_secs(10)).unwrap();

    let outcome = run_expecting_exit(&pipe_b, &journal);
    let (status, stderr) = outcome.expect("a second engine must not run on a journal that is in use");
    assert!(!status.success(), "a journal has one writer");
    assert!(stderr.contains("in use"), "clear message, got: {stderr}");
    shutdown(first, &mut c);
}

#[test]
fn a_removed_slots_routes_stay_removed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    // A saved device that is not installed: it starts as an offline slot on inputs/outputs 0..2.
    let binding = r#"{"master":null,"devices":[{"kind":"Asio","name":"no such driver (test)",
        "first_input":0,"inputs":2,"first_output":0,"outputs":2}]}"#;
    std::fs::write(dir.path().join("devices.json"), binding).unwrap();
    let pipe = format!("confluence-removed-routes-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let on_device = Command::SetPoint { input: 1, output: 7, gain_db: 0.0, mute: false, invert: false };
    let elsewhere = Command::SetPoint { input: 10, output: 11, gain_db: 0.0, mute: false, invert: false };
    assert!(matches!(c.call(on_device).unwrap(), Response::Applied { .. }));
    assert!(matches!(c.call(elsewhere).unwrap(), Response::Applied { .. }));
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let offline = slots.iter().find(|s| !s.online).expect("the missing device holds its channels");
    assert!(matches!(c.call(Command::RemoveSlot { id: offline.id }).unwrap(), Response::Applied { .. }));
    shutdown(child, &mut c);

    // Whatever device takes inputs 0..2 next must not inherit the old route.
    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Points(points) = c.call(Command::ListPoints).unwrap() else { panic!() };
    let routes: Vec<(u32, u32)> = points.iter().map(|p| (p.input, p.output)).collect();
    assert_eq!(routes, vec![(10, 11)]);
    shutdown(child, &mut c);
}

#[test]
fn an_insert_bus_and_its_routes_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    // A saved device that is not installed holds inputs/outputs 0..2 offline.
    let binding = r#"{"master":null,"devices":[{"kind":"Asio","name":"no such driver (test)",
        "first_input":0,"inputs":2,"first_output":0,"outputs":2}]}"#;
    std::fs::write(dir.path().join("devices.json"), binding).unwrap();
    let pipe = format!("confluence-bus-restart-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!("AddBus replies Added") };
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let bus = slots.iter().find(|s| s.id == ids[0]).unwrap().clone();
    assert!(bus.is_bus());
    let set = |input, output, gain_db| Command::SetPoint { input, output, gain_db, mute: false, invert: false };
    assert!(matches!(c.call(set(1, bus.first_output, 0.0)).unwrap(), Response::Applied { .. }));
    assert!(matches!(c.call(set(bus.first_input, 1, -3.0)).unwrap(), Response::Applied { .. }));
    let looped = c.call(set(bus.first_input, bus.first_output, 0.0)).unwrap();
    assert_eq!(looped, Response::Error("this route would feed an insert bus back into itself".into()));
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let again = slots.iter().find(|s| s.is_bus()).expect("the bus is back");
    assert_eq!(
        (again.name.as_str(), again.first_input, again.inputs, again.first_output, again.outputs),
        ("Verb", bus.first_input, 2, bus.first_output, 2)
    );
    assert!(slots.iter().any(|s| !s.online), "the offline device kept its channels too");
    let Response::Points(points) = c.call(Command::ListPoints).unwrap() else { panic!() };
    let routes: Vec<(u32, u32)> = points.iter().map(|p| (p.input, p.output)).collect();
    assert_eq!(routes.len(), 2, "{routes:?}");
    assert!(routes.contains(&(1, bus.first_output)) && routes.contains(&(bus.first_input, 1)), "{routes:?}");
    // Removing the bus is permanent too.
    assert!(matches!(c.call(Command::RemoveSlot { id: again.id }).unwrap(), Response::Applied { .. }));
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    assert!(!slots.iter().any(|s| s.is_bus()));
    shutdown(child, &mut c);
}

/// `target/debug/confluence_test_plugin.dll`, built by `cargo build --workspace`.
fn test_plugin_dll() -> std::path::PathBuf {
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_confluence-engine"));
    let path = exe.parent().unwrap().join("confluence_test_plugin.dll");
    assert!(path.is_file(), "{} is missing: run `cargo build --workspace` first", path.display());
    path
}

/// The engine with its plugin folder set to `clap_dir` (never the user's own).
fn spawn_with_plugins(pipe: &str, journal: &std::path::Path, clap_dir: &std::path::Path) -> Engine {
    let mut cmd = engine_command(pipe, journal);
    cmd.arg("--clap-path").arg(clap_dir);
    Engine(Some(cmd.spawn().unwrap()))
}

fn bus_plugins(pipe: &str) -> Vec<confluence_api::LoadedPlugin> {
    let (state, _sub) = confluence_client::Subscription::connect(pipe, Duration::from_secs(10)).unwrap();
    state.bus_plugins
}

#[test]
fn a_plugin_on_a_bus_keeps_its_settings_across_restarts() {
    use confluence_api::{BusRef, PluginStatus};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let path = file.display().to_string();
    let pipe = format!("confluence-plugin-restart-{}", std::process::id());

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = BusRef::Id(ids[0]);
    let load = Command::LoadPlugin { bus, path: path.clone(), plugin_id: "dev.confluence.test.gain".into() };
    let r = c.call(load).unwrap();
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    let r = c.call(Command::SetParam { bus, param: 1, value: -6.0 }).unwrap();
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    let shown = bus_plugins(&pipe);
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].info.name.as_str(), &shown[0].status), ("Confluence Test Gain", &PluginStatus::Running));
    // The plugin's own text follows shortly (it is asked for without waiting).
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while bus_plugins(&pipe)[0].params[0].text != "-6.0 dB" {
        assert!(std::time::Instant::now() < deadline, "the plugin's text never arrived");
        std::thread::sleep(Duration::from_millis(50));
    }
    // The crash plugin is caught by the load check; the engine carries on.
    let crash = Command::LoadPlugin { bus, path: path.clone(), plugin_id: "dev.confluence.test.crash".into() };
    let Response::Error(e) = c.call(crash).unwrap() else { panic!("the crash plugin must be refused") };
    assert!(e.contains("crashed while loading"), "{e}");
    assert!(matches!(c.call(Command::Status).unwrap(), Response::Status(_)));
    assert_eq!(bus_plugins(&pipe)[0].info.name, "Confluence Test Gain", "the bus kept its plugin");
    // The plugins found in the folder are listed.
    let Response::Plugins(found) = c.call(Command::ListPlugins).unwrap() else { panic!() };
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut found = found;
    while found.len() < 8 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        let Response::Plugins(f) = c.call(Command::ListPlugins).unwrap() else { panic!() };
        found = f;
    }
    assert_eq!(found.len(), 8, "{found:?}");
    shutdown(child, &mut c);

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let shown = bus_plugins(&pipe);
    assert_eq!(shown.len(), 1, "the plugin came back");
    assert_eq!(shown[0].status, PluginStatus::Running);
    assert_eq!(shown[0].params[0].value, -6.0, "with its setting");
    shutdown(child, &mut c);

    // Its file disappears: the bus is kept silent and the plugin remembered.
    std::fs::rename(&file, clap_dir.join("away.bin")).unwrap();
    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let shown = bus_plugins(&pipe);
    assert!(matches!(shown[0].status, PluginStatus::Failed(_)), "{:?}", shown[0].status);
    shutdown(child, &mut c);
    std::fs::rename(clap_dir.join("away.bin"), &file).unwrap();
    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let shown = bus_plugins(&pipe);
    assert_eq!(shown[0].status, PluginStatus::Running, "back when the file is back");
    assert_eq!(shown[0].params[0].value, -6.0);
    assert!(matches!(
        c.call(Command::UnloadPlugin { bus: BusRef::Id(shown[0].bus) }).unwrap(),
        Response::Applied { .. }
    ));
    shutdown(child, &mut c);
    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(bus_plugins(&pipe).is_empty(), "unloading is saved too");
    shutdown(child, &mut c);
}

/// Resting a plugin hides it, and takes nothing out of the mix: it is loaded
/// again when the engine starts.
#[test]
fn a_resting_plugin_stays_in_the_mix() {
    use confluence_api::{BusRef, Keep, PluginStatus};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let path = file.display().to_string();
    let pipe = format!("confluence-plugin-resting-{}", std::process::id());

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let load = Command::LoadPlugin { bus: BusRef::Id(ids[0]), path, plugin_id: "dev.confluence.test.gain".into() };
    let r = c.call(load).unwrap();
    assert!(matches!(r, Response::Applied { .. }), "{r:?}");
    // The library has the path in its own spelling.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let listed = loop {
        let Response::Library(l) = c.call(Command::GetLibrary).unwrap() else { panic!() };
        if let Some(p) = l.plugins.first() {
            break p.clone();
        }
        assert!(std::time::Instant::now() < deadline, "the file is not in the library");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(listed.in_use, ["FX"]);
    let r = c.call(Command::ChoosePlugins { choices: vec![(listed.path, Keep::Resting)] }).unwrap();
    assert!(!matches!(r, Response::Error(_)), "{r:?}");
    assert_eq!(bus_plugins(&pipe)[0].status, PluginStatus::Running, "resting stopped it");
    shutdown(child, &mut c);

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(bus_plugins(&pipe)[0].status, PluginStatus::Running, "resting kept it from loading");
    std::thread::sleep(Duration::from_millis(500));
    let Response::Plugins(found) = c.call(Command::ListPlugins).unwrap() else { panic!() };
    assert!(found.is_empty(), "a resting file is offered: {found:?}");
    let Response::Library(l) = c.call(Command::GetLibrary).unwrap() else { panic!() };
    assert_eq!((l.plugins[0].keep, l.plugins[0].in_use.as_slice()), (Keep::Resting, &["FX".to_string()][..]));
    shutdown(child, &mut c);
}

/// A setting made, then the engine killed twice (the second time right after
/// it started and rewrote its journal): the setting survives both.
#[test]
fn a_plugin_setting_survives_an_engine_killed_twice() {
    use confluence_api::BusRef;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let pipe = format!("confluence-plugin-killed-{}", std::process::id());

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = BusRef::Id(ids[0]);
    let load =
        Command::LoadPlugin { bus, path: file.display().to_string(), plugin_id: "dev.confluence.test.gain".into() };
    assert!(matches!(c.call(load).unwrap(), Response::Applied { .. }));
    for v in 1..=20 {
        let set = Command::SetParam { bus, param: 1, value: -(v as f64) };
        assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    }
    child.kill();

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let _c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(bus_plugins(&pipe)[0].params[0].value, -20.0);
    child.kill();

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(bus_plugins(&pipe)[0].params[0].value, -20.0, "kept through the second kill too");
    shutdown(child, &mut c);
}

fn editor_window(title: &str) -> Option<windows::Win32::Foundation::HWND> {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: a read-only lookup.
    unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok()
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The engine opens a plugin's editor; it closes when asked, when the plugin
/// is unloaded, and when the engine exits; a change made in it is saved.
#[test]
fn a_plugins_editor_is_opened_by_the_engine_and_its_changes_are_saved() {
    use confluence_api::BusRef;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, SendMessageW, WM_LBUTTONDOWN};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let pipe = format!("confluence-plugin-editor-{}", std::process::id());
    let title = format!("Confluence Test Gain — Editor bus {}", std::process::id());
    let bus_name = format!("Editor bus {}", std::process::id());

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: bus_name, channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let bus = BusRef::Id(ids[0]);
    let load =
        Command::LoadPlugin { bus, path: file.display().to_string(), plugin_id: "dev.confluence.test.gain".into() };
    assert!(matches!(c.call(load.clone()).unwrap(), Response::Applied { .. }));
    assert!(bus_plugins(&pipe)[0].has_editor);

    assert_eq!(c.call(Command::ShowEditor { bus }).unwrap(), Response::Ok);
    let w = editor_window(&title).expect("the editor window");
    wait_until("editor_open", || bus_plugins(&pipe)[0].editor_open);

    // A moment later the library has a photo of it, and another as it closes.
    let taken = |c: &mut Client| {
        let Response::Library(l) = c.call(Command::GetLibrary).unwrap() else { panic!() };
        let photo = l.plugins.iter().flat_map(|p| &p.photos).find(|p| p.id == "dev.confluence.test.gain");
        (photo.map_or(0, |p| p.stamp), l.photos_dir)
    };
    assert_eq!(taken(&mut c).0, 0, "not before it has drawn itself");
    wait_until("a photo of the editor", || taken(&mut c).0 > 0);
    let (first, photos_dir) = taken(&mut c);
    assert_eq!(std::path::Path::new(&photos_dir), dir.path().join("plugin-photos"));
    assert_eq!(std::fs::read_dir(&photos_dir).unwrap().count(), 1);
    assert_eq!(c.call(Command::HideEditor { bus }).unwrap(), Response::Ok);
    assert!(editor_window(&title).is_none());
    wait_until("the photo of it closing", || taken(&mut c).0 > first);

    // Unloading with the editor open closes it.
    assert_eq!(c.call(Command::ShowEditor { bus }).unwrap(), Response::Ok);
    assert!(matches!(c.call(Command::UnloadPlugin { bus }).unwrap(), Response::Applied { .. }));
    wait_until("the window gone after unloading", || editor_window(&title).is_none());
    let _ = w;
    // Let the old instance be destroyed entirely (nothing else holds its file),
    // so loading it again really loads the file again.
    std::thread::sleep(Duration::from_millis(500));

    // A click in the editor (Gain −12 dB) is saved even if the engine is killed.
    assert!(matches!(c.call(load).unwrap(), Response::Applied { .. }));
    assert_eq!(c.call(Command::ShowEditor { bus }).unwrap(), Response::Ok);
    let w = editor_window(&title).unwrap();
    // SAFETY: a lookup, then a click on the plugin's own window in the engine process.
    let inner = unsafe { FindWindowExW(Some(w), None, windows::core::w!("ConfluenceTestGainEditor"), None) }.unwrap();
    unsafe { SendMessageW(inner, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(LPARAM(0))) };
    wait_until("the edit in the engine", || bus_plugins(&pipe)[0].params[0].value == -12.0);
    std::thread::sleep(Duration::from_millis(300)); // the next publish journals it
    child.kill();
    wait_until("the window gone with the engine", || editor_window(&title).is_none());

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(bus_plugins(&pipe)[0].params[0].value, -12.0, "the editor's change was saved");
    // A clean exit with the editor open.
    let bus = BusRef::Id(bus_plugins(&pipe)[0].bus);
    assert_eq!(c.call(Command::ShowEditor { bus }).unwrap(), Response::Ok);
    shutdown(child, &mut c);
    assert!(editor_window(&title).is_none());
}

/// A plugin scan running when the engine dies must not outlive it.
#[test]
fn scan_processes_end_with_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    std::fs::copy(test_plugin_dll(), clap_dir.join("Slow.clap")).unwrap();
    let mark = dir.path().join("scan-finished");
    let pipe = format!("confluence-scan-orphan-{}", std::process::id());
    let mut cmd = engine_command(&pipe, &journal);
    cmd.arg("--clap-path").arg(&clap_dir);
    cmd.env("CONFLUENCE_TEST_PLUGIN_SLOW_LOAD_MS", "4000").env("CONFLUENCE_TEST_PLUGIN_SLOW_LOAD_MARK", &mark);
    let mut child = Engine(Some(cmd.spawn().unwrap()));
    let _c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    std::thread::sleep(Duration::from_millis(1000)); // the scan of Slow.clap is under way
    child.kill();
    std::thread::sleep(Duration::from_millis(5000));
    assert!(!mark.exists(), "the scan process outlived its engine");
}

fn scenes_now(pipe: &str) -> confluence_api::State {
    confluence_client::Subscription::connect(pipe, Duration::from_secs(10)).unwrap().0
}

/// Scenes are saved with the project; a recall survives a restart, even one in
/// the middle of its morph (the mix comes back where it was going).
#[test]
fn scenes_and_recalls_survive_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-scenes-{}", std::process::id());
    let set = |gain_db| Command::SetPoint { input: 1, output: 2, gain_db, mute: false, invert: false };

    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(matches!(c.call(set(-40.0)).unwrap(), Response::Applied { .. }));
    let save = Command::SaveScene { name: "Quiet".into(), morph_ms: 10_000 };
    assert!(matches!(c.call(save).unwrap(), Response::Applied { .. }));
    assert!(matches!(c.call(set(0.0)).unwrap(), Response::Applied { .. }));
    let st = scenes_now(&pipe);
    assert_eq!(st.scenes.len(), 1);
    assert_eq!(st.current_scene, None);
    assert!(matches!(c.call(Command::RecallScene { name: "Quiet".into() }).unwrap(), Response::Applied { .. }));
    let st = scenes_now(&pipe);
    assert_eq!(st.current_scene.as_deref(), Some("Quiet"));
    assert!(st.morphing, "a 10 s morph is under way");
    child.kill(); // in the middle of it

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let st = scenes_now(&pipe);
    assert_eq!(st.scenes.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Quiet"]);
    assert_eq!(st.points[0].gain_db, -40.0, "where the morph was going");
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(scenes_now(&pipe).points[0].gain_db, -40.0, "and after a clean restart");
    assert!(matches!(c.call(Command::DeleteScene { name: "Quiet".into() }).unwrap(), Response::Applied { .. }));
    shutdown(child, &mut c);
    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(scenes_now(&pipe).scenes.is_empty(), "deleting is saved too");
    shutdown(child, &mut c);
}

/// Action lists and the setlist are saved with the project; a part change runs
/// its list; received MIDI is logged in the monitor.
#[test]
fn action_lists_run_and_survive_restarts() {
    use confluence_api::{Action, ActionList, MidiKind, Setlist, Song, Trigger};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-actions-{}", std::process::id());

    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let set = Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    let list = ActionList {
        name: "on part".into(),
        trigger: Trigger::SongPart { song: "One".into(), part: "B".into() },
        actions: vec![
            Action::RouteGain { input: 0, output: 1, gain_db: -9.0 },
            Action::Midi { device: "Nowhere".into(), bytes: vec![0xB0, 7, 1] },
        ],
    };
    assert!(matches!(c.call(Command::PutActionList { list }).unwrap(), Response::Applied { .. }));
    let setlist = Setlist { songs: vec![Song { name: "One".into(), parts: vec!["A".into(), "B".into()] }] };
    assert!(matches!(c.call(Command::PutSetlist { setlist }).unwrap(), Response::Applied { .. }));
    assert!(matches!(
        c.call(Command::SetSongPart { song: "One".into(), part: "B".into() }).unwrap(),
        Response::Applied { .. }
    ));
    let st = scenes_now(&pipe);
    assert_eq!(st.setlist.part.as_deref(), Some("B"));
    assert_eq!(st.action_lists.len(), 1);
    assert_eq!(st.points[0].gain_db, -9.0, "the action ran");

    c.call(Command::InjectMidi { device: "Pad".into(), bytes: vec![0x92, 36, 100] }).unwrap();
    let st = scenes_now(&pipe);
    let last = st.midi_monitor.last().unwrap();
    assert_eq!(
        (last.device.as_str(), last.channel, last.kind, last.number, last.value),
        ("Pad", 3, MidiKind::NoteOn, 36, 100)
    );
    child.kill(); // the monitor is runtime only

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let st = scenes_now(&pipe);
    assert_eq!(st.action_lists.len(), 1, "the list came back");
    assert_eq!(st.setlist.part.as_deref(), Some("B"), "the part came back");
    assert!(st.midi_monitor.is_empty(), "the monitor starts empty");
    shutdown(child, &mut c);
}

/// MIDI Learn and a bound control over the pipe (messages injected: no MIDI
/// hardware needed); the binding survives a restart.
#[test]
fn a_learned_midi_control_drives_a_route_and_is_kept() {
    use confluence_api::MidiBinding;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-midi-{}", std::process::id());
    let set = Command::SetPoint { input: 1, output: 2, gain_db: -6.0, mute: false, invert: false };
    let inject = |v: u8| Command::InjectMidi { device: "nanoKONTROL2".into(), bytes: vec![0xB0, 7, v] };

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    assert_eq!(c.call(Command::LearnMidi { input: 1, output: 2 }).unwrap(), Response::Ok);
    assert_eq!(scenes_now(&pipe).midi_learning, Some((1, 2)));
    assert!(matches!(c.call(inject(90)).unwrap(), Response::Applied { .. }));
    let st = scenes_now(&pipe);
    let bound = MidiBinding { device: "nanoKONTROL2".into(), channel: 1, cc: 7, input: 1, output: 2 };
    assert_eq!(st.midi_bindings, vec![bound.clone()]);
    assert_eq!(st.midi_learning, None);
    assert!(matches!(c.call(inject(127)).unwrap(), Response::Applied { .. }));
    assert_eq!(scenes_now(&pipe).points[0].gain_db, 12.0);
    let bad = Command::InjectMidi { device: "x".into(), bytes: vec![1, 2, 3, 4] };
    assert!(matches!(c.call(bad).unwrap(), Response::Error(_)));
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let st = scenes_now(&pipe);
    assert_eq!(st.midi_bindings, vec![bound]);
    assert_eq!(st.points[0].gain_db, 12.0);
    shutdown(child, &mut c);
}

#[test]
fn a_script_reacts_to_midi_and_survives_a_restart() {
    use confluence_api::ScriptStatus;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-script-{}", std::process::id());
    let source = "function on_midi(m)
        if m.kind == 'note_on' then confluence.set_route(1, 2, -m.note) end
    end";
    let note = |n: u8| Command::InjectMidi { device: "Pad".into(), bytes: vec![0x90, n, 100] };

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let set = Command::SetScript { name: "notes".into(), source: source.into(), enabled: true };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    let broken = Command::SetScript { name: "broken".into(), source: "function (".into(), enabled: true };
    assert!(matches!(c.call(broken).unwrap(), Response::Applied { .. }));
    assert!(matches!(c.call(note(10)).unwrap(), Response::Applied { .. }));
    let st = scenes_now(&pipe);
    assert_eq!((st.points.len(), st.points[0].gain_db), (1, -10.0));
    assert_eq!(st.scripts.len(), 2);
    assert!(matches!(&st.scripts[0].status, ScriptStatus::Stopped(why) if !why.is_empty()), "broken");
    assert_eq!(st.scripts[1].status, ScriptStatus::Running);
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let st = scenes_now(&pipe);
    assert_eq!(st.points[0].gain_db, -10.0, "the script's edit was saved");
    assert_eq!(st.scripts[1].status, ScriptStatus::Running, "the script came back");
    assert!(matches!(c.call(note(20)).unwrap(), Response::Applied { .. }));
    assert_eq!(scenes_now(&pipe).points[0].gain_db, -20.0, "and runs");
    shutdown(child, &mut c);

    // That start rewrote the journal as the current state: scripts kept.
    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(scenes_now(&pipe).scripts.len(), 2, "kept by compaction");
    shutdown(child, &mut c);
}

/// Scriptlets process injected MIDI over the pipe, and the chain survives a
/// restart (it is journaled) with its library reloaded from the folder.
#[test]
fn scriptlets_process_midi_and_the_chain_survives_a_restart() {
    use confluence_api::ScriptletStatus;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-scriptlet-{}", std::process::id());
    let library = dir.path().join("scriptlets");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(
        library.join("up.luau"),
        "return { name = 'Up', description = 'twelve up', author = 'test', version = '1',
            process = function(e) if e.kind == 'note_on' then e.number = e.number + 12 end return { e } end }",
    )
    .unwrap();
    let note = |n: u8| Command::InjectMidi { device: "Pad".into(), bytes: vec![0x90, n, 100] };
    let script = Command::SetScript {
        name: "catch".into(),
        source: "function on_midi(m) if m.kind == 'note_on' then confluence.set_route(1, 2, -m.note) end end".into(),
        enabled: true,
    };

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(matches!(c.call(script).unwrap(), Response::Applied { .. }));
    let chain = Command::SetScriptletChain { chain: vec!["up.luau".into()] };
    assert!(matches!(c.call(chain).unwrap(), Response::Applied { .. }));
    let st = scenes_now(&pipe);
    assert_eq!(st.scriptlet_chain, ["up.luau"]);
    assert_eq!(
        (&st.scriptlets[0].name, &st.scriptlets[0].description, st.scriptlets[0].status.clone()),
        (&"Up".to_string(), &"twelve up".to_string(), ScriptletStatus::Running)
    );
    assert!(matches!(c.call(note(10)).unwrap(), Response::Applied { .. }));
    assert_eq!(scenes_now(&pipe).points[0].gain_db, -22.0, "the script saw the raised note");
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let st = scenes_now(&pipe);
    assert_eq!(st.scriptlet_chain, ["up.luau"], "the chain was journaled");
    assert_eq!(st.scriptlets[0].status, ScriptletStatus::Running, "its library file came back");
    assert!(matches!(c.call(note(20)).unwrap(), Response::Applied { .. }));
    assert_eq!(scenes_now(&pipe).points[0].gain_db, -32.0, "and it still runs");
    shutdown(child, &mut c);
}

/// A free UDP port on loopback (taken again by an engine just after).
fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn spawn_net(pipe: &str, journal: &std::path::Path, port: u16) -> Engine {
    let mut cmd = engine_command(pipe, journal);
    cmd.arg("--clap-path").arg(no_plugins(journal));
    cmd.args(["--net-port", &port.to_string()]);
    Engine(Some(cmd.spawn().unwrap()))
}

/// The health of the slot fed by device `device`.
fn net_health(c: &mut Client, pipe: &str, device: &str) -> Option<confluence_api::SlotHealth> {
    let (state, _sub) = confluence_client::Subscription::connect(pipe, Duration::from_secs(10)).unwrap();
    let id = state.slots.iter().find(|s| s.device == device)?.id;
    match c.call(Command::Health).unwrap() {
        Response::Health { slots, .. } => slots.into_iter().find(|h| h.id == id),
        other => panic!("{other:?}"),
    }
}

#[test]
fn two_engines_stream_to_each_other_over_the_network() {
    use confluence_api::DeviceKind;
    let dir = tempfile::tempdir().unwrap();
    let (ja, jb) = (dir.path().join("a").join("journal.bin"), dir.path().join("b").join("journal.bin"));
    std::fs::create_dir_all(ja.parent().unwrap()).unwrap();
    std::fs::create_dir_all(jb.parent().unwrap()).unwrap();
    let (pa, pb) =
        (format!("confluence-net-a-{}", std::process::id()), format!("confluence-net-b-{}", std::process::id()));
    let (port_a, port_b) = (free_udp_port(), free_udp_port());

    let a = spawn_net(&pa, &ja, port_a);
    let b = spawn_net(&pb, &jb, port_b);
    let mut ca = Client::connect(&pa, Duration::from_secs(10)).unwrap();
    let mut cb = Client::connect(&pb, Duration::from_secs(10)).unwrap();
    let send = Command::AddDevice { kind: DeviceKind::NetSend, name: format!("127.0.0.1:{port_b}/Main:2") };
    assert!(matches!(ca.call(send).unwrap(), Response::Added { .. } | Response::SlotsAdded(_)), "send stream added");

    // B hears the stream before anyone adds it.
    wait_until("the stream heard by B", || match cb.call(Command::ListDevices).unwrap() {
        Response::Devices(d) => {
            d.iter().any(|x| x.kind == DeviceKind::NetReceive && x.name == "127.0.0.1/Main" && x.inputs == 2)
        }
        _ => false,
    });
    let recv = Command::AddDevice { kind: DeviceKind::NetReceive, name: "127.0.0.1/Main".into() };
    assert!(matches!(cb.call(recv).unwrap(), Response::Added { .. } | Response::SlotsAdded(_)), "receive stream added");
    let device = "net-in:127.0.0.1/Main";
    wait_until("packets in B's slot", || {
        net_health(&mut cb, &pb, device).and_then(|h| h.net).is_some_and(|n| n.packets > 500)
    });
    let h = net_health(&mut cb, &pb, device).unwrap();
    let n = h.net.unwrap();
    assert_eq!((n.lost, n.late, n.malformed), (0, 0, 0), "{h:?}");
    assert!(!h.device_lost, "{h:?}");

    // A stops: B's stream is reported lost, its slot kept.
    shutdown(a, &mut ca);
    wait_until("B notices", || net_health(&mut cb, &pb, device).is_some_and(|h| h.device_lost));

    // B restarts: the stream comes back on its own, from a restarted A.
    shutdown(b, &mut cb);
    let a = spawn_net(&pa, &ja, port_a);
    let b = spawn_net(&pb, &jb, port_b);
    let mut ca = Client::connect(&pa, Duration::from_secs(10)).unwrap();
    let mut cb = Client::connect(&pb, Duration::from_secs(10)).unwrap();
    wait_until("packets after both restarted", || {
        net_health(&mut cb, &pb, device).and_then(|h| h.net).is_some_and(|n| n.packets > 100)
    });
    shutdown(a, &mut ca);
    shutdown(b, &mut cb);
}

#[test]
fn a_vban_stream_and_its_routes_survive_an_engine_that_is_killed() {
    use confluence_api::DeviceKind;
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-vban-test-{}", std::process::id());
    let port = free_udp_port();
    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(c.call(Command::ListFoundPeers).unwrap(), Response::FoundPeers(vec![]));
    let name = format!("127.0.0.1:{port}/Mix:2");
    for kind in [DeviceKind::VbanSend, DeviceKind::VbanReceive] {
        let r = c.call(Command::AddDevice { kind, name: name.clone() }).unwrap();
        assert!(matches!(r, Response::Added { .. } | Response::SlotsAdded(_)), "{r:?}");
    }
    let state = scenes_now(&pipe);
    let first = |device: String| state.slots.iter().find(|s| s.device == device).unwrap().clone();
    let (send, receive) = (first(format!("vban-out:{name}")), first(format!("vban-in:{name}")));
    let set = Command::SetPoint {
        input: receive.first_input,
        output: send.first_output + 1,
        gain_db: -7.0,
        mute: false,
        invert: false,
    };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    let points = scenes_now(&pipe).points;
    child.kill();

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(scenes_now(&pipe).points, points);
    let device = format!("vban-in:{name}");
    wait_until("packets after the restart", || {
        net_health(&mut c, &pipe, &device).and_then(|h| h.net).is_some_and(|n| n.packets > 100)
    });
    let n = net_health(&mut c, &pipe, &device).unwrap().net.unwrap();
    assert_eq!((n.lost, n.malformed, n.mismatched), (0, 0, 0), "{n:?}");
    shutdown(child, &mut c);
}

#[test]
fn a_devices_colour_survives_a_killed_engine_and_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let binding = r#"{"master":null,"devices":[{"kind":"Asio","name":"no such driver (test)",
        "first_input":0,"inputs":2,"first_output":0,"outputs":2}]}"#;
    std::fs::write(dir.path().join("devices.json"), binding).unwrap();
    let pipe = format!("confluence-colour-{}", std::process::id());
    let colour_now = |c: &mut Client| -> Option<[u8; 3]> {
        let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
        slots.iter().find(|s| s.device == "asio:no such driver (test)").expect("the device's slot").color
    };

    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let id = slots[0].id;
    let set = Command::SetSlotColor { id, color: Some([0x40, 0xa0, 0xff]) };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    assert_eq!(colour_now(&mut c), Some([0x40, 0xa0, 0xff]));
    child.kill(); // no compaction: the appended record must do

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(colour_now(&mut c), Some([0x40, 0xa0, 0xff]), "kept after a kill");
    shutdown(child, &mut c); // compacts the journal

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(colour_now(&mut c), Some([0x40, 0xa0, 0xff]), "kept by compaction");
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let reset = Command::SetSlotColor { id: slots[0].id, color: None };
    assert!(matches!(c.call(reset).unwrap(), Response::Applied { .. }));
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(colour_now(&mut c), None, "back to the default for good");
    shutdown(child, &mut c);
}

#[test]
fn a_version_1_setup_migrates_once_with_backups() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let devices = dir.path().join("devices.json");
    // Nine Windows outputs (one too many) and a VASIO; no VAIO driver in tests.
    let fixture =
        std::fs::read_to_string(format!("{}/tests/fixtures/devices-v1-overflow.json", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&fixture).unwrap();
    v["devices"].as_array_mut().unwrap().retain(|d| d["kind"] != "Vaio");
    std::fs::write(&devices, serde_json::to_string(&v).unwrap()).unwrap();
    {
        let (mut j, _) = confluence_engine::journal::Journal::open(&journal).unwrap();
        j.append(&Command::SetColor { key: "wasapi-out:Out 1".into(), color: Some([1, 2, 3]) }).unwrap();
    }
    let pipe = format!("confluence-migrate-{}", std::process::id());

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    // A served request means start-up (and the migration) has finished.
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    assert!(dir.path().join("devices.v1.json").exists(), "devices backed up");
    assert!(dir.path().join("journal.v1.bin").exists(), "journal backed up");
    assert!(std::fs::read_to_string(&devices).unwrap().contains("\"version\": 2"));
    let state = scenes_now(&pipe);
    assert!(state.notices.iter().any(|n| n.contains("Out 9")), "{:?}", state.notices);
    let mut firsts: Vec<u32> =
        slots.iter().filter(|s| s.device.starts_with("wasapi-out:")).map(|s| s.first_output).collect();
    firsts.sort();
    // The outputs are offline here (no such endpoints), but keep their channels.
    assert_eq!(firsts, vec![0, 2, 4, 6, 8, 10, 12, 14]);
    let out1 = slots.iter().find(|s| s.device == "wasapi-out:Out 1").unwrap();
    assert_eq!(out1.color, Some([1, 2, 3]), "the colour moved to its position");
    let backup_len = std::fs::metadata(dir.path().join("devices.v1.json")).unwrap().len();
    shutdown(child, &mut c);

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    c.call(Command::ListSlots).unwrap();
    assert_eq!(std::fs::metadata(dir.path().join("devices.v1.json")).unwrap().len(), backup_len, "not migrated twice");
    let state = scenes_now(&pipe);
    assert!(!state.notices.iter().any(|n| n.contains("Out 9")), "the note was a one-time one");
    shutdown(child, &mut c);
}

#[test]
fn routes_moved_by_a_swap_survive_an_engine_that_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-swap-kill-{}", std::process::id());
    let pos = |s: &str| -> confluence_api::PosId { s.parse().unwrap() };
    let fill = |p: &str, name: &str| Command::FillPosition {
        pos: pos(p),
        kind: confluence_api::DeviceKind::NetSend,
        name: name.into(),
    };
    let first_output = |c: &mut Client, stream: &str| {
        let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
        let device = format!("net-out:127.0.0.1:9/{stream}");
        slots.iter().find(|s| s.device.starts_with(&device)).unwrap().first_output
    };
    let points = |c: &mut Client| {
        let Response::Points(p) = c.call(Command::ListPoints).unwrap() else { panic!() };
        p.into_iter().map(|p| (p.input, p.output)).collect::<Vec<_>>()
    };
    let mut engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert!(matches!(c.call(fill("net-out:1", "127.0.0.1:9/A:2")).unwrap(), Response::Added { .. }));
    assert!(matches!(c.call(fill("net-out:2", "127.0.0.1:9/B:2")).unwrap(), Response::Added { .. }));
    let before = first_output(&mut c, "A");
    let set = Command::SetPoint { input: 0, output: before + 1, gain_db: -6.0, mute: false, invert: false };
    assert!(matches!(c.call(set).unwrap(), Response::Applied { .. }));
    // Another stream, of eight channels, does not fit where it is (net-out:2 follows it): it moves, its route with it.
    let r = c.call(fill("net-out:1", "127.0.0.1:9/C:8")).unwrap();
    assert!(matches!(r, Response::Added { .. }), "{r:?}");
    let after = first_output(&mut c, "C");
    assert_ne!(after, before, "moved to a free block");
    assert_eq!(points(&mut c), vec![(0, after + 1)]);
    engine.kill(); // no clean shutdown: only what was saved counts
    let _engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(first_output(&mut c, "C"), after);
    assert_eq!(points(&mut c), vec![(0, after + 1)], "the route is where the swap moved it");
    c.call(Command::Shutdown).unwrap();
}

#[test]
fn custom_names_survive_an_engine_that_is_killed_and_a_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-labels-{}", std::process::id());
    let mut engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
    let vasio = slots.iter().find(|s| s.name == "VASIO A").expect("a fresh setup has VASIO A").id;
    let set = |name: &str, channel| Command::SetSlotLabel { id: vasio, channel, name: Some(name.into()) };
    let ch = Some(confluence_api::ChannelRef { input: true, index: 0 });
    assert!(matches!(c.call(set("Ableton", None)).unwrap(), Response::Applied { .. }));
    assert!(matches!(c.call(set("Kick", ch)).unwrap(), Response::Applied { .. }));
    engine.kill();
    let mut engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let names = |c: &mut Client| {
        let Response::Slots(slots) = c.call(Command::ListSlots).unwrap() else { panic!() };
        let s = slots.into_iter().find(|s| s.name == "VASIO A").unwrap();
        (s.label, s.input_labels.first().cloned().flatten())
    };
    assert_eq!(names(&mut c), (Some("Ableton".into()), Some("Kick".into())));
    // A compaction (removing a slot rewrites the journal) keeps them too.
    let bus = Command::AddBus { name: "Verb".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(bus).unwrap() else { panic!() };
    assert!(matches!(c.call(Command::RemoveSlot { id: ids[0] }).unwrap(), Response::Applied { .. }));
    engine.kill();
    let _engine = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(names(&mut c), (Some("Ableton".into()), Some("Kick".into())));
    c.call(Command::Shutdown).unwrap();
}

fn bus_chain(pipe: &str) -> Vec<confluence_api::ChainEffect> {
    let (state, _sub) = confluence_client::Subscription::connect(pipe, Duration::from_secs(10)).unwrap();
    state.bus_chains.into_iter().next().map(|c| c.effects).unwrap_or_default()
}

/// What a chain is, without what differs between runs (slot ids, texts).
fn outline(chain: &[confluence_api::ChainEffect]) -> Vec<(u32, String, bool, Vec<f64>)> {
    let values = |e: &confluence_api::ChainEffect| e.plugin.params.iter().map(|p| p.value).collect();
    chain.iter().map(|e| (e.key, e.plugin.info.name.clone(), e.bypassed, values(e))).collect()
}

fn must(c: &mut Client, cmd: Command) -> Response {
    let r = c.call(cmd.clone()).unwrap();
    assert!(!matches!(r, Response::Error(_)), "{cmd:?}: {r:?}");
    r
}

/// Macros, modulators and learned controls over the pipe, on a built-in and a
/// plugin: what a window sees, undo, a preset, and two hard stops.
#[test]
fn macros_modulators_and_learned_controls_work_over_the_pipe() {
    use confluence_api::{
        BusRef, ControlTarget, EffectSource, Event, LfoShape, MacroLink, ModLink, ModSource, Modulator,
    };
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let pipe = format!("confluence-macros-{}", std::process::id());
    let state = |pipe: &str| confluence_client::Subscription::connect(pipe, Duration::from_secs(10)).unwrap().0;

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let (bus, fx) = (BusRef::Id(ids[0]), |key| BusRef::IdFx(ids[0], key));
    let plugin =
        EffectSource::Plugin { path: file.display().to_string(), plugin_id: "dev.confluence.test.gain".into() };
    for source in [EffectSource::Builtin { name: "limiter".into() }, plugin] {
        must(&mut c, Command::InsertEffect { bus, position: 9, source, key: None });
    }
    // The limiter's drive (0 to 24 dB) and the plugin's gain (-60 to 12 dB).
    let gain = 1;
    let links =
        vec![MacroLink { key: 0, param: 0, from: 0.0, to: 1.0 }, MacroLink { key: 1, param: gain, from: 1.0, to: 0.5 }];
    must(&mut c, Command::EditMacro { bus, index: 0, name: Some("Push".into()), links });
    must(&mut c, Command::SetMacro { bus, index: 0, value: 0.5 });
    let values = |pipe: &str| {
        let chain = bus_chain(pipe);
        let value = |e: usize, id| chain[e].plugin.params.iter().find(|p| p.id == id).unwrap().value;
        (value(0, 0), value(1, gain))
    };
    assert_eq!(values(&pipe), (12.0, -6.0));

    // Learned from the next control change, then it turns the macro.
    let target = ControlTarget::Macro { bus, index: 0 };
    let cc = |value| Command::InjectMidi { device: "Pad".into(), bytes: vec![0xB0, 20, value] };
    must(&mut c, Command::LearnControl { target: Some(target) });
    assert_eq!(state(&pipe).control_learning, Some(target));
    must(&mut c, cc(1));
    must(&mut c, cc(127));
    let s = state(&pipe);
    assert_eq!((s.control_bindings.len(), s.control_bindings[0].target, s.control_learning), (1, target, None));
    assert_eq!((s.bus_controls[0].macros[0].value, values(&pipe)), (1.0, (24.0, -24.0)));

    // A modulator is seen moving, with the meters; the state stays still.
    let (before, mut sub) =
        confluence_client::Subscription::connect_with_meters(&pipe, Duration::from_secs(10)).unwrap();
    let source = ModSource::Lfo { shape: LfoShape::Sine, rate_hz: 5.0, phase: 0.0 };
    let links = [0, 1].map(|key| ModLink { key, param: if key == 0 { 0 } else { gain }, depth: -0.25 }).to_vec();
    let put = |on| Command::PutModulator {
        bus,
        index: 0,
        to: Some(Modulator { on, source: source.clone(), links: links.clone() }),
    };
    must(&mut c, put(true));
    let mut seen = std::collections::BTreeSet::new();
    let mut changes = Vec::new();
    while seen.len() < 20 {
        match sub.recv().unwrap() {
            Event::Modulated(m) => seen.extend(m.iter().map(|m| (m.key, (m.value * 1e3) as i64))),
            Event::Changed { changes: more, .. } => changes.extend(more),
            _ => {}
        }
    }
    must(&mut c, put(false));
    loop {
        match sub.recv().unwrap() {
            Event::Modulated(m) if m.is_empty() => break,
            Event::Changed { changes: more, .. } => changes.extend(more),
            _ => {}
        }
    }
    // The plugin's text for the value the macro set may still come in.
    let moved = |c: &&confluence_api::Change| match c {
        confluence_api::Change::EffectParamChanged { key, value, .. } => *value != [24.0, -24.0][*key as usize],
        confluence_api::Change::ParamChanged { .. } => true,
        _ => false,
    };
    assert_eq!(changes.iter().find(moved), None, "modulation is not a change");
    must(&mut c, put(true));
    let now = state(&pipe);
    let shown = |s: &confluence_api::State| outline(&s.bus_chains[0].effects);
    assert_eq!(shown(&now), shown(&before));

    // Undo: the modulator's switches, then the macro (MIDI moves are not steps).
    let link_count = |s: &confluence_api::State| s.bus_controls[0].macros[0].links.len();
    must(&mut c, Command::UnloadPlugin { bus: fx(1) });
    assert_eq!(link_count(&state(&pipe)), 1);
    must(&mut c, Command::Undo);
    let back = state(&pipe);
    assert_eq!((link_count(&back), shown(&back)), (2, shown(&now)));
    assert_eq!(back.bus_controls, now.bus_controls);

    // A chain preset brings the macros and modulators along.
    must(&mut c, Command::SaveChainPreset { bus, name: "Moving".into() });
    must(&mut c, Command::ClearChain { bus });
    assert_eq!(link_count(&state(&pipe)), 0);
    must(&mut c, Command::LoadChainPreset { bus, name: "Moving".into() });
    assert_eq!(state(&pipe).bus_controls, now.bus_controls);

    // Killed twice: from the journal's records, then from its compacted form.
    for _ in 0..2 {
        child.kill();
        child = spawn_with_plugins(&pipe, &journal, &clap_dir);
        c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
        let s = state(&pipe);
        let id = s.bus_chains[0].bus;
        let there = |b: &confluence_api::BusControls| confluence_api::BusControls { bus: id, ..b.clone() };
        assert_eq!(s.bus_controls, [there(&now.bus_controls[0])]);
        assert_eq!(shown(&s), shown(&now));
        assert_eq!(s.control_bindings[0].target, ControlTarget::Macro { bus: BusRef::Id(id), index: 0 });
    }
    must(&mut c, cc(0));
    assert_eq!(values(&pipe), (0.0, 12.0));
    shutdown(child, &mut c);
}

/// A chain of plugins and built-ins, changed in every way over the pipe,
/// comes back the same: from the journal's own records (the engine is killed)
/// and from its compacted form (it is killed again).
#[test]
fn a_mixed_chain_survives_an_engine_killed_twice() {
    use confluence_api::{BusRef, EffectSource};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let path = file.display().to_string();
    let pipe = format!("confluence-chain-killed-{}", std::process::id());

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let (bus, fx) = (BusRef::Id(ids[0]), |key| BusRef::IdFx(ids[0], key));
    let gain = "dev.confluence.test.gain".to_string();
    let insert = |position, source| Command::InsertEffect { bus, position, source, key: None };
    let builtin = |name: &str| EffectSource::Builtin { name: name.into() };
    let plugin = EffectSource::Plugin { path: path.clone(), plugin_id: gain.clone() };
    must(&mut c, insert(0, builtin("limiter")));
    let r = must(&mut c, insert(0, plugin));
    assert!(matches!(r, Response::EffectAdded { key: 1, .. }), "{r:?}");
    must(&mut c, insert(9, builtin("equalizer")));
    must(&mut c, Command::SetParam { bus: fx(1), param: 1, value: -6.0 });
    must(&mut c, Command::SetParam { bus: fx(0), param: 0, value: 3.0 });
    must(&mut c, Command::SaveScene { name: "Quiet".into(), morph_ms: 0 });
    let r = must(&mut c, Command::CopyEffect { from: fx(1), to: bus, position: 1 });
    assert!(matches!(r, Response::EffectAdded { key: 3, .. }), "{r:?}");
    must(&mut c, Command::SetEffectBypass { bus: fx(3), bypass: true });
    must(&mut c, Command::MoveEffect { bus: fx(1), position: 3 });
    must(&mut c, Command::SetParam { bus: fx(1), param: 1, value: -20.0 });
    must(&mut c, Command::LoadPlugin { bus: fx(0), path, plugin_id: gain });
    must(&mut c, Command::UnloadPlugin { bus: fx(2) });
    // Unloading the first effect by its plain name must not be replayed as
    // unloading whichever is first by then.
    must(&mut c, insert(0, builtin("drive")));
    must(&mut c, Command::UnloadPlugin { bus });
    let want = outline(&bus_chain(&pipe));
    let shown: Vec<_> = want.iter().map(|(key, name, off, _)| (*key, name.as_str(), *off)).collect();
    let name = "Confluence Test Gain";
    assert_eq!(shown, [(3, name, true), (0, name, false), (1, name, false)]);
    assert_eq!(bus_plugins(&pipe).len(), 1, "older clients see one effect per bus");
    // The whole chain goes and comes back, plugins from files included.
    must(&mut c, Command::ClearChain { bus });
    assert!(bus_chain(&pipe).is_empty());
    must(&mut c, Command::Undo);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while outline(&bus_chain(&pipe)) != want {
        assert!(std::time::Instant::now() < deadline, "undone to {:?}", outline(&bus_chain(&pipe)));
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill();

    for run in ["from its records", "compacted"] {
        let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
        let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
        assert_eq!(outline(&bus_chain(&pipe)), want, "{run}");
        if run == "compacted" {
            must(&mut c, Command::RecallScene { name: "Quiet".into() });
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while bus_chain(&pipe)[2].plugin.params[0].value != -6.0 {
                assert!(std::time::Instant::now() < deadline, "the scene never reached the second effect");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        child.kill();
    }

    // The plugin's file goes: its effects keep their places and settings.
    std::fs::rename(&file, clap_dir.join("away.bin")).unwrap();
    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let _c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let missing = bus_chain(&pipe);
    assert_eq!(missing.iter().map(|e| e.key).collect::<Vec<_>>(), [3, 0, 1]);
    assert!(missing.iter().all(|e| matches!(e.plugin.status, confluence_api::PluginStatus::Failed(_))));
    child.kill();
    std::fs::rename(clap_dir.join("away.bin"), &file).unwrap();
    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(bus_chain(&pipe).iter().map(|e| e.key).collect::<Vec<_>>(), [3, 0, 1]);
    assert_eq!(bus_chain(&pipe)[2].plugin.params[0].value, -6.0);
    shutdown(child, &mut c);
}

#[test]
fn presets_are_saved_loaded_and_deleted_over_the_pipe() {
    use confluence_api::{BusRef, EffectSource};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let pipe = format!("confluence-presets-{}", std::process::id());

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::AddBus { name: "FX".into(), channels: 2, first_input: None, first_output: None };
    let Response::Added { ids, .. } = c.call(add).unwrap() else { panic!() };
    let (bus, fx) = (BusRef::Id(ids[0]), |key| BusRef::IdFx(ids[0], key));

    // A factory chain, then one of its effects changed, saved and brought back.
    must(&mut c, Command::LoadChainPreset { bus, name: "Voice Broadcast".into() });
    let voice = outline(&bus_chain(&pipe));
    assert_eq!(voice.len(), 4);
    let set = |value| Command::SetParam { bus: fx(3), param: 0, value };
    must(&mut c, set(11.0));
    must(&mut c, Command::SaveEffectPreset { bus: fx(3), name: "Hot".into() });
    must(&mut c, set(0.0));
    must(&mut c, Command::LoadEffectPreset { bus: fx(3), name: "hot".into() });
    assert_eq!(bus_chain(&pipe)[3].plugin.params[0].value, 11.0);
    let r = c.call(Command::LoadEffectPreset { bus: fx(0), name: "Hot".into() }).unwrap();
    assert_eq!(r, Response::Error("no preset named Hot".into()), "it is for the limiter only");
    let r = c.call(Command::DeleteChainPreset { name: "Voice Broadcast".into() }).unwrap();
    assert!(matches!(r, Response::Error(_)), "{r:?}");

    // A chain with a plugin, its state included.
    let plugin =
        EffectSource::Plugin { path: file.display().to_string(), plugin_id: "dev.confluence.test.gain".into() };
    let r = must(&mut c, Command::InsertEffect { bus, position: 0, source: plugin, key: None });
    let Response::EffectAdded { key, .. } = r else { panic!() };
    must(&mut c, Command::SetParam { bus: fx(key), param: 1, value: -9.0 });
    must(&mut c, Command::SetEffectBypass { bus: fx(1), bypass: true });
    must(&mut c, Command::SaveChainPreset { bus, name: "Mine".into() });
    let without_keys = |chain: &[confluence_api::ChainEffect]| -> Vec<_> {
        outline(chain).into_iter().map(|(_, name, off, values)| (name, off, values)).collect()
    };
    let want = without_keys(&bus_chain(&pipe));
    must(&mut c, Command::ClearChain { bus });
    assert!(bus_chain(&pipe).is_empty() && bus_plugins(&pipe).is_empty());
    must(&mut c, Command::LoadChainPreset { bus, name: "Mine".into() });
    assert_eq!(without_keys(&bus_chain(&pipe)), want);
    child.kill();

    // Both the chain and the presets are still there.
    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(without_keys(&bus_chain(&pipe)), want);
    let own = |c: &mut Client| {
        let Response::ChainPresets(p) = c.call(Command::ListChainPresets).unwrap() else { panic!() };
        p.into_iter().filter(|p| !p.factory).map(|p| p.name).collect::<Vec<_>>()
    };
    assert_eq!(own(&mut c), ["Mine"]);
    must(&mut c, Command::DeleteChainPreset { name: "Mine".into() });
    assert!(own(&mut c).is_empty());
    let list = Command::ListEffectPresets { effect: Some("limiter".into()) };
    let Response::EffectPresets(p) = c.call(list).unwrap() else { panic!() };
    assert!(p.iter().any(|p| p.name == "Hot" && !p.factory) && p.iter().any(|p| p.factory));

    // A chain preset whose plugin is gone changes nothing. (The bus has
    // another id since the restart.)
    let (state, _) = confluence_client::Subscription::connect(&pipe, Duration::from_secs(10)).unwrap();
    let bus = BusRef::Id(state.bus_chains[0].bus);
    must(&mut c, Command::SaveChainPreset { bus, name: "Gone".into() });
    must(&mut c, Command::LoadChainPreset { bus, name: "Stream Master".into() });
    let before = outline(&bus_chain(&pipe));
    let presets = dir.path().join("presets").join("chains");
    let saved = std::fs::read_dir(&presets).unwrap().next().unwrap().unwrap().path();
    let text = std::fs::read_to_string(&saved).unwrap().replace("dev.confluence.test.gain", "dev.example.gone");
    std::fs::write(&saved, text).unwrap();
    let r = c.call(Command::LoadChainPreset { bus, name: "Gone".into() }).unwrap();
    assert!(matches!(r, Response::Error(_)), "{r:?}");
    assert_eq!(outline(&bus_chain(&pipe)), before);
    shutdown(child, &mut c);
}

/// An effect in a route, a copy of its bus and the bus taken out again, with a
/// plugin from a file: one undo step each, and kept by an engine that is killed.
#[test]
fn an_effect_goes_into_a_route_and_out_again_over_the_pipe() {
    use confluence_api::{BusRef, EffectSource};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let clap_dir = dir.path().join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let pipe = format!("confluence-splice-{}", std::process::id());
    let points = |c: &mut Client| match c.call(Command::ListPoints).unwrap() {
        Response::Points(p) => p,
        r => panic!("{r:?}"),
    };
    let point = |input, output, gain_db, mute, invert| PointState { input, output, gain_db, mute, invert };
    let buses = |c: &mut Client| match c.call(Command::ListSlots).unwrap() {
        Response::Slots(s) => s.into_iter().filter(|s| s.is_bus()).collect::<Vec<_>>(),
        r => panic!("{r:?}"),
    };

    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    for p in [point(20, 30, -6.0, false, true), point(21, 31, -6.0, true, false)] {
        let PointState { input, output, gain_db, mute, invert } = p;
        must(&mut c, Command::SetPoint { input, output, gain_db, mute, invert });
    }
    let was = points(&mut c);
    let plugin = |id: &str| EffectSource::Plugin { path: file.display().to_string(), plugin_id: id.into() };
    let routes = vec![(20, 30), (21, 31)];
    let bad = Command::SpliceEffect {
        routes: routes.clone(),
        from: vec![],
        to: vec![],
        source: plugin("not.there"),
        name: "X".into(),
    };
    assert!(matches!(c.call(bad).unwrap(), Response::Error(_)));
    assert_eq!((points(&mut c), buses(&mut c).len()), (was.clone(), 0), "nothing half done");

    let source = plugin("dev.confluence.test.gain");
    let r = must(&mut c, Command::SpliceEffect { routes, from: vec![], to: vec![], source, name: "Gain".into() });
    let Response::Added { ids, .. } = r else { panic!("{r:?}") };
    let bus = buses(&mut c).remove(0);
    assert_eq!((bus.id, bus.inputs, bus.name.as_str()), (ids[0], 2, "Gain"));
    let through = points(&mut c);
    assert_eq!(through.len(), 4);
    assert!(through.contains(&point(20, bus.first_output, -6.0, false, true)), "{through:?}");
    assert!(through.contains(&point(bus.first_input + 1, 31, 0.0, false, false)), "{through:?}");
    must(&mut c, Command::SetParam { bus: BusRef::Id(bus.id), param: 1, value: -12.0 });

    let r = must(&mut c, Command::CloneBus { bus: BusRef::Id(bus.id), name: "Gain 2".into() });
    let Response::Added { ids, .. } = r else { panic!("{r:?}") };
    let (state, _) = confluence_client::Subscription::connect(&pipe, Duration::from_secs(10)).unwrap();
    let copy = state.bus_chains.iter().find(|c| c.bus == ids[0]).unwrap();
    assert_eq!(copy.effects[0].plugin.params[0].value, -12.0, "with its settings");
    assert_eq!(points(&mut c).len(), 6, "fed like the first");
    must(&mut c, Command::Undo);
    assert_eq!((points(&mut c), buses(&mut c).len()), (through.clone(), 1));

    must(&mut c, Command::HealBus { bus: BusRef::Id(bus.id) });
    assert_eq!((points(&mut c), buses(&mut c).len()), (was.clone(), 0));
    must(&mut c, Command::Undo);
    assert_eq!(points(&mut c), through);
    child.kill();

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    assert_eq!(points(&mut c), through, "kept");
    assert_eq!(bus_chain(&pipe)[0].plugin.params[0].value, -12.0);
    shutdown(child, &mut c);
}

/// A clap folder with the test plugins, and what loads its synth.
fn synth_folder(dir: &std::path::Path) -> (std::path::PathBuf, confluence_api::EffectSource) {
    let clap_dir = dir.join("clap");
    std::fs::create_dir(&clap_dir).unwrap();
    let file = clap_dir.join("Test.clap");
    std::fs::copy(test_plugin_dll(), &file).unwrap();
    let source = confluence_api::EffectSource::Plugin {
        path: file.display().to_string(),
        plugin_id: "dev.confluence.test.synth".into(),
    };
    (clap_dir, source)
}

fn play(c: &mut Client, bytes: &[u8]) {
    must(c, Command::InjectMidi { device: "Keys".into(), bytes: bytes.to_vec() });
}

/// The synth's own count of what it plays (its level, voices, key, bend,
/// wheel, pressure, sustain and program, in that order).
fn synth_shows(pipe: &str, bus: u32, key: u32) -> Vec<f64> {
    let state = scenes_now(pipe);
    let chain = state.bus_chains.iter().find(|c| c.bus == bus).unwrap();
    chain.effect(key).unwrap().plugin.params.iter().map(|p| p.value).collect()
}

/// An instrument over the pipe: added with only a place to go, played, split,
/// taken to another bus while it runs, undone, and kept by an engine that is
/// killed.
#[test]
fn an_instrument_is_added_played_and_taken_elsewhere_over_the_pipe() {
    use confluence_api::{BusRef, Event, HeldNotes, NoteInput};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let (clap_dir, source) = synth_folder(dir.path());
    let pipe = format!("confluence-synth-{}", std::process::id());
    let mut child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let add = Command::SpliceEffect { routes: vec![], from: vec![], to: vec![30, 31], source, name: "Synth".into() };
    let Response::Added { ids, .. } = must(&mut c, add) else { panic!() };
    let bus = ids[0];
    let state = scenes_now(&pipe);
    assert_eq!(state.playing.instruments, [(bus, 0)]);
    let slot = state.slots.iter().find(|s| s.id == bus).unwrap().clone();
    let ways: Vec<_> = state.points.iter().map(|p| (p.input, p.output)).collect();
    assert_eq!(ways, [(slot.first_input, 30), (slot.first_input + 1, 31)]);
    // One step takes it all back, one brings it all again.
    must(&mut c, Command::Undo);
    let state = scenes_now(&pipe);
    assert_eq!((state.slots.iter().filter(|s| s.is_bus()).count(), state.points.len()), (0, 0));
    must(&mut c, Command::Redo);
    let state = scenes_now(&pipe);
    let bus = state.slots.iter().find(|s| s.is_bus()).unwrap().id;
    assert_eq!((state.playing.instruments, state.points.len()), (vec![(bus, 0)], 2));

    // Its light, for who asks for meters.
    let (_, mut sub) = confluence_client::Subscription::connect_with_meters(&pipe, Duration::from_secs(10)).unwrap();
    let mut light = |what: &str, want: &dyn Fn(&HeldNotes) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if matches!(sub.recv().unwrap(), Event::Notes(n) if n.iter().any(|n| n.bus == bus && want(n))) {
                return;
            }
        }
        panic!("no light for {what}");
    };
    let split = NoteInput { high: 59, transpose: 12, ..Default::default() };
    must(&mut c, Command::SetNoteInput { bus: BusRef::Id(bus), input: Some(split.clone()) });
    play(&mut c, &[0x90, 60, 100]); // not its half
    play(&mut c, &[0x90, 40, 100]);
    play(&mut c, &[0xE0, 0, 127]);
    play(&mut c, &[0xB0, 1, 99]);
    light("a held key", &|n| (n.held, n.last) == (1, 52));
    wait_until("the synth to play", || {
        let p = synth_shows(&pipe, bus, 0);
        p[1] == 1.0 && p[2] == 52.0 && p[3] > 0.9 && p[4] == 99.0
    });
    play(&mut c, &[0xB0, 64, 127]);
    play(&mut c, &[0x80, 40, 0]);
    light("a key let go", &|n| n.held == 0);
    wait_until("the pedal to hold it", || {
        let p = synth_shows(&pipe, bus, 0);
        p[1] == 1.0 && p[6] == 1.0
    });
    must(&mut c, Command::Panic);
    wait_until("silence", || {
        let p = synth_shows(&pipe, bus, 0);
        p[1] == 0.0 && p[6] == 0.0
    });

    // To a bus of its own, with a key held; then into the chain of another.
    must(&mut c, Command::SetParam { bus: BusRef::Id(bus), param: 1, value: 0.5 });
    play(&mut c, &[0x90, 40, 100]);
    let extract = Command::ExtractEffect {
        effect: BusRef::IdFx(bus, 0),
        routes: vec![(slot.first_input, 30), (slot.first_input + 1, 31)],
        from: vec![],
        to: vec![],
        name: "Own".into(),
    };
    let Response::Added { ids, .. } = must(&mut c, extract) else { panic!() };
    let own = ids[0];
    let state = scenes_now(&pipe);
    assert_eq!(state.playing.instruments, [(own, 0)]);
    assert_eq!(state.playing.input(own), Some(&split));
    wait_until("it to run on its own bus", || {
        let p = synth_shows(&pipe, own, 0);
        (p[0], p[1]) == (0.5, 0.0)
    });
    play(&mut c, &[0x80, 40, 0]);
    play(&mut c, &[0x90, 41, 100]);
    wait_until("it to play there", || synth_shows(&pipe, own, 0)[2] == 53.0);
    play(&mut c, &[0x80, 41, 0]);
    let back = Command::MoveEffectTo { effect: BusRef::IdFx(own, 0), to: BusRef::Id(bus), position: 0 };
    let Response::EffectAdded { key, .. } = must(&mut c, back) else { panic!() };
    assert_eq!(synth_shows(&pipe, bus, key)[0], 0.5);
    must(&mut c, Command::Undo);
    let state = scenes_now(&pipe);
    let at = state.playing.instruments[0];
    assert_eq!(at, (own, 0));
    assert_eq!(synth_shows(&pipe, own, 0)[0], 0.5, "undone with its settings");
    let place = |s: &confluence_api::State, id| s.slots.iter().find(|s| s.id == id).unwrap().first_output;
    let (own_at, points) = (place(&state, own), state.points);
    child.kill();

    let child = spawn_with_plugins(&pipe, &journal, &clap_dir);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let state = scenes_now(&pipe);
    let own = state.slots.iter().find(|s| s.is_bus() && s.first_output == own_at).unwrap().id;
    assert_eq!(state.playing.instruments, [(own, 0)]);
    assert_eq!(state.playing.input(own), Some(&split));
    assert_eq!((synth_shows(&pipe, own, 0)[0], state.points), (0.5, points));
    // It plays also with nothing connected at all.
    for p in scenes_now(&pipe).points {
        must(&mut c, Command::RemovePoint { input: p.input, output: p.output });
    }
    play(&mut c, &[0x90, 40, 100]);
    wait_until("it to play unconnected", || synth_shows(&pipe, own, 0)[1] == 1.0);
    shutdown(child, &mut c);
}

/// A pad learned as the trigger of an action list is kept.
#[test]
fn a_learned_trigger_recalls_a_scene_and_is_kept() {
    use confluence_api::{Action, ActionList, MidiTriggerOn, Trigger};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-trigger-{}", std::process::id());
    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    must(&mut c, Command::SetPoint { input: 0, output: 1, gain_db: -6.0, mute: false, invert: false });
    must(&mut c, Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
    must(&mut c, Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
    let list = ActionList {
        name: "Pad".into(),
        trigger: Trigger::Marker("none".into()),
        actions: vec![Action::RecallScene { name: "Verse".into() }],
    };
    must(&mut c, Command::PutActionList { list });
    must(&mut c, Command::LearnTrigger { list: Some("Pad".into()) });
    assert_eq!(scenes_now(&pipe).playing.learning.as_deref(), Some("Pad"));
    play(&mut c, &[0x99, 36, 100]);
    assert_eq!(scenes_now(&pipe).playing.learning, None);
    child.kill();

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let state = scenes_now(&pipe);
    let Trigger::Midi(m) = &state.action_lists[0].trigger else { panic!("{:?}", state.action_lists) };
    assert_eq!((m.device.as_deref(), m.channel, m.on), (Some("Keys"), Some(10), MidiTriggerOn::Note(36)));
    assert_eq!(state.points[0].gain_db, 0.0);
    play(&mut c, &[0x99, 36, 100]);
    wait_until("the scene", || scenes_now(&pipe).points[0].gain_db == -6.0);
    shutdown(child, &mut c);
}

/// A device taken away by mistake comes back with its channels and routes.
#[test]
fn clearing_a_device_is_undone_over_the_pipe() {
    use confluence_api::{DeviceKind, PosId, PositionStatus};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("journal.bin");
    let pipe = format!("confluence-clear-undo-{}", std::process::id());
    let port = free_udp_port();
    let mut child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let pos: PosId = "vban-out:2".parse().unwrap();
    let name = format!("127.0.0.1:{port}/Mix:2");
    must(&mut c, Command::FillPosition { pos, kind: DeviceKind::VbanSend, name });
    let device = |s: &confluence_api::State| {
        let at = s.positions.iter().find(|p| p.pos == pos).unwrap().clone();
        let slot = s.slots.iter().find(|s| at.slots.contains(&s.id)).map(|s| (s.first_output, s.outputs, s.online));
        (at.status, at.device, slot)
    };
    let was = device(&scenes_now(&pipe));
    assert_eq!(was.0, PositionStatus::Filled { online: true });
    let first = was.2.unwrap().0;
    must(&mut c, Command::SetPoint { input: 100, output: first, gain_db: -7.0, mute: true, invert: true });
    must(&mut c, Command::SetPoint { input: 101, output: first + 1, gain_db: 1.0, mute: false, invert: false });
    must(&mut c, Command::SaveScene { name: "Verse".into(), morph_ms: 0 });
    let points = scenes_now(&pipe).points;
    for _ in 0..2 {
        must(&mut c, Command::ClearPosition { pos });
        let state = scenes_now(&pipe);
        assert_eq!((device(&state), state.points.len()), ((PositionStatus::Empty, None, None), 0));
        must(&mut c, Command::Undo);
        let state = scenes_now(&pipe);
        assert_eq!((device(&state), &state.points), (was.clone(), &points));
        must(&mut c, Command::Redo);
        assert_eq!(device(&scenes_now(&pipe)).0, PositionStatus::Empty);
        must(&mut c, Command::Undo);
    }
    // The steps before it are still there.
    must(&mut c, Command::Undo); // the scene
    must(&mut c, Command::Undo); // the second route
    assert_eq!(scenes_now(&pipe).points.len(), 1);
    must(&mut c, Command::Redo);
    child.kill();

    let child = spawn(&pipe, &journal);
    let mut c = Client::connect(&pipe, Duration::from_secs(10)).unwrap();
    let state = scenes_now(&pipe);
    assert_eq!((device(&state).2.map(|s| s.0), &state.points), (Some(first), &points));
    shutdown(child, &mut c);
}
