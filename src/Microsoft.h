#pragma once

#include <QObject>
#include <QUrl>

// 登录会话不读写账号文件。调用方决定是否保管用于续期的刷新令牌。
class Microsoft final : public QObject
{
    Q_OBJECT

public:
    explicit Microsoft(QObject *parent = nullptr);

    // 登录、续期、系统密钥环和启动参数始终使用同一个构建时应用 ID。
    static QString clientId();
    void login(const QString &refreshToken = {});

    // 已登录的玩家在每次启动前也要重新向 Minecraft 查询许可，不能复用上次的许可结果。
    void verifyLicense(const QString &accessToken);

    // 主动取消不发送失败信号，切换账号时不会收到上一次登录的结果。
    void cancel();

signals:
    // 仅展示短码和验证网址，轮询使用的设备令牌始终留在会话中。
    void codeReady(const QUrl &url, const QString &userCode);

    // 玩家 UUID 不含连字符。续期成功后用返回值替换旧的刷新令牌。
    void authenticated(const QString &name, const QString &uuid, const QString &accessToken,
                       const QString &xuid, const QString &refreshToken);
    // 只有许可核验成功才能继续启动。游戏令牌过期时交给登录页重新认证。
    void licenseVerified();
    void sessionExpired();
    void failed(const QString &error);

private:
    // 只有登录或核验许可时才创建会话，本地管理实例不要求先连接微软。
    class Session;
    Session *session_ = nullptr;
};
