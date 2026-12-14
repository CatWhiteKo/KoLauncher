#include "CurseForge.h"
#include "ModLoader.h"
#include <QCryptographicHash>
#include <QDir>
#include <QEventLoop>
#include <QJsonDocument>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QRegularExpression>
#include <QSaveFile>
#include <QStandardPaths>
#include <QTemporaryDir>
#include <QUrlQuery>
#include <QUuid>
#include <algorithm>
#include <memory>

namespace CurseForge {
namespace {
// 官方 REST API 的加载器编号与整合包清单中的小写名称相互映射。
const QHash<QString,int> loaderIds{{"forge",1},{"fabric",4},{"quilt",5},{"neoforge",6}};
const QHash<int,QString> folders{{Mod,"mods"},{Resource,"resourcepacks"},{Shader,"shaderpacks"}};
constexpr qint64 maxFile = 2LL * 1024 * 1024 * 1024;

// 只允许官方 CDN 链接，不能从项目编号自行拼接下载地址绕过作者的分发选择。
bool validCdn(const QUrl &url)
{
    return url.isValid() && url.scheme() == "https" && url.userInfo().isEmpty() && url.port(443) == 443
        && !url.hasFragment() && (url.host().endsWith(".forgecdn.net") || url.host() == "www.curseforge.com");
}

QByteArray digestOf(const QJsonObject &file)
{
    // CurseForge 的哈希枚举 1 为 SHA-1，不能退回只比较文件名和大小。
    static const QRegularExpression sha(R"(\A[0-9a-fA-F]{40}\z)");
    for (const auto item : file.value("hashes").toArray()) {
        const auto entry = item.toObject();
        const auto value = entry.value("value").toString();
        if (entry.value("algo").toInt() == 1 && sha.match(value).hasMatch())
            return value.toLower().toLatin1();
    }
    return {};
}

bool link(const QString &path)
{
    const QFileInfo info(path);
    return info.isSymLink() || info.isJunction();
}

// 远程名字只可作一个普通文件名，兼顾 Windows 设备名、分隔符和数据流。
bool safeName(const QString &name, int kind)
{
    static const QRegularExpression invalid(R"([\\/:*?"<>|\x00-\x1f]|^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$))",
                                            QRegularExpression::CaseInsensitiveOption);
    return name.size() > 4 && name.size() <= 240 && !name.startsWith('.') && !invalid.match(name).hasMatch()
        && name.endsWith(kind == Mod ? ".jar" : ".zip", Qt::CaseInsensitive);
}

bool writeJson(const QString &path, const QJsonObject &obj)
{
    const auto bytes = QJsonDocument(obj).toJson(QJsonDocument::Compact);
    QSaveFile out(path);
    return !link(path) && out.open(QIODevice::WriteOnly) && out.write(bytes) == bytes.size() && out.commit();
}

struct Entry {
    QJsonObject file;
    int kind;
    QString destination, cached;
};
}

QString loaderName(const QString &id)
{
    static const QHash<QString,QString> names{{"fabric","Fabric"},{"quilt","Quilt"},{"forge","Forge"},{"neoforge","NeoForge"}};
    return names.value(id, id.isEmpty() ? QStringLiteral("原版") : id);
}

// 每项任务持有独立的网络管理器和密钥快照。所有方法仅在同一个后台线程调用。
class Worker {
public:
    Worker(Service *service, quint64 serial, const QByteArray &key) : service(service), id(serial), key(key) {}
    Service *service;
    quint64 id;
    QByteArray key;
    QString error;
    QUrl blocked;
    QNetworkAccessManager network;

    bool stopped() const { return service->serial.load() != id; }
    bool fail(const QString &why) { error = why; return false; }

    template<typename F> void post(F callback)
    {
        // 返回 UI 前再次核对请求序号，切换类别、快速输入或关闭界面不会显示旧结果。
        QMetaObject::invokeMethod(service,[target=service, serial=id, callback] {
            if (target->serial.load() == serial)
                callback(target);
        },Qt::QueuedConnection);
    }

