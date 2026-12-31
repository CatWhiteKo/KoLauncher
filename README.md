# KoLauncher

跨平台 Minecraft Java 版启动器。每个实例独立保存模组、配置和存档。你可以同时运行多个实例，也可以从现有实例开服，或用邀请码和好友联机。

**[下载最新版](https://github.com/CatWhiteKo/KoLauncher/releases/latest)** · [快速上手](#快速上手) · [开服与联机](#开服与联机) · [使用指南](docs/guide.md) · [构建与发布](docs/build.md) · [隐私说明](PRIVACY.md) · [项目许可](#项目许可) · [第三方许可](THIRD_PARTY.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/library-light.png">
  <img src="docs/screenshots/library-dark.png" alt="KoLauncher 实例库，左侧切换游戏实例，右侧查看运行配置并启动游戏" width="100%">
</picture>

<details>
<summary>查看另一种首页布局：角色场景</summary>

[![KoLauncher 角色场景，左侧选择实例，点击雪道上的人物切换账号，右下角启动游戏](docs/screenshots/character-home.png)](docs/screenshots/character-home.png)

</details>

## 快速上手

| 系统 | 安装版 | 便携版（解压到可写目录） |
| --- | --- | --- |
| Windows x64 | 运行 `Setup.exe` | ZIP 中的 `KoLauncher.exe` |
| Linux x86_64 | Debian / Ubuntu 安装 `.deb`，Arch 执行 `sudo pacman -U ./kolauncher-*.pkg.tar.zst` | tar.gz 中的 `./kolauncher` |
| macOS（Apple 芯片） | 打开 DMG，将 KoLauncher 拖入「应用程序」 | ZIP 中的 `KoLauncher.app` |

1. 登录微软账号，或创建离线角色。微软账号在游戏凭证有效期内可直接启动，无需重复联网验证许可。
2. 在「添加实例 → 游戏下载」选择版本和加载器，或点「导入实例」导入[整合包](docs/guide.md#整合包与模组)。
3. 双击实例启动游戏，按提示选择或下载 Java。游戏运行时再次双击可查看日志。

| [创建实例](docs/guide.md#快速上手) | [角色衣柜](docs/guide.md#账号中心与角色衣柜) |
| :---: | :---: |
| [![选择 Minecraft 版本和模组加载器](docs/screenshots/create-instance.png)](docs/screenshots/create-instance.png) | [![在角色衣柜中试穿山谷信使皮肤](docs/screenshots/wardrobe.png)](docs/screenshots/wardrobe.png) |

## 开服与联机

| [添加服务端](docs/guide.md#服务端) | [邀请码联机](docs/guide.md#公网邀请码联机) |
| :---: | :---: |
| [![从实例创建服务端或导入已有目录](docs/screenshots/servers.png)](docs/screenshots/servers.png) | [![房主生成邀请码，好友粘贴邀请码连接房主](docs/screenshots/rooms.png)](docs/screenshots/rooms.png) |

- **开放单人世界**　在游戏中按 Esc，选择「对局域网开放」并开始共享。回到「联机」，选中世界，点「生成邀请码」，私下发给好友。
- **加入好友的世界**　在「联机」粘贴邀请码，点「连接房主」。房主可开启审批、单独撤销邀请或分享环境清单。访客可比较已有实例或创建独立联机实例，再点「启动并加入」。双方都要保持启动器运行。
- **运行独立服务端**　在「服务端」选择「[从实例创建](docs/guide.md#从实例创建)」，或拖入已有服务端目录。停服时可以编辑白名单，启动后可以查看实时控制台，也能在「联机」里生成邀请码。

## 常用入口

- **命令面板**　按 `Ctrl+K`（macOS 用 `⌘K`）搜索实例、模组、设置或操作。
- **实例库**　右键实例可分组、绑定账号、[备份和恢复](docs/guide.md#实例历史备份中心与整合包回退)。暂时不玩的实例可以[休眠](docs/guide.md#实例休眠)以节省磁盘空间。
- **实例设置**　调整 Java 和内存，管理模组、资源包、光影、存档和服务器。
- **世界与建筑**　在[世界地图](docs/guide.md#查看世界与加入局域网)查找物品、收藏坐标、比较两个备份，或用[建筑蓝图](docs/guide.md#建筑蓝图)跨世界复用建筑。
- **排查故障**　使用临时启动对比 Java 和内存，或从日志中查看[崩溃历史与脱敏诊断包](docs/guide.md#崩溃排查)。
- **全局设置 → 下载**　点击「[测速并自动选源](docs/guide.md#下载源与文件校验)」，分别为版本清单、客户端、Maven 依赖和游戏资源选择下载源。也可以手动调整[并发数和限速](docs/guide.md#下载设置)。
- **全局设置 → 启动器**　在「常规 → 首页布局」切换「实例封面」和「角色场景」。角色页右上角的山景图标可切换十处 Minecraft 实机光影场景、调整人物大小。人物使用当前账号的皮肤，姿势与受光随场景变化。手持物从本机已安装的游戏客户端读取，缺少对应资源时显示空手。
- **全局设置 → 关于**　检查正式版后点[安装更新](docs/guide.md#更新启动器)。Windows 在原目录更新，Arch 使用 pacman，Debian / Ubuntu 使用 dpkg，macOS 在 Finder 中拖入「应用程序」替换。

<details>
<summary>查看下载设置截图</summary>

[![下载并发数、限速和官方源与 BMCLAPI 的分类选择](docs/screenshots/downloads.png)](docs/screenshots/downloads.png)

</details>

**迁移或手动升级前**，退出游戏和启动器，备份 `data/`、`config/` 和 `java/`。安装版和便携版的[数据位置](docs/guide.md#实例与数据)可能不同。

## 项目许可

Copyright © 2026 CatWhiteKo。KoLauncher 采用 [GNU Affero 通用公共许可证第 3 版](LICENSE)（`AGPL-3.0-only`），允许商用、修改和再分发，不提供担保。分发修改版时请标明修改及日期，分发二进制时请按 AGPLv3 提供完整的对应源码。

若修改版支持网络远程交互，须按[第 13 条](LICENSING.md#对应源码与远程交互)向所有与其远程交互的用户显著提供免费获取该版本完整对应源码的途径。

名称、标志和原创视觉素材的授权范围见[项目许可说明](LICENSING.md)。KoLauncher 独立于 Mojang、Microsoft、MultiMC、Prism Launcher 和各整合包平台。第三方组件和资源见[第三方许可](THIRD_PARTY.md)。
