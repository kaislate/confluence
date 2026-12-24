# Packaging, signing and installing

What the scripts next to this file do, what the certificate has to be, and what
is deliberately left to a person.

    tools/package.ps1      build, stage, sign (or -AllowUnsigned), zip; -Installer
    tools/installer/       the machine-wide installer and the test of it
    tools/sign.ps1         sign binaries with the owner's certificate
    tools/install.ps1      per-user install + shortcut (from a checkout)
    tools/uninstall.ps1    remove it (settings kept unless -RemoveData)

## Build a package

    pwsh tools/package.ps1                     # release build, signed
    pwsh tools/package.ps1 -AllowUnsigned      # development package (Windows warns)
    pwsh tools/package.ps1 -Configuration debug -SkipBuild
    pwsh tools/package.ps1 -Installer          # and the installer (needs Inno Setup 7)

It stages `confluence.exe`, `confluence-engine.exe`, `confluence-cli.exe`,
`confluence_vasio.dll`, the licences and this document into
`dist\Confluence-<version>-<configuration>[-unsigned]\`, signs the binaries
(unless `-AllowUnsigned`) and zips the folder. The name says what is inside:
a release zip is never silently unsigned or a debug build.

The zip is a staging artifact, not an installer: `install.ps1` and
`uninstall.ps1` live in the checkout, not in the package.

## The installer

`-Installer` compiles `tools/installer/confluence.iss` over the staged folder
into `dist\Confluence-<version>-setup[-unsigned].exe`. It:

- installs for every user, into `Program Files\Confluence`, and asks for an
  administrator. The folder cannot be chosen: an ASIO driver is loaded by every
  audio program, so its file must be where ordinary users cannot write;
- registers the virtual ASIO devices (a box, ticked by default) and takes the
  registration away again when it is cleared in an update or on removal. A DAW
  that has the driver loaded keeps the old one until the next restart;
- refuses to update or remove a running Confluence, rather than cutting the
  sound: stop the engine in Settings first;
- keeps `%LOCALAPPDATA%\Confluence` (settings, scenes, keys) on removal;
- does not know about a copy `install.ps1` put in a user's profile: run
  `tools/uninstall.ps1` for that one;
- never installs the VAIO kernel driver.

Silent use: `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`, and
`/TASKS="asio,desktopicon"` to choose the boxes.

The `installer` workflow builds it on a throwaway runner and runs
`tools/installer/test-installer.ps1` there: install, start the engine, update
with and without the drivers, remove. Do not run that script on a PC you use.
Its unsigned result is kept with the run.

The program icon is drawn in `crates/confluence-app/src/tray.rs`; after
changing it, `UPDATE_ICON=1 cargo test -p confluence-app --lib program_icon`
writes `assets/confluence.ico` anew.

## Signing

Nothing about the certificate lives in this repository. `tools/sign.ps1` reads
it from the environment:

| Variable | Meaning |
|---|---|
| `CONFLUENCE_SIGN_THUMBPRINT` | a code-signing certificate in the user's store |

Timestamping is on by default (`http://timestamp.digicert.com`), so signatures
stay valid after the certificate expires. `-Signer <scriptblock>` replaces
signtool entirely, for an HSM or cloud signing tool.

What the certificate has to be:

- **Code signing.** Modern code-signing private keys have to live on hardware
  (a token or HSM) since 2023, which is why the store/thumbprint path is the
  supported one - a certificate in the store that points at the token. No
  certificate is configured here yet, which is why packages are unsigned for
  now. Whether an EV certificate still earns SmartScreen reputation faster
  than an OV one is worth confirming with the CA before buying.

## The drivers

- **VASIO** (`confluence_vasio.dll`) is a user-mode ASIO driver: it is signed
  like any DLL. Its COM registration writes machine-wide (HKLM) keys that point
  at the DLL, so the DLL must live somewhere only an administrator can write:
  the installer puts it under `Program Files` and registers it. `install.ps1`,
  a copy in the user's profile, does not register it.
- **VAIO** is a kernel driver and is **test signed only** right now. It must be
  installed in a throwaway VM (`tools/vaio-vm`), never on a working PC. A
  release needs Microsoft attestation signing through Partner Center (the
  driver package goes through `Inf2Cat` + `signtool`, then Microsoft signs the
  `.cat`), which also needs the paid account and a signed driver package.

## Install / remove

    pwsh tools/install.ps1                 # copy to %LOCALAPPDATA%\Confluence\app, shortcut
    pwsh tools/install.ps1 -Launch          # and start it
    pwsh tools/uninstall.ps1               # keeps settings and keys
    pwsh tools/uninstall.ps1 -RemoveData    # also devices, journal, identity, paired peers

Both refuse while Confluence runs (pass `-Force` to close it), and both support
`-WhatIf`. The engine's data lives in `%LOCALAPPDATA%\Confluence`, separate from
the programs, so an upgrade or uninstall never loses a setup.

## Not automated on purpose

- Installing the VAIO driver on a user's machine (test signing, and it is a
  kernel driver).
- Buying or handling the certificate: it is an owner decision, and the private
  key must never be committed or copied into a build log.
- Publishing to a marketplace: that belongs to Phaselight's add-on flow.
