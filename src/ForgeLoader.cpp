#include "ForgeLoader.h"
#include "Vanilla.h"
#include "minecraft/GradleSpecifier.h"

#include <QCryptographicHash>
#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QProcess>
#include <QRegularExpression>
#include <QSaveFile>
#include <QSet>
#include <QTemporaryDir>
#include <QTimer>
#include <QVersionNumber>
#include <QXmlStreamReader>
#include <archive.h>
#include <archive_entry.h>
#include <memory>
#include <utility>

namespace {
using Stop = std::function<bool()>;
const QString forgeRepo = "https://maven.minecraftforge.net/net/minecraftforge/forge/";
const QString neoRepo = "https://maven.neoforged.net/releases/net/neoforged/neoforge/";
constexpr qint64 maxProfile = 4 * 1024 * 1024;

// 版本字段只能是发布版本号或官方测试版本标识，不能改变 Maven 目录和进程参数。
bool validNumber(const QString &value)
{
    static const QRegularExpression allowed(R"(\A\d{1,4}(?:\.\d{1,6}){1,4}(?:-(?:alpha|beta|rc)\d*)?\z)");
    return allowed.match(value).hasMatch();
}

// 下载仅使用硬编码的 HTTPS 源。不要把 CurseForge 的密钥或微软令牌发给加载器站点。
QByteArray fetch(const QString &address, qint64 limit, const Stop &cancelled, QString &error)
{
    if (cancelled())
        return {};
    QNetworkAccessManager manager;
    QNetworkRequest request{QUrl(address)};
    request.setRawHeader("User-Agent", "KoLauncher/0.1");
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy);
    request.setTransferTimeout(30000);
    auto *reply = manager.get(request);
    reply->setReadBufferSize(128 * 1024);
    QEventLoop loop;
    QTimer timer;
    QByteArray data;
    // 限制实际接收大小，包括分块响应，防止异常响应耗尽内存。
    auto drain = [&] {
        data += reply->readAll();
        if (data.size() > limit)
            reply->abort();
    };
    QObject::connect(reply,&QIODevice::readyRead,&loop,drain);
    QObject::connect(reply,&QNetworkReply::finished,&loop,&QEventLoop::quit);
    QObject::connect(&timer,&QTimer::timeout,&loop,[&] {
        if (cancelled())
            reply->abort();
    });
    timer.start(100);
    if (!reply->isFinished())
        loop.exec();
    if (cancelled())
        return {};
    if (reply->isReadable())
        drain();
    const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
    if (status != 200 || reply->error() != QNetworkReply::NoError || data.isEmpty() || data.size() > limit) {
        error = QString("无法下载 %1（%2）。").arg(request.url().fileName(),
            status && status != 200 ? QString("HTTP %1").arg(status) : reply->errorString());
        return {};
    }
    return data;
}

// 保留整合包声明的精确版本。只有首次给原版实例添加模组才自动选稳定版。
QString recommended(const QString &mc, const QString &loader, const Stop &cancelled, QString &error)
{
    if (loader == "forge") {
        const auto bytes = fetch("https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json",
                                 maxProfile, cancelled, error);
        const auto promos = QJsonDocument::fromJson(bytes).object().value("promos").toObject();
        return promos.value(mc + "-recommended").toString(promos.value(mc + "-latest").toString());
    }
    // NeoForge 21.1.x 对应 1.21.1，21.0.x 对应 1.21。新年号版本保留完整的游戏版本前缀。
    QStringList parts = mc.split('.');
    if (parts.first() == "1")
        parts.removeFirst();
    while (parts.size() < (mc.startsWith("1.") ? 2 : 3))
        parts << "0";
    const QString prefix = parts.join('.') + '.';
    QXmlStreamReader xml(fetch(neoRepo + "maven-metadata.xml", maxProfile, cancelled, error));
    QVersionNumber latest;
    while (!xml.atEnd()) {
        xml.readNext();
        if (!xml.isStartElement() || xml.name() != QLatin1String("version"))
            continue;
        const auto number = xml.readElementText();
        if (number.startsWith(prefix) && validNumber(number) && !number.contains('-'))
            latest = qMax(latest, QVersionNumber::fromString(number));
    }
    return xml.hasError() ? QString{} : latest.toString();
}

