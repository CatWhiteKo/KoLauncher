#include "Library.h"
#include "settings/INIFile.h"

#include <QCryptographicHash>
#include <QDebug>
#include <QDir>
#include <QJsonArray>
#include <QJsonDocument>
#include <QRegularExpression>
#include <QSaveFile>
#include <QUuid>

namespace {
// 限制本地配置文件大小，避免启动时意外加载游戏文件或符号链接。
QJsonObject readObject(const QString &name)
{
    QFile file(name);
    if (QFileInfo(file).isSymLink() || file.size() > 8 * 1024 * 1024 || !file.open(QIODevice::ReadOnly))
        return {};
    return QJsonDocument::fromJson(file.readAll()).object();
}

// 只在全部数据成功落盘后替换原文件。错误由调用方在界面显示。
bool writeObject(const QString &name, const QJsonObject &object)
{
    QSaveFile out(name);
    const auto data = QJsonDocument(object).toJson(QJsonDocument::Compact);
    if (!out.open(QIODevice::WriteOnly) || out.write(data) != data.size() || !out.commit()) {
        qWarning() << "写入失败" << name << out.errorString();
        return false;
    }
    return true;
}
}

Account Account::local(const QString &name)
{
    // 以本地名称生成稳定的资料标识，仅用于管理界面的头像和去重，不作为游戏身份。
    auto id = QCryptographicHash::hash("OfflinePlayer:" + name.toUtf8(), QCryptographicHash::Md5);
    id[6] = char((id.at(6) & 0x0f) | 0x30);
    id[8] = char((id.at(8) & 0x3f) | 0x80);
    return {name, QString::fromLatin1(id.toHex()), {}};
}

Library::Library(const QString &location) : root(location)
{
    // 首屏只读账号、选项、实例名称，不扫描文件哈希，不探测 Java。
    const auto config = location + "/launcher.json";
    if (QFile::exists(config)) {
        const auto data = readObject(config);
        if (data.isEmpty()) {
            error = QStringLiteral("无法读取配置，请检查文件后重试。\n%1").arg(config);
            return;
        }
        java = data.value("java").toString();
        mirror = data.value("mirror").toBool(true);
        lastInstance = data.value("lastInstance").toString();
        static const QRegularExpression id(R"(\A[a-fA-F0-9]{32}\z)");
        static const QRegularExpression player(R"(\A[A-Za-z0-9_]{3,16}\z)");
        for (const auto &value : data.value("accounts").toArray()) {
            auto obj = value.toObject();
            Account a{obj.value("name").toString(), obj.value("uuid").toString(), obj.value("clientId").toString()};
            if (!id.match(a.uuid).hasMatch() || !player.match(a.name).hasMatch())
                continue;
            if (a.offline() ? a.uuid == Account::local(a.name).uuid : !QUuid(a.clientId).isNull())
                accounts << a;
        }
    }
    scan();
}

bool Library::save() const
{
    QJsonArray list;
    for (const auto &a : accounts)
        list.append(QJsonObject{{"name", a.name}, {"uuid", a.uuid}, {"clientId", a.clientId}});
    return writeObject(root + "/launcher.json", {{"accounts", list}, {"java", java},
                                                {"mirror", mirror}, {"lastInstance", lastInstance}});
}

void Library::scan()
{
    instances.clear();
    const auto folders = QDir(root + "/instances").entryInfoList(
        QDir::Dirs | QDir::NoDotAndDotDot | QDir::NoSymLinks, QDir::Name);
    for (const auto &folder : folders) {
        // 仅识别原版实例，不把含模组加载器的整合包误当成原版启动。
        const auto path = folder.absoluteFilePath();
        auto pack = readObject(path + "/mmc-pack.json");
        const auto parts = pack.value("components").toArray();
        if (pack.value("formatVersion").toInt() != 1 || parts.size() != 1)
            continue;
        const auto part = parts.first().toObject();
        const auto version = part.value("version").toString();
        if (part.value("uid") != "net.minecraft" || version.isEmpty() || part.value("disabled").toBool())
            continue;

        // MMC 的 INI 文件没有分节，名称可能包含中文和转义字符。
        INIFile cfg;
        const QFileInfo config(path + "/instance.cfg");
        if (config.isSymLink() || config.size() > 256 * 1024 || !cfg.loadFile(config.filePath()))
            continue;
        instances << Instance{path, cfg.get("name", version).toString(), version};
    }
}

bool Library::publish(const QJsonObject &version, QString path)
{
    // 必须下载并验证完全部资源才能发布实例。修复已有实例时沿用其名字及存档。
    const auto id = version.value("id").toString();
    const bool fresh = path.isEmpty();
    if (fresh)
        path = root + "/instances/" + QUuid::createUuid().toString(QUuid::Id128);
    if (id.isEmpty() || !QDir().mkpath(path + "/.minecraft") || !writeObject(path + "/version.json", version))
        return false;

    if (fresh) {
        // 使用 MMC 的 OneSix 实例格式，mmc-pack.json 最后提交，避免列表出现半成品。
        INIFile cfg;
        cfg.set("InstanceType", "OneSix");
        cfg.set("name", "Minecraft " + id);
        cfg.set("iconKey", "grass");
        const QJsonObject part{{"uid", "net.minecraft"}, {"version", id}, {"important", true}};
        if (!cfg.saveFile(path + "/instance.cfg") ||
            !writeObject(path + "/mmc-pack.json", {{"formatVersion", 1}, {"components", QJsonArray{part}}}))
            return false;
    }
    lastInstance = QFileInfo(path).fileName();
    scan();
    return save();
}

QJsonObject Instance::metadata() const
{
    // 本地只读取安装清单，启动权限由本次在线验证决定。
    const auto object = readObject(path + "/version.json");
    return object.value("id") == version ? object : QJsonObject{};
}

bool Instance::rename(const QString &title) const
{
    // 只更改显示名，不移动目录，也不触碰实例存档或其他配置。
    INIFile cfg;
    if (!cfg.loadFile(path + "/instance.cfg") || title.trimmed().isEmpty())
        return false;
    cfg.set("name", title.trimmed());
    return cfg.saveFile(path + "/instance.cfg");
}
