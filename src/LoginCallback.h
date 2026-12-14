#pragma once

#include <QByteArray>
#include <QObject>
#include <QSet>
#include <QString>
#include <QTcpServer>

class QTcpSocket;

// 每次授权独占随机端口和 state。只接收本机浏览器重定向，不处理令牌交换或玩家许可。
class LoginCallback final : public QObject {
    Q_OBJECT
public:
    explicit LoginCallback(QObject *parent = nullptr);
    ~LoginCallback() override;
    bool listen(const QByteArray &state);
    // 关闭监听后仍保留本次 URI，换取令牌时必须复用授权请求中的原值。
    QString redirectUri() const;
    void stop();

signals:
    // 授权码与错误标识只会出现一个，其他参数不离开回调接收器。
    void received(const QString &code, const QString &error);

private:
    void accept(QTcpServer *server);
    void readRequest(QTcpSocket *socket);

    QTcpServer ipv4, ipv6;
    QSet<QTcpSocket *> pending;
    QByteArray expectedState;
    QString uri;
};
