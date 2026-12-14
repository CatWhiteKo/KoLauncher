#include "Installer.h"
#include "Vanilla.h"
#include "../third_party/mmc/net/ChecksumValidator.h"

#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QHash>
#include <QJsonDocument>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QSaveFile>
#include <QStandardPaths>
#include <QTimer>
#include <QScopeGuard>
#include <algorithm>
#include <functional>
#include <memory>
#ifdef __GLIBC__
#include <malloc.h>
#endif
#include <utility>

namespace {
// 每条连接只读有限的块，避免把几十 MiB 的客户端 JAR 装入内存。
constexpr int Block = 128 * 1024;
constexpr int MaxJson = 8 * 1024 * 1024;
constexpr int Parallel = 6;
const QString Manifest = QStringLiteral("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json");

// 必须先检查十六进制格式再调用 fromHex，后者会跳过非法字符。
bool validHash(const QByteArray &hash)
{
    return hash.size() == 40 && std::all_of(hash.begin(), hash.end(), [](char c) {
        return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f');
    });
}

// 只从原始 Mojang 下载地址推导镜像地址，禁止将未知域名直接转给下载器。
bool validOrigin(const QUrl &url)
{
    return url.isValid() && url.scheme() == "https" && url.port(443) == 443
        && url.userInfo().isEmpty() && !url.hasQuery() && !url.hasFragment()
        && (url.host() == "piston-meta.mojang.com" || url.host() == "piston-data.mojang.com"
            || url.host() == "launcher.mojang.com" || url.host() == "launchermeta.mojang.com"
            || url.host() == "libraries.minecraft.net" || url.host() == "resources.download.minecraft.net");
}

QUrl mirrorOf(const QUrl &origin)
{
    // Mojang 的版本 JSON、索引和客户端保持路径不变；Maven 和散列资源有独立前缀。
    QUrl url("https://bmclapi2.bangbang93.com");
    QString prefix;
    if (origin.host() == "libraries.minecraft.net")
        prefix = "/maven";
    else if (origin.host() == "resources.download.minecraft.net")
        prefix = "/assets";
    url.setPath(prefix + origin.path());
    return url;
}

bool permittedRedirect(const QUrl &next, const Artifact &file, bool mirror)
{
    // 官方下载不接受跨站跳转。镜像的开放节点域名会变化，仅接受匹配当前摘要的分发路径。
    if (!next.isValid() || next.scheme() != "https" || !next.userInfo().isEmpty() || next.hasFragment())
        return false;
    if (!mirror)
        return next.host() == file.url.host() && validOrigin(next);
    if (next.host() == "bmclapi2.bangbang93.com" && next.port(443) == 443)
        return true;
    if (file.sha1.isEmpty() || next.port(443) != 443)
        return false;
    // 教育网分发库时使用 /bmclapi/<原始 Maven 路径>。
    if (file.url.host() == "libraries.minecraft.net" && next.host().endsWith(".edu.cn"))
        return next.path() == "/bmclapi" + file.url.path();
    const QString node = next.host().section('.', 0, 0);
    // OpenBMCLAPI 也使用“编号.bmclapi.域名”，边缘节点可能再转到分片目录。
    const QString hash = QString::fromLatin1(file.sha1);
    const bool namedNode = node.startsWith("bmclapi") || next.host().contains(".bmclapi.");
    return namedNode && next.host().count('.') >= 2
        && (next.path() == "/download/" + hash
            || next.path() == "/openbmclapi/" + hash.left(2) + "/" + hash);
}

// 所有目录由启动器自己创建。拒绝绝对路径、空路径段、符号链接和 Windows 目录联接。
QString safeTarget(const QString &root, const QString &relative)
{
    if (!QDir::isAbsolutePath(root) || relative.contains('\\') || relative.contains(':')
        || relative.contains(QChar::Null) || QDir::isAbsolutePath(relative))
        return {};
    QString path = root;
    const auto parts = relative.split('/');
    for (qsizetype i = 0; i < parts.size(); ++i) {
        const auto &part = parts.at(i);
        if (part.isEmpty() || part.endsWith('.') || part.endsWith(' '))
            return {};
        path = QDir(path).filePath(part);
        const QFileInfo info(path);
        if (info.isSymLink() || info.isJunction())
            return {};
        if (info.exists() && (i + 1 == parts.size() ? !info.isFile() : !info.isDir()))
            return {};
    }
    return path;
}

// 只缓存从官方 HTTPS 获取、结构完整的清单，绝不把镜像的摘要写进可信缓存。
QJsonArray parseList(const QByteArray &raw)
{
    auto list = QJsonDocument::fromJson(raw).object().value("versions").toArray();
    for (const auto &item : list) {
        const auto obj = item.toObject();
        const auto sha = obj.value("sha1").toString();
        const QUrl url(obj.value("url").toString());
        if (obj.value("id").toString().isEmpty() || !validHash(sha.toLatin1()) || !validOrigin(url)
            || url.host() != "piston-meta.mojang.com" || !url.path().startsWith("/v1/packages/" + sha + "/"))
            return {};
    }
    return list;
}

QString cachePath()
{
    const auto root = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
    if (root.isEmpty() || QFileInfo(root).isSymLink() || QFileInfo(root).isJunction())
        return {};
    return safeTarget(root, "mojang/version_manifest_v2.json");
}

QJsonArray readList()
{
    QFile file(cachePath());
    if (!file.fileName().isEmpty() && file.size() > 0 && file.size() <= MaxJson && file.open(QIODevice::ReadOnly))
        return parseList(file.read(MaxJson));
    return {};
}

void writeList(const QByteArray &data)
{
    const auto path = cachePath();
    QSaveFile file(path);
    if (path.isEmpty() || !QDir().mkpath(QFileInfo(path).absolutePath()) || !file.open(QIODevice::WriteOnly)
        || file.write(data) != data.size() || !file.commit())
        qWarning() << "无法写入 Mojang 版本清单缓存" << file.errorString();
}

// 一个应答只分配一个流式校验器。普通文件直接落到临时文件，只有小型 JSON 在内存中组装。
struct Transfer {
    explicit Transfer(const Artifact &file)
        : checksum(QCryptographicHash::Sha1, QByteArray::fromHex(file.sha1)),
          limit(file.size < 0 ? MaxJson : file.size) {}

