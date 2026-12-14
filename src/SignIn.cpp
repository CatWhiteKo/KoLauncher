#include "SignIn.h"
#include "Design.h"
#include <QApplication>
#include <QClipboard>
#include <QDesktopServices>
#include <QHBoxLayout>
#include <QLineEdit>
#include <QRegularExpression>
#include <QTimer>

#ifdef KO_KEYCHAIN
#include <qt6keychain/keychain.h>
#endif

using namespace Design;

namespace {
// 仅持久化长期刷新令牌。没有安全存储时仍能使用本次会话，禁止回退到明文。
void keepToken(const QString &key, const QString &secret)
{
#ifdef KO_KEYCHAIN
    auto *job = new QKeychain::WritePasswordJob("KoLauncher", qApp);
    job->setKey(key);
    job->setInsecureFallback(false);
    job->setTextData(secret);
    QObject::connect(job, &QKeychain::Job::finished, qApp, [job] {
        if (job->error() != QKeychain::NoError)
            qWarning() << "系统密钥环不可用，微软凭据仅在本次运行有效";
    });
    job->start();
#else
    Q_UNUSED(key)
    Q_UNUSED(secret)
#endif
}
}

SignIn::SignIn(const QList<Account> &accounts, bool launching, QWidget *parent)
    : QWidget(parent)
{
    // 只有真正的微软账号需要核对 UUID。本地管理账号在启动时必须另行登录。
    if (launching && !accounts.isEmpty() && !accounts.first().offline())
        expectedUuid = accounts.first().uuid;

    // 初次登录将插画和表单左右分开。右侧保持舒适行宽，大屏时表单始终居中。
    auto *layout = new QHBoxLayout(this);
    layout->setSpacing(0);
    layout->setContentsMargins(0,0,0,0);
    layout->addWidget(new Valley(true), 11);
    auto *right = new QWidget;
    right->setObjectName("paper");
    right->setMinimumWidth(418);
    layout->addWidget(right, 10);
    auto *column = new QVBoxLayout(right);
    column->setContentsMargins(32,22,32,22);
    auto *form = new QWidget;
    form->setMinimumWidth(338);
    form->setMaximumWidth(370);
    auto *box = new QVBoxLayout(form);
    box->setContentsMargins(0,0,0,0);
    box->setSpacing(0);
    column->addWidget(form,0,Qt::AlignCenter);
    box->addWidget(brand(),0,Qt::AlignLeft);
    box->addSpacing(38);
    box->addWidget(label(launching ? "验证微软账号" : "添加账号",27,true));
    box->addSpacing(24);

    // 默认展示微软登录。本地账号只用于管理实例，在启动流程中隐藏整个切换栏。
    auto *tabs = new QWidget;
    tabs->setObjectName("segments");
    auto *row = new QHBoxLayout(tabs);
    row->setContentsMargins(4,4,4,4);
    row->setSpacing(4);
    local = button(" 本地账号","user",{},"segment");
    online = button(" 微软账号","microsoft",{},"segment");
    for (auto *tab : {online,local}) {
        row->addWidget(tab);
        tab->setCheckable(true);
        tab->setAutoExclusive(true);
        connect(tab,&QPushButton::clicked,this,[this,tab] { changeKind(tab == local); });
    }
    tabs->setVisible(!launching);
    box->addWidget(tabs);
    box->addSpacing(22);
    caption = label({},14,true);
    caption->setWordWrap(true);
    box->addWidget(caption);
    box->addSpacing(9);
    input = new QLineEdit;
    input->setAccessibleName("玩家名");
    input->setPlaceholderText("3–16 位字母、数字或下划线");
    input->setMaxLength(16);
    input->setFixedHeight(46);
    input->setClearButtonEnabled(true);
    box->addWidget(input);
    device = button({},"copy","复制设备代码并前往微软验证","outline");
    device->setMinimumWidth(265);
    device->setFixedHeight(42);
    device->hide();
    box->addWidget(device,0,Qt::AlignCenter);
    error = label({},13);
    error->setObjectName("error");
    error->setWordWrap(true);
    error->setMinimumHeight(30);
    box->addWidget(error);
    box->addSpacing(4);
    proceed = button("使用微软登录", {}, {}, "primary");
    proceed->setMinimumWidth(338);
    proceed->setFixedHeight(48);
    box->addWidget(proceed);
    if (!accounts.isEmpty()) {
        auto *back = button(" 返回","back",{},"link");
        box->addSpacing(10);
        box->addWidget(back,0,Qt::AlignCenter);
        connect(back,&QPushButton::clicked,this,[this] {
            microsoft.cancel();
            emit cancelled();
        });
    }

    // 玩家无需了解应用注册。只在收到官方设备代码后提供跳转入口。
    connect(proceed,&QPushButton::clicked,this,&SignIn::submit);
    connect(input,&QLineEdit::returnPressed,this,&SignIn::submit);
    connect(input,&QLineEdit::textEdited,error,&QLabel::clear);
    connect(device,&QPushButton::clicked,this,[this] {
        // 仅在用户主动点击时写剪贴板和打开浏览器，设备令牌一直留在登录会话中。
        QApplication::clipboard()->setText(device->text().trimmed());
        if (!QDesktopServices::openUrl(verification))
            error->setText("请在浏览器中打开 " + verification.toString());
    });
    connect(&microsoft,&Microsoft::codeReady,this,[this](const QUrl &url,const QString &code) {
        verification = url;
        caption->setText("点击复制验证码，前往微软登录");
        device->setText(code);
        device->show();
    });
    connect(&microsoft,&Microsoft::failed,this,&SignIn::issue);
    connect(&microsoft,&Microsoft::authenticated,this,
            [this](const QString &name,const QString &uuid,const QString &token,const QString &xuid,const QString &refreshToken) {
        // 自动续期时不能无声切换玩家。需要更换账号时应从新增入口进入。
        if (!expectedUuid.isEmpty() && expectedUuid != uuid)
            return issue("登录的玩家不一致，请返回后添加新账号。");
        // 密钥环以当前应用 ID 和真实玩家 UUID 隔离，不采信账号文件里的客户端配置。
        const auto client = Microsoft::clientId();
        keepToken(client + "/" + uuid, refreshToken);
        issue({});
        emit authenticated({name,uuid,token,xuid,client});
    });

    // 先完成页面与主窗口的信号连接，再根据启动时选择的身份读取凭据或申请设备码。
    changeKind(false);
    if (launching) {
        phase = Phase::Keychain;
        caption->setText("正在验证微软账号…");
        proceed->setText("取消验证");
        proceed->setAccessibleName(proceed->text());
        QTimer::singleShot(0,this,[this] {
            if (phase == Phase::Keychain)
                renewToken();
        });
    }
}

