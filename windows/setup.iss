[Setup]
AppId=dalton-hq.Wingsuit
AppName=Wingsuit
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Wingsuit
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
OutputDir=..\build
OutputBaseFilename=Wingsuit-Setup-x64
UninstallDisplayIcon={app}\Wingsuit.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
LicenseFile=..\LICENSE

[Files]
Source: "..\build\win-x64\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\Wingsuit"; Filename: "{app}\Wingsuit.exe"

[Run]
Filename: "{app}\Wingsuit.exe"; Description: "Launch Wingsuit"; Flags: postinstall nowait skipifsilent
