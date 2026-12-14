#include "Window.h"
#include "Design.h"
#include "SignIn.h"

#include <QApplication>
#include <QCloseEvent>
#include <QDate>
#include <QDesktopServices>
#include <QFileDialog>
#include <QFileInfo>
#include <QGridLayout>
#include <QInputDialog>
#include <QLineEdit>
#include <QListWidget>
#include <QMenu>
#include <QMessageBox>
#include <QProgressBar>
#include <QShortcut>
#include <QStackedLayout>
#include <QTimer>

using namespace Design;

Window::Window(Library &libraryData) : lib(libraryData)
{
    setWindowTitle("KoLauncher");
    setObjectName("base");
    setMinimumSize(790,560);
    stack = new QStackedLayout(this);
    stack->setContentsMargins(0,0,0,0);

    // 下载活动独立于选择框。操作结束后才开放切换，避免把结果写到另一个实例。
    connect(&installer,&Installer::versionsReady,this,[this](const QJsonArray &entries) {
        versions = entries;
        state = State::Idle;
        rebuild();
    });
    connect(&installer,&Installer::progress,this,[this](const QString &step, int done, int total) {
        if (state != State::Installing)
            return;
        phase->setText(total ? QString("%1    %2 / %3").arg(step).arg(done).arg(total) : step);
        progress->setRange(0,total);
        progress->setValue(done);
    });
    connect(&installer,&Installer::installed,this,[this](const QJsonObject &version) {
        if (!lib.publish(version,target)) {
            reset();
            warn("无法写入实例配置，请检查数据目录权限。");
            return;
        }
        state = State::Idle;
        showPage(false);
    });
    connect(&installer,&Installer::cancelled,this,&Window::reset);
    connect(&installer,&Installer::failed,this,[this](const QString &error) {
        const bool loading = state == State::Fetching;
        reset();
        if (loading && versions.isEmpty())
            empty->setText(error);
        else
            warn(error);
    });

    // 对内存中的微软会话重新验权。只有本次请求成功才能使用当前玩家启动。
    connect(&license,&Microsoft::licenseVerified,this,&Window::launchVerified);
    connect(&license,&Microsoft::sessionExpired,this,[this] {
        // 游戏令牌已过期，重新走微软认证、正版许可与角色验证，禁止退回本地身份。
        session = {};
        showLogin(true);
    });
    connect(&license,&Microsoft::failed,this,[this](const QString &message) {
        reset();
        warn(message);
    });

    // 游戏退出时恢复启动器；关闭游戏运行中的启动器窗口只会将它隐藏。
    connect(&game,&GameProcess::started,this,[this] {
        state = State::Playing;
        selection();
        showMinimized();
    });
    connect(&game,&GameProcess::finished,this,[this](int code) {
        reset();
        showNormal();
        if (code != 0)
            warn(QString("游戏异常退出，代码 %1。请检查实例下的 logs/latest.log。").arg(code));
    });
    connect(&game,&GameProcess::failed,this,[this](const QString &error) {
        reset();
        warn(error);
    });

    // 无账号时不创建下载页，也不发起任何网络请求。
    if (lib.accounts.isEmpty())
        showLogin();
    else
        home();
}

