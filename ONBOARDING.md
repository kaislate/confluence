# Onboarding

How a person (or an agent) gets productive in the Confluence repository: what to install, what to
type, and how the code expects you to work once it builds.

Two companions finish the set:

- **ARCHITECTURE.md** - the system map: what runs where, how a block travels through the engine,
  what each subsystem owns.
- **DEPENDENCY-MAP.md** - the crate graph: which crate may depend on which, and why the split is
  shaped that way.

This file is the practical one. Read it first if you just want the app running; read the other two
before your first non-trivial change.

## What you need on the machine

- **Windows 10 or 11, x64.** The engine is Windows-only (`crates/confluence-engine/src/main.rs:4-23`),
  and the VAIO driver is built and signed for x64 only (`drivers/vaio/build.ps1`,
  `drivers/vaio/sign.ps1`).
- **Rust from rustup, pinned.** `rust-toolchain.toml` asks for `1.95.0` with `clippy` and `rustfmt`;
  the workspace declares `rust-version = "1.95"` (`Cargo.toml:8`). One crate is deliberately more
  forgiving: `confluence-api` builds on 1.94, because it is the surface other apps embed
  (`crates/confluence-api/Cargo.toml:7-8`). `rustup` reads the toolchain file, so a plain
  `rustup show` in the checkout is the whole setup step.
- **The MSVC toolchain and the Windows SDK.** The `windows` crate links against the SDK's import
  libraries, and the packaging scripts need `signtool.exe`: `tools/sign.ps1:19-25` searches
  `%ProgramFiles(x86)%\Windows Kits\10\bin` and fails with "install the Windows SDK signing tools"
  when it is missing. Building the VAIO driver additionally needs Visual Studio Build Tools 2022
  with the Spectre-mitigated libraries and the Driver Kit build component; its WDK comes from NuGet
  (`drivers/vaio/README.md:10`).
- **A real or virtual audio device - optional to start, needed to route.** With no device the engine
  still runs on the internal clock (`crates/confluence-engine/src/main.rs:891-914, 999-1002`), and
  the tests use simulated devices (`crates/confluence-engine/src/sim.rs:1-2`). To pass audio you
  need at least one of: an installed ASIO driver, a Windows playback or capture endpoint, a DAW
  connected through VASIO (no hardware at all), or the VAIO endpoints.
- **PowerShell 7 (`pwsh`)** for the driver, VM and packaging scripts.
- **Hyper-V** for the VAIO test VM (`tools/vaio-vm/New-VaioTestVm.ps1:53-62`). You do not need it
  unless you touch the kernel driver.

## Build, test, run

### The everyday loop

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace
```

`cargo build --workspace` before `cargo test --workspace` is not superstition: one test loads the
*built* `confluence_vasio.dll` from the target directory, the way a DAW loads it, and asserts it
exists with "run `cargo build -p confluence-vasio` first"
(`crates/confluence-vasio/tests/daw.rs:204-214`). `cargo build --workspace` builds it; the README
says so (`README.md:14-17`) and CI does it in that order (`.github/workflows/ci.yml:16-17`).

CI is these same commands plus the long-running checks below (`.github/workflows/ci.yml:13-23`), so
a green local loop is most of a green PR.

### Test layers

Plain `cargo test` covers a lot, and the extra layers exist because some things need a different
setup:

- **Unit tests** sit next to the code in `#[cfg(test)] mod tests`. At this commit 129 of the
  workspace's 213 `.rs` files have a test module and there are 1253 `#[test]` functions.
- **Integration tests** live in `crates/*/tests`: engine-over-the-pipe (`engine_process.rs`),
  subscriptions, devices, positions, migration, VASIO through the whole engine (`vasio_engine.rs`),
  the DAW side of VASIO (`confluence-vasio/tests/daw.rs`), the GUI driven headlessly
  (`confluence-app/tests/ui.rs`), and more.