    Net::ChecksumValidator checksum;
    qint64 limit;
    qint64 received = 0;
    std::unique_ptr<QSaveFile> out;
    QByteArray data;
    QString error;
    bool diskError = false;

    // 仅将成功应答的正文计入大小和指纹，忽略跳转、错误页的正文。
    void drain(QNetworkReply *reply)
    {
        if (reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt() != 200) {
            reply->readAll();
            return;
        }
        while (reply->bytesAvailable() && error.isEmpty()) {
            auto bytes = reply->read(Block);
            if (bytes.isEmpty())
                break;
            received += bytes.size();
            if (received > limit) {
                error = QStringLiteral("响应超出预期大小");
                break;
            }
            checksum.write(bytes);
            if (!out)
                data += bytes;
            else if (out->write(bytes) != bytes.size()) {
                diskError = true;
                error = QStringLiteral("写入失败，%1").arg(out->errorString());
            }
        }
    }
};
using Done = std::function<void(QByteArray, QString, bool)>;
} // namespace

// 整个任务运行在专用线程池的单个工作线程上。阶段之间串行，阶段内部通过 Qt 事件循环并发。
class InstallTask
{
public:
    InstallTask(Installer *owner, quint64 serial, bool mirror)
        : owner(owner), serial(serial), mirror(mirror) {}

    QJsonArray official;
    QJsonArray listing;
    QJsonObject version;
    QString error;

    bool stopped() const { return serial != owner->m_serial.load(); }

    void report(const QString &phase, int done = 0, int total = 0)
    {
        // 只在界面所在线程发信号，并过滤在排队期间被取消或替换的任务。
        QMetaObject::invokeMethod(owner, [target = owner, id = serial, phase, done, total] {
            if (id == target->m_serial.load())
                emit target->progress(phase, done, total);
        }, Qt::QueuedConnection);
    }

    void wait(QEventLoop &loop)
    {
        // 先接通知再检查序号，防止取消正好发生在准备进入事件循环的间隙。
        QObject::connect(owner, &Installer::interrupt, &loop, &QEventLoop::quit, Qt::QueuedConnection);
        if (!stopped())
            loop.exec();
    }

