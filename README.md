# KoLauncher

面向 Minecraft Java 版的原生桌面启动器。使用 C++20、Qt 6 Widgets 和 [MultiMC 核心模块](third_party/mmc/NOTICE.md)，支持原版下载、独立实例管理、CurseForge 内容安装和微软账号验证。项目独立于 Mojang、Microsoft、CurseForge、Prism Launcher 和 MultiMC。

## 开始使用

| 平台 | 打开方式 |
| --- | --- |
| Linux x86_64 · Ubuntu 26.04 | 在项目根目录运行 `sudo apt install ./dist/KoLauncher-Ubuntu-26.04-amd64.deb`，然后从应用菜单打开 KoLauncher |
| Windows x64 | 解压 `dist/KoLauncher-Windows-x64.zip` 并运行其中的 `KoLauncher.exe`，保留同目录的 DLL 和插件 |
| macOS · Apple Silicon 或 Intel | 在目标架构上按下文构建并打开 `build-macos/KoLauncher.app`。当前未提供经过 Apple 公证的成品 |

主窗口使用无边框布局。拖动顶部或插画空白处移动窗口，双击可最大化或还原。拖动窗口边缘或四角可调整大小。

1. 首次打开时点击「使用微软登录」，按提示在浏览器中完成授权。也可以添加本地账号管理实例，名称限 3 到 16 位英文字母、数字或下划线。右上角的头像用于切换和新增账号。
2. 打开「版本下载」，在正式版或快照版中选择目标版本，搜索时会优先选中完全匹配项。支持从 1.19 起采用现代依赖格式的 Java 原版。点击「安装游戏」或双击版本行即可安装。
3. 从「实例库」启动。需要本机安装与该版本匹配的 Java，例如 1.21.1 使用 Java 21。程序在启动游戏时检查 JAVA_HOME、PATH 与系统常见安装目录。要固定 Java，点击右上角设置图标并选择可执行文件，清除路径即可恢复自动探测。
4. 需要多套存档时，可为同一版本再次安装实例。铅笔用于重命名，文件夹打开游戏目录，扳手校验并修复依赖。修复不会覆盖存档。游戏运行期间启动器最小化，退出游戏时恢复窗口。

### 后台下载

安装或修复期间，窗口底部显示当前任务、进度和取消图标。可以切换实例库、版本下载和 CurseForge，继续搜索、刷新列表、管理账号或调整设置。切换下载源只影响后续任务。离开原页面后，完成提示会在底部短暂显示，当前页面保持不变。

同一时间只执行一个安装、修复或导入任务。其他已安装的实例仍可启动。更新模组时，目标实例需等更新完成。修复游戏文件时，共用该版本的实例也需等待。整合包进入最后的文件写入阶段后，取消图标会隐藏。

## CurseForge

### 申请与配置 API Key

