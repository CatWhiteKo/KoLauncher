#pragma once

#include <QJsonObject>
#include <QStringList>
#include <functional>

namespace ModLoader {
// 在安装线程调用。整合包固定加载器版本，手动添加首个模组时可由官方元数据选择稳定版。
bool prepare(const QString &root, const QString &gameDir, const QString &mc,
             const QString &loader, const QString &version, const QString &javaPath,
             const std::function<bool()> &cancelled, const std::function<void(QString)> &progress,
             QString &error);

// 在原版参数校验的基础上补充加载器，实例声明与本地锁定的依赖不一致时禁止启动。
bool apply(const QString &root, const QString &gameDir, const QJsonObject &metadata,
           QStringList &classPath, QString &mainClass, QStringList &jvm, QStringList &game,
           QString &error);
}
