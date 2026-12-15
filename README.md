# KoLauncher

面向 Minecraft Java 版的原生桌面启动器。桌面端用 Rust 编写，采用 egui 和 wgpu 绘制原生窗口，直接调用项目保留的 [MultiMC 核心模块](third_party/mmc/NOTICE.md)。支持原版下载、整合包安装与导入、实例管理、Java 管理、微软登录和离线登录。项目独立于 Mojang、Microsoft、各整合包平台、Prism Launcher 和 MultiMC。

## 开始使用

| 平台 | 打开方式 |
| --- | --- |
| Linux x86_64 · Ubuntu 26.04 | 完成下文构建后运行 `./build/kolauncher` |
| Windows x64 | 本机预览可直接运行 `out/kolauncher.exe`。如果使用发布包，解压后运行其中的 `KoLauncher.exe`，保留同目录的 DLL 和插件 |
| macOS · Apple Silicon 或 Intel | 在目标架构上按下文构建，运行 `./build-macos/kolauncher` |

主窗口使用无边框布局。拖动顶部或插画空白处移动窗口，双击可最大化或还原。拖动窗口边缘或四角可调整大小。

1. 首次打开时选择「使用微软登录」并在浏览器中授权，或选择「离线登录」，输入 3 到 16 位英文字母、数字或下划线组成的玩家名，按回车确认。以后可点击右上角头像切换或添加账号。
2. 打开「添加实例」，从「游戏下载」选择正式版或快照版，搜索会优先选中完全匹配项。支持从 1.19 起采用现代依赖格式的 Java 原版。点击「安装游戏」、双击版本行或按回车选择纯原版或模组加载器。也可在同一页选择整合包来源。
3. 从「实例库」启动。启动器会按实例要求选择 Java，例如 1.21.1 使用 Java 21。右上角齿轮打开全局设置，启动按钮旁的滑杆打开所选实例的设置。
4. 需要多套存档时，可为同一版本再次安装实例。铅笔用于重命名，文件夹打开游戏目录，扳手校验并修复依赖。修复不会覆盖存档。不同实例可以同时运行，同一实例启动后不能重复打开。运行中关闭启动器窗口会将其最小化，最后一个游戏退出后恢复。

在「选择模组加载器」窗口或整合包确认页可以自定义实例名称。留空时使用游戏版本名或整合包原名。

实例文件夹按实例名称命名，例如 `instances/Minecraft 26.3`。同名目录从 ` (2)` 起编号，不能用于路径的字符会替换为下划线。启动时会将现有的随机编号目录改为实例名称。

安装、导入或删除实例后，实例库会自动刷新。在文件管理器中向 `instances` 移入或移出完整实例目录，列表也会随之更新。移走当前实例后，启动器会选中仍可用的实例，移走最后一个则显示「创建第一个实例」。

### 实例工具栏

- **管理模组**。点击实例的拼图图标，默认打开「已安装」。这里显示 `.minecraft/mods` 目录下的 JAR，包括手动放入的模组。右侧开关即时启用或禁用，禁用时给文件名加上 `.disabled` 后缀。回收站图标只移走确认的文件，不连带删除其他依赖。游戏运行期间不能修改该实例的模组。
- **批量管理**。点击行首方框或模组名称即可多选，按住 Shift 连选。全选和 Ctrl+A 只选当前筛选结果，Esc 清空选择。启用或禁用只处理状态需要改变的文件。批量删除前可逐一核对文件名，确认后移到回收站。
- **全部更新**。直接检查并更新整个实例，包括筛选结果之外和已禁用的模组。自动更新保持原开关状态，不将正式版升级为测试版。取消会停止后续操作，已完成的更新保留。
- **检查更新**。点击单行的向上箭头，或点击搜索框右侧的检查图标批量检查。点击新版条目即可更新，原来禁用的模组会保持禁用。仅列出同一项目下适配当前游戏版本和加载器、发布时间更晚的版本。没有平台记录的模组会按 SHA-1 在 Modrinth 查询，不上传本地 JAR。无法确认来源时保留原文件。
- **下载模组**。切换到 Modrinth 或 CurseForge 搜索模组，打开项目可查看介绍并选择兼容版本。已有加载器的实例沿用原配置。纯原版先选加载器，确认安装第一个模组时再一并安装加载器和必需依赖。已启用的兼容依赖会根据平台文件摘要识别并复用，不重复下载。指定的 Fabric 依赖版本与本地版本不同时，还会核对模组声明的依赖范围与冲突。未配置 CurseForge 目录服务时可打开官网，已有加载器的实例也可直接打开 `mods` 目录。
- **实时日志**。点击终端图标切换实例、筛选、暂停显示、复制结果或清空输出。暂停期间游戏继续运行。每个实例在内存保留最近一次启动的输出，最多 3000 行、2 MiB。启动器不另写日志文件，Minecraft 自身的日志设置保持不变。
- **删除实例**。关闭目标游戏和相关设置窗口，等该实例的安装任务结束后点击回收站，核对实例名称和目录再确认。整个实例目录会移入系统回收站，包括存档、模组和配置。启动器同时清理该实例的 Java 和 JVM 偏好，保留其他实例和共享依赖。

