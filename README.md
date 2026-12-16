# KoLauncher

KoLauncher 是面向 Minecraft Java 版的原生桌面启动器，支持 Windows、Linux 和 macOS。每个实例独立保存存档、模组和配置，不同实例可以同时运行。

## 快速上手

1. **登录**。使用微软账号在浏览器中授权，或选择「离线登录」创建本地角色。微软账号每次启动游戏时都需要联网验证许可。
2. **添加实例**。在「添加实例 → 游戏下载」按正式版、快照版、Beta 或 Alpha 浏览 [Mojang 的 Java 版目录](https://piston-meta.mojang.com/mc/game/version_manifest_v2.json)。最早的 RubyDung 和 Classic 也在 Alpha 中。单击游戏版本，在同一窗口输入实例名称、选择纯原版或加载器，最后点击安装。也可以通过「导入实例」添加本地整合包。
3. **启动游戏**。在左侧选中实例，点击右侧启动按钮，或直接双击实例库中的同一行。缺少兼容的 Java 时，可按提示选择本机安装或下载。内存、JVM 参数和 Java 版本都可以按实例单独设置。

### 账号中心与角色衣柜

点击顶栏头像进入账号中心，按 Esc 返回原页面。左侧可以添加、切换或从本机移除账号。点击 UUID 或 XUID 可复制完整标识。正版账号会在后台刷新资料，也可按 F5 重新读取。更改玩家名需先检查可用性，再确认提交。可改名时间以 Minecraft 服务返回的资格为准。

- 拖入 PNG 或点击「导入皮肤」试穿。支持 64 × 64 和 64 × 32，单张最多 1 MiB。选择经典或纤细模型，点星标可将皮肤和模型收藏到本机。
- 拖动角色旋转，滚轮缩放，放大后按住右键平移，双击复位。底部可切换站立与行走、暂停、转身或切换纯色背景。
- 点击「穿戴皮肤」才会上传。披风页只列出当前账号拥有的披风，选择后可穿戴或隐藏。恢复默认皮肤需另行确认。离线角色可试穿和收藏，无法同步正版外观。
- 数据目录中的 `wardrobe.json` 只保存本机共享的皮肤收藏和头像缓存。微软刷新凭据存入系统密钥环，游戏令牌只在内存中使用。移除本机账号会清除其刷新凭据，保留存档和本机收藏。

### 管理实例

- 左侧支持按名称、版本和加载器筛选，排序菜单可按名称、游戏时长或运行状态排列。右键实例可操作该实例。在模组页切换实例会更换管理目标。
- 在实例库中按 ↑ 或 ↓ 选择，Enter 启动，F2 重命名，F5 刷新。Ctrl+F 搜索当前页，Ctrl+N 进入添加实例。
- 点击实例封面右上角的图片图标选择 PNG、JPEG、WebP 或 GIF（静态首帧），单张不超过 32 MiB，宽高各不超过 4096 像素。图片会自动保存到当前实例，点击旁边的还原图标恢复自动封面。
- 有项目编号的 Modrinth、CurseForge 和 FTB 整合包会在首次选中时读取平台配图，缓存后可离线展示。没有可用图片时显示内置插画，网络恢复后可按 F5 重试。
- 标题栏齿轮打开全局设置。当前实例的「运行配置」可以直达 Java、内存上限和游戏窗口设置。快捷目录直接打开当前实例对应的存档、资源包、截图或日志文件夹。

## 实例管理

选择实例后打开「实例设置」。侧栏中的操作始终指向窗口标题下的实例，可同时打开不同实例的窗口。

| 栏目 | 可用操作 |
| --- | --- |
| Minecraft 日志、其他日志 | 查看实时输出，或读取本地日志、压缩日志和崩溃报告。可搜索、只看警告和错误、复制筛选结果 |
| 版本 | 点击 Minecraft 或加载器行更换版本，查看缺失的依赖并修复。切换前会将组件清单备份到 `component-backups`，重要世界请另行备份 |
| Mod | 导入本地 JAR、下载模组、批量启停、检查更新和移到回收站 |
| 资源包、光影包 | 从 Modrinth 或 CurseForge 安装，或导入本地 ZIP，支持启停、另存和回收。资源包可调整优先级，光影包按检测到的 Iris、Oculus 或 OptiFine 配置切换 |
| 备注 | 自动保存在实例目录的 `kolauncher-notes.txt`。如果其他程序修改了文件，先复制草稿再重新读取 |
| 世界 | 查看世界信息、复制种子、创建副本、从文件夹或 ZIP 导入、导出 ZIP 备份和确认回收 |
| 服务器 | 管理游戏的 `servers.dat`，支持添加、编辑、移除、排序、复制地址和设置服务器资源包权限 |
| 截图 | 浏览缩略图，打开大图后用左右键翻页，Esc 返回。可复制、另存或移到回收站 |
| 设置 | 调整游戏、Java、内存与 JVM 选项 |

## 全局与实例游戏设置

在「全局设置 → 游戏」设置默认值。打开「实例设置 → 设置 → 游戏」可直接修改单个选项，其他选项继续跟随全局。更改会自动保存，下次启动时生效。

链条图标表示跟随全局，点击可固定当前值。点击还原箭头可恢复单项继承。要恢复全部四页，在「独立设置」中选择「全部游戏设置恢复跟随全局」。这会清除该实例单独填写的命令和变量，保留累计时长、Java 和 JVM 配置。

- **常规**。调整初始窗口大小、最大化、启动器和控制台的显示方式。异常退出时优先保留诊断信息。实例时长按进程运行时间累计，关闭记录会保留已有时长。实例库总时长的显示开关和单位跟随当前选中的实例。
- **微调**。可以为使用相应库的游戏指定系统 GLFW、OpenAL 或 SDL3。实验性的旧版在线服务默认关闭。启用后，首次运行适用的早期客户端时会下载并校验 [LegacyFix 26.11.2](https://github.com/betacraftuk/legacyfix/releases/tag/26.11.2)。皮肤、披风和联机仍取决于客户端及上游服务。
- **自定义命令**。加载前、启动前和退出后命令在启动器数据目录执行。填写程序和参数，路径含空格时加引号。包装器在游戏目录执行，自动接收 Java 路径及完整参数，请只使用可信程序，并让包装器等待游戏退出。
- **环境变量**。在空行添加变量，也可直接改写或停用同名全局变量。未改动的变量继续跟随全局。变量只传给本次游戏和命令，保存在本机配置文件中，请勿填入密码或令牌。

如需跳过某个全局命令，在实例中清空该命令即可。点击变量名即可复制，粘贴为独立参数即可使用。加载前命令先于实例元数据读取，此时 `$INST_JAVA` 为空，`$INST_JAVA_ARGS` 仅包含已有的 JVM 选项。启动前及退出后可读取已选的 Java 路径和脱敏后的参数。

## 整合包与模组

在「添加实例」浏览整合包介绍和版本。打开详情后，左侧实例列表自动缩为图标。拖动正文和版本之间的分隔线调整宽度，双击恢复自动布局。点击版本栏的收起图标可专心阅读，点击右上角的展开图标可以恢复版本列表。长版本名优先显示末尾的构建号，悬停可查看全名。

可从 Modrinth、FTB 和 CurseForge 安装，也可拖入 CurseForge ZIP、MultiMC 或 Prism Launcher 实例，或导入已由 ATLauncher 安装的实例目录。

在 Modrinth 和 CurseForge 的整合包列表上方，可组合筛选分类、游戏版本和加载器，按各平台提供的方式排序。Modrinth 的「更多筛选」还可指定包含的项目、运行环境、开源许可和要排除的内容。CurseForge 列表右侧的官网图标可带着筛选条件打开网站。

CurseForge 整合包的默认推荐、关键词检索和名称排序优先使用 [Modpack Index](https://www.modpackindex.com/api)，索引不可用或没有结果时切回原目录。Modrinth 和 FTB 优先使用官方列表，普通检索可回退到索引。索引会合并同一项目在多个平台的统计，所以指定站内下载量、更新时间、分类或高级筛选时直接使用对应平台。打开详情、查询版本与安装仍按所选平台核对项目身份和文件。

回到近期浏览过的列表时，启动器优先显示内存中匹配当前筛选条件的页面。点击刷新图标可重新获取列表。安装时优先下载大文件，多个任务需要同一份文件时，共用校验通过的副本。CurseForge 文件归属和分发许可会在安装时核对。

CurseForge 原目录、版本和允许分发的文件默认通过 [MCIM](https://www.mcimirror.top/guide/platform/curseforge) 获取，无需填写密钥。配置运行时环境变量 `CURSEFORGE_API_KEY` 后，可由官方接口补查缺失数据。下载后核对文件大小与 SHA-1。没有可用下载地址时，可从 Modrinth 匹配相同文件，或按提示打开官网并将下载好的文件拖入补齐窗口。在「全局设置 → CurseForge」可调整同文件匹配和下载目录识别。

打开 CurseForge 项目详情时，启动器默认通过 [CFWidget](https://cfwidget.com/) 按公开项目编号读取作者的完整图文介绍。正文插图随滚动加载，不支持的图源保留为链接。正文服务暂时不可用时，仍可查看简介、截图和版本，点击重试图标可重新加载正文。

- **中文翻译**　点击整合包标题旁的翻译图标，启动器从当前阅读位置开始，将介绍文字和图注分批发送至哔哩哔哩 [Index-Translate](https://github.com/bilibili/Index-Translate/blob/main/README_zh.md)，译文逐段显示。图片、视频文件、代码块和链接地址留在本地。可随时取消，完成后再次点击可切回原文。译文只在本次运行中缓存。
- **视频**　点击介绍中的视频封面，可在 Windows 启动器内播放哔哩哔哩、YouTube 和支持的 MP4、WebM 视频，关闭弹层即停止。内嵌播放需要 Microsoft Edge WebView2 运行时及对应网站的网络访问权限。若作者禁止嵌入、网站要求登录或系统没有运行时，可从卡片右上角打开原站。其他桌面平台使用默认浏览器播放。

在「实例设置」中打开「资源包」或「光影包」，切换到 Modrinth 或 CurseForge 即可搜索项目、选择与当前实例兼容的版本并确认安装。下载完成后，在「已安装」中启用。安装光影包不会自动安装光影加载器。

选择实例后点击「模组管理」，从 Modrinth 或 CurseForge 下载模组。启动器会校验并复用已有的兼容依赖。退出该实例的游戏后，在「已安装」中管理模组。

| 操作 | 范围 |
| --- | --- |
| 多选 | 点击方框或名称，按住 Shift 连选，Ctrl+A 全选当前筛选结果，Esc 清空选择 |
| 启用、禁用、删除 | 只处理选中的文件，删除前可核对清单，确认后移到系统回收站 |
| 全部更新 | 检查整个实例，包括已禁用和当前筛选结果之外的模组，更新后保留原开关状态 |

## 与 MultiMC、Prism Launcher 交换实例

- **导入**　拖入单个实例目录或 ZIP，也可以点击「导入实例」选择 ZIP、`instance.cfg` 或 `mmc-pack.json`。两个入口文件应在同一目录，可放在 ZIP 根目录或嵌套目录中。支持 `.minecraft` 和 `minecraft` 两种游戏目录名，同时存在时需要先分清要保留的实例。
- **迁移**　导入目录会创建独立副本，复制模组、资源包、光影、配置、脚本及游戏选项，保留已停用的模组。个人世界可在「实例设置 → 世界」单独导入。导入 ZIP 会读取其中的游戏内容，包含作者随包提供的地图。只安装可信来源的整合包。
- **直接使用**　将完整实例复制到数据目录的 `instances` 下，首次启动会依据组件清单准备缺失的本机运行文件。如已用其他启动器更换版本，先在 KoLauncher 中刷新并选择「校验并修复」。请勿用两个启动器同时运行同一个实例。
- **导出**　在实例右键菜单选择「导出 MMC 整合包」。ZIP 使用标准组件 UID，保留原清单的扩展字段，包含模组、资源包、光影和可分享的配置。过滤个人世界、截图、日志、账号、游戏选项和常见敏感字段。分享前仍应检查模组配置与分发许可，完整备份请复制实例目录。
- **兼容范围**　支持 OneSix 实例、`formatVersion: 1` 组件清单，按精确版本准备原版、Fabric、Quilt、Forge 或 NeoForge。首次安装需要可用的版本源和依赖。加载器固定版本缺失时可读取 `cachedVersion`。来源启动器的命令、Java 路径、机器偏好和账号不自动执行或迁移。LiteLoader 支持 Minecraft 1.8.9、1.9、1.10、1.11、1.11.2、1.12、1.12.1、1.12.2 对应的 `-SNAPSHOT` 构建，可单独使用或搭配同版本的 LaunchWrapper Forge。未核实的加载器组合和会改变启动逻辑的自定义补丁会停止导入。

## 实例与数据

- 点击终端图标查看实时日志，可按实例切换、筛选和复制。
- 在实例右键菜单或「更多实例操作」中选择「校验并修复」，修复游戏和加载器依赖，存档与模组保持原样。**删除实例会将整个目录连同存档移到回收站。**
- 在设置中打开数据目录。备份单个实例时，复制完整的 `instances/<实例名称>` 文件夹。

## 从源码构建

桌面端使用 Rust 和 egui。Windows 通过 winit 和 GDI 分区绘制，Linux 和 macOS 使用 eframe 和 wgpu。实例配置、组件清单、Maven 路径、依赖规则和摘要校验由 [Rust 模块](src/mmc.rs) 直接编入主程序，无需单独分发 MMC 动态库或 Qt。可使用稳定版 Rust 执行 `cargo build --release --locked`。以下命令通过 CMake 3.22+ 和 Ninja 复用固定构建与运行目录。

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
sudo apt install g++ cmake ninja-build pkg-config libdbus-1-dev \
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

## 维护者配置

- 自行发布时，通过 `-DKO_CLIENT_ID=应用程序客户端ID` 指定自己的微软应用，并[申请 Minecraft 服务权限](https://aka.ms/mce-reviewappid)。应用 ID 是可公开的标识。桌面端按[微软公共客户端配置](https://learn.microsoft.com/zh-cn/entra/identity-platform/msal-client-applications)运行，不嵌入 Client Secret。将 `http://localhost` 注册为移动和桌面应用回调地址，浏览器登录使用 PKCE。设备码登录需要启用公共客户端流。
- KoLauncher 已[登记 MCIM 接入信息](https://github.com/mcmod-info-mirror/mcim-rust-api/issues/12#issuecomment-7765026718)。独立发布其他客户端时请按[接入规则](https://www.mcimirror.top/guide/rules/policy)登记自己的名称和 User-Agent。
- 保留 [CurseForge 官方 API](https://docs.curseforge.com/rest-api/)。需要使用自己的授权时，仅在启动器进程的运行环境设置 `CURSEFORGE_API_KEY`。配置后，镜像缺项或暂时不可用时会尝试官方查询，项目正文和文件优先从官方获取。密钥不会编入程序或发给镜像，请勿随安装文件分发。

## 项目说明

山谷、飞艇和工坊插画由 AI 生成，启动器标志和界面图标由项目自绘。KoLauncher 独立于 Mojang、Microsoft、MultiMC、Prism Launcher 和各整合包平台。

早期版本使用的 MultiMC 模块及其许可见 [MultiMC 来源与授权说明](third_party/mmc/NOTICE.md)。