void Window::showLogin(bool launching)
{
    auto *screen = new SignIn(lib.accounts, launching);
    stack->addWidget(screen);
    stack->setCurrentWidget(screen);
    // 退出表单时释放大图及短期设备码，页面不会在后台继续轮询。
    auto dismiss = [this,screen] {
        stack->removeWidget(screen);
        screen->deleteLater();
        if (!main)
            home();
        else
            stack->setCurrentWidget(main);
    };
    connect(screen,&SignIn::cancelled,this,[this,launching,dismiss] {
        dismiss();
        if (launching)
            reset();
    });

    // 本地名片只记录显示信息。验证通过的玩家也只将公开资料写入账号列表。
    const auto selectAccount = [this,dismiss](const Account &account) {
        auto before = lib.accounts;
        lib.accounts.removeIf([&](const Account &a) { return a.uuid == account.uuid; });
        lib.accounts.prepend(account);
        if (!lib.save()) {
            lib.accounts = before;
            warn("无法写入账号配置，请检查数据目录。");
            return false;
        }
        session = {};
        dismiss();
        profile->setText(" " + account.name);
        profile->setIcon(portrait(account.uuid));
        selection();
        return true;
    };
    if (!launching)
        connect(screen,&SignIn::localAdded,this,selectAccount);
    connect(screen,&SignIn::authenticated,this,[this,launching,selectAccount](const Player &player) {
        // 此信号仅在微软、Xbox、Java 版许可和玩家档案全部验证成功后发出。
        if (!selectAccount({player.name,player.uuid,player.clientId}))
            return;
        session = player;
        if (launching)
            launchVerified();
    });
}