    void request(QEventLoop &loop, const Artifact &file, const QString &destination, bool viaMirror, Done done)
    {
        // 本地写入失败无法通过换源解决，单独上报，避免无谓下载。
        auto transfer = std::make_shared<Transfer>(file);
        if (!destination.isEmpty()) {
            transfer->out = std::make_unique<QSaveFile>(destination);
            if (!QDir().mkpath(QFileInfo(destination).absolutePath()) || !transfer->out->open(QIODevice::WriteOnly)) {
                const auto reason = QStringLiteral("无法写入 %1").arg(destination);
                QTimer::singleShot(0, &loop, [done, reason] { done({}, reason, true); });
                return;
            }
        }

        // 禁用自动重定向，按每一跳校验来源。超时按无传输时长计算，慢速大文件可继续下载。
        QNetworkRequest req(viaMirror ? mirrorOf(file.url) : file.url);
        req.setRawHeader("User-Agent", "Kolauncher");
        // 音乐和客户端文件在部分节点需要更久才能收到首个数据块。
        req.setTransferTimeout(file.size >= 1024 * 1024 ? (viaMirror ? 18000 : 35000)
                                                       : (viaMirror ? 8000 : 15000));
        req.setMaximumRedirectsAllowed(5);
        req.setAttribute(QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::UserVerifiedRedirectPolicy);
        auto *reply = network.get(req);
        reply->setReadBufferSize(2 * Block);
        QObject::connect(reply, &QNetworkReply::redirected, &loop, [reply, transfer, file, viaMirror](const QUrl &next) {
            if (permittedRedirect(next, file, viaMirror))
                reply->redirectAllowed();
            else {
                transfer->error = QStringLiteral("分发节点不符合下载规则");
                reply->abort();
            }
        });
        QObject::connect(reply, &QIODevice::readyRead, &loop, [reply, transfer] {
            transfer->drain(reply);
            if (!transfer->error.isEmpty())
                reply->abort();
        });

        // 只有状态、大小、摘要三者都正确时才原子替换原文件。
        QObject::connect(reply, &QNetworkReply::finished, &loop, [this, reply, transfer, file, done] {
            reply->deleteLater();
            if (stopped())
                return;
            auto &t = *transfer;
            if (t.error.isEmpty()) {
                const auto status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
                if (status && status != 200)
                    t.error = QStringLiteral("HTTP %1").arg(status);
                else if (reply->error() != QNetworkReply::NoError || status != 200)
                    t.error = reply->errorString();
                else
                    t.drain(reply);
            }
            if (t.error.isEmpty() && file.size >= 0 && t.received != file.size)
                t.error = QStringLiteral("文件大小不符");
            if (t.error.isEmpty() && !t.checksum.validate(*reply))
                t.error = QStringLiteral("SHA-1 校验失败");
            if (t.out && t.error.isEmpty() && !t.out->commit()) {
                t.diskError = true;
                t.error = QStringLiteral("保存失败，%1").arg(t.out->errorString());
            }
            t.out.reset();
            done(std::move(t.data), t.error, t.diskError);
        });
    }

    void fetchList(bool includeMirror);
    void install(const QString &id, const QString &root);

private:
    QByteArray jsonBytes(const Artifact &file, const QString &phase);
    bool cached(const Artifact &file, const QString &path, QByteArray *bytes = nullptr);
    void download(const QList<Artifact> &files, const QString &root);

    Installer *owner;
    quint64 serial;
    bool mirror;
    QNetworkAccessManager network;
};

