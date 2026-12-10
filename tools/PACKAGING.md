# Packaging, signing and installing

What the scripts next to this file do, what the certificate has to be, and what
is deliberately left to a person.

    tools/package.ps1      build, stage, sign (or -AllowUnsigned), zip
    tools/sign.ps1         sign binaries with the owner's certificate
    tools/install.ps1      per-user install + optional VASIO registration
    tools/uninstall.ps1    remove it (settings kept unless -RemoveData)

## Build a package

    pwsh tools/package.ps1                     # release build, signed
    pwsh tools/package.ps1 -AllowUnsigned      # development package (Windows warns)
    pwsh tools/package.ps1 -Configuration debug -SkipBuild

It stages `confluence.exe`, `confluence-engine.exe`, `confluence-cli.exe`,
`confluence_vasio.dll`, the licences and this document into
`dist\Confluence-<version>\`, signs the binaries (unless `-AllowUnsigned`) and
zips the folder. `-DriverDir <built VAIO folder>` adds the driver files for
distribution; the installer never installs them.

## Signing

Nothing about the certificate lives in this repository. `tools/sign.ps1` reads
it from the environment:

| Variable | Meaning |
|---|---|
| `CONFLUENCE_SIGN_PFX` + `CONFLUENCE_SIGN_PFX_PASSWORD` | a `.pfx` file and its password |
| `CONFLUENCE_SIGN_THUMBPRINT` | a code-signing certificate already in the user's store |

Timestamping is on by default (`http://timestamp.digicert.com`), so signatures
stay valid after the certificate expires.

What the certificate has to be:

- **Code signing**, for the exes and the VASIO DLL. An OV certificate works;
  an EV one earns SmartScreen reputation immediately instead of over time.
  Both are "paid certificates" - none is configured here yet, which is why
  packages are unsigned for now.
- The private key must be usable from this machine (a file-based `.pfx` or a
  token/HSM-backed certificate in the store).

## The drivers

- **VASIO** (`confluence_vasio.dll`) is a user-mode ASIO driver: it is signed
  like any DLL. Its COM registration (`regsvr32`) needs an administrator.
- **VAIO** is a kernel driver and is **test signed only** right now. It must be
  installed in a throwaway VM (`tools/vaio-vm`), never on a working PC. A
  release needs Microsoft attestation signing through Partner Center (the
  driver package goes through `Inf2Cat` + `signtool`, then Microsoft signs the
  `.cat`), which also needs the paid account and a signed driver package.

## Install / remove

    pwsh tools/install.ps1                 # copy to %LOCALAPPDATA%\Confluence\app, shortcut, launch
    pwsh tools/install.ps1 -RegisterVasio   # also register the VASIO DLL (elevates)
    pwsh tools/uninstall.ps1               # keeps settings and keys
    pwsh tools/uninstall.ps1 -RemoveData    # also devices, journal, identity, paired peers

The engine's data (devices, journal, identity key, paired peers) lives in
`%LOCALAPPDATA%\Confluence`, separate from the programs, so uninstalling or
upgrading never loses a setup.

## Not automated on purpose

- Installing the VAIO driver on a user's machine (test signing, and it is a
  kernel driver).
- Buying or handling the certificate: it is an owner decision, and the private
  key must never be committed or copied into a build log.
- Publishing to a marketplace: that belongs to Phaselight's add-on flow.
