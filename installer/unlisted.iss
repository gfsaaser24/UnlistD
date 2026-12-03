; The Windows installer, built with Inno Setup 6 (https://jrsoftware.org/isinfo.php).
;
;   ISCC.exe /DAppVersion=0.3.15 /DPackageDir=C:\path\to\package\Unlisted /DOutputDir=C:\path\to\out installer\unlisted.iss
;
; PackageDir is the packaged folder the release zip holds: Unlisted.exe with its
; DLLs and helper programs beside it. The result is
; Unlisted-<version>-windows-x64-setup.exe in OutputDir.
;
; The install is per user: it asks for no administrator, and the folder stays
; writable, which the app's own updater needs to replace the program files.
; Uninstalling removes the shortcuts and the files this installer put there,
; and leaves the library in %APPDATA%\Unlisted alone. A file that a later
; in-app update added under a new name stays in the folder: the folder is
; never emptied wholesale, because /DIR= can point an install anywhere.

#ifndef AppVersion
  #error Pass /DAppVersion=<version>, for example /DAppVersion=0.3.15
#endif
#ifndef PackageDir
  #error Pass /DPackageDir=<the packaged Unlisted folder>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
; Names this app to Windows across versions. Never change it: a new id would
; install a second copy beside the first.
AppId={{B1A8140E-D044-464F-A8F2-43ADA76F3549}
AppName=Unlisted
AppVersion={#AppVersion}
; The app updates itself, so the name in Windows' list of apps has no version
; that would go stale.
AppVerName=Unlisted
AppPublisher=Unlisted
DefaultDirName={localappdata}\Programs\Unlisted
; An install from before the rename lives in Programs\RustTube. Install into
; the new folder instead of the one Windows remembers for this AppId.
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=Unlisted-{#AppVersion}-windows-x64-setup
SetupIconFile=..\icons\icon.ico
UninstallDisplayIcon={app}\Unlisted.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
; What the installer of the same app put there while it was called RustTube:
; its folder (always this fixed path, never one chosen with /DIR=) and its
; shortcuts. The library in %APPDATA% is moved by the app itself.
Type: filesandordirs; Name: "{localappdata}\Programs\RustTube"
Type: files; Name: "{autoprograms}\RustTube.lnk"
Type: files; Name: "{autodesktop}\RustTube.lnk"

[Files]
; README.txt explains the zip, which an installed copy is not.
Source: "{#PackageDir}\*"; DestDir: "{app}"; Excludes: "README.txt"; Flags: ignoreversion recursesubdirs
; Unlisted.exe carries no icon of its own, so the shortcuts name this one.
Source: "..\icons\icon.ico"; DestDir: "{app}"; DestName: "Unlisted.ico"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Unlisted"; Filename: "{app}\Unlisted.exe"; WorkingDir: "{app}"; IconFilename: "{app}\Unlisted.ico"
Name: "{autodesktop}\Unlisted"; Filename: "{app}\Unlisted.exe"; WorkingDir: "{app}"; IconFilename: "{app}\Unlisted.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\Unlisted.exe"; Description: "{cm:LaunchProgram,Unlisted}"; Flags: nowait postinstall skipifsilent
