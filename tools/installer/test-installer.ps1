# Installs Confluence with its installer, looks at what it did, starts the
# engine and removes it all again. It changes the machine it runs on and wipes
# nothing it did not put there, but it is meant for a throwaway one: CI runs it.
#
#   pwsh tools/installer/test-installer.ps1 -Setup dist\Confluence-0.1.0-setup-unsigned.exe -ThisMachineIsDisposable
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Setup,
    [switch]$ThisMachineIsDisposable,
    [string]$Logs = (Join-Path ([IO.Path]::GetTempPath()) 'confluence-installer-test')
)
$ErrorActionPreference = 'Stop'
if (-not $ThisMachineIsDisposable) { throw 'this installs software for every user: pass -ThisMachineIsDisposable on a throwaway machine' }
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$app = Join-Path $env:ProgramFiles 'Confluence'
$engine = Join-Path $app 'confluence-engine.exe'
$cli = Join-Path $app 'confluence-cli.exe'
$dll = Join-Path $app 'confluence_vasio.dll'
$link = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Confluence.lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('CommonDesktopDirectory')) 'Confluence.lnk'
$data = Join-Path $env:LOCALAPPDATA 'Confluence'
New-Item -ItemType Directory -Path $logs -Force | Out-Null
if (Test-Path -LiteralPath $app) { throw "$app is already there: not a clean machine" }

$failed = 0
function Check([string]$what, [bool]$ok) {
    Write-Host "$(if ($ok) { 'ok  ' } else { 'FAIL' }) $what"
    if (-not $ok) { $script:failed++ }
}
# Every ASIO entry of ours whose class points at the installed DLL.
function Drivers {
    @(Get-ChildItem 'HKLM:\SOFTWARE\ASIO' -ErrorAction SilentlyContinue |
        Where-Object { $_.PSChildName -like 'Confluence VASIO *' } |
        Where-Object {
            $server = Get-Item "HKLM:\SOFTWARE\Classes\CLSID\$($_.GetValue('CLSID'))\InprocServer32" -ErrorAction SilentlyContinue
            $server -and $server.GetValue('') -eq $dll
        }).Count
}
function Run([string]$exe, [string]$log, [string[]]$more) {
    $silent = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$(Join-Path $logs $log)`"") + $more
    $p = Start-Process -FilePath $exe -ArgumentList $silent -PassThru -Wait
    $p.ExitCode
}
# The uninstaller works from a copy of itself, so its files go a moment later.
function Until([scriptblock]$done) {
    for ($i = 0; $i -lt 60 -and -not (& $done); $i++) { Start-Sleep -Milliseconds 500 }
    [bool](& $done)
}

Check 'it installs' ((Run $Setup 'install.log') -eq 0)
foreach ($f in $engine, $cli, $dll, (Join-Path $app 'confluence.exe'), (Join-Path $app 'LICENSE'), $link) {
    Check "there is $f" (Test-Path -LiteralPath $f)
}
Check 'no desktop shortcut unless asked for' (-not (Test-Path -LiteralPath $desktop))
Check 'eight ASIO drivers point at the installed file' ((Drivers) -eq 8)
$writers = (Get-Acl -LiteralPath $app).Access | Where-Object {
    $_.AccessControlType -eq 'Allow' -and $_.IdentityReference -like '*\Users' -and
    ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]::Write)
}
Check 'ordinary users cannot write there' (-not $writers)
$info = (Get-Item -LiteralPath (Join-Path $app 'confluence.exe')).VersionInfo
Check "the program says what it is ($($info.ProductName) $($info.ProductVersion))" ($info.ProductName -eq 'Confluence' -and $info.ProductVersion)

# An installed engine that answers.
$p = Start-Process -FilePath $engine -PassThru -WindowStyle Hidden -RedirectStandardError (Join-Path $logs 'engine.txt')
$answers = Until { & $cli status *> $null; $LASTEXITCODE -eq 0 }
Check 'the installed engine answers' $answers
Check 'an update leaves a running engine alone' ((Run $Setup 'while-running.log') -ne 0 -and -not $p.HasExited)
& $cli shutdown *> $null
Check 'it stops when told to' (Until { $p.HasExited })
$kept = @(Get-ChildItem -LiteralPath $data -File -ErrorAction SilentlyContinue).Count
Check 'it saved its state' ($kept -gt 0)

Check 'an update without the ASIO drivers' ((Run $Setup 'without-asio.log' @('/TASKS="desktopicon"')) -eq 0)
Check 'takes them away' ((Drivers) -eq 0 -and -not (Test-Path -LiteralPath $dll))
Check 'and adds the desktop shortcut' (Test-Path -LiteralPath $desktop)
Check 'an update puts them back' ((Run $Setup 'with-asio.log' @('/TASKS="asio"')) -eq 0 -and (Drivers) -eq 8)

Check 'it uninstalls' ((Run (Join-Path $app 'unins000.exe') 'uninstall.log') -eq 0)
Check 'the folder is gone' (Until { -not (Test-Path -LiteralPath $app) })
Check 'the shortcuts are gone' (-not (Test-Path -LiteralPath $link) -and -not (Test-Path -LiteralPath $desktop))
Check 'the ASIO drivers are gone' (-not (Get-ChildItem 'HKLM:\SOFTWARE\ASIO' -ErrorAction SilentlyContinue | Where-Object PSChildName -like 'Confluence*'))
Check 'the settings are kept' (@(Get-ChildItem -LiteralPath $data -File -ErrorAction SilentlyContinue).Count -eq $kept)

if ($failed) { throw "$failed check(s) failed: the logs are in $logs" }
Write-Host 'everything holds'
