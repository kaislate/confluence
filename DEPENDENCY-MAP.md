# Dependency map

Who depends on whom, and why every outside crate is here. `ARCHITECTURE.md` is the system map and `ONBOARDING.md` is the way in; this document is the third view: the graph and the manifests.

Everything below was read from the repository: the root `Cargo.toml`, every `crates/*/Cargo.toml`, and the source modules named in each section. Where a dependency has a stated reason, the comment is quoted or paraphrased with its file. Nothing here comes from memory.

## The workspace at a glance

`Cargo.toml` is small:

- `[workspace] resolver = "2"`, `members = ["crates/*"]` - every directory under `crates/` is a member, with no exclusions.
- `[workspace.package]`: `edition = "2021"`, `license = "GPL-3.0-or-later"`, `rust-version = "1.95"`.
- `[workspace.dependencies]` holds the versions shared across crates: the CLAP and VST3 SDK crates, `rubato`, `rtrb`, `rustfft`, the serialization crates, the crypto crates, and the test tooling.
- `[workspace.lints]`: clippy denies `unwrap_used`, `expect_used` and `panic` (tests are exempt through `clippy.toml`), and the rust lints declare `cfg(loom)` as a known cfg.
- `[profile.test] opt-level = 1`.

The workspace has **19 members today**, not 17: the glob takes every crate directory, and `git log` shows the two most recent additions, `confluence-builtin` and `confluence-backup`, both landed on 2026-12-12. The graph and tables below cover all 19.

The members, grouped the way the rest of this document uses them:

| Group | Crates |
| --- | --- |
| Foundation | `confluence-core`, `confluence-api`, `confluence-rt`, `confluence-shm` |
| Client surface | `confluence-client` (on top of `confluence-api`) |
| Engine side | `confluence-engine`, `confluence-builtin`, `confluence-script`, `confluence-plugin-host`, `confluence-net` |
| Device providers | `confluence-provider-asio`, `confluence-provider-wasapi`, `confluence-provider-vasio`, `confluence-provider-vaio` |
| Virtual drivers and test plugins | `confluence-vasio`, `confluence-test-plugin` |
| Front ends and data | `confluence-app`, `confluence-cli`, `confluence-backup` |

## Workspace graph

Solid arrow: a normal dependency. `Windows`: only under `cfg(windows)`. Dashed arrow: a dev-dependency, drawn only where it is not already a normal edge.

```mermaid
flowchart TD
  subgraph foundation["Foundation"]
    core["confluence-core"]
    api["confluence-api"]
    rt["confluence-rt"]
    shm["confluence-shm"]
  end
  subgraph clientsurface["Client surface"]
    client["confluence-client"]
  end
  subgraph engineside["Engine side"]
    engine["confluence-engine"]
    builtin["confluence-builtin"]
    script["confluence-script"]
    phost["confluence-plugin-host"]
    net["confluence-net"]
  end
  subgraph providers["Device providers"]
    asio["confluence-provider-asio"]
    wasapi["confluence-provider-wasapi"]
    pvasio["confluence-provider-vasio"]
    vaio["confluence-provider-vaio"]
  end
  subgraph drivers["Virtual drivers and test plugins"]
    vasio["confluence-vasio"]
    tplugin["confluence-test-plugin"]
  end
  subgraph frontends["Front ends and data"]
    app["confluence-app"]
    cli["confluence-cli"]
    backup["confluence-backup"]
  end

  client --> api

  net --> api
  net --> core
  net --> rt

  script --> api

  builtin --> api
  builtin --> core

  phost --> api
  phost --> core

  backup --> api

  cli --> api
  cli --> backup
  cli --> client

  app --> api
  app --> builtin
  app --> client

  engine --> core
  engine --> api
  engine --> builtin
  engine --> rt
  engine --> script
  engine -->|Windows| client
  engine -->|Windows| net
  engine -->|Windows| phost
  engine -->|Windows| shm
  engine -->|Windows| asio
  engine -->|Windows| wasapi
  engine -->|Windows| pvasio
  engine -->|Windows| vaio

  vasio -->|Windows| asio
  vasio -->|Windows| pvasio
  vasio -->|Windows| rt
  vasio -->|Windows| shm

  asio -->|Windows| rt
  wasapi -->|Windows| rt
  pvasio --> core
  pvasio -->|Windows| shm
  vaio --> core

  engine -.-> vasio
  app -.-> pvasio
  app -.-> engine
  app -.-> core
  app -.-> net
  phost -.-> tplugin
  vasio -.-> core
  asio -.-> core
  wasapi -.-> core
  vaio -.-> wasapi
```

`confluence-test-plugin` has no workspace dependency of its own; it is a dev-dependency of `confluence-plugin-host`. `confluence-provider-vasio` also has `confluence-shm` as a dev-dependency on every platform, which is why it appears both as a Windows edge and in the dev-only table.

## Crate by crate

The manifest is the authority for each row; the role comes from the crate's own `//!` doc or its package description.

### confluence-core