### 安装纯原版或模组加载器

选择好游戏版本后，打开「选择模组加载器」窗口。

- 点「纯原版」立即安装，无需等待加载器列表。
- 点 Fabric、Quilt、Forge 或 NeoForge 的名称或下载图标，安装该行显示的推荐构建。点版本号可浏览、搜索并安装其他构建。只有预览版时，需要进入列表自行选择。
- 各来源单独查询，点击「获取失败」的行可重试。按 Esc 返回上一级，点击关闭图标取消选择。

带加载器的实例会预先创建 `.minecraft/mods` 文件夹。安装 Forge 和 NeoForge 需要匹配的 Java，启动器会在需要时提示补选。每次安装都会创建独立实例，失败或取消不会把未完成的实例加入实例库。可以按加载器名称或构建号搜索实例。修复时沿用已安装的加载器版本。

### 添加整合包实例

在「添加实例」中选择来源，点击项目即可同时查看作者介绍和可安装版本。左侧展示项目原文和来源提供的图库，右侧独立滚动和翻页。点击图片放大，左右方向键切图，Esc 关闭。作者链接点击后在浏览器打开，标题旁的外链图标直达项目主页。

按 Ctrl+F 可聚焦搜索框。Modrinth、FTB 和 ATLauncher 的版本页可按游戏版本、发布版本或已标注的加载器筛选。CurseForge 在搜索页按游戏版本和加载器筛选。筛选、翻页不会重置正文位置，返回后保留原项目列表的位置。

