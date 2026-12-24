# Architecture

This is the system map: what Confluence is made of, which process owns what, how a
block of audio gets from a device to a device, and how a client talks to the
engine. It names the pieces and where they live. For the crate graph read
[DEPENDENCY-MAP.md](DEPENDENCY-MAP.md); to build and run it, read
[ONBOARDING.md](ONBOARDING.md).

Every claim here comes from the source; the file paths are the reference.

## The product

Confluence is a free, open-source, low-latency audio matrix router for Windows
(`README.md`). Audio from any input channel can be routed to any output channel
with gain, mute and phase; insert buses run effects (built-in or hosted CLAP and
VST3 plugins) between sends and returns; scenes, MIDI control, Luau scripting,
a soundboard, network audio and read-only taps sit on top.

Its pieces are separate programs, not one:

- **the engine** (`confluence-engine`, the `confluence-engine` crate's binary) -
  owns the audio devices, the matrix, the state and the Control API server;
- **the desktop app** (`confluence`, from `confluence-app`) - the window that
  shows and edits a running engine's state;
- **the CLI** (`confluence-cli`) - the same Control API from a terminal;
- **VASIO** (`confluence_vasio.dll`, from `confluence-vasio`) - a virtual ASIO
  driver that DAWs load to exchange audio with the engine through shared memory;
- **VAIO** - a virtual Windows playback and recording device: a kernel driver in
  `drivers/vaio` plus its engine side in `confluence-provider-vaio`.

## The process model

The engine owns the audio devices and the runtime state; everything else is a
client of it (or, for VASIO, a peer inside the DAW).

```
                          \\.\pipe\confluence-<USERNAME>
  +----------------+               Control API               +------------------+
  |  confluence    |  ====================================>  |  confluence-     |
  |  .exe (GUI)    |   Command / Response, State snapshots  |  engine.exe      |
  |                |   Change events, telemetry, meters     |                  |
  +----------------+                                         |  devices, matrix |
  |  confluence-   |  <====================================  |  buses, plugins  |
  |  cli.exe       |                                         |  journal, pipe   |
  +----------------+                                         +---------+--------+
                                                                     |
                              +------------------+-------------------+------------------+
                              v                  v                   v                  v
                        ASIO / WASAPI     VASIO shared mem     VAIO kernel driver   UDP network audio
                        devices           (DAWs)               (apps play to it)    (other engines)
```

- **The pipe.** The server is `crates/confluence-engine/src/ipc.rs`
  (`PipeServer`, `PipeListener`, `Service`); the client is
  `crates/confluence-client/src/lib.rs` (`Client`, `Subscription`). The default
  name is `confluence-<USERNAME>` (`default_pipe_name`). Its security descriptor
  grants full access to SYSTEM and the current user only, and the pipe rejects
  remote clients (`PIPE_REJECT_REMOTE_CLIENTS`). One thread accepts connections
  and one thread serves each connection.
- **One engine per pipe.** `PipeServer::bind` creates the first instance with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, so a second engine fails before it touches the
  journal. The engine claims the pipe before opening any state
  (`crates/confluence-engine/src/main.rs`, `run`).
- **The app does not stop the audio.** The window connects to the engine over the
  pipe; **Start engine** launches `confluence-engine.exe` from the window's own
  folder, detached (`crates/confluence-app/src/engine_launch.rs`), so closing the
  window leaves the engine running. The launcher also watches the child for its
  whole life: an engine that exits with `RESTART_EXIT_CODE` (75) is started again.
  The engine exits that way when `Command::RestartEngine` asks it to save and
  stop, because a master clock driver cannot be reopened in place while its
  callback drives the engine (`confluence-api/src/lib.rs`).
- **The app and the engine are separate processes on purpose**: a hung or
  restarted engine never takes the window with it, and the window never waits on
  the engine - edits go through a worker thread (`crates/confluence-app/src/commands.rs`).
- **VASIO runs inside the DAW.** `confluence_vasio.dll` is an in-proc COM server
  with eight driver classes (`crates/confluence-vasio/src/lib.rs`); the engine side
  is `confluence-provider-vasio`. They meet through a shared-memory stream
  (`confluence-shm`).
- **VAIO's kernel driver is a separate program** with its own licence
  (`drivers/vaio/README.md`); the engine only reads what apps played to it
  and writes what they record from it, through a shared region.

## The real-time audio path

The audio thread is one call per master block: `AudioEngine::process_block` on the
internal clock, or `AudioEngine::process_master_block` when an ASIO device drives
the engine (`crates/confluence-engine/src/audio.rs`).

### The two clocks

- **The master clock** is either the internal clock or a hardware ASIO device.
  The internal clock (`crates/confluence-engine/src/clock.rs`) is a
  high-resolution waitable timer on an MMCSS "Pro Audio" thread; if it falls more
  than four blocks behind (the machine slept), it re-anchors instead of bursting.
  A hardware master's callback runs `process_master_block`, which feeds the
  device's timestamps to a `RateEstimator` and passes the measured drift
  (`master_ppm`) to every resampler.
- **Soft devices** (WASAPI endpoints, app capture, ASIO non-master, a network
  or VBAN receive, ...) run on their own clocks. Each is connected to the engine by a
  **bridge** (`crates/confluence-core/src/bridge.rs`) that resamples with an
  `Asrc` and trims the ratio from a PI loop on ring fill.
- **Strict devices** (VASIO, VAIO, network send) run on the engine's clock - no
  resampling - through the `StrictSide` trait: exactly one block each way per
  master block.

### One block, in order

`AudioEngine::run` (`crates/confluence-engine/src/audio.rs`) does this for every
block:

1. **Apply mailbox messages** (`apply_messages`): slots, effects, taps,
   delays and soundboard clips are added or removed. Removed objects are sent
   back to the control side, never freed here.
2. **Strict receive**: each `StrictSide` writes its input channels into the
   input buffer (VASIO reads the DAW's latest block, VAIO reads its ring).
3. **Soft input bridges**: each `InputEngineSide::read` resamples the device's
   audio into the input buffer, correcting the ratio.
4. **The soundboard** mixes its clip voices into its own input rows - it is a
   source like a device (`crates/confluence-engine/src/soundboard.rs`).
5. **The matrix and the plan**: `MatrixRouter::begin_block` adopts the newest
   routing snapshot and `PlanRunner::begin_block` the newest plan, then the plan's
   steps run in order. `Step::Mix(range)` zeroes and mixes those output columns;
   `Step::Bus(id)` runs that insert bus's chain (sends in the output buffer,
   returns in the input buffer). Plugin delay compensation (`DelayBank::apply`) happens after
   every bus has run and before the dry mix, so sends are tapped undelayed and
   dry paths wait for the longest chain.
6. **Soft output bridges**: each `OutputEngineSide::write` resamples the output
   channels to the device.
7. **Strict send**: each `StrictSide` hands its output channels on (VASIO wakes
   the DAW, VAIO fills the ring that apps record from).
8. **Meters** (`MeterBank`) and **taps** (`TapSide`), then the block counter and
   the DSP load meter (a one-second smoothing of busy time over block period).

### The channel spaces

Two flat spaces, and everything is a range in one of them:

- **input rows**: device inputs, insert-bus returns, then the soundboard's
  channels. The soundboard's rows sit *after* every device row
  (`sound_first = cfg.max_inputs` in `Engine::new`), so devices keep their
  numbering whatever the soundboard holds.
- **output columns**: the mix sent to devices, and insert-bus sends.

The default engine is 1024 x 1024 channels with a 10 ms fade and a 2 ms bridge
margin (`EngineConfig::new`). The audio side holds at most 64 soft input/output
slots and 64 buses (`MAX_SLOTS`, `MAX_BUSES` in `audio.rs`); a bus has 1 to 64
channels.

### The key abstractions

| Name | What it is | Where |
| --- | --- | --- |
| `Processor` | the real-time half of an effect: `process(BusIo)`, plus `midi` and `stop`; runs once per block on the audio thread | `crates/confluence-core/src/processor.rs` |
| `BusIo` | one bus's send channels (read) and return channels (written), with `split` for read-and-write of one channel | `crates/confluence-core/src/processor.rs` |
| `Chain` / `ChainOp` | the audio-thread effects of one bus, in order, with their bypass crossfades; a `ChainOp` is one change of it | `crates/confluence-engine/src/chain.rs` |
| `PlanarBuffer` | preallocated planar `f32` audio, `channels x capacity`, shared by both sides of the engine | `crates/confluence-core/src/buffer.rs` |
| mailbox (`Sender`/`Receiver`) | bounded SPSC queue that moves owned values between the control and audio threads; never allocates, locks or frees | `crates/confluence-core/src/mailbox.rs` |
| `MatrixRouter` | the audio-thread matrix: mixes input rows into output columns with ramped gains | `crates/confluence-core/src/matrix.rs` |
| `RoutingSnapshot` | immutable CSR routing topology (points per output), swapped through a mailbox and returned for freeing | `crates/confluence-core/src/matrix.rs` |
| `PlanRunner` / `PlanController` | the execution plan's audio half and control half; the plan is compiled on the control side and returned like a snapshot | `crates/confluence-core/src/plan.rs` |
| `Bridge` (`soft_input`, `soft_output`) | a clock-domain bridge: interleaved SPSC ring + timestamp ring + `Asrc` + `RateEstimator` + `FillController` | `crates/confluence-core/src/bridge.rs` |
| `Asrc` | asynchronous sample-rate converter with a continuously adjustable ratio (rubato behind a crate-local type) | `crates/confluence-core/src/asrc.rs` |
| `RateEstimator` | second-order delay-locked loop that filters device timestamps into a rate estimate (default loop bandwidth 0.01 Hz) | `crates/confluence-core/src/clock.rs` |
| `FillController` | PI controller turning ring-fill error into a ppm correction | `crates/confluence-core/src/clock.rs` |
| `DeviceManager` | opens ASIO/WASAPI/VASIO/VAIO/network devices as slots, persists their bindings, restores missing ones offline, runs the ASIO master | `crates/confluence-engine/src/devices.rs` |
| `PositionTable` | the fixed positions' on/off and shape, and the master flag | `crates/confluence-engine/src/positions.rs` |
| `DelayBank` / `Delay` | plugin delay compensation: per-channel ring delays, `pre` for device inputs and `post` for bus returns | `crates/confluence-engine/src/audio.rs` |
| `TapSide` | the audio-thread end of a read-only tap: copies channels into a shared-memory ring, drops when the client is behind | `crates/confluence-engine/src/tap.rs` |
| `StrictSide` | a device on the engine's clock: `receive` before routing, `send` after | `crates/confluence-engine/src/audio.rs` |

### Why the bridge looks like that

A soft device's callback and the engine's block are independent events, so the
only safe meeting point is a ring. The bridge keeps a target fill of one device
block plus one master block plus a 2 ms margin, and adapts it from measured
headroom: if the minimum headroom in a five-second window falls under a
millisecond, the target grows by a quarter device block *before* an underrun; it
shrinks only after three quiet windows (`bridge.rs`).

The rate estimate is deliberately slow. Real devices call back with a millisecond
or two of jitter; at a 0.05 Hz loop bandwidth that swung the estimate by ±16 ppm,
at 0.01 Hz by about ±1 ppm - and real clock drift changes over minutes, so the
slower loop loses nothing (`DEFAULT_RATE_BANDWIDTH_HZ` in `clock.rs`). The
estimator acquires at 2 Hz and halves its bandwidth every two seconds of stream
time until it reaches the configured one.

### Why the plan exists

The matrix alone cannot express insert buses: a bus's returns are inputs that
must be mixed *after* the bus has run, and a bus may feed another bus. So the
control side orders buses topologically - an edge A → B when A's returns feed B's
sends, ties by id so equal inputs give equal plans - compiles that into
`Mix`/`Bus` steps covering every output column exactly once, and refuses a route
that would make a bus feed itself (`EngineError::BusLoop`). If a cycle ever
appeared anyway, `replan` falls back to running buses by id: one stale block,
never a hang (`crates/confluence-engine/src/engine.rs`).

### Real-time rules

The audio thread never allocates, locks or frees. Everything it needs is
preallocated when the engine starts; anything replaced is handed back through the
return mailbox and dropped on the control side (`Returned` in `audio.rs`). A
processor that panics or returns an error is caught (`catch_unwind`), passes
silence and is not called again until replaced. The same applies to MIDI.
`assert_no_alloc` is a dev-dependency of the engine so tests can prove it.

### Effect chains

An insert bus runs its sends through up to eight effects (`MAX_CHAIN`), built-in,
CLAP and VST3 in any mix. Without any it is a plain sum. The control half is
`crates/confluence-engine/src/engine/chains.rs`, the audio half `chain.rs`.

- **Keys.** Every effect has a small key that stays with it wherever it moves;
  parameter edits, scenes and journal records name effects by it
  (`BusRef::IdFx`, `BusRef::AtFx`). The first effect on an empty bus gets 0, and
  a key is not given out again while the chain has effects or a scene holds
  values for it. An effect loaded in another's place keeps the key. A `BusRef`
  without a key means the first effect *in order*; `SceneParam` and
  `Action::SetParam`, which are saved without one, mean the effect with key 0.
- **Bypass** crossfades over 10 ms to the dry signal, delayed by the effect's
  latency, so nothing shifts in time. A bypassed effect keeps running.
- **Moving, adding and removing** fade the bus out over 10 ms, change the chain
  in silence, wait until what was inside the effects has passed (their latency,
  at most 0.5 s), and fade back in. A chain preset is one such fade. Loading,
  replacing or unloading the *only* effect of a bus with the commands from before
  chains switches at once, as it always has.
- **Latency** of a bus is the sum over its chain, bypassed effects included, and
  that is what delay compensation uses. An effect that failed to load counts 0.
- **An effect that crashed or could not be loaded** passes silence, never the
  signal it should have treated, so the bus is silent unless a later effect makes
  sound of its own. Bypassing it lets the rest of the chain play. One that could
  not be loaded keeps its place, state and values for when it can be.

### Macros, modulators and controls

`crates/confluence-engine/src/engine/macros.rs` moves effect parameters by other
means than their own knobs. Everything belongs to a bus by its id, and a link or a
MIDI binding goes when its effect does.

- **Macros** (`MACROS` per bus) set the parameters linked to them, as `SetParam`
  would. A parameter has one macro at most. `SetMacro` moves parameters;
  `EditMacro` and `PutMacro` (the journal's and undo's form) do not. After a scene
  recall a macro shows the value that puts its links where the scene has them.
- **Modulators** (`MAX_MODULATORS` per bus: LFO, envelope follower, step
  sequencer) move parameters around the user's values on the 10 ms control tick.
  `PluginControl::modulate` sends the effect where it should be for now, while
  `params`, the saved state and so the published state, scenes, undo, presets and
  the journal keep the user's value. `Event::Modulated` tells meter subscribers
  where the parameters are.
- **Envelope followers** read the peak of the bus's sends, which the audio thread
  measures into atomics (`SendLevel`).
- **MIDI controls** bound to a parameter, a macro or a bypass (`midi_map.rs`) share
  learn, curves, groups and feedback with those bound to routes; a control has one
  binding of either kind. They are not part of a rig.

### Presets

`crates/confluence-engine/src/presets.rs` keeps effect presets (one type of
effect each) and chain presets (every effect with its settings and bypass) as JSON
files, one each, in `presets/effects` and `presets/chains` next to the journal. A
built-in's preset is its parameter values by id, a plugin's also its state chunk.
File names are made safe and unique from the preset's name, which is in the file.
The factory's presets are compiled in (`presets/factory.rs`) and read-only. The
journal records what a loaded preset came to, not its name, so a preset can be
changed or deleted without changing a saved setup.

## The control plane

### Framing and versioning

Every message is an `Envelope { version, id, body }` written as a little-endian
`u32` length followed by postcard bytes (`confluence-api/src/lib.rs`,
`write_frame`/`read_frame`). The frame limit is 4 MiB (journal
records stay within 1 MiB). `API_VERSION` is 32 and
`MIN_API_VERSION` is 13: the pipe serves any client in that window, replying at
the client's own version, and `shape()` trims a reply to what that version can
decode (capabilities in `Welcome`, `Change` variants in events, chains and macros
in the first snapshot). An `Event` it does not have is not sent (`Event::since`).

The version discipline is append-only. `Command`, `Response` and `Change`
variants are only ever added at the end, because postcard encodes the variant
index and the journal still replays records written by older engines. A nested
enum that an old client decodes as a whole needs an entry in `shape()` - or
`MIN_API_VERSION` must rise above the version that added it. `Capability` and
`Change` each report their `since()` version.

### Commands, responses, state and changes

- `Command` and `Response` are the request/reply vocabulary
  (`confluence-api/src/lib.rs`). `Command::is_mutation` says which ones change
  saved state.
- `State` is everything a subscriber needs to rebuild the engine's state.
- `Change` is one difference between two states, and `diff`/`apply` are its two
  directions (`confluence-api/src/state.rs`) - shared by the engine, which
  publishes diffs, and every client, which applies them.
- `Event` is `Changed { version, changes }`, `Telemetry { status, health }`, or,
  for meter subscribers, `Meters`, `EffectMeters` and `Modulated`.

### Undo

`undo.rs` in the engine takes the desk before and after a command as journal
records, one per thing (a route, a parameter, a name, a bus with its plugin),
and keeps the difference as one step; putting a step back runs those records.
So a ganged fader, a scene recall or a `Command::Batch` is one step whatever it
moved, and a run of moves of one control is one step too. Devices are left out,
and changing them clears the history: older steps name channels that belong to
something else now. The history lasts as long as the engine runs.

### Publishing

`Publisher` (`crates/confluence-engine/src/publish.rs`) holds the last published
state. After every change and every 100 ms, the engine diffs the current state
against it; each non-empty diff becomes one versioned event for every subscriber.
A subscriber has a 256-event queue; when it is full it is dropped - the engine
never waits for a client. Telemetry (status plus per-slot health) goes at 10 Hz,
meter frames at about 60 Hz (16 ms) and only when someone subscribed to meters.
`published_state` builds the snapshot from the engine, the device manager and
the plugin host.

### The journal and replay

The journal (`crates/confluence-engine/src/journal.rs`) is the engine's state as
a file of framed `Envelope<Command>` records. On open it is replayed, oldest
first; a torn final frame (a crash mid-write) is cut back to the last complete
record. A complete record the build cannot decode - a command from a newer
engine - is *skipped and kept*, so rolling back does not lose everything after
it. The journal has its own format version (1), independent of the Control API
version, so an API bump does not strand an older engine's journal.

Exactly one writer: `open` takes an exclusive lock file and keeps it until the
journal drops, which is also what makes a restore refuse while the engine runs.
`compact` rewrites the journal atomically (temp file, fsync, rename) as the
minimal commands for the current state; state that would replay hundreds of
parameter edits is collapsed first (`collapse_params`, `collapse_soundboard`).
The engine compacts at start-up, after layout changes, and whenever the file
passes 4 MiB (`JOURNAL_COMPACT_BYTES` in `main.rs`).

Replay happens before the audio starts, so the audio side's mailbox is drained
once afterwards (`audio.drain_messages`), and a replayed scene recall lands at
once instead of morphing from silence.

### Subscriptions

`Command::Subscribe` turns a connection into an event stream: the reply is one
`Response::Snapshot(State)`, then only `Response::Event` frames. `SubscribeMeters`
adds meter frames. The engine writes the snapshot at the subscriber's version
and then pumps its queue (`stream` in `ipc.rs`). A subscriber that stops reading
can block a write, so it must not keep the engine's state alive: the connection
thread drops its handler before streaming. On the client side,
`confluence-client`'s `Subscription` does the `Hello` first (to learn the
engine's capabilities), then subscribes, and `StateStore` runs the whole loop on
a thread: snapshot, apply versioned events, keep 60 s of per-slot telemetry
history (`HISTORY_LEN` = 600 at 10 Hz), and reconnect with backoff after any
error or version gap.

### Pairing and sealed streams

- **Identity**: an X25519 static key in `identity.key` (`%LOCALAPPDATA%\Confluence`
  by default), written with `create_new` so two engines starting together agree
  on one key (`confluence-net/src/identity.rs`). Its short fingerprint is what
  two people compare out loud.
- **Handshake**: Noise `XX` for first contact (both static keys exchanged and
  hidden), `IK` once a peer is pinned (`confluence-net/src/noise.rs`). The
  handshake authenticates keys but does not decide trust: a person approves the
  fingerprints (`PairingInfo::fingerprint` via the Control API), and only then do
  both ends exchange random seeds. The audio keys are derived from both seeds,
  so they are ephemeral even though the identities are long-lived.
- **Sealed packets**: ChaCha20-Poly1305 in `confluence-net/src/secure.rs`. A
  sealed packet is `key id (8) || sequence (8) || ciphertext || tag`, with the key
  id as associated data: a receiver with several paired peers finds the right key
  in one look instead of trying them all. The nonce is the sequence, so a key
  belongs to one direction of one session; a sliding window of 128 accepts late
  and out-of-order packets at most once.
- **What is paired is saved** in `peers.json` as static keys and addresses
  (`crates/confluence-engine/src/devices.rs`); reconnects need no pairing window.

### Network audio

`confluence-net` carries PCM between engines over RTP/UDP (`host.rs`,
`packet.rs`, `receiver.rs`):

- **Packets** are an RTP header plus a `0xC0F1` extension naming the stream,
  layout and channel range, with interleaved big-endian samples (24-bit or f32).
- **Discovery** (`discovery.rs`) runs only while the engine may reach the network
  (*Reach other computers*), behind a `Discovery` trait (a fake on loopback, for
  tests and for `--no-net-discovery`). Each engine multicasts a small packet to
  `239.255.67.70:6991`, TTL 1, every 5 s on every IPv4 interface: its name (the
  computer's), its port and its key's fingerprint. It never replies to anything.
  Interfaces are scanned every 3 s, and all sockets are opened again after a sleep.
  Peers expire after 20 s. Packets are untrusted: only on-link senders, bounded
  sizes, rates and table, names cleaned. A name or fingerprint heard this way
  proves nothing; pairing does.
- **The host** owns one UDP socket and one thread per engine; it lists streams
  nobody added, routes received packets to each stream's `Receiver`, and
  packetizes send slots.
- **The receiver** reorders packets, reassembles blocks split across packets,
  and conceals losses *on time*: from arrival times against the sender's
  timestamps it knows when each block is due and conceals an overdue block
  without waiting for a later packet. Whole blocks go to the slot's bridge, which
  does the clock recovery like any other soft device.
- The default port is 6990. Listening is bound to `127.0.0.1` by default; the
  engine warns that traffic is unauthenticated and unencrypted when it is opened
  to the network (`main.rs`, `start_net`).

### VBAN streams

`vban.rs` (the packet format) and `vban_host.rs` (sockets and one thread) carry
PCM to and from other programs that speak VBAN, as `vban-in` / `vban-out` devices
in 8 + 8 positions of their own. **VBAN is neither encrypted nor authenticated**:
the app says so wherever such a stream is added or shown.

- **Received** streams name the sender's IPv4 address, the port listened on (6980
  unless given) and the stream. A port is open only while a stream uses it.
  Packets from any other address are dropped before they are parsed. The packet
  counter is turned into a timeline for the same `Receiver` as above, and the
  slot's bridge converts the rate. A sender that changes its rate is followed: the
  device is closed and opened again at the new one.
- **Sent** streams are strict slots at the engine's rate, and soft outputs (a
  bridge, paced by the network thread) at any other.