// 同时取两份清单。镜像只负责提供列表，所有可执行内容最终都要由官方清单锚定。
void InstallTask::fetchList(bool includeMirror)
{
    report(includeMirror ? QStringLiteral("BMCLAPI · 核对版本列表") : QStringLiteral("官方 · 获取版本列表"));
    QEventLoop loop;
    const Artifact manifest{QUrl(Manifest), {}, {}, -1};
    int pending = includeMirror ? 2 : 1;
    QString reason;
    QJsonArray fromMirror;
    auto receive = [&](bool viaMirror) {
        request(loop, manifest, {}, viaMirror, [&, viaMirror](const QByteArray &bytes, const QString &failure, bool) {
            const auto list = failure.isEmpty() ? parseList(bytes) : QJsonArray();
            if (viaMirror) {
                fromMirror = list;
            } else if (!list.isEmpty()) {
                official = list;
                writeList(bytes);
            } else {
                reason = failure.isEmpty() ? QStringLiteral("清单格式无效") : failure;
            }
            if (--pending == 0)
                loop.quit();
            else if (!viaMirror && !official.isEmpty()) {
                // 可信清单已返回时，最多再等半秒让镜像完成，避免故障节点拖住整个页面。
                QTimer::singleShot(500, &loop, &QEventLoop::quit);
            }
        });
    };
    if (includeMirror)
        receive(true);
    receive(false);
    // 某一端卡住时允许另一端先完成；超时后离开本地事件循环即断开所有回调。
    QTimer::singleShot(6500, &loop, &QEventLoop::quit);
    wait(loop);
    if (stopped())
        return;
    if (official.isEmpty())
        official = readList();
    // 当官方清单与镜像同步时直接使用镜像；若不同，以已验证的清单为准。
    listing = (!fromMirror.isEmpty() && (official.isEmpty() || fromMirror == official)) ? fromMirror : official;
    if (listing.isEmpty())
        error = QStringLiteral("无法加载版本列表，%1。").arg(reason.isEmpty() ? QStringLiteral("连接超时") : reason);
}

// 现有文件不能仅凭长度判定可用。逐块校验散列，在修复时只重新下载丢失或损坏的文件。
bool InstallTask::cached(const Artifact &file, const QString &path, QByteArray *bytes)
{
    QFile source(path);
    if (source.size() != file.size || !source.open(QIODevice::ReadOnly))
        return false;
    Net::ChecksumValidator checksum(QCryptographicHash::Sha1);
    while (!source.atEnd() && !stopped()) {
        auto data = source.read(Block);
        if (data.isEmpty() || source.pos() > file.size)
            return false;
        checksum.write(data);
        if (bytes)
            *bytes += data;
    }
    return !stopped() && source.pos() == file.size && checksum.hash().toHex() == file.sha1;
}

QByteArray InstallTask::jsonBytes(const Artifact &file, const QString &phase)
{
    // 版本 JSON 的大小不在 v2 清单中，因此使用硬上限。资源索引有明确的预期字节数。
    if (!validOrigin(file.url) || !validHash(file.sha1) || file.size > MaxJson) {
        error = QStringLiteral("元数据地址、大小或摘要无效。");
        return {};
    }
    for (int attempt = mirror ? 0 : 1; attempt <= 1 && !stopped(); ++attempt) {
        report((attempt == 0 ? QStringLiteral("BMCLAPI · ") : QStringLiteral("官方 · ")) + phase);
        QEventLoop loop;
        QByteArray bytes;
        QString reason;
        request(loop, file, {}, attempt == 0, [&](QByteArray data, const QString &failure, bool) {
            bytes = std::move(data);
            reason = failure;
            loop.quit();
        });
        wait(loop);
        if (reason.isEmpty())
            return bytes;
        if (attempt == 0)
            qWarning() << "BMCLAPI 元数据不可用，改用官方源" << reason;
        else
            error = QStringLiteral("%1失败，%2。").arg(phase, reason);
    }
    return {};
}

