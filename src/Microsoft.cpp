#include "Microsoft.h"
#include "LoginCallback.h"

#include <QCryptographicHash>
#include <QDeadlineTimer>
#include <QDebug>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QRandomGenerator>
#include <QRegularExpression>
#include <QTimer>
#include <QUuid>
#include <utility>

namespace {
// 登录只请求 Xbox 身份和刷新权限。所有请求均直接发往相应官方服务。
constexpr auto oauthBase = "https://login.microsoftonline.com/consumers/oauth2/v2.0/";
constexpr auto minecraftBase = "https://api.minecraftservices.com";
constexpr auto scopes = "&scope=XboxLive.signin%20offline_access";

// PKCE 验证串与防串号的 state 各自独立取 256 位系统随机数，去掉 Base64URL 填充后为 43 字符。
QByteArray randomValue()
{
    quint32 bytes[8];
    QRandomGenerator::system()->fillRange(bytes);
    return QByteArray(reinterpret_cast<const char *>(bytes),sizeof(bytes))
        .toBase64(QByteArray::Base64UrlEncoding | QByteArray::OmitTrailingEquals);
}

// 设备验证页由微软返回。自动打开之前限制协议、端口和主机，拒绝带用户名或密码的地址。
bool verificationPage(const QUrl &url)
{
    return url.isValid() && url.scheme()=="https" && url.port(443)==443 && url.userInfo().isEmpty()
        && (url.host()=="www.microsoft.com" || url.host()=="microsoft.com" || url.host()=="login.microsoftonline.com");
}

// 交给 Qt 处理字符串转义，避免直接将票据拼接到 JSON 源码中。
QByteArray json(const QJsonObject &object)
{
    return QJsonDocument(object).toJson(QJsonDocument::Compact);
}

// 从 Xbox 服务返回的公开声明中获取身份，不自行解码访问令牌。
QJsonObject xboxClaims(const QJsonObject &response)
{
    return response.value("DisplayClaims").toObject().value("xui").toArray().at(0).toObject();
}

// 这里只处理 /launcher/login 的 HTTP 403。此时已取得 Xbox 票据，尚未查询游戏许可。
QString minecraftLoginForbidden(const QJsonDocument &document)
{
    // 空响应或 HTML 错误页没有可用的服务错误字段，不能据此推断应用的审核状态。
    if (!document.isObject())
        return "Minecraft 登录返回 HTTP 403，未收到有效的错误信息。请检查网络或代理。";

    // 仅识别服务明确给出的账户限制或应用注册错误，不把服务原文和票据写入界面及日志。
    const auto response = document.object();
    if (response.value("details").toObject().value("reason").toString() == "ACCOUNT_SUSPENDED")
        return "Minecraft 账户已被暂停使用（HTTP 403），请查看账户状态。";
    if (response.value("errorMessage").toString().startsWith("Invalid app registration", Qt::CaseInsensitive))
        return "Minecraft 未接受此应用的注册（HTTP 403）。请联系启动器维护者核对游戏服务 API 授权。";

    // 其他拒绝原因无法从状态码判断，保留失败阶段，方便区分微软登录和游戏许可错误。
    return "Minecraft 拒绝登录（HTTP 403），服务未提供可识别的原因。";
}

// 不向用户或日志输出可能包含凭据、个人信息的服务端错误原文。
QString loginError(const QJsonObject &response)
{
    const QString error = response.value("error").toString();
    if (error == "authorization_declined" || error == "access_denied")
        return "已拒绝微软登录。";
    if (error == "expired_token" || error == "bad_verification_code")
        return "设备代码已失效，请重新登录。";
    if (error == "invalid_grant" || error == "interaction_required")
        return "微软授权已失效，请重新登录。";
    // 微软个人账户目录未识别应用时，提示维护者先核对注册，不让玩家自己输入 ID。
    if (response.value("error_codes").toArray().contains(700016))
        return "微软个人账户未识别此应用（AADSTS700016），请联系启动器维护者检查应用 ID 和账户类型。";
    if (response.value("error_codes").toArray().contains(50011))
        return "微软未接受桌面回调地址，请改用设备码登录，或检查应用注册中的 http://localhost。";
    if (error == "invalid_client" || error == "unauthorized_client" || error == "invalid_request")
        return "微软未允许此应用登录，请联系维护者检查公共客户端流设置。";
    if (error == "invalid_scope")
        return "应用无法请求 Xbox 权限，请检查微软应用注册。";

    // 识别 Xbox 返回的常见错误，其他错误由外层按请求阶段提示。
    switch (response.value("XErr").toInteger()) {
    case 2148916227: return "Xbox 账户已被限制，请前往 Xbox 检查账户状态。";
    case 2148916229:
    case 2148916238: return "请让监护人在微软家庭设置中检查 Xbox 账户权限。";
    case 2148916233: return "请先在 xbox.com 创建 Xbox 档案。";
    case 2148916234: return "请先登录 xbox.com 接受 Xbox 服务条款。";
    case 2148916235: return "当前地区无法使用 Xbox 服务。";
    case 2148916236: return "请先在微软账户中完成年龄验证。";
    case 2148916237: return "已达到家庭设置中的游戏时长限制。";
    default: return {};
    }
}
} // namespace

