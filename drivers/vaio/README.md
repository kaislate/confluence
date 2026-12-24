# Confluence VAIO driver

A virtual Windows playback device whose audio goes to the Confluence engine, and a virtual recording device whose audio comes from it (both "Confluence VAIO").

This directory is a **separate program** from the GPL engine. It talks to the engine only through a control device (`\\.\ConfluenceVaio`) and shared memory, and no code is shared.

- **Licences:**
  - Files derived from Microsoft's `simpleaudiosample` (Windows-driver-samples at `2dc3fd3a0cc84a2933f2194e7ec0871584979071`) keep Microsoft's copyright header and are under the MS-PL (`LICENSE-MS-PL.txt`).
  - Files that start with `SPDX-License-Identifier: MIT` are ours, under the MIT licence (`LICENSE-MIT.txt`).
- **Formats:** 48 kHz, 32-bit PCM, with 2 (the default), 4, 6 or 8 channels on both devices (`Source/Inc/vaio_formats.h`).
- **Shared memory:** `Source/Inc/confluence_vaio_abi.h` describes the layout and its versions. Version 1 is stereo playback only; version 2 adds the recording ring and the channel counts. The driver takes both. It treats everything in the region as untrusted: it reads each field once, checks it, and never trusts a position, so the worst an engine can do is send wrong audio.
- **Tests:** `test/pump_test.cpp` runs the ring logic (`Source/Inc/vaio_pump.h`) in user mode; everything else is tested in the VM: `vm.rs` through Windows, `vm_raw.rs` on the driver's own streams, sample by sample, and `vm_hostile.rs` with bad input (all in `crates/confluence-provider-vaio/tests`).
- **Build:** `pwsh build.ps1`. It needs Visual Studio Build Tools 2022 with the Spectre-mitigated libraries and the Driver Kit build component. The WDK comes from NuGet (`packages.config`).
- **Sign and install:** see `sign.ps1` and `tools/vaio-vm/`. The driver is test-signed and runs only on a machine with test signing on (the throwaway test VM), never on a development PC.