// 只从已校验的官方安装器读取版本描述，不展开任意条目，也不执行来自模组包的脚本。
QJsonObject clientProfile(const QByteArray &bytes)
{
    std::unique_ptr<archive, decltype(&archive_read_free)> reader(archive_read_new(), archive_read_free);
    if (!reader || archive_read_support_format_zip_seekable(reader.get()) != ARCHIVE_OK ||
        archive_read_open_memory(reader.get(), bytes.constData(), bytes.size()) != ARCHIVE_OK)
        return {};
    archive_entry *entry = nullptr;
    while (archive_read_next_header(reader.get(), &entry) == ARCHIVE_OK) {
        if (qstrcmp(archive_entry_pathname(entry), "version.json") != 0)
            continue;
        const auto size = archive_entry_size(entry);
        if (size <= 0 || size > maxProfile)
            return {};
        QByteArray raw(size, Qt::Uninitialized);
        if (archive_read_data(reader.get(), raw.data(), raw.size()) != size)
            return {};
        return QJsonDocument::fromJson(raw).object();
    }
    return {};
}

// 在全新目录中为官方安装器构造最小空白档案；不读取或修改玩家的官方启动器目录。
bool save(const QString &path, const QByteArray &bytes)
{
    QSaveFile file(path);
    return file.open(QIODevice::WriteOnly) && file.write(bytes) == bytes.size() && file.commit();
}

// 复用原版客户端前先在隔离目录复核副本，阻止误将损坏或替换过的 JAR 交给补丁处理器。
bool copyClient(const QString &root, const QString &work, const QString &mc, const QJsonObject &vanilla)
{
    const QString relative = "/versions/" + mc + "/" + mc + ".jar";
    const auto client = vanilla.value("downloads").toObject().value("client").toObject();
    const auto digest = client.value("sha1").toString().toLatin1().toLower();
    const qint64 size = client.value("size").toInteger();
    QFileInfo source(root + relative);
    QFile copy(work + relative);
    QCryptographicHash hash(QCryptographicHash::Sha1);
    return digest.size() == 40 && size > 0 && source.isFile() && !source.isSymLink()
        && source.size() == size && QFile::copy(source.filePath(), copy.fileName())
        && copy.open(QIODevice::ReadOnly) && hash.addData(&copy) && hash.result().toHex() == digest;
}

// 使用固定的运行时子目录；链接及目录联接可能指向整合包以外的用户文件，必须拒绝。
bool regularPath(const QString &base, const QString &relative)
{
    QString path = base;
    for (const auto &part : relative.split('/')) {
        if (part.isEmpty() || part.endsWith('.') || part.endsWith(' ') || part.contains(':') || part.contains('\\'))
            return false;
        path += "/" + part;
        QFileInfo info(path);
        if (info.isSymLink() || info.isJunction())
            return false;
    }
    return true;
}

// 不让子进程继承启动器密钥、命令行注入变量或原启动器的用户资料路径。
QProcessEnvironment environment(const QString &work)
{
    auto env = QProcessEnvironment::systemEnvironment();
    for (const auto *name : {"JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS", "CLASSPATH", "CURSEFORGE_API_KEY"})
        env.remove(name);
    for (const auto *name : {"HOME", "APPDATA", "LOCALAPPDATA", "USERPROFILE"})
        env.insert(name, QDir::toNativeSeparators(work));
    return env;
}

