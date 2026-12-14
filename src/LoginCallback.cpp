#include "LoginCallback.h"

#include <QCryptographicHash>
#include <QHostAddress>
#include <QNetworkProxy>
#include <QTcpSocket>
#include <QTimer>
#include <QUrlQuery>
#include <utility>

namespace {
// 浏览器可预先建立几个连接，但不会发送请求体。限制同时等待的数量、时长和请求头大小。
constexpr int MaxPeers = 8;
constexpr int MaxHeader = 16 * 1024;
constexpr int PeerTimeout = 5000;

// 只解析一次根路径 GET 请求。拒绝额外消息、折行、重复 Host 和任何正文传输。
bool parse(const QByteArray &head, quint16 port, const QByteArray &state, QString &code, QString &error)
{
    auto lines = head.split('\n');
    if (lines.size() < 2 || lines.size() > 128 || head.contains('\0'))
        return false;
    for (auto &line : lines) {
        if (!line.endsWith('\r') || line.count('\r') != 1)
            return false;
        line.chop(1);
    }
    const auto request = lines.takeFirst().split(' ');
    if (request.size() != 3 || request[0] != "GET" || !request[1].startsWith("/?")
        || (request[2] != "HTTP/1.1" && request[2] != "HTTP/1.0"))
        return false;

    // Host 必须与本次实际授权地址一致，其他域名即使解析到本机也不能使用这个回调。
    const auto host = "localhost:" + QByteArray::number(port);
    bool hostSeen = false;
    for (const auto &line : std::as_const(lines)) {
        const auto colon = line.indexOf(':');
        if (colon <= 0)
            return false;
        const auto name = line.left(colon).toLower();
        for (const char c : name)
            if (!(c >= 'a' && c <= 'z') && !(c >= '0' && c <= '9') && c != '-')
                return false;
        if (name == "transfer-encoding" || name == "content-length")
            return false;
        if (name == "host") {
            if (hostSeen || line.mid(colon + 1).trimmed().toLower() != host)
                return false;
            hostSeen = true;
        }
    }

    // 严格解析百分号编码。统计所有同名参数，不能用第一个值掩盖重复项或空的冲突项。
    const auto url = QUrl::fromEncoded(request[1], QUrl::StrictMode);
    if (!hostSeen || !url.isValid() || url.path() != "/" || url.hasFragment())
        return false;
    const QUrlQuery query(url);
    const auto states = query.allQueryItemValues("state", QUrl::FullyDecoded);
    const auto codes = query.allQueryItemValues("code", QUrl::FullyDecoded);
    const auto errors = query.allQueryItemValues("error", QUrl::FullyDecoded);
    if (state.isEmpty() || states.size() != 1 || states.first().toUtf8() != state
        || codes.size() + errors.size() != 1)
        return false;
    if (!codes.isEmpty()) {
        // 原样转交单个非空授权码，换令牌时由认证模块统一进行表单编码。
        if (codes.first().isEmpty())
            return false;
        for (const QChar c : codes.first())
            if (c.unicode() < 0x21 || c.unicode() > 0x7e)
                return false;
        code = codes.first();
        return true;
    }

    // 只转交协议错误标识。忽略 error_description 等可能包含账号信息的诊断字段。
    static const QSet<QString> known{"access_denied", "authorization_declined", "invalid_request",
        "unauthorized_client", "invalid_client", "unsupported_response_type", "invalid_scope",
        "server_error", "temporarily_unavailable", "interaction_required", "login_required",
        "account_selection_required", "consent_required"};
    if (!known.contains(errors.first()))
        return false;
    error = errors.first();
    return true;
}

// 仅使用预置文案。页面不回显查询参数，也不引用本机或网络上的任何资源。
QByteArray response(const QString &error)
{
    const bool declined = error == "access_denied" || error == "authorization_declined";
    const QByteArray heading = error.isEmpty() ? "已收到微软授权" : declined ? "已取消授权" : "未能完成授权";
    const QByteArray message = error.isEmpty() ? "可以关闭此页，返回启动器查看游戏许可验证结果。"
                                              : "可以关闭此页，返回启动器重新登录。";
    // 地址栏和当前历史条目立即替换为根路径。内容安全策略仅允许这段固定脚本运行。
    const QByteArray script = "history.replaceState(null,'','/');";
    const auto hash = QCryptographicHash::hash(script, QCryptographicHash::Sha256).toBase64();
    const QByteArray html = QByteArray(
        R"(<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>KoLauncher</title>)"
        R"(<meta name="viewport" content="width=device-width, initial-scale=1"><script>)")
        + script + R"(</script><style>
        body{margin:0;min-height:100vh;display:grid;place-items:center;text-align:center;
             background:#101e27;color:#f2f6f6;font:16px/1.7 system-ui,"Microsoft YaHei UI",sans-serif}
        main{margin:20px;padding:36px;border-radius:18px;border:1px solid #38505b;background:#172a35}
        b{color:#ffcd82;font-size:18px}h1{font-size:26px;margin:16px 0 6px}p{margin:0;color:#adbec6}
        </style><main><b>KoLauncher</b><h1>)" + heading + "</h1><p>" + message + "</p></main></html>";
    return "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n"
           "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n"
           "Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'none'; "
           "form-action 'none'; style-src 'unsafe-inline'; script-src 'sha256-" + hash
           + "'\r\nConnection: close\r\nContent-Length: " + QByteArray::number(html.size()) + "\r\n\r\n" + html;
}
} // namespace

LoginCallback::LoginCallback(QObject *parent) : QObject(parent)
{
    // 本地授权不经过系统代理。两个地址族共享同一份并发限制及一次性状态。
    for (auto *server : {&ipv4, &ipv6}) {
        server->setProxy(QNetworkProxy::NoProxy);
        server->setMaxPendingConnections(MaxPeers);
        server->setListenBacklogSize(MaxPeers);
        connect(server, &QTcpServer::newConnection, this, [this, server] { accept(server); });
    }
}

LoginCallback::~LoginCallback()
{
    stop();
}

bool LoginCallback::listen(const QByteArray &state)
{
    // 新登录先废弃所有旧连接，由系统分配 IPv4 端口，尽可能同时服务优先选择 IPv6 的浏览器。
    stop();
    uri.clear();
    if (state.isEmpty() || !ipv4.listen(QHostAddress::LocalHost, 0))
        return false;
    ipv6.listen(QHostAddress::LocalHostIPv6, ipv4.serverPort());
    expectedState = state;
    uri = QStringLiteral("http://localhost:%1/").arg(ipv4.serverPort());
    return true;
}

QString LoginCallback::redirectUri() const
{
    return uri;
}

void LoginCallback::stop()
{
    // 已开始回包的连接已从 pending 移出。其余连接直接断开，不留下可重复使用的回调入口。
    expectedState.clear();
    ipv4.close();
    ipv6.close();
    const auto waiting = std::exchange(pending, {});
    for (auto *socket : waiting) {
        socket->disconnect(this);
        socket->abort();
        socket->deleteLater();
    }
}

void LoginCallback::accept(QTcpServer *server)
{
    auto *socket = server->nextPendingConnection();
    if (!socket)
        return;
    // 同时核对对端地址。超出并发上限时拒绝新连接，不中断已经接入的浏览器请求。
    connect(socket, &QTcpSocket::disconnected, socket, &QObject::deleteLater);
    if (!socket->peerAddress().isLoopback() || expectedState.isEmpty() || pending.size() >= MaxPeers) {
        socket->abort();
        return;
    }
    pending.insert(socket);
    socket->setReadBufferSize(MaxHeader + 1);
    connect(socket, &QTcpSocket::disconnected, this, [this, socket] { pending.remove(socket); });
    connect(socket, &QTcpSocket::readyRead, this, [this, socket] { readRequest(socket); });
    QTimer::singleShot(PeerTimeout, socket, &QTcpSocket::abort);
}

void LoginCallback::readRequest(QTcpSocket *socket)
{
    // 保留分段到达的头部，收到完整结束符再解析。连接只允许一个请求。
    const auto bytes = socket->peek(MaxHeader + 1);
    const auto end = bytes.indexOf("\r\n\r\n");
    if (bytes.size() <= MaxHeader && end < 0)
        return;
    QString code, error;
    if (bytes.size() > MaxHeader || end < 0 || end + 4 != bytes.size()
        || !parse(bytes.left(end + 1), ipv4.serverPort(), expectedState, code, error)) {
        // 浏览器的额外探测或错误的 state 不能消费正在等待的授权。
        socket->abort();
        return;
    }

    // 先摘除唯一合法连接、关闭两端监听，再通知调用方。即便调用方立即销毁会话，
    // 该连接也能独立发完短页面，断开后由自身的 disconnected 信号安排回收。
    pending.remove(socket);
    socket->disconnect(this);
    socket->setParent(nullptr);
    stop();
    socket->write(response(error));
    socket->disconnectFromHost();
    emit received(code, error);
}