| | |
| --- | --- |
| Role | OS-independent DSP core: gain, buffers, lock-free mailbox, matrix routing, clock estimation and asynchronous resampling (`crates/confluence-core/src/lib.rs:1-2`). |
| Workspace | none - it is the bottom of the graph. |
| External | `rubato`, `rtrb`, `rustfft`; `loom` under `cfg(loom)`. |
| Dev-only | `proptest`, `assert_no_alloc`, `criterion` (a `[[bench]] matrix`, `harness = false`). |

### confluence-api

| | |
| --- | --- |
| Role | The typed, versioned Control API and the length-prefixed `postcard` framing used on the named pipe and in the journal (`crates/confluence-api/src/lib.rs:1-2`). Also the state diffing the clients subscribe to. |
| Workspace | none. |
| External | `serde` (derive), `postcard`, `thiserror`. |
| Dev-only | `proptest`. |

### confluence-rt

| | |
| --- | --- |
| Role | Windows real-time plumbing shared by the engine and the device providers: QPC time base, MMCSS "Pro Audio", FTZ/DAZ, COM apartments and opting the process out of power throttling (`crates/confluence-rt/src/lib.rs:1-3`). |
| Workspace | none. |
| Target (`cfg(windows)`) | `windows` - Foundation, System_Com, System_Performance, System_Threading. |
| Note | The crate is `#![cfg(windows)]`; on other targets its lib is empty. |

### confluence-shm

| | |
| --- | --- |
| Role | The shared-memory stream protocol used for cross-process audio: a header plus two interleaved-f32 rings and a wake event, with a generation directory so a client can reconnect after a server restart (`crates/confluence-shm/src/lib.rs:1-16`). |
| Workspace | none. |
| External | `thiserror`. |
| Target (`cfg(windows)`) | `windows` - Foundation, Security, System_Memory, System_Threading. |
| Licence | MIT OR Apache-2.0, like the other client-facing crates. |

### confluence-client

| | |
| --- | --- |
| Role | The client side of the Control API over the named pipe: one-shot commands and state subscriptions, plus the `StateStore` that keeps a live copy and reconnects (`crates/confluence-client/src/lib.rs:1-2`). |
| Workspace | `confluence-api`. |
| External | `thiserror`. |
| Licence | MIT OR Apache-2.0. |

### confluence-engine

| | |
| --- | --- |
| Role | The engine itself: real-time audio side, control side, simulation, journal, and on Windows the internal clock and named-pipe server (`crates/confluence-engine/src/lib.rs:1-2`). Also the `confluence-engine` binary. |
| Workspace | `confluence-core`, `confluence-api`, `confluence-builtin`, `confluence-rt`, `confluence-script`. |
| External | `thiserror`, `serde`, `serde_json`, `clap` (derive), `symphonia` (decoding). |
| Target (`cfg(windows)`) | `confluence-client`, `confluence-net`, `confluence-plugin-host`, `confluence-shm`, `confluence-provider-asio`, `confluence-provider-wasapi`, `confluence-provider-vasio`, `confluence-provider-vaio`, `windows`. |
| Dev-only | `confluence-vasio`, `confluence-provider-vasio`, `tempfile`, `assert_no_alloc`; on Windows, `windows` (Foundation, UI_WindowsAndMessaging). |

### confluence-builtin

| | |
| --- | --- |
| Role | Confluence's first-party built-in effects: registry, parameter model and the DSP that runs on the audio thread through the same `Processor` interface as a hosted plugin (`crates/confluence-builtin/src/lib.rs:1-4`). |
| Workspace | `confluence-api`, `confluence-core`. |
| External | none. |
| Dev-only | `assert_no_alloc`. |

### confluence-script

| | |
| --- | --- |
| Role | Luau scripts, each sandboxed with a memory limit and a time budget, reacting to MIDI and controlling routes; scriptlets are the same sandbox chained on the MIDI path (`crates/confluence-script/src/lib.rs:1-3`). |
| Workspace | `confluence-api`. |
| External | `mlua` (`luau`, `send`). |
| Dev-only | `tempfile`. |

### confluence-plugin-host

| | |
| --- | --- |
| Role | Hosts CLAP and VST3 plugins on insert buses: one plugin thread, real-time processors, parameter links; also the out-of-process describe/check used before the engine loads a plugin itself (`crates/confluence-plugin-host/src/lib.rs:1-9`). |
| Workspace | `confluence-api`, `confluence-core`. |
| External | `clack-host`, `clack-plugin`, `clack-extensions`, `vst3`, `libloading`. |
| Target (`cfg(windows)`) | `windows` - for plugin editor windows and per-thread DPI awareness. |
| Dev-only | `confluence-test-plugin`, `assert_no_alloc`. |

### confluence-net