- **Simulation** instead of hardware: `crates/confluence-engine/src/sim.rs` provides simulated
  devices and a simulated-time driver, so the whole engine runs deterministically
  (`sim_master.rs`, `sim_end_to_end.rs`). The bridge simulation in
  `crates/confluence-core/tests/bridge_sim.rs` runs in release in CI
  (`.github/workflows/ci.yml:20`); it simulates 30 seconds of settling
  (`crates/confluence-core/tests/bridge_sim.rs:15`), which is slow at debug speed.
- **Concurrency**: `crates/confluence-core/tests/loom_mailbox.rs` checks the mailbox's
  interleavings under loom. It only compiles with the cfg, so run it as CI does:
  `$env:RUSTFLAGS="--cfg loom"; $env:CARGO_TARGET_DIR="target/loom"; cargo test -p confluence-core --test loom_mailbox --release`
  (`.github/workflows/ci.yml:21-23`). The separate target directory keeps the loom flags from
  invalidating the normal build cache.
- **Allocation**: the `no_alloc` tests install `assert_no_alloc::AllocDisabler` as the global
  allocator and prove the audio-thread entry points never allocate - core, engine, plugin host and
  every built-in effect (`crates/confluence-engine/tests/no_alloc_engine.rs`,
  `crates/confluence-builtin/tests/no_alloc.rs`). `AllocDisabler` only exists in debug builds, so
  these files are `#![cfg(debug_assertions)]` (`crates/confluence-builtin/tests/no_alloc.rs:1-3`).
- **Property tests**: `crates/confluence-core/tests/matrix_properties.rs` checks the sparse router
  against a dense reference mix with proptest (`:19-29`).
- **Hardware, opt-in**: never in CI or plain `cargo test`; see below.
- **GUI screenshots**: `crates/confluence-app/tests/shots.rs` renders each screen and finish to
  PNG. It needs a GPU and is `#[ignore]`d; run it on a workstation with
  `$env:UPDATE_SNAPSHOTS=1; cargo test -p confluence-app --test shots -- --ignored` (`:1-9`).

The test profile builds at `opt-level = 1` rather than 0 (`Cargo.toml:43-44`): DSP-heavy tests are
slow otherwise, and debug assertions stay on.

Tests isolate themselves from your real setup: the engine tests use a temporary pipe, journal and
devices file, never your MIDI devices, and a private VASIO namespace
(`crates/confluence-engine/tests/engine_process.rs:30-45`). Running them will not disturb a
Confluence you have open - but it will compete for CPU, so stop a live engine before timing-sensitive
runs.

### Hardware tests

Plain `cargo test` and CI never open real devices. These output silence only (`README.md:124-132`):

```powershell
$env:CONFLUENCE_HW_ASIO="GoXLR ASIO Driver"
cargo test -p confluence-provider-asio --test hardware -- --ignored --nocapture --test-threads=1

$env:CONFLUENCE_HW_WASAPI=1
cargo test -p confluence-provider-wasapi --test hardware -- --ignored --nocapture --test-threads=1

$env:CONFLUENCE_HW_MASTER="GoXLR ASIO Driver"
$env:CONFLUENCE_HW_ASIO_SOFT="VB-Matrix VASIO-8"
$env:CONFLUENCE_HW_CAPTURE="Microphone (HD Pro Webcam C920)"
$env:CONFLUENCE_HW_SOAK_SECONDS=120
cargo test --release -p confluence-engine --test hardware_soak -- --ignored --nocapture
```

Each file's header explains its variables (`crates/confluence-provider-asio/tests/hardware.rs:1-8`,
`crates/confluence-provider-wasapi/tests/hardware.rs:1-5`,
`crates/confluence-engine/tests/hardware_soak.rs:1-10`). The ASIO one accepts a `;`-separated list.

### Run it

```powershell
cargo run -p confluence-engine                              # headless engine, internal clock
cargo run -p confluence-cli -- health
cargo run -p confluence-cli -- status
cargo run -p confluence-app --bin confluence                # the window
```