- While the engine may not reach the network, sockets are bound to loopback and
  streams to other computers stay offline, with a notice.

### Taps

A tap is a read-only copy of engine channels for another program - a
visualizer, a recorder, a streamer - over the shared-memory protocol
(`crates/confluence-engine/src/tap.rs`). The control side opens the stream and
sends its writing end to the audio thread; the audio thread only copies samples
into a preallocated ring and counts a dropped block when the ring is full. A
client sets the stream's `client_active` while it reads; nothing is written
while it is 0. Taps are runtime only: 16 at most, 64 channels each, a ring of 4
engine blocks by default, at most 2 s of audio. They are never journaled.

### What is saved where

| File | Holds | Written by |
| --- | --- | --- |
| `journal.bin` | the engine's state as replayed commands: routes, buses, plugins, scenes, scripts, MIDI, colours, labels, soundboard pads, ... | the engine (single writer, locked) |
| `devices.json` | device bindings by position, virtual shapes, the master flag | `DeviceManager` |
| `peers.json` | paired peers (static key, address) | `DeviceManager` |
| `identity.key` | the engine's X25519 identity | `Identity::load_or_create` |
| `scriptlets/` | the scriptlet library (Luau files) | the user / `ScriptletHost` |
| `presets/` | the user's effect and chain presets (JSON files) | `Presets` |