    void report(const QString &stage,int done=0,int total=0)
    {
        post([=](Service *s){ emit s->progress(stage,done,total); });
    }

    // JSON 只访问固定 API 源，文件请求只发给 CDN。两者从不共享带密钥的请求头。
    QByteArray request(QUrl url,const QJsonObject &body={},QSaveFile *sink=nullptr,qint64 size=0)
    {
        const bool api = !sink;
        if (api && (key.trimmed().isEmpty() || key.contains('\n') || key.contains('\r'))) {
            fail("请先配置 CurseForge API Key。");
            return {};
        }
        for (int redirects=0; redirects<=4 && !stopped(); ++redirects) {
            if (api ? (url.scheme()!="https" || url.authority()!="api.curseforge.com") : !validCdn(url)) {
                fail("CurseForge 返回了不受信任的下载地址。");
                return {};
            }
            QNetworkRequest req(url);
            req.setAttribute(QNetworkRequest::RedirectPolicyAttribute,QNetworkRequest::ManualRedirectPolicy);
            req.setTransferTimeout(api ? 18000 : 45000);
            req.setRawHeader("User-Agent","KoLauncher");
            if (api) {
                req.setRawHeader("x-api-key",key);
                req.setRawHeader("Accept","application/json");
                if (!body.isEmpty())
                    req.setHeader(QNetworkRequest::ContentTypeHeader,"application/json");
            }
            QEventLoop loop;
            auto *reply = body.isEmpty() ? network.get(req) : network.post(req,QJsonDocument(body).toJson(QJsonDocument::Compact));
            reply->setReadBufferSize(256*1024);
            QByteArray data;
            QCryptographicHash hash(QCryptographicHash::Sha1);
            qint64 received = 0;
            // 分块读取成功响应，锁定字节数上限，错误正文不写入文件或日志。
            auto drain = [&] {
                if (reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt()!=200) {
                    reply->readAll();
                    return;
                }
                while (reply->bytesAvailable() && error.isEmpty() && !stopped()) {
                    const auto chunk = reply->read(128*1024);
                    if (chunk.isEmpty())
                        break;
                    received += chunk.size();
                    if (received > (api ? 16*1024*1024 : size))
                        fail("CurseForge 响应超过预期大小。");
                    else if (api)
                        data += chunk;
                    else if (sink->write(chunk) != chunk.size())
                        fail("写入下载文件失败，请检查磁盘空间。");
                    else
                        hash.addData(chunk);
                }
                if (!error.isEmpty())
                    reply->abort();
            };
            QObject::connect(reply,&QIODevice::readyRead,&loop,drain);
            QObject::connect(reply,&QNetworkReply::finished,&loop,&QEventLoop::quit);
            QObject::connect(service,&Service::interrupted,&loop,&QEventLoop::quit,Qt::QueuedConnection);
            if (!stopped() && !reply->isFinished())
                loop.exec();
            reply->deleteLater();
            if (stopped() || !error.isEmpty())
                return {};
            drain();
            if (!error.isEmpty())
                return {};
            int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
            if (!api && status>=300 && status<400) {
                url = url.resolved(reply->attribute(QNetworkRequest::RedirectionTargetAttribute).toUrl());
                continue;
            }
            if (status!=200 || reply->error()!=QNetworkReply::NoError) {
                if (api && (status==401 || status==403))
                    fail("CurseForge 拒绝访问，请检查 API Key 及授权状态。");
                else if (status==429)
                    fail("CurseForge 请求过于频繁，请稍后重试。");
                else if (status==404)
                    fail("未找到项目或文件，可能已下架。");
                else
                    fail(QString("CurseForge 请求失败（%1）。").arg(status ? QString("HTTP %1").arg(status) : QString("网络错误 %1").arg(int(reply->error()))));
                return {};
            }
            if (!api && received != size)
                fail("文件长度校验失败。");
            return api ? data : hash.result().toHex();
        }
        fail("下载重定向次数过多。");
        return {};
    }

