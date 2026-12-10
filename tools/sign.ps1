# Signs Confluence binaries with the owner's certificate.
# The certificate is never in the repository: it is a code-signing certificate
# in the user's store, named by thumbprint (modern code-signing keys live on a
# token or HSM, which is what the store path supports). See tools/PACKAGING.md.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$Files,
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [string]$Thumbprint = $env:CONFLUENCE_SIGN_THUMBPRINT,
    # A custom signer for an HSM or cloud signing tool: called once per file
    # with its path. It replaces signtool entirely.
    [scriptblock]$Signer
)
$ErrorActionPreference = 'Stop'

function Find-SignTool {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $found = Get-ChildItem $sdk -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object { try { [version]$_.Directory.Parent.Name } catch { [version]'0.0' } } -Descending |
        Select-Object -First 1
    if ($found) { return $found.FullName }
    throw 'signtool.exe not found: install the Windows SDK signing tools.'
}

$existing = @($Files | Where-Object { Test-Path -LiteralPath $_ })
if ($existing.Count -ne $Files.Count) {
    $missing = $Files | Where-Object { -not (Test-Path -LiteralPath $_) }
    throw "missing files: $($missing -join ', ')"
}

if ($Signer) {
    foreach ($file in $existing) {
        Write-Host "signing $file"
        & $Signer $file
        if ($LASTEXITCODE -ne 0) { throw "signing failed for $file ($LASTEXITCODE)" }
    }
    return
}

if (-not $Thumbprint) {
    throw @'
No signing certificate. Set CONFLUENCE_SIGN_THUMBPRINT to a code-signing
certificate in your store (or pass -Signer for an HSM/cloud tool), or package
with -AllowUnsigned. See tools/PACKAGING.md for what the certificate must be.
'@
}

$signtool = Find-SignTool
# One call for every file: one PIN prompt on a token-backed certificate.
$signArgs = @('sign', '/fd', 'sha256', '/td', 'sha256', '/tr', $TimestampUrl, '/sha1', $Thumbprint)
Write-Host "signing $($existing.Count) file(s)"
& $signtool @signArgs @existing
if ($LASTEXITCODE -ne 0) { throw "signing failed ($LASTEXITCODE)" }
& $signtool verify /pa @existing
if ($LASTEXITCODE -ne 0) { throw "the signature did not verify ($LASTEXITCODE)" }
