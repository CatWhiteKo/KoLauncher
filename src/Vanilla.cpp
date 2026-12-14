#include "Vanilla.h"
#include "Microsoft.h"
#include "ModLoader.h"
#include "../third_party/mmc/minecraft/GradleSpecifier.h"
#include "../third_party/mmc/minecraft/Rule.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QHash>
#include <QJsonArray>
#include <QProcess>
#include <QRegularExpression>
#include <QSet>
#include <QStandardPaths>
#include <QSysInfo>
#include <QTimer>
#include <utility>

namespace {

// 目录名不能以点开头，也不能包含斜杠、驱动器号、Java 类路径分隔符或通配符。
bool safeId(const QString &id)
{
    static const QRegularExpression pattern(R"(\A[A-Za-z0-9][A-Za-z0-9_.+-]{0,127}\z)");
    return pattern.match(id).hasMatch() && !id.endsWith('.');
}

// 镜像只负责分发内容，清单中的原始 URL 必须指向允许的官方 HTTPS 端点。
bool readArtifact(const QJsonObject &file, const QString &path, Artifact &out)
{
    static const QSet<QString> hosts = {
        "piston-data.mojang.com", "piston-meta.mojang.com", "libraries.minecraft.net",
        "launcher.mojang.com", "launchermeta.mojang.com"
    };
    static const QRegularExpression digest(R"(\A[0-9a-fA-F]{40}\z)");
    const QUrl url(file.value("url").toString(), QUrl::StrictMode);
    const auto sha1 = file.value("sha1").toString();
    const qint64 size = file.value("size").toInteger();
    if (!url.isValid() || url.scheme() != "https" || !hosts.contains(url.authority()) ||
        url.hasQuery() || url.hasFragment() || size <= 0 || !digest.match(sha1).hasMatch())
        return false;
    out = {url, path, sha1.toLatin1().toLower(), size};
    return true;
}

// Mojang 给同系统的多个原生包使用同一条操作系统规则。再按本机 JVM 架构筛掉无用下载。
bool matchesCpu(const QString &classifier)
{
    const bool arm = QSysInfo::buildCpuArchitecture() == "arm64";
    if (classifier.endsWith("-x86"))
        return false;
    if (classifier.endsWith("-arm64") || classifier.endsWith("-aarch_64"))
        return arm;
    if (classifier.endsWith("-x86_64") || classifier == "natives-windows" || classifier == "natives-macos")
        return !arm;
    // 例如 natives-macos-patch 是额外的修补包，不能仅按前缀过滤。
    return true;
}

// 展开原版清单的条件参数。此处只做选择和扁平化，不转义或拼接 shell 命令。
QStringList selectArguments(const QJsonArray &entries)
{
    QStringList result;
    for (const auto &entry : entries) {
        // 显式转成值对象，避免在新版 Qt 中给临时 JSON 只读引用赋值。
        QJsonValue value = entry;
        if (entry.isObject()) {
            const auto conditional = entry.toObject();
            // 只启用正式许可用户的参数，不进入试玩模式。
            if (!rulesAllow(conditional))
                continue;
            value = conditional.value("value");
        }
        if (value.isArray()) {
            for (const auto &item : value.toArray())
                result.append(item.toString());
        } else {
            result.append(value.toString());
        }
    }
    return result;
}

} // namespace

