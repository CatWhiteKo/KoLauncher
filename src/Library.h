#pragma once

#include <QJsonObject>
#include <QList>
#include <QString>

// 仅保留显示信息。空 clientId 标识只能管理实例的本地资料，访问令牌永不进入此结构。
struct Account {
    QString name, uuid, clientId;
    bool offline() const { return clientId.isEmpty(); }
    static Account local(const QString &name);
};

// MMC 实例文件夹与显示名独立，同一版本可创建多个存档互不干扰的实例。
struct Instance {
    QString path, name, version;
    QString gameDir() const { return path + "/.minecraft"; }
    QJsonObject metadata() const;
    bool rename(const QString &title) const;
};

class Library {
public:
    explicit Library(const QString &root);
    const QString root;
    QList<Account> accounts;
    QList<Instance> instances;
    QString java;
    bool mirror = true;
    QString lastInstance;
    QString error;

    // 列表的首项始终是当前选择。配置只在用户真正修改内容时同步。
    bool save() const;
    void scan();
    bool publish(const QJsonObject &version, QString path);
};