void Window::home()
{
    main = new QWidget;
    stack->addWidget(main);
    stack->setCurrentWidget(main);
    auto *body = new QVBoxLayout(main);
    body->setContentsMargins(0,0,0,0);
    body->setSpacing(0);

    // 两侧使用等宽伸缩列，保证账号名长短不改变中央导航的位置。
    auto *mast = new QWidget;
    mast->setObjectName("mast");
    mast->setFixedHeight(74);
    auto *top = new QGridLayout(mast);
    top->setContentsMargins(31,0,30,0);
    top->setHorizontalSpacing(6);
    top->setColumnStretch(0,1);
    top->setColumnStretch(3,1);
    top->addWidget(brand(),0,0,Qt::AlignLeft);
    library = button(" 实例库","cube","我的实例");
    install = button(" 版本下载","download","浏览原版游戏版本");
    for (auto *nav : {library,install}) {
        nav->setCheckable(true);
        nav->setFixedHeight(40);
    }
    top->addWidget(library,0,1);
    top->addWidget(install,0,2);
    auto *account = new QHBoxLayout;
    const auto &first = lib.accounts.first();
    profile = button(" " + first.name,{},"切换或添加账号","profile");
    profile->setIconSize(QSize(30,30));
    profile->setIcon(portrait(first.uuid));
    options = button({},"settings","启动器设置","tool");
    account->addWidget(profile);
    account->addSpacing(5);
    account->addWidget(options);
    top->addLayout(account,0,3,Qt::AlignRight);
    body->addWidget(mast);

    // 插画是当前选择的操作区，版本切换仅更新文字和操作状态。
    auto *content = new QVBoxLayout;
    content->setContentsMargins(32,22,32,26);
    content->setSpacing(0);
    body->addLayout(content,1);
    hero = new Valley(false);
    hero->setMinimumHeight(184);
    hero->setMaximumHeight(282);
    content->addWidget(hero,9);
    auto *scene = new QVBoxLayout(hero);
    scene->setContentsMargins(34,17,28,17);
    scene->setSpacing(0);
    scene->addStretch();
    subtitle = label({},14,true);
    subtitle->setObjectName("soft");
    scene->addWidget(subtitle);
    scene->addSpacing(4);
    title = label({},32,true);
    title->setObjectName("white");
    title->setSizePolicy(QSizePolicy::Ignored,QSizePolicy::Preferred);
    scene->addWidget(title);
    scene->addSpacing(20);

    auto *controls = new QHBoxLayout;
    controls->setSpacing(9);
    action = button("启动游戏","play",{},"glow");
    action->setFixedHeight(46);
    action->setMinimumWidth(152);
    controls->addWidget(action);
    folder = button({},"folder","打开游戏目录","glass");
    edit = button({},"edit","重命名实例","glass");
    repair = button({},"repair","校验并修复缺失或损坏的文件","glass");
    for (auto *tool : {folder,edit,repair}) {
        tool->setFixedSize(44,44);
        controls->addWidget(tool);
    }
    controls->addStretch();
    scene->addLayout(controls);

    // 安装中原位显示进度和取消图标，不叠加阻塞窗口。
    bar = new QWidget;
    auto *loader = new QGridLayout(bar);
    loader->setContentsMargins(0,0,0,0);
    loader->setHorizontalSpacing(14);
    phase = label({},13,true);
    phase->setObjectName("white");
    progress = new QProgressBar;
    progress->setFixedHeight(6);
    progress->setTextVisible(false);
    stop = button({},"close","取消安装","glass");
    loader->addWidget(phase,0,0);
    loader->addWidget(progress,1,0);
    loader->addWidget(stop,0,1,2,1);
    bar->setFixedSize(356,44);
    scene->addWidget(bar);
    scene->addStretch();

    // 正式版和快照版采用互斥筛选，搜索输入即时过滤，不需要额外确认。
    auto *filters = new QHBoxLayout;
    filters->setSpacing(10);
    heading = label("我的实例",20,true);
    filters->addWidget(heading);
    types = new QWidget;
    types->setObjectName("segments");
    auto *tabs = new QHBoxLayout(types);
    tabs->setContentsMargins(4,4,4,4);
    tabs->setSpacing(3);
    release = button("正式版",{},{},"segment");
    snapshot = button("快照版",{},{},"segment");
    for (auto *b : {release,snapshot}) {
        b->setCheckable(true);
        b->setAutoExclusive(true);
        b->setFixedHeight(32);
        tabs->addWidget(b);
        connect(b,&QPushButton::clicked,this,[this] {
            picked.clear();
            rebuild();
        });
    }
    release->setChecked(true);
    filters->addWidget(types);
    filters->addStretch();
    search = new QLineEdit;
    search->setMinimumWidth(154);
    search->setMaximumWidth(225);
    search->setFixedHeight(38);
    search->addAction(icon("search","#658075"),QLineEdit::LeadingPosition);
    search->setClearButtonEnabled(true);
    filters->addWidget(search);
    source = button(" BMCLAPI","server","下载源","outline");
    filters->addWidget(source);
    refresh = button({},"refresh","刷新列表","outline");
    filters->addWidget(refresh);
    content->addSpacing(20);
    content->addLayout(filters);
    content->addSpacing(12);

    list = new QListWidget;
    list->setItemDelegate(new Row(list));
    list->setUniformItemSizes(true);
    list->setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
    list->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    list->setMouseTracking(true);
    list->setMinimumHeight(110);
    list->setCursor(Qt::PointingHandCursor);
    content->addWidget(list,11);
    empty = label({},15);
    empty->setWordWrap(true);
    empty->setAlignment(Qt::AlignCenter);
    empty->setObjectName("muted");
    content->addWidget(empty,11);

    // 只有一个实例时不再重复它的名称和列表。下方直接进入该实例最常用的目录。
    shortcuts = new QWidget;
    auto *links = new QHBoxLayout(shortcuts);
    links->setSpacing(14);
    links->setContentsMargins(0,0,0,0);
    auto shortcut = [&](const QString &caption, const QString &glyph, const QString &dir) {
        auto *link = button("  " + caption, glyph, "打开" + caption + "目录", "outline");
        link->setIconSize(QSize(24,24));
        link->setFixedHeight(70);
        links->addWidget(link,1);
        connect(link,&QPushButton::clicked,this,[this,dir] {
            const auto path = current().gameDir() + "/" + dir;
            if (QDir().mkpath(path))
                open(path);
            else
                warn("无法访问此实例目录。");
        });
    };
    shortcut("存档","mountain","saves");
    shortcut("资源包","cube","resourcepacks");
    shortcut("截图","photo","screenshots");
    shortcut("日志","log","logs");
    content->addWidget(shortcuts);

    // 鼠标双击与键盘回车统一走当前主操作。快捷键在表单遮盖主窗口时停用。
    connect(library,&QPushButton::clicked,this,[this]{ showPage(false); });
    connect(install,&QPushButton::clicked,this,[this]{ showPage(true); });
    connect(options,&QPushButton::clicked,this,&Window::settings);
    connect(profile,&QPushButton::clicked,this,&Window::accountMenu);
    connect(source,&QPushButton::clicked,this,&Window::sourceMenu);
    connect(refresh,&QPushButton::clicked,this,[this] {
        if (catalog)
            fetch();
        else {
            lib.scan();
            rebuild();
        }
    });
    connect(search,&QLineEdit::textEdited,this,&Window::rebuild);
    connect(list,&QListWidget::currentRowChanged,this,&Window::selection);
    connect(list,&QListWidget::itemActivated,this,&Window::perform);
    connect(action,&QPushButton::clicked,this,&Window::perform);
    connect(stop,&QPushButton::clicked,&installer,&Installer::cancel);
    connect(folder,&QPushButton::clicked,this,[this] { open(current().gameDir()); });
    connect(edit,&QPushButton::clicked,this,&Window::renameInstance);
    connect(repair,&QPushButton::clicked,this,[this] { download(true); });
    auto *focusSearch = new QShortcut(QKeySequence::Find,main);
    focusSearch->setContext(Qt::WidgetWithChildrenShortcut);
    connect(focusSearch,&QShortcut::activated,search,[this]{ search->setFocus(); search->selectAll(); });
    showPage(lib.instances.isEmpty());
}