| | |
| --- | --- |
| Role | Network audio between engines: RTP/UDP PCM streams, DNS-SD discovery, the identity and Noise pairing story, and sealed packets (`crates/confluence-net/src/lib.rs:1`). |
| Workspace | `confluence-api`, `confluence-core`, `confluence-rt`. |
| External | `rtrb`, `chacha20poly1305`, `x25519-dalek`, `sha2`, `hkdf`, `getrandom`, `snow`, `zeroize`, `thiserror`; `serde` and `postcard` are declared but no path in the crate's source references them today. |
| Target (`cfg(windows)`) | `windows` - Foundation, Media, NetworkManagement_Dns, Networking_WinSock. |
| Dev-only | `tempfile`. |

### confluence-provider-asio

| | |
| --- | --- |
| Role | The ASIO host: several ASIO drivers in one process, each on its own STA control thread, with per-slot callback trampolines (`crates/confluence-provider-asio/src/lib.rs:1-2`). |
| Workspace | none normally; on Windows, `confluence-rt`. |
| External | `thiserror`. |
| Target (`cfg(windows)`) | `windows` - Foundation, System_Com, Security, System_Registry, System_Threading, UI_WindowsAndMessaging. |
| Dev-only | `confluence-core`. |
| Note | The ASIO ABI is transcribed in `src/sys.rs` from the Steinberg SDK headers, used under the SDK's GPLv3 option (`crates/confluence-provider-asio/src/sys.rs:1-2`) - the SDK is not a Cargo dependency. |

### confluence-provider-wasapi

| | |
| --- | --- |
| Role | WASAPI shared-mode render/capture endpoints, endpoint loopback and per-application capture; all COM work on dedicated MTA threads (`crates/confluence-provider-wasapi/src/lib.rs:1-3`). |
| Workspace | none normally; on Windows, `confluence-rt`. |
| External | `thiserror`. |
| Target (`cfg(windows)`) | `windows`, `windows-core`. `windows` covers Foundation, Devices_FunctionDiscovery, Media_Audio, Media_KernelStreaming, Media_Multimedia, Security, System_Com, System_Com_StructuredStorage, System_Diagnostics_ToolHelp, System_Threading, System_Variant, UI_Shell_PropertiesSystem. No `windows_core::` path appears in the source today; the code uses `windows::core`. |
| Dev-only | `confluence-core`. |

### confluence-provider-vasio

| | |
| --- | --- |
| Role | The engine side of the VASIO virtual ASIO driver: instance `n` is a strict slot on the engine clock, with no resampling; the round trip adds two blocks (`crates/confluence-provider-vasio/src/lib.rs:1-7`). |
| Workspace | `confluence-core`; on Windows, `confluence-shm`. |
| External | `thiserror`. |
| Target (`cfg(windows)`) | `windows` - Foundation, System_Registry. |
| Dev-only | `confluence-shm`: the slot test uses its `Client` and ring ends (`tests/slot.rs:9,17-18`), which is why this edge is not Windows-only. |

### confluence-provider-vaio

| | |
| --- | --- |
| Role | The engine side of VAIO, the virtual Windows playback and recording endpoints: a strict slot at 48 kHz that drains the driver's playback ring and fills its recording ring (`crates/confluence-provider-vaio/src/lib.rs:1-7`). |
| Workspace | `confluence-core`. |
| External | `thiserror`. |
| Target (`cfg(windows)`) | `windows` - Foundation, Security, Storage_FileSystem, System_IO, System_Memory, System_Threading. |
| Dev-only (Windows) | `confluence-provider-wasapi`: the VM-only test plays a 997 Hz tone to the real VAIO endpoint through WASAPI, reads it back through `VaioSlot`, and records what `VaioSlot` sends (`tests/vm.rs`). |
| Dev-only | `assert_no_alloc` (the audio path allocates nothing, `tests/no_alloc.rs`); on Windows also the `windows` features Devices_DeviceAndDriverInstallation and Media_KernelStreaming, for the hostile clients in `tests/vm_hostile.rs`. |

### confluence-vasio

| | |
| --- | --- |
| Role | `confluence_vasio.dll`: the in-process COM server a DAW loads, with eight ASIO driver classes "Confluence VASIO A"-"H"; it exchanges audio with the engine through `confluence-shm` and keeps the DAW running on silence when the engine is absent (`crates/confluence-vasio/src/lib.rs:1-7`). |
| Workspace | On Windows: `confluence-provider-asio`, `confluence-provider-vasio`, `confluence-rt`, `confluence-shm`. |
| External | none directly. |
| Target (`cfg(windows)`) | `windows` - Foundation, Media, System_LibraryLoader, System_Registry, Storage_FileSystem. |
| Dev-only | `confluence-core`, `confluence-provider-asio`, `confluence-provider-vasio`, `windows` (Media, System_LibraryLoader). |
| Note | `crate-type = ["cdylib", "rlib"]`: the DLL a DAW loads, plus an rlib so tests drive the same code in-process. |

### confluence-test-plugin

| | |
| --- | --- |
| Role | CLAP plugins for Confluence's tests: a gain (with editor, plain and echo variants), one that crashes when created, and one that exits when created (`crates/confluence-test-plugin/src/lib.rs:1-13`). |
| Workspace | none. |
| External | `clack-plugin`, `clack-extensions`. |
| Target (`cfg(windows)`) | `windows` - GDI and window messages for its own editor. |
| Dev-only | `clack-host`, `clack-extensions` with host-side features. |
| Note | `publish = false`, `crate-type = ["cdylib", "rlib"]`. |

