#pragma once

#include "CursePack.h"
#include "Library.h"
#include <QJsonArray>
#include <QMutex>
#include <QThreadPool>
#include <QUrl>
#include <atomic>
#include <functional>

namespace CurseForge {
// 使用官方 Minecraft 分类编号，在搜索、文件解析和目标目录之间共享同一份映射。
enum Kind { Mod = 6, Resource = 12, Pack = 4471, Shader = 6552 };
constexpr int PageSize = 30;
struct Query {
    int kind = Pack, sort = 2, index = 0;
    QString term, minecraft, loader;
    qint64 project = 0; // 选中项目后用其编号分页请求可安装文件。
};

// 在线与本地整合包都要先预览，再按相同摘要读取，防止确认后文件被替换。
struct Preview {
    QString path;
    QByteArray sha1;
    CursePack::Manifest manifest;
};

struct Install {
    QString root, javaPath, loader;
    Instance instance;
    int kind = Pack;
    QJsonObject file, vanilla;
    Preview pack;
    bool optional = false;
};

QString loaderName(const QString &id);
class Worker;
class Service final : public QObject {
    Q_OBJECT
public:
    explicit Service(QObject *parent = nullptr);
    ~Service() override;
    // 网络和文件操作在专属工作线程运行，不在界面线程等待服务端响应。
    void list(const QByteArray &key, const Query &query);
    void preview(const QByteArray &key, const QString &path, const QJsonObject &file = {});
    void install(const QByteArray &key, const Install &request);
    bool cancel();

signals:
    void listed(const QJsonArray &rows, int total);
    void inspected(const CurseForge::Preview &pack);
    void progress(const QString &text, int done, int total);
    void committing();
    void installed(const QString &instancePath, const QString &name);
    void failed(const QString &error, const QUrl &project);
private:
    friend class Worker;
    Q_SIGNAL void interrupted();
    void run(const QByteArray &key, std::function<void(Worker &)> work);
    QThreadPool pool;
    // 取消和进入写入阶段必须互斥，只在状态切换时持锁，不用锁等待磁盘或网络。
    QMutex transition;
    bool writing = false;
    std::atomic<quint64> serial{0};
};
}
