#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist\stage-installer"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "skwd-wall-" + AppVersion + "-windows-x86_64-setup"
#endif

[Setup]
AppId={{8C9E5A3B-4F2D-4C6A-9E1B-7D3F5A2E8C14}
AppName=Skwd-wall
AppVersion={#AppVersion}
AppVerName=Skwd-wall {#AppVersion}
AppPublisher=anfsity
AppPublisherURL=https://github.com/anfsity/skwd-wall
AppSupportURL=https://github.com/anfsity/skwd-wall
AppUpdatesURL=https://github.com/anfsity/skwd-wall/releases
DefaultDirName={autopf}\skwd-wall
DefaultGroupName=Skwd-wall
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#SourceDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName=Skwd-wall
UninstallDisplayIcon={app}\skwd-wall.exe
CloseApplications=yes
CloseApplicationsFilter=skwd-wall.exe,skwd-steam.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start Skwd-wall automatically when Windows starts (minimized to system tray)"; GroupDescription: "Startup:"

[Files]
Source: "{#SourceDir}\skwd-wall.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\skwd-steam.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\steam_api64.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSING.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSES\*"; DestDir: "{app}\LICENSES"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Skwd-wall"; Filename: "{app}\skwd-wall.exe"; WorkingDir: "{app}"; Comment: "Skwd-wall GPU wallpaper manager"
Name: "{autodesktop}\Skwd-wall"; Filename: "{app}\skwd-wall.exe"; WorkingDir: "{app}"; Comment: "Skwd-wall GPU wallpaper manager"; Tasks: desktopicon

[Run]
Filename: "{app}\skwd-wall.exe"; Parameters: "--enable-autostart"; Flags: runhidden waituntilterminated; Tasks: autostart
Filename: "{app}\skwd-wall.exe"; Parameters: "--minimized"; Description: "Launch Skwd-wall (minimized to system tray)"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\skwd-wall.exe"; Parameters: "--disable-autostart"; Flags: runhidden waituntilterminated; RunOnceId: "DisableAutostart"

[Code]
procedure StopInstalledSkwdWall(const InstallDir: String);
var
  ResultCode: Integer;
  EscapedDir: String;
  PsCommand: String;
begin
  if InstallDir = '' then
    Exit;
  EscapedDir := RemoveBackslashUnlessRoot(InstallDir) + '\';
  StringChangeEx(EscapedDir, '''', '''''', True);
  PsCommand :=
    '-NoProfile -NonInteractive -WindowStyle Hidden -Command "' +
    '$dir = ''' + EscapedDir + '''; ' +
    'Get-Process -Name ''skwd-wall'',''skwd-steam'' -ErrorAction SilentlyContinue | ' +
    'Where-Object { try { $_.Path -and $_.Path.StartsWith($dir, [System.StringComparison]::OrdinalIgnoreCase) } catch { $false } } | ' +
    'Stop-Process -Force -ErrorAction SilentlyContinue"';
  Exec('powershell.exe', PsCommand, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopInstalledSkwdWall(ExpandConstant('{app}'));
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopInstalledSkwdWall(ExpandConstant('{app}'));
end;