### confluence-app

| | |
| --- | --- |
| Role | The desktop GUI drawn from a live `StateStore`, with edits sent through a worker thread (`crates/confluence-app/src/lib.rs:1-2`); the `confluence` binary is its `main.rs`. |
| Workspace | `confluence-api`, `confluence-builtin`, `confluence-client`. |
| External | `eframe`, `serde`, `serde_json`, `toml`, `image` (`png` only). |
| Target (`cfg(windows)`) | `windows` - UI_WindowsAndMessaging, UI_Shell, Graphics_Gdi, System_Diagnostics_ToolHelp, System_Threading, Foundation, Media_Audio, Media_Audio_Endpoints, System_Com, System_Com_StructuredStorage, System_Variant, Storage_FileSystem. |
| Dev-only | `egui_kittest` (`snapshot`, `wgpu`), `tempfile`, `confluence-provider-vasio`, `confluence-engine`, `confluence-core`, `confluence-net`, `windows`. |

### confluence-cli

| | |
| --- | --- |
| Role | The command-line Control API client: devices, routes, status, watch, backup and restore. |
| Workspace | `confluence-api`, `confluence-backup`, `confluence-client`. |
| External | `clap` (derive). |

### confluence-backup

| | |
| --- | --- |
| Role | Backup and restore of a whole setup: `devices.json` plus the engine's `journal.bin` in one versioned JSON bundle, staged and rolled back safely (`crates/confluence-backup/src/lib.rs:1-19`). |
| Workspace | `confluence-api`. |
| External | `serde`, `serde_json`, `thiserror`. |
| Dev-only | `tempfile`. |

## External dependencies by purpose

### Audio engines, DSP and resampling

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `rubato` | `=5.0.0` (exact pin) | `confluence-core` (`src/asrc.rs`) | The asynchronous sample-rate converter behind the drift-corrected bridges. `Asrc` wraps `rubato::Async` behind a crate-local type "so the backend can be replaced" (`crates/confluence-core/src/asrc.rs:1-2`). Three qualities: 4-point polynomial (`Cubic`, ~2 samples delay, for talkback), 64-tap windowed sinc (the default) and 256-tap sinc (critical listening); ratio changes are clamped to `MAX_RELATIVE_RATIO = 1.01` (±1 %, "far beyond real clock drift") (`asrc.rs:9-21`). |
| `rustfft` | `6.4` | `confluence-core` (`src/dsp/fft.rs`) | A preallocated complex FFT. The module comment explains it is "already in the dependency graph through rubato" (`crates/confluence-core/src/dsp/fft.rs:1-2`). The built-in effects use `confluence_core::dsp::Fft` (for example `crates/confluence-builtin/src/prism.rs:23`, `spectral_memory.rs`, `shards.rs`). |
| `rtrb` | `0.3` | `confluence-core` (`src/bridge.rs`), `confluence-net` (`src/host.rs`) | A real-time-safe SPSC ring: the bridge between a device side and the engine side (`crates/confluence-core/src/bridge.rs:12`), and the send queue between the audio callback and the network thread (`SEND_RING_FRAMES = 16_384`, `crates/confluence-net/src/host.rs:16,35`). |
| `symphonia` | `0.5`, `default-features = false` | `confluence-engine` (`src/soundboard.rs`) | Soundboard clip decoding on the control side: MP3, WAV, OGG/Vorbis, M4A/AAC and FLAC through one API; WMA has no decoder and is refused by name (`crates/confluence-engine/Cargo.toml:18-29`, `crates/confluence-engine/src/soundboard.rs:93-99`). |

The ASIO "engine" itself is not a crate: the SDK's ABI is transcribed in `confluence-provider-asio/src/sys.rs`, and the SDK's GPLv3 option is what makes the workspace's GPL licence natural (`README.md:134-136`).

### Windows APIs

`windows` is the only Windows crate used by code (plus `windows-core`, declared in `confluence-provider-wasapi`). Every crate that talks to Windows takes `windows = "0.62"` directly in its own manifest; it is not in `[workspace.dependencies]`.

