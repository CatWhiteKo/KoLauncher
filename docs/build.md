# KoLauncher 构建与发布

[返回首页](../README.md) · [使用指南](guide.md)

## 从源码构建

在仓库根目录使用稳定版 Rust，直接执行 `cargo build --release --locked`，或用下方 CMake 3.22+ 和 Ninja 命令复用构建目录。

Windows 使用 winit / GDI，Linux 和 macOS 使用 eframe / wgpu。[MMC 模块](../src/mmc.rs)编入主程序，无需 Qt 或独立 MMC 库。

### Windows x64

安装 Rust MSVC 工具链、Visual Studio C++ 生成工具和 MSYS2 UCRT64 的 `mingw-w64-ucrt-x86_64-{cmake,ninja}`。在 Git Bash 执行，按实际位置调整 PATH。已有缓存可跳过 `cmake -S`。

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

| 工作流 | 触发与产物 |
| --- | --- |
| [三平台构建检查](../.github/workflows/build.yml) | 推送、拉取请求或手动触发。核对 Cargo 与 CMake 产物，macOS 另查 Mach-O 和动态库。仅编译检查 |
| [macOS 手动打包](../.github/workflows/macos.yml) | 手动生成应用，检查临时签名，上传 ZIP 和 DMG |
| [创建签名发布草稿](../.github/workflows/release.yml) | 从默认分支手动运行。Windows x64 生成 Inno Setup 6.3+ 安装包和 ZIP，Linux x64 生成 DEB、pacman 包和 tar.gz，macOS arm64 生成 DMG 和 ZIP |

### 首次配置签名与发布

保护 `release` 和 `windows-signing` 环境，限制到默认分支并配置审批人。日常构建无需签名私钥。

| 位置 | 配置 |
| --- | --- |
| 仓库变量 | `KO_UPDATE_PUBLIC_KEY` 为 Ed25519 原始公钥，32 字节、64 个十六进制字符 |
| `release` 环境 Secret | `KO_UPDATE_PRIVATE_KEY` 为对应的未加密 PKCS#8 PEM 私钥，保留换行。勿写入仓库、构建参数或聊天 |
| Windows 签名仓库变量 | `KO_WINDOWS_CERT_SHA256` 为 DER 证书的 SHA-256 指纹（64 个十六进制字符），`KO_WINDOWS_TIMESTAMP_URL` 为 RFC 3161 时间戳地址 |
| `windows-signing` 环境 Secret | `KO_WINDOWS_PFX_BASE64` 为可导出 PFX 的 Base64，`KO_WINDOWS_PFX_PASSWORD` 为密码 |

**更新清单必须签名**。公钥缺失、私钥缺失或密钥不匹配均会阻止发布。本机可设同名公钥环境变量，或在 CMake 首次配置时传 `-DKO_UPDATE_PUBLIC_KEY_FILE=公钥文件路径`。已发布客户端只信任内置公钥，轮换需安排可信过渡版本。

**Windows 主程序**单独验证 Authenticode 签名、发布者、时间戳及 ZIP 内程序摘要。仅当 Windows 四项配置全空且勾选 `allow_unsigned_windows` 时，可创建明确标注未签名的草稿。安装器外层未做 Authenticode 签名，摘要纳入更新清单。Apple 公证也独立于清单签名。

1. 修改 `Cargo.toml` 的 `[package].version` 为三段数字。运行 `cargo metadata --format-version 1`，核对并一并提交 `Cargo.lock`。已有版本标签不可覆盖。
2. 运行「创建签名发布草稿」。确认七个包、`SHA256SUMS` 和 `SHA256SUMS.sig` 均已上传。
3. 确认各包都包含 [LICENSE](../LICENSE) 和 [LICENSING.md](../LICENSING.md)。发布说明会链接本次构建提交的源码归档。检查接收者能免费下载完整对应源码，包括构建脚本、锁文件、内嵌资源及所需依赖的源码。若有缺项，须补齐并在下载处列明获取方式。
4. 按[许可复核步骤](../THIRD_PARTY.md#维护者复核)检查各平台随附声明、目录快照和运行库，再手动公开草稿。

运行支持远程交互的修改版时，另请核对 [AGPLv3 第 13 条的要求](../LICENSING.md#对应源码与远程交互)。以邀请码联机为例，请从加入者一侧确认能看到房主端提供的源码入口，并能免费取得与该房主端实际构建一致的完整对应源码。

## 维护者配置

- **微软登录**　用 `-DKO_CLIENT_ID=应用程序客户端ID` 指定自己的[公共客户端](https://learn.microsoft.com/zh-cn/entra/identity-platform/msal-client-applications)，[申请 Minecraft 权限](https://aka.ms/mce-reviewappid)。桌面回调注册 `http://localhost`，浏览器使用 PKCE，设备码需启用公共客户端流。勿嵌入 Client Secret。
- **MCIM**　KoLauncher [已登记](https://github.com/mcmod-info-mirror/mcim-rust-api/issues/12#issuecomment-7765026718)。其他客户端按[接入规则](https://www.mcimirror.top/guide/rules/policy)登记名称和 User-Agent。
- **[CurseForge](https://docs.curseforge.com/rest-api/)**　如有授权，仅在运行时设置 `CURSEFORGE_API_KEY`。缺项时补查官方接口，正文和文件优先取自官方。密钥不传给镜像，勿编入或随包分发。