A backup bundle holds `devices.json` and `journal.bin` in one versioned JSON
file; restoring is refused while an engine holds the journal
(`confluence-backup/src/lib.rs`).

## The crates

`crates/*` holds the workspace's packages (`Cargo.toml`). The engine and
everything around it are GPL-3.0-or-later; `confluence-api`, `confluence-client`
and `confluence-shm` are MIT OR Apache-2.0 so another program can talk to the
engine without taking on its licence (`README.md`).

| Crate | What it is for | Who depends on it |
| --- | --- | --- |
| `confluence-api` | The Control API types: `Command`, `Response`, `State`, `Change`, `Event`, positions, meter encoding, framing, the state diff. Client-facing. | foundation: every crate that speaks the protocol |
| `confluence-core` | OS-independent DSP: buffers, mailbox, matrix, plan, bridge, clock loops, ASRC, gain, meters, processor traits. | the engine, net, plugin host, providers, built-in effects, VASIO |
| `confluence-rt` | Windows real-time plumbing: QPC time base, MMCSS, FTZ/DAZ, COM apartments, power throttling opt-out. | the engine, net, ASIO/WASAPI providers, VASIO |
| `confluence-shm` | The shared-memory stream protocol (header, two rings, wake event, generation directory) and its Windows mapping. Client-facing. | the engine, VASIO provider, VASIO driver |
| `confluence-client` | Client side of the Control API: `Client`, `Subscription`, `StateStore`. Client-facing. | the engine (pipe integration), the app, the CLI |
| `confluence-engine` | The engine: audio thread, control half, device manager, journal, publisher, pipe server, MIDI hub, plugin scanning, soundboard, simulation. Ships `confluence-engine.exe`. | the top of the engine side |
| `confluence-net` | RTP/UDP network audio, VBAN streams, LAN discovery, identity, Noise handshake, sealed packets. | the engine (network devices, pairing) |
| `confluence-plugin-host` | Hosts CLAP and VST3 plugins: one plugin thread, a `Processor` per bus, a `PluginControl` link, load checks in a throwaway process. | the engine |
| `confluence-builtin` | First-party effects: registry, shared parameter model, DSP as `Processor`s. | the engine, the app (effect list) |
| `confluence-script` | Sandboxed Luau scripts and scriptlets: memory and time budgets, MIDI callbacks, route control. | the engine |
| `confluence-provider-asio` | ASIO host: several drivers in one process, one STA control thread each, callback trampolines. | the engine |
| `confluence-provider-wasapi` | WASAPI shared-mode render/capture, endpoint loopback and per-app capture on MTA threads. | the engine |
| `confluence-provider-vasio` | Engine side of VASIO: one strict slot per instance over `confluence-shm`. | the engine, the VASIO driver |
| `confluence-provider-vaio` | Engine side of the VAIO endpoint: reads the kernel driver's playback ring and writes its recording ring, as one strict slot. | the engine |
| `confluence-vasio` | `confluence_vasio.dll`: the virtual ASIO COM server DAWs load; never lets a DAW hang on the engine. | the DAW, the engine's tests |
| `confluence-backup` | Backup and restore of a whole setup as one versioned JSON bundle, with dry-run diff. | the CLI |
| `confluence-app` | The egui desktop app: matrix, devices, flow, pairing, settings, skins, gear widgets. Ships `confluence.exe`. | the user |
| `confluence-cli` | Command-line Control API client. | the user, scripts |
| `confluence-test-plugin` | CLAP test plugins (gain, crash, exit, echo) used by the plugin host and engine tests. | the plugin host and engine tests |