| Crate | Windows features (manifest) | What the source uses them for |
| --- | --- | --- |
| `confluence-rt` | Foundation, System_Com, System_Performance, System_Threading | QPC time base, COM apartments, MMCSS "Pro Audio", process power throttling (`src/lib.rs`). |
| `confluence-shm` | Foundation, Security, System_Memory, System_Threading | Named file mappings and events in the session `Local\` namespace (`src/win.rs:1-13`). |
| `confluence-provider-asio` | Foundation, System_Com, Security, System_Registry, System_Threading, UI_WindowsAndMessaging | COM class-object loading, `HKLM\SOFTWARE\ASIO` enumeration, an STA thread and a desktop window for driver control (`src/registry.rs`, `src/device.rs`). |
| `confluence-provider-wasapi` | Foundation, Devices_FunctionDiscovery, Media_Audio, Media_KernelStreaming, Media_Multimedia, Security, System_Com, System_Com_StructuredStorage, System_Diagnostics_ToolHelp, System_Threading, System_Variant, UI_Shell_PropertiesSystem | MMDevice enumeration and friendly names, WASAPI streams and mix formats, process capture via ToolHelp, `PROPVARIANT` handling (`src/endpoints.rs`, `src/stream.rs`, `src/process.rs`). |
| `confluence-provider-vasio` | Foundation, System_Registry | Remembering each instance's last served shape in `HKCU\Software\Confluence\VASIO\<n>` (`src/config.rs:1-15`). |
| `confluence-provider-vaio` | Foundation, Security, Storage_FileSystem, System_IO, System_Memory, System_Threading | `VirtualAlloc` for the shared region, `CreateFileW` on the control device, overlapped `DeviceIoControl` for the attach request (`src/region.rs`, `src/attach.rs`). |
| `confluence-vasio` | Foundation, Media, System_LibraryLoader, System_Registry, Storage_FileSystem | COM/ASIO registration in HKLM, module path, `timeGetTime` (`src/register.rs`, `src/stream.rs`). |
| `confluence-engine` | Foundation, Media, Media_Audio, Security, Security_Authorization, Storage_FileSystem, System_Pipes, System_JobObjects, System_Threading, System_IO | Named pipe with an SDDL security descriptor (`src/ipc.rs`), winmm MIDI (`src/midi.rs`), the plugin job object (`src/plugins.rs:186-253`), atomic `devices.json` saves (`src/devices.rs:2324`). |
| `confluence-app` | Foundation, Graphics_Gdi, Media_Audio, Media_Audio_Endpoints, Storage_FileSystem, System_Com, System_Com_StructuredStorage, System_Diagnostics_ToolHelp, System_Threading, System_Variant, UI_Shell, UI_WindowsAndMessaging | App icons (`src/app_icon.rs`), the running-apps picker with audio meters (`src/running_apps.rs`), the error message box (`src/main.rs:55-60`). |
| `confluence-plugin-host` | Foundation, Graphics_Gdi, Security, System_Com, System_LibraryLoader, System_Threading, UI_HiDpi, UI_WindowsAndMessaging | Plugin editor windows and per-monitor DPI awareness (`src/editor.rs`, `src/thread.rs`). |
| `confluence-test-plugin` | Foundation, Graphics_Gdi, System_LibraryLoader, UI_WindowsAndMessaging | Its own CLAP editor window (`src/gui.rs`). |
| `confluence-net` | Foundation, Media, NetworkManagement_Dns, Networking_WinSock | DNS-SD browsing/registration (`src/discovery.rs`), socket buffer options, `WSAPoll` and `timeBeginPeriod(1)` (`src/host.rs:443-483,820-844`). |

### Serialization

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `serde` | `1` with `derive` | `confluence-api`, `confluence-engine`, `confluence-net` (declared), `confluence-app`, `confluence-backup` | Derives `Serialize`/`Deserialize` for API types, `devices.json`, the app's skin/prefs, and backup bundles. |
| `postcard` | `1` with `use-std` | `confluence-api`, `confluence-net` (declared) | The wire and journal encoding: length-prefixed frames on the pipe and in the journal (`crates/confluence-api/src/lib.rs:1831-1871`). It is also why enum order is a compatibility contract - see the notes below. |
| `serde_json` | `1` | `confluence-engine`, `confluence-app`, `confluence-backup` | `devices.json` and the plugin scan output (`src/devices.rs`, `src/main.rs`), app settings, and the human-readable backup bundle. |
| `toml` | `1` | `confluence-app` | `skin.toml` parsing (`src/skin.rs:184`). |

### Scripting

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `mlua` | `0.12`, features `luau`, `send` | `confluence-script` | The Luau VM: sandboxed states, memory limits, interrupt-based time budgets (`crates/confluence-script/src/lib.rs:15,105-118`). |

### Plugin SDKs

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `clack-host` | `0.2` | `confluence-plugin-host`, and dev in `confluence-test-plugin` | Host-side CLAP: loading entries and hosting instances (`crates/confluence-plugin-host/src/lib.rs:36`, `src/host.rs:12`). |
| `clack-plugin` | `0.2` | `confluence-plugin-host`, `confluence-test-plugin` | Plugin-side CLAP: the test plugins implement it (`crates/confluence-test-plugin/src/lib.rs:29-33`). |
| `clack-extensions` | `0.2` | both | Workspace features `audio-ports`, `params`, `state`, `latency`, `log`; the host adds `clack-host` and `gui`, the test plugin adds `clack-plugin` and `gui`. |
| `vst3` | `0.3` | `confluence-plugin-host` | Rust bindings to the Steinberg VST3 SDK's COM interfaces - "the Steinberg SDK's COM interfaces generated for Rust" (`crates/confluence-plugin-host/src/vst3/mod.rs:1-5`). |
| `libloading` | `0.8` | `confluence-plugin-host` | Loading a VST3 module's library and keeping it loaded for the process lifetime (`crates/confluence-plugin-host/src/vst3/module.rs:40,104`). |

### GUI and command line

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `eframe` | `0.36`, feature `persistence` | `confluence-app` | The egui shell; `ConfluenceApp` implements `eframe::App`, and the window is created with `eframe::run_native` (`crates/confluence-app/src/main.rs:18-28`, `src/app.rs:1466-1471`). |
| `image` | `0.25`, `default-features = false`, feature `png` | `confluence-app` | PNG skins and soundboard pad images (`crates/confluence-app/src/skin.rs:192`, `src/soundboard.rs:561`). |
| `clap` | `4` with `derive` | `confluence-engine`, `confluence-cli` | The engine's and CLI's argument parsers (`crates/confluence-engine/src/main.rs:6,53-55`). |

### Crypto

All of these are used by `confluence-net`; most are declared in `[workspace.dependencies]` rather than in its manifest.

| Crate | Version / features | Why (from `crates/confluence-net/src/`) |
| --- | --- | --- |
| `x25519-dalek` | `2`, `static_secrets`, `zeroize` | The engine's long-term identity key (`identity.rs:1-7,38-41`) and the Noise DH keys (`noise.rs:18`). |
| `snow` | `0.10` | The Noise handshakes: `Noise_XX_25519_ChaChaPoly_SHA256` for first contact, `Noise_IK_...` for pinned peers (`noise.rs:1-14,44-47`). |
| `chacha20poly1305` | `0.10` | Sealing stream packets with ChaCha20-Poly1305, key id as associated data, sequence as nonce (`secure.rs:1-22`). |
| `sha2` | `0.10` | Fingerprints and the hash inside Noise/HKDF (`identity.rs:13`, `noise.rs:16`). |
| `hkdf` | `0.12` | Deriving subkeys such as the on-wire key id: `HKDF(key, "key id")`, first 8 bytes (`secure.rs:24-36`). |
| `getrandom` | `0.3` | Generating the identity key when none exists (`identity.rs:49-50`). |
| `zeroize` | `1` | Wiping secret bytes and session keys on drop (`identity.rs:38,88-93`, `noise.rs:19,37-42`). |

### Errors

`thiserror` `2` is the workspace-wide error derive: it is a direct dependency of `confluence-api`, `confluence-client`, `confluence-shm`, `confluence-engine`, `confluence-net`, `confluence-provider-asio`, `confluence-provider-wasapi`, `confluence-provider-vasio`, `confluence-provider-vaio` and `confluence-backup`. The crates that define no error type of their own do not take it.

### Test tooling

| Crate | Version | Where | Why |
| --- | --- | --- | --- |
| `proptest` | `1` | `confluence-api` (dev), `confluence-core` (dev) | Property tests: state diff round-trips (`crates/confluence-api/src/state.rs:672`) and matrix properties (`crates/confluence-core/tests/matrix_properties.rs:19`). |
| `assert_no_alloc` | `1.1` | `confluence-core`, `confluence-builtin`, `confluence-plugin-host`, `confluence-engine` (all dev) | A global allocator that fails the test if the audio-thread entry points allocate; the core test file is compiled only in debug builds because `AllocDisabler` only exists there (`crates/confluence-core/tests/no_alloc.rs:1-3`). |
| `loom` | `0.7` | `confluence-core`, under `cfg(loom)` | Exhaustive interleaving checks of the lock-free mailbox (`crates/confluence-core/tests/loom_mailbox.rs:1-3`). CI runs it with `RUSTFLAGS="--cfg loom"` and a separate target dir (`.github/workflows/ci.yml:21-24`); the workspace rust lints declare `cfg(loom)` so the build does not warn. |
| `criterion` | `0.7` | `confluence-core` (dev) | The router throughput benchmark: cost scales with active points, not matrix size (`crates/confluence-core/benches/matrix.rs:1`). |
| `tempfile` | `3` | `confluence-engine`, `confluence-script`, `confluence-backup`, `confluence-net`, `confluence-app` (all dev) | Scratch directories and files in tests. |
| `egui_kittest` | `0.36`, `snapshot` + `wgpu` | `confluence-app` (dev) | Renders the desk to PNGs in `tests/shots.rs`: "a visual record, run on a workstation with a GPU, not in CI" (`crates/confluence-app/Cargo.toml:40-42`, `tests/shots.rs:1-9`). |

## Target-specific dependencies

Only two targets appear: Windows, and `cfg(loom)` for one test build.

| Crate | Target | Dependencies |
| --- | --- | --- |
| `confluence-rt` | `cfg(windows)` | `windows` (the whole crate is Windows-only) |
| `confluence-shm` | `cfg(windows)` | `windows` |
| `confluence-provider-asio` | `cfg(windows)` | `confluence-rt`, `windows` |
| `confluence-provider-wasapi` | `cfg(windows)` | `confluence-rt`, `windows`, `windows-core` |
| `confluence-provider-vasio` | `cfg(windows)` | `confluence-shm`, `windows` |
| `confluence-provider-vaio` | `cfg(windows)` | `windows`; dev: `confluence-provider-wasapi` |
| `confluence-vasio` | `cfg(windows)` | `confluence-provider-asio`, `confluence-provider-vasio`, `confluence-rt`, `confluence-shm`, `windows` |
| `confluence-engine` | `cfg(windows)` | `confluence-client`, `confluence-net`, `confluence-plugin-host`, `confluence-shm`, `confluence-provider-asio`, `confluence-provider-wasapi`, `confluence-provider-vasio`, `confluence-provider-vaio`, `windows` |
| `confluence-app` | `cfg(windows)` | `windows` |
| `confluence-plugin-host` | `cfg(windows)` | `windows` |
| `confluence-test-plugin` | `cfg(windows)` | `windows` |
| `confluence-net` | `cfg(windows)` | `windows` |
| `confluence-core` | `cfg(loom)` | `loom` |

Windows-only code is gated rather than assumed: `confluence-rt` is `#![cfg(windows)]`, the providers gate their modules, and `confluence-engine`'s binary prints "confluence-engine runs on Windows only" on other targets (`crates/confluence-engine/src/main.rs:20-23`).