1. 打开顶部「CurseForge」，点击底部「申请密钥」进入[第三方开发者申请表](https://forms.monday.com/forms/dce5ccb7afda9a1c21dab1a1aa1d84eb?r=use1)。按[官方申请说明](https://support.curseforge.com/support/solutions/articles/9000208346-about-the-curseforge-api-and-how-to-apply-for-a-key)填写联系方式、项目名称、链接、用途和预计请求量，阅读并同意条款。KoLauncher 的项目链接为 <https://github.com/CatWhiteKo/KoLauncher>。
2. 提交后等待 Overwolf 审核，通过后留意申请邮箱。该权限与微软登录、Minecraft Java API 审核相互独立。
3. 在 CurseForge 页面底部粘贴密钥，按回车或移开焦点即可使用。QtKeychain 会尝试保存到系统密钥环，无法安全保存时仅本次运行有效。如果启动进程已设置环境变量 `CURSEFORGE_API_KEY`，页面只使用该变量。请勿把密钥写进源码、安装包、截图或公开仓库。

项目用途可参考以下描述。预计用量请根据实际情况填写。

> KoLauncher is an open-source desktop launcher for Minecraft Java Edition. Users can search for mods, resource packs, shaders and modpacks, select compatible files, and import CurseForge modpack manifests. The launcher uses the official API, respects author distribution settings, links back to project pages, batches manifest lookups and reuses verified local downloads. It does not rehost files.

### 安装内容

| 内容 | 操作 |
| --- | --- |
| 模组 | 先选目标实例。原版实例需选择加载器，已安装加载器的实例按现有配置筛选。点击项目再选择具体文件，启动器会解析必需的模组依赖。 |
| 资源包、光影 | 选择实例和文件，分别安装到 `resourcepacks` 和 `shaderpacks`。在游戏内启用，光影需要兼容的渲染模组。 |
| 在线整合包 | 按需筛选 Minecraft 版本和加载器，选择整合包版本，下载并预览清单，确认后创建独立实例。可选择是否一并安装清单中的可选文件。 |
| 本地整合包 | 将 CurseForge 导出的 ZIP 拖入主窗口，或在 CurseForge 页选择文件。支持根目录含 `manifest.json` 的 `minecraftModpack` v1 格式，按清单导入 `overrides`。 |

没有 API Key 时也能预览本地 ZIP。清单中选中的远程文件需要通过 API 按项目和文件编号精确下载。仅含本地内容的包可以直接导入，首次获取游戏文件和加载器仍需联网。ZIP 上限 2 GiB，单个解压文件上限 512 MiB，总解压大小上限 4 GiB。

整合包沿用原版安装器的游戏版本范围，支持 Fabric、Quilt、Forge 和 NeoForge 的现代客户端配置。加载器需提供与游戏匹配的官方版本，Forge 和 NeoForge 安装阶段即需可用的 Java。只安装可信来源的包和模组。每次启动仍需通过微软登录和正版验证。

下载使用 [CurseForge REST API](https://docs.curseforge.com/rest-api/) 和官方提供的地址，核对文件大小和 SHA-1。[作者限制第三方分发](https://support.curseforge.com/support/solutions/articles/9000207877)或文件不可用时会停止安装并提供原站入口。已有其他版本或同名文件内容冲突时，请先到实例目录核对并移出冲突文件。

## 下载与数据

- 默认优先 [BMCLAPI](https://bmclapidoc.bangbang93.com/)。可在版本下载页切换为仅使用官方源。来源设置即时写入本机。安装包不含游戏资源、Java 运行环境或账号凭据。
- 首次安装需要能取得 [Mojang 版本清单](https://piston-meta.mojang.com/mc/game/version_manifest_v2.json) 中的可信摘要。已有官方清单缓存可用于已知版本。下载器按摘要、文件大小和允许的路径校验并原子写入，镜像失败会自动回退官方。取消后重新安装会复用校验通过的完整文件。
- 数据目录可在设置中打开。Linux 通常位于 `~/.local/share/KoLauncher`，Windows 位于 `%LOCALAPPDATA%\KoLauncher`，macOS 位于 `~/Library/Application Support/KoLauncher`。
- 实例以 `instances/<标识>/instance.cfg` 和 `mmc-pack.json` 保存显示名、游戏版本及加载器组件。每个实例有独立的 `.minecraft`，共享 `libraries`、`assets` 和 `versions`。加载器配置和安装记录分别存入实例的 `loader.json` 和 `curseforge.json`。修复原版依赖不会重新下载模组。

## 微软账号

KoLauncher 已内置项目的公开客户端 ID。密码仅在微软登录页输入。需要重新打开网页时，可点击「打开浏览器」继续当前授权。

- **使用微软登录** 默认通过系统浏览器完成[授权码登录（PKCE）](https://learn.microsoft.com/zh-cn/entra/identity-platform/v2-oauth2-auth-code-flow)。在同一台电脑上选择账号并授权，启动器会自动接收回调，无需复制或粘贴设备码。等待超过 10 分钟、取消或切换方式后，本次回调失效。
- **使用设备码登录** 适合跨设备验证，也可在浏览器登录未完成时直接切换。启动器会先把短码复制到剪贴板，再打开微软验证页。点击短码可再次复制。[微软设备码接口](https://learn.microsoft.com/zh-cn/entra/identity-platform/v2-oauth2-device-code)目前不提供预填链接，请在网页中粘贴短码并继续。

每次启动游戏都需要联网验证 Minecraft Java 版许可。选中本地账号时，点击「登录微软并启动」会先请求微软授权，成功后使用已验证的游戏角色。取消授权、网络异常或没有有效许可时不会启动游戏。可使用 QtKeychain 将刷新令牌保存到系统密钥环。密钥环不可用时只保留当前会话，令牌不会写入实例或 `launcher.json`。

### 维护者配置

1. 在 [Microsoft Entra](https://entra.microsoft.com/) 的「应用注册」中选择 KoLauncher，确认应用支持个人 Microsoft 账号。
2. 打开「Authentication (Preview) → Redirect URI configuration」，在「移动和桌面应用程序」平台添加 `http://localhost` 并保存。若尚未添加该平台，先选择「添加重定向 URI」或「添加平台」。按[微软回环地址规则](https://learn.microsoft.com/zh-cn/entra/identity-platform/reply-url#localhost-exceptions)注册时无需指定端口，启动器每次授权仅在本机临时监听随机端口。若看到 AADSTS50011，先核对平台和回调地址。
3. 保持「Settings → Allow public client flows」开启以支持设备码登录。客户端无需密钥。Minecraft 游戏服务权限仍需[单独申请审核](https://aka.ms/mce-reviewappid)。

如果登录 Minecraft 时出现 HTTP 403，说明微软和 Xbox 授权已完成，启动器尚未检查游戏许可。只有错误提示明确指向应用注册时，才需要优先核对申请表和构建时使用的客户端 ID。[Mojang 会人工审核新应用](https://help.minecraft.net/hc/en-us/articles/16254801392141)，提交后请留意申请时填写的联系邮箱。浏览器和设备码使用同一客户端 ID，获准后可直接重新登录。

独立发布自己的启动器时，请注册自己的应用，并在构建时用 `-DKO_CLIENT_ID=应用程序客户端ID` 指定该注册。

## 从源码构建

使用 CMake 3.22 以上、C++20 编译器、Ninja、libarchive、Qt 6.4 以上的 Widgets、Network、Svg。QtKeychain 可选。构建目录与源码分开。以下命令均从项目根目录执行。

### Linux

```bash
# Ubuntu 安装原生工具链、图形插件、简体中文字体和凭据存储接口。
sudo apt install g++ cmake ninja-build libarchive-dev qt6-base-dev qt6-svg-dev qt6-qpa-plugins qtkeychain-qt6-dev fonts-noto-cjk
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
pacman -S --needed mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,libarchive,qt6-base,qt6-svg,qtkeychain,python}
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
# 递归收集依赖并在 dist 目录生成压缩包。
python packaging/windows.py /ucrt64 build/kolauncher.exe
```

### macOS

```bash
# 使用 Homebrew 提供的原生架构依赖。
brew install cmake ninja libarchive qtbase qtsvg qtkeychain
bash packaging/macos.sh
open build-macos/KoLauncher.app
```

[macOS 工作流](.github/workflows/macos.yml) 由仓库维护者手动触发。脚本使用 macdeployqt 收集依赖并生成临时签名的应用包，未进行开发者证书签名或公证。

## 目录索引

| 文件 | 用途 |
| --- | --- |
| [Installer.cpp](src/Installer.cpp) | 下载来源、内容校验、并发队列、取消与缓存 |
| [CursePage.cpp](src/CursePage.cpp) · [CurseKey.cpp](src/CurseKey.cpp) | CurseForge 资源浏览、本地密钥与导入交互 |
| [CurseForge.cpp](src/CurseForge.cpp) · [CursePack.cpp](src/CursePack.cpp) | 官方 API、文件校验、依赖解析与 ZIP 导入 |
| [ModLoader.cpp](src/ModLoader.cpp) · [ForgeLoader.cpp](src/ForgeLoader.cpp) | 加载器下载、安装与启动参数 |
| [Vanilla.cpp](src/Vanilla.cpp) | 原版依赖与启动参数、Java 探测、进程管理 |
| [Library.cpp](src/Library.cpp) | MMC 实例读写、账号与设置 |
| [Microsoft.cpp](src/Microsoft.cpp) · [LoginCallback.cpp](src/LoginCallback.cpp) · [SignIn.cpp](src/SignIn.cpp) | 浏览器授权与本机回调、设备码登录、游戏许可验证与密钥环对接 |
| [Window.cpp](src/Window.cpp) · [Design.cpp](src/Design.cpp) | 原生窗口、列表绘制与交互 |
| [插画与标志](assets/ARTWORK.md) | 视觉资源及制作说明 |
