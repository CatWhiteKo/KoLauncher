#include "ModLoader.h"
#include "ForgeLoader.h"
#include "minecraft/GradleSpecifier.h"

#include <QCryptographicHash>
#include <QDir>
#include <QEventLoop>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QRegularExpression>
#include <QSaveFile>
#include <QSet>
#include <QTimer>
#include <QVersionNumber>

namespace {
// 元数据、单个加载器依赖和整个依赖列表都限制规模，不让恶意或错误响应耗尽内存。
constexpr int MetadataLimit = 8 * 1024 * 1024;
constexpr int LibraryLimit = 32 * 1024 * 1024;
constexpr int MaxLibraries = 128;
const QString FabricMaven = QStringLiteral("https://maven.fabricmc.net/");
const QString QuiltMaven = QStringLiteral("https://maven.quiltmc.org/repository/release/");

// 版本来自外部整合包或网络，不允许路径、查询串和环境变量进入下载地址。
bool validVersion(const QString &value)
{
    static const QRegularExpression pattern(R"(\A[A-Za-z0-9][A-Za-z0-9_.+-]{0,127}\z)");
    return pattern.match(value).hasMatch() && !value.endsWith('.');
}

// 加载器配置与 .minecraft 同级，导入 overrides 时不能把加载根切换到包内提供的路径。
QString configPath(const QString &gameDir)
{
    return QFileInfo(gameDir).absoluteDir().filePath("loader.json");
}

// 库目录与原版分离。仅从合法 Maven 坐标推导文件路径，不使用网络提供的本地路径。
QString libraryPath(const QString &root, const QString &coordinate)
{
    const GradleSpecifier spec(coordinate);
    if (!spec.valid() || coordinate.size() > 360)
        return {};
    QString path = root;
    const QString relative = "loader-libraries/" + spec.toPath();
    for (const auto &part : relative.split('/')) {
        path = QDir(path).filePath(part);
        const QFileInfo file(path);
        if (part.endsWith('.') || file.isSymLink() || file.isJunction())
            return {};
    }
    return path;
}

// 每次启动前用锁定的摘要核验这些额外的可执行依赖，也用于再次安装时复用已下载的文件。
bool matches(const QString &path, const QByteArray &sha1, qint64 size)
{
    QFile file(path);
    if (sha1.size() != 40 || !QFileInfo(path).isFile() || file.size() <= 0 || file.size() > LibraryLimit ||
        (size > 0 && size != file.size()) || !file.open(QIODevice::ReadOnly))
        return false;
    QCryptographicHash hash(QCryptographicHash::Sha1);
    return hash.addData(&file) && hash.result().toHex() == sha1;
}

// 只接受加载器发布的客户端入口，不能通过本地配置或整合包改变主类。
QString knotClient(const QString &loader)
{
    return loader == "fabric" ? QStringLiteral("net.fabricmc.loader.impl.launch.knot.KnotClient")
                              : QStringLiteral("org.quiltmc.loader.impl.launch.knot.KnotClient");
}

QString loaderCoordinate(const QString &loader, const QString &version)
{
    return (loader == "fabric" ? "net.fabricmc:fabric-loader:" : "org.quiltmc:quilt-loader:") + version;
}

// Fabric/Quilt 发布的 JVM 参数仅用于启动兼容性，禁止吸收 Java agent、额外 classpath 等任意参数。
bool readJvm(const QJsonArray &args, QStringList &jvm)
{
    static const QSet<QString> allowed = {
        "-XX:+UnlockDiagnosticVMOptions", "-XX:-UseBASE64Intrinsics",
        "-DFabricMcEmu= net.minecraft.client.main.Main "
    };
    for (const auto &arg : args) {
        const auto option = arg.toString();
        if (!allowed.contains(option) || jvm.contains(option))
            return false;
        jvm << option;
    }
    return true;
}

// 使用独立的网络管理器，加载器站点不会收到 CurseForge API 密钥或微软授权信息。
class LoaderDownloads {
public:
    LoaderDownloads(const std::function<bool()> &stop, QString &message) : cancelled(stop), error(message) {}

