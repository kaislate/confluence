# Stages a Confluence build into dist\ and zips it.
# Signing is a separate step (sign.ps1): without a certificate, pass
# -AllowUnsigned - that package is for development only.
[CmdletBinding()]
param(
    [ValidatePattern('^[0-9A-Za-z._-]+$')][string]$Version = '0.1.0',
    [ValidateSet('debug', 'release')][string]$Configuration = 'release',
    [switch]$SkipBuild,
    [switch]$AllowUnsigned
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $SkipBuild) {
        $cargoArgs = @('build', '--workspace', '--locked')
        if ($Configuration -eq 'release') { $cargoArgs += '--release' }
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
    $bin = Join-Path $target $Configuration
    $label = "Confluence-$Version-$Configuration$(if ($AllowUnsigned) { '-unsigned' })"
    $stage = Join-Path $root "dist\$label"
    $zip = "$stage.zip"
    # Old output goes first: a failed run must never leave an older package
    # under this name (a stale unsigned zip called a release is the worst case).
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    New-Item -ItemType Directory -Path $stage -Force | Out-Null

    # The programs Windows runs, and the DLL a DAW loads.
    foreach ($file in 'confluence.exe', 'confluence-engine.exe', 'confluence-cli.exe', 'confluence_vasio.dll') {
        $src = Join-Path $bin $file
        if (-not (Test-Path -LiteralPath $src)) { throw "$src is missing: build it first (or drop -SkipBuild)" }
        Copy-Item -LiteralPath $src $stage
    }
    foreach ($file in 'README.md', 'LICENSE', 'LICENSE-MIT', 'LICENSE-APACHE') {
        Copy-Item -LiteralPath (Join-Path $root $file) $stage
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'PACKAGING.md') $stage

    $signables = @(Get-ChildItem $stage -Recurse -Include *.exe, *.dll | ForEach-Object FullName)
    if ($signables.Count -eq 0) { throw 'nothing to sign: check the build output' }
    if ($AllowUnsigned) {
        Write-Warning 'unsigned package: Windows will warn before running these files'
    } else {
        & (Join-Path $PSScriptRoot 'sign.ps1') -Files $signables
    }

    Compress-Archive -Path $stage -DestinationPath $zip
    Write-Output $zip
} finally {
    Pop-Location
}