## The desktop app

`confluence` is an eframe/egui window (egui 0.36) with no native title bar - it
draws its own (`crates/confluence-app/src/main.rs`). Each frame is driven by one
`StoreView` from the `StateStore`; edits become `Edit`s sent to the worker
thread, so the window never waits on the engine
(`crates/confluence-app/src/app.rs`, `commands.rs`).

### Screens

`Screen` in `app.rs` switches the central panel:

- **Matrix** - the routing grid (`matrix.rs` geometry and rules, `grid_view.rs`
  drawing): rows are input channels, columns output channels, both grouped into
  slot bands; click to route, drag for gain, right-click for mute/invert/remove.
- **Rack** - each insert bus as a rack of effects (`rack_screen.rs`): the buses
  along the top, a browser of built-in effects and installed plugins on the
  left, the selected bus's units in the middle. A unit is drawn by `faces/`,
  which needs no engine: it is given the effect's name, parameters, levels and
  time, and returns the changes to make. `faces/plan.rs` says which controls a
  built-in has and how they are grouped, `layout.rs` places them, `controls.rs`
  draws and works them, and `everyday.rs` / `experimental.rs` draw the live
  screens from the effects' own maths (`confluence_builtin::curves`). Plugins
  get a general plate (`hosted.rs`).
- **Devices** - the fixed positions as hardware-like cards or as a rack
  (`devices_screen.rs`, `rack_view.rs`), grouped into bays (`bays.rs`):
  Hardware, Windows, Virtual, VAIO, Network, Apps. The picker grows out of an
  empty tray; filled cards show health on an OLED and their levels.