bool makePlan(const QJsonObject &version, GamePlan &plan, QString &error)
{
    // 原版基础清单只允许官方客户端入口。额外加载器由独立的锁定文件验证。
    error.clear();
    plan = {};
    const auto id = version.value("id").toString();
    const auto args = version.value("arguments").toObject();
    const auto index = version.value("assetIndex").toObject();
    const auto indexId = index.value("id").toString();
    const auto libraries = version.value("libraries").toArray();
    plan.javaMajor = version.value("javaVersion").toObject().value("majorVersion").toInt();
    if (!safeId(id) || !safeId(indexId) || plan.javaMajor < 17 ||
        version.value("mainClass").toString() != "net.minecraft.client.main.Main" ||
        args.value("jvm").toArray().isEmpty() || args.value("game").toArray().isEmpty() || libraries.isEmpty()) {
        error = QStringLiteral("清单不完整或版本不受支持，请选择 1.19 起的原版客户端。");
        return false;
    }

    // 官方在这些桌面平台提供了对应的原生库，其他架构不能混用 x64 的二进制文件。
    const auto arch = QSysInfo::buildCpuArchitecture();
    if ((currentSystem != Os_Windows && currentSystem != Os_OSX && currentSystem != Os_Linux) ||
        (arch != "x86_64" && !(currentSystem == Os_OSX && arch == "arm64"))) {
        error = QStringLiteral("此原版客户端缺少 %1 / %2 的本地库。").arg(OpSys_toString(currentSystem), arch);
        return false;
    }

    // 先解析资源索引，其内容由下载层在验证摘要后展开成按哈希共享的文件。
    if (!readArtifact(index, "assets/indexes/" + indexId + ".json", plan.assetIndex)) {
        error = QStringLiteral("资源索引的下载地址、大小或摘要无效。");
        return false;
    }

    // 顺序与 Mojang 清单一致。多条 Maven 记录不能覆盖同一文件。
    QSet<QString> seen;
    for (const auto &item : libraries) {
        const auto library = item.toObject();
        if (!rulesAllow(library))
            continue;
        const GradleSpecifier spec(library.value("name").toString());
        if (!matchesCpu(spec.classifier()))
            continue;
        const auto file = library.value("downloads").toObject().value("artifact").toObject();
        const auto path = spec.toPath();
        Artifact jar;
        if (library.contains("natives") || !spec.valid() || path != file.value("path").toString() ||
            seen.contains(path) || !readArtifact(file, "libraries/" + path, jar) ||
            jar.url.host() != "libraries.minecraft.net" || jar.url.path() != "/" + path) {
            error = QStringLiteral("依赖库记录不符合原版规范，无法安装 %1。").arg(id);
            return false;
        }
        seen.insert(path);
        plan.files.append(jar);
    }

    // 将客户端放在运行类路径末尾。日志配置单独放到 assets，启动时不能作为 JAR 加载。
    Artifact client;
    if (plan.files.isEmpty() ||
        !readArtifact(version.value("downloads").toObject().value("client").toObject(),
                      "versions/" + id + "/" + id + ".jar", client)) {
        error = QStringLiteral("客户端或平台依赖的下载信息不完整。");
        return false;
    }
    plan.files.append(client);
    const auto logging = version.value("logging").toObject().value("client").toObject();
    if (!logging.isEmpty()) {
        const auto file = logging.value("file").toObject();
        const auto fileId = file.value("id").toString();
        Artifact config;
        if (!safeId(fileId) || !fileId.endsWith(".xml") ||
            !readArtifact(file, "assets/log_configs/" + fileId, config)) {
            error = QStringLiteral("日志配置的文件名或校验信息无效。");
            return false;
        }
        plan.files.append(config);
    }
    return true;
}