void Window::showPage(bool browse)
{
    if (state == State::Fetching && !browse)
        installer.cancel();
    catalog = browse;
    picked.clear();
    library->setChecked(!catalog);
    install->setChecked(catalog);
    heading->setVisible(!catalog);
    types->setVisible(catalog);
    source->setVisible(catalog);
    source->setText(lib.mirror ? " BMCLAPI" : " 官方源");
    source->setToolTip(lib.mirror ? "优先 BMCLAPI，失败后回退官方" : "仅从官方源下载");
    search->setPlaceholderText(catalog ? "搜索版本" : "搜索实例");
    search->setAccessibleName(search->placeholderText());
    search->clear();
    if (catalog && versions.isEmpty())
        fetch();
    else
        rebuild();
}

void Window::fetch()
{
    // 进入安装页才下载版本清单。启动已安装实例时仍需联网验证账号及许可。
    state = State::Fetching;
    rebuild();
    installer.fetchVersions(lib.mirror);
}

void Window::rebuild()
{
    if (!catalog && lib.instances.size() == 1)
        search->clear();
    const auto query = search->text().trimmed();
    const auto kind = release->isChecked() ? "release" : "snapshot";
    int chosen = 0;
    int exact = -1;
    {
        // 更换模型数据时先屏蔽中间选择变化，只为最终选中项刷新一次主操作。
        const QSignalBlocker guard(list);
        list->clear();
        if (catalog) {
            bool first = true;
            for (int i = 0; i < versions.size(); ++i) {
                const auto item = versions.at(i).toObject();
                if (item.value("type").toString() != kind)
                    continue;
                const auto id = item.value("id").toString();
                // 原版 1.19 发布后才统一使用本启动器支持的现代 LWJGL 类路径结构。
                const auto day = QDate::fromString(item.value("releaseTime").toString().left(10),Qt::ISODate);
                if (day < QDate(2022,6,7))
                    continue;
                const bool latest = first;
                first = false;
                if (!id.contains(query,Qt::CaseInsensitive))
                    continue;
                // 例如 1.21.1 同时是 1.21.11 的前缀，完整版本号必须优先。
                if (id.compare(query,Qt::CaseInsensitive) == 0)
                    exact = list->count();
                if (picked == id)
                    chosen = list->count();
                auto *row = new QListWidgetItem(id,list);
                row->setData(Qt::UserRole,i);
                row->setData(Row::Version,id);
                row->setData(Row::Kind,kind);
                row->setData(Row::Detail,day.toString("yyyy.MM.dd"));
                if (latest)
                    row->setData(Row::Tag,"最新");
            }
        } else {
            for (int i = 0; i < lib.instances.size(); ++i) {
                const auto &inst = lib.instances.at(i);
                if (!inst.name.contains(query,Qt::CaseInsensitive) && !inst.version.contains(query,Qt::CaseInsensitive))
                    continue;
                if (QFileInfo(inst.path).fileName() == lib.lastInstance)
                    chosen = list->count();
                auto *row = new QListWidgetItem(inst.name,list);
                row->setData(Qt::UserRole,i);
                row->setData(Row::Version,inst.version);
                row->setData(Row::Detail,inst.name.contains(inst.version) ? QString("原版") : inst.version);
            }
        }
        if (list->count())
            list->setCurrentRow(exact < 0 ? chosen : exact);
    }
    // 单实例首屏将空间留给游戏插画和快捷目录，多实例才展示筛选工具。
    const bool single = !catalog && lib.instances.size() == 1;
    shortcuts->setVisible(single);
    hero->setMaximumHeight(single ? QWIDGETSIZE_MAX : 282);
    heading->setVisible(!catalog && !single);
    search->setVisible(!single);
    refresh->setVisible(!single);
    list->setVisible(list->count() > 0 && !single);
    empty->setVisible(!list->count());
    empty->setText(state == State::Fetching ? "正在获取版本列表…" :
                   query.isEmpty() ? (catalog ? "暂时没有可用版本" : "尚未安装游戏") : "没有匹配的结果");
    selection();
}

