#pragma once

#include <QJsonObject>
#include <QStringList>
#include <functional>

namespace ForgeLoader {
// 安装器在后台线程运行，严格从项目自己的 Maven 仓库获取，与正版登录会话隔离。
bool prepare(const QString &root, const QString &gameDir, const QString &mc,
             const QString &loader, const QString &version, const QString &javaPath,
             const std::function<bool()> &cancelled, const std::function<void(QString)> &progress,
             QString &error);

// 仅将核对过的客户端参数和依赖合并进原版启动命令，不能从整合包指定可执行文件。
bool apply(const QString &root, const QString &gameDir, const QString &mc, const QJsonObject &config,
           QStringList &classPath, QString &mainClass, QStringList &jvm, QStringList &game,
           QString &error);
}
