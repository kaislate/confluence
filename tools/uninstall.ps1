# Removes what install.ps1 put on this machine. The engine's own data
# (devices, journal, identity, paired peers) stays unless -RemoveData.
[CmdletBinding()]
param(
    [switch]$UnregisterVasio,
    [switch]$RemoveData
)
$ErrorActionPreference = 'Stop'
$base = Join-Path $env:LOCALAPPDATA 'Confluence'
$dest = Join-Path $base 'app'
$vasio = Join-Path $dest 'confluence_vasio.dll'

if ($UnregisterVasio -and (Test-Path $vasio)) {
    Start-Process regsvr32.exe -ArgumentList "/u /s `"$vasio`"" -Verb RunAs -Wait
}
Remove-Item (Join-Path ([Environment]::GetFolderPath('Programs')) 'Confluence.lnk') -ErrorAction SilentlyContinue
Remove-Item $dest -Recurse -Force -ErrorAction SilentlyContinue
if ($RemoveData) {
    Remove-Item $base -Recurse -Force -ErrorAction SilentlyContinue
    Write-Output "removed $base (devices, journal, identity and paired peers)"
} else {
    Write-Output "removed $dest; kept your settings and keys in $base (pass -RemoveData to remove them)"
}
