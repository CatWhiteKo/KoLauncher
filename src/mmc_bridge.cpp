// 仅在这里接触 Qt 对象。Rust 传入的内存在本次调用内借用，返回值始终由原分配侧释放。
#include "minecraft/GradleSpecifier.h"
#include "minecraft/Rule.h"
#include "net/ChecksumValidator.h"
#include "settings/INIFile.h"
#include <QDir>
#include <QJsonDocument>
#include <QJsonObject>
#include <cstddef>

// 两端只传递按长度界定的字节串，中文路径、内嵌零字节和非 ASCII 配置无需本地代码页转换。
struct Bytes {
    const char *data;
    size_t len;
    QByteArray view() const { return QByteArray::fromRawData(data, qsizetype(len)); }
    QString text() const { return QString::fromUtf8(data, qsizetype(len)); }
};

// 输出统一用 Rust 提供的同步复制函数。Qt 临时对象销毁前完成拷贝，跨运行库没有分配器依赖。
using Receive = void (*)(void *, Bytes);
static void send(void *context, Receive receive, const QByteArray &value)
{
    receive(context, {value.constData(), size_t(value.size())});
}

extern "C" {
// 解析为 MMC 的无分节配置，读取名称时保留其转义与缺省语义。
Q_DECL_EXPORT bool ko_name(Bytes data, Bytes fallback, void *context, Receive receive)
{
    INIFile cfg;
    if (!cfg.loadFile(data.view()))
        return false;
    send(context, receive, cfg.get("name",fallback.text()).toString().toUtf8());
    return true;
}

// 更名时保留原键值；只有创建新实例时才写入 OneSix 类型及默认图标。
Q_DECL_EXPORT bool ko_save(Bytes path, Bytes data, Bytes name, bool fresh)
{
    INIFile cfg;
    if (fresh) {
        cfg.set("InstanceType","OneSix");
        cfg.set("iconKey","grass");
    } else if (!cfg.loadFile(data.view())) {
        return false;
    }
    cfg.set("name",name.text());
    auto destination = QDir::fromNativeSeparators(path.text());
#ifdef Q_OS_WIN
    // Rust 的 canonicalize 返回扩展路径。Qt 会把前缀之后的盘符冒号误判为替代数据流。
    // 只还原标准盘符和 UNC 前缀，继续使用上游 QSaveFile 原子替换，不打开直接覆盖回退。
    if (destination.startsWith("//?/UNC/", Qt::CaseInsensitive))
        destination = "//" + destination.mid(8);
    else if (destination.startsWith("//?/") && destination.size() >= 7
             && destination.at(4).isLetter() && destination.mid(5, 2) == ":/")
        destination.remove(0, 4);
#endif
    return cfg.saveFile(destination);
}

// 安装和运行阶段都交给上游规则判断平台、架构、特性及顺序优先级。
Q_DECL_EXPORT bool ko_rules(Bytes json)
{
    const auto doc = QJsonDocument::fromJson(json.view());
    return doc.isObject() && rulesAllow(doc.object());
}

// 返回的两段内容按顺序复制，分隔符不参与路径生成。
Q_DECL_EXPORT bool ko_gradle(Bytes coordinate, void *path, void *classifier, Receive receive)
{
    GradleSpecifier spec(coordinate.text());
    if (!spec.valid())
        return false;
    send(path,receive,spec.toPath().toUtf8());
    send(classifier,receive,spec.classifier().toUtf8());
    return true;
}

// 以不透明句柄保留 MMC 增量摘要状态。每个文件单独创建，取消时也由 Rust 的 Drop 释放。
Q_DECL_EXPORT Net::ChecksumValidator *ko_digest_new(unsigned short bits)
{
    using Hash = QCryptographicHash;
    switch (bits) {
    case 160: return new Net::ChecksumValidator(Hash::Sha1);
    case 256: return new Net::ChecksumValidator(Hash::Sha256);
    case 512: return new Net::ChecksumValidator(Hash::Sha512);
    default: return nullptr;
    }
}

Q_DECL_EXPORT void ko_digest_push(Net::ChecksumValidator *state, Bytes data)
{
    auto chunk = data.view();
    state->write(chunk);
}

Q_DECL_EXPORT void ko_digest_hex(Net::ChecksumValidator *state, void *context, Receive receive)
{
    send(context,receive,state->hash().toHex());
}

Q_DECL_EXPORT void ko_digest_free(Net::ChecksumValidator *state)
{
    delete state;
}
}