    QJsonObject api(const QString &path,const QUrlQuery &query={},const QJsonObject &body={})
    {
        QUrl url("https://api.curseforge.com/v1/"+path);
        url.setQuery(query);
        const auto response = QJsonDocument::fromJson(request(url,body)).object();
        if (!stopped() && error.isEmpty() && !response.value("data").isArray())
            fail("CurseForge 返回的项目列表格式无效。");
        return response;
    }

    QJsonObject list(const Query &q)
    {
        // 搜索与文件列表沿用同一游戏版本及加载器限制。用户文本作为单个查询值编码。
        QUrlQuery params;
        if (!q.project) {
            params.addQueryItem("gameId","432");
            params.addQueryItem("classId",QString::number(q.kind));
            params.addQueryItem("sortField",QString::number(q.sort));
            params.addQueryItem("sortOrder","desc");
            if (!q.term.isEmpty())
                params.addQueryItem("searchFilter",QString::fromLatin1(QUrl::toPercentEncoding(q.term)));
        }
        if (!q.minecraft.isEmpty()) {
            params.addQueryItem("gameVersion",q.minecraft);
            if (loaderIds.contains(q.loader))
                params.addQueryItem("modLoaderType",QString::number(loaderIds.value(q.loader)));
        }
        params.addQueryItem("index",QString::number(q.index));
        // 官方要求起始下标和页长之和不超过 10000，最后一页按余量缩短。
        params.addQueryItem("pageSize",QString::number(qMin(PageSize,10000-q.index)));
        return api(q.project ? QString("mods/%1/files").arg(q.project) : QStringLiteral("mods/search"),params);
    }

    // 摘要先用于核对本地缓存和原有文件，再用于绑定用户确认时预览的整合包。
    QByteArray hashFile(const QString &path)
    {
        QFile input(path);
        if (!input.open(QIODevice::ReadOnly) || input.size()<=0 || input.size()>maxFile)
            return {};
        QCryptographicHash hash(QCryptographicHash::Sha1);
        while (!input.atEnd() && !stopped()) {
            const auto block = input.read(256*1024);
            if (block.isEmpty() || input.pos()>maxFile)
                return {};
            hash.addData(block);
        }
        return stopped() ? QByteArray{} : hash.result().toHex();
    }

    bool unavailable(qint64 project, const QString &name)
    {
        // 仅引导用户查看原站，无法分发的文件不会尝试其他镜像或手工拼接 CDN。
        blocked = QUrl(QString("https://www.curseforge.com/projects/%1").arg(project));
        return fail(QString("项目 %1（%2）未提供可分发的文件，请在 CurseForge 核对。").arg(name).arg(project));
    }

    QString cache(const QJsonObject &file)
    {
        const auto sha = digestOf(file);
        const qint64 size = file.value("fileLength").toInteger();
        const QUrl url(file.value("downloadUrl").toString());
        if (!validCdn(url) || !file.value("isAvailable").toBool()) {
            unavailable(file.value("modId").toInteger(),file.value("fileName").toString());
            return {};
        }
        if (sha.isEmpty() || size<=0 || size>maxFile) {
            fail("文件缺少有效的 SHA-1，或大小超过 2 GiB。");
            return {};
        }
        // 临时下载与实例分离，所有文件通过校验后才会进入目标目录。
        const auto base = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
        const auto dir = base+"/curseforge";
        const auto path = dir+"/"+QString::fromLatin1(sha);
        if (base.isEmpty() || link(base) || link(dir) || link(path) || !QDir().mkpath(dir)) {
            fail("无法访问 CurseForge 下载缓存。");
            return {};
        }
        if (QFileInfo(path).size()==size && hashFile(path)==sha)
            return path;
        QSaveFile sink(path);
        if (!sink.open(QIODevice::WriteOnly)) {
            fail("无法写入 CurseForge 下载缓存。");
            return {};
        }
        const auto got = request(url,{},&sink,size);
        if (stopped() || !error.isEmpty())
            return {};
        if (got!=sha || !sink.commit()) {
            fail("下载校验或保存失败，未安装此文件。");
            return {};
        }
        return path;
    }

