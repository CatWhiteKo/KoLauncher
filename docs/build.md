# KoLauncher 构建与发布

[返回首页](../README.md) · [使用指南](guide.md)

## 从源码构建

桌面端使用 Rust 和 egui。Windows 通过 winit 和 GDI 分区绘制，Linux 和 macOS 使用 eframe 和 wgpu。实例配置、组件清单、Maven 路径、依赖规则和摘要校验由 [Rust 模块](../src/mmc.rs) 直接编入主程序，无需单独分发 MMC 动态库或 Qt。可使用稳定版 Rust 执行 `cargo build --release --locked`。以下命令通过 CMake 3.22+ 和 Ninja 复用固定构建与运行目录。

### Windows x64

安装 Rust MSVC 工具链和 Visual Studio C++ 生成工具。在 MSYS2 UCRT64 中安装 `mingw-w64-ucrt-x86_64-{cmake,ninja}`，将 UCRT64 的 `bin` 加入 PATH。在仓库根目录用 Git Bash 执行，已有 CMake 缓存时可跳过配置步骤。

```bash
export PATH="$PWD/build-windows/ucrt64/bin:$PATH"
cmake -S . -B build-windows/native -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$PWD/out"
cmake --build build-windows/native --parallel
./out/kolauncher.exe
```

### Linux（Ubuntu）

```bash
sudo apt install g++ cmake ninja-build pkg-config libdbus-1-dev libwayland-dev libxkbcommon-dev \
  libxkbcommon0 libvulkan1 fonts-noto-cjk ca-certificates xdg-desktop-portal xdg-utils
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
./build/kolauncher
```

### macOS

安装 Xcode 命令行工具和 Homebrew 后执行。

```bash
brew install cmake ninja
cmake -S . -B build-macos -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build-macos --parallel
./build-macos/kolauncher
```

## GitHub Actions

- [三平台构建检查](../.github/workflows/build.yml) 在推送、创建或更新拉取请求时自动运行，也可在 Actions 页面手动触发。Windows、Linux 和 macOS 各自使用稳定版 Rust 和锁定依赖编译 Release 程序，核对 CMake 输出与 Cargo 链接结果。macOS 还会检查 Mach-O 可执行文件和动态库引用。各平台独立报告结果，日常检查不打包、不上传发布文件。
- [macOS 手动打包](../.github/workflows/macos.yml) 仅在 Actions 页面手动运行时生成应用包，校验临时签名并上传 ZIP 与 DMG。只需检查编译时，请选择「三平台构建检查」。
- [创建签名发布草稿](../.github/workflows/release.yml) 由维护者在默认分支手动运行。Windows x86_64 使用 Inno Setup 6.3+ 生成 EXE 安装程序并提供 ZIP，Linux x86_64 提供 DEB、Arch Linux 的 pacman 包和 tar.gz，macOS arm64 提供 DMG 和 ZIP。所有平台通过检查后，独立任务对七个包生成 SHA-256 清单并签名，校验后将九个文件上传至 GitHub Release 草稿。草稿需人工公开。

### 首次配置签名与发布

Windows 主程序的 Authenticode 签名在受保护的 `windows-signing` 环境中执行。限制到默认分支并配置审批人。仓库变量 `KO_WINDOWS_CERT_SHA256` 填写证书 DER 的 64 位十六进制 SHA-256 指纹，`KO_WINDOWS_TIMESTAMP_URL` 填写证书机构的 RFC 3161 时间戳地址。将可导出的 PFX 的 Base64 和密码分别存为该环境的 `KO_WINDOWS_PFX_BASE64`、`KO_WINDOWS_PFX_PASSWORD` 两个 Secret。日常构建不使用证书。安装程序外层未做 Authenticode 签名，文件摘要纳入签名清单。

正式发布流程先校验签名、发布者和时间戳，再核对 ZIP 内程序的摘要。只有上述四项都未配置并且维护者手动勾选 `allow_unsigned_windows` 时，才允许生成明确标注 Windows 未签名的草稿。所有草稿都需要以下更新清单签名。

1. 在受控环境中准备专用于更新签名的 Ed25519 密钥对。将 **32 字节原始公钥的 64 位十六进制文本** 保存为仓库 Actions 变量 `KO_UPDATE_PUBLIC_KEY`。创建受保护的 `release` 环境，限制到默认分支，配置审批人。将对应的未加密 PKCS#8 PEM 私钥仅存为该环境的 Secret `KO_UPDATE_PRIVATE_KEY`，保留换行。请勿将私钥放进项目目录、构建参数或聊天记录。
2. 本地构建可在执行 CMake 或 Cargo 前设置同名公钥环境变量。使用 CMake 时，也可在首次配置时传入 `-DKO_UPDATE_PUBLIC_KEY_FILE=公钥文件路径`，后续构建会复用该路径。已有客户端只信任编译时的公钥，轮换前需安排可信的过渡版本。缺少公钥时发布预检会停止，缺少私钥或密钥不匹配时无法生成签名草稿。
3. 只修改 `Cargo.toml` 的 `[package].version`，使用三段数字。执行 `cargo metadata --format-version 1` 同步并检查 `Cargo.lock`，一并提交。CMake、Windows 版本资源、macOS 清单、归档名和发布标签均来自该版本。已存在的 `v<版本>` 标签不会被覆盖。
4. 在 Actions 手动运行「创建签名发布草稿」。发布前核对各平台安装包、便携包及随附的 `THIRD_PARTY_NOTICES.txt`，复查各平台缺少的许可声明、目录快照与运行库的再分发条件，最后在 Releases 中公开草稿。更新包签名与 Windows 程序签名、Apple 公证相互独立。

## 维护者配置

- 自行发布时，通过 `-DKO_CLIENT_ID=应用程序客户端ID` 指定自己的微软应用，并[申请 Minecraft 服务权限](https://aka.ms/mce-reviewappid)。应用 ID 是可公开的标识。桌面端按[微软公共客户端配置](https://learn.microsoft.com/zh-cn/entra/identity-platform/msal-client-applications)运行，不嵌入 Client Secret。将 `http://localhost` 注册为移动和桌面应用回调地址，浏览器登录使用 PKCE。设备码登录需要启用公共客户端流。
- KoLauncher 已[登记 MCIM 接入信息](https://github.com/mcmod-info-mirror/mcim-rust-api/issues/12#issuecomment-7765026718)。独立发布其他客户端时请按[接入规则](https://www.mcimirror.top/guide/rules/policy)登记自己的名称和 User-Agent。
- 保留 [CurseForge 官方 API](https://docs.curseforge.com/rest-api/)。需要使用自己的授权时，仅在启动器进程的运行环境设置 `CURSEFORGE_API_KEY`。配置后，镜像缺项或暂时不可用时会尝试官方查询，项目正文和文件优先从官方获取。密钥不会编入程序或发给镜像，请勿随安装文件分发。
