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
OutputBaseFilename=rust-web-server-windows-x64-setup
UninstallDisplayIcon={app}\Rust Web Server.exe

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Rust Web Server"; Filename: "{app}\Rust Web Server.exe"

[Code]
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