void SignIn::changeKind(bool offline)
{
    // 输入框只承载本地玩家名，不再让用户填写或覆盖微软应用 ID。
    (offline ? local : online)->setChecked(true);
    error->clear();
    caption->setText(offline ? "玩家名" : "请使用拥有 Minecraft Java 版的微软账号。");
    input->setVisible(offline);
    proceed->setText(offline ? "仅管理实例" : "使用微软登录");
    proceed->setAccessibleName(proceed->text());
    if (offline)
        input->setFocus();
    else
        proceed->setFocus();
}

void SignIn::beginLogin(const QString &refreshToken)
{
    // 发出请求前先锁定账号类型，避免在设备代码轮询期间切换到本地资料。
    phase = Phase::Authorizing;
    local->setEnabled(false);
    online->setEnabled(false);
    error->clear();
    caption->setText(refreshToken.isEmpty() ? "正在获取设备代码…" : "正在验证游戏许可…");
    proceed->setText("取消验证");
    proceed->setAccessibleName(proceed->text());
    microsoft.login(refreshToken);
}

void SignIn::issue(const QString &text)
{
    // 取消或结束后清空短码，迟到的密钥环回调不会重新触发登录。
    phase = Phase::Idle;
    local->setEnabled(true);
    online->setEnabled(true);
    device->hide();
    device->setText({});
    verification.clear();
    changeKind(false);
    error->setText(text);
}

void SignIn::submit()
{
    if (phase != Phase::Idle) {
        microsoft.cancel();
        issue({});
        return;
    }
    if (local->isChecked()) {
        // 本地名称只用于管理界面的账号列表，绝不生成占位访问令牌。
        const auto value = input->text().trimmed();
        static const QRegularExpression valid(R"(\A[A-Za-z0-9_]{3,16}\z)");
        if (!valid.match(value).hasMatch()) {
            error->setText("玩家名需为 3–16 位英文字母、数字或下划线。");
            return;
        }
        emit localAdded(Account::local(value));
        return;
    }
    beginLogin();
}

void SignIn::renewToken()
{
    // 本地账号没有可续期的凭据，直接进入微软设备授权。
    if (expectedUuid.isEmpty())
        return beginLogin();
#ifdef KO_KEYCHAIN
    // 只查找绑定到此应用及当前玩家的刷新令牌。没有凭据时自动展示新设备码。
    auto *job = new QKeychain::ReadPasswordJob("KoLauncher",this);
    job->setKey(Microsoft::clientId() + "/" + expectedUuid);
    job->setInsecureFallback(false);
    connect(job,&QKeychain::Job::finished,this,[this,job] {
        if (phase != Phase::Keychain)
            return;
        beginLogin(job->error() == QKeychain::NoError ? job->textData() : QString{});
    });
    job->start();
#else
    beginLogin();
#endif
}
