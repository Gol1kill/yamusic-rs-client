#ifndef AppVersion
  #define AppVersion "1.1.12"
#endif
#ifndef AppExe
  #define AppExe "..\..\target\release\yamusic-rs.exe"
#endif

[Setup]
AppId={{39D93F31-D2C6-46E4-BE44-E14D2407792F}
AppName=Яндекс Музыка RS
AppVersion={#AppVersion}
AppPublisher=Gol1kill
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

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; DestName: "yamusic-rs.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

[Icons]
Name: "{group}\Яндекс Музыка RS"; Filename: "{app}\yamusic-rs.exe"; WorkingDir: "{app}"