    QByteArray fetch(const QString &url, int limit)
    {
        if (cancelled()) {
            error = "已取消安装加载器。";
            return {};
        }
        // URL 由下方固定的 Meta、Maven 基址和已校验的版本或坐标组成，拒绝外部跳转。
        QNetworkRequest request{QUrl(url, QUrl::StrictMode)};
        request.setRawHeader("User-Agent", "KoLauncher");
        request.setAttribute(QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy);
        request.setTransferTimeout(30000);
        QEventLoop loop;
        QTimer timer;
        auto *reply = network.get(request);
        reply->setReadBufferSize(128 * 1024);
        QByteArray data;
        // 分块限制累计响应体，既检查网络状态也检查长度，不能把错误页送去解析。
        const auto drain = [&] {
            while (reply->bytesAvailable() > 0 && error.isEmpty()) {
                const auto chunk = reply->read(128 * 1024);
                if (chunk.isEmpty())
                    break;
                if (data.size() + chunk.size() > limit) {
                    error = "加载器服务返回的文件超过大小限制。";
                    reply->abort();
                    return;
                }
                data += chunk;
            }
        };
        QObject::connect(reply, &QNetworkReply::readyRead, &loop, drain);
        QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
        // 工作线程等待网络时仍响应外层任务的取消请求。
        QObject::connect(&timer, &QTimer::timeout, &loop, [&] {
            if (cancelled())
                reply->abort();
        });
        timer.start(100);
        if (!reply->isFinished())
            loop.exec();
        timer.stop();
        const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (cancelled())
            error = "已取消安装加载器。";
        else if (error.isEmpty() && (status != 200 || reply->error() != QNetworkReply::NoError))
            error = QString("下载加载器失败，%1（%2）。").arg(request.url().fileName(),
                    status ? QString("HTTP %1").arg(status) : reply->errorString());
        else if (error.isEmpty())
            drain();
        reply->deleteLater();
        return error.isEmpty() ? data : QByteArray();
    }

    // Fabric 显式标注稳定版本，Quilt API 未按版本号排序，需选出最高的非预览版。
    QString stableVersion(const QString &base, bool fabric)
    {
        const auto versions = QJsonDocument::fromJson(fetch(base, MetadataLimit)).array();
        static const QRegularExpression release(R"(\A\d+\.\d+\.\d+\z)");
        QString selected;
        for (const auto &item : versions) {
            const auto loader = item.toObject().value("loader").toObject();
            const auto version = loader.value("version").toString();
            if (!release.match(version).hasMatch() || (fabric && !loader.value("stable").toBool()))
                continue;
            if (QVersionNumber::fromString(version) > QVersionNumber::fromString(selected))
                selected = version;
        }
        if (error.isEmpty() && selected.isEmpty())
            error = "该游戏版本没有可用的稳定版加载器。";
        return selected;
    }

