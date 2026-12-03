; The Windows installer, built with Inno Setup 6 (https://jrsoftware.org/isinfo.php).
;
;   ISCC.exe /DAppVersion=0.3.15 /DPackageDir=C:\path\to\package\UnlistD /DOutputDir=C:\path\to\out installer\unlistd.iss
;
; PackageDir is the packaged folder the release zip holds: UnlistD.exe with its
; DLLs and helper programs beside it. The result is
; UnlistD-<version>-windows-x64-setup.exe in OutputDir.
;
; The install is per user: it asks for no administrator, and the folder stays
; writable, which the app's own updater needs to replace the program files.
; Uninstalling removes the shortcuts and the files this installer put there,
; and leaves the library in %APPDATA%\UnlistD alone. A file that a later
; in-app update added under a new name stays in the folder: the folder is
; never emptied wholesale, because /DIR= can point an install anywhere.

#ifndef AppVersion
  #error Pass /DAppVersion=<version>, for example /DAppVersion=0.3.15
#endif
#ifndef PackageDir
  #error Pass /DPackageDir=<the packaged UnlistD folder>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
; Names this app to Windows across versions. Never change it: a new id would
; install a second copy beside the first.
AppId={{B1A8140E-D044-464F-A8F2-43ADA76F3549}
AppName=UnlistD
AppVersion={#AppVersion}
; The app updates itself, so the name in Windows' list of apps has no version
; that would go stale.
AppVerName=UnlistD
AppPublisher=UnlistD
DefaultDirName={localappdata}\Programs\UnlistD
; An install from before the rename lives in Programs\RustTube. Install into
; the new folder instead of the one Windows remembers for this AppId. The old
; folder and its shortcuts are left for the user to delete.
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=UnlistD-{#AppVersion}-windows-x64-setup
SetupIconFile=..\icons\icon.ico
UninstallDisplayIcon={app}\UnlistD.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; README.txt explains the zip, which an installed copy is not.
Source: "{#PackageDir}\*"; DestDir: "{app}"; Excludes: "README.txt"; Flags: ignoreversion recursesubdirs
; UnlistD.exe carries no icon of its own, so the shortcuts name this one.
Source: "..\icons\icon.ico"; DestDir: "{app}"; DestName: "UnlistD.ico"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\UnlistD"; Filename: "{app}\UnlistD.exe"; WorkingDir: "{app}"; IconFilename: "{app}\UnlistD.ico"
Name: "{autodesktop}\UnlistD"; Filename: "{app}\UnlistD.exe"; WorkingDir: "{app}"; IconFilename: "{app}\UnlistD.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\UnlistD.exe"; Description: "{cm:LaunchProgram,UnlistD}"; Flags: nowait postinstall skipifsilent