    // 按整合包清单批量取得精确文件，不用最新版替代作者锁定的文件。
    bool resolvePack(const CursePack::Manifest &pack,bool optional,QList<Entry> &entries)
    {
        QList<CursePack::File> selected;
        for (const auto &item : pack.files)
            if (item.required || optional)
                selected.append(item);
        for (int start=0; start<selected.size() && !stopped(); start+=50) {
            report("核对整合包文件",start,selected.size());
            const auto batch = selected.mid(start,50);
            QJsonArray ids;
            for (const auto &f : batch)
                ids.append(f.fileId);
            auto files = api("mods/files",{},{{"fileIds",ids}}).value("data").toArray();
            if (!error.isEmpty() || stopped())
                return false;
            QHash<qint64,QJsonObject> byId;
            for (const auto &f : files)
                byId.insert(f.toObject().value("id").toInteger(),f.toObject());
            for (const auto &f : batch) {
                const auto data = byId.value(f.fileId);
                if (data.value("modId").toInteger()!=f.projectId)
                    return unavailable(f.projectId,QString::number(f.fileId));
                entries.append(Entry{data,0,{},{}});
            }
        }
        return !stopped();
    }

    // 单独安装模组时递归查找必需依赖，优先使用相同 MC/加载器的正式版，按项目去重防止循环。
    bool resolveMod(const Install &install,QList<Entry> &entries,const QJsonObject &previous)
    {
        QSet<qint64> seen{install.file.value("modId").toInteger()};
        QSet<qint64> incompatible;
        for (int i=0; i<entries.size() && !stopped(); ++i) {
            const auto dependencies = entries.at(i).file.value("dependencies").toArray();
            for (const auto &d : dependencies) {
                const auto id = d.toObject().value("modId").toInteger();
                const auto relation = d.toObject().value("relationType").toInt();
                if (relation==5)
                    incompatible.insert(id);
                if (relation!=3 || seen.contains(id))
                    continue;
                if (id<=0 || seen.size()>=128)
                    return fail("模组依赖无效或过多，已停止安装。");
                seen.insert(id);
                // 已由本实例安装的依赖保留精确版本，但必须仍在原目录且摘要相同。
                const auto known = previous.value(QString::number(id)).toObject();
                const auto name = known.value("file").toString();
                const auto path = install.instance.gameDir()+"/mods/"+name;
                if (safeName(name,Mod) && !link(path) && QFileInfo(path).isFile()
                    && !known.value("sha1").toString().isEmpty() && hashFile(path)==known.value("sha1").toString().toLatin1())
                    continue;
                report(QString("解析必需依赖 · %1").arg(id));
                Query q;
                q.kind=Mod;
                q.project=id;
                q.minecraft=install.instance.version;
                q.loader=install.loader;
                const auto choices = list(q).value("data").toArray();
                if (!error.isEmpty() || stopped())
                    return false;
                QJsonObject candidate;
                for (const auto &row : choices) {
                    const auto f = row.toObject();
                    if (f.value("modId").toInteger()!=id || !f.value("isAvailable").toBool()
                        || f.value("downloadUrl").toString().isEmpty() || f.value("isServerPack").toBool())
                        continue;
                    if (candidate.isEmpty() || f.value("releaseType").toInt()==1)
                        candidate=f;
                    if (f.value("releaseType").toInt()==1)
                        break;
                }
                if (candidate.isEmpty())
                    return unavailable(id,"必需依赖");
                entries.append(Entry{candidate,Mod,{},{}});
            }
        }
        for (const auto conflict : incompatible) {
            if (seen.contains(conflict) || previous.contains(QString::number(conflict)))
                return fail(QString("该模组声明与项目 %1 不兼容，已停止安装。").arg(conflict));
        }
        return !stopped();
    }