    bool installLibrary(const QJsonObject &lib, const QString &root, QJsonArray &locked)
    {
        // 忽略描述性字段，仓库必须精确匹配官方发布源，禁止下载至不受控制的位置。
        const QString source = lib.value("url").toString();
        const QString name = lib.value("name").toString();
        const auto path = libraryPath(root, name);
        if ((source != FabricMaven && source != QuiltMaven) || path.isEmpty()) {
            error = "加载器依赖的坐标或仓库无效。";
            return false;
        }
        const QString url = source + GradleSpecifier(name).toPath();
        // 一些官方清单省略了映射表和加载器本体的摘要，须从同源 Maven 读取对应的 SHA-1。
        auto sha1 = lib.value("sha1").toString().toLatin1().toLower();
        if (sha1.isEmpty())
            sha1 = fetch(url + ".sha1", 1024).simplified().split(' ').constFirst().toLower();
        if (!error.isEmpty())
            return false;
        const auto size = lib.value("size").toInteger(-1);
        if (sha1.size() != 40 || QByteArray::fromHex(sha1).toHex() != sha1 || size > LibraryLimit || size == 0) {
            error = "加载器依赖摘要或文件大小无效。";
            return false;
        }
        if (!matches(path, sha1, size)) {
            const auto bytes = fetch(url, size > 0 ? int(size) : LibraryLimit);
            if (!error.isEmpty())
                return false;
            if (!bytes.startsWith("PK") || (size > 0 && bytes.size() != size) ||
                QCryptographicHash::hash(bytes, QCryptographicHash::Sha1).toHex() != sha1) {
                error = QString("加载器依赖校验失败，%1。").arg(name);
                return false;
            }
            // 校验通过再原子落盘。失败和取消不会以残缺文件覆盖已安装的版本。
            QSaveFile output(path);
            if (!QDir().mkpath(QFileInfo(path).absolutePath()) || !output.open(QIODevice::WriteOnly)
                || output.write(bytes) != bytes.size() || !output.commit()) {
                error = QString("无法保存加载器依赖，%1。").arg(name);
                return false;
            }
        }
        locked.append(QJsonObject{{"name", name}, {"sha1", QString::fromLatin1(sha1)}, {"size", QFileInfo(path).size()}});
        return true;
    }

private:
    QNetworkAccessManager network;
    const std::function<bool()> &cancelled;
    QString &error;
};
}

bool ModLoader::prepare(const QString &root, const QString &gameDir, const QString &mc,
                        const QString &loader, const QString &version, const QString &javaPath,
                        const std::function<bool()> &cancelled, const std::function<void(QString)> &progress,
                        QString &error)
{
    error.clear();
    // 先固定目标目录和版本，再决定由哪种加载器安装协议处理此实例。
    const QFileInfo config(configPath(gameDir));
    if (!QDir::isAbsolutePath(root) || !QDir::isAbsolutePath(gameDir) || config.isSymLink() || config.isJunction()
        || !validVersion(mc) || (!version.isEmpty() && !validVersion(version))) {
        error = "加载器安装位置或版本格式无效。";
        return false;
    }
    if (loader == "forge" || loader == "neoforge")
        return ForgeLoader::prepare(root, gameDir, mc, loader, version, javaPath, cancelled, progress, error);
    if (loader != "fabric" && loader != "quilt") {
        error = "该模组加载器尚不受支持。";
        return false;
    }
    // 查询与当前游戏版本对应的元数据。整合包指定版本时不能擅自替换成最新版。
    const bool fabric = loader == "fabric";
    const QString title = fabric ? "Fabric" : "Quilt";
    progress(QString("获取 %1 加载器配置").arg(title));
    const QString base = (fabric ? "https://meta.fabricmc.net/v2/versions/loader/"
                                 : "https://meta.quiltmc.org/v3/versions/loader/") + mc;
    LoaderDownloads downloads(cancelled, error);
    const QString resolved = version.isEmpty() ? downloads.stableVersion(base, fabric) : version;
    if (resolved.isEmpty())
        return false;
    const auto profile = QJsonDocument::fromJson(downloads.fetch(base + "/" + resolved + "/profile/json", MetadataLimit)).object();
    if (!error.isEmpty())
        return false;
    const auto libs = profile.value("libraries").toArray();
    const auto args = profile.value("arguments").toObject();
    QStringList jvm;
    if (profile.value("inheritsFrom").toString() != mc || profile.value("mainClass").toString() != knotClient(loader)
        || !args.value("game").toArray().isEmpty() || !readJvm(args.value("jvm").toArray(), jvm)
        || libs.isEmpty() || libs.size() > MaxLibraries) {
        error = QString("%1 客户端配置与当前版本不兼容。").arg(title);
        return false;
    }
    // 按官方顺序固定类路径，缺少加载器本体时不能发布看似可用的实例。
    QJsonArray locked;
    QSet<QString> coordinates;
    for (const auto &entry : libs) {
        const auto library = entry.toObject();
        const auto name = library.value("name").toString();
        if (coordinates.contains(name) || cancelled()) {
            error = cancelled() ? "已取消安装加载器。" : "加载器清单包含重复依赖。";
            return false;
        }
        coordinates.insert(name);
        progress(QString("安装 %1 %2 · %3/%4").arg(title, resolved).arg(coordinates.size()).arg(libs.size()));
        if (!downloads.installLibrary(library, root, locked))
            return false;
    }
    if (!coordinates.contains(loaderCoordinate(loader, resolved)) || cancelled()) {
        error = cancelled() ? "已取消安装加载器。" : "加载器清单没有包含指定版本的客户端。";
        return false;
    }
    // 最后写入锁定信息，实例目录移动后无需重写任何绝对路径。
    const QJsonObject lock{{"loader", loader}, {"version", resolved}, {"minecraft", mc},
                           {"libraries", locked}, {"jvm", QJsonArray::fromStringList(jvm)}};
    const auto bytes = QJsonDocument(lock).toJson(QJsonDocument::Compact);
    QSaveFile file(config.absoluteFilePath());
    if (!file.open(QIODevice::WriteOnly) || file.write(bytes) != bytes.size() || !file.commit()) {
        error = QString("无法写入 %1 加载器配置。").arg(title);
        return false;
    }
    return true;
}