- **Flow** - a diagnostics graph of the signal path (inputs → insert buses →
  outputs) built only from the engine's own `State`, slot health and meter
  frames (`flow.rs`).
- **Stage** - the show, for whoever performs it (`stage.rs`): the setlist's song
  and part, the next one, the time since the part began (measured by the window:
  the engine does not report it) and the output levels. In full screen the rails
  hide.
- **Pairing** - the fingerprints to compare and the peers to pair with
  (`pairing_screen.rs`).
- **Settings** - appearance, meters, names, motion, devices, hotkeys, advanced
  (`settings.rs`), stored in eframe storage.

Around the screens sit the rail (`shell.rs`: wordmark, screen tabs,
engine readout, connection LED), the scene rail, the inspector/rack panel
(`inspector.rs`, `rack_view.rs`), the meter bridge (`bridge.rs`), toasts
(`notify.rs`) and the windows for scenes, plugins, scripts, scriptlets and the
soundboard.

### Skins and the gear system

There are two independent layers, and they do different jobs:

- **The skin folder** (`crates/confluence-app/src/skin.rs`) is what `--skin
  <folder>` loads: a `skin.toml` with colours, slot colours, sizes and image
  slots, plus PNGs for the background, panels, cells and slot bands (`Look`).
  Anything left out, or wrong, falls back to the built-in skin with a warning -
  a broken skin never breaks the window.