// 用启动器统一的 Java 探测顺序，读取 JVM 实际主版本，不根据路径猜测。
bool runInstaller(const QString &configured, const QString &work, int major, const Stop &cancelled, QString &error)
{
    static const QRegularExpression pattern(R"((?:^|\n)\s*java\.specification\.version\s*=\s*(\d+)\s*(?:\n|$))");
    const auto candidates = loaderJavaCandidates(configured);
    for (const auto &java : candidates) {
        if (cancelled())
            return false;
        QProcess probe;
        probe.setProcessEnvironment(environment(work));
        probe.setWorkingDirectory(work);
        probe.setProcessChannelMode(QProcess::MergedChannels);
        probe.start(java, {"-XshowSettings:properties", "-version"});
        if (!probe.waitForFinished(5000)) {
            probe.kill();
            probe.waitForFinished();
            continue;
        }
        if (pattern.match(QString::fromLocal8Bit(probe.readAll())).captured(1).toInt() != major)
            continue;
        // 显式指定隔离的客户端安装目录，不允许无界面环境自动执行服务端安装。
        QProcess process;
        process.setWorkingDirectory(work);
        process.setProcessEnvironment(environment(work));
        process.setStandardOutputFile(QProcess::nullDevice());
        process.setStandardErrorFile(QProcess::nullDevice());
        const QString dir = QDir::toNativeSeparators(work);
        process.start(java, {"-Djava.awt.headless=true", "-Duser.home=" + dir, "-jar",
                             "installer.jar", "--installClient", dir});
        if (!process.waitForStarted(5000)) {
            error = "无法启动加载器安装程序，请检查 Java 设置。";
            return false;
        }
        // 官方安装器负责依赖和补丁处理，取消时只终止本次创建的安装进程。
        QElapsedTimer elapsed;
        elapsed.start();
        while (process.state() != QProcess::NotRunning) {
            if (cancelled() || elapsed.hasExpired(20 * 60 * 1000)) {
                process.kill();
                process.waitForFinished();
                error = cancelled() ? "已取消加载器安装。" : "加载器安装超时。";
                return false;
            }
            process.waitForFinished(150);
        }
        if (process.exitStatus() == QProcess::NormalExit && process.exitCode() == 0)
            return true;
        error = QString("官方加载器安装失败（退出码 %1），请检查 Java 和官方 Maven 站点连接。").arg(process.exitCode());
        return false;
    }
    error = QString("安装此加载器需要 Java %1，请先在启动器设置中选择对应的 Java。").arg(major);
    return false;
}

// 根据官方 Maven 坐标恢复依赖路径并核对摘要，不能由整合包指定要加载的任意文件。
bool dependencies(const QJsonArray &libs, const QString &base, QStringList &paths, QString &error)
{
    if (libs.isEmpty() || libs.size() > 256) {
        error = "加载器没有有效的客户端依赖清单。";
        return false;
    }
    for (const auto &item : libs) {
        const auto entry = item.toObject();
        const auto name = entry.value("name").toString();
        const GradleSpecifier coord(name);
        const auto file = entry.value("downloads").toObject().value("artifact").toObject();
        const auto rel = coord.toPath();
        const auto digest = file.value("sha1").toString().toLatin1().toLower();
        const qint64 size = file.value("size").toInteger();
        QFile jar(base + "/" + rel);
        QCryptographicHash hash(QCryptographicHash::Sha1);
        if (!coord.valid() || rel != file.value("path").toString() || !regularPath(base, rel)
            || digest.size() != 40 || size <= 0 || size > 256 * 1024 * 1024 || !QFileInfo(jar).isFile()
            || jar.size() != size || !jar.open(QIODevice::ReadOnly) || !hash.addData(&jar)
            || hash.result().toHex() != digest) {
            error = QString("加载器依赖缺失或校验失败，%1。").arg(name);
            return false;
        }
        paths << QDir::toNativeSeparators(jar.fileName());
    }
    return true;
}

