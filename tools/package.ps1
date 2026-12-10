# Stages a Confluence build into dist\Confluence-<version>\ and zips it.
# Signing is a separate step (sign.ps1): without a certificate, pass
# -AllowUnsigned - that package is for development only.
[CmdletBinding()]
param(
    [string]$Version = '0.1.0',
    [ValidateSet('debug', 'release')][string]$Configuration = 'release',
    [switch]$SkipBuild,
    [switch]$AllowUnsigned,
    # Built VAIO driver folder to include (it is not installed by install.ps1).
    [string]$DriverDir
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root "target\$Configuration"

if (-not $SkipBuild) {
    if ($Configuration -eq 'release') {
        & cargo build --workspace --release
    } else {
        & cargo build --workspace
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
}

$stage = Join-Path $root "dist\Confluence-$Version"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage -Force | Out-Null

# The programs Windows runs, and the DLL a DAW loads.
foreach ($file in 'confluence.exe', 'confluence-engine.exe', 'confluence-cli.exe', 'confluence_vasio.dll') {
    $src = Join-Path $bin $file
    if (-not (Test-Path $src)) { throw "$src is missing: build it first (or drop -SkipBuild)" }
    Copy-Item $src $stage
}
foreach ($file in 'README.md', 'LICENSE', 'LICENSE-MIT', 'LICENSE-APACHE') {
    Copy-Item (Join-Path $root $file) $stage
}
Copy-Item (Join-Path $PSScriptRoot 'PACKAGING.md') $stage
if ($DriverDir) {
    if (-not (Test-Path $DriverDir)) { throw "$DriverDir does not exist" }
    Copy-Item $DriverDir (Join-Path $stage 'driver') -Recurse
}

$signables = Get-ChildItem $stage -Recurse -Include *.exe, *.dll | ForEach-Object FullName
if ($AllowUnsigned) {
    Write-Warning 'unsigned package: Windows will warn before running these files'
} else {
    & (Join-Path $PSScriptRoot 'sign.ps1') -Files $signables
}

$zip = "$stage.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path $stage -DestinationPath $zip
Write-Output $zip