bool ModLoader::apply(const QString &root, const QString &gameDir, const QJsonObject &metadata,
                      QStringList &classPath, QString &mainClass, QStringList &jvm, QStringList &game,
                      QString &error)
{
    // 原版直接使用原有启动路径。组件声明一旦存在，损坏或缺失一律中止，禁止降级原版。
    if (!metadata.contains("koLoader") && !metadata.contains("koLoaderVersion"))
        return true;
    const auto mc = metadata.value("id").toString();
    const auto loader = metadata.value("koLoader").toString();
    const auto version = metadata.value("koLoaderVersion").toString();
    QFile file(configPath(gameDir));
    if (QFileInfo(file).isSymLink() || QFileInfo(file).isJunction() || file.size() > MetadataLimit
        || !file.open(QIODevice::ReadOnly)) {
        error = "缺少有效的加载器配置，请重新安装加载器。";
        return false;
    }
    const auto config = QJsonDocument::fromJson(file.read(MetadataLimit)).object();
    if (!validVersion(version) || config.value("loader").toString() != loader ||
        config.value("version").toString() != version || config.value("minecraft").toString() != mc) {
        error = "加载器版本与实例不匹配，请重新安装加载器。";
        return false;
    }
    if (loader == "forge" || loader == "neoforge")
        return ForgeLoader::apply(root, gameDir, mc, config, classPath, mainClass, jvm, game, error);
    const auto libraries = config.value("libraries").toArray();
    if ((loader != "fabric" && loader != "quilt") || libraries.isEmpty() || libraries.size() > MaxLibraries
        || !readJvm(config.value("jvm").toArray(), jvm)) {
        error = "实例中的模组加载器配置无效。";
        return false;
    }
    // 从坐标还原每个 JAR，逐个校验摘要后才能放在原版依赖前面。
    QStringList dependencies;
    QSet<QString> coordinates;
    for (const auto &item : libraries) {
        const auto library = item.toObject();
        const auto name = library.value("name").toString();
        const auto path = libraryPath(root, name);
        if (path.isEmpty() || coordinates.contains(name) ||
            !matches(path, library.value("sha1").toString().toLatin1(), library.value("size").toInteger())) {
            error = QString("加载器依赖缺失或校验失败，%1。").arg(name);
            return false;
        }
        coordinates.insert(name);
        dependencies << QDir::toNativeSeparators(path);
    }
    if (!coordinates.contains(loaderCoordinate(loader, version))) {
        error = "加载器客户端缺失，请重新安装。";
        return false;
    }
    classPath = dependencies + classPath;
    mainClass = knotClient(loader);
    return true;
}
