# Installs an unpacked Confluence package for this user:
# %LOCALAPPDATA%\Confluence\app, a Start Menu shortcut, and (optionally) the
# VASIO driver's COM registration, which needs elevation.
#
# It deliberately does NOT install the VAIO kernel driver: that one is test
# signed today and belongs in a throwaway VM (see docs/PACKAGING.md).
[CmdletBinding()]
param(
    # The staged folder (dist\Confluence-<version>). Default: the newest one.
    [string]$Source,
    [switch]$RegisterVasio,
    [switch]$NoShortcut,
    [switch]$NoLaunch
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Source) {
    $Source = Get-ChildItem (Join-Path $root 'dist') -Directory -Filter 'Confluence-*' -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $Source -or -not (Test-Path $Source)) { throw 'no package found: run tools\package.ps1 first, or pass -Source' }

$dest = Join-Path $env:LOCALAPPDATA 'Confluence\app'
New-Item -ItemType Directory -Path $dest -Force | Out-Null
Copy-Item (Join-Path $Source '*') $dest -Recurse -Force

if (-not $NoShortcut) {
    $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Confluence.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($link)
    $shortcut.TargetPath = Join-Path $dest 'confluence.exe'
    $shortcut.WorkingDirectory = $dest
    $shortcut.Save()
}

if ($RegisterVasio) {
    # COM registration is machine-wide: this asks for elevation.
    Start-Process regsvr32.exe -ArgumentList "/s `"$(Join-Path $dest 'confluence_vasio.dll')`"" -Verb RunAs -Wait
}
Write-Output "installed to $dest"
if (-not $NoLaunch) { Start-Process (Join-Path $dest 'confluence.exe') }