Instance Window::current() const
{
    if (catalog || !list->currentItem())
        return {};
    return lib.instances.value(list->currentItem()->data(Qt::UserRole).toInt());
}

void Window::selection()
{
    const bool idle = state == State::Idle;
    const bool locked = !idle && state != State::Fetching;
    auto *row = list->currentItem();
    const bool fresh = !catalog && lib.instances.isEmpty();

    // 下载和启动期间固定实例，进度取代主动作。加载列表时仍可切源或返回。
    for (auto *b : {library,install,options,profile,source})
        b->setEnabled(!locked);
    refresh->setEnabled(idle);
    list->setEnabled(!locked);
    types->setEnabled(!locked);
    search->setEnabled(!locked);
    for (auto *b : {folder,edit,repair}) {
        b->setVisible(!catalog && row && idle);
        b->setEnabled(idle);
    }
    bar->setVisible(state == State::Installing);
    action->setVisible(state != State::Installing);
    action->setEnabled(idle && (row || fresh));
    QString heroTitle = "Minecraft";
    QString detail = "Java 版";
    QString command = catalog || fresh ? "安装游戏" : "启动游戏";
    if (row && catalog) {
        picked = row->data(Row::Version).toString();
        heroTitle += " " + picked;
        detail += release->isChecked() ? "   /   正式版" : "   /   快照版";
    } else if (row) {
        // 本地账号可以管理实例，启动按钮明确告知下一步需要登录。
        if (lib.accounts.first().offline())
            command = "登录微软并启动";
        const auto inst = current();
        heroTitle = inst.name;
        detail = inst.name.contains(inst.version) ? "Java 版" : "Minecraft   /   " + inst.version;
        const auto key = QFileInfo(inst.path).fileName();
        if (lib.lastInstance != key && search->text().isEmpty()) {
            lib.lastInstance = key;
            save();
        }
    }
    if (state == State::Verifying)
        command = "正在验证游戏许可…";
    if (state == State::Starting)
        command = "正在启动…";
    if (state == State::Playing)
        command = "游戏运行中";
    title->setText(title->fontMetrics().elidedText(heroTitle,Qt::ElideRight,qBound(360, width() / 2, 660)));
    title->setToolTip(heroTitle == title->text() ? QString{} : heroTitle);
    subtitle->setText(detail);
    action->setIcon(icon(catalog || fresh ? "download" : "play","#093e32"));
    action->setText(" " + command);
    action->setAccessibleName(command);
}

void Window::perform()
{
    if (state != State::Idle)
        return;
    if (!catalog && lib.instances.isEmpty())
        return showPage(true);
    if (!list->currentItem())
        return;
    if (catalog)
        download(false);
    else
        play();
}