- **The gear system** (`crates/confluence-app/src/gear/`) is the hardware look
  itself: `skins.rs` has four finishes - Graphite (the default), Silver, Candy
  (each device moulded in its own colour) and Broadcast - and `paint.rs`,
  `motion.rs`, `desk.rs`, `oled_meter.rs`, `pixel_font.rs` and `knob_maps.rs`
  draw panels, OLED wells, LEDs, meters and knobs, and animate them. The finish
  is chosen in Settings; a folder skin is chosen on the command line.

## Where do I look for X

### Adding a device kind

1. `crates/confluence-api/src/lib.rs`: add the `DeviceKind` variant and its
   `prefix`/`from_prefix`; `positions.rs`: put it in a `PosGroup`'s `kinds` and
   in `for_kind`.
2. If it needs new hardware access, a provider crate (`confluence-provider-*`)
   that opens the device and exposes its real-time side: `InputDeviceSide` /
   `OutputDeviceSide` for a soft-clocked device, `StrictSide` for one on the
   engine clock.
3. `crates/confluence-engine/src/devices.rs`: `Loaded` and `Handle`, `load`,
   and `finish_add`/`attach_add`/`commit_add` (attach creates the engine slot:
   `Engine::add_soft_input`, `add_soft_output` or `add_strict_slot` in
   `engine.rs`).
