# KoLauncher

KoLauncher 是面向 Minecraft Java 版的原生桌面启动器，支持 Windows、Linux 和 macOS。每个实例独立保存存档、模组和配置，不同实例可以同时运行。

## 快速上手

1. **登录**。使用微软账号在浏览器中授权，或选择「离线登录」创建本地角色。微软账号每次启动游戏时都需要联网验证许可。
2. **添加实例**。在「添加实例 → 游戏下载」选择 1.19 起的正式版或快照，点击「安装游戏」，再选择纯原版、Fabric、Quilt、Forge 或 NeoForge。
3. **启动游戏**。在「实例库」选中实例并启动。缺少兼容的 Java 时，可按提示选择本机安装或下载。内存、JVM 参数和 Java 版本都可以按实例单独设置。

## 整合包与模组

在「添加实例」浏览整合包介绍和版本。可从 Modrinth、FTB 和已接入服务的 CurseForge 安装，也可拖入 CurseForge ZIP，或导入已由 ATLauncher 安装的实例目录。

点击实例的拼图图标，从 Modrinth 或 CurseForge 下载模组。启动器会校验并复用已有的兼容依赖。退出该实例的游戏后，在「已安装」中管理模组。

| 操作 | 范围 |
| --- | --- |
| 多选 | 点击方框或名称，按住 Shift 连选，Ctrl+A 全选当前筛选结果，Esc 清空选择 |
| 启用、禁用、删除 | 只处理选中的文件，删除前可核对清单，确认后移到系统回收站 |
| 全部更新 | 检查整个实例，包括已禁用和当前筛选结果之外的模组，更新后保留原开关状态 |

## 实例与数据

- 点击终端图标查看实时日志，可按实例切换、筛选和复制。
- 点击扳手修复游戏和加载器依赖，存档与模组保持原样。**删除实例会将整个目录连同存档移到回收站。**
- 在设置中打开数据目录。备份单个实例时，复制完整的 `instances/<实例名称>` 文件夹。

## 从源码构建

桌面端使用 Rust、egui 和 wgpu。CMake 先编译 [MultiMC 核心模块](third_party/mmc/NOTICE.md)，再调用 Cargo 构建启动器。需要稳定版 Rust、CMake 3.22+、Ninja、C++20 编译器和 Qt Core 6.4+。

### Windows x64

安装 Rust MSVC 工具链和 Visual Studio C++ 生成工具。在 MSYS2 UCRT64 中安装 `mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,qt6-base}`，将 UCRT64 的 `bin` 加入 PATH。在仓库根目录用 Git Bash 执行，已有 CMake 缓存时可跳过配置步骤。

```bash
export PATH="$PWD/build-windows/ucrt64/bin:$PATH"
cmake -S . -B build-windows/native -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$PWD/out"
cmake --build build-windows/native --parallel
./out/kolauncher.exe
```

### Linux（Ubuntu）

```bash
sudo apt install g++ cmake ninja-build pkg-config qt6-base-dev libdbus-1-dev \
  libxkbcommon0 libvulkan1 fonts-noto-cjk ca-certificates xdg-desktop-portal xdg-utils
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
./build/kolauncher
```

### macOS

安装 Xcode 命令行工具和 Homebrew 后执行。

```bash
brew install cmake ninja qtbase
cmake -S . -B build-macos -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_PREFIX_PATH="$(brew --prefix qtbase)"
cmake --build build-macos --parallel
./build-macos/kolauncher
```

## 维护者配置

- 自行发布时，通过 `-DKO_CLIENT_ID=应用程序客户端ID` 指定自己的微软应用，注册桌面回调地址 `http://localhost` 并[申请 Minecraft 服务权限](https://aka.ms/mce-reviewappid)。
- CurseForge 在线目录需要单独部署 [Cloudflare Worker](server/curseforge/README.md)。构建桌面端时用 `-DKO_CURSEFORGE_PROXY_URL=https://worker.example.com` 指定公开地址，项目密钥只保存在服务端。

## 项目说明

山谷、飞艇和工坊插画由 AI 生成，启动器标志和界面图标由项目自绘。KoLauncher 独立于 Mojang、Microsoft、MultiMC、Prism Launcher 和各整合包平台。
