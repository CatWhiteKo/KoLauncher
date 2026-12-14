#include "CursePack.h"

#include <QBuffer>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QSet>
#include <archive.h>
#include <archive_entry.h>
#include <memory>
#include <utility>

namespace CursePack {
namespace {
// 分别约束源文件、解压总量、单项及索引规模，避免小压缩包耗尽磁盘或内存。
constexpr qint64 MiB = 1024 * 1024;
constexpr qint64 MaxZip = 2048 * MiB;
constexpr qint64 MaxExpanded = 4096 * MiB;
constexpr qint64 MaxFile = 512 * MiB;
constexpr qint64 MaxManifest = 4 * MiB;
constexpr int MaxEntries = 50000;
constexpr int MaxReferences = 10000;
constexpr int Block = 128 * 1024;
using Archive = std::unique_ptr<archive, decltype(&archive_read_free)>;

// 只把简明的错误交给上层；压缩包内的文本、绝对路径和下载令牌都不进入日志。
bool fail(QString &error, const QString &reason)
{
    error = reason;
    return false;
}

// Windows 还需防止设备名、数据流、结尾点和空格产生路径别名。所有平台使用相同规则。
bool safePath(const QString &path)
{
    static const QRegularExpression invalid(R"([\x00-\x1f<>:"\\|?*\x{fffd}])");
    static const QRegularExpression device(
        R"(\A(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³]) *(?:\.|\z))",
        QRegularExpression::CaseInsensitiveOption);
    if (path.isEmpty() || path.size() > 1024 || path.count('/') >= 48 || path.contains(invalid))
        return false;
    // 逐段检查防止绝对路径、双斜线和父目录回退，不先清洗有歧义的原始名称。
    const auto parts = path.split('/');
    for (const QString &part : parts)
        if (part.isEmpty() || part.size() > 255 || part.endsWith('.') || part.endsWith(' ')
            || device.match(part).hasMatch())
            return false;
    return true;
}

// 以跨平台一致的方式判定重复路径，防止仅大小写或 Unicode 组合形式不同的覆盖。
QString pathKey(const QString &path)
{
    return path.normalized(QString::NormalizationForm_C).toCaseFolded();
}

bool parseManifest(const QByteArray &bytes, Manifest &result, QString &overrides, QString &error)
{
    const auto doc = QJsonDocument::fromJson(bytes).object();
    if (doc.value("manifestType").toString() != "minecraftModpack"
        || doc.value("manifestVersion").toInteger() != 1)
        return fail(error, "需要 CurseForge Minecraft 整合包 v1 清单。");

    // 名称和发布版本仅供展示。Minecraft 与加载器版本会参与官方 URL 构造，必须限制字符集。
    const auto minecraft = doc.value("minecraft").toObject();
    result.name = doc.value("name").toString().trimmed();
    result.version = doc.value("version").toString().trimmed();
    result.mc = minecraft.value("version").toString();
    static const QRegularExpression control(R"([\x00-\x1f\x7f])");
    static const QRegularExpression version(R"(\A[0-9A-Za-z][0-9A-Za-z_.+-]{0,127}\z)");
    if (result.name.isEmpty() || result.name.size() > 256 || result.name.contains(control)
        || result.version.size() > 128 || result.version.contains(control)
        || !version.match(result.mc).hasMatch() || result.mc.endsWith('.'))
        return fail(error, "整合包名称或 Minecraft 版本无效。");

    // 允许未指定加载器的原版清单。多个候选必须明确给出唯一的主加载器。
    const auto field = minecraft.value("modLoaders");
    if (!field.isUndefined() && !field.isArray())
        return fail(error, "整合包加载器列表格式无效。");
    const auto loaders = field.toArray();
    for (const auto value : loaders) {
        const auto item = value.toObject();
        if (item.isEmpty() || (item.contains("primary") && !item.value("primary").isBool()))
            return fail(error, "整合包加载器信息无效。");
        if (loaders.size() > 1 && !item.value("primary").toBool())
            continue;
        if (!result.loader.isEmpty())
            return fail(error, "整合包指定了多个主加载器。");
        // 只按第一个连字符切分，保留如 21.0.10-beta 的完整版本号。
        const auto id = item.value("id").toString();
        const auto split = id.indexOf('-');
        result.loader = id.left(split).toLower();
        result.loaderVersion = id.mid(split + 1);
        static const QSet<QString> supported{"fabric", "quilt", "forge", "neoforge"};
        if (split < 1 || !supported.contains(result.loader) || !version.match(result.loaderVersion).hasMatch()
            || !result.loaderVersion.front().isDigit() || result.loaderVersion.endsWith('.'))
            return fail(error, "整合包加载器不受支持或缺少固定版本。");
    }
    if (!loaders.isEmpty() && result.loader.isEmpty())
        return fail(error, "整合包未指定主加载器。");

    // 仅接受正整数 ID。保留可选依赖标志，交给安装界面决定是否包含这些文件。
    const auto files = doc.value("files").toArray();
    if (!doc.value("files").isArray() || files.size() > MaxReferences)
        return fail(error, "整合包依赖清单无效或超过 10000 项。");
    QSet<qint64> seen;
    for (const auto value : files) {
        const auto item = value.toObject();
        const auto required = item.value("required");
        const File ref{item.value("projectID").toInteger(), item.value("fileID").toInteger(),
                       required.toBool(true)};
        if (ref.projectId <= 0 || ref.projectId > 2147483647 || ref.fileId <= 0 || ref.fileId > 2147483647
            || (!required.isUndefined() && !required.isBool()) || seen.contains(ref.fileId))
            return fail(error, "整合包包含无效或重复的文件引用。");
        seen.insert(ref.fileId);
        result.files.append(ref);
    }

    // 自定义目录可以有结尾斜线。匹配时始终保留分隔符，避免匹配到同名前缀的其他目录。
    overrides = doc.value("overrides").toString("overrides");
    if (overrides.endsWith('/'))
        overrides.chop(1);
    if ((doc.contains("overrides") && !doc.value("overrides").isString()) || !safePath(overrides))
        return fail(error, "整合包的 overrides 目录无效。");
    overrides += '/';
    return true;
}

// 第一遍只读目录和清单，避免 overrides 在清单之前或晚出现的异常条目导致部分写入。
struct Entry {
    QString path;
    qint64 size;
    bool directory;
    bool operator==(const Entry &) const = default;
};

bool describe(archive_entry *item, Entry &entry, QString &error)
{
    const auto type = archive_entry_filetype(item);
    // 禁止所有软硬链接、加密条目和特殊设备。不会从 ZIP 恢复权限、属性或链接关系。
    if ((type != AE_IFREG && type != AE_IFDIR) || archive_entry_is_encrypted(item)
        || archive_entry_hardlink(item) || archive_entry_symlink(item) || !archive_entry_size_is_set(item))
        return fail(error, "整合包包含加密文件、链接或不支持的条目。");
    entry = {QString::fromUtf8(archive_entry_pathname_utf8(item)), archive_entry_size(item), type == AE_IFDIR};
    if (entry.directory && entry.path.endsWith('/'))
        entry.path.chop(1);
    if (!safePath(entry.path) || entry.size < 0 || entry.size > MaxFile || (entry.directory && entry.size))
        return fail(error, "整合包路径无效或单个文件超过 512 MiB。");
    return true;
}

// 读取到结尾以便 libarchive 检查 CRC，并在写入每一块前复核字节数和取消状态。
bool copyData(archive *zip, QIODevice &out, qint64 size, const std::function<bool()> &cancelled, QString &error)
{
    QByteArray buffer(Block, Qt::Uninitialized);
    for (;;) {
        if (cancelled && cancelled())
            return fail(error, "已取消导入整合包。");
        const auto n = archive_read_data(zip, buffer.data(), Block);
        if (n < 0 || n > size || (!n && size != 0))
            return fail(error, "整合包文件损坏或解压大小不符。");
        if (!n)
            return true;
        if (out.write(buffer.constData(), n) != n)
            return fail(error, "写入整合包内容失败，请检查磁盘空间和权限。");
        size -= n;
    }
}

// 逐级创建并检查目标目录，绝不让压缩包控制实例根目录、配置、加载器或身份数据。
bool extract(archive *zip, const Entry &entry, const QString &path, const QString &root,
             const std::function<bool()> &cancelled, QString &error)
{
    auto parts = path.split('/');
    const QString name = entry.directory ? QString{} : parts.takeLast();
    QDir dir(root);
    for (const auto &part : std::as_const(parts)) {
        const auto next = dir.filePath(part);
        if (!QFileInfo::exists(next) && !dir.mkdir(part))
            return fail(error, "无法创建整合包目录。");
        const QFileInfo info(next);
        if (!info.isDir() || info.isSymLink() || info.isJunction())
            return fail(error, "整合包目标路径包含链接或冲突文件。");
        dir.setPath(next);
    }
    if (entry.directory)
        return true;

    // 在调用方的全新暂存目录排他创建，禁止覆盖已有文件。中途失败时不发布该实例。
    QFile out(dir.filePath(name));
    if (!out.open(QIODevice::WriteOnly | QIODevice::NewOnly))
        return fail(error, "整合包文件已存在或无法写入。");
    if (!copyData(zip, out, entry.size, cancelled, error))
        return false;
    return out.flush() || fail(error, "无法保存整合包文件。");
}
} // namespace

