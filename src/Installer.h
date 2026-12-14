#pragma once

#include <QJsonArray>
#include <QJsonObject>
#include <QObject>
#include <QThreadPool>
#include <atomic>

// UI 只接收阶段、文件数和最终结果；网络、磁盘和摘要运算都在工作线程。
class Installer final : public QObject
{
    Q_OBJECT
public:
    explicit Installer(QObject *parent = nullptr);
    ~Installer() override;

    // useMirror 为 true 时优先使用 BMCLAPI，并在单个文件失败时回退官方源。
    void fetchVersions(bool useMirror);
    void install(const QJsonObject &entry, const QString &root, bool useMirror);
    void cancel();

signals:
    void versionsReady(const QJsonArray &versions);
    // 尚未展开资源索引时 total 为 0，界面应展示不定进度。
    void progress(const QString &phase, int done, int total);
    void installed(const QJsonObject &version);
    void failed(const QString &message);
    void cancelled();

private:
    friend class InstallTask;
    void begin(bool listOnly, bool useMirror, const QJsonObject &entry, const QString &root);
    // 唤醒等待网络事件的线程，取消无需等到某个下载超时。
    Q_SIGNAL void interrupt();

    // 同一时间只有一项操作写共享缓存；旧线程的回调通过序号失效。
    QThreadPool m_pool;
    std::atomic<quint64> m_serial{0};
    bool m_running = false;
    QJsonArray m_official;
};