// 登录阶段对应 MultiMC 的 MSA 流程。会话独占网络管理器，不共享下载器的镜像或缓存。
class Microsoft::Session final : public QObject
{
public:
    explicit Session(Microsoft *owner) : QObject(owner), owner_(owner) {}

    void start(Method method, const QString &refreshToken)
    {
        // 两种交互登录均使用桌面公共客户端，无需分发客户端密钥。续期不弹浏览器。
        clientForm_ = "client_id=" + Microsoft::clientId().toLatin1();
        const QByteArray form = clientForm_ + scopes;
        if (refreshToken.isEmpty()) {
            if (method == Method::Browser)
                return startBrowser();
            send(Step::Device, "申请设备代码", QString(oauthBase) + "devicecode", form);
            return;
        }

        // 令牌可能包含加号等特殊字符，独立编码后再放进表单字段。
        refresh_ = refreshToken;
        send(Step::Token, "刷新微软授权", QString(oauthBase) + "token",
             form + "&grant_type=refresh_token&refresh_token=" + QUrl::toPercentEncoding(refresh_));
    }

    void checkLicense(const QString &token, bool licenseOnly)
    {
        // 登录和启动共用官方许可接口。每次生成新的请求编号，避免复用缓存中的订阅状态。
        access_ = token;
        licenseOnly_ = licenseOnly;
        if (access_.isEmpty() || access_ == "0" || access_.contains('\r') || access_.contains('\n'))
            return fail("Minecraft 未返回有效的访问令牌。");
        send(Step::License, "查询游戏许可", QString(minecraftBase) + "/entitlements/license?requestId="
             + QUuid::createUuid().toString(QUuid::WithoutBraces));
    }

    void stop()
    {
        // 切换登录方式或用户取消时立即释放本机端口，旧网页无法完成新会话。
        if (callback_)
            callback_->stop();
        verifier_.clear();
        // abort() 会触发 finished，先断开连接以防旧请求重新进入登录逻辑。
        if (reply_) {
            reply_->disconnect(this);
            reply_->abort();
        }
        // 可能正在处理网络信号，延迟析构让 Qt 安全完成本次回调。
        deleteLater();
    }

private:
    enum class Step { Device, Token, XboxUser, XboxId, MinecraftXsts, Minecraft, License, Profile };

    void startBrowser()
    {
        // 先取得只在本机关联的随机端口，确保浏览器返回时监听器已经就绪。
        const auto state = randomValue();
        callback_ = new LoginCallback(this);
        if (!callback_->listen(state))
            return fail("无法启动本机登录回调，请使用设备码登录。");
        const auto redirect = QUrl::toPercentEncoding(callback_->redirectUri());

        // 浏览器只得到 S256 挑战值，原始验证串只在换取授权令牌时发给微软。
        verifier_ = randomValue();
        const auto challenge = QCryptographicHash::hash(verifier_,QCryptographicHash::Sha256)
            .toBase64(QByteArray::Base64UrlEncoding | QByteArray::OmitTrailingEquals);
        const auto url = QUrl::fromEncoded(QByteArray(oauthBase) + "authorize?" + clientForm_ + scopes
            + "&response_type=code&response_mode=query&prompt=select_account&redirect_uri=" + redirect
            + "&state=" + state + "&code_challenge_method=S256&code_challenge=" + challenge,QUrl::StrictMode);

        // 只处理与本次 state 匹配的一次回调，地址与最初的授权请求完全一致。
        connect(callback_,&LoginCallback::received,this,[this,redirect](const QString &code,const QString &error) {
            if (owner_->session_!=this || verifier_.isEmpty())
                return;
            if (error=="access_denied" || error=="authorization_declined")
                return fail("已取消微软授权。");
            if (!error.isEmpty() || code.isEmpty())
                return fail("微软浏览器授权未完成，请重试或使用设备码登录。");
            const auto verifier = std::exchange(verifier_,QByteArray{});
            emit owner_->verificationFinished();
            if (owner_->session_!=this)
                return;
            send(Step::Token,"兑换微软授权码",QString(oauthBase)+"token",
                 clientForm_ + scopes + "&grant_type=authorization_code&code=" + QUrl::toPercentEncoding(code)
                 + "&redirect_uri=" + redirect + "&code_verifier=" + verifier);
        });
        // 等待网页时限制本地监听时长。收到回调后验证串即被移走，不影响后续许可检查。
        QTimer::singleShot(10*60*1000,this,[this] {
            if (owner_->session_==this && !verifier_.isEmpty())
                fail("浏览器登录等待超时，请重新登录或使用设备码。");
        });
        emit owner_->verificationReady(url,{});
    }

