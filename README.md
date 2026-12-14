# KoLauncher

面向 Minecraft Java 版的原生桌面启动器。使用 C++20、Qt 6 Widgets 和 [MultiMC 核心模块](third_party/mmc/NOTICE.md)，主要工作流是下载原版、管理独立实例、选择玩家并启动。项目独立于 Mojang、Microsoft、Prism Launcher 和 MultiMC。

## 开始使用

| 平台 | 打开方式 |
| --- | --- |
| Linux x86_64 · Ubuntu 26.04 | 在项目根目录运行 `sudo apt install ./dist/KoLauncher-Ubuntu-26.04-amd64.deb`，然后从应用菜单打开 KoLauncher |
| Windows x64 | 解压 `dist/KoLauncher-Windows-x64.zip` 并运行其中的 `KoLauncher.exe`，保留同目录的 DLL 和插件 |
| macOS · Apple Silicon 或 Intel | 在目标架构上按下文构建并打开 `build-macos/KoLauncher.app`。当前未提供经过 Apple 公证的成品 |

1. 首次打开时点击「使用微软登录」，按提示在浏览器中完成授权。也可以添加本地账号管理实例，名称限 3 到 16 位英文字母、数字或下划线。右上角的头像用于切换和新增账号。
2. 打开「版本下载」，在正式版或快照版中选择目标版本，搜索时会优先选中完全匹配项。支持从 1.19 起采用现代依赖格式的 Java 原版。点击「安装游戏」或双击版本行即可安装。
3. 从「实例库」启动。需要本机安装与该版本匹配的 Java，例如 1.21.1 使用 Java 21。程序在启动游戏时检查 JAVA_HOME、PATH 与系统常见安装目录。要固定 Java，点击右上角设置图标并选择可执行文件，清除路径即可恢复自动探测。
4. 需要多套存档时，可为同一版本再次安装实例。铅笔用于重命名，文件夹打开游戏目录，扳手校验并修复依赖。修复不会覆盖存档。游戏运行期间启动器最小化，退出游戏时恢复窗口。

## 下载与数据

- 默认优先 [BMCLAPI](https://bmclapidoc.bangbang93.com/)。可在版本下载页切换为仅使用官方源。来源设置即时写入本机。安装包不含游戏资源、Java 运行环境或账号凭据。
- 首次安装需要能取得 [Mojang 版本清单](https://piston-meta.mojang.com/mc/game/version_manifest_v2.json) 中的可信摘要。已有官方清单缓存可用于已知版本。下载器按摘要、文件大小和允许的路径校验并原子写入，镜像失败会自动回退官方。取消后重新安装会复用校验通过的完整文件。
- 数据目录可在设置中打开。Linux 通常位于 `~/.local/share/KoLauncher`，Windows 位于 `%LOCALAPPDATA%\KoLauncher`，macOS 位于 `~/Library/Application Support/KoLauncher`。
- 实例以 `instances/<标识>/instance.cfg` 和 `mmc-pack.json` 保存显示名及原版组件。每个实例有独立的 `.minecraft`，共享 `libraries`、`assets` 和 `versions`。此版只识别单个 net.minecraft 组件的原版实例，外部复制的实例需先修复本平台依赖，不实现整合包、模组加载器和旧版原生库解压。

## 微软账号

KoLauncher 已内置项目的公开客户端 ID。点击设备代码会复制短码并打开微软验证页，按提示完成[设备代码登录](https://learn.microsoft.com/zh-cn/entra/identity-platform/v2-oauth2-device-code)。密码仅在微软页面输入，启动器不会收集密码。

每次启动游戏都需要联网验证 Minecraft Java 版许可。选中本地账号时，点击「登录微软并启动」会先请求微软授权，成功后使用已验证的游戏角色。取消授权、网络异常或没有有效许可时不会启动游戏。可使用 QtKeychain 将刷新令牌保存到系统密钥环。密钥环不可用时只保留当前会话，令牌不会写入实例或 `launcher.json`。

独立发布自己的启动器时，请在 [Microsoft Entra](https://entra.microsoft.com/) 注册支持个人 Microsoft 账号的应用，打开「Authentication (Preview) → Settings → Allow public client flows」，并申请 [Minecraft Java 版游戏服务 API 审核](https://aka.ms/mce-reviewappid)。构建时用 `-DKO_CLIENT_ID=应用程序客户端ID` 指定自己的注册。获取设备代码只说明微软已识别应用，Minecraft 服务权限需要单独审核。

## 从源码构建

使用 CMake 3.22 以上、C++20 编译器、Ninja、Qt 6.4 以上的 Widgets、Network、Svg。QtKeychain 可选。构建目录与源码分开。以下命令均从项目根目录执行。

### Linux

```bash
# Ubuntu 安装原生工具链、图形插件、简体中文字体和凭据存储接口。
sudo apt install g++ cmake ninja-build qt6-base-dev qt6-svg-dev qt6-qpa-plugins qtkeychain-qt6-dev fonts-noto-cjk
# 以发布模式编译，启动时不需要任何 Node 或浏览器进程。
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
./build/kolauncher
# 仅在 Ubuntu 26.04 x86_64 上使用此打包脚本。
bash packaging/ubuntu.sh build
```

在其他 Linux 桌面发行版中可使用系统对应的 Qt 开发包编译。通过 `./build/kolauncher --profile` 可以在终端查看从进入 main 到首轮窗口绘制完成的毫秒数，不写入测量文件。

### Windows

在 MSYS2 UCRT64 环境中执行。打包脚本使用 Python 3、objdump 和 MSYS2 的 Qt 插件布局。

```bash
# 安装相同架构的 Qt、编译器及构建工具。
pacman -S --needed mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,qt6-base,qt6-svg,qtkeychain,python}
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
# 递归收集依赖并在 dist 目录生成压缩包。
python packaging/windows.py /ucrt64 build/kolauncher.exe
```

### macOS

```bash
# 使用 Homebrew 提供的原生架构依赖。
brew install cmake ninja qtbase qtsvg qtkeychain
bash packaging/macos.sh
open build-macos/KoLauncher.app
```

[macOS 工作流](.github/workflows/macos.yml) 由仓库维护者手动触发。脚本使用 macdeployqt 收集依赖并生成临时签名的应用包，未进行开发者证书签名或公证。

## 目录索引

| 文件 | 用途 |
| --- | --- |
| [Installer.cpp](src/Installer.cpp) | 下载来源、内容校验、并发队列、取消与缓存 |
| [Vanilla.cpp](src/Vanilla.cpp) | 原版依赖与启动参数、Java 探测、进程管理 |
| [Library.cpp](src/Library.cpp) | MMC 实例读写、账号与设置 |
| [Microsoft.cpp](src/Microsoft.cpp) · [SignIn.cpp](src/SignIn.cpp) | 微软认证、游戏许可验证与密钥环对接 |
| [Window.cpp](src/Window.cpp) · [Design.cpp](src/Design.cpp) | 原生窗口、列表绘制与交互 |
| [插画与标志](assets/ARTWORK.md) | 视觉资源及制作说明 |
