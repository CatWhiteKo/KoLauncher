# MultiMC 源码说明

本目录取自 [MultiMC/Launcher](https://github.com/MultiMC/Launcher/tree/b56ab2ebed03c8e33ed8829b3fc1d24b8df332b5) 的 launcher 目录。KoLauncher 独立开发、使用自有名称和图标，未经 MultiMC 或 Mojang 背书。没有复用上游应用 ID 或商标资源。

Copyright 2012–2021 MultiMC Contributors. Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) and the upstream [COPYING.md](COPYING.md).

| 模块 | 在 KoLauncher 中的改动 |
| --- | --- |
| settings/INIFile | 迁移到 Qt 6 的 UTF-8 接口，用 QSaveFile 原子保存实例配置 |
| minecraft/OpSys、Rule | 保留平台与顺序规则语义，加入架构、内核版本和原版启动特性条件 |
| minecraft/GradleSpecifier | 精简为经校验的 JAR 坐标与本地路径推导 |
| net/Validator、ChecksumValidator | 去掉全局网络任务依赖，适配分块下载和本地文件校验 |

实例组件写法参考 [PackProfile.cpp](https://github.com/MultiMC/Launcher/blob/b56ab2ebed03c8e33ed8829b3fc1d24b8df332b5/launcher/minecraft/PackProfile.cpp)。账号流程参考同一版本的 minecraft/auth。
