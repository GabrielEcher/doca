; Inno Setup 6 script for doca. Build with installer\build.ps1 (it passes AppVersion from Cargo.toml).

#define AppName "doca"
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
; Never change AppId: Windows uses it to recognize upgrades and the uninstaller.
AppId={{D5589D49-434E-41BE-BA3A-924430697807}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
; Per-user install (%LOCALAPPDATA%\Programs\doca): no admin prompt.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir=..\target\installer
OutputBaseFilename=doca-setup-{#AppVersion}
SetupIconFile=..\assets\doca.ico
UninstallDisplayIcon={app}\doca.exe
UninstallDisplayName={#AppName}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Closes a running doca before upgrading or uninstalling.
CloseApplications=yes

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
ptbr.StartWithWindows=Abrir o doca ao entrar no Windows
en.StartWithWindows=Open doca when I sign in to Windows

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "{cm:StartWithWindows}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\doca.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; Same AppUserModelID the app sets at startup, so Windows groups its notifications under this shortcut.
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\doca.exe"; AppUserModelID: "doca.docker-manager"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\doca.exe"; AppUserModelID: "doca.docker-manager"; Tasks: desktopicon
Name: "{userstartup}\{#AppName}"; Filename: "{app}\doca.exe"; Parameters: "--background"; Tasks: startup

[Registry]
; Created by doca on its first notification; removed on uninstall.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\doca.docker-manager"; Flags: uninsdeletekey dontcreatekey

[Run]
Filename: "{app}\doca.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