void InstallTask::install(const QString &id, const QString &root)
{
    // 入口只信任指定版本号，重新从可信清单查找下载地址和摘要，防止镜像同时替换二者。
    if (official.isEmpty())
        official = readList();
    auto findVersion = [&] {
        for (const auto &item : std::as_const(official)) {
            const auto obj = item.toObject();
            if (obj.value("id").toString() == id)
                return obj;
        }
        return QJsonObject();
    };
    auto entry = findVersion();
    if (entry.isEmpty()) {
        fetchList(false);
        entry = findVersion();
    }
    if (stopped())
        return;
    if (entry.isEmpty()) {
        error = QStringLiteral("无法核对 %1 的官方版本摘要，请检查网络并刷新版本列表。").arg(id);
        return;
    }
    // 固定数据根，后续所有写入均须通过 safeTarget 检查。
    if (!QDir::isAbsolutePath(root) || !QDir().mkpath(root)) {
        error = QStringLiteral("无法访问游戏数据目录。");
        return;
    }
    const QString canonical = QFileInfo(root).canonicalFilePath();
    const Artifact metadata{QUrl(entry.value("url").toString()), {}, entry.value("sha1").toString().toLatin1(), -1};
    version = QJsonDocument::fromJson(jsonBytes(metadata, QStringLiteral("获取版本信息"))).object();
    if (stopped() || !error.isEmpty())
        return;
    if (version.value("id").toString() != id) {
        error = QStringLiteral("版本信息与所选版本不一致。");
        return;
    }

    // 和启动端共用同一个平台筛选器，防止 classpath 与安装结果不一致。
    GamePlan plan;
    if (!makePlan(version, plan, error))
        return;
    const auto &index = plan.assetIndex;
    const auto indexPath = safeTarget(canonical, index.path);
    if (indexPath.isEmpty() || index.size > MaxJson) {
        error = QStringLiteral("资源索引路径或大小无效。");
        return;
    }
    QByteArray data;
    if (!cached(index, indexPath, &data)) {
        data = jsonBytes(index, QStringLiteral("获取资源索引"));
        if (stopped() || !error.isEmpty())
            return;
        QSaveFile out(indexPath);
        if (!QDir().mkpath(QFileInfo(indexPath).absolutePath()) || !out.open(QIODevice::WriteOnly)
            || out.write(data) != data.size() || !out.commit()) {
            error = QStringLiteral("无法写入资源索引，请检查磁盘空间与权限。");
            return;
        }
    }

    // 多个逻辑名称可能指向相同内容。磁盘路径只由校验过的散列生成，不使用资源名。
    const auto objects = QJsonDocument::fromJson(data).object().value("objects").toObject();
    if (objects.isEmpty()) {
        error = QStringLiteral("资源索引缺少对象列表。");
        return;
    }
    QHash<QByteArray, qint64> seen;
    plan.files.reserve(plan.files.size() + objects.size());
    for (const auto &value : objects) {
        const auto object = value.toObject();
        const auto hash = object.value("hash").toString().toLatin1();
        const auto size = object.value("size").toInteger(-1);
        if (size < 0 || !validHash(hash) || seen.value(hash, size) != size) {
            error = QStringLiteral("资源索引包含无效的大小或散列。");
            return;
        }
        if (seen.contains(hash))
            continue;
        seen.insert(hash, size);
        const auto key = QString::fromLatin1(hash.left(2) + "/" + hash);
        plan.files.append(Artifact{QUrl("https://resources.download.minecraft.net/" + key),
                                   "assets/objects/" + key, hash, size});
    }
    download(plan.files, canonical);
}

