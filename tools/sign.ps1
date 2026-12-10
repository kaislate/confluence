# Signs Confluence binaries (and the VASIO DLL) with the owner's certificate.
# The certificate is never in the repository: it is a .pfx path or a store
# thumbprint, given in the environment. See tools/PACKAGING.md.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$Files,
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [string]$PfxPath = $env:CONFLUENCE_SIGN_PFX,
    [string]$PfxPassword = $env:CONFLUENCE_SIGN_PFX_PASSWORD,
    [string]$Thumbprint = $env:CONFLUENCE_SIGN_THUMBPRINT
)
$ErrorActionPreference = 'Stop'

function Find-SignTool {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $found = Get-ChildItem $sdk -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName -Descending | Select-Object -First 1
    if ($found) { return $found.FullName }
    throw 'signtool.exe not found: install the Windows SDK signing tools.'
}

$signtool = Find-SignTool
$signArgs = @('sign', '/fd', 'sha256', '/td', 'sha256', '/tr', $TimestampUrl)
if ($PfxPath) {
    if (-not (Test-Path $PfxPath)) { throw "$PfxPath does not exist" }
    $signArgs += @('/f', $PfxPath)
    if ($PfxPassword) { $signArgs += @('/p', $PfxPassword) }
} elseif ($Thumbprint) {
    $signArgs += @('/sha1', $Thumbprint)
} else {
    throw @'
No signing certificate. Set one of these, or package with -AllowUnsigned:
  CONFLUENCE_SIGN_PFX (and CONFLUENCE_SIGN_PFX_PASSWORD)   a .pfx file
  CONFLUENCE_SIGN_THUMBPRINT                              a certificate in the user's store
See tools/PACKAGING.md for what the certificate has to be.
'@
}

foreach ($file in $Files) {
    if (-not (Test-Path $file)) { throw "$file does not exist" }
    Write-Host "signing $file"
    & $signtool @signArgs $file
    if ($LASTEXITCODE -ne 0) { throw "signing failed for $file ($LASTEXITCODE)" }
}