namespace {

// 源清单不可直接提供任意 JVM 参数，尤其不能在校验前加载 Java Agent 或新主类。
// 只接受原版启动模板，并单独处理需要下一个参数作为值的选项。
bool appendJvmArguments(const QStringList &templates, const QString &natives,
                        const QString &classPath, QStringList &result)
{
    static const QSet<QString> flags = {
        "-XstartOnFirstThread", "-Dos.name=Windows 10", "-Dos.version=10.0",
        "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump",
        "--sun-misc-unsafe-memory-access=allow", "--enable-native-access=ALL-UNNAMED",
        "-XX:StackShadowPages=32"
    };
    static const QSet<QString> nativePaths = {
        "-Djava.library.path=${natives_directory}", "-Djava.library.path=${natives_directory}/java",
        "-Djna.tmpdir=${natives_directory}", "-Djna.tmpdir=${natives_directory}/jna",
        "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}",
        "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}/lwjgl",
        "-Dio.netty.native.workdir=${natives_directory}",
        "-Dio.netty.native.workdir=${natives_directory}/netty"
    };
    bool haveClasspath = false;
    for (qsizetype i = 0; i < templates.size(); ++i) {
        auto arg = templates.at(i);
        if (flags.contains(arg)) {
            result << arg;
        } else if (nativePaths.contains(arg)) {
            // 路径以实例为单位，避免不同版本同时提取 JNI 库时相互覆盖。
            result << arg.replace("${natives_directory}", natives);
        } else if (arg == "-Dminecraft.launcher.brand=${launcher_name}") {
            result << "-Dminecraft.launcher.brand=Kolauncher";
        } else if (arg == "-Dminecraft.launcher.version=${launcher_version}") {
            result << "-Dminecraft.launcher.version=" + QCoreApplication::applicationVersion();
        } else if (arg == "--add-exports" && templates.value(i + 1) == "java.base/jdk.internal.misc=ALL-UNNAMED") {
            result << arg << templates.at(++i);
        } else if (arg == "-cp" && !haveClasspath && templates.value(i + 1) == "${classpath}") {
            result << arg << classPath;
            haveClasspath = true;
            ++i;
        } else {
            return false;
        }
    }
    return haveClasspath;
}

bool buildArguments(const QJsonObject &version, const GamePlan &plan, const QString &root,
                    const QString &gameDir, const Player &player, QStringList &result, QString &error)
{
    // 不允许通过本地目录名在 -cp 中追加其他类路径。各平台的类路径分隔符不同。
    const QDir data(root);
    if (!data.isAbsolute() || !QDir::isAbsolutePath(gameDir) || root.contains(QDir::listSeparator())) {
        error = QStringLiteral("游戏路径必须是绝对路径，数据目录不能包含类路径分隔符。");
        return false;
    }
    QStringList classPath;
    QString logging;
    for (const auto &file : plan.files) {
        const auto path = data.filePath(file.path);
        const QFileInfo info(path);
        if (!info.isFile() || info.size() != file.size) {
            error = QStringLiteral("缺少或损坏的游戏文件 %1，请重新安装。").arg(file.path);
            return false;
        }
        if (file.path.endsWith(".jar"))
            classPath.append(QDir::toNativeSeparators(path));
        else
            logging = path;
    }

    // 实例目录保留游戏存档；本地库按游戏版本隔离，不从网络清单读取任意写入目录。
    const auto id = version.value("id").toString();
    const auto natives = QDir(gameDir).filePath(".kolauncher/natives/" + id);
    for (const auto *subdir : {"/java", "/jna", "/lwjgl", "/netty"}) {
        if (!QDir().mkpath(natives + subdir)) {
            error = QStringLiteral("无法创建原生库目录，请检查实例的写入权限。");
            return false;
        }
    }

    // 先验证加载器的版本、依赖和参数，随后将合并的类路径代入官方 JVM 模板。
    QString mainClass = QStringLiteral("net.minecraft.client.main.Main");
    QStringList loaderJvm, loaderGame;
    if (!ModLoader::apply(root, gameDir, version, classPath, mainClass, loaderJvm, loaderGame, error))
        return false;

    // 采用 JVM 自身的按需分配策略，不强制套用可选 default-user-jvm 的大额预分配。
    const auto arguments = version.value("arguments").toObject();
    const auto jvm = selectArguments(arguments.value("jvm").toArray());
    if (!appendJvmArguments(jvm, natives, classPath.join(QDir::listSeparator()), result)) {
        error = QStringLiteral("此版本包含尚未支持的 JVM 参数，已停止启动。");
        return false;
    }
    if (!logging.isEmpty())
        result << "-Dlog4j.configurationFile=" + QUrl::fromLocalFile(logging).toString(QUrl::FullyEncoded);
    // 所有加载器 JVM 参数必须放在客户端入口前，不能混入包含访问令牌的游戏参数。
    result << loaderJvm << mainClass;

    // 绑定每一个名称和占位符，防止清单把访问令牌替换到其他可见参数或路径。
    const QHash<QString, QPair<QString, QString>> values = {
        {"--username",    {"${auth_player_name}", player.name}},
        {"--version",     {"${version_name}", id}},
        {"--gameDir",     {"${game_directory}", gameDir}},
        {"--assetsDir",   {"${assets_root}", data.filePath("assets")}},
        {"--assetIndex",  {"${assets_index_name}", version.value("assetIndex").toObject().value("id").toString()}},
        {"--uuid",        {"${auth_uuid}", player.uuid}},
        {"--accessToken", {"${auth_access_token}", player.accessToken}},
        {"--clientId",    {"${clientid}", player.clientId}},
        {"--xuid",        {"${auth_xuid}", player.xuid}},
        {"--userType",    {"${user_type}", "msa"}},
        {"--versionType", {"${version_type}", version.value("type").toString()}}
    };
    const auto game = selectArguments(arguments.value("game").toArray());
    QSet<QString> used;
    for (qsizetype i = 0; i < game.size(); ++i) {
        const auto &name = game.at(i);
        const auto item = values.constFind(name);
        if (item == values.cend() || used.contains(name) || game.value(i + 1) != item->first ||
            item->second.startsWith('@') || item->second.startsWith('-') || item->second.contains(QChar::Null)) {
            error = QStringLiteral("游戏启动参数或账户信息无效。");
            return false;
        }
        used.insert(name);
        // 受支持的参数均来自本次已验证的会话和安装清单。
        result << name << item->second;
        ++i;
    }
    for (const auto *key : {"--username", "--version", "--gameDir", "--assetsDir",
                            "--assetIndex", "--uuid", "--accessToken"}) {
        if (!used.contains(key) || values.value(key).second.isEmpty()) {
            error = QStringLiteral("清单或登录信息缺少必要的游戏参数。");
            return false;
        }
    }
    // 追加加载器定义的游戏参数，账号与资产目录仍使用上面逐项校验的原版参数。
    result << loaderGame;
    return true;
}

// 先检查用户指定路径；仅在未指定时扫描系统标准安装位置，不递归遍历磁盘。
QStringList javaCandidates(const QString &configured)
{
#ifdef Q_OS_WIN
    const QString executable = "java.exe";
#else
    const QString executable = "java";
#endif
    QStringList result;
    auto add = [&](QString path) {
        // javaw 在 Windows 不输出版本信息；使用同目录 java，由 Qt 隐藏控制台。
        QFileInfo info(path);
        if (info.isDir())
            info.setFile(QDir(path).filePath("bin/" + executable));
#ifdef Q_OS_WIN
        if (info.fileName().compare("javaw.exe", Qt::CaseInsensitive) == 0)
            info.setFile(info.dir().filePath(executable));
#endif
        if (info.isAbsolute() && info.isFile() && info.isExecutable()) {
            const auto real = info.canonicalFilePath();
            if (!real.isEmpty() && !result.contains(real))
                result << real;
        }
    };
    if (!configured.isEmpty()) {
        add(configured);
        return result;
    }

    // JAVA_HOME 和 PATH 可能指向同一 Java 实体；按解析后的路径去重，减少进程启动次数。
    const auto home = qEnvironmentVariable("JAVA_HOME");
    if (!home.isEmpty())
        add(home);
    const auto onPath = QStandardPaths::findExecutable(executable);
    if (!onPath.isEmpty())
        add(onPath);
    QStringList roots = {QDir::homePath() + "/.jdks"};
#ifdef Q_OS_WIN
    const auto programs = qEnvironmentVariable("ProgramFiles");
    if (!programs.isEmpty()) {
        for (const auto *vendor : {"Java", "Eclipse Adoptium", "Microsoft", "Zulu", "BellSoft", "Amazon Corretto"})
            roots << QDir(programs).filePath(vendor);
    }
#elif defined(Q_OS_MACOS)
    roots << "/Library/Java/JavaVirtualMachines" << QDir::homePath() + "/Library/Java/JavaVirtualMachines";
#else
    roots << "/usr/lib/jvm" << "/usr/local/lib/jvm" << QDir::homePath() + "/.sdkman/candidates/java";
#endif
    for (const auto &parent : std::as_const(roots)) {
        const auto children = QDir(parent).entryInfoList(QDir::Dirs | QDir::NoDotAndDotDot, QDir::Name);
        for (const auto &dir : children) {
#ifdef Q_OS_MACOS
            add(dir.filePath() + "/Contents/Home/bin/" + executable);
#endif
            add(dir.filePath() + "/bin/" + executable);
        }
    }
    return result;
}

// 从 JVM 实际输出识别版本和架构，不根据安装目录的名字推测。
bool compatibleJava(const QByteArray &properties, int major)
{
    static const QRegularExpression version(R"((?:^|\n)\s*java\.specification\.version\s*=\s*(\d+)\s*(?:\n|$))");
    static const QRegularExpression architecture(R"((?:^|\n)\s*os\.arch\s*=\s*(\S+))");
    const auto text = QString::fromLocal8Bit(properties);
    const auto cpu = architecture.match(text).captured(1);
    if (version.match(text).captured(1).toInt() != major)
        return false;
    if (QSysInfo::buildCpuArchitecture() == "arm64")
        return cpu == "aarch64" || cpu == "arm64";
    return cpu == "amd64" || cpu == "x86_64";
}

// 保留桌面运行环境，但不让外部环境注入另一套 JVM 参数或模块路径。
QProcessEnvironment javaEnvironment()
{
    auto environment = QProcessEnvironment::systemEnvironment();
    // 模组和加载器在游戏进程内运行，不得继承仅由启动器使用的下载凭据。
    for (const auto *key : {"JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS", "CLASSPATH", "CURSEFORGE_API_KEY"})
        environment.remove(key);
    return environment;
}

} // namespace

