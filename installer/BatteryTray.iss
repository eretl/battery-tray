; Battery Tray setup (Inno Setup 6). Built by CI:
;   iscc /DAppVersion=1.2.3 /DSourceExe=path\to\BatteryTray.exe installer\BatteryTray.iss
; Installs per user (no administrator rights) to %LOCALAPPDATA%\Programs\Battery Tray.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\battery-tray.exe"
#endif

[Setup]
AppId={{6E4B2D71-3F0A-4C8E-9B57-BA77E7F1A3C2}
AppName=Battery Tray
AppVersion={#AppVersion}
AppVerName=Battery Tray {#AppVersion}
AppPublisher=Battery Tray
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Battery Tray
DefaultGroupName=Battery Tray
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=..\dist
OutputBaseFilename=BatteryTray-{#AppVersion}-setup
SetupIconFile=..\assets\app.ico
UninstallDisplayIcon={app}\BatteryTray.exe
UninstallDisplayName=Battery Tray
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running copy before replacing it (Restart Manager), restart it afterwards.
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "cs"; MessagesFile: "compiler:Languages\Czech.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"

[Tasks]
Name: "startup"; Description: "{cm:AutoStartProgram,Battery Tray}"; GroupDescription: "{cm:AutoStartProgramGroupDescription}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "BatteryTray.exe"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Battery Tray"; Filename: "{app}\BatteryTray.exe"; AppUserModelID: "BatteryTray"
Name: "{autodesktop}\Battery Tray"; Filename: "{app}\BatteryTray.exe"; Tasks: desktopicon

[Registry]
; Same value the app's own "Start with Windows" switch writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "BatteryTray"; ValueData: """{app}\BatteryTray.exe"""; Tasks: startup
; Notification identity the app registers at startup.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\BatteryTray"; Flags: uninsdeletekey dontcreatekey

[Run]
Filename: "{app}\BatteryTray.exe"; Description: "{cm:LaunchProgram,Battery Tray}"; Flags: nowait postinstall skipifsilent
; The app's updater runs the setup silently with /UPDATE=1: start the new version afterwards.
Filename: "{app}\BatteryTray.exe"; Flags: nowait; Check: IsAppUpdate

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM BatteryTray.exe"; Flags: runhidden; RunOnceId: "StopApp"

[Code]
function IsAppUpdate: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // The app can turn on "Start with Windows" itself: remove that entry too. Settings
  // (HKCU\Software\BatteryTray) and battery history are kept for a reinstall.
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'BatteryTray');
end;
