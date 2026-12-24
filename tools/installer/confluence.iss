; The machine-wide installer. tools\package.ps1 -Installer compiles it over a
; staged package:
;   ISCC /DVersion=0.1.0 /DStage=<staged folder> /DOutName=<file name> confluence.iss
;
; It never touches the VAIO kernel driver: that one is test signed and belongs
; in a throwaway VM (tools\PACKAGING.md).

#ifndef Version
  #error Pass /DVersion
#endif
#ifndef Stage
  #error Pass /DStage: the folder package.ps1 staged
#endif
#ifndef OutName
  #define OutName "Confluence-" + Version + "-setup"
#endif

[Setup]
; Never change it: this is how an upgrade finds the version before it.
AppId={{8C1B2E57-6E0D-4B0C-9E0B-5B8B7C9A4D13}
AppName=Confluence
AppVersion={#Version}
AppVerName=Confluence {#Version}
AppPublisher=Confluence contributors
SetupArchitecture=x64
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
; An ASIO driver is loaded by every audio program on the PC, so its file has to
; live where only an administrator can write.
PrivilegesRequired=admin
DefaultDirName={autopf}\Confluence
; Always there: a folder ordinary users can write to would undo the above.
DisableDirPage=yes
DisableProgramGroupPage=yes
LicenseFile={#Stage}\LICENSE
UninstallDisplayIcon={app}\confluence.exe
UninstallDisplayName=Confluence
SetupIconFile=..\..\crates\confluence-app\assets\confluence.ico
WizardStyle=modern dynamic
Compression=lzma2
SolidCompression=yes
OutputBaseFilename={#OutName}
; The programs hold this name while they run (confluence_client::running).
; Setup asks for them to be closed and never closes them itself: it could be
; the middle of a show.
AppMutex=ConfluenceIsRunning
CloseApplications=no
#ifdef Sign
SignTool=confluence
SignedUninstaller=yes
#endif

[Messages]
SetupAppRunningError=Confluence is running, and an update has to stop the sound.%n%nIn Confluence, open Settings, press Stop engine under Engine, and close the window. Then press OK, or Cancel to leave everything as it is.
UninstallAppRunningError=Confluence is running.%n%nIn Confluence, open Settings, press Stop engine under Engine, and close the window. Then press OK, or Cancel to keep it.

[Tasks]
Name: asio; Description: "Virtual ASIO devices, so a DAW can play into Confluence and record from it"; GroupDescription: "Drivers:"
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Stage}\confluence.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\confluence-engine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\confluence-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
; A DAW may have it loaded: then the new one takes its place at the next restart.
Source: "{#Stage}\confluence_vasio.dll"; DestDir: "{app}"; Flags: ignoreversion regserver restartreplace uninsrestartdelete; Tasks: asio
Source: "{#Stage}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\LICENSE*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Confluence"; Filename: "{app}\confluence.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Confluence"; Filename: "{app}\confluence.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\confluence.exe"; Description: "{cm:LaunchProgram,Confluence}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
{ An upgrade with the ASIO box cleared takes the drivers away again: this
  time's choice holds, not last time's. }
procedure CurStepChanged(CurStep: TSetupStep);
var
  Dll: String;
begin
  Dll := ExpandConstant('{app}\confluence_vasio.dll');
  if (CurStep = ssInstall) and (not WizardIsTaskSelected('asio')) and FileExists(Dll) then
  begin
    if not UnregisterServer(True, Dll, False) then
      Log('could not unregister ' + Dll);
    if not DeleteFile(Dll) then
      Log('could not delete ' + Dll + ': a program is using it');
  end;
end;