    void fail(const QString &reason)
    {
        // 先结束当前会话，使接收方能在错误回调中立即重试。
        qWarning().noquote() << "微软登录失败" << reason;
        owner_->cancel();
        emit owner_->failed(reason);
    }

    void send(Step step, const QString &label, const QString &url, const QByteArray &body = {})
    {
        // 不允许携带令牌自动跳转。只有获取游戏许可和角色时发送游戏令牌。
        QNetworkRequest request{QUrl(url)};
        request.setAttribute(QNetworkRequest::RedirectPolicyAttribute, QNetworkRequest::ManualRedirectPolicy);
        request.setTransferTimeout(30000);
        request.setRawHeader("Accept", "application/json");
        if (step == Step::License || step == Step::Profile) {
            request.setRawHeader("Authorization", "Bearer " + access_.toUtf8());
            reply_ = network_.get(request);
        } else {
            const bool oauth = step == Step::Device || step == Step::Token;
            request.setRawHeader("Content-Type", oauth ? "application/x-www-form-urlencoded" : "application/json");
            if (step == Step::XboxUser || step == Step::XboxId || step == Step::MinecraftXsts)
                request.setRawHeader("x-xbl-contract-version", "1");
            reply_ = network_.post(request, body);
        }

        // 串行推进各阶段，当前请求结束后才允许发起下一条请求。
        connect(reply_, &QNetworkReply::finished, this, [this, step, label] {
            auto *reply = std::exchange(reply_, nullptr);
            reply->deleteLater();
            const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
            const auto document = QJsonDocument::fromJson(reply->isReadable() ? reply->readAll() : QByteArray{});
            const QJsonObject response = document.object();

            // 用户仍在网页操作属于正常状态。服务端要求减速时按 RFC 8628 增加五秒。
            if (step == Step::Token && !device_.isEmpty()) {
                // 短暂断网时保留已经发出的用户代码，按指数退避重试，最长不超过代码有效期。
                if (reply->error() == QNetworkReply::TimeoutError
                    || reply->error() == QNetworkReply::OperationCanceledError) {
                    intervalMs_ *= 2;
                    return schedulePoll();
                }
                const QString error = response.value("error").toString();
                if (error == "slow_down")
                    intervalMs_ += 5000;
                if (error == "authorization_pending" || error == "slow_down")
                    return schedulePoll();
            }

            // 未知异常仅输出阶段与数值错误码，不记录请求参数或响应体。
            if (reply->error() != QNetworkReply::NoError || status != 200) {
                // 仅已登录会话的 401 触发重新认证。无许可、断网或服务异常都直接阻止启动。
                if (licenseOnly_ && status == 401) {
                    owner_->cancel();
                    emit owner_->sessionExpired();
                    return;
                }
                // 游戏服务的错误字段和微软 OAuth 不同，先按实际失败的接口识别。
                if (status == 403 && step == Step::Minecraft)
                    return fail(minecraftLoginForbidden(document));
                const QString reason = loginError(response);
                if (!reason.isEmpty())
                    return fail(reason);
                if (status == 404 && step == Step::Profile)
                    return fail("请先在 minecraft.net 创建 Java 版角色。");
                if (status == 429)
                    return fail("登录请求过于频繁，请稍后重试。");
                if (!status)
                    return fail(QString("%1时网络异常，请检查连接（%2）。").arg(label).arg(int(reply->error())));
                return fail(QString("%1失败（HTTP %2）。").arg(label).arg(status));
            }
            if (!document.isObject())
                return fail(label + "时收到无效的服务响应。");
            advance(step, response);
        });
    }

