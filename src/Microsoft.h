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
    // 系统浏览器走授权码与 PKCE，备用入口使用微软设备码授权。续期凭据只用于静默请求。
    enum class Method { Browser, Device };
    void login(Method method, const QString &refreshToken = {});

    // 已登录的玩家在每次启动前也要重新向 Minecraft 查询许可，不能复用上次的许可结果。
    void verifyLicense(const QString &accessToken);

    // 主动取消不发送失败信号，切换账号时不会收到上一次登录的结果。
    void cancel();

signals:
    // 浏览器登录不需要输入短码。设备码流程只展示 user_code，轮询票据始终留在会话中。
    void verificationReady(const QUrl &url, const QString &userCode);
    // 网页交互结束只用于收起登录入口，不能作为游戏许可验证通过的依据。
    void verificationFinished();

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
