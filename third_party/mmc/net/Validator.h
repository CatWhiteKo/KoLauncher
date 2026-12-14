// MultiMC Contributors, launcher/net/Validator.h @ b56ab2eb，许可见 ../COPYING.md。
// Kolauncher 修改版，调整 Qt 6 依赖；保留分块写入及摘要校验接口。
#pragma once

// 只需请求和应答的声明，避免引入 MultiMC 的整个 NetAction 任务系统。
class QNetworkRequest;
class QNetworkReply;

namespace Net {
class Validator
{
public: /* con/des */
    Validator() {};
    virtual ~Validator() {};

public: /* methods */
    virtual bool init(QNetworkRequest & request) = 0;
    virtual bool write(QByteArray & data) = 0;
    virtual bool abort() = 0;
    virtual bool validate(QNetworkReply & reply) = 0;
};
}
