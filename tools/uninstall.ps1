# Removes what install.ps1 put on this machine. The engine's own data
# (devices, journal, identity, paired peers) stays unless -RemoveData.
[CmdletBinding(SupportsShouldProcess)]
param(
    # Remove the VASIO driver's machine-wide COM registration too (elevates).
    [switch]$UnregisterVasio,
    [switch]$RemoveData,
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$base = Join-Path $env:LOCALAPPDATA 'Confluence'
$dest = Join-Path $base 'app'
$vasio = Join-Path $dest 'confluence_vasio.dll'

# The ASIO entries live in HKLM: never delete the DLL out from under them. An
# entry that points at another copy belongs to the machine-wide install.
$class = 'HKLM:\SOFTWARE\Classes\CLSID\{5E2A7C31-9B4D-4F6A-8C1E-3D7B9A0F2101}\InprocServer32'
$registered = (Test-Path $class) -and ((Get-Item $class).GetValue('') -eq $vasio)
if ($registered) {
    if (-not $UnregisterVasio) {
        throw 'VASIO is still registered machine-wide: run again with -UnregisterVasio (before the DLL is removed)'
    }
    if (-not (Test-Path -LiteralPath $vasio)) {
        throw "VASIO is registered but $vasio is gone: clean HKLM\SOFTWARE\ASIO by hand, or unregister from a machine that still has the DLL"
    }
    $proc = Start-Process regsvr32.exe -ArgumentList "/u /s `"$vasio`"" -Verb RunAs -Wait -PassThru
    if ($proc.ExitCode -ne 0) { throw "regsvr32 failed ($($proc.ExitCode))" }
    if (Test-Path $class) { throw 'the VASIO registration is still there' }
}

$running = Get-Process confluence, confluence-engine -ErrorAction SilentlyContinue
if ($running) {
    if (-not $Force) { throw "Confluence is running ($($running.ProcessName -join ', ')): close it, or pass -Force" }
    $running | Stop-Process -Force
}

Remove-Item -LiteralPath (Join-Path ([Environment]::GetFolderPath('Programs')) 'Confluence.lnk') -ErrorAction SilentlyContinue
if ($PSCmdlet.ShouldProcess($dest, 'remove the installed files')) {
    if (-not (Remove-Item -LiteralPath $dest -Recurse -Force -ErrorAction SilentlyContinue)) {
        # Remove-Item wrote nothing; a locked DLL (a DAW holding VASIO) is the usual cause.
        if (Test-Path -LiteralPath $dest) { throw "$dest could not be removed: something still holds it (a DAW?)" }
    }
}
if ($RemoveData -and $PSCmdlet.ShouldProcess($base, 'remove settings, the identity key and paired peers (irreversible)')) {
    Remove-Item -LiteralPath $base -Recurse -Force
    Write-Output "removed $base"
} elseif (-not $RemoveData) {
    Write-Output "removed $dest; kept your settings and keys in $base (pass -RemoveData to remove them)"
}