    bool classify(QList<Entry> &entries)
    {
        // 批量查询项目所属分类和分发许可。文件扩展名本身不足以区分资源包与光影。
        for (int i=0;i<entries.size() && !stopped();i+=50) {
            QJsonArray ids;
            const int end = qMin(i+50,int(entries.size()));
            for (int j=i;j<end;++j)
                ids.append(entries.at(j).file.value("modId"));
            auto mods = api("mods",{},{{"modIds",ids}}).value("data").toArray();
            if (!error.isEmpty() || stopped())
                return false;
            QHash<qint64,QJsonObject> byId;
            for (const auto &mod : mods)
                byId.insert(mod.toObject().value("id").toInteger(),mod.toObject());
            for (int j=i;j<end;++j) {
                auto &item=entries[j];
                const auto project=item.file.value("modId").toInteger();
                const auto data=byId.value(project);
                const auto kind=data.value("classId").toInt();
                if (data.value("gameId").toInt()!=432 || !data.value("allowModDistribution").toBool(true)
                    || item.file.value("downloadUrl").toString().isEmpty() || !item.file.value("isAvailable").toBool())
                    return unavailable(project,item.file.value("fileName").toString());
                if (!folders.contains(kind) || (item.kind && item.kind!=kind)
                    || !safeName(item.file.value("fileName").toString(),kind) || item.file.value("isServerPack").toBool())
                    return fail(QString("项目 %1 不是支持的客户端模组、资源包或光影。").arg(project));
                item.kind=kind;
            }
        }
        return !stopped();
    }

