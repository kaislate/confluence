# Installs an unpacked Confluence package for this user:
# %LOCALAPPDATA%\Confluence\app and a Start Menu shortcut.
#
# It does not register the VASIO driver: its COM registration is machine-wide
# (HKLM), and pointing that at a DLL under a user's profile would let any
# process of that user replace code every ASIO host loads. That belongs to a
# machine-wide install (Program Files), which is not built yet.
#
# It deliberately does NOT install the VAIO kernel driver: that one is test
# signed today and belongs in a throwaway VM (see tools/PACKAGING.md).
[CmdletBinding(SupportsShouldProcess)]
param(
    # The staged folder (dist\Confluence-...). Default: the newest one.
    [string]$Source,
    [switch]$NoShortcut,
    [switch]$Launch,
    # Close a running Confluence first.
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Source) {
    $Source = Get-ChildItem (Join-Path $root 'dist') -Directory -Filter 'Confluence-*' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $Source -or -not (Test-Path -LiteralPath $Source)) { throw 'no package found: run tools\package.ps1 first, or pass -Source' }
$Source = (Resolve-Path -LiteralPath $Source).Path

$running = Get-Process confluence, confluence-engine -ErrorAction SilentlyContinue
if ($running) {
    if (-not $Force) { throw "Confluence is running ($($running.ProcessName -join ', ')): close it, or pass -Force" }
    $running | Stop-Process -Force
}

$dest = Join-Path $env:LOCALAPPDATA 'Confluence\app'
New-Item -ItemType Directory -Path $dest -Force | Out-Null
# A clean copy: no stale files from the last version.
if ($PSCmdlet.ShouldProcess($dest, 'replace the installed files')) {
    Get-ChildItem -LiteralPath $dest -Force | Remove-Item -Recurse -Force
    Get-ChildItem -LiteralPath $Source -Force |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $dest -Recurse -Force }
}

$sig = Get-AuthenticodeSignature (Join-Path $dest 'confluence.exe')
if ($sig.Status -ne 'Valid') {
    Write-Warning "the package is not validly signed ($($sig.Status)): Windows will warn before running it"
}

if (-not $NoShortcut -and $PSCmdlet.ShouldProcess('Start Menu', 'create the Confluence shortcut')) {
    $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Confluence.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($link)
    $shortcut.TargetPath = Join-Path $dest 'confluence.exe'
    $shortcut.WorkingDirectory = $dest
    $shortcut.Save()
}

Write-Output "installed to $dest"
if ($Launch) { Start-Process (Join-Path $dest 'confluence.exe') }