The engine listens on the named pipe `confluence-<USERNAME>`
(`crates/confluence-client/src/lib.rs:20-23`) and keeps its state in
`%LOCALAPPDATA%\Confluence` (`crates/confluence-engine/src/main.rs:60-65, 825-828`). The window
connects to the same pipe; if no engine is running, **Start engine** launches the
`confluence-engine.exe` next to the window's executable, detached, so closing the window never
stops audio (`README.md:32`, `crates/confluence-app/src/engine_launch.rs:1-4, 19-31`).

For real audio use a release build: `cargo run --release -p confluence-engine -- --master "asio:GoXLR ASIO Driver"`
(`README.md:38-40`). Debug DSP is for development, not for a live session.

Working in more than one checkout at once? The pipe and data directory are per user, not per
worktree, so two engines from two worktrees collide by default. Give each its own paths:

```powershell
cargo run -p confluence-engine -- --pipe confluence-me-a --journal scratch-a\journal.bin --devices scratch-a\devices.json
cargo run -p confluence-cli -- --pipe confluence-me-a status
```

All the engine flags are in `crates/confluence-engine/src/main.rs:53-106`; the CLI's `--pipe` is
global (`crates/confluence-cli/src/main.rs:13-17`).

### The VAIO driver and its VM

`drivers/vaio` is a separate program from the engine (MS-PL/MIT, its own README), and it is
**test-signed only**: it belongs in a throwaway VM, never on your own PC (`README.md:117`,
`tools/PACKAGING.md:55-59`). The workflow, from `README.md:117-122`:

```powershell
pwsh drivers/vaio/build.ps1; pwsh drivers/vaio/sign.ps1
pwsh tools/vaio-vm/New-VaioTestVm.ps1        # once: Hyper-V VM, Windows installed unattended
pwsh tools/vaio-vm/Install-VaioInVm.ps1      # driver + Driver Verifier
pwsh tools/vaio-vm/Invoke-VaioVmTests.ps1    # end-to-end tests inside the VM
```

What each step is doing:

- `build.ps1` restores the NuGet WDK and builds `ConfluenceVaio.sys`/`.inf` into `drivers/vaio/out`.
- `sign.ps1` makes (once) a self-signed code-signing certificate, signs the `.sys`, builds the
  catalog with `Inf2Cat`, and signs the `.cat`. It keeps the certificate in your user store.
- `New-VaioTestVm.ps1` creates a Generation 2 VM with Secure Boot off (so test signing can be on),
  installs Windows unattended from an ISO, and leaves a `clean` checkpoint. Its admin credential is
  kept DPAPI-protected under `%LOCALAPPDATA%\Confluence\vaio-vm`
  (`tools/vaio-vm/VaioVm.psm1:1-14`). Everything talks to the guest over PowerShell Direct, so no
  network is needed.
- `Install-VaioInVm.ps1` installs the package as `ROOT\ConfluenceVaio` and turns on Driver
  Verifier (`tools/vaio-vm/Install-VaioInVm.ps1:1-4, 15-42`).
- `Invoke-VaioVmTests.ps1` builds `confluence-provider-vaio`'s `vm` and `vm_hostile` tests on the host with
  `+crt-static` (a clean Windows has no Visual C++ runtime), copies it in, and runs it with
  `CONFLUENCE_VM_VAIO=1 --ignored --test-threads=1`
  (`tools/vaio-vm/Invoke-VaioVmTests.ps1`, `crates/confluence-provider-vaio/tests/vm.rs:1-2`). It
  refuses to start while the VM is busy (updates, scans), which would make the audio late.

The engine side of VAIO only runs at 48 kHz (`crates/confluence-provider-vaio/src/lib.rs:36-58`),
and the position is hidden from normal builds unless a developer sets `CONFLUENCE_VAIO=1`
(`crates/confluence-engine/src/positions.rs:22-29`). Without an engine apps play into
silence and record silence, and never stall (`README.md:113`).