void InstallTask::download(const QList<Artifact> &files, const QString &root)
{
    QEventLoop loop;
    const int total = static_cast<int>(files.size());
    int next = 0;
    int active = 0;
    int done = 0;
    int mirrorFailures = 0;
    int officialActive = 0;
    QElapsedTimer refresh;
    refresh.start();

    // 界面每秒最多刷新十余次。网络失败后单文件换源，连续失败则剩余队列直接走官方。
    auto update = [&](bool force = false) {
        if (!force && refresh.elapsed() < 80)
            return;
        refresh.restart();
        const auto source = !mirror || mirrorFailures >= Parallel ? QStringLiteral("官方")
                          : officialActive ? QStringLiteral("BMCLAPI / 官方") : QStringLiteral("BMCLAPI");
        report(source + QStringLiteral(" · 校验与下载"), done, total);
    };

    std::function<void()> pump;
    std::function<void(const Artifact &, const QString &, bool, int)> start;
    start = [&](const Artifact &file, const QString &path, bool viaMirror, int attempt) {
        if (!viaMirror)
            ++officialActive;
        request(loop, file, path, viaMirror, [&, file, path, viaMirror, attempt](QByteArray, const QString &failure, bool disk) {
            if (!viaMirror)
                --officialActive;
            if (!failure.isEmpty()) {
                // 镜像失败立即尝试同一文件的官方地址；官方遇到临时故障再延迟重试一次。
                if (!disk && viaMirror && attempt == 0) {
                    ++mirrorFailures;
                    qWarning() << "BMCLAPI 下载失败，回退官方源" << file.path << failure;
                    start(file, path, false, 1);
                    update();
                    return;
                }
                // 个别节点出现瞬时故障时，错开重试时间。大文件在第三次请求时重新调度镜像。
                if (!disk && attempt < 3) {
                    QTimer::singleShot(400 * attempt, &loop, [&, file, path, attempt] {
                        if (!stopped())
                            start(file, path, mirror && attempt == 1, attempt + 1);
                    });
                    return;
                }
                error = QStringLiteral("%1，%2。").arg(file.path, failure);
                loop.quit();
                return;
            }
            if (viaMirror && mirrorFailures < Parallel)
                mirrorFailures = 0;
            --active;
            ++done;
            pump();
        });
    };

    // 只为运行中的文件创建连接和临时文件。校验大量已有缓存时定期让出事件循环处理网络。
    pump = [&] {
        QElapsedTimer slice;
        slice.start();
        while (active < Parallel && next < total && !stopped()) {
            const auto &file = files.at(next++);
            const auto path = safeTarget(root, file.path);
            if (path.isEmpty() || !validOrigin(file.url) || file.size < 0 || !validHash(file.sha1)) {
                error = QStringLiteral("文件路径、来源或校验信息不安全，已停止下载。");
                loop.quit();
                return;
            }
            if (cached(file, path)) {
                ++done;
            } else if (!stopped()) {
                ++active;
                const bool preferMirror = mirror && mirrorFailures < Parallel;
                start(file, path, preferMirror, preferMirror ? 0 : 1);
            }
            if (slice.elapsed() >= 24 && next < total) {
                QTimer::singleShot(0, &loop, pump);
                break;
            }
        }
        update(done == total);
        if (stopped() || done == total)
            loop.quit();
    };
    update(true);
    pump();
    if (done < total && error.isEmpty())
        wait(loop);
}

Installer::Installer(QObject *parent) : QObject(parent)
{
    // 构造时不创建网络管理器，也不启动线程，首次点击安装才消耗网络资源。
    m_pool.setMaxThreadCount(1);
    m_pool.setExpiryTimeout(1000);
}

Installer::~Installer()
{
    // 等待后台对象在原线程释放，不让网络回调触碰已析构的界面。
    ++m_serial;
    emit interrupt();
    m_pool.waitForDone();
}

void Installer::fetchVersions(bool useMirror)
{
    begin(true, useMirror, {}, {});
}

void Installer::install(const QJsonObject &entry, const QString &root, bool useMirror)
{
    begin(false, useMirror, entry, root);
}

void Installer::cancel()
{
    if (!m_running)
        return;
    ++m_serial;
    m_running = false;
    emit interrupt();
    emit cancelled();
}

void Installer::begin(bool listOnly, bool useMirror, const QJsonObject &entry, const QString &root)
{
    // 切换来源或重新安装时立即废弃旧操作，确保结果不会覆盖新选择。
    const auto id = ++m_serial;
    if (m_running)
        emit interrupt();
    m_running = true;
    m_pool.start([this, id, listOnly, useMirror, entry, root, trusted = m_official] {
        if (m_serial.load() != id)
            return;
#ifdef __GLIBC__
        // 在安装任务的网络对象和临时索引析构后归还空闲堆页，不影响首屏与下载吞吐。
        const auto reclaim = qScopeGuard([listOnly] {
            if (!listOnly)
                malloc_trim(0);
        });
#endif
        InstallTask task(this, id, useMirror);
        if (listOnly) {
            task.fetchList(useMirror);
        } else {
            task.official = trusted;
            task.install(entry.value("id").toString(), root);
        }
        if (task.stopped())
            return;

        // 回到主线程缓存可信清单，并保证每次操作至多发出一个完成事件。
        QMetaObject::invokeMethod(this, [this, id, listOnly, official = task.official,
                                        listing = task.listing, version = task.version, error = task.error] {
            if (m_serial.load() != id)
                return;
            m_running = false;
            m_official = official;
            if (!error.isEmpty()) {
                qWarning() << "原版安装器" << error;
                emit failed(error);
            } else if (listOnly) {
                emit versionsReady(listing);
            } else {
                emit installed(version);
            }
        }, Qt::QueuedConnection);
    });
}
