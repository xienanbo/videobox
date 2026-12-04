#define MyAppName "VideoBox"
; 发布脚本用 ISCC /DMyAppVersion=x.y.z 覆盖；直接编译时用下面的默认值
#ifndef MyAppVersion
  #define MyAppVersion "1.0.0"
#endif
#define MyAppPublisher "xienanbo"
#define MyAppURL "https://github.com/xienanbo/videobox"
#define MyAppExeName "videobox.exe"

[Setup]
AppId={{B7C3F0A2-5D4E-4F61-9A2B-3C4D5E6F7A8B}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\VideoBox
DefaultGroupName=VideoBox
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=VideoBox-Setup-{#MyAppVersion}
SetupIconFile=..\assets\VideoBox.ico
UninstallDisplayIcon={app}\VideoBox.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 静默升级时由 VideoBox 先退出，助手等待互斥量释放后再启动安装器
AppMutex=VideoBox_SingleInstance
CloseApplications=yes
RestartApplications=no
VersionInfoVersion={#MyAppVersion}.0
VersionInfoDescription=VideoBox Setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional tasks:"; Flags: checkedonce

[Files]
Source: "..\target\release\videobox.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\VideoBox.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\VideoBox"; Filename: "{app}\videobox.exe"; IconFilename: "{app}\VideoBox.ico"
Name: "{autodesktop}\VideoBox"; Filename: "{app}\videobox.exe"; IconFilename: "{app}\VideoBox.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\videobox.exe"; Description: "Launch VideoBox"; Flags: nowait postinstall skipifsilent

[Code]
function WebView2Installed: Boolean;
begin
  Result :=
    RegValueExists(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv') or
    RegValueExists(HKLM, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv') or
    RegValueExists(HKCU, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv');
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  if not WebView2Installed then
    MsgBox('VideoBox needs the Microsoft WebView2 Runtime. Windows 11 includes it. If VideoBox does not start, install WebView2 from https://developer.microsoft.com/microsoft-edge/webview2/', mbInformation, MB_OK);
end;
