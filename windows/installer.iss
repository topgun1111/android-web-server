#ifndef Version
  #error Version must be supplied
#endif
#ifndef PackageDir
  #error PackageDir must be supplied
#endif
#ifndef OutputDir
  #error OutputDir must be supplied
#endif

[Setup]
AppId={{08C90EAE-CB9E-4D74-AFE7-E3547036718B}
AppName=Rust Web Server
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Rust Web Server
DefaultGroupName=Rust Web Server
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=desktop\rust.ico
OutputDir={#OutputDir}
#ifdef PartialUpdate
OutputBaseFilename=rust-web-server-windows-x64-partial-update
#else
OutputBaseFilename=rust-web-server-windows-x64-setup
#endif
UninstallDisplayIcon={app}\Rust Web Server.exe

[Files]
#ifdef PartialUpdate
Source: "{#PackageDir}\*"; Excludes: "\php\*,\cloudflared.exe"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#else
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\Rust Web Server"; Filename: "{app}\Rust Web Server.exe"

[Code]
#ifdef PartialUpdate
function RuntimeFileMatches(RelativePath, ExpectedHash: String): Boolean;
var
  FilePath: String;
begin
  Result := False;
  FilePath := AddBackslash(ExpandConstant('{app}')) + RelativePath;
  if not FileExists(FilePath) then Exit;
  try
    Result := CompareText(GetSHA256OfFile(FilePath), ExpectedHash) = 0;
  except
    Result := False;
  end;
end;

#include "partial-runtime.generated.iss"

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not PartialRuntimeMatches then
    Result := 'Runtime files are missing or have changed. Install the full Rust Web Server Setup instead.';
end;
#endif
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Entry: String;
begin
  if CurUninstallStep = usUninstall then
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'RustWebServer', Entry) then
      if CompareText(Entry, '"' + ExpandConstant('{app}\Rust Web Server.exe') + '" --tray') = 0 then
        RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'RustWebServer');
end;

[Run]
Filename: "{app}\Rust Web Server.exe"; Description: "Rust Web Server uygulamasını aç"; Flags: nowait postinstall skipifsilent