## Dev-only dependencies

| Crate | Dev dependencies | Why |
| --- | --- | --- |
| `confluence-core` | `proptest`, `assert_no_alloc`, `criterion` | Matrix properties, no-allocation proof, router benchmark. |
| `confluence-api` | `proptest` | State-diff properties. |
| `confluence-builtin` | `assert_no_alloc` | The effects' audio path must not allocate. |
| `confluence-plugin-host` | `confluence-test-plugin`, `assert_no_alloc` | The test CLAP plugins and the no-allocation check. |
| `confluence-engine` | `confluence-vasio`, `confluence-provider-vasio`, `tempfile`, `assert_no_alloc`, `windows` | End-to-end engine tests (one loads the built VASIO DLL like a DAW), scratch files, allocation checks, and finding the engine's message window and sending it messages (`tests/engine_process.rs:662-681`). |
| `confluence-app` | `egui_kittest`, `tempfile`, `confluence-provider-vasio`, `confluence-engine`, `confluence-core`, `confluence-net`, `windows` | UI tests and GPU snapshots against a real engine and VASIO slot; `tests/ui.rs` also drives a `NetHost` and a core buffer, and the support module isolates VASIO for every engine it starts (`tests/support/mod.rs:91`). |
| `confluence-vasio` | `confluence-core`, `confluence-provider-asio`, `confluence-provider-vasio`, `windows` | Drives the driver through the ASIO interface in-process, without a real DAW (`tests/daw.rs:11-13`). |
| `confluence-provider-asio` | `confluence-core` | The opt-in hardware test uses core's `RateEstimator` (`tests/hardware.rs:14`). |
| `confluence-provider-wasapi` | `confluence-core` | The opt-in hardware test uses core's `RateEstimator` (`tests/hardware.rs:12`). |
| `confluence-provider-vasio` | `confluence-shm` | The slot test uses shm's `Client` and ring ends (`tests/slot.rs:9,17-18`). |
| `confluence-provider-vaio` | `confluence-provider-wasapi` (Windows) | The VM-only tests play to and record from the real VAIO endpoints through WASAPI (`tests/vm.rs`, `tests/vm_hostile.rs`). |
| `confluence-net` | `tempfile` | Identity files in a scratch directory. |
| `confluence-script` | `tempfile` | Scriptlet files. |
| `confluence-backup` | `tempfile` | Setup directories. |