    void install(const Install &r)
    {
        // 新整合包只使用独立的随机目录，最后由主线程提交实例清单。单文件安装不改写现有存档。
        const bool pack=r.kind==Pack;
        const auto parent=r.root+"/instances";
        const auto dir=pack ? parent+"/"+QUuid::createUuid().toString(QUuid::Id128) : r.instance.path;
        const auto game=dir+"/.minecraft";
        if (!QDir::isAbsolutePath(r.root) || link(parent) || link(dir) || link(game)
            || QFileInfo(dir).absolutePath()!=QDir(parent).absolutePath() || (pack && QFileInfo::exists(dir))) {
            fail("实例目录无效或含有符号链接。");
            return;
        }
        if (!pack && (!QFileInfo(game).isDir() || r.instance.metadata().isEmpty())) {
            fail("请先修复目标实例再安装。");
            return;
        }
        // 本地清单不保存 URL 和密钥，仅保存已安装项目与文件摘要，用于去重及冲突检查。
        QJsonObject previous;
        QFile lock(dir+"/curseforge.json");
        if (link(lock.fileName()) || (lock.exists() && (lock.size()>8*1024*1024 || !lock.open(QIODevice::ReadOnly)))) {
            fail("无法读取实例的 CurseForge 安装记录。");
            return;
        }
        if (lock.isOpen()) {
            auto doc=QJsonDocument::fromJson(lock.readAll());
            lock.close();
            if (!doc.isObject()) {
                fail("实例的 CurseForge 安装记录已损坏。");
                return;
            }
            previous=doc.object();
        }
        QList<Entry> entries;
        const auto &manifest=r.pack.manifest;
        const QString loader=pack ? manifest.loader : (r.kind==Mod ? r.loader : r.instance.loader);
        const QString mc=pack ? manifest.mc : r.instance.version;
        const QString version=pack ? manifest.loaderVersion : r.instance.loaderVersion;
        if (pack) {
            if (r.pack.sha1.isEmpty() || hashFile(r.pack.path)!=r.pack.sha1 || r.vanilla.value("id").toString()!=mc) {
                fail("整合包已发生变化或游戏版本不匹配，请重新导入。");
                return;
            }
            if (!resolvePack(manifest,r.optional,entries))
                return;
        } else {
            // 变更已安装实例的加载器可能破坏其他模组，必须选择匹配的目标。
            if (r.kind==Mod && (!loaderIds.contains(loader) || (!r.instance.loader.isEmpty() && r.instance.loader!=loader))) {
                fail("模组加载器与目标实例不匹配。");
                return;
            }
            if (!r.file.value("gameVersions").toArray().contains(mc)) {
                fail("所选文件与目标实例的游戏版本不匹配。");
                return;
            }
            entries.append(Entry{r.file,r.kind,{},{}});
            if (r.kind==Mod && !resolveMod(r,entries,previous))
                return;
        }
        if (!classify(entries))
            return;
        // 先将整批内容下载到按散列命名的缓存，下载失败不动已有游戏文件。
        QSet<QString> names;
        int done=0;
        for (auto &entry : entries) {
            if (stopped())
                return;
            const auto name=entry.file.value("fileName").toString();
            const auto id=QString::number(entry.file.value("modId").toInteger());
            const auto folder=game+"/"+folders.value(entry.kind);
            entry.destination=folder+"/"+name;
            if (entry.kind==Mod && loader.isEmpty()) {
                fail("整合包包含模组，但未声明加载器。");
                return;
            }
            if (link(folder) || link(entry.destination) || names.contains(entry.destination.toCaseFolded())) {
                fail("目标路径含链接或文件名重复，已停止安装。");
                return;
            }
            names.insert(entry.destination.toCaseFolded());
            const auto old=previous.value(id).toObject().value("file").toString();
            if (old!=name && safeName(old,entry.kind) && QFileInfo::exists(folder+"/"+old)) {
                fail("实例中已有该项目的其他版本，请先移出 "+old);
                return;
            }
            report("下载 "+name,done++,entries.size());
            entry.cached=cache(entry.file);
            if (entry.cached.isEmpty())
                return;
            previous.insert(id,QJsonObject{{"file",name},{"fileId",entry.file.value("id")},
                                           {"sha1",QString::fromLatin1(digestOf(entry.file))}});
        }
        if (stopped())
            return;
        if (pack) {
            report("导入整合包配置");
            CursePack::Manifest checked;
            if (!CursePack::read(r.pack.path,checked,error,game,[this]{ return stopped(); }))
                return;
            if (hashFile(r.pack.path)!=r.pack.sha1 || !writeJson(dir+"/version.json",r.vanilla)) {
                fail("整合包被修改或无法写入原版配置。");
                return;
            }
        }
        // 覆盖目录可能自带同名内容。只复用完全一致的文件，永不覆盖玩家已有内容。
        for (auto &entry : entries) {
            if (!QFileInfo::exists(entry.destination))
                continue;
            if (hashFile(entry.destination)!=digestOf(entry.file)) {
                fail("存在不同内容的同名文件，未覆盖 "+QFileInfo(entry.destination).fileName());
                return;
            }
            entry.cached.clear();
        }
        if (stopped())
            return;
        // 给现有原版添加首个模组时，先将加载器配置放到隔离目录。
        // 安装失败或取消时不会留下与原版组件清单不匹配的 loader.json。
        std::unique_ptr<QTemporaryDir> staging;
        if (!loader.isEmpty() && (pack || (r.kind==Mod && r.instance.loader.isEmpty()))) {
            QString loaderGame=game;
            if (!pack) {
                staging=std::make_unique<QTemporaryDir>(dir+"/.ko-install-XXXXXX");
                loaderGame=staging->path()+"/.minecraft";
                if (!staging->isValid() || !QDir().mkpath(loaderGame)
                    || !QFile::copy(dir+"/version.json",staging->path()+"/version.json")) {
                    fail("无法准备加载器临时目录。");
                    return;
                }
            }
            report("准备 "+loaderName(loader));
            if (!ModLoader::prepare(r.root,loaderGame,mc,loader,version,r.javaPath,[this]{return stopped();},
                                    [this](const QString &msg){ report(msg); },error)) {
                if (error.isEmpty())
                    fail("加载器安装未完成。");
                return;
            }
        }
        // 所有远程依赖已备齐。一次性完成本地提交，避免取消造成只装入部分依赖。
        {
            QMutexLocker guard(&service->transition);
            if (stopped())
                return;
            service->writing=true;
        }
        post([](Service *s) { emit s->committing(); });
        report("写入实例文件");
        for (const auto &entry : entries) {
            if (entry.cached.isEmpty())
                continue;
            const QString dest=QFileInfo(entry.destination).absolutePath();
            if (link(game) || link(dest) || link(entry.destination) || !QDir().mkpath(dest)
                || !QFile::copy(entry.cached,entry.destination)) {
                fail("无法安装 "+QFileInfo(entry.destination).fileName()+"，请检查目录权限。");
                return;
            }
        }
        if (!writeJson(lock.fileName(),previous)) {
            fail("无法保存 CurseForge 安装记录。");
            return;
        }
        // 最后一步才启用新加载器。目标应为原版，不能替换已有配置。
        if (staging && !QFile::copy(staging->path()+"/loader.json",dir+"/loader.json")) {
            fail("无法启用模组加载器，请检查实例目录。");
            return;
        }
        post([dir,name=pack?manifest.name:QString{}](Service *s) { emit s->installed(dir,name); });
    }
};

