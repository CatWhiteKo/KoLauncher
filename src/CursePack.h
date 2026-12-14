#pragma once

#include <QList>
#include <QString>
#include <functional>

namespace CursePack {
// 清单固定到具体文件，安装时不可用同一项目的其他版本代替。
struct File {
    qint64 projectId = 0, fileId = 0;
    bool required = true;
};

// 未声明加载器时两个加载器字段均为空，其他版本值保持清单中的原始精度。
struct Manifest {
    QString name, version, mc, loader, loaderVersion;
    QList<File> files;
};

// 留空 gameDir 时仅预览。安装时只写入新的空目录，调用方在全部依赖就绪后统一发布实例。
bool read(const QString &zipPath, Manifest &manifest, QString &error, const QString &gameDir = {},
          const std::function<bool()> &cancelled = {});
}
