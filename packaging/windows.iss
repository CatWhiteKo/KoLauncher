; 由 windows.py 将安装脚本、图标和本次发布的文件快照放入独立的暂存目录。
; 版本号通过 ISCC 的 /DKoVersion 传入，缺少版本时禁止生成无版本的安装程序。
#ifndef KoVersion
  #error KoVersion is required
#endif

[Setup]
; 应用标识跨版本保持不变，覆盖安装沿用上一次的安装路径和卸载入口。
AppId=org.kolauncher.desktop
AppName=KoLauncher
AppVersion={#KoVersion}
VersionInfoVersion={#KoVersion}.0
AppPublisher=KoLauncher
AppPublisherURL=https://github.com/CatWhiteKo/KoLauncher
AppUpdatesURL=https://github.com/CatWhiteKo/KoLauncher/releases/latest

; 启动器在主程序旁保存实例和配置，默认安装到当前用户可写的位置，无需管理员权限。
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={localappdata}\Programs\KoLauncher
; 目录页承担全部安装选项，更新安装也明确显示原目录，沿用原有任务和路径校验。
DisableWelcomePage=yes
DisableDirPage=no
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=no
UninstallDisplayIcon={app}\KoLauncher.exe

; 输出与脚本同级，避免安装程序本身成为下一轮的安装内容。
OutputDir=.
OutputBaseFilename=KoLauncher-{#KoVersion}-Windows-x86_64-Setup
SetupIconFile=ko.ico
WizardStyle=classic
Compression=lzma2
SolidCompression=yes

[Tasks]
; 桌面图标由用户选择，开始菜单入口始终创建。
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; 仅图形安装时解压到安装器的私有临时目录，静默安装无需加载图形资源。
Source: "starlight.png"; Flags: dontcopy
Source: "ko.ico"; Flags: dontcopy
; 只安装快照的顶层文件。卸载按安装日志逐项移除程序文件，保留游戏数据、配置和 Java。
Source: "KoLauncher\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\KoLauncher"; Filename: "{app}\KoLauncher.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\KoLauncher"; Filename: "{app}\KoLauncher.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
; 交互安装由用户勾选；只有应用内更新明确传入标识时才在静默安装成功后恢复启动器。
Filename: "{app}\KoLauncher.exe"; Description: "{cm:LaunchProgram,KoLauncher}"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\KoLauncher.exe"; WorkingDir: "{app}"; Flags: nowait skipifnotsilent runasoriginaluser; Check: RelaunchAfterUpdate

[Code]
#include "wizard.iss"

function RelaunchAfterUpdate: Boolean;
begin
  Result := ExpandConstant('{param:KOUPDATE|0}') = '1';
end;