Service::Service(QObject *parent) : QObject(parent)
{
    // 同一时刻只让一个后台任务写入本地实例，操作取消后自动使旧的 UI 回调失效。
    pool.setMaxThreadCount(1);
    pool.setExpiryTimeout(1000);
    // 成功和失败都在主线程解除写入保护，之后才能允许页面发起下一项任务。
    auto release=[this] {
        QMutexLocker guard(&transition);
        writing=false;
    };
    connect(this,&Service::installed,this,release);
    connect(this,&Service::failed,this,release);
}

Service::~Service()
{
    cancel();
    pool.waitForDone();
}

bool Service::cancel()
{
    {
        QMutexLocker guard(&transition);
        if (writing)
            return false;
        ++serial;
    }
    emit interrupted();
    return true;
}

void Service::run(const QByteArray &key,std::function<void(Worker &)> work)
{
    if (!cancel())
        return;
    const auto id=serial.load();
    pool.start([this,key,id,work=std::move(work)] {
        if (id!=serial.load())
            return;
        Worker worker(this,id,key);
        work(worker);
        if (!worker.stopped() && !worker.error.isEmpty()) {
            qWarning().noquote()<<"CurseForge"<<worker.error;
            worker.post([error=worker.error,url=worker.blocked](Service *s) { emit s->failed(error,url); });
        }
    });
}

void Service::list(const QByteArray &key,const Query &query)
{
    run(key,[query](Worker &w) {
        const auto response = w.list(query);
        if (!w.error.isEmpty() || w.stopped())
            return;
        auto rows=response.value("data").toArray();
        const int total=qMin(10000,response.value("pagination").toObject().value("totalCount").toInt(rows.size()));
        w.post([rows,total](Service *s){ emit s->listed(rows,total); });
    });
}

void Service::preview(const QByteArray &key,const QString &path,const QJsonObject &file)
{
    run(key,[path,file](Worker &w) {
        // 本地 ZIP 不访问远程 API。在线 ZIP 必须首先经过官方 CDN 和摘要验证。
        w.report(path.isEmpty()?"下载整合包":"读取整合包");
        Preview result;
        result.path=path.isEmpty()?w.cache(file):path;
        if (!w.error.isEmpty() || w.stopped())
            return;
        result.sha1=w.hashFile(result.path);
        if (result.sha1.isEmpty()) {
            w.fail("读取失败，请选择不超过 2 GiB 的 CurseForge ZIP 文件。");
            return;
        }
        if (!CursePack::read(result.path,result.manifest,w.error,{},[&w]{return w.stopped();}))
            return;
        w.post([result](Service *s){ emit s->inspected(result); });
    });
}

void Service::install(const QByteArray &key,const Install &request)
{
    run(key,[request](Worker &w) { w.install(request); });
}
} // namespace CurseForge