### Packaging

For building a distributable, signing it and installing it, see `tools/PACKAGING.md`: `package.ps1`
stages the binaries and zips them, `sign.ps1` signs with the owner's certificate from
`CONFLUENCE_SIGN_THUMBPRINT`, and `install.ps1`/`uninstall.ps1` do the per-user install. The
certificate is never in the repository.

## The first hour

1. **Read the map (10 min).** `ARCHITECTURE.md` first, then `DEPENDENCY-MAP.md`. Keep them open:
   every path below is easier to place once you know which crate owns which layer.
2. **Build and test (15 min).** `cargo build --workspace`, then `cargo test --workspace`. While it
   runs, skim `README.md`.
3. **Run the engine and talk to it (5 min).**

   ```powershell
   cargo run -p confluence-engine
   # in another terminal
   cargo run -p confluence-cli -- status
   cargo run -p confluence-cli -- health
   cargo run -p confluence-cli -- devices
   cargo run -p confluence-cli -- positions
   ```

   `status` shows the master clock, rate, block, DSP load and xruns; `health` shows each slot's
   clock health; `positions` shows the fixed position table (VASIO A-H, ASIO 1-8, WIN IN/OUT,
   APP, NET IN/OUT, plus VAIO when enabled - `crates/confluence-api/src/positions.rs:9-88`).

4. **Run the app against it (5 min).** `cargo run -p confluence-app --bin confluence`. It should say
   Live. If you started the app alone, press **Start engine**. Click a matrix cell to make a route;
   drag on it (or use the wheel) to change gain, double-click for a plain 0 dB route, right-click for
   mute/invert/remove (`README.md:25-30`). The same route from the CLI:
   `cargo run -p confluence-cli -- set 0 0 --gain -6`, then `points`.
5. **Add a device (10 min).** The easiest without hardware is VASIO, which is on by default as
   position VASIO A with an 8×8 shape (`crates/confluence-engine/src/positions.rs:47-50`):

   ```powershell
   cargo run -p confluence-cli -- add-device vasio 1
   cargo run -p confluence-cli -- slots
   ```

   Or open **Devices...** in the app. With hardware, `devices` lists what the engine can open:
   `add-device asio "MOTU Gen 5"`, `add-device wasapi-out "Speakers (Realtek(R) Audio)"`,
   `add-device app Discord` (`README.md:44-50`). A device becomes one or more slots with channel
   ranges; routes name those global channels.

6. **Watch it change (5 min).** `cargo run -p confluence-cli -- watch` follows every route, slot and
   device change plus a status line each second (`README.md:64-69`). Make a route in the window and
   watch it arrive.

You now have the whole loop: edit, build, test, run, observe. Take a `backup my-setup.json` before
you experiment - the engine's setup in `%LOCALAPPDATA%\Confluence` is persistent
(`README.md:54-62`).

## How the codebase wants you to work

These are not style preferences; they are enforced by lints, tests and review.

### Real-time safety on the audio thread

Audio-thread code must not allocate, lock or block. It is in the trait contracts, not folklore:
`Processor::process` and `Processor::midi` (`crates/confluence-core/src/processor.rs:11-29`), the
ASIO callback (`crates/confluence-provider-asio/src/lib.rs:24-29`), both `StrictSide` calls
(`crates/confluence-engine/src/audio.rs:41-49`), and `MatrixRouter::process`
(`crates/confluence-core/src/matrix.rs:52`) all say so where they are declared.

The shape of the code follows from that. Control-side state reaches the audio thread through
lock-free mailboxes and atomics; objects the audio thread is done with travel back to the control
side to be dropped there (`crates/confluence-core/src/matrix.rs:1-5`,
`crates/confluence-engine/src/audio.rs:1-5`). Meters are atomics written on the audio side and read
by the control side (`crates/confluence-core/src/meter.rs:1-2`). When you add work to the audio
path, preallocate it in the constructor or on the control side, and prove it with a `no_alloc` test.

