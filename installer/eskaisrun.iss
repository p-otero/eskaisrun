; Per-user installer for EskaisRun.
;
; User state (clipboard history, app index, icons) lives in
; %LOCALAPPDATA%\EskaisRun and is intentionally never removed here, so upgrades
; and reinstalls preserve history. The install directory is separate:
; %LOCALAPPDATA%\Programs\EskaisRun.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

#ifndef SourceExe
  #define SourceExe "..\target\release\eskaisrun.exe"
#endif

#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{7B1E4D2A-9C3F-4B6E-8A21-5F0D6C7E9A31}
AppName=EskaisRun
AppVersion={#AppVersion}
AppVerName=EskaisRun {#AppVersion}
AppPublisher=EskaisRun
DefaultDirName={localappdata}\Programs\EskaisRun
DefaultGroupName=EskaisRun
DisableProgramGroupPage=yes
DisableDirPage=no
PrivilegesRequired=lowest
MinVersion=10.0.17763
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
UninstallDisplayName=EskaisRun
UninstallDisplayIcon={app}\eskaisrun.exe
OutputDir={#OutputDir}
OutputBaseFilename=EskaisRun-{#AppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\crates\eskaisrun-app\assets\brand\eskais-app-icon.ico
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "startup"; Description: "Start EskaisRun when I sign in"; GroupDescription: "Startup:"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "eskaisrun.exe"; Flags: ignoreversion
Source: "..\crates\eskaisrun-app\assets\fonts\OFL.txt"; DestDir: "{app}\licenses"; DestName: "Geist-OFL.txt"; Flags: ignoreversion
Source: "..\crates\eskaisrun-app\assets\icons\LUCIDE-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{group}\EskaisRun"; Filename: "{app}\eskaisrun.exe"
Name: "{group}\Uninstall EskaisRun"; Filename: "{uninstallexe}"
Name: "{userdesktop}\EskaisRun"; Filename: "{app}\eskaisrun.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "EskaisRun"; ValueData: """{app}\eskaisrun.exe"" --startup"; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\eskaisrun.exe"; Description: "Launch EskaisRun"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RegDeleteValue(
      HKEY_CURRENT_USER,
      'Software\Microsoft\Windows\CurrentVersion\Run',
      'EskaisRun');
end;
