# KoLauncher

面向 Minecraft Java 版的跨平台启动器。每个实例独立保存模组、配置和存档，多个实例可以同时运行。

**[下载最新版](https://github.com/CatWhiteKo/KoLauncher/releases/latest)** · [使用指南](docs/guide.md) · [构建与发布](docs/build.md) · [隐私说明](PRIVACY.md) · [第三方许可](THIRD_PARTY.md)

## 快速上手

按系统选择安装包。便携版可直接解压到可写目录运行。

| 系统 | 安装方式 | 便携版 |
| --- | --- | --- |
| Windows x64 | 运行 `Setup.exe`，安装到当前用户目录 | ZIP 内的 `KoLauncher.exe` |
| Linux x86_64 | Debian / Ubuntu 安装 `.deb`，Arch Linux 用 `sudo pacman -U ./kolauncher-*.pkg.tar.zst` 安装 | tar.gz 内的 `./kolauncher` |
| macOS（Apple 芯片） | 打开 DMG，把 KoLauncher 拖入「应用程序」 | ZIP 内的 `KoLauncher.app` |

1. **登录**　用微软账号在浏览器中授权，或选择「离线登录」创建本地角色。微软账号每次启动游戏时需联网验证许可。
2. **添加实例**　在「添加实例 → 游戏下载」选择游戏版本和加载器，也可以直接导入本地整合包。
3. **开始游戏**　双击实例启动。缺少兼容的 Java 时，按提示选择本机版本或下载。游戏运行时，双击实例可查看日志。

## 常用功能

| 入口 | 可以做什么 |
| --- | --- |
| 实例库 | 分组、置顶、绑定账号、创建快捷方式，备份和恢复实例 |
| 下载任务中心 | 排队、暂停、限速、断点恢复，查看实际下载源、速度和换源记录 |
| 整合包与模组 | 浏览 Modrinth、CurseForge 和 FTB，检查模组依赖，比较整合包更新前后的文件差异 |
| 实例设置 | 调整 Java 和内存，管理存档、服务器、资源包和光影包 |
| 全局设置 → 工具 | 自定义外观、查看游玩统计、迁移实例、同步存档、管理本地服务端 |

## 下载源

在「添加实例 → 游戏下载」可统一切换 BMCLAPI 或官方源。「全局设置 → 下载 → 测速并自动选源」会按文件类别保存首选来源。原版和加载器下载会根据近期网络表现调节并发，符合条件的大文件可换源续传。[查看镜像范围与回退规则](docs/guide.md#下载源与文件校验)。

## 更新与备份

在「全局设置 → 关于」检查更新或验证发布包。手动升级或迁移前，先退出游戏和启动器，**备份并保留 `data/`、`config/` 和 `java/`**。安装版和便携版的[数据位置](docs/guide.md#实例与数据)可能不同。换电脑后需重新登录微软账号。

---

山谷和飞艇插画由 AI 生成，启动器标志和界面图标由项目自绘。KoLauncher 独立于 Mojang、Microsoft、MultiMC、Prism Launcher 和各整合包平台。