4. The app: a card and picker entry in `devices_screen.rs`, a bay in `bays.rs`.
   The CLI's `Kind` enum in `confluence-cli/src/main.rs`.
5. Tests: fake providers and `crates/confluence-engine/tests/devices_fake.rs`.

### Adding a Control API command

1. `crates/confluence-api/src/lib.rs`: append a `Command` variant (never
   insert), add it to `is_mutation` if it changes saved state, and append any
   reply to `Response` (or a `Change` variant, plus `since()` and a `shape()`
   entry if old clients cannot decode it).
2. Handle it: `Engine::handle` in `crates/confluence-engine/src/engine.rs` (or
   its submodules: `scenes.rs`, `midi_map.rs`, `actions.rs`, ...), or
   `Control::handle` in `main.rs` for process-level things (devices, pairing,
   plugin loading, subscriptions).
3. Saving: mutations are appended to the journal in `main.rs`; if the journaled
   form differs from the request, add it to `journal_form` there. Effects are
   named by send column and key before a command runs (`app/effects.rs`,
   `by_key`): afterwards the same `BusRef` can mean another effect.
4. Clients: `confluence-app/src/commands.rs` (`Edit` + worker) and the screen
   that sends it; `confluence-cli/src/main.rs` for the CLI.
5. Tests: the postcard round-trip and append-only index test in
   `confluence-api`, the engine behaviour in `confluence-engine`, and bump
   `API_VERSION` once per batch.

