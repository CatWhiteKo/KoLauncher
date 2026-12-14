#pragma once

#include <QByteArray>
#include <QJsonObject>
#include <QList>
#include <QObject>
#include <QStringList>
#include <QUrl>

// 所有下载位置都相对共享数据目录；校验值是官方清单中的小写十六进制字符串。
struct Artifact {
    QUrl url;
    QString path;
    QByteArray sha1;
    qint64 size = 0;
};

// 资源索引需要先下载再展开，不与直接下载的库、客户端和日志配置混放。
struct GamePlan {
    QList<Artifact> files;
    Artifact assetIndex;
    int javaMajor = 0;
};

// 解析原版清单，安装和启动都调用此函数，保证 classpath 与实际下载的平台依赖一致。
bool makePlan(const QJsonObject &version, GamePlan &plan, QString &error);

// 安装需要 Java 的加载器时，沿用启动游戏时配置的路径及平台自动探测顺序。
QStringList loaderJavaCandidates(const QString &configured);

// 只有完成正版授权的玩家才会取得游戏会话。令牌不应写入日志、实例配置或调试输出。
struct Player {
    QString name, uuid, accessToken, xuid, clientId;
};

class GameProcess final : public QObject {
    Q_OBJECT
public:
    explicit GameProcess(QObject *parent = nullptr);
    // 只在启动游戏时查找 Java。自动探测、版本校验和实际游戏都使用异步子进程。
    void start(const QJsonObject &version, const QString &root, const QString &gameDir,
               const QString &javaPath, const Player &player);

signals:
    // 未启动成功时只通知 failed，启动成功后只通知一次 finished。
    void started();
    void failed(const QString &error);
    void finished(int exitCode);

private:
    void probeNext();
    void launch(const QString &java);
    void fail(const QString &error);

    // 只允许同时进行一次探测，防止用户连续点击启动两次或覆盖另一实例的身份数据。
    bool m_busy = false;
    int m_major = 0;
    QString m_gameDir;
    QStringList m_candidates;
    QStringList m_arguments;
};
