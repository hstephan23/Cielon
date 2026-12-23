#ifndef AppVersion
  #error AppVersion must be defined (/DAppVersion=x.y.z)
#endif
#ifndef Arch
  #error Arch must be defined (/DArch=x86_64 or /DArch=aarch64)
#endif
#ifndef PackageDir
  #error PackageDir must be defined (/DPackageDir=<staged package directory>)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef FileVersion
  #define FileVersion AppVersion
#endif
#ifndef AppUserModelId
  #ifdef Community
    #define AppUserModelId "dev.cielon.community"
  #else
    #define AppUserModelId "dev.cielon.app"
  #endif
#endif

#ifdef Community
  #define AppIdValue "{{B8A4E61C-7F32-4C9A-9D5E-21F4B0C8E3A1}"
  #define AppDisplayName "Cielon Community"
  #define AppDirName "Cielon Community"
  #define OutputPrefix "cielon-community"
#else
  #define AppIdValue "{{4EC26754-27DF-454B-A848-09E6CB167FAB}"
  #define AppDisplayName "Cielon"
  #define AppDirName "Cielon"
  #define OutputPrefix "cielon"
#endif

#if Arch == "aarch64"
  #define ArchAllowed "arm64"
#else
  #define ArchAllowed "x64compatible"
#endif

[Setup]
AppId={#AppIdValue}
AppName={#AppDisplayName}
AppVersion={#AppVersion}
AppVerName={#AppDisplayName} {#AppVersion}
AppPublisher=Cielon
AppPublisherURL=https://cielon.dev
AppSupportURL=https://github.com/hstephan23/Cielon/issues
AppUpdatesURL=https://github.com/hstephan23/Cielon/releases
VersionInfoVersion={#FileVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\{#AppDirName}
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchAllowed}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#OutputPrefix}-{#AppVersion}-windows-{#Arch}-setup
SetupIconFile=cielon.ico
UninstallDisplayIcon={app}\cielon.exe
UninstallDisplayName={#AppDisplayName}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
; Inno Setup 6.7+ turns on Windows' RedirectionGuard for Setup, and a
; per-user Setup passes it to the cielon.exe it opens from the finish page,
; then to the engine and every agent. None of them can then follow a junction
; or symlink the user made, such as skills linked into ~/.claude/skills
; (error 448, "untrusted mount point"), and in-app updates keep it.
RedirectionGuard=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PackageDir}\cielon.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\cielon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\cielon-update.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs
#ifdef Zgx
Source: "{#PackageDir}\beta\*"; DestDir: "{app}\beta"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\{#AppDisplayName}"; Filename: "{app}\cielon.exe"; AppUserModelID: "{#AppUserModelId}"
Name: "{autodesktop}\{#AppDisplayName}"; Filename: "{app}\cielon.exe"; Tasks: desktopicon

[Registry]
#ifndef Community
Root: HKCU; Subkey: "Software\Classes\cielon"; ValueType: string; ValueName: ""; ValueData: "URL:Cielon"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\cielon"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\cielon\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\cielon.exe"",0"
Root: HKCU; Subkey: "Software\Classes\cielon\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\cielon.exe"" ""%1"""
#endif
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppUserModelId}"; ValueType: string; ValueName: "DisplayName"; ValueData: "{#AppDisplayName}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppUserModelId}"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\cielon.ico"; Flags: uninsdeletekey

[Run]
Filename: "{app}\cielon.exe"; Description: "{cm:LaunchProgram,{#AppDisplayName}}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\cielon.exe.old"
Type: files; Name: "{app}\.cielon-update-incoming.exe"
Type: files; Name: "{app}\.cielon-incoming-*"
Type: filesandordirs; Name: "{app}\.cielon-update-*"
Type: files; Name: "{app}\.cielon-completing.lock"
Type: files; Name: "{app}\cielon-version"
Type: filesandordirs; Name: "{app}\beta"