// 限制选项，禁止从加载器描述中注入代理、额外入口、账户或令牌参数。
bool arguments(const QJsonObject &args, const QString &base, const QString &mc, const QStringList &paths,
               QStringList &jvm, QStringList &game)
{
    const auto params = args.value("game").toArray();
    const auto vm = args.value("jvm").toArray();
    if (params.isEmpty() || params.size() % 2 != 0 || params.size() > 32 || vm.size() > 64)
        return false;
    static const QStringList keys{"--fml.neoForgeVersion","--fml.forgeVersion","--fml.fmlVersion",
                                  "--fml.neoFormVersion","--fml.mcpVersion"};
    static const QStringList targets{"forgeclient", "forge_client", "neoforgeclient"};
    static const QRegularExpression safeValue(R"(\A[A-Za-z0-9][A-Za-z0-9._+-]{0,95}\z)");
    // 游戏参数仅允许加载器版本、组以及客户端启动目标。
    for (qsizetype i = 0; i < params.size(); i += 2) {
        const auto key = params.at(i).toString();
        const auto value = params.at(i + 1).toString();
        if (!((keys.contains(key) && safeValue.match(value).hasMatch())
              || (key == "--fml.mcVersion" && value == mc)
              || (key == "--fml.forgeGroup" && (value == "net.minecraftforge" || value == "net.neoforged"))
              || (key == "--launchTarget" && targets.contains(value))))
            return false;
        game << key << value;
    }
    // Java 模块开放列表只包含客户端所需的包。普通字符串属性禁止出现路径或启动选项。
    static const QStringList options{"-Djava.net.preferIPv6Addresses=system", "-XX:+UseCompactObjectHeaders",
                                     "-Dfml.pluginLayerLibraries=", "-Dfml.gameLayerLibraries="};
    static const QStringList opens{"java.base/java.util.jar=cpw.mods.securejarhandler",
                                   "java.base/java.lang.invoke=cpw.mods.securejarhandler",
                                   "java.base/java.lang.invoke=ALL-UNNAMED"};
    static const QStringList exports{"java.base/sun.security.util=cpw.mods.securejarhandler",
                                     "jdk.naming.dns/com.sun.jndi.dns=java.naming"};
    static const QRegularExpression names(R"(\A-D(?:ignoreList|mergeModules)=[a-zA-Z0-9_.+,-]{1,4096}\z)");
    const QString library = QDir::toNativeSeparators(base);
    for (qsizetype i = 0; i < vm.size(); ++i) {
        auto key = vm.at(i).toString();
        key.replace("${version_name}",mc);
        if (options.contains(key) || names.match(key).hasMatch()) {
            jvm << key;
        } else if (key == "-DlibraryDirectory=${library_directory}") {
            jvm << "-DlibraryDirectory=" + library;
        } else {
            if (++i >= vm.size())
                return false;
            const auto value = vm.at(i).toString();
            if (key == "-p" || key == "--module-path") {
                // 每个模块必须已经通过依赖列表的路径及摘要校验。
                QStringList modules;
                for (auto module : value.split("${classpath_separator}")) {
                    module.replace("${library_directory}", library);
                    module = QDir::toNativeSeparators(module);
                    if (!paths.contains(module))
                        return false;
                    modules << module;
                }
                jvm << key << modules.join(QDir::listSeparator());
            } else if ((key == "--add-opens" && opens.contains(value))
                       || (key == "--add-exports" && exports.contains(value))
                       || (key == "--add-modules" && value == "ALL-MODULE-PATH")) {
                jvm << key << value;
            } else {
                return false;
            }
        }
    }
    return true;
}
} // namespace

bool ForgeLoader::apply(const QString &root, const QString &, const QString &mc, const QJsonObject &config,
                        QStringList &classPath, QString &mainClass, QStringList &jvm, QStringList &game, QString &error)
{
    // 安装目录使用程序生成的随机标识，不能保存绝对路径或指向其他类型的实例文件。
    static const QRegularExpression validId(R"(\Ako-[a-zA-Z0-9]{6}\z)");
    const auto runtime = config.value("runtime").toString();
    const auto profile = config.value("profile").toObject();
    const auto loader = config.value("loader").toString();
    const auto version = config.value("version").toString();
    const QString relative = "forge/" + runtime + "/libraries";
    const QString base = root + "/" + relative;
    const auto entry = profile.value("mainClass").toString();
    const auto expected = loader == "forge" ? mc + "-forge-" + version : "neoforge-" + version;
    if (!validId.match(runtime).hasMatch() || !validNumber(mc) || !validNumber(version)
        || profile.value("id").toString() != expected
        || !regularPath(root, relative) || profile.value("inheritsFrom").toString() != mc
        || (entry != "cpw.mods.bootstraplauncher.BootstrapLauncher"
            && !(loader == "forge" && entry == "net.minecraftforge.bootstrap.ForgeBootstrap")
            && !(loader == "neoforge" && entry == "net.neoforged.fml.startup.Client"))) {
        error = "加载器客户端入口或版本与当前实例不匹配。";
        return false;
    }
    QStringList paths;
    if (!dependencies(profile.value("libraries").toArray(), base, paths, error))
        return false;
    if (!arguments(profile.value("arguments").toObject(), base, mc, paths, jvm, game)) {
        error = "此加载器版本使用了尚未支持的客户端参数。";
        return false;
    }
    // 覆盖与加载器同坐标的原版依赖，防止同一 Java 模块被两个不同版本同时加载。
    const auto vanilla = QDir::toNativeSeparators(root + "/libraries/");
    const auto prefix = QDir::toNativeSeparators(base + "/");
    QSet<QString> replacements;
    for (const auto &path : std::as_const(paths))
        replacements.insert(QDir::fromNativeSeparators(path.mid(prefix.size())).section('/',0,-3));
    classPath.removeIf([&](const QString &path) {
        return path.startsWith(vanilla) &&
               replacements.contains(QDir::fromNativeSeparators(path.mid(vanilla.size())).section('/',0,-3));
    });
    classPath = paths + classPath;
    mainClass = entry;
    return true;
}

