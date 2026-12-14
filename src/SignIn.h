#pragma once
#include "Library.h"
#include "Microsoft.h"
#include "Vanilla.h"

#include <QWidget>

class QLabel;
class QVBoxLayout;
class QLineEdit;
class QPushButton;

// 添加账号时允许本地管理，启动游戏时只显示微软授权。
class SignIn final : public QWidget {
    Q_OBJECT
public:
    explicit SignIn(const QList<Account> &accounts, bool launching, QWidget *parent = nullptr);
signals:
    // 本地资料与认证成功使用不同信号，本地账号永远无法产生游戏会话。
    void localAdded(const Account &account);
    void authenticated(const Player &player);
    void cancelled();
private:
    void changeKind(bool offline);
    void submit();
    void beginLogin(Microsoft::Method method, const QString &refreshToken = {});
    void copyDeviceCode();
    void openVerification();
    void clearVerification();
    void renewToken();
    void issue(const QString &text);

    Microsoft microsoft;
    // 保存要续期的玩家 ID，避免在重新授权时意外启动另一个玩家的角色。
    QString expectedUuid;
    enum class Phase { Idle, Keychain, Authorizing };
    Phase phase = Phase::Idle;
    QLineEdit *input;
    QVBoxLayout *actions;
    bool verifyOnly, localMode = false;
    QLabel *heading, *caption, *error;
    QPushButton *local, *online, *proceed, *device, *browser, *deviceLogin;
    QUrl verification;
};