Threads that touch audio also join MMCSS "Pro Audio", set flush-to-zero/denormals-are-zero, and
enter the right COM apartment - all of that lives in `confluence-rt`
(`crates/confluence-rt/src/lib.rs:1-4, 74-90, 121-138`).

### The Control API is append-only and versioned

`Command` and `Response` variants are never removed or reordered: postcard encodes the variant
index, and the journal still replays records written by older engines
(`crates/confluence-api/src/lib.rs:14-22, 149-150`). New commands go at the end of the enum.

`API_VERSION` is 30 and `MIN_API_VERSION` is 13. The pipe serves any client in that window and
replies at the client's own version; `shape` trims a reply to what an older client can decode
(`crates/confluence-api/src/lib.rs:73-95`). A `Capability` is only sent to a client whose version
introduced it, and `Capability::since` is exhaustive on purpose so a new one must say when it
appeared (`:24-70`). The test at `crates/confluence-api/src/lib.rs:1999-2000` pins both numbers -
"bump once per batch of appended API".

The journal has its own version, `JOURNAL_VERSION = 1`, which changes only when a journaled
command's encoding changes (not with every API bump), so an older engine can still read the journal
after a rollback (`crates/confluence-engine/src/journal.rs:17-20`). A record from a newer engine
that this build cannot decode is skipped and kept on disk, not treated as the end
(`:1-9, 126-150`).

### Comments explain the measurement

When a number was chosen by measuring, the comment says what was measured and what it cost.
`crates/confluence-core/src/clock.rs:6-9` explains the rate estimator's 0.01 Hz bandwidth: at
0.05 Hz device jitter swung the estimate by ±16 ppm (±1 ms), at 0.01 Hz by about ±1 ppm, and real
clock drift moves over minutes so the slower loop loses nothing.
`crates/confluence-builtin/src/prism.rs:70-96` sizes its FFT the same way: 2048 points is about
43 ms and 23 Hz per bin at 48 kHz, and the size scales with the sample rate because a fixed
2048-point cepstrum cannot resolve 60 Hz above 48 kHz.

A comment that restates the code earns nothing here. One that records why a constant is that
constant saves the next person the measurement.

### No `unwrap`, `expect` or `panic` outside tests

The workspace lints deny all three (`Cargo.toml:38-41`); `clippy.toml` allows them in tests only,
and CI runs clippy on every target with `-D warnings` (`.github/workflows/ci.yml:15`). So library
code returns `Result`/`Option` and handles both. Integration test files, which are all test code,
opt out at the top (`crates/confluence-engine/tests/engine_process.rs:3`). Even where a lock can be
poisoned the code recovers the guard instead of unwrapping
(`crates/confluence-engine/src/main.rs:821-823`).

### Tests are part of the feature

Every module with logic has its tests next to it, and the interesting behaviours have integration
tests that run the real binary. A change is expected to arrive with a test that would fail without
it - for a new device, a new command, a new effect or a new screen that usually means the layer
where the risk is, not just the happy path. The test style is broad on purpose: unit, proptest,
loom, allocation, simulation, process-level, GUI, hardware opt-in. Pick the cheapest one that can
actually catch the bug.

### `docs/` is local reference material

`.gitignore:10-14` ignores two folders: `/Docs and Resources/` ("Vendor reference material (not
redistributable / kept local)") and `/docs/` ("Internal design notes (kept local)"). The `spec §`
citations all over the source (e.g. `crates/confluence-rt/src/lib.rs:1-4`,
`crates/confluence-shm/src/lib.rs:1-16`) point into those notes. They are deliberately not in the
repository: a fresh clone will cite sections you cannot open. Ask the owner for them, and never
commit them.

### Formatting

`rustfmt.toml` sets `max_width = 120` and `use_small_heuristics = "Max"`. CI checks formatting
before anything else (`.github/workflows/ci.yml:14`).

## Adding the common things

### A device provider