bool ForgeLoader::prepare(const QString &root, const QString &gameDir, const QString &mc,
                          const QString &loader, const QString &version, const QString &javaPath,
                          const Stop &cancelled, const std::function<void(QString)> &progress, QString &error)
{
    // 游戏版本和加载器版本可能来自用户选择的压缩包，在生成 URL 前先限定其格式。
    if ((loader != "forge" && loader != "neoforge") || !validNumber(mc)
        || (!version.isEmpty() && !validNumber(version)) || !regularPath(root,"forge")) {
        error = "Forge 或 NeoForge 版本、目录不合法。";
        return false;
    }
    const bool forge = loader == "forge";
    const QString title = forge ? "Forge" : "NeoForge";
    progress("获取 " + title + " 官方安装器");
    const auto resolved = version.isEmpty() ? recommended(mc,loader,cancelled,error) : version;
    if (!validNumber(resolved) || cancelled()) {
        if (error.isEmpty())
            error = QString("没有找到适用于 %1 的 %2 稳定版。").arg(mc,title);
        return false;
    }
    // 不信任第三方给出的安装地址。先从官方仓库取得校验值，再下载同一路径的安装器。
    const auto coordinate = forge ? mc + "-" + resolved : resolved;
    const auto url = (forge ? forgeRepo : neoRepo) + coordinate + "/" + loader + "-" + coordinate + "-installer.jar";
    const auto expected = fetch(url + ".sha1",1024,cancelled,error).trimmed().toLower();
    if (expected.size() != 40 || cancelled()) {
        if (error.isEmpty())
            error = "无法核对官方加载器安装器摘要。";
        return false;
    }
    const auto installer = fetch(url, 64 * 1024 * 1024, cancelled,error);
    if (installer.isEmpty() || cancelled())
        return false;
    if (QCryptographicHash::hash(installer,QCryptographicHash::Sha1).toHex() != expected) {
        error = "官方加载器安装器 SHA-1 校验失败。";
        return false;
    }
    // 同时核对安装器内部声明，防止 NeoForge 的版本号指向不同的游戏版本。
    const auto profile = clientProfile(installer);
    const auto instance = QFileInfo(gameDir).absolutePath();
    QFile metadata(instance + "/version.json");
    if (profile.value("inheritsFrom").toString() != mc || !metadata.open(QIODevice::ReadOnly)) {
        error = QString("%1 %2 与 Minecraft %3 不匹配或版本配置无法读取。").arg(title,resolved,mc);
        return false;
    }
    const auto bytes = metadata.read(maxProfile);
    const auto vanilla = QJsonDocument::fromJson(bytes).object();
    const int major = vanilla.value("javaVersion").toObject().value("majorVersion").toInt();
    if (vanilla.value("id").toString() != mc || major < 17 || !QDir().mkpath(root + "/forge")) {
        error = "原版游戏元数据无效或加载器目录无法写入。";
        return false;
    }
    // 使用空白目录作为安装器的游戏根，复用已经由原版安装器校验的游戏文件。
    QTemporaryDir stage(root + "/forge/ko-XXXXXX");
    const auto work = stage.path();
    const auto target = work + "/versions/" + mc;
    if (!stage.isValid() || !QDir().mkpath(target) || !save(work + "/launcher_profiles.json", "{\"profiles\":{}}")
        || !save(target + "/" + mc + ".json", bytes) || !copyClient(root,work,mc,vanilla)
        || !save(work + "/installer.jar", installer)) {
        error = "无法准备独立的加载器安装目录，请核对原版文件和写入权限。";
        return false;
    }
    progress(QString("安装 %1 %2 并应用客户端补丁").arg(title,resolved));
    if (cancelled() || !runInstaller(javaPath,work,major,cancelled,error))
        return false;
    // 先按真正的启动规则校验一次生成物，再原子写入实例索引；失败时不会发布半安装的加载器。
    progress("校验 " + title + " 客户端依赖");
    const QJsonObject config{{"minecraft",mc},{"loader",loader},{"version",resolved},
                             {"runtime",QFileInfo(work).fileName()},{"profile",profile}};
    QStringList paths, jvm, game;
    QString main;
    if (cancelled() || !apply(root,gameDir,mc,config,paths,main,jvm,game,error) || cancelled())
        return false;
    if (!save(instance + "/loader.json", QJsonDocument(config).toJson(QJsonDocument::Compact))) {
        error = "无法保存加载器配置。";
        return false;
    }
    stage.setAutoRemove(false);
    return true;
}