bool read(const QString &zipPath, Manifest &manifest, QString &error, const QString &gameDir,
          const std::function<bool()> &cancelled)
{
    error.clear();
    manifest = {};
    QFile file(zipPath);
    if (!QFileInfo(file).isFile() || !file.open(QIODevice::ReadOnly | QIODevice::Unbuffered)
        || file.size() <= 0 || file.size() > MaxZip)
        return fail(error, "无法读取整合包 ZIP 或文件超过 2 GiB。");

    // 预览和安装共用检查。两遍均使用同一个文件描述符，避免中途改名替换压缩包。
    Manifest parsed;
    QString overrides, root;
    QList<Entry> entries;
    QSet<QString> all, regular;
    qint64 expanded = 0;
    for (int pass = 0; pass < (gameDir.isEmpty() ? 1 : 2); ++pass) {
        Archive zip(archive_read_new(), archive_read_free);
        if (!zip || archive_read_support_format_zip_seekable(zip.get()) != ARCHIVE_OK
            || !file.seek(0) || archive_read_open_fd(zip.get(), file.handle(), Block) != ARCHIVE_OK)
            return fail(error, "无法打开 ZIP，请选择 CurseForge 导出的完整整合包。");
        int index = 0;
        archive_entry *item = nullptr;
        for (;;) {
            if (cancelled && cancelled())
                return fail(error, "已取消导入整合包。");
            const int status = archive_read_next_header(zip.get(), &item);
            if (status == ARCHIVE_EOF)
                break;
            if (status != ARCHIVE_OK || index >= MaxEntries)
                return fail(error, "整合包目录损坏、编码无效或超过 50000 个条目。");
            Entry entry;
            if (!describe(item, entry, error))
                return false;

            if (pass == 0) {
                // 按全部条目统计上限，清单可以在压缩包内任意位置，但必须位于根目录。
                expanded += entry.size;
                const QString key = pathKey(entry.path);
                if (expanded > MaxExpanded || all.contains(key))
                    return fail(error, "整合包解压后超过 4 GiB 或存在重复路径。");
                all.insert(key);
                if (!entry.directory)
                    regular.insert(key);
                entries.append(entry);
                if (entry.path == "manifest.json" && !entry.directory) {
                    QBuffer data;
                    if (entry.size > MaxManifest || !data.open(QIODevice::WriteOnly))
                        return fail(error, "整合包清单超过 4 MiB。");
                    if (!copyData(zip.get(), data, entry.size, cancelled, error)
                        || !parseManifest(data.data(), parsed, overrides, error))
                        return false;
                }
            } else {
                // 只写入第一遍已经审核过的 overrides 内容，忽略根目录说明文档等无关条目。
                if (index >= entries.size() || entries.at(index) != entry)
                    return fail(error, "整合包在读取过程中发生变化。");
                if (entry.path.startsWith(overrides)
                    && !extract(zip.get(), entry, entry.path.mid(overrides.size()), root, cancelled, error))
                    return false;
            }
            ++index;
        }
        if (index != entries.size())
            return fail(error, "整合包在读取过程中发生变化。");
        if (pass != 0)
            break;
        if (overrides.isEmpty())
            return fail(error, "整合包根目录缺少 manifest.json。");

        // 大小写不同的同名文件及目录也会发生冲突，预览时就阻止这类包进入安装流程。
        static const QSet<QString> protectedNames{".kolauncher", ".minecraft", "instance.cfg", "loader.json",
            "mmc-pack.json", "launcher.json", "version.json", "launcher_profiles.json", "launcher_accounts.json"};
        for (const auto &entry : std::as_const(entries)) {
            if (cancelled && cancelled())
                return fail(error, "已取消导入整合包。");
            const auto key = pathKey(entry.path);
            for (auto pos = key.indexOf('/'); pos != -1; pos = key.indexOf('/', pos + 1))
                if (regular.contains(key.left(pos)))
                    return fail(error, "整合包文件与目录同名。");
            if (entry.path.startsWith(overrides)
                && protectedNames.contains(pathKey(entry.path.mid(overrides.size()).section('/', 0, 0))))
                return fail(error, "整合包不能写入启动器配置、账户或运行时目录。");
        }

        // 只有完整审核通过后才创建游戏目录；非空目录、符号链接及 Windows 联接一律拒绝。
        if (!gameDir.isEmpty()) {
            const QFileInfo destination(gameDir);
            // 暂存实例的根本身也不能是链接，避免创建 .minecraft 时已经写到了实例之外。
            const QFileInfo instance(destination.absolutePath());
            const auto contents = QDir::AllEntries | QDir::NoDotAndDotDot | QDir::Hidden | QDir::System;
            if (!destination.isAbsolute() || destination.fileName() != ".minecraft"
                || instance.isSymLink() || instance.isJunction()
                || destination.isSymLink() || destination.isJunction()
                || !QDir().mkpath(gameDir) || !QDir(gameDir).isEmpty(contents))
                return fail(error, "整合包只能导入全新的空游戏目录。");
            root = QFileInfo(gameDir).canonicalFilePath();
            if (root.isEmpty())
                return fail(error, "无法定位整合包游戏目录。");
        }
    }
    // 仅在全部成功时返回清单。调用方据此下载精确版本依赖并安装加载器。
    manifest = std::move(parsed);
    return true;
}
} // namespace CursePack