QStringList loaderJavaCandidates(const QString &configured)
{
    // Forge 安装器与启动流程共用 Java 路径探测规则，避免忽略用户对运行时的选择。
    return javaCandidates(configured);
}

GameProcess::GameProcess(QObject *parent) : QObject(parent) {}

void GameProcess::start(const QJsonObject &version, const QString &root, const QString &gameDir,
                        const QString &javaPath, const Player &player)
{
    if (m_busy)
        return;
    // 在探测 Java 和访问实例目录之前拦截缺失的身份、占位令牌及其他应用的会话。
    if (player.name.isEmpty() || player.uuid.isEmpty() || player.clientId != Microsoft::clientId()
        || !player.xuid.toULongLong() || player.accessToken.isEmpty() || player.accessToken == "0")
        return fail("启动游戏前需要通过微软登录并验证 Minecraft Java 版许可。");
    m_busy = true;

    // 同一计划用于下载和运行。拼接参数失败时，不创建外部 Java 进程。
    GamePlan plan;
    QString error;
    if (!makePlan(version, plan, error) || !buildArguments(version, plan, root, gameDir, player, m_arguments, error)) {
        fail(error);
        return;
    }
    m_major = plan.javaMajor;
    m_gameDir = gameDir;
    m_candidates = javaCandidates(javaPath);
    probeNext();
}