    void schedulePoll()
    {
        // 使用单调时钟判断到期时间，避免调整系统时间导致过度轮询。
        const qint64 wait = qMin(intervalMs_, deadline_.remainingTime());
        QTimer::singleShot(int(wait), Qt::PreciseTimer, this, [this] {
            if (owner_->session_ != this)
                return;
            if (deadline_.hasExpired())
                return fail("设备代码已过期，请重新登录。");
            send(Step::Token, "获取微软授权", QString(oauthBase) + "token",
                 clientForm_ + "&grant_type=urn:ietf:params:oauth:grant-type:device_code&device_code="
                 + QUrl::toPercentEncoding(device_));
        });
    }

    void authorizeXbox(Step step, const QString &party)
    {
        // Xbox 服务与 Minecraft 接收的票据不同，分别请求 XUID 和游戏登录票据。
        const QJsonObject properties{{"SandboxId", "RETAIL"}, {"UserTokens", QJsonArray{userToken_}}};
        send(step, "获取 Xbox 授权", "https://xsts.auth.xboxlive.com/xsts/authorize",
             json({{"Properties", properties}, {"RelyingParty", party}, {"TokenType", "JWT"}}));
    }

    void advance(Step step, const QJsonObject &data)
    {
        switch (step) {
        case Step::Device: {
            // 只允许界面打开来自微软的 HTTPS 验证地址，不将轮询凭据展示给用户。
            const QUrl url(data.value("verification_uri").toString(), QUrl::StrictMode);
            const QString code = data.value("user_code").toString();
            device_ = data.value("device_code").toString();
            const int lifetime = data.value("expires_in").toVariant().toInt();
            const int interval = data.value("interval").toVariant().toInt();
            if (!verificationPage(url) || code.isEmpty() || device_.isEmpty()
                || code==device_ || QUrl::fromPercentEncoding(url.toEncoded()).contains(device_)
                || lifetime <= 0 || lifetime > 86400
                || interval <= 0 || interval >= lifetime)
                return fail("微软返回的设备代码或验证地址无效。");

            // 按微软规定的首次等待时间启动单次计时器，避免重叠轮询。
            intervalMs_ = interval * 1000;
            deadline_.setRemainingTime(lifetime * 1000, Qt::PreciseTimer);
            schedulePoll();
            // 仅采用微软明确提供的同源预填地址，绝不自行把设备令牌拼入网址。
            const QUrl complete(data.value("verification_uri_complete").toString(),QUrl::StrictMode);
            const bool prefilled = verificationPage(complete) && complete.host()==url.host()
                && !QUrl::fromPercentEncoding(complete.toEncoded()).contains(device_);
            emit owner_->verificationReady(prefilled ? complete : url,code);
            return;
        }
        case Step::Token: {
            // 首次登录与刷新共用后续流程。若微软轮换了刷新令牌，后续仅返回新值。
            const QString token = data.value("access_token").toString();
            const QString rotated = data.value("refresh_token").toString();
            if (!rotated.isEmpty())
                refresh_ = rotated;
            if (token.isEmpty() || refresh_.isEmpty())
                return fail("微软未返回完整授权，请重新登录。");

            // 仅交互式登录有设备码，静默续期不操作浏览器。完成后立即停用原来的短码。
            if (!device_.isEmpty()) {
                device_.clear();
                emit owner_->verificationFinished();
            }

            // Xbox 需要 RPS 格式的微软票据。RelyingParty 是协议字段，网络仍使用 HTTPS。
            const QJsonObject properties{{"AuthMethod", "RPS"}, {"SiteName", "user.auth.xboxlive.com"},
                                         {"RpsTicket", "d=" + token}};
            send(Step::XboxUser, "登录 Xbox", "https://user.auth.xboxlive.com/user/authenticate",
                 json({{"Properties", properties}, {"RelyingParty", "http://auth.xboxlive.com"}, {"TokenType", "JWT"}}));
            return;
        }
        case Step::XboxUser:
            // 固定本次登录的用户哈希，避免混用不同账号的票据。
            userHash_ = xboxClaims(data).value("uhs").toString();
            userToken_ = data.value("Token").toString();
            if (userHash_.isEmpty() || userToken_.isEmpty())
                return fail("Xbox 未返回用户凭据。");
            authorizeXbox(Step::XboxId, "http://xboxlive.com");
            return;
        case Step::XboxId:
        case Step::MinecraftXsts: {
            const QJsonObject claims = xboxClaims(data);
            const QString token = data.value("Token").toString();
            if (token.isEmpty() || claims.value("uhs").toString() != userHash_)
                return fail("Xbox 授权信息不一致，请重新登录。");
            if (step == Step::XboxId) {
                // XUID 是十进制长整数，按字符串传递可避免浮点精度损失。
                xuid_ = claims.value("xid").toString();
                if (!xuid_.toULongLong())
                    return fail("Xbox 未返回有效的玩家 ID。");
                authorizeXbox(Step::MinecraftXsts, "rp://api.minecraftservices.com/");
                return;
            }

            // 换取 Minecraft 访问令牌后，不再需要原始 Xbox 用户票据。
            userToken_.clear();
            send(Step::Minecraft, "登录 Minecraft", QString(minecraftBase) + "/launcher/login",
                 json({{"xtoken", "XBL3.0 x=" + userHash_ + ";" + token}, {"platform", "PC_LAUNCHER"}}));
            return;
        }
        case Step::Minecraft:
            // 新登录还需在许可通过后获取同一令牌对应的玩家档案。
            return checkLicense(data.value("access_token").toString(), false);
        case Step::License: {
            // 只有实际的游戏或产品许可才能继续，其他商城条目不代表拥有 Java 版。
            if (!data.value("items").isArray())
                return fail("无法读取 Minecraft 游戏许可。");
            for (const auto item : data.value("items").toArray()) {
                const QString name = item.toObject().value("name").toString();
                if (name == "game_minecraft" || name == "product_minecraft") {
                    // 复核仅针对本次进程中已认证过的玩家，不能凭本地档案触发。
                    if (licenseOnly_) {
                        owner_->cancel();
                        emit owner_->licenseVerified();
                        return;
                    }
                    send(Step::Profile, "读取角色", QString(minecraftBase) + "/minecraft/profile");
                    return;
                }
            }
            return fail("此账户没有有效的 Minecraft Java 版许可，请检查购买或订阅状态。");
        }
        case Step::Profile: {
            // 只返回启动所需的最少字段，皮肤、披风等资源不在登录阶段加载。
            const QString name = data.value("name").toString();
            const QString uuid = data.value("id").toString().toLower();
            static const QRegularExpression uuidFormat("^[0-9a-f]{32}$");
            if (name.isEmpty() || !uuidFormat.match(uuid).hasMatch())
                return fail("Minecraft 返回的玩家档案不完整。");

            // 返回值独立于会话，接收方可直接在成功回调中关闭登录窗口。
            const QString access = access_, xuid = xuid_, refresh = refresh_;
            owner_->cancel();
            emit owner_->authenticated(name, uuid, access, xuid, refresh);
            return;
        }
        }
    }

