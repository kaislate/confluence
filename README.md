# Confluence

Free, open-source, low-latency audio matrix router for Windows. No nag screens, no timers, no lockouts — ever.

Status: Milestone 0 in progress. Done so far:

- the engine core and clock-drift correction;
- the headless engine;
- ASIO (several drivers in one process), WASAPI and per-application capture;
- VASIO, a virtual ASIO driver that connects DAWs to the engine;
- VAIO, a virtual Windows playback and recording device connected to the engine (test-signed for now);
- a desktop window (matrix, effect rack, devices, signal flow, stage, pairing, settings), with five finishes, from bright to subdued (Slate);
- insert buses that run chains of up to eight CLAP and VST3 plugins and built-in effects, with bypass, presets and delay compensation;
- scenes, MIDI control, Luau scripts, a soundboard, and encrypted network audio between paired engines.

## Build and test

    cargo build --workspace   # also builds the VASIO DLL that one test loads
    cargo test --workspace
    cargo run -p confluence-engine
    cargo run -p confluence-cli -- health

## The window

    cargo run -p confluence-app --bin confluence

`confluence.exe` shows the matrix of a running engine:
- click a cell to select it; Space or a double-click routes or unroutes it;
- drag up or down (or use the wheel) on a route to change its gain, holding Shift for fine steps;
- right-click a cell for mute, invert and remove;
- a routed cell fills with the level passing through it, and light runs along the fibres from its input's port to its output's; pointing at a route shows its whole path, signal or not;
- cells open as large as the window lets them; Ctrl and the wheel zooms;
- drag from an empty cell (or hold Ctrl and drag from any), or hold Shift and click or use the arrows, to select a zone. Ctrl+C, Ctrl+X and Ctrl+V copy, cut and paste its routes, Space patches it one to one, and its menu has more patterns; each is one step to undo;
- Ctrl+K finds anything by name and makes routes: type `mic to stream`, `mic to stream -6`, `mute mic to stream` or `remove mic to stream`;
- Ctrl+Z takes back the last change (routes, effects, buses, names, scenes, a recall) and Ctrl+Y makes it again; a device taken out comes back with its routes;
- the pads along the bottom are scenes: a click glides the whole mix there, making and removing routes as needed (a scene's menu can limit it to levels), and **Safe from scenes** in a channel's menu keeps that channel out of every recall;
- **Chains: Ends only** shows buses patched in series as one band, from the first one's sends to the last one's returns, and **Leave out hidden** drops the devices you hid on Flow;
- a scene's menu can **learn a MIDI button** (a pad, a pedal, a key or a program change) that recalls it;
- **Health** beside Undo counts what is wrong, on every screen; a click shows it;
- with a cell selected: arrows move, `+`/`-` change gain by 1 dB (hold Alt for 0.1 dB), `M` mutes, `I` inverts, Delete removes.

Click a slot's header to see its clock health. The inspector's sections fold with a click on their titles and stay as you leave them (the MIDI monitor starts folded). The **Rack** screen holds the effects of each insert bus: add a bus, drag an effect into it from the gallery on the left, and turn its knobs (hold Shift for fine steps, double-click for the default, click a value to type one). The **Devices** screen shows each device as a unit with its state and meters; the "+" bays under a section are its free positions, and a click on one picks a device for it. The bin on a card (or Delete, or dragging the card to the bin that appears) takes the device out, and Ctrl+Z brings it back. **Tools** opens the soundboard, actions and scripts. Ctrl and a number switch screens, in the order of their tabs, and F11 fills the screen. **Settings > Lighting** switches from lit surfaces (Full) to plain ones (Simple), for a slow or shared graphics card. **Settings > Engine** sets the internal clock's sample rate and buffer; they apply when the engine restarts. Opening the window starts the engine next to its executable if none is running (**Settings > Engine > Start the engine with Confluence**; with that off, **Start engine** does it). Closing the window never stops the audio.

**Flow** shows every device and insert bus as a module on a bench, joined by cables; light moves along a cable only while signal passes.
- Drag from jack to jack, in either direction, or drop the cable on a module. The big jack is the stereo pair. Hold Shift to connect the pair from a mono jack, and do it again to disconnect it; hold Alt to keep the cable for more jacks.
- Pull a plug out to move that end, or drop it on the bench to delete the cable. Drop a new cable on the bench to add what it should go to.
- Point at a cable for its level, gain, mute, invert and delete, and for **+ Effect**, which puts an effect in between. Enter does the same for the selected cable, an effect can be dragged out of the list onto a cable or between two others, and a bus dropped on a cable with Shift goes in between. Deleting a bus closes its path. Each is one step to undo.
- `A`, Tab or a double-click on the bench adds an effect, an instrument, a bus or a device by name; `P` keeps the list open beside the bench. Everything in it can be dragged out. Delete removes a bus and hides a device, `M` mutes, `I` inverts, `B` bypasses, Ctrl+D duplicates a bus, Ctrl+A selects everything; the up and down arrows change a selected cable's gain by 1 dB (with Shift 0.1 dB), and walk between the modules otherwise; Enter opens one.
- A hidden device goes on working, and short stubs show where its cables go; a click on one, or **Hidden**, brings it back. **Remove the device** in its menu takes it out altogether.
- Drag an effect out of its chain onto the bench for a bus of its own, onto a cable to put it in between, or onto another bus; with Ctrl a copy goes.
- A bus with an instrument has a strip that says what plays it: a click chooses the keyboard and its keys, and has a few keys to try it with.
- Ctrl and the wheel, `+` and `-` zoom, the wheel, the middle button or Space with a drag move the view, `F` fits everything and Shift+F the selection, `L` tidies up. Where you put the modules is remembered.
- `H` opens the list of problems and the outputs ranked by health. `?` or F1 shows every key.

**Stage** plays a setlist (made in **Tools > Actions**), large enough to read from two metres away: the song and part, the time since the part began, the output levels and what comes next. Space, Right or Page Down goes to the next part, Left or Page Up goes back, 1 to 9 jump to a part of the song, and so does a click. In full screen (F11) nothing else is shown; Esc leaves it.

The engine keeps the sound running after the window closes. **Settings > Engine > Stop engine** (two presses) or **Stop the audio and quit** in the tray menu stops it, with everything saved for the next start.

A tray icon shows the window, recalls scenes and quits. **Settings > Tray and hotkeys** can make closing the window hide it there instead (off by default), and binds global hotkeys, which work in every program: show or hide the window, recall a scene, next or previous setlist part, silence hanging notes, play a soundboard pad, mute the selected route. It says so when another program already has the keys.

`--skin <folder>` loads a skin: a `skin.toml` (colours, slot colours, sizes) plus PNG images for the background, panels, cells and slot bands. Anything a skin leaves out uses the built-in look, and problems show as warnings rather than errors.

## Devices

Run the engine on an ASIO device's clock, or on the internal clock (the default):

    cargo run --release -p confluence-engine -- --master "asio:GoXLR ASIO Driver"

Add devices as soft slots. Each one gets its own channels and a drift-corrected bridge to the master. Devices are saved in `%LOCALAPPDATA%\Confluence\devices.json` and come back, on the same channels, at the next start.

    cargo run -p confluence-cli -- devices
    cargo run -p confluence-cli -- add-device asio "VB-Matrix VASIO-8"
    cargo run -p confluence-cli -- add-device wasapi-out "Speakers (Realtek(R) Audio)"
    cargo run -p confluence-cli -- add-device wasapi-in "Microphone (HD Pro Webcam C920)"
    cargo run -p confluence-cli -- add-device app Discord
    cargo run -p confluence-cli -- slots
    cargo run -p confluence-cli -- remove-slot 3

A saved device that is missing at startup keeps its channels as an OFFLINE slot, so routes to it survive.

### Backup and restore

The whole setup - devices, routes, buses, plugins, scenes, scripts, MIDI bindings - is two files in `%LOCALAPPDATA%\Confluence`, and your effect and chain presets a folder next to them. A backup puts it all in one versioned JSON bundle:

    cargo run -p confluence-cli -- backup my-setup.json
    cargo run -p confluence-cli -- restore my-setup.json --dry-run   # the diff, nothing written
    cargo run -p confluence-cli -- restore my-setup.json             # stop the engine first

A restore refuses while the engine runs, keeps the replaced files as `.previous`, and never leaves a half-written setup (everything is staged first, and a failure rolls back). `--data-dir` points either command at another data directory. The pairing identity and paired peers are not in the bundle: they belong to the machine.

### Watching the engine

    cargo run -p confluence-cli -- watch     # every change to routes, slots and devices, plus a status line each second
    cargo run -p confluence-cli -- status    # master clock, rate, block, DSP load, xruns

Front ends subscribe to the engine: they get a snapshot, then versioned change events and 10 Hz telemetry. `confluence-client`'s `StateStore` keeps a live local copy and reconnects by itself.

### Effect chains and presets

An insert bus runs up to eight effects in order, built-in ones and plugins in any mix. Each has a key that stays with it when it moves:

    cargo run -p confluence-cli -- add-bus Voice 2                    # prints the bus's slot id, here 4
    cargo run -p confluence-cli -- insert-effect 4 equalizer
    cargo run -p confluence-cli -- insert-plugin 4 "C:\path\Verb.clap" com.example.verb --at 1
    cargo run -p confluence-cli -- chain 4                            # the effects in order, with their keys
    cargo run -p confluence-cli -- move-effect 4 1 2                  # the effect with key 1 to second place
    cargo run -p confluence-cli -- bypass 4 1                         # and back with --off
    cargo run -p confluence-cli -- set-param 4 0 80 --fx 0            # without --fx: the first effect
    cargo run -p confluence-cli -- copy-effect 4 0 5                  # with its settings, to bus 5

Presets are for one type of effect or for a whole chain. Some come with Confluence; yours are JSON files in `%LOCALAPPDATA%\Confluence\presets` (a backup does not include them):

    cargo run -p confluence-cli -- presets equalizer
    cargo run -p confluence-cli -- load-preset 4 "Voice Clarity" --fx 0
    cargo run -p confluence-cli -- save-preset 4 "My voice" --fx 0
    cargo run -p confluence-cli -- chain-presets
    cargo run -p confluence-cli -- load-chain 4 "Voice Broadcast"
    cargo run -p confluence-cli -- save-chain 4 "My chain"

Bypassing, moving, adding and removing effects does not click, and a bypassed effect keeps its delay so the sound never shifts in time. An effect that crashes or cannot be loaded silences its bus until it is bypassed, removed or loaded again.

### The rack's gallery and keys

The shelf beside the rack shows one kind of effect at a time as cards with pictures; the signs down its side choose which: favourites, what you used last, seven kinds of built-in effects, and your plugins by maker. The wheel moves it a row at a time, a double-click adds an effect, and a drag puts it between two others. Click the star on a card to keep it among the favourites.

**Tab** opens the whole gallery over the window, and **/** opens it with the cursor in the search, which finds names, makers, kinds and words such as "warm" or "wide". Arrows move, Enter adds, Shift+Enter adds and leaves it open, 1 to 9 add one of the first nine, F makes a favourite and Esc closes it. The light between two units opens it for that place, and **Replace** (on a unit's picture or in its menu) puts another effect in a unit's place.

On the rack itself, Up and Down select a unit; then B or 0 bypasses it, Alt+Up and Alt+Down move it, Enter folds it to a strip, R replaces it, Delete removes it, Ctrl+D duplicates it, and Ctrl+C and Ctrl+V copy it, also to another bus. Ctrl+Left and Ctrl+Right change the bus, Shift+F folds the whole chain, and **?** lists the keys.

### The plugin library

**Plugin library...** (in Settings, in the command palette and in the rack's gallery) shows every CLAP and VST3 file in your plugin folders as a wall of tiles, by maker, kind, use or folder. Confluence reads their names, makers and sizes without running any of their code, and scans and offers only the ones you keep. Until you choose something, everything is kept.

- **Paint the choice.** Drag with the left button to light tiles (kept), with the right button or Alt to put them out (resting). Click a nameplate for all of a maker. The wheel moves the wall, Ctrl+wheel zooms, F shows all of it.
- **Search and decide.** `/` or Ctrl+F searches names, makers and kinds, and `-word` leaves out: `reverb -mono`. Enter keeps everything found, Shift+Enter rests it. Ctrl+Z and Ctrl+Y go back and forth.
- **Keys.** Arrows move, Space flips a tile, M its maker, S stars it, 1 to 4 change the grouping, Ctrl+A keeps all that is found, D opens the deck.
- **The deck** shows undecided plugins one card at a time: Right or K keeps, Left or R rests, Up skips, Down or M decides for the whole maker.
- **Learn from my projects** (in Options) counts which plugins your own music uses and offers to keep just those. It only reads the project files, on this PC, and remembers the counts and the folders.
- **Shelves** are named selections, such as "Vocals".
- **Photos.** A plugin is shown by its own face, in the library and in the rack. Confluence photographs its window when you open it. **Take photos...** (in Options and at the foot of the wall) does the rest: it opens each kept plugin briefly, out of sight, in a process of its own, and gives up after 20 seconds. It never starts by itself, because a plugin may ask for its licence. P takes a photo of one plugin. Until there is a photo, a plugin shows a picture of its kind with its letters, or the picture its VST3 bundle brings.

A resting plugin is never opened by the library, but one that a chain uses keeps loading; the library says where it is in use. Plugins installed later wait under **New**, unscanned, until you decide; Options can keep them on its own instead. Scans are remembered, so a start scans only files that changed. The choices are in `library.json`, next to the setup (a backup does not include them). The photos are in the folder `plugin-photos` beside it, which you may delete.

    cargo run -p confluence-cli -- library                            # every file, and what you chose
    cargo run -p confluence-cli -- rest-plugin "C:\path\Verb.vst3"
    cargo run -p confluence-cli -- keep-plugin "C:\path\Verb.vst3"
    cargo run -p confluence-cli -- rescan-plugins                     # look for new ones; with a path: scan it again
    cargo run -p confluence-cli -- learn-projects "D:\Songs"
    cargo run -p confluence-cli -- take-photos                        # of kept plugins without one; with paths: of those
    cargo run -p confluence-cli -- stop-photos

### Instruments

A CLAP or VST3 instrument goes on a bus like any effect. It plays on top of what comes into the bus, so a bus that holds nothing else only needs a route out. Every MIDI keyboard plays it until its bus is told otherwise: one device, one channel, a range of keys and a transpose, so two buses can split a keyboard.

    cargo run -p confluence-cli -- note-input 4 --device "My keys" --low 60 --transpose -12
    cargo run -p confluence-cli -- extract-effect 4 1 Lead               # an effect to a bus of its own
    cargo run -p confluence-cli -- move-effect-to 4 0 5                  # from bus 4 into the chain of bus 5
    cargo run -p confluence-cli -- learn-trigger "Verse"                 # the next pad or pedal starts this action list
    cargo run -p confluence-cli -- panic                                 # lets go of every note

### Macros, modulators and MIDI

Every insert bus has eight macros and up to four modulators, on the plate over its rack (the **Macros** button shows and hides it). Right-click any knob on an effect to:

- link it to a **macro**, one knob that moves several parameters. Right-click the macro to name it and to set how far each parameter goes;
- let a **modulator** move it: an LFO, an envelope that follows the sound, or a step sequencer. The knob keeps your setting; a dot on its ring shows where it is now;
- **learn a MIDI control**: choose it, then move a knob or fader on your controller. Macros learn the same way, and so does an effect's **On** button.

A small number on a knob says which macro moves it. All of this can be undone, and comes back when the engine starts again.

### Scriptlets

Scriptlets are small Luau MIDI processors chained on the MIDI input path. Each file in `%LOCALAPPDATA%\Confluence\scriptlets` returns a table with a manifest and a `process(event)` function; the chain, edited in the Scriptlets window, runs every MIDI input event through them in order. The folder starts with `transpose.luau` and `filter.luau`; a changed file reloads by itself, and a failing scriptlet passes nothing on and is reported without stopping MIDI.

### Soundboard

The Soundboard window plays clips (MP3, WAV, OGG, M4A/AAC, FLAC; WMA is refused by name) on pads, mixing them into the soundboard's own matrix input channels (16 of them, eight stereo pairs) so each pad can be routed anywhere the matrix goes. A pad has gain, pan, fade in/out, trim on a waveform, a play mode (one shot, play/stop, restart, overlap, loop, queue), a category, a colour, an emoji or image, a keyboard shortcut, a MIDI trigger (learned from a control change), a routing target, an optional send to an insert bus, speed, and ducking. Decoding and resampling happen on the control side; the audio thread only mixes preallocated voices, and a removed clip is handed back to the control side to be freed. Clips are saved in the journal by path and settings, and read again at start-up.

### Taps

A tap is a read-only copy of engine channels for another program (a visualizer, a recorder, a streamer), carried over the shared-memory protocol in `confluence-shm`:

    cargo run -p confluence-cli -- tap out 0 2     # two output columns, from output 0
    cargo run -p confluence-cli -- tap in 8 2      # two input rows, from input 8 (e.g. a bus return)
    cargo run -p confluence-cli -- taps

The client connects to the `name` in the reply, sets the stream's `client_active` while it reads, and gets interleaved f32 at the engine's rate, one engine block at a time. The engine drops a block rather than wait when the client falls behind. Taps are runtime-only: they are not saved and go away with the engine.

### Network audio

Engines on this machine can stream to each other out of the box (`net-out` / `net-in` devices, and `peers` lists what is found). Listening is bound to `127.0.0.1` by default. To reach another computer, turn on **Settings > Engine > Reach other computers** and restart the engine (or start it with `--net-bind 0.0.0.0`), on both. While that is on, engines on the same LAN find each other: each announces its computer's name, its port and its key fingerprint. Then pair the two on the **Pairing** screen: audio between paired engines is encrypted. A stream added by address to an engine that is not paired is neither encrypted nor authenticated, so use those only on a network you trust.

Up to 8 VBAN streams can be received and 8 sent, to work with other programs and devices that speak VBAN: 1 to 8 channels, 16/24/32-bit or float, 44.1 to 192 kHz. Add one in the Network section of the Devices screen, or from the command line:

    cargo run -p confluence-cli -- add-device vban-in 192.168.1.20/Stream1:2            # from this address, port 6980
    cargo run -p confluence-cli -- add-device vban-out 192.168.1.20:6980/Mix:2:s24:48000

**VBAN is not encrypted and not authenticated.** Packets are taken only from the address you give, but anyone on the network can listen in or pretend to be that address.

## VASIO (virtual ASIO for DAWs)

`confluence_vasio.dll` gives DAWs eight ASIO drivers, "Confluence VASIO A" to "H" (1 to 8 on the command line). The installer registers them (`pwsh tools/package.ps1 -AllowUnsigned -Installer` makes one; see `tools/PACKAGING.md`). From a build of your own, register them once from an **administrator** terminal (`regsvr32 /u` removes them):

    cargo build --release -p confluence-vasio
    regsvr32 "<full path>\confluence_vasio.dll"

Then serve an instance from the engine and route to and from it like any other device:

    cargo run -p confluence-cli -- add-device vasio 1         # 2 in / 2 out
    cargo run -p confluence-cli -- add-device vasio 2:8x2     # 8 DAW inputs, 2 DAW outputs

VASIO runs on the engine's clock at the engine's sample rate and block size (the DAW cannot change them), and adds two blocks of round-trip latency. If the engine is not running, the DAW keeps running on silence and reconnects by itself when the engine starts.

## VAIO (virtual Windows playback and recording device)

`drivers/vaio` is a separate program (MS-PL/MIT; see its README). It is a kernel driver that adds a playback device, "Speakers (Confluence VAIO)", and a recording device, "Microphone (Confluence VAIO)". Then

    cargo run -p confluence-cli -- add-device vaio 1

gives the engine two inputs, what apps play to VAIO, and two outputs, what apps record from it (pick the microphone in a call or a recorder). Both run on the engine's clock, with no resampling, and the engine must run at 48 kHz. `1:PxR` gives other channel counts, P for playback and R for recording, each 2, 4, 6 or 8: `add-device vaio 1:8x2`. Windows mixes ordinary apps in stereo on both devices; apps that open them in exclusive mode can use 4, 6 or 8 channels. Channels that only one side has are dropped, or silent.

Without an engine, apps play into silence and record silence, and never stall. An engine and a driver of different ages work together with playback only, or the engine says the driver refused it.

Any interactive user of the PC (including over Remote Desktop) can open the driver's control device and receive what is played to Confluence VAIO, and, just as well, decide what its microphone delivers to the apps that record from it. One program at a time can do so: while an engine is attached, no other can. On a shared PC treat it like an open audio cable, in both directions.

Until signed builds exist, the driver only loads with test signing on. Build, sign and test it in the throwaway VM from `tools/vaio-vm`, never on your own PC:

    pwsh drivers/vaio/build.ps1; pwsh drivers/vaio/sign.ps1
    pwsh tools/vaio-vm/New-VaioTestVm.ps1        # once: Hyper-V VM, Windows installed unattended
    pwsh tools/vaio-vm/Install-VaioInVm.ps1      # driver + Driver Verifier
    pwsh tools/vaio-vm/Invoke-VaioVmTests.ps1    # end-to-end tests inside the VM

## Hardware tests

Plain `cargo test` and CI never open real devices. Opt-in tests on your own hardware output silence only:

    CONFLUENCE_HW_ASIO="GoXLR ASIO Driver" cargo test -p confluence-provider-asio --test hardware -- --ignored --nocapture
    CONFLUENCE_HW_WASAPI=1 cargo test -p confluence-provider-wasapi --test hardware -- --ignored --nocapture
    CONFLUENCE_HW_MASTER="GoXLR ASIO Driver" CONFLUENCE_HW_ASIO_SOFT="VB-Matrix VASIO-8" \
      CONFLUENCE_HW_CAPTURE="Microphone (HD Pro Webcam C920)" CONFLUENCE_HW_SOAK_SECONDS=120 \
      cargo test --release -p confluence-engine --test hardware_soak -- --ignored --nocapture

## Licensing

The engine is **GPL-3.0-or-later** (see `LICENSE`): the ASIO SDK makes that the natural licence for a binary that hosts it.

The client-facing crates - `confluence-api`, `confluence-client` and `confluence-shm` - are **MIT OR Apache-2.0** (see `LICENSE-MIT` and `LICENSE-APACHE`), so another program can talk to the engine without taking on the engine's licence.

Everything else in the workspace is GPL-3.0-or-later unless its own manifest says otherwise.