1. Decide whether the device is a new `DeviceKind` or fits an existing one. Kinds are in
   `crates/confluence-api/src/lib.rs:1110-1167` (with their binding prefixes, e.g. `asio:<name>`);
   positions are in `crates/confluence-api/src/positions.rs:9-88` (`PosGroup::kinds` at `:64-75`,
   `for_kind` at `:76-87`, per-group capacity at `:26-32`).
2. Write the provider as its own `crates/confluence-provider-*` crate. It should hand the engine
   either a soft bridge side (`confluence_core::bridge`) or a strict side
   (`crates/confluence-engine/src/audio.rs:41-49`). Study the existing ones: WASAPI does its COM
   work on dedicated MTA threads (`crates/confluence-provider-wasapi/src/lib.rs:1-17`), ASIO hosts
   several drivers in one process, each on its own STA control thread
   (`crates/confluence-provider-asio/src/lib.rs:1-25`), VASIO and VAIO are shared-memory peers
   (`crates/confluence-provider-vasio/src/lib.rs:1-31`, `crates/confluence-provider-vaio/src/lib.rs:1-6`).
3. Wire it into the engine's `DeviceManager`: the `load()` match
   (`crates/confluence-engine/src/devices.rs:242-280`), the `Handle` enum (`:67-74`), the
   attach/start path around `:900-960`, and `list_devices` (`:769-797`) so it appears in the
   picker. Note what `list_devices` does not do: VASIO and VAIO are positions switched on and off,
   not devices to pick (`crates/confluence-engine/src/devices.rs:795-796`).
4. Label it in the app: `kind_title` (`crates/confluence-app/src/devices.rs:8-16`) and
   `split_name` (`crates/confluence-app/src/devices_screen.rs:146-175`).
