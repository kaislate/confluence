# Stages a Confluence build into dist\ and zips it; with -Installer it also
# makes the machine-wide installer.
# Signing is a separate step (sign.ps1): without a certificate, pass
# -AllowUnsigned - that package is for development only.
[CmdletBinding()]
param(
    # Default: the version in crates\confluence-app\Cargo.toml.
    [ValidatePattern('^[0-9A-Za-z._-]+$')][string]$Version,
    [ValidateSet('debug', 'release')][string]$Configuration = 'release',
    [switch]$SkipBuild,
    [switch]$AllowUnsigned,
    # Needs Inno Setup 7 (its compiler, ISCC.exe).
    [switch]$Installer,
    # Default: ISCC.exe on the path, or an installed Inno Setup 7.
    [string]$Iscc
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Version) {
    $manifest = Get-Content -LiteralPath (Join-Path $root 'crates\confluence-app\Cargo.toml') -Raw
    if ($manifest -notmatch '(?m)^version = "([0-9A-Za-z._-]+)"') { throw 'no version in crates\confluence-app\Cargo.toml' }
    $Version = $Matches[1]
}
if ($Installer -and -not $Iscc) {
    # Found before the build, which takes minutes.
    $onPath = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    $Iscc = @($(if ($onPath) { $onPath.Source }), "$env:ProgramFiles\Inno Setup 7\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe") |
        Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    if (-not $Iscc) { throw 'ISCC.exe not found: install Inno Setup 7 (https://jrsoftware.org/isdl.php), or pass -Iscc' }
}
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

    if ($Installer) {
        $name = "Confluence-$Version-setup$(if ($Configuration -eq 'debug') { '-debug' })$(if ($AllowUnsigned) { '-unsigned' })"
        $setup = Join-Path $root "dist\$name.exe"
        if (Test-Path -LiteralPath $setup) { Remove-Item -LiteralPath $setup -Force }
        $isccArgs = @("/DVersion=$Version", "/DStage=$stage", "/DOutName=$name", "/O$(Join-Path $root 'dist')", '/Qp')
        if (-not $AllowUnsigned) {
            # The compiler calls it for the installer and for the uninstaller inside.
            $sign = Join-Path $PSScriptRoot 'sign.ps1'
            $isccArgs += '/DSign', "/Sconfluence=pwsh -NoProfile -ExecutionPolicy Bypass -File `$q$sign`$q -Files `$f"
        }
        & $Iscc @isccArgs (Join-Path $PSScriptRoot 'installer\confluence.iss')
        if ($LASTEXITCODE -ne 0) { throw "the installer did not compile ($LASTEXITCODE)" }
        Write-Output $setup
    }
} finally {
    Pop-Location
}
