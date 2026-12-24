# Running Wave Link and Confluence together

Elgato Wave Link and Confluence are both audio mixers, but they are built for
different jobs and they overlap less than they appear to. This guide covers
running them on one Windows PC: what each is good at, which program should own
which device, how to wire them together, and where it goes wrong.

It is written against Wave Link 3.5 (Windows) and this repository's Milestone 0
build. Both programs change often; where an exact device name or limit matters,
check Windows Sound settings or `confluence-cli devices` instead of trusting a
name in this document. Elgato's pages are the source for Wave Link's behaviour,
and the Confluence claims are checked against the code in this repository
(see [Sources](#sources)).

## What each program is good at

### Wave Link

Wave Link is a creator-facing mixer that sits between apps and Windows audio.

- **App grouping.** Apps, games, browsers, chat and music are captured as
  channels, and any number of apps can share one channel. Level, mute and
  effects are then per channel, not per app.
- **Up to five mixes.** Each mix has its own inputs, levels, effects and name,
  and can play to any number of physical or virtual output devices. One
  device can only play one mix at a time.
- **VST3 effects on Windows.** Effects can sit on any input channel, and
  Elgato's Marketplace supplies more. Effects add latency.
- **Soundboard.** Wave Link 3.5 has a built-in soundboard with its own channel,
  trim, fades and Stream Deck keys.
- **Stream Deck control.** Volume, mute, effects, mix switching and soundboard
  firing from a Stream Deck, without leaving the app you are in.
- **Wave Cast.** Wave Link 3.5 can send a mix to another PC running the same
  version over the local network. It needs an Elgato Marketplace licence.
- **Smart Switch.** It moves the monitor output to the highest-ranked device
  that is connected, and removes that device from other mixes when it does.

What Wave Link is not: its engine is fixed at **48 kHz, 24-bit, stereo** (mono
inputs are converted to stereo), it has no multichannel path, and its published
specs list **ASIO as not supported**. It also has no public scripting API; the
Stream Deck plugin and its UI are the automation surface. Wave Link 3.5
requires Windows 11.

### Confluence

Confluence is a low-latency audio matrix router for Windows, controlled by an
engine plus a UI or CLI.

- **ASIO aggregation.** It hosts several ASIO drivers in one process, so a
  multi-channel interface, a DJ controller and a virtual ASIO driver can all be
  open at once. Any ASIO device can be the master clock.
- **WASAPI, per-app capture and loopback.** It opens Windows endpoints, captures
  individual apps, and can capture *any* playback endpoint in loopback
  (`wasapi-loop`) - which is how Wave Link's mixes get in.
- **Clocking and drift correction.** Each device runs as a soft slot with a
  drift-corrected bridge to the master clock, using an asynchronous sample-rate
  converter (ASRC) with a continuously adjustable ratio.
- **Multichannel and an arbitrary matrix.** Any input can be routed to any
  output with gain, mute and invert, in as many channels as the devices have.
- **VASIO.** A virtual ASIO driver ("Confluence VASIO 1" to "8") connects DAWs
  to the engine. The DAW runs on the engine's rate and block size and cannot
  change them; VASIO adds two blocks of round-trip latency.
- **VAIO.** A virtual Windows playback device whose audio goes *into* the
  engine, and a recording device whose audio comes *out* of it (see below). It requires the engine at 48 kHz.
- **Network audio.** Engines can stream to each other over RTP/UDP
  (`net-out` / `net-in`), bound to `127.0.0.1` by default.
- **Scenes, scripts and MIDI.** Saved mixes with morphing, Luau scripts, and
  MIDI CC bindings are part of the control API.
- **Plugin hosting.** CLAP and VST3 plugins on insert buses, with delay
  compensation.
- **Taps.** Read-only shared-memory copies of engine channels for a recorder,
  visualizer or streamer, without consuming the mix.

What Confluence is not: it is not a consumer app mixer, it has no Stream Deck
integration or soundboard, VAIO is not signed yet, and network audio is
unauthenticated and unencrypted until pairing is finished.

## How they connect

The useful mental model is that each program **owns** the devices it renders to
or opens as hardware, and the two only meet at deliberate handoff endpoints.
Loopback capture does not take ownership of an endpoint - it listens to what
something else plays there - which is exactly why Wave Link's mixes can be read
by Confluence.

### Wave Link to Confluence: loopback

Every Windows playback endpoint is offered to Confluence as a `wasapi-loop`
device as well as a `wasapi-out` one, so Wave Link's mix outputs can be added as
plain inputs:

    confluence-cli devices
    confluence-cli add-device wasapi-loop "Wave Link Stream"

Use the exact friendly name of the Wave Link mix endpoint. If you run from
source instead of an installed binary, prefix the commands with
`cargo run -p confluence-cli --`.

What actually happens: Confluence opens that render endpoint in shared mode for
loopback capture, at the endpoint's mix format, and bridges it to the engine's
master clock with ASRC. Two consequences matter:

- You capture **what the endpoint plays**, not one app. Everything Wave Link
  sends to that mix arrives together, at the endpoint's channel count (stereo
  for Wave Link mixes).
- Shared-mode loopback is **not bit-perfect**. It is the Windows shared mix
  after the endpoint's format conversion, not the raw stream. For routing and
  recording that is usually fine; for bit-perfect capture it is not.
- An app playing in **exclusive mode** bypasses the shared mix, so loopback does
  not see it - and the endpoint may not open at all while that app holds it.

Start Wave Link before the engine. If the Wave Link endpoint is missing when
the engine starts, Confluence keeps the saved slot offline with its channels
reserved, but check `confluence-cli slots` or `watch` before assuming it came
back.

### Confluence to Wave Link: virtual channel or virtual cable

Wave Link has no ASIO support, so **VASIO cannot feed it** - that path is for
DAWs only. Wave Link does capture Windows input devices and its own virtual
channels, so Confluence's output has to arrive as something Wave Link can add as
an input:

1. **A Wave Link virtual channel (no extra driver).** Wave Link's Virtual
   Channels (as in 2.0) appear to apps as playback endpoints and are picked up
   by Wave Link as input channels. Render Confluence's mix to that endpoint
   (add it as a `wasapi-out` device in Confluence) and add the matching channel
   in Wave Link.
2. **A third-party virtual cable (for example VB-CABLE).** Confluence renders to
   "CABLE Input"; Wave Link adds "CABLE Output" as an input. Use this when you
   do not want to spend a Wave Link virtual channel on the handoff, or when the
   channel names are easier to keep straight.

Either way, make it a one-way handoff. Do not also send that Wave Link channel
back into the mix Confluence is capturing.

### VAIO goes both ways, but is not usable yet

`drivers/vaio` adds a **playback** device, whose audio the engine receives as
inputs, and a **recording** device, which delivers engine outputs (two of each
by default). An app that can pick an output device can hand its audio to
Confluence through the first, and one that can pick a microphone can take a
Confluence mix from the second. Neither has been tried with Wave Link.

It is not usable on a normal PC today. The driver is test-signed only, so
it loads only with test signing enabled; the project says to build and test it
in the throwaway VM from `tools/vaio-vm`, never on your own machine. It is
therefore hidden from a normal install. If signed builds land, it will be the
cleanest handoff: 48 kHz, no resampling, matching Wave Link's
fixed rate.

### What not to try

- **VASIO into Wave Link.** Wave Link is not an ASIO host.
- **Both programs rendering to the same endpoint.** Their outputs sum in
  Windows, and a loopback of that endpoint captures both - usually the start of
  a feedback path.
- **Treating Wave Cast and Confluence network audio as one system.** They are
  different protocols and do not talk to each other.

## Three worked setups

### 1. Streamer

Small stream: USB or XLR mic, a gaming PC, OBS, maybe a Stream Deck, plus a
two-channel interface or a DAW for music segments.

| Device | Owner | Why |
| --- | --- | --- |
| Mic | Wave Link | VST3 voice chain, app grouping, soundboard, Stream Deck |
| Game / chat / browser / music | Wave Link channels | Grouping and per-channel levels |
| Headphones | Wave Link monitor mix | One mix per device; you choose what you hear |
| OBS | Wave Link "Stream" mix | OBS takes the mix directly |
| ASIO interface | Confluence | Wave Link has no ASIO |
| DAW | Confluence via VASIO | Low latency, engine clock |

Cross-connections, one direction each:

- Wave Link "Stream" mix -> Confluence `wasapi-loop` input, for recording,
  metering or a `tap` to a visualizer/recorder.
- Confluence's DAW or interface mix -> a Wave Link virtual channel, so a music
  bed or a hardware synth lands in the stream mix.

If you have no interface or DAW, you do not need Confluence in this setup.
Wave Link alone is the right tool; adding Confluence only to capture the mix is
fine, but it buys you recording and routing, not better streaming.

### 2. DJ

DJ software, a controller or interface with master and cue outputs, and
optionally a stream.

| Device | Owner | Why |
| --- | --- | --- |
| DJ controller / interface | Confluence (ASIO) | Low latency, separate master and cue, multichannel |
| DJ master to the stream | Confluence -> Wave Link virtual channel | Wave Link only needs the finished stereo master |
| Cue / headphones | Confluence / the interface | Never put the cue through Wave Link |
| Mic, chat, alerts, soundboard | Wave Link | Only if you are streaming the set |
| OBS | Wave Link stream mix | Keeps stream audio in one place |

Run the engine on the DJ interface's clock:

    confluence-engine --master "asio:Your DJ Interface"

Wave Link is a soft 48 kHz device on that clock. If the interface runs at
44.1 kHz, Confluence resamples Wave Link's 48 kHz stream; if you can set the
interface to 48 kHz for combined use, do. If you are not streaming, close Wave
Link - the DJ path has no use for it.

### 3. Hybrid: producer and streamer

A multichannel interface, hardware synths, a DAW, a mic, and possibly a second PC.

| Device | Owner | Why |
| --- | --- | --- |
| Multichannel interface | Confluence (ASIO master) | Clock master, many channels |
| Hardware synths / pedals | Confluence | Matrix routing with gain and multichannel |
| DAW | Confluence via VASIO | Engine rate and block, two blocks latency |
| Mic + voice effects | Wave Link | VST3 chain and app grouping |
| Chat / game / browser | Wave Link | Consumer side |
| Headphones | Wave Link monitor mix | What you want to hear while producing |
| Stream mix to OBS | Wave Link | One finished mix |
| Second PC | One of Wave Cast *or* Confluence net-out | Pick one network audio system |

Cross-connections:

- Wave Link mic mix -> Confluence `wasapi-loop`, for recording or processing in
  the DAW.
- Confluence mix -> Wave Link virtual channel, for the stream.
- If a second PC is involved, either use Wave Cast (Wave Link to Wave Link, needs
  a licence and the same version on both), or run another Confluence engine
  there and use `net-out` / `net-in`. Chaining Confluence net audio into Wave
  Link on the second PC is possible but is two systems deep; prefer one.

The hybrid is where both programs earn their place: Confluence handles the
pro-audio, multichannel and clocking side, Wave Link handles the voice,
apps, monitoring and stream side.

## Pitfalls

### Two (or three) virtual audio drivers

Wave Link installs its own audio driver, Confluence's VAIO (if installed) adds
another, and a virtual cable adds a third pair of endpoints. Windows generally
copes, but the failure modes are human: apps remember device IDs, names collide
("Speakers", "CABLE Input", "Wave Link Stream"), and driver updates can
re-enumerate everything. Wave Link's own 3.5 release notes mention that driver
updates can make Windows re-detect audio devices and reset OBS's audio sources -
Elgato added OBS backup/restore for exactly that reason.

Keep a written map of endpoint -> purpose, and do not install VAIO on a daily
PC while it is test-signed.

### Feedback loops

Confluence refuses routes that would loop an insert bus, and Wave Link 3.5's
Wave Cast refuses routing that would create a loop *inside* Wave Link. Neither
program can see the whole graph, so a loop that closes across them is yours to
avoid. The classic one:

    Wave Link "Stream" mix
      -> Confluence wasapi-loop input
      -> Confluence output
      -> Wave Link virtual channel
      -> a channel included in the "Stream" mix
      -> back to Confluence

That is a closed loop: you get echo, then howling, then a limiter somewhere
clipping it. Rules that work:

- Draw the graph on paper; keep one direction per handoff.
- Use a dedicated return channel that is *excluded* from the mix you capture.
- Mute the return while patching.
- Watch the meters: a signal that grows with no new input is a loop.
- Keep speakers out of an open mic (acoustic feedback is a loop too).

### Exclusive-mode endpoints

Confluence opens WASAPI endpoints in **shared** mode (the provider calls
`Initialize` with `AUDCLNT_SHAREMODE_SHARED`). If a game, DJ app or media player
holds the endpoint in exclusive mode, Confluence's open fails with "device in
use", and loopback capture does not include that app's audio anyway. ASIO
devices are exclusive by nature, so never open the same interface through ASIO
in Confluence and through WASAPI in Wave Link.

Decide who owns each endpoint, and turn off "Allow applications to take
exclusive control" in the endpoint's Advanced properties where both programs
need shared access.

### Sample-rate mismatches

Wave Link's engine is fixed at 48 kHz, 24-bit, stereo. Confluence's engine can
run at any rate, and its bridge measures drift and corrects with ASRC (the ratio
can move by up to ±1%), so a 44.1 kHz master with a 48 kHz Wave Link endpoint
does work - at the cost of resampling and a little latency.

What does not work:

- **VASIO** requires the DAW to match the engine's rate and block size.
- **VAIO** requires the engine at 48 kHz.
- Setting a Wave Link endpoint to 96 kHz in Windows Sound settings does not
  make Wave Link run at 96 kHz. Its engine is 48 kHz, so Windows resamples into
  it. Keep Wave Link endpoints at 48 kHz.

Unless an ASIO master forces something else, run Confluence at 48 kHz too:

    confluence-engine --rate 48000 --block 256

### Latency expectations

Do not plan to monitor live instruments through the Wave Link chain. The
numbers add up quickly:

- Confluence's default 256-frame block is about 5.3 ms at 48 kHz.
- A WASAPI shared-mode period is typically around 10 ms.
- Wave Link adds its own buffering, and any VST3 effect adds its own latency.
- Each direction change through a virtual driver adds another period.

A round trip through both programs is on the order of tens of milliseconds,
not a few. Monitor through the ASIO interface or Confluence for live playing;
use Wave Link for voice, apps and the stream, where a few tens of milliseconds
do not matter. Measure with a loopback test if a number matters to you - do not
trust an estimate.

### Default-device fights

Wave Link has "Lock default input device" and "Lock default output device"
settings, and Smart Switch moves the monitor output to the best connected
device - removing it from other mixes, because a device plays only one mix. If
Confluence is capturing a mix whose output just moved, you may be capturing
silence. Pin the device, turn Smart Switch off for captured mixes, and decide
who owns the Windows default: apps that cannot choose an output follow it.

### Duplicate effects and duplicate app capture

Both programs host VST3 plugins (Wave Link per input, Confluence on insert
buses) and both can capture apps (Wave Link app channels, Confluence
`add-device app <name>`). Running both on the same source doubles processing,
latency and sometimes the audio itself. Choose one place for effects and one for
app capture.

### Network audio is two different systems

Wave Cast (Wave Link 3.5, licensed, Elgato's protocol) and Confluence's
`net-out` / `net-in` (RTP/UDP, unauthenticated and unencrypted until pairing
lands) do not interoperate. Use one per link. Confluence's API already has
pairing commands (`StartPairing`, `ApprovePairing`, ...), but the README still
describes network traffic as unauthenticated until pairing is finished, so
treat it as trusted-LAN-only for now.

### Driver updates

Wave Link updates can re-enumerate endpoints. Confluence saves device bindings
by friendly name and tries the saved endpoint ID before the name, but re-check
the wiring after any Wave Link or Windows audio update. Windows updates can also reset
default devices and exclusive-mode permissions.

## What is not possible yet

- **VAIO as an everyday device.** It is test-signed, hidden from normal
  installs, and needs the engine at 48 kHz. Today it is a VM-only experiment.
- **Wave Link as an ASIO client.** VASIO cannot serve it, and Wave Link has no
  low-latency ASIO path of its own.
- **Multichannel or non-48 kHz audio through Wave Link.** Its engine is stereo,
  48 kHz, 24-bit.
- **Scripting Wave Link from Confluence.** Wave Link has no public API;
  Confluence's scenes, scripts and MIDI bindings cannot drive it. Use Stream
  Deck or the Wave Link UI.
- **Cross-program loop detection.** Each program only sees its own graph.
- **Wave Link as Confluence's clock master.** It is a WASAPI soft device, not an
  ASIO driver; use the ASIO interface or the internal clock.
- **Interoperability between Wave Cast and Confluence network audio.**
- **More than one VAIO endpoint.** Milestone 0 has one.
- **Wave Link on Windows 10.** Wave Link 3.5 requires Windows 11.

## What to watch for

- **VAIO signing.** Once signed builds exist, the Wave Link -> Confluence
  handoff becomes a plain 48 kHz playback device instead of a loopback.
- **Pairing for network audio.** When pairing lands, Confluence's network
  streams become the safer way to reach a second PC.
- **Wave Link version changes.** Endpoint names, mix limits and virtual-channel
  behaviour have changed between 2.0, 3.0 and 3.5; re-check after updates.
- **Whether Wave Link ever exposes ASIO.** Its specs say no today; if that
  changes, VASIO becomes a much better bridge.
- **Loopback format negotiation.** Shared-mode loopback goes through Windows'
  format conversion (`AUTOCONVERTPCM`); if you need bit-perfect capture, this is
  not the path.

## Sources

Elgato, fetched December 2026:

- [Wave Link 3.5: Soundboard, Smart Switch, Audio Flow, and Wave Cast](https://www.elgato.com/us/en/explorer/products/wave/whats-new-in-wave-link-3-5/)
- [Wave Link 3.0 - Software Overview](https://www.elgato.com/us/en/explorer/products/wave/wave-link-3-0-software-overview/)
- [Wave Link product page](https://www.elgato.com/us/en/s/wave-link-app)

This repository:

- `README.md` - devices, VASIO, VAIO, network audio, taps.
- `crates/confluence-api/src/lib.rs` - `DeviceKind::WasapiLoopback`, capabilities.
- `crates/confluence-provider-wasapi/src/stream.rs` - shared-mode loopback capture.
- `crates/confluence-core/src/asrc.rs` and `clock.rs` - resampling and drift estimation.
- `drivers/vaio/README.md` - VAIO's licence, signing and VM testing.