[Modrinth 正文](https://docs.modrinth.com/api/operations/getproject/)、FTB 清单、[ATLauncher 公开介绍](https://wiki.atlauncher.com/api-docs/v1/objects/pack/)和 CurseForge 描述在本机解析为静态图文。外部脚本和嵌入式播放器不会运行，未获准自动读取的图床使用替代文字或原链接。介绍获取失败时仍可查看摘要、重试或继续选版本。

| 来源 | 添加方式 |
| --- | --- |
| [CurseForge](#curseforge) | 浏览整合包或导入本地 ZIP，也能管理现有实例的模组、资源包和光影。 |
| [Modrinth](https://docs.modrinth.com/api/operations/searchprojects/) | 选择具体版本，读取并校验 `.mrpack`，安装客户端必需文件，依次应用 `overrides` 和 `client-overrides`。 |
| [FTB 官方](https://www.feed-the-beast.com/blog/p/ftb-api) | 按官方客户端清单安装指定版本。FTB 自有地址直接下载，CurseForge 引用按项目号和文件号核对。 |
| [ATLauncher](https://wiki.atlauncher.com/api-docs/v1/public/packs/) | 点击项目标题旁的外链图标查看原站，在官方启动器安装后，点击对应版本并选择直接包含 `instance.json` 的实例目录。 |

Modrinth 和 FTB 仅安装必需的客户端文件，确认框会列出跳过的可选文件数。下载会核对摘要，已通过校验的文件可复用。安装与导入均创建独立实例。模组和加载器能执行第三方代码，请核实项目来源。

ATLauncher 接入遵循[官方对第三方使用资源的说明](https://github.com/ATLauncher/ATLauncher/blob/master/README.md)，仅查询公开目录和版本。导入会匹配项目编号、整合包版本、Minecraft 版本，读取本地加载器版本并复制启用的游戏内容。原实例保留，存档、账号、日志和原启动参数不随包导入。

### 后台下载

安装或修复期间，窗口底部显示当前任务、进度和取消图标。可以在实例库与各个来源之间切换，继续搜索、刷新列表、管理账号或调整设置。切换下载源只影响后续任务。离开原页面后，完成提示会在底部短暂显示，当前页面保持不变。

同一时间只执行一个游戏安装、修复或导入任务。其他已安装的实例仍可启动。更新模组时，目标实例需等更新完成。修复游戏文件时，共用该版本的实例也需等待。整合包进入最后的文件写入阶段后，取消图标会隐藏。

### Java 设置与下载

全局设置和每个实例的设置有各自的窗口，单击一行即时保存。每个窗口只有一个选中项。即使切换了主界面当前实例，已打开的设置仍归属原实例。

- **全局配置**默认自动匹配，也可指定一个本机运行时。
- **实例配置**默认跟随全局。单独选用一个兼容的运行时后，修改全局配置不会影响该实例。选回「跟随全局」即可恢复继承。同名实例可以使用不同的 Java。通过启动器重命名时，目录和原有设置一起更新。
- **指定路径**可通过文件夹加号图标展开输入栏，粘贴 Java 安装目录或程序路径并按回车，也可以打开文件选择器。
- **下载 Java**时，点击黄色下载图标，在全局配置中选择 Java 17、21 或 25，按具体小版本或构建号筛选，再点击目标行。实例和启动补选窗口直接列出游戏要求的主版本。包图标标识已安装到启动器目录的构建。

启动器从 [Azul Zulu 官方清单](https://docs.azul.com/core/install/metadata-api)获取对应平台的 JRE，核验 SHA-256，解压并试运行后才安装到启动器旁的 `java/<完整版本>+<构建号>/`。例如 Windows 本机预览的一个入口是 `out/java/17.0.21.1+2/bin/java.exe`，macOS 的 `java` 目录与应用包同级。同一主版本的多个补丁可以共存，不修改系统的 `JAVA_HOME` 或 `PATH`，也不会覆盖已有的冲突目录。

Java 和游戏文件可以同时下载。从设置发起的下载会在切换实例或关闭设置后继续，完成时选用到原配置，期间手动改选的结果优先。悬停设置图标可查看进度，点击 Java 进度条旁的取消图标可停止本次安装。

**移除 Java** 时，点击运行时旁的回收站图标并核对受影响的实例。启动器在后台核验本机安装凭据、目录和文件内容，确认后把整个构建移到系统回收站。指向它的全局设置恢复自动匹配，单独指定它的实例恢复跟随全局。系统、其他软件和手动复制的 Java，以及缺少安装凭据或内容被更改的目录，均不提供移除入口。运行游戏、查找启动所需的 Java 或安装期间，冲突操作暂不可用。

### 内存与 JVM

全局设置和实例设置都有「内存与 JVM」页。实例的内存和附加参数默认分别跟随全局。点击某一项右侧的「跟随全局」即可单独调整这一项，再点「独立设置」恢复继承。设置自动保存，从下次启动游戏时生效。

- 初始内存（`-Xms`）和最大内存（`-Xmx`）以 MiB 为单位。可只设置一项，留空交给 JVM 决定。两项都指定时，初始值不能大于最大值。色条显示指定边界占本机物理内存的比例。
- JVM 参数用空格或换行分隔，含空格的值用引号括起，例如 `-Dexample.name="My World"`。实例可以在独立模式下清空参数，或将两项内存都留空。
- 堆大小统一在内存区设置。附加参数不能替换游戏入口、类路径、账号参数或加载外部代理。输入错误会显示在对应区域，继续保留该项上一次有效的设置。

### Java 探测与启动

启动游戏和安装 Forge、NeoForge 时先检查实例指定或继承的路径。自动匹配、已选路径失效或版本不符时，先从新到旧核验启动器安装的同主版本构建，再检查系统环境，自动匹配不会改写偏好。找不到合适的版本时可补选或下载，验证后原任务会继续。关闭补选窗口会取消等待中的游戏启动或加载器安装。

设置页会在后台查找环境变量、系统安装目录、开发工具和 Minecraft 自带的 Java。Windows 还会检查注册表，Linux 会检查 alternatives、SDKMAN、asdf 等位置。常规安装会并行核验，找到一项就能选择一项。全局按版本排序，同一程序的路径别名只显示一次。实例页只列出兼容的选项。

Windows 和 Linux 会同时在本地固定磁盘上查找含 `release` 和 `bin/java` 或 `bin/java.exe` 的便携安装。此阶段只读取版本信息，选中后才运行对应程序核验。扫描会跳过网络盘、可移动介质、其他用户的主目录和部分系统目录。设置和补选窗口可拖动，查找时仍能切页、搜索和管理其他实例。多个窗口共用正在进行的磁盘扫描，最后一个窗口关闭时停止。

## CurseForge

玩家无需申请或填写 API Key。已接入服务的版本在「添加实例 → CurseForge」显示在线目录。KoLauncher 的 Cloudflare Worker 处理搜索、项目介绍、版本查询和文件编号核对。获准启用文件转发后，Worker 使用项目密钥向官方 CDN 鉴权，边下载边发给启动器。客户端只回传短期票据、项目和文件编号、大小与摘要，游戏账号、微软令牌、本地 ZIP 和路径均留在本机。

尚未指定服务地址的版本提供官网入口和本地 ZIP 导入。项目维护者可查看 [Cloudflare Workers 接入说明](server/curseforge/README.md)，在服务端配置项目密钥，并将公开服务地址写入发行构建。

### 安装内容

| 内容 | 操作 |
| --- | --- |
| 模组 | 先选目标实例。原版实例需选择加载器，已安装加载器的实例按现有配置筛选。点击项目再选择具体文件，启动器会解析必需的模组依赖。 |
| 资源包、光影 | 选择实例和文件，分别安装到 `resourcepacks` 和 `shaderpacks`。在游戏内启用，光影需要兼容的渲染模组。 |
| 在线整合包 | 按 Minecraft 版本和加载器筛选，选择具体版本，预览后创建独立实例。展开「可选文件」可逐项选择或全选，默认只安装必需项。 |
| 本地整合包 | 将 CurseForge 导出的 ZIP 拖入主窗口，或在 CurseForge 页选择文件。支持根目录含 `manifest.json` 的 `minecraftModpack` v1 格式，按清单导入 `overrides`。 |

本地 ZIP 可以离线预览。清单中选中的远程文件需要通过目录服务按编号精确下载。仅含本地内容的包可以直接导入，首次获取游戏文件和加载器仍需联网。ZIP 上限 2 GiB，单个解压文件上限 512 MiB，总解压大小上限 4 GiB。

整合包沿用原版安装器的游戏版本范围，支持 Fabric、Quilt、Forge 和 NeoForge 的现代客户端配置。加载器需提供与游戏匹配的官方版本，Forge 和 NeoForge 安装阶段即需可用的 Java。只安装可信来源的包和模组。

### 补齐缺失文件

启动器按清单固定版本，下载后检查文件大小和 SHA-1。遇到[作者限制第三方分发](https://support.curseforge.com/support/solutions/articles/9000207877)或缺少可用下载地址的文件时，会先在 [Modrinth 查询同一摘要](https://docs.modrinth.com/api/operations/versionsfromhashes/)。只接受与原件大小和摘要都一致的附件。

如果仍有缺件，启动器会集中列出。点击文件打开 CurseForge 原站的对应下载页，也可以用顶部下载图标分组打开。将文件下载到监听目录，或直接拖入窗口。全部通过校验后自动继续，原件保留在原处。关闭补齐窗口会取消安装。

「全局设置 → CurseForge」可以分别关闭 Modrinth 查询和下载目录自动识别，也可以更换目录。两项默认开启。自动识别只在等待补齐时检查所选目录下大小相符的 JAR 和 ZIP，不递归扫描子目录。窗口内临时添加的目录仅用于当次安装。改过文件名也能匹配，改过扩展名的文件请手动选择或拖入。

已下架或缺少有效摘要的必需文件无法安全补齐。遇到实例已有其他版本或同名文件内容冲突时，请先到实例目录核对。新整合包在临时目录准备，全部校验成功后再发布为新实例。

## 下载与数据

- 游戏文件默认优先使用 [BMCLAPI](https://bmclapidoc.bangbang93.com/)。可在「添加实例」的「游戏下载」页切换为仅使用官方源。来源设置即时写入本机。安装包不含游戏资源、Java 运行环境或账号凭据。
- 首次安装需要能取得 [Mojang 版本清单](https://piston-meta.mojang.com/mc/game/version_manifest_v2.json) 中的可信摘要。已有官方清单缓存可用于已知版本。下载器按摘要、文件大小和允许的路径校验并原子写入，镜像失败会自动回退官方。取消后重新安装会复用校验通过的完整文件。
- 数据目录可在设置中打开。Linux 通常位于 `~/.local/share/KoLauncher`，Windows 位于 `%LOCALAPPDATA%\KoLauncher`，macOS 位于 `~/Library/Application Support/KoLauncher`。
- 实例以 `instances/<实例名称>/instance.cfg` 和 `mmc-pack.json` 保存显示名、游戏版本及加载器组件。每个实例有独立的 `.minecraft`，共享 `libraries`、`assets` 和 `versions`。加载器配置存放在 `loader.json`。单独安装的模组按平台记录在 `curseforge.json` 或 `modrinth.json`，其他平台的整合包项目与版本标识放在 `modpack.json`。修复会按 MMC 记录的版本核对原版文件、加载器和已登记的运行依赖。Forge 与 NeoForge 需要重新运行安装器时才要求选择 Java。修复不会覆盖存档或重新下载模组。

## 离线登录

选中离线账号后，在实例库点击「离线启动」即可使用已安装的游戏，无需微软授权。首次安装或补齐缺失的文件仍需联网。离线角色可以玩单人游戏，也可以加入允许离线登录的服务器。需要在线身份验证的服务器和 Realms 请使用微软账号。

离线玩家名区分大小写。相同名称会生成相同的 UUID，重新添加时会选中已有角色。更改大小写或换用同名的微软账号会改变角色身份，按 UUID 保存的背包、进度等数据可能不同。

## 微软账号

KoLauncher 已内置项目的公开客户端 ID。密码仅在微软登录页输入。需要重新打开网页时，可点击「打开浏览器」继续当前授权。

- **使用微软登录** 默认通过系统浏览器完成[授权码登录（PKCE）](https://learn.microsoft.com/zh-cn/entra/identity-platform/v2-oauth2-auth-code-flow)。在同一台电脑上选择账号并授权，启动器会自动接收回调，无需复制或粘贴设备码。等待超过 10 分钟、取消或切换方式后，本次回调失效。
- **使用设备码登录** 适合跨设备验证，也可在浏览器登录未完成时直接切换。启动器会先把短码复制到剪贴板，再打开微软验证页。点击短码可再次复制。如果[微软设备码验证页](https://learn.microsoft.com/zh-cn/entra/identity-platform/v2-oauth2-device-code)没有预填短码，请手动粘贴或输入。

使用微软账号启动游戏时，每次都需要联网验证 Minecraft Java 版许可。取消授权、网络异常或没有有效许可时会停止启动，不会自动切换为离线角色。Rust 的 `keyring` 将刷新令牌保存到 Windows 凭据管理器、macOS 钥匙串或 Linux Secret Service。密钥环不可用时只保留当前会话，令牌不会写入实例或 `launcher.json`。

### 维护者配置

1. 在 [Microsoft Entra](https://entra.microsoft.com/) 的「应用注册」中选择 KoLauncher，确认应用支持个人 Microsoft 账号。
2. 打开「Authentication (Preview) → Redirect URI configuration」，在「移动和桌面应用程序」平台添加 `http://localhost` 并保存。若尚未添加该平台，先选择「添加重定向 URI」或「添加平台」。按[微软回环地址规则](https://learn.microsoft.com/zh-cn/entra/identity-platform/reply-url#localhost-exceptions)注册时无需指定端口，启动器每次授权仅在本机临时监听随机端口。若看到 AADSTS50011，先核对平台和回调地址。
3. 保持「Settings → Allow public client flows」开启以支持设备码登录。客户端无需密钥。Minecraft 游戏服务权限仍需[单独申请审核](https://aka.ms/mce-reviewappid)。

如果登录 Minecraft 时出现 HTTP 403，说明微软和 Xbox 授权已完成，启动器尚未检查游戏许可。只有错误提示明确指向应用注册时，才需要优先核对申请表和构建时使用的客户端 ID。[Mojang 会人工审核新应用](https://help.minecraft.net/hc/en-us/articles/16254801392141)，提交后请留意申请时填写的联系邮箱。浏览器和设备码使用同一客户端 ID，获准后可直接重新登录。

独立发布自己的启动器时，请注册自己的应用，并在构建时用 `-DKO_CLIENT_ID=应用程序客户端ID` 指定该注册。

## 从源码构建

桌面端使用稳定版 Rust、Cargo、CMake 3.22 及以上和 Ninja。以 CMake 作为构建入口，它先用 C++20 与 Qt 6.4 及以上的 Core 编译 MMC 共享库，再用 `cargo build --release --locked` 构建桌面程序。两者需使用同一目标架构。插画、SVG、应用图标均内嵌在程序中。

[Cloudflare Worker](server/curseforge/README.md) 单独编译为 Wasm。桌面程序只接受公开的 `KO_CURSEFORGE_PROXY_URL`，日常构建无需安装 Worker 工具或提供项目密钥。

### Windows

本工作区使用 Rust 的 `x86_64-pc-windows-msvc` 工具链和 Visual Studio C++ 生成工具。MMC 使用工作区已有的 UCRT64 编译器与 Qt。Git Bash 中直接复用现有缓存。

```bash
export PATH="$PWD/build-windows/ucrt64/bin:$PATH"
cmake --build build-windows/native --parallel
./out/kolauncher.exe
```

全新工作区可用 MSYS2 UCRT64 安装 `mingw-w64-ucrt-x86_64-{gcc,cmake,ninja,qt6-base}`，将其 `bin` 放在当前终端的 PATH 首位，然后在仓库根目录配置一次。

```bash
cmake -S . -B build-windows/native -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_RUNTIME_OUTPUT_DIRECTORY="$PWD/out"
cmake --build build-windows/native --parallel
./out/kolauncher.exe
```

保留 `out/ko_mmc.dll`、Qt Core、编译器运行库及已有的 `qt.conf` 和插件。新环境需让 Qt Core 和 UCRT64 依赖位于同目录或 PATH 中，并安装对应架构的 Microsoft Visual C++ 运行库。修改源码后只需重新构建。默认构建不生成分发包。

### Linux

先准备稳定版 Rust。以 Ubuntu 26.04 为例，编译依赖包括 Qt Core 和系统密钥环的 D-Bus 接口。运行时需要可用的图形驱动，文件选择器使用桌面门户。

```bash
sudo apt install g++ cmake ninja-build pkg-config qt6-base-dev libdbus-1-dev \
  libxkbcommon0 libvulkan1 fonts-noto-cjk ca-certificates xdg-desktop-portal xdg-utils
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
./build/kolauncher
```

`libko_mmc.so` 在开发构建中与程序放在一起，安装后位于 `lib/kolauncher`。WSL 可用 CMake 选项 `-DKO_TARGET="$HOME/.cache/kolauncher/target"` 把 Rust 缓存留在 Linux 文件系统。命令行追加 `--profile` 会输出从程序入口到首次绘制的耗时。

### macOS

使用对应架构的 Rust、Xcode 命令行工具和 Homebrew 的 Qt Core。日常开发可直接运行生成的可执行文件。

```bash
brew install cmake ninja qtbase
cmake -S . -B build-macos -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_PREFIX_PATH="$(brew --prefix qtbase)"
cmake --build build-macos --parallel
./build-macos/kolauncher
```

[macOS 工作流](.github/workflows/macos.yml) 由仓库维护者手动触发，生成临时签名的应用包，不含开发者证书签名或公证。

## 目录索引

| 文件 | 用途 |
| --- | --- |
| [入口](src/main.rs) · [原生界面](src/app/) · [绘制](src/design.rs) | 窗口、导航、登录、实例库、资源列表、弹窗与拖放 |
| [后台任务](src/job.rs) · [文件与网络](src/io.rs) | 进度、取消与提交、原子写入、网络和进程 |
| [实例库](src/library.rs) · [账号](src/account.rs) · [授权回调](src/callback.rs) | 配置、角色、微软授权、游戏许可和密钥环 |
| [Rust 接口](src/mmc.rs) · [C ABI 桥](src/mmc_bridge.cpp) · [MMC](third_party/mmc/NOTICE.md) | 原有 INI 读写、平台规则、Gradle 坐标和增量摘要 |
| [游戏](src/game/) | 原版清单、下载和修复、加载器与游戏启动 |
| [整合包](src/packs/) | 四个平台、归档校验、可选文件、缺件补齐和实例发布 |
| [项目介绍](src/packs/description.rs) · [阅读区](src/app/article.rs) | 正文解析、受限图片加载、图库与独立滚动 |
| [Java](src/java/) · [设置](src/settings/) | 运行环境探测、下载、校验、回收与 JVM 参数继承 |
| [Worker](server/curseforge/src/) | CurseForge 查询、授权票据和流式转发 |
| [插画与标志](assets/ARTWORK.md) | 视觉资源及制作说明 |
