#ifndef AppVersion
  #define AppVersion "1.1.13"
#endif
#ifndef AppExe
  #define AppExe "..\..\target\release\yamusic-rs.exe"
#endif

[Setup]
AppId={{39D93F31-D2C6-46E4-BE44-E14D2407792F}
AppName=Яндекс Музыка RS
AppVersion={#AppVersion}
AppPublisher=Яндекс Музыка RS
AppPublisherURL=https://github.com/Gol1kill/yamusic-rs-client
DefaultDirName={localappdata}\Programs\Yandex Music RS
DefaultGroupName=Яндекс Музыка RS
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\..\target\windows-installer
OutputBaseFilename=yamusic-rs-setup-x64
SetupIconFile=..\..\icons\app.ico
UninstallDisplayIcon={app}\yamusic-rs.exe
WizardStyle=modern
DisableProgramGroupPage=yes
VersionInfoVersion={#AppVersion}.0
VersionInfoProductName=Яндекс Музыка RS

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; DestName: "yamusic-rs.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

Source: "..\..\icons\material\LICENSE"; DestDir: "{app}\licenses"; DestName: "Material-Icons.txt"
Source: "..\..\icons\material\README.md"; DestDir: "{app}\licenses"; DestName: "Material-Icons.md"

[Icons]
Name: "{group}\Яндекс Музыка RS"; Filename: "{app}\yamusic-rs.exe"; WorkingDir: "{app}"; AppUserModelID: "SpolzerMod.YaMusicRS"
Name: "{userdesktop}\Яндекс Музыка RS"; Filename: "{app}\yamusic-rs.exe"; WorkingDir: "{app}"; AppUserModelID: "SpolzerMod.YaMusicRS"; Tasks: desktopicon
