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
AppId={{7A2902EE-1F0D-450C-B42E-69B474ED622A}
AppName=Rust Web Server Advanced
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Rust Web Server Advanced
DefaultGroupName=Rust Web Server Advanced
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
AppMutex=Local\RustWebServerAdvanced-7A2902EE-1F0D-450C-B42E-69B474ED622A
CloseApplications=yes
RestartApplications=no
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=desktop\rust-advanced.ico
OutputDir={#OutputDir}
#ifdef PartialUpdate
OutputBaseFilename=rust-web-server-advanced-windows-x64-partial-update
#else
OutputBaseFilename=rust-web-server-advanced-windows-x64-setup
#endif
UninstallDisplayIcon={app}\Rust Web Server Advanced.exe

[Files]
#ifdef PartialUpdate
Source: "{#PackageDir}\*"; Excludes: "\php\*,\cloudflared.exe"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#else
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\Rust Web Server Advanced"; Filename: "{app}\Rust Web Server Advanced.exe"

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

#endif

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  { Never allow even a manually selected stable installation to be overwritten. }
  if (CompareText(RemoveBackslashUnlessRoot(ExpandConstant('{app}')),
                  RemoveBackslashUnlessRoot(ExpandConstant('{localappdata}\Programs\Rust Web Server'))) = 0)
      or FileExists(AddBackslash(ExpandConstant('{app}')) + 'Rust Web Server.exe') then
  begin
    Result := 'Choose a separate directory for Rust Web Server Advanced. The stable installation must remain untouched.';
    Exit;
  end;
#ifdef PartialUpdate
  if not FileExists(AddBackslash(ExpandConstant('{app}')) + 'Rust Web Server Advanced.exe') then
    Result := 'A previous Advanced installation is required. Install the full Rust Web Server Advanced Setup instead.'
  else if not PartialRuntimeMatches then
    Result := 'Runtime files are missing or have changed. Install the full Rust Web Server Advanced Setup instead.';
#endif
end;
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Entry: String;
begin
  if CurUninstallStep = usUninstall then
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'RustWebServerAdvanced', Entry) then
      if CompareText(Entry, '"' + ExpandConstant('{app}\Rust Web Server Advanced.exe') + '" --tray') = 0 then
        RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'RustWebServerAdvanced');
end;

[Run]
Filename: "{app}\Rust Web Server Advanced.exe"; Description: "Rust Web Server Advanced uygulamasını aç"; Flags: nowait postinstall skipifsilent