void GameProcess::probeNext()
{
    // 每次只运行一个短命子进程。路径未找到、版本不符和超时均可继续尝试下一候选。
    if (m_candidates.isEmpty()) {
        fail(QStringLiteral("未找到可用的 Java %1（%2），请安装对应版本或选择它的 java 可执行文件。")
                 .arg(m_major).arg(QSysInfo::buildCpuArchitecture()));
        return;
    }
    const auto java = m_candidates.takeFirst();
    auto *probe = new QProcess(this);
    probe->setProcessEnvironment(javaEnvironment());
    probe->setProcessChannelMode(QProcess::MergedChannels);
    connect(probe, &QProcess::errorOccurred, this, [this, probe](QProcess::ProcessError reason) {
        // FailedToStart 没有 finished，其他错误统一由 finished 回收。
        if (reason == QProcess::FailedToStart) {
            qWarning() << "无法探测 Java" << probe->program() << probe->errorString();
            probe->deleteLater();
            QTimer::singleShot(0, this, &GameProcess::probeNext);
        }
    });
    connect(probe, &QProcess::finished, this, [this, probe, java](int code, QProcess::ExitStatus status) {
        const bool compatible = status == QProcess::NormalExit && code == 0 &&
                                compatibleJava(probe->readAll(), m_major);
        probe->deleteLater();
        if (compatible)
            launch(java);
        else
            probeNext();
    });
    // 定时器绑定到本次探测进程，已退出的探测不会影响之后的游戏。
    QTimer::singleShot(5000, probe, [probe] {
        if (probe->state() != QProcess::NotRunning) {
            qWarning() << "Java 探测超时" << probe->program();
            probe->kill();
        }
    });
    probe->start(java, {"-XshowSettings:properties", "-version"});
}

void GameProcess::launch(const QString &java)
{
    auto *process = new QProcess(this);
    process->setWorkingDirectory(m_gameDir);
    process->setProcessEnvironment(javaEnvironment());
    // 游戏自行管理 logs。启动器不收集可能含令牌的输出，也不在内存中累积控制台文本。
    process->setStandardOutputFile(QProcess::nullDevice());
    process->setStandardErrorFile(QProcess::nullDevice());
    connect(process, &QProcess::started, this, &GameProcess::started);
    connect(process, &QProcess::errorOccurred, this, [this, process](QProcess::ProcessError reason) {
        if (reason == QProcess::FailedToStart) {
            process->deleteLater();
            fail(QStringLiteral("无法运行 Java，%1").arg(process->errorString()));
        }
    });
    connect(process, &QProcess::finished, this, [this, process](int code, QProcess::ExitStatus status) {
        process->deleteLater();
        m_busy = false;
        if (status == QProcess::CrashExit || code != 0)
            qWarning() << "游戏异常退出" << code;
        emit finished(status == QProcess::CrashExit && code == 0 ? -1 : code);
    });
    // 逐项传参，绝不交给 shell 解析。启动前释放探测阶段的身份数据副本。
    const auto arguments = std::exchange(m_arguments, QStringList{});
    process->start(java, arguments);
}

void GameProcess::fail(const QString &error)
{
    m_arguments.clear();
    m_busy = false;
    qWarning().noquote() << error;
    emit failed(error);
}
