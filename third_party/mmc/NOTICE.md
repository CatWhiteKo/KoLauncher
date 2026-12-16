# MultiMC 来源与授权说明

KoLauncher 早期版本通过 C++ 桥接模块使用了 [MultiMC/Launcher 的部分源码](https://github.com/MultiMC/Launcher/tree/b56ab2ebed03c8e33ed8829b3fc1d24b8df332b5/launcher)。该模块和引入的源码已移除。本目录保留上游许可、版权信息和历史改动记录。

当前版本使用 Rust 处理 MultiMC、Prism Launcher 的[标准实例配置](../../src/mmc.rs)、[整合包导入](../../src/packs/mmc_import.rs)和 [ZIP 导出](../../src/packs/mmc_export.rs)。KoLauncher 独立开发，使用自有名称和图标，未经 MultiMC 或 Mojang 背书。没有复用上游应用 ID 或商标资源。

Copyright 2012–2021 MultiMC Contributors. Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) and the upstream [COPYING.md](COPYING.md).

原 `minecraft` 和 `settings` 目录下的源码文件标注了 Copyright 2013-2021 MultiMC Contributors。

| 历史模块 | 当时在 KoLauncher 中的改动 |
| --- | --- |
| settings/INIFile | 迁移到 Qt 6 的 UTF-8 接口，用 QSaveFile 原子保存实例配置 |
| minecraft/OpSys、Rule | 保留平台与顺序规则语义，加入架构、内核版本和原版启动特性条件 |
| minecraft/GradleSpecifier | 精简为经校验的 JAR 坐标与本地路径推导 |
| net/Validator、ChecksumValidator | 去掉全局网络任务依赖，适配分块下载和本地文件校验 |

实例组件写法参考 [PackProfile.cpp](https://github.com/MultiMC/Launcher/blob/b56ab2ebed03c8e33ed8829b3fc1d24b8df332b5/launcher/minecraft/PackProfile.cpp)。账号流程参考同一版本的 minecraft/auth。
