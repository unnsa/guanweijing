; 观微镜 · 安装包脚本
; 运行 build_sale.ps1 自动构建；也可在 rust/xj_render_poc/sale 目录手动执行：
;   ISCC.exe installer_sale.iss
; 输入源：sale\dist\观微镜\

#define MyAppName "观微镜"
#define MyAppExeName "观微镜.exe"
#define MyAppVersion "2.1.5"
#define MyAppPublisher "观微镜"
#define MyAppURL ""
; 独立 AppId：与开发版安装信息分开
#define MyAppId "{{C4E8B1D2-7A3F-4E69-9B52-1D8C6F0A7E43}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DisableProgramGroupPage=yes
OutputDir=dist
OutputBaseFilename=观微镜_安装版_v{#MyAppVersion}
SetupIconFile=dist\观微镜\app_icon.ico
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
PrivilegesRequired=admin
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} {#MyAppVersion}
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "快捷方式："; Flags: unchecked

[Files]
Source: "dist\观微镜\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "dist\观微镜\app_icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "dist\观微镜\assets\*"; DestDir: "{app}\assets"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "dist\观微镜\tools\*"; DestDir: "{app}\tools"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"; Tasks: desktopicon

[InstallDelete]
Type: filesandordirs; Name: "{app}\_internal"
Type: files; Name: "{app}\config.factory.json"

[Run]
Filename: "{sys}\sc.exe"; Parameters: "create XuanJianSensor binPath= ""{app}\tools\sensor\观微镜传感器.exe"" start= auto obj= LocalSystem DisplayName= ""观微镜传感器"""; Flags: runhidden waituntilterminated; StatusMsg: "正在注册传感器服务..."; Check: SensorMissing
Filename: "{sys}\sc.exe"; Parameters: "start XuanJianSensor"; Flags: runhidden waituntilterminated; StatusMsg: "正在启动传感器服务..."
Filename: "{sys}\sc.exe"; Parameters: "failure XuanJianSensor reset= 0 actions= restart/5000/restart/5000/restart/5000"; Flags: runhidden waituntilterminated
Filename: "{cmd}"; Parameters: "/c schtasks /Delete /TN ""HUD Sensor"" /F >nul 2>&1"; Flags: runhidden; Check: IsAdmin
Filename: "{cmd}"; Parameters: "/c reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v XuanJian /f >nul 2>&1"; Flags: runhidden; Check: IsAdmin
Filename: "{app}\{#MyAppExeName}"; Description: "立即运行观微镜"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\sc.exe"; Parameters: "stop XuanJianSensor"; Flags: runhidden waituntilterminated; RunOnceId: "StopSensor"
Filename: "{sys}\sc.exe"; Parameters: "delete XuanJianSensor"; Flags: runhidden waituntilterminated; RunOnceId: "DeleteSensor"
Filename: "{cmd}"; Parameters: "/c reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v GuanWeiJing /f >nul 2>&1"; Flags: runhidden; RunOnceId: "DelAutostart"
Filename: "{cmd}"; Parameters: "/c reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v XuanJian /f >nul 2>&1"; Flags: runhidden; RunOnceId: "DelOldAutostart"

[Code]
function IsAdmin(): Boolean;
begin
  Result := IsAdminInstallMode;
end;

function SensorMissing: Boolean;
var R: Integer;
begin
  Exec(ExpandConstant('{sys}\sc.exe'), 'query XuanJianSensor', '', SW_HIDE, ewWaitUntilTerminated, R);
  Result := (R <> 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var R: Integer;
begin
  Exec(ExpandConstant('{sys}\sc.exe'), 'stop XuanJianSensor', '', SW_HIDE, ewWaitUntilTerminated, R);
  Sleep(1500);
  Exec(ExpandConstant('{sys}\sc.exe'), 'delete XuanJianSensor', '', SW_HIDE, ewWaitUntilTerminated, R);
  Result := '';
end;