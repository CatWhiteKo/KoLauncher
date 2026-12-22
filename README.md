# KoLauncher

跨平台 Minecraft Java 版启动器。每个实例独立保存模组、配置和存档，可同时运行多个实例。

**[下载最新版](https://github.com/CatWhiteKo/KoLauncher/releases/latest)** · [使用指南](docs/guide.md) · [构建与发布](docs/build.md) · [隐私说明](PRIVACY.md) · [第三方许可](THIRD_PARTY.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/library-light.png">
  <img src="docs/screenshots/library-dark.png" alt="KoLauncher 实例库，左侧切换游戏实例，右侧查看运行配置并启动游戏" width="100%">
</picture>

## 快速上手

| 系统 | 安装版 | 便携版（解压到可写目录） |
| --- | --- | --- |
| Windows x64 | 运行 `Setup.exe` | ZIP 中的 `KoLauncher.exe` |
| Linux x86_64 | Debian / Ubuntu 安装 `.deb`，Arch 执行 `sudo pacman -U ./kolauncher-*.pkg.tar.zst` | tar.gz 中的 `./kolauncher` |
| macOS（Apple 芯片） | 打开 DMG，将 KoLauncher 拖入「应用程序」 | ZIP 中的 `KoLauncher.app` |

1. 登录微软账号，或创建离线角色。微软账号每次启动游戏都需联网验证许可。
2. 在「添加实例」选择游戏版本和加载器，或导入[整合包](docs/guide.md#整合包与模组)。
3. 双击实例启动，按提示选择或下载 Java。再次双击可查看日志。

| 创建实例 | 角色衣柜 |
| :---: | :---: |
| [![选择 Minecraft 版本和模组加载器](docs/screenshots/create-instance.png)](docs/screenshots/create-instance.png) | [![在角色衣柜中试穿山谷信使皮肤](docs/screenshots/wardrobe.png)](docs/screenshots/wardrobe.png) |

## 常用入口

- **实例库**　右键实例可分组、绑定账号、[备份和恢复](docs/guide.md#实例历史备份中心与整合包回退)。
- **实例设置**　调整 Java 和内存，管理模组、资源包、光影、存档和服务器。
- **全局设置**　在「启动器 → 常规」调整外观，在「下载」设置[限速、并发](docs/guide.md#下载设置)和[下载源](docs/guide.md#下载源与文件校验)。
- **全局设置 → 关于**　[下载并验证新版安装包](docs/guide.md#更新验证与诊断)，确认后退出并打开安装向导。

**迁移或手动升级前**，退出游戏和启动器，备份 `data/`、`config/` 和 `java/`。安装版和便携版的[数据位置](docs/guide.md#实例与数据)可能不同。

KoLauncher 独立于 Mojang、Microsoft、MultiMC、Prism Launcher 和各整合包平台。插画及图标来源见[第三方许可](THIRD_PARTY.md#字体图形与平台资源)。