5. Test it without hardware using a fake backend, like `confluence-provider-asio/src/fake`
   (the engine's VASIO test does exactly that, `crates/confluence-engine/tests/vasio_engine.rs:14-23`),
   plus an `#[ignore]`d hardware test gated by a `CONFLUENCE_HW_*` variable.

### A Control command

1. Append a variant to `Command` (`crates/confluence-api/src/lib.rs:118-509`), and a `Response`
   variant if it needs a new reply (`:1239-1292`). Never reorder.
2. If the reply nests an enum that an old client decodes as a whole, extend `shape`
   (`:73-95`) or raise `MIN_API_VERSION`.
3. Bump `API_VERSION` (`:15`) and its two pins in the test (`:1999-2000`).
4. Handle it where the state lives: `Engine::handle` (`crates/confluence-engine/src/engine.rs:1939`)
   for engine state, or `Control::handle` in `crates/confluence-engine/src/main.rs:585-808` for
   process-level things (devices, pairing, subscriptions). Device commands deliberately answer
   "handled by the engine process" in `Engine` (`crates/confluence-engine/src/engine.rs:1985-2009`).
5. If it changes saved state, add it to `Command::is_mutation`
   (`crates/confluence-api/src/lib.rs:930-976`). If the journal must store something other than the
   request (slot ids change between runs, scenes are stored as captured), add a `journal_form` arm
   (`crates/confluence-engine/src/main.rs:274-317`).
6. Surface it in the CLI with a `Cmd` variant (`crates/confluence-cli/src/main.rs:21-241`) and its
   mapping in `script_command`.
7. Test it at the layers it touches: the api round-trip, `Engine::handle`, and over the pipe in
   `crates/confluence-engine/tests/engine_process.rs`.

### A built-in effect

1. Add a module under `crates/confluence-builtin/src` and declare it in
   `crates/confluence-builtin/src/lib.rs:6-21`. Follow an existing effect (`prism.rs` is a good
   model): `NAME`/`DISPLAY`/`VENDOR`/`DESCRIPTION`, parameter ids in the order `PARAMS` lists them,
   and an `EffectInfo` with `latency` and `make`.
2. Add it to `EFFECTS` (`:63-79`) - that order is the picker order. `effect()` and `create()` find it
   by name.
3. The parameter rules are enforced by
   `every_effect_is_found_by_its_name_with_ordered_unique_params` (`:102-115`): ids must be
   `0..n` in order, `min <= default <= max`, and names non-empty.
4. The DSP runs on the audio thread through `Processor`: preallocate in `make` and read parameters
   from atomics (`crates/confluence-builtin/src/params.rs:1-4, 93-140`). Add a `no_alloc` test in
   `crates/confluence-builtin/tests/no_alloc.rs`, setting parameters away from their defaults so
   the new paths actually run.
5. Loading is `Command::LoadBuiltin` (`crates/confluence-api/src/lib.rs:501-508`) through
   `crates/confluence-engine/src/engine/builtin.rs:20-24`. It is listed like a plugin with a
   `confluence.` id (`crates/confluence-builtin/src/lib.rs:50-61`) and advertised as
   `Capability::BuiltinEffects`, which is API 28 (`crates/confluence-api/src/lib.rs:48-49, 68`).

### An app screen

1. Add a module under `crates/confluence-app/src` and declare it in
   `crates/confluence-app/src/lib.rs:5-39`.
2. Add the variant to `Screen` (`crates/confluence-app/src/app.rs:209-217`), the match in the
   central panel (`:599-610`), the rail's screen list (`crates/confluence-app/src/shell.rs:237-241`),
   and a Ctrl+number shortcut if it deserves one (`shell::TABS` sets both).
3. Per-screen state is a field on `ConfluenceApp` (`app.rs:252-255`) or a small state struct in the
   screen's own module (as `devices_screen`, `flow` and `pairing_screen` do).
4. The screen reads the live `StoreView` copy and sends edits through a worker thread - the window
   never waits on the engine (`crates/confluence-app/src/lib.rs:1-3`). Commands go through
   `commands.rs`.
5. Test it with `egui_kittest` against a real engine (`crates/confluence-app/tests/ui.rs:1-2`);
   screenshots are the ignored, GPU-only visual record (`tests/shots.rs:1-9`).

## When something goes wrong

### The engine won't start

Read its stderr; it names the reason. The common ones:

- **"another engine is already running on \\.\pipe\..."** - a second engine cannot claim the pipe
  (`crates/confluence-engine/src/ipc.rs:168-175`). This is common when several worktrees are open:
  the default pipe is per user, not per checkout. Stop the other engine
  (`confluence-cli shutdown`) or run both with different `--pipe` values.
- **"journal ... is in use by another engine"** - a journal has exactly one writer, enforced by an
  exclusive lock file (`crates/confluence-engine/src/journal.rs:91-107`). Same cure: stop the
  other engine, or give this one a different `--journal` (and `--devices`).
- **"unknown master '...': use internal or asio:<name>"** - `--master` only takes those two forms
  (`crates/confluence-engine/src/main.rs:909`).
- **The VAIO endpoint is missing** - the driver is test-signed only and not installed outside the
  VM; the position is hidden unless `CONFLUENCE_VAIO=1` is set
  (`crates/confluence-engine/src/positions.rs:22-29`).

Both of the first two cases are covered by the process tests
(`crates/confluence-engine/tests/engine_process.rs:403-439`).

### A device is offline

At startup, a saved device that cannot be opened keeps its channels as an **offline slot**, so
routes to it survive and channel numbers never shift; the engine prints
`<device> is offline: <why>` (`crates/confluence-engine/src/devices.rs:1-4, 1123-1204`,
`README.md:52`). An offline device can be re-added when it comes back
(`crates/confluence-engine/src/devices.rs:1086`). App captures go offline when their process exits
and reopen when a process of that name runs again (`:1531-1532, 1580`).

Check `confluence-cli positions` and `confluence-cli health`; the Devices screen shows the same and
lets you enable/disable a position. `SetEnabled { on: false }` closes a device while keeping its
channels and routes (`crates/confluence-api/src/lib.rs:303-309`).

### The master driver is away

A master that is unplugged or whose driver is not running must not keep the engine from starting.
The engine warns, runs on the internal clock, and keeps the position saved and offline
(`crates/confluence-engine/src/main.rs:891-910`);
`crates/confluence-engine/tests/engine_process.rs:364-377` asserts exactly that
(`status.master == "internal"` while the master is away).

Driver reset/rate-change requests are counted in `SlotHealth::driver_requests`. Soft devices are
closed and reopened automatically; the master clock cannot be reopened in place while its callback
drives the engine, so the engine saves and exits with `RESTART_EXIT_CODE` (75) on
`Command::RestartEngine`, and the GUI's launcher starts it again
(`crates/confluence-api/src/lib.rs:1067-1069, 112-115`,
`crates/confluence-engine/src/main.rs:591-597, 1056-1072`,
`crates/confluence-app/src/engine_launch.rs:1-4`).

### VASIO isn't showing up

- Register the built DLL from an **administrator** terminal with its full path:
  `regsvr32 "<full path>\confluence_vasio.dll"` (and `regsvr32 /u` to remove it) -
  `README.md:93-105`.
- Registration writes `HKLM` keys (`SOFTWARE\Classes\CLSID\...` and `SOFTWARE\ASIO\Confluence VASIO A`...),
  which is why it needs administrator rights and why the DLL must live somewhere only an
  administrator can write (`crates/confluence-vasio/src/register.rs:1-2, 91-97`,
  `tools/PACKAGING.md:50-54`). `install.ps1` deliberately does not register it.
- The engine side serves instance N; VASIO A is on by default at 8×8
  (`crates/confluence-engine/src/positions.rs:47-50`). Add or reshape it with
  `add-device vasio 1:8x2` or the `vasio` CLI command, and check `positions`/`slots`.
- Tests never touch the real streams: they set `CONFLUENCE_VASIO_NAMESPACE`
  (`crates/confluence-provider-vasio/src/lib.rs:29-48`). If a test DAW and a real DAW seem to
  interfere, that is the first thing to check.

### Builds that don't match the source (several worktrees, one target dir)

Cargo's un-hashed final binaries (`target\debug\confluence.exe`, `confluence-engine.exe`,
`confluence_vasio.dll`) are shared names: if several worktrees point at one target directory,
whichever checkout built last owns them, and you can run or load another branch's binary while your
source says something else. The repository already separates target directories where flags
differ, for exactly this reason: the VM tests use `target\vm` for their `+crt-static` build "so the
normal build cache is not invalidated" (`tools/vaio-vm/Invoke-VaioVmTests.ps1:8-17`), and CI uses
`target/loom` for the loom `RUSTFLAGS` (`.github/workflows/ci.yml:21-23`).

If behaviour does not match your source: run `cargo build --workspace` again (the DLL test needs
it), or give each worktree its own `CARGO_TARGET_DIR`, or `cargo clean -p <crate>` for the crate
you suspect. A `cargo test` that suddenly relinks everything is the same symptom.

## Where the docs live

- `README.md` - the front page: what Confluence is, the everyday commands, devices, VASIO, VAIO,
  hardware tests, licensing.
- `ARCHITECTURE.md` - the system map (read it first).
- `DEPENDENCY-MAP.md` - the crate graph.
- `ONBOARDING.md` - this file.
- `tools/PACKAGING.md` - packaging, signing, installing, and what is deliberately left to a person.
- `drivers/vaio/README.md` - the kernel driver's build, licences and where its VM workflow lives.
- `INTEROP-WAVE-LINK.md` - running Confluence next to Elgato Wave Link on one PC.
- Module docs - every `lib.rs` and many modules open with `//!` explaining what they own and why;
  `cargo doc --workspace --open` renders them.
- `docs/` and `Docs and Resources/` - local reference material, intentionally untracked
  (`.gitignore:10-14`). Not in a fresh clone.