    // 请求按顺序执行，任意时刻只保留一个待完成的网络请求。
    Microsoft *owner_;
    QNetworkAccessManager network_;
    QNetworkReply *reply_ = nullptr;
    LoginCallback *callback_ = nullptr;
    QByteArray verifier_;
    QDeadlineTimer deadline_;
    bool licenseOnly_ = false;
    qint64 intervalMs_ = 0;
    QByteArray clientForm_;
    QString device_, refresh_, userHash_, userToken_, xuid_, access_;
};

Microsoft::Microsoft(QObject *parent) : QObject(parent) {}

QString Microsoft::clientId()
{
    // 应用 ID 已在 CMake 配置时校验，不能被账号文件、界面输入或下载源覆盖。
    return QStringLiteral(KO_CLIENT_ID);
}

void Microsoft::login(Method method, const QString &refreshToken)
{
    // 新请求会终止之前的授权，保证只消费当前登录的回调。
    cancel();
    session_ = new Session(this);
    session_->start(method,refreshToken);
}

void Microsoft::verifyLicense(const QString &accessToken)
{
    // 只重用内存中的游戏令牌，启动前的复核不会读取或写入刷新令牌。
    cancel();
    session_ = new Session(this);
    session_->checkLicense(accessToken, true);
}

void Microsoft::cancel()
{
    // 先清空活动指针，再中止网络，使尚未投递的轮询回调自动失效。
    if (auto *session = std::exchange(session_, nullptr))
        session->stop();
}
