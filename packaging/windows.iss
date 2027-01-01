; Inno Setup script: iscc /DVersion=x.y.z packaging\windows.iss
[Setup]
AppId={{6E0B7A52-3C0E-4B0B-9A57-0C2D6B2F7E11}
AppName=Packet
AppVersion={#Version}
AppPublisher=NgDotNet
AppPublisherURL=https://github.com/NgDotNet/packet
DefaultDirName={autopf}\Packet
DefaultGroupName=Packet
DisableProgramGroupPage=yes
; Installs for the current user, without an administrator prompt, unless they choose otherwise.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=packet.ico
UninstallDisplayIcon={app}\packet.exe
OutputDir=..\dist
OutputBaseFilename=Packet-{#Version}-windows-x64-setup
WizardStyle=modern
; The app and CLI share most of their code; a window over both files stores it once.
Compression=lzma2/ultra64
SolidCompression=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\target\release\packet.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\packet-cli.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Packet"; Filename: "{app}\packet.exe"
Name: "{autodesktop}\Packet"; Filename: "{app}\packet.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\packet.exe"; Description: "{cm:LaunchProgram,Packet}"; Flags: nowait postinstall skipifsilent
