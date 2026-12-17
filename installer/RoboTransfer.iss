; Script Inno Setup per RoboTransfer.
; Compilare con scripts\build-setup.ps1 (passa AppVersion e AppVersion4).

#ifndef AppVersion
  #define AppVersion "0.1.5"
#endif
#ifndef AppVersion4
  #define AppVersion4 "0.1.5.0"
#endif

[Setup]
AppId={{8F4E2D1A-6C3B-4F7E-9A5D-1B2C3D4E5F60}
AppName=RoboTransfer
AppVersion={#AppVersion}
AppVerName=RoboTransfer {#AppVersion}
AppPublisher=Norman
AppComments=Copia e spostamento file con Robocopy, verifica BLAKE3 e finestra di trasferimento moderna
DefaultDirName={autopf}\RoboTransfer
DefaultGroupName=RoboTransfer
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=RoboTransfer-Setup-{#AppVersion}
SetupIconFile=..\assets\robotransfer.ico
UninstallDisplayIcon={app}\RoboTransfer.exe
UninstallDisplayName=RoboTransfer
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
VersionInfoVersion={#AppVersion4}
VersionInfoProductName=RoboTransfer
VersionInfoProductVersion={#AppVersion4}
VersionInfoCompany=Norman
VersionInfoDescription=RoboTransfer Setup
VersionInfoCopyright=MIT License

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"

[CustomMessages]
english.VerbCopy=Copy with RoboTransfer
english.VerbCut=Cut with RoboTransfer
english.VerbPaste=Paste with RoboTransfer
english.AdditionalTasks=Shortcuts and startup
english.DesktopIcon=Create a desktop shortcut
english.AutoStart=Start RoboTransfer when Windows starts (background notification area icon)
english.LaunchTray=Launch the RoboTransfer icon in the notification area
italian.VerbCopy=Copia con RoboTransfer
italian.VerbCut=Taglia con RoboTransfer
italian.VerbPaste=Incolla con RoboTransfer
italian.AdditionalTasks=Collegamenti e avvio automatico
italian.DesktopIcon=Crea un collegamento sul desktop
italian.AutoStart=Avvia RoboTransfer all'avvio di Windows (icona in background nell'area di notifica)
italian.LaunchTray=Avvia l'icona di RoboTransfer nell'area di notifica

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:AdditionalTasks}"; Flags: unchecked
Name: "autostart"; Description: "{cm:AutoStart}"; GroupDescription: "{cm:AdditionalTasks}"

[Files]
Source: "..\dist\RoboTransfer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\rt.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\RoboTransfer"; Filename: "{app}\RoboTransfer.exe"; Comment: "RoboTransfer"
Name: "{autodesktop}\RoboTransfer"; Filename: "{app}\RoboTransfer.exe"; Tasks: desktopicon

[Registry]
; Avvio automatico in background con Windows (letto anche dalla finestra Impostazioni).
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "RoboTransfer"; ValueData: """{app}\RoboTransfer.exe"" tray"; Tasks: autostart; Flags: uninsdeletevalue

; Verbi di Esplora file: Copia con RoboTransfer
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbCopy}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Copy\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" shell-copy ""%1"""
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbCopy}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Copy"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Copy\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" shell-copy ""%1"""

; Verbi di Esplora file: Taglia con RoboTransfer
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbCut}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"
Root: HKCU; Subkey: "Software\Classes\*\shell\RoboTransfer.Cut\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" shell-cut ""%1"""
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbCut}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Cut"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Cut\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" shell-cut ""%1"""

; Verbi di Esplora file: Incolla con RoboTransfer
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbPaste}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\RoboTransfer.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" paste ""%V"""
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbPaste}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Single"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RoboTransfer.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" paste ""%V"""
Root: HKCU; Subkey: "Software\Classes\DesktopBackground\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbPaste}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\DesktopBackground\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\DesktopBackground\shell\RoboTransfer.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" paste ""%V"""
Root: HKCU; Subkey: "Software\Classes\Drive\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MUIVerb"; ValueData: "{cm:VerbPaste}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Drive\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\RoboTransfer.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Drive\shell\RoboTransfer.Paste"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Single"
Root: HKCU; Subkey: "Software\Classes\Drive\shell\RoboTransfer.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\RoboTransfer.exe"" paste ""%V"""

[Run]
Filename: "{app}\RoboTransfer.exe"; Parameters: "tray"; Description: "{cm:LaunchTray}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM RoboTransfer.exe /F"; Flags: runhidden waituntilterminated; RunOnceId: "StopRoboTransfer"

[UninstallDelete]
; Un'installazione pulita deve ripartire con i valori predefiniti (come uninstall.ps1).
Type: filesandordirs; Name: "{localappdata}\RoboTransfer"