void Window::download(bool repairing)
{
    const auto inst = current();
    target = repairing ? inst.path : QString{};
    const auto entry = repairing ? QJsonObject{{"id",inst.version}}
                                 : versions.at(list->currentItem()->data(Qt::UserRole).toInt()).toObject();
    state = State::Installing;
    phase->setText("准备下载…");
    progress->setRange(0,0);
    selection();
    installer.install(entry,lib.root,lib.mirror);
}

void Window::play()
{
    // 按钮、双击及回车均从这里进入。验证期间锁定账号与实例，防止重复请求。
    state = State::Verifying;
    selection();
    const auto &account = lib.accounts.first();
    if (account.offline() || session.uuid != account.uuid || session.clientId != Microsoft::clientId())
        return showLogin(true);

    // 只复用认证令牌，每次启动均重新核对当前所有权，订阅失效或断网时禁止运行。
    license.verifyLicense(session.accessToken);
}

void Window::launchVerified()
{
    // 仅接受正在等待的这次验证。账号配置本身不能作为已经通过验证的凭据。
    if (state != State::Verifying)
        return;
    const auto &account = lib.accounts.first();
    if (account.offline() || session.uuid != account.uuid || session.clientId != Microsoft::clientId()) {
        reset();
        return warn("当前玩家与已验证账号不一致，请重新登录。");
    }
    const auto inst = current();
    auto metadata = inst.metadata();
    if (metadata.isEmpty()) {
        reset();
        warn("未找到此实例的版本配置，请点击扳手图标修复。");
        return;
    }
    lib.lastInstance = QFileInfo(inst.path).fileName();
    save();
    state = State::Starting;
    selection();
    game.start(metadata,lib.root,inst.gameDir(),lib.java,session);
}

void Window::reset()
{
    state = State::Idle;
    rebuild();
}

void Window::sourceMenu()
{
    // 单一下载策略，写入后立即刷新清单，修复现有实例时同样生效。
    QMenu menu(this);
    auto *autoSource = menu.addAction("BMCLAPI 优先，失败回退官方");
    auto *official = menu.addAction("仅使用官方源");
    (lib.mirror ? autoSource : official)->setIcon(icon("check","#117b5a"));
    const auto chosen = menu.exec(source->mapToGlobal(QPoint(0,source->height()+4)));
    if (!chosen || (chosen == autoSource) == lib.mirror)
        return;
    lib.mirror = chosen == autoSource;
    save();
    versions = {};
    showPage(true);
}

void Window::accountMenu()
{
    QMenu menu(this);
    for (int i = 0; i < lib.accounts.size(); ++i) {
        const auto &a = lib.accounts.at(i);
        const auto text = a.name + (a.offline() ? "    本地" : "    微软");
        auto *item = menu.addAction(i == 0 ? icon("check","#117b5a") : portrait(a.uuid),text);
        connect(item,&QAction::triggered,this,[this,i] {
            if (!i)
                return;
            lib.accounts.move(i,0);
            const auto &a = lib.accounts.first();
            session = {};
            profile->setText(" " + a.name);
            profile->setIcon(portrait(a.uuid));
            selection();
            save();
        });
    }
    menu.addSeparator();
    auto *add = menu.addAction(icon("add"),"添加账号");
    if (menu.exec(profile->mapToGlobal(QPoint(0,profile->height()+4))) == add)
        showLogin();
}

void Window::renameInstance()
{
    // 用名称直接修改实例配置，目录和存档位置保持不变。
    const auto inst = current();
    QInputDialog dialog(this);
    dialog.setWindowTitle("重命名实例");
    dialog.setLabelText("实例名称");
    dialog.setTextValue(inst.name);
    dialog.setOkButtonText("确定");
    dialog.setCancelButtonText("取消");
    dialog.resize(368,138);
    if (dialog.exec() != QDialog::Accepted || dialog.textValue().trimmed() == inst.name)
        return;
    if (dialog.textValue().trimmed().isEmpty() || dialog.textValue().size() > 64)
        return warn("实例名称需要 1 至 64 个字符。");
    if (!inst.rename(dialog.textValue()))
        return warn("无法更新实例配置。");
    lib.lastInstance = QFileInfo(inst.path).fileName();
    lib.scan();
    showPage(false);
}

