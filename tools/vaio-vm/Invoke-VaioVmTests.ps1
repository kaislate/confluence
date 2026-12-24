# SPDX-License-Identifier: MIT
# Builds the VAIO VM tests on the host, copies the test binaries into the VM and
# runs them there (the driver must be installed: Install-VaioInVm.ps1). Then
# checks that the VM did not bugcheck and that Driver Verifier watched it all.
#   -Filter name   only the tests whose name contains it
param([string] $Filter = '')
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'VaioVm.psm1') -Force
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
# A clean Windows has no Visual C++ runtime: link the CRT statically, in a
# separate target directory so the normal build cache is not invalidated.
$saved = $env:RUSTFLAGS, $env:CARGO_TARGET_DIR
try {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    $env:CARGO_TARGET_DIR = Join-Path $repo 'target\vm'
    $json = cargo test -q --release -p confluence-provider-vaio --test vm --test vm_hostile --no-run --message-format=json --manifest-path (Join-Path $repo 'Cargo.toml')
} finally {
    # Leave the caller's session as it was (later cargo runs use the normal build).
    $env:RUSTFLAGS, $env:CARGO_TARGET_DIR = $saved
}
$exes = @(($json | ForEach-Object { $_ | ConvertFrom-Json -ErrorAction SilentlyContinue } |
    Where-Object { $_.reason -eq 'compiler-artifact' -and $_.executable }).executable)
if (-not $exes) { throw "no test executable" }
Copy-ToVaioVm -Path $exes -Destination 'C:\vaio'
$check = {
    $v = verifier /query | Out-String
    [pscustomobject]@{
        Boot     = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
        Dumps    = @(Get-ChildItem C:\Windows\Minidump, C:\Windows\MEMORY.DMP -ErrorAction SilentlyContinue).Count
        Verified = $v -match 'ConfluenceVaio.sys'
        Device   = (Get-PnpDevice -Class MEDIA -FriendlyName 'Confluence VAIO' -ErrorAction SilentlyContinue).Status
    }
}
# Updates and scans after a start would make the tests' audio late.
Invoke-VaioVm {
    $end = (Get-Date).AddMinutes(5)
    do { $busy = (Get-Counter '\Processor(_Total)\% Processor Time' -SampleInterval 5).CounterSamples[0].CookedValue }
    while ($busy -gt 15 -and (Get-Date) -lt $end)
    if ($busy -gt 15) { throw "the VM is {0:n0}% busy (updating?): try again later" -f $busy }
}
$before = Invoke-VaioVm $check
foreach ($name in $exes | Split-Path -Leaf) {
    Invoke-VaioVm -ArgumentList $name, $Filter -ScriptBlock {
        param($name, $filter)
        $env:CONFLUENCE_VM_VAIO = '1'
        & "C:\vaio\$name" --ignored --test-threads=1 --nocapture $filter 2>&1 | ForEach-Object { "$_" }
        "exit $LASTEXITCODE"
    }
}
$after = Invoke-VaioVm $check
"verifier on the driver: $($after.Verified); device: $($after.Device); dumps before/after: $($before.Dumps)/$($after.Dumps); rebooted: $($after.Boot -ne $before.Boot)"
if ($after.Boot -ne $before.Boot -or $after.Dumps -ne $before.Dumps) { throw 'the VM crashed during the tests' }