## The licence boundary

Three licences meet in this repo, and each is declared in a different place:

| Part of the tree | Licence | Declared where | Why |
| --- | --- | --- | --- |
| The engine and the workspace default | GPL-3.0-or-later | `Cargo.toml` `[workspace.package] license`, inherited by crates with `license.workspace = true`; `LICENSE` | "the ASIO SDK makes that the natural licence for a binary that hosts it" (`README.md:134-136`); `confluence-provider-asio/src/sys.rs:1-2` records the SDK's GPLv3 option. |
| `confluence-api`, `confluence-client`, `confluence-shm` | MIT OR Apache-2.0 | Each crate's own `Cargo.toml` (`license = "MIT OR Apache-2.0"`); `LICENSE-MIT`, `LICENSE-APACHE` at the root | "so another program can talk to the engine without taking on the engine's licence" (`README.md:138-139`); the manifests repeat the reason in a comment. |
| `drivers/vaio` | MS-PL for Microsoft-derived files, MIT for Confluence's own | `drivers/vaio/README.md:7-9`; `drivers/vaio/LICENSE-MS-PL.txt`; `drivers/vaio/LICENSE-MIT.txt`; per-file headers / `SPDX-License-Identifier: MIT` | It is a separate program from the GPL engine, talking to it only through a control device and shared memory; files derived from Microsoft's `simpleaudiosample` keep Microsoft's header (MS-PL), ours are MIT (`drivers/vaio/README.md:5-9`). |
| Third-party crates | Their own | `Cargo.lock` records exactly what is resolved | Not vendored here, so nothing is restated or reinterpreted. |