void Window::settings()
{
    QDialog dialog(this);
    dialog.setWindowTitle("启动器设置");
    dialog.setMinimumWidth(478);
    auto *body = new QVBoxLayout(&dialog);
    body->setSpacing(12);
    body->setContentsMargins(24,22,24,22);
    auto *caption = new QHBoxLayout;
    caption->addWidget(label("Java 运行环境",18,true));
    caption->addStretch();
    auto *close = button({},"close","关闭设置","tool");
    caption->addWidget(close);
    body->addLayout(caption);
    connect(close,&QPushButton::clicked,&dialog,&QDialog::accept);

    // 选择 Java 可执行文件后即时生效。清除路径即可恢复按游戏版本自动探测。
    auto *java = new QLineEdit;
    java->setReadOnly(true);
    java->setFixedHeight(42);
    java->setPlaceholderText("自动查找匹配版本的 Java");
    java->setText(QDir::toNativeSeparators(lib.java));
    auto *automatic = java->addAction(icon("close"),QLineEdit::TrailingPosition);
    automatic->setToolTip("恢复自动探测");
    automatic->setVisible(!lib.java.isEmpty());
    auto *choose = button({},"folder","选择 Java 可执行文件","outline");
    auto *runtime = new QHBoxLayout;
    runtime->addWidget(java);
    runtime->addWidget(choose);
    body->addLayout(runtime);
    connect(choose,&QPushButton::clicked,&dialog,[&] {
        auto file = QFileDialog::getOpenFileName(&dialog,"选择 Java 可执行文件",lib.java);
        if (file.isEmpty())
            return;
        if (!QFileInfo(file).isExecutable())
            return warn("请选择可执行的 java 文件。");
        lib.java = file;
        java->setText(QDir::toNativeSeparators(file));
        automatic->setVisible(true);
        save();
    });
    connect(automatic,&QAction::triggered,&dialog,[&] {
        lib.java.clear();
        java->clear();
        automatic->setVisible(false);
        save();
    });

    body->addSpacing(14);
    body->addWidget(label("游戏数据",16,true));
    auto *root = new QHBoxLayout;
    auto *path = label(QDir::toNativeSeparators(lib.root),13);
    path->setObjectName("muted");
    path->setTextInteractionFlags(Qt::TextSelectableByMouse);
    path->setWordWrap(true);
    root->addWidget(path,1);
    auto *explore = button({},"folder","打开数据目录","outline");
    root->addWidget(explore);
    connect(explore,&QPushButton::clicked,&dialog,[this] { open(lib.root); });
    body->addLayout(root);
    body->addSpacing(18);
    auto *credits = label("KoLauncher " + qApp->applicationVersion() + "   ·   基于 MultiMC 核心模块",13);
    credits->setObjectName("muted");
    body->addWidget(credits);
    dialog.exec();
}

void Window::open(const QString &path)
{
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(path)))
        warn("无法打开目录 " + QDir::toNativeSeparators(path));
}

void Window::save()
{
    if (!lib.save())
        warn("配置写入失败，请检查数据目录权限。");
}

void Window::warn(const QString &message)
{
    // 文件名或远端错误都只作纯文本显示，防止被解析成 HTML。
    QMessageBox box(QMessageBox::Warning,"KoLauncher",{},QMessageBox::Ok,this);
    box.setTextFormat(Qt::PlainText);
    box.setText(message);
    box.exec();
}

void Window::closeEvent(QCloseEvent *event)
{
    if (state == State::Playing || state == State::Starting) {
        event->ignore();
        showMinimized();
        return;
    }
    if (state == State::Installing || state == State::Fetching)
        installer.cancel();
    if (state == State::Verifying)
        license.cancel();
    event->accept();
}
