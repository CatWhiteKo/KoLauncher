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
    : QWidget(parent), verifyOnly(launching)
{
    // 只有真正的微软账号需要核对 UUID。本地管理账号在启动时必须另行登录。
    if (launching && !accounts.isEmpty() && !accounts.first().offline())
        expectedUuid = accounts.first().uuid;

    // 让山谷跨越整个窗口。左侧保留可读的登录区域，表单与小屋分别落在画面两侧。
    auto *layout = new QVBoxLayout(this);
    layout->setContentsMargins(0,0,0,0);
    auto *valley = new Panorama(true);
    valley->setProperty("dragArea",true);
    layout->addWidget(valley);
    auto *columns = new QHBoxLayout(valley);
    columns->setContentsMargins(0,70,0,32);
    columns->setSpacing(0);
    columns->addStretch(1);
    auto *form = new QWidget;
    form->setFixedWidth(322);
    auto *box = new QVBoxLayout(form);
    box->setContentsMargins(0,0,0,0);
    box->setSpacing(0);
    columns->addWidget(form,0,Qt::AlignVCenter);
    columns->addStretch(8);

    // 小狐狸与个人头像保持相同像素风格。首次添加与启动验证共用状态区域。
    auto *fox = new QLabel;
    fox->setPixmap(icon("fox").pixmap(84,60));
    box->addWidget(fox,0,Qt::AlignLeft);
    box->addSpacing(15);
    heading = label(launching ? "验证微软账号" : "添加账号",34,true);
    heading->setObjectName("white");
    box->addWidget(heading);
    box->addSpacing(8);
    caption = label({},15);
    caption->setObjectName("soft");
    caption->setWordWrap(true);
    box->addWidget(caption);
    box->addSpacing(24);

    // 只为需要填写本地昵称的流程展示输入框，微软登录按下主按钮即可开始。
    input = new QLineEdit;
    input->setObjectName("username");
    input->setAccessibleName("玩家名");
    input->setPlaceholderText("玩家名，3–16 位字母、数字或下划线");
    input->setMaxLength(16);
    input->setFixedHeight(48);
    input->setClearButtonEnabled(true);
    box->addWidget(input);
    // 两种登录均可重开原网页。只有选择设备码时，才需要在旁边展示可复制的短码。
    auto *verificationRow = new QHBoxLayout;
    verificationRow->setSpacing(10);
    device = button("复制设备代码","copy","复制设备代码","outline");
    device->setFixedHeight(47);
    device->hide();
    verificationRow->addWidget(device,1);
    browser = button(" 打开浏览器","link","在默认浏览器中打开微软验证页","primary");
    browser->setFixedHeight(47);
    browser->hide();
    verificationRow->addWidget(browser);
    box->addLayout(verificationRow);
    error = label({},13);
    error->setObjectName("error");
    // 系统没有可用的默认浏览器时，允许直接选中并复制微软验证网址。
    error->setTextInteractionFlags(Qt::TextSelectableByMouse | Qt::TextSelectableByKeyboard);
    error->setWordWrap(true);
    error->hide();
    box->addWidget(error);
    actions = new QVBoxLayout;
    actions->setContentsMargins(0,0,0,0);
    actions->setSpacing(12);
    box->addLayout(actions);
    proceed = button("使用微软登录", "microsoft", {}, "login");
    proceed->setIconSize(QSize(23,23));
    proceed->setFixedHeight(50);
    actions->addWidget(proceed);

    // 备用设备码在添加账号与启动验证时均可用。即使网页没有正常返回，也能立即切换方式。
    deviceLogin = button("使用设备码登录",{},"在本机或其他设备上输入短码完成授权","link");
    actions->addWidget(deviceLogin,0,Qt::AlignCenter);
    connect(deviceLogin,&QPushButton::clicked,this,[this] {
        beginLogin(Microsoft::Method::Device);
    });

    // 本地账号是管理入口，登录验证状态下始终隐藏，不改变原有的启动授权流程。
    local = button("  使用本地账号","user","添加本地管理账号","secondary");
    local->setFixedHeight(48);
    actions->addWidget(local);
    online = button(" 返回微软登录","back",{},"link");
    actions->addWidget(online,0,Qt::AlignCenter);
    connect(local,&QPushButton::clicked,this,[this] { changeKind(true); });
    connect(online,&QPushButton::clicked,this,[this] { changeKind(false); });
    if (!accounts.isEmpty()) {
        auto *back = button({},"back","返回启动器","glass");
        back->setFixedSize(40,40);
        // 账号切换或启动授权时，独立返回键只退回进入此页面前的位置。
        auto *top = new QHBoxLayout;
        top->addWidget(back);
        top->addStretch();
        box->insertLayout(0,top);
        box->insertSpacing(1,16);
        connect(back,&QPushButton::clicked,this,[this] {
            microsoft.cancel();
            phase = Phase::Idle;
            clearVerification();
            emit cancelled();
        });
    }

    // 浏览器授权和设备码授权共用同一登录会话，切换时会立即停掉之前的回调或轮询。
    connect(proceed,&QPushButton::clicked,this,&SignIn::submit);
    connect(input,&QLineEdit::returnPressed,this,&SignIn::submit);
    connect(input,&QLineEdit::textEdited,error,&QLabel::hide);
    connect(device,&QPushButton::clicked,this,&SignIn::copyDeviceCode);
    connect(browser,&QPushButton::clicked,this,&SignIn::openVerification);
    connect(&microsoft,&Microsoft::verificationReady,this,[this](const QUrl &url,const QString &code) {
        // 只在本轮收到验证地址时打开一次。轮询和静默续期均不反复唤起浏览器。
        if (phase != Phase::Authorizing || !verification.isEmpty())
            return;
        verification = url;
        device->setText(code);
        device->setVisible(!code.isEmpty());
        if (code.isEmpty()) {
            caption->setText("请在浏览器中登录，授权后会自动继续。");
            deviceLogin->setText("改用设备码登录");
            deviceLogin->show();
        }
        browser->show();
        actions->setContentsMargins(0,12,0,0);
        openVerification();
    });
    connect(&microsoft,&Microsoft::verificationFinished,this,[this] {
        // 网页操作结束后不再提供已用过的入口。后续由启动器核对 Xbox 账号和游戏许可。
        clearVerification();
        caption->setText("正在验证游戏许可…");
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

    // 先完成页面与主窗口的信号连接，再读取凭据或发起系统浏览器登录。
    changeKind(false);
    if (launching) {
        phase = Phase::Keychain;
        deviceLogin->hide();
        caption->setText("正在验证微软账号…");
        proceed->setIcon({});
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
    // 只在添加时可切换身份。每次进入页面重设图标及辅助名称，避免取消授权后残留状态。
    localMode = offline && !verifyOnly;
    if (!verifyOnly)
        heading->setText(localMode ? "本地账号" : "添加账号");
    error->clear();
    error->hide();
    input->setVisible(localMode);
    // 本地输入框和继续按钮之间保留固定间距；隐藏时不占用微软入口空间。
    actions->setContentsMargins(0,localMode ? 14 : 0,0,0);
    deviceLogin->setText("使用设备码登录");
    deviceLogin->setVisible(!localMode);
    local->setVisible(!localMode && !verifyOnly);
    online->setVisible(localMode);
    caption->setText(localMode ? "仅用于管理实例，启动游戏需登录微软。" : "使用拥有 Minecraft Java 版的微软账号。");
    proceed->setText(localMode ? "进入实例管理" : "  使用微软登录");
    proceed->setIcon(localMode ? QIcon{} : icon("microsoft"));
    proceed->setAccessibleName(proceed->text().trimmed());
    if (localMode)
        input->setFocus(Qt::OtherFocusReason);
    else
        proceed->setFocus(Qt::OtherFocusReason);
}

void SignIn::beginLogin(Microsoft::Method method,const QString &refreshToken)
{
    // 开始新授权前收起上一轮的地址和操作入口，避免把授权码发给另一次请求。
    clearVerification();
    phase = Phase::Authorizing;
    local->hide();
    online->hide();
    caption->setText(!refreshToken.isEmpty() ? "正在验证游戏许可…" :
                     method==Microsoft::Method::Device ? "正在获取设备代码…" : "正在打开微软登录页…");
    proceed->setIcon({});
    proceed->setText("取消验证");
    proceed->setAccessibleName(proceed->text());
    microsoft.login(method,refreshToken);
}

void SignIn::copyDeviceCode()
{
    // 仅复制微软用于手动输入的 user_code。浏览器免码登录、静默续期都不会更改剪贴板。
    const auto code = device->text();
    if (phase!=Phase::Authorizing || verification.isEmpty() || code.isEmpty())
        return;
    auto *clipboard = QApplication::clipboard();
    clipboard->setText(code);
    // 系统剪贴板可能暂时被占用，只有实际写入成功时才提示可以粘贴。
    const bool copied = clipboard->text()==code;
    device->setIcon(copied ? icon("check","#90e4c6") : icon("copy"));
    caption->setText(copied ? "设备码已复制，请在微软验证页粘贴。"
                            : "复制失败，请点击设备码重试或手动输入。");
}

void SignIn::openVerification()
{
    // 先复制再跳转，手动重开网页也沿用原设备码，不重新发起授权。
    if (phase != Phase::Authorizing || verification.isEmpty())
        return;
    if (!device->text().isEmpty())
        copyDeviceCode();
    if (QDesktopServices::openUrl(verification)) {
        error->hide();
        return;
    }
    // 浏览器登录 URL 含有本次授权的随机参数，不把整条地址显示在界面或日志中。
    qWarning() << "无法打开默认浏览器";
    error->setText(device->text().isEmpty() ? "未能打开默认浏览器，请重试或改用设备码登录。"
                   : "未能打开浏览器，请手动访问\n" + verification.toDisplayString());
    error->show();
}

void SignIn::clearVerification()
{
    // 仅清理仍由本次登录持有的短码，用户随后复制的其他内容保持原样。
    if (!verification.isEmpty() && !device->text().isEmpty()) {
        auto *clipboard = QApplication::clipboard();
        if (clipboard->ownsClipboard() && clipboard->text()==device->text())
            clipboard->clear();
    }
    // 取消、过期、失败或授权成功时，清理当前会话的入口及手动访问提示。
    deviceLogin->hide();
    device->hide();
    device->setText({});
    browser->hide();
    verification.clear();
    error->clear();
    error->hide();
    actions->setContentsMargins(0,0,0,0);
}

void SignIn::issue(const QString &text)
{
    // 回到初始状态后，迟到的密钥环回调不会重新触发登录。
    phase = Phase::Idle;
    clearVerification();
    changeKind(false);
    error->setText(text);
    error->setVisible(!text.isEmpty());
    if (!text.isEmpty())
        actions->setContentsMargins(0,12,0,0);
}

void SignIn::submit()
{
    if (phase != Phase::Idle) {
        microsoft.cancel();
        issue({});
        return;
    }
    if (localMode) {
        // 本地名称只用于管理界面的账号列表，绝不生成占位访问令牌。
        const auto value = input->text().trimmed();
        static const QRegularExpression valid(R"(\A[A-Za-z0-9_]{3,16}\z)");
        if (!valid.match(value).hasMatch()) {
            error->show();
            error->setText("玩家名需为 3–16 位英文字母、数字或下划线。");
            return;
        }
        emit localAdded(Account::local(value));
        return;
    }
    beginLogin(Microsoft::Method::Browser);
}

void SignIn::renewToken()
{
    // 本地账号没有可续期的凭据，启动时进入系统浏览器授权。
    if (expectedUuid.isEmpty())
        return beginLogin(Microsoft::Method::Browser);
#ifdef KO_KEYCHAIN
    // 只查找绑定到此应用及当前玩家的刷新令牌。没有凭据时再打开浏览器。
    auto *job = new QKeychain::ReadPasswordJob("KoLauncher",this);
    job->setKey(Microsoft::clientId() + "/" + expectedUuid);
    job->setInsecureFallback(false);
    connect(job,&QKeychain::Job::finished,this,[this,job] {
        if (phase != Phase::Keychain)
            return;
        beginLogin(Microsoft::Method::Browser,job->error() == QKeychain::NoError ? job->textData() : QString{});
    });
    job->start();
#else
    beginLogin(Microsoft::Method::Browser);
#endif
}