"Everything else in the workspace is GPL-3.0-or-later unless its own manifest says otherwise" (`README.md:140`). The VAIO driver is not a Cargo workspace member: it has no `Cargo.toml`, builds with `drivers/vaio/build.ps1`, and is a kernel driver (test-signed only).

## Notes for agents

### Append-only versions

The Control API is a wire contract, and `postcard` encodes enum variants by their index. So:

- `API_VERSION = 28`, `MIN_API_VERSION = 13` (`crates/confluence-api/src/lib.rs:14-22`). A new command, response or change is added at the **end** of its enum; nothing is reordered or removed.
- A version stays in the `MIN_API_VERSION` window only while every command it could send still gets a reply its enum can decode - "commands and responses are append-only" (`crates/confluence-api/src/lib.rs:17-21`).
- `Capability::since` is exhaustive on purpose: a new capability must say when it appeared (`lib.rs:52-70`). `shape()` trims replies for older clients, because one unknown variant fails the whole `postcard` frame (`lib.rs:73-95`).
- Tests enforce the order: `change_variants_are_append_only`, `appended_state_fields_stay_at_the_end`, and the per-command round-trip tests (`crates/confluence-api/src/lib.rs:1994-2181`, `src/state.rs:529-573`). One test message is the instruction: "bump once per batch of appended API" (`lib.rs:1999`).
- The journal has its own format version, separate from the API: `JOURNAL_VERSION = 1` (`crates/confluence-engine/src/journal.rs:17-20`).

Version numbers also guard the non-API layouts: `confluence-shm` has `VERSION: u32 = 2` (`crates/confluence-shm/src/lib.rs:32`), checked when a client opens a mapping (`src/win.rs:359`), and VAIO's ABI has `VERSION: u32 = 2` (`crates/confluence-provider-vaio/src/abi.rs`), with version 1 still understood on both sides. A layout change is a version bump, and old stream generations are kept under separate names on purpose (`crates/confluence-shm/src/lib.rs:12-16`).

### MSRV

- Workspace default: **1.95** (`Cargo.toml` `rust-version = "1.95"`), and `rust-toolchain.toml` pins the toolchain to `1.95.0` with clippy and rustfmt.
- Client surface: **1.94** for `confluence-api`, `confluence-client` and `confluence-shm`. Each manifest says why: "The engine needs 1.95; the client surface builds on 1.94 (what apps embed)" (`crates/confluence-api/Cargo.toml:7-8` and the same comment in the other two).
- Do not raise the client MSRV casually: it is what third-party programs embedding the client crates compile with.

### Versions and pinning

- Shared versions live in `[workspace.dependencies]`; crates take them with `foo.workspace = true`. Some crates still name versions directly (`clap`, `symphonia`, `windows`, `windows-core`, `eframe`, `image`, `toml`, `mlua`, `egui_kittest`, `tempfile`), so a version audit means reading both the root and the per-crate manifests.
- `rubato` is pinned exactly (`=5.0.0`) rather than by caret. Its wrapper in `confluence-core` exists so the backend can be replaced without touching the bridge.
- `Cargo.lock` is committed and resolves every dependency to an exact version and checksum. It contains **no git sources** today: every dependency is a registry crate.
- Phaselight is not a dependency of this workspace. The only mention in the tree is context: publishing to a marketplace "belongs to Phaselight's add-on flow" (`tools/PACKAGING.md:79`). Its own pinned git dependencies, if it has any, are not part of this repository.

### Build conventions

- `resolver = "2"`, `edition = "2021"`, rustfmt at `max_width = 120` with `use_small_heuristics = "Max"`.
- Every crate opts into the workspace lints with `[lints] workspace = true`. Clippy denies `unwrap_used`, `expect_used` and `panic`; `clippy.toml` allows them in tests only.
- `cfg(loom)` is a declared cfg in the workspace rust lints, so loom builds stay warning-free.
- `[profile.test] opt-level = 1` is the only profile tweak in the root manifest.
- The VASIO DLL is part of `cargo build --workspace`; one engine test loads it like a DAW does (`README.md:16`, `.github/workflows/ci.yml:16-17`).
- Most device-facing code is Windows-only. Non-Windows builds compile the portable core, the API, the client, the backup, the script host and the engine's non-Windows modules; the providers and the pipe server are `cfg(windows)`.

## Where to go next

- `ARCHITECTURE.md` - how the engine, control side, providers and drivers fit together.
- `ONBOARDING.md` - building, running and testing it on a fresh machine.
- `README.md` - the user-facing tour: devices, VASIO, VAIO, taps, network audio, hardware tests.
- `INTEROP-WAVE-LINK.md` - running next to another mixer, if that is the question.