### Adding a bus effect

An insert bus (`Command::AddBus`, `Engine::add_bus_with`) runs a chain of
`Processor`s between its sends and returns (`BusEntry` in `audio.rs`).
`Command::InsertEffect` adds one to it. Two ways in:

- **Built-in**: a new module in `crates/confluence-builtin/src/`, registered in
  `EFFECTS` in its `lib.rs`, with its parameters from the shared model in
  `params.rs` and a `Processor` implementation (`process`, `midi`, `stop`). The
  engine loads it by name; it needs no file and no editor. A preset or two for it
  go in the engine's `presets/factory.rs`.
- **Hosted plugin**: nothing in the engine changes - `confluence-plugin-host`
  turns a CLAP or VST3 plugin into a `Processor` plus a `PluginControl`.

Either way the plugin's reported latency feeds the `DelayBank` (PDC), and the
inspector draws its parameters from `LoadedPlugin`.

### Adding a screen

1. `crates/confluence-app/src/app.rs`: add a `Screen` variant and route it in
   the central panel's `match`.
2. A module `crates/confluence-app/src/<name>.rs`, declared in `lib.rs`.
3. If it edits state: an `Edit` variant in `commands.rs` and its send in the
   worker.
4. A way to reach it: the rail or a button in `shell.rs`; view options go in
   `prefs.rs` (eframe storage).
