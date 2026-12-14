#include "Window.h"
#include "WindowFrame.h"
#include "Design.h"
#include "SignIn.h"
#include "CursePage.h"

#include <QApplication>
#include <QCloseEvent>
#include <QDate>
#include <QDesktopServices>
#include <QDragEnterEvent>
#include <QDropEvent>
#include <QFileDialog>
#include <QFileInfo>
#include <QGridLayout>
#include <QInputDialog>
#include <QLineEdit>
#include <QListWidget>
#include <QMenu>
#include <QMimeData>
#include <QPainter>
#include <QProgressBar>
#include <QShortcut>
#include <QStackedLayout>
#include <QTimer>
#include <utility>

using namespace Design;

namespace {
// 底栏文字按布局实际分配的宽度绘制，文件总数变长或取消按钮隐藏时也能即时适配。
class TransferLabel final : public QLabel {
public:
    TransferLabel()
    {
        setTextFormat(Qt::PlainText);
        auto face = font();
        face.setPixelSize(13);
        face.setWeight(QFont::DemiBold);
        setFont(face);
        setSizePolicy(QSizePolicy::Ignored,QSizePolicy::Preferred);
    }
protected:
    void paintEvent(QPaintEvent *) override
    {
        // 同时保留任务名的开头和文件名的末尾，完整纯文本仍供辅助功能读取。
        QPainter painter(this);
        painter.setPen(palette().windowText().color());
        painter.drawText(contentsRect(),Qt::AlignLeft | Qt::AlignVCenter | Qt::TextSingleLine,
                         fontMetrics().elidedText(text(),Qt::ElideMiddle,contentsRect().width()));
    }
};
}

Window::Window(Library &libraryData) : lib(libraryData)
{
    setWindowTitle("KoLauncher");
    setObjectName("base");
    setMinimumSize(790,560);
    // 拖入单个 CurseForge ZIP 时先预览，只有用户确认才会写入新实例。
    setAcceptDrops(true);
    stack = new QStackedLayout(this);
    stack->setContentsMargins(0,0,0,0);
    createMast();

    // 刷新、切源和离开页面只影响版本目录请求，不会取消另一个线程中的实例安装。
    connect(&catalogReader,&Installer::versionsReady,this,[this](const QJsonArray &entries) {
        versions = entries;
        state = State::Idle;
        rebuild();
    });
    connect(&catalogReader,&Installer::cancelled,this,&Window::reset);
    connect(&catalogReader,&Installer::failed,this,[this](const QString &error) {
        reset();
        if (versions.isEmpty())
            empty->setText(error);
        else
            warn(error);
    });

    // 下载结果只写入开始时记录的路径。此时用户可能已经启动另一实例。
    connect(&installer,&Installer::progress,this,&Window::updateTransfer);
    connect(&installer,&Installer::installed,this,[this](const QJsonObject &version) {
        const bool published = lib.publish(version,target);
        finishTransfer(published);
        if (!published)
            warn("无法写入实例配置，请检查数据目录权限。");
    });
    connect(&installer,&Installer::cancelled,this,[this] { finishTransfer(false); });
    connect(&installer,&Installer::failed,this,[this](const QString &error) {
        finishTransfer(false);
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

    // 初始焦点留在窗口，避免首个标题按钮带焦点框或被空格键意外触发。
    setFocusPolicy(Qt::StrongFocus);
    setFocus(Qt::OtherFocusReason);
}

void Window::createMast()
{
    // 同一组窗口按钮覆盖登录页及所有内容页。状态由实际窗口回传，兼容系统快捷键。
    auto *frame = new WindowFrame(this);
    mast = new QWidget(this);
    mast->setObjectName("mast");
    mast->setGeometry(0,0,width(),64);
    auto *top = new QHBoxLayout(mast);
    top->setContentsMargins(25,0,12,0);
    top->setSpacing(0);
    top->addWidget(brand(),0,Qt::AlignVCenter);
    top->addStretch();

    // 导航和账号操作在用户添加身份之后才创建。两块可伸缩的留白都可直接拖动。
    navigation = new QWidget;
    top->addWidget(navigation,1);
    auto *rail = new QHBoxLayout(navigation);
    rail->setContentsMargins(0,0,0,0);
    rail->setSpacing(5);
    navigation->hide();

    auto control = [top](const QString &glyph,const QString &hint) {
        auto *key = button({},glyph,hint,glyph == "exit" ? "exit" : "caption");
        key->setFixedSize(38,34);
        key->setIconSize(QSize(17,17));
        key->setCursor(Qt::ArrowCursor);
        top->addWidget(key);
        return key;
    };
    auto *minimize = control("minimize","最小化");
    auto *maximize = control("maximize","最大化");
    auto *quit = control("exit","关闭");
    connect(minimize,&QPushButton::clicked,this,&QWidget::showMinimized);
    connect(maximize,&QPushButton::clicked,frame,&WindowFrame::toggleMaximized);
    connect(quit,&QPushButton::clicked,this,&QWidget::close);
    connect(frame,&WindowFrame::maximizedChanged,this,[maximize](bool large) {
        maximize->setIcon(icon(large ? "restore" : "maximize","#edf4f5"));
        maximize->setToolTip(large ? "还原" : "最大化");
        maximize->setAccessibleName(maximize->toolTip());
    });
    // 页面切换后把共用顶栏提到最上层，不让页面遮住鼠标命中区。
    connect(stack,&QStackedLayout::currentChanged,this,[this] {
        navigation->setVisible(main && stack->currentWidget()==main);
        mast->raise();
    });
}

void Window::showLogin(bool launching)
{
    auto *screen = new SignIn(lib.accounts, launching);
    stack->addWidget(screen);
    stack->setCurrentWidget(screen);
    // 退出表单时释放控件及短期设备码，页面不会在后台继续轮询。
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
        updateProfile();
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

    // 导航浮在插画上。账号、应用设置与独立的窗口控制之间以一条短线划开。
    auto *rail = static_cast<QHBoxLayout *>(navigation->layout());
    // 宽屏时给右侧账号区预留视觉平衡，窄屏时先收缩空隙，避免压住操作按钮。
    rail->addStretch(2);
    library = button(" 实例库","grid","我的实例","nav");
    install = button(" 版本下载","download","浏览游戏版本","nav");
    resources = button(" CurseForge","package","搜索资源或导入整合包","nav");
    for (auto *nav : {library,install,resources}) {
        nav->setCheckable(true);
        nav->setAutoExclusive(true);
        nav->setFixedHeight(48);
        nav->setIconSize(QSize(18,18));
        rail->addWidget(nav);
    }
    rail->addSpacing(10);
    rail->addStretch(1);
    profile = button(" " + lib.accounts.first().name,{},"切换或添加账号","profile");
    profile->setIconSize(QSize(29,29));
    options = button({},"gear","启动器设置","tool");
    rail->addWidget(profile);
    rail->addWidget(options);
    auto *divider = new QFrame;
    divider->setObjectName("rule");
    divider->setFixedSize(1,19);
    rail->addSpacing(5);
    rail->addWidget(divider);
    rail->addSpacing(8);
    updateProfile();
    navigation->show();
    mast->raise();

    // 插画是当前选择的操作区，版本切换仅更新文字和操作状态。
    // 资源页与原版列表共享顶部导航，切换时保留实例选择和搜索条件。
    pages = new QStackedLayout;
    body->addLayout(pages,1);
    auto *vanilla = new QWidget;
    pages->addWidget(vanilla);
    auto *content = new QVBoxLayout(vanilla);
    content->setContentsMargins(0,0,0,0);
    content->setSpacing(0);
    hero = new Panorama(false);
    hero->setMinimumHeight(247);
    hero->setProperty("dragArea",true);
    content->addWidget(hero,10);
    auto *scene = new QVBoxLayout(hero);
    scene->setContentsMargins(44,77,36,28);
    scene->setSpacing(0);
    scene->addStretch();
    subtitle = label({},14,true);
    subtitle->setSizePolicy(QSizePolicy::Ignored,QSizePolicy::Preferred);
    subtitle->setObjectName("soft");
    scene->addWidget(subtitle);
    scene->addSpacing(4);
    title = label({},38,true);
    auto titleFont = title->font();
    titleFont.setLetterSpacing(QFont::AbsoluteSpacing,-1.0);
    title->setFont(titleFont);
    title->setObjectName("white");
    title->setSizePolicy(QSizePolicy::Ignored,QSizePolicy::Preferred);
    scene->addWidget(title);
    scene->addSpacing(20);

    auto *controls = new QHBoxLayout;
    controls->setSpacing(9);
    action = button("启动游戏","play",{},"glow");
    action->setFixedHeight(49);
    action->setIconSize(QSize(21,21));
    action->setMinimumWidth(158);
    controls->addWidget(action);
    folder = button({},"folder","打开游戏目录","glass");
    edit = button({},"edit","重命名实例","glass");
    repair = button({},"repair","校验并修复缺失或损坏的文件","glass");
    for (auto *tool : {folder,edit,repair}) {
        tool->setFixedSize(47,47);
        controls->addWidget(tool);
    }
    controls->addStretch();
    scene->addLayout(controls);

    scene->addStretch();

    // 底栏与内容页平级，切换实例库、版本下载、CurseForge 时都能查看或取消同一任务。
    bar = new QWidget;
    bar->setObjectName("transfer");
    // 区分任务栏与可滚动的列表内容，保留当前主题的进度色。
    bar->setStyleSheet("QWidget#transfer { background:#172c38; border-top:1px solid #2c4552; }");
    bar->setFixedHeight(56);
    auto *loader = new QHBoxLayout(bar);
    loader->setContentsMargins(30,8,30,8);
    loader->setSpacing(14);
    transferIcon = label({});
    transferIcon->setFixedSize(22,22);
    loader->addWidget(transferIcon);
    phase = new TransferLabel;
    // 只省略过长的文件名，进度数字和取消按钮始终保留完整空间。
    loader->addWidget(phase,5);
    progress = new QProgressBar;
    progress->setFixedHeight(6);
    progress->setMinimumWidth(112);
    progress->setTextVisible(false);
    loader->addWidget(progress,3);
    count = label({},13);
    count->setObjectName("muted");
    loader->addWidget(count);
    stop = button({},"close","取消当前下载","tool");
    loader->addWidget(stop);
    body->addWidget(bar);
    bar->hide();
    // 用户已切到其他页面时就地提示完成，不把页面拉回实例库。
    dismissNotice = new QTimer(this);
    dismissNotice->setSingleShot(true);
    connect(dismissNotice,&QTimer::timeout,bar,&QWidget::hide);

    // 正式版和快照版采用互斥筛选，搜索输入即时过滤，不需要额外确认。
    // 把列表、工具栏和快捷目录放在同一条对齐线上。插画单独占满窗口宽度。
    auto *lower = new QWidget;
    auto *tray = new QVBoxLayout(lower);
    tray->setContentsMargins(32,6,32,20);
    tray->setSpacing(10);
    content->addWidget(lower,10);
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
            followTransfer = false;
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
    search->addAction(icon("search","#aac2cc"),QLineEdit::LeadingPosition);
    search->setClearButtonEnabled(true);
    filters->addWidget(search);
    source = button(" BMCLAPI","server","下载源","outline");
    filters->addWidget(source);
    refresh = button({},"refresh","刷新列表","outline");
    filters->addWidget(refresh);
    tray->addLayout(filters);

    list = new QListWidget;
    list->setItemDelegate(new Row(list));
    list->setUniformItemSizes(true);
    list->setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
    list->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    list->setMouseTracking(true);
    list->setMinimumHeight(110);
    list->setCursor(Qt::PointingHandCursor);
    tray->addWidget(list,1);
    empty = label({},15);
    empty->setWordWrap(true);
    empty->setAlignment(Qt::AlignCenter);
    empty->setObjectName("muted");
    tray->addWidget(empty,1);

    // 只有一个实例时不再重复它的名称和列表。下方直接进入该实例最常用的目录。
    shortcuts = new QWidget;
    auto *links = new QHBoxLayout(shortcuts);
    links->setSpacing(6);
    links->setContentsMargins(0,0,0,0);
    auto shortcut = [&](const QString &caption, const QString &glyph, const QString &dir) {
        // 像素物件与实际目录一一对应，悬停才显示底色，整行不再切成四张白卡片。
        if (links->count()) {
            auto *rule = new QFrame;
            rule->setObjectName("rule");
            rule->setFixedSize(1,29);
            links->addWidget(rule);
        }
        auto *link = button("   " + caption, glyph, "打开" + caption + "目录", "shortcut");
        link->setIconSize(QSize(37,37));
        link->setFixedHeight(66);
        links->addWidget(link,1);
        connect(link,&QPushButton::clicked,this,[this,dir] {
            const auto path = current().gameDir() + "/" + dir;
            if (QDir().mkpath(path))
                open(path);
            else
                warn("无法访问此实例目录。");
        });
    };
    shortcut("存档","world","saves");
    shortcut("资源包","chest","resourcepacks");
    shortcut("截图","camera","screenshots");
    shortcut("日志","book","logs");
    tray->addWidget(shortcuts);

    // 鼠标双击与键盘回车统一走当前主操作。快捷键在表单遮盖主窗口时停用。
    connect(library,&QPushButton::clicked,this,[this]{ showPage(false); });
    connect(install,&QPushButton::clicked,this,[this]{ showPage(true); });
    connect(resources,&QPushButton::clicked,this,&Window::showCurseForge);
    connect(options,&QPushButton::clicked,this,&Window::settings);
    connect(profile,&QPushButton::clicked,this,&Window::accountMenu);
    connect(source,&QPushButton::clicked,this,&Window::sourceMenu);
    connect(refresh,&QPushButton::clicked,this,[this] {
        followTransfer = false;
        if (catalog)
            fetch();
        else {
            lib.scan();
            rebuild();
        }
    });
    connect(search,&QLineEdit::textEdited,this,[this] {
        followTransfer = false;
        rebuild();
    });
    connect(list,&QListWidget::currentRowChanged,this,[this] {
        followTransfer = false;
        selection();
    });
    connect(list,&QListWidget::itemActivated,this,&Window::perform);
    connect(action,&QPushButton::clicked,this,&Window::perform);
    connect(stop,&QPushButton::clicked,this,&Window::cancelTransfer);
    connect(folder,&QPushButton::clicked,this,[this] { open(current().gameDir()); });
    connect(edit,&QPushButton::clicked,this,&Window::renameInstance);
    connect(repair,&QPushButton::clicked,this,[this] { download(true); });
    auto *focusSearch = new QShortcut(QKeySequence::Find,main);
    focusSearch->setContext(Qt::WidgetWithChildrenShortcut);
    connect(focusSearch,&QShortcut::activated,search,[this]{
        // Ctrl+F 始终定位到当前页面的可见搜索框。
        if (curse && pages->currentWidget()==curse)
            return curse->focusSearch();
        search->setFocus();
        search->selectAll();
    });
    showPage(lib.instances.isEmpty());
}

void Window::showPage(bool browse)
{
    followTransfer = false;
    if (curse && pages->currentWidget()==curse) {
        curse->leave();
        pages->setCurrentIndex(0);
    }
    if (state == State::Fetching && !browse)
        catalogReader.cancel();
    catalog = browse;
    hero->setScene(catalog ? Panorama::Scene::Sky : Panorama::Scene::Valley);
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

void Window::showCurseForge()
{
    // 离开原版目录时仅中止列表请求。安装和修复继续在原来的目标路径上执行。
    if (state==State::Fetching)
        catalogReader.cancel();
    if (state!=State::Idle || (curse && pages->currentWidget()==curse))
        return;
    followTransfer = false;
    if (!curse) {
        curse = new CursePage(lib);
        pages->addWidget(curse);
        // 资源查询独立运行，只有实际安装和导入占用写入名额。
        connect(curse,&CursePage::started,this,[this](const QString &name,const QString &path) {
            beginTransfer(Transfer::Curse,name,path);
        });
        connect(curse,&CursePage::progress,this,&Window::updateTransfer);
        connect(curse,&CursePage::committing,stop,&QWidget::hide);
        connect(curse,&CursePage::finished,this,&Window::finishTransfer);
    }
    curse->setInstallEnabled(transfer==Transfer::None);
    resources->setChecked(true);
    resources->setFocus(Qt::OtherFocusReason);
    pages->setCurrentWidget(curse);
    const auto selected=current();
    curse->enter(selected.path.isEmpty() ? lib.root+"/instances/"+lib.lastInstance : selected.path);
}

bool Window::canImport() const
{
    // 登录页、安装、启动验证和游戏运行期间均不受理拖入操作。
    return main && stack->currentWidget()==main && (state==State::Idle || state==State::Fetching)
        && transfer==Transfer::None;
}

void Window::dragEnterEvent(QDragEnterEvent *event)
{
    const auto urls=event->mimeData()->urls();
    if (canImport() && urls.size()==1 && urls.first().isLocalFile()
        && urls.first().toLocalFile().endsWith(".zip",Qt::CaseInsensitive))
        event->acceptProposedAction();
}

void Window::dropEvent(QDropEvent *event)
{
    // 拖入和文件选择走同一套 ZIP 校验及确认流程，不接受网络 URL。
    const auto urls=event->mimeData()->urls();
    if (!canImport() || urls.size()!=1 || !urls.first().isLocalFile())
        return;
    const auto path=urls.first().toLocalFile();
    if (!path.endsWith(".zip",Qt::CaseInsensitive) || !QFileInfo(path).isFile())
        return;
    showCurseForge();
    curse->importZip(path);
    event->acceptProposedAction();
}

void Window::fetch()
{
    // 进入安装页才下载版本清单。启动已安装实例时仍需联网验证账号及许可。
    state = State::Fetching;
    rebuild();
    catalogReader.fetchVersions(lib.mirror);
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
                // 后台添加整合包会改变排序，列表按实例路径定位，不保存易失效的行号。
                row->setData(Qt::UserRole,inst.path);
                row->setData(Row::Version,inst.version);
                const QString loader = CurseForge::loaderName(inst.loader);
                row->setData(Row::Detail,inst.name.contains(inst.version) ? loader : inst.version+"  ·  "+loader);
            }
        }
        if (list->count())
            list->setCurrentRow(exact < 0 ? chosen : exact);
    }
    // 单实例首屏将空间留给游戏插画和快捷目录，多实例才展示筛选工具。
    const bool single = !catalog && lib.instances.size() == 1;
    const bool fresh = !catalog && lib.instances.isEmpty();
    // 单实例模式只给底部目录留出一行高度，无实例时用完整画面引导选择版本。
    auto *tray = shortcuts->parentWidget();
    tray->setVisible(!fresh);
    tray->setMaximumHeight(single ? 100 : QWIDGETSIZE_MAX);
    // 多实例和版本列表平分可用高度，最大化时按窗口比例展开插画。
    shortcuts->setVisible(single);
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
    const auto path = list->currentItem()->data(Qt::UserRole).toString();
    for (const auto &instance : std::as_const(lib.instances))
        if (instance.path == path)
            return instance;
    return {};
}

void Window::selection()
{
    const bool idle = state == State::Idle;
    const bool locked = !idle && state != State::Fetching;
    auto *row = list->currentItem();
    const bool fresh = !catalog && lib.instances.isEmpty();

    // 启动验证沿用原有保护。安装期间只限制第二个写入任务和启动正在修改的实例。
    for (auto *b : {library,install,resources,options,profile,source})
        b->setEnabled(!locked);
    refresh->setEnabled(idle);
    list->setEnabled(!locked);
    types->setEnabled(!locked);
    search->setEnabled(!locked);
    for (auto *b : {folder,edit,repair})
        b->setVisible(!catalog && row && idle);
    const auto instance = current();
    const bool writing = transfer!=Transfer::None;
    repair->setEnabled(!writing && idle);
    repair->setToolTip(writing ? "当前任务完成后可修复" : "校验并修复缺失或损坏的文件");
    // 空实例库的主按钮只负责打开版本列表，等待后台任务时也可正常使用。
    const bool conflict = catalog ? writing : (!fresh && row && !canLaunch(instance));
    action->setEnabled(idle && (row || fresh) && !conflict);
    action->setToolTip(!conflict ? QString{} : catalog ? "当前任务完成后可安装其他版本" : "此实例正在更新，完成后可启动");
    QString heroTitle = "Minecraft";
    QString detail = "Java 版";
    QString command = catalog || fresh ? "安装游戏" : "启动游戏";
    if (fresh) {
        heroTitle = "创建第一个实例";
        detail = "Minecraft Java 版";
        command = "选择版本";
    }
    if (row && catalog) {
        picked = row->data(Row::Version).toString();
        detail = "Minecraft Java 版";
        heroTitle = picked;
    } else if (row) {
        // 本地账号可以管理实例，启动按钮明确告知下一步需要登录。
        if (lib.accounts.first().offline())
            command = "登录微软并启动";
        const auto &inst = instance;
        heroTitle = inst.name;
        detail = inst.name.contains(inst.version) ? "Java 版" : "Minecraft   /   " + inst.version;
        if (!inst.loader.isEmpty())
            detail += "   /   " + CurseForge::loaderName(inst.loader) + " " + inst.loaderVersion;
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
    fullTitle = heroTitle;
    fullDetail = detail;
    fitTitle();
    action->setIcon(icon(catalog || fresh ? "download" : "play","#282117"));
    action->setText(" " + command);
    action->setAccessibleName(command);
}

void Window::perform()
{
    // 双击和回车也要遵守与按钮相同的写入冲突检查。
    if (state != State::Idle || !action->isEnabled())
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
    // 点击前再检查一次，防止快速双击覆盖上一个任务的目标。
    if (state!=State::Idle || transfer!=Transfer::None || !list->currentItem())
        return;
    const auto inst = current();
    if (repairing && inst.path.isEmpty())
        return;
    const auto entry = repairing ? QJsonObject{{"id",inst.version}}
                                 : versions.at(list->currentItem()->data(Qt::UserRole).toInt()).toObject();
    const auto name = repairing ? "修复 " + inst.name : "Minecraft " + entry.value("id").toString();
    beginTransfer(Transfer::Vanilla,name,repairing ? inst.path : QString{});
    installer.install(entry,lib.root,lib.mirror);
}

void Window::beginTransfer(Transfer kind, const QString &name, const QString &path)
{
    // 只记任务自己的目标。此后用户改变当前行、筛选项或下载源都不会重定向本次写入。
    transfer = kind;
    target = path;
    transferName = name;
    followTransfer = kind == Transfer::Vanilla;
    if (curse)
        curse->setInstallEnabled(false);
    dismissNotice->stop();
    transferIcon->setPixmap(icon("download","#83d9c6").pixmap(22,22));
    progress->show();
    stop->show();
    bar->show();
    updateTransfer("准备下载…",0,0);
    selection();
}

void Window::updateTransfer(const QString &step, int done, int total)
{
    if (transfer == Transfer::None)
        return;
    // 当前阶段没有总数时使用不定进度，准备好文件清单后再显示完成数。
    progress->setRange(0,qMax(0,total));
    progress->setValue(done);
    count->setVisible(total>0);
    count->setText(total>0 ? QString("%1 / %2").arg(done).arg(total) : QString{});
    const auto text = transferName + "   ·   " + step;
    if (text!=phase->text()) {
        phase->setText(text);
        phase->setToolTip(Qt::convertFromPlainText(text));
    }
}

void Window::finishTransfer(bool published)
{
    // 清除任务状态，不重置正在进行的账号验证、游戏进程或目录刷新。
    const bool follow = published && followTransfer && state==State::Idle && stack->currentWidget()==main;
    transfer = Transfer::None;
    target.clear();
    followTransfer = false;
    if (curse) {
        curse->setInstallEnabled(true);
        if (published)
            curse->refreshTargets();
    }
    if (!published || follow) {
        bar->hide();
        if (follow)
            showPage(false);
        else
            selection();
        return;
    }

    // 后台完成时保留玩家已经切换到的实例和搜索条件，避免抢走当前页面或登录流程。
    const bool browsingResources = curse && pages->currentWidget()==curse;
    const auto selected = browsingResources ? Instance{} : current();
    const auto selectedId = QFileInfo(selected.path).fileName();
    const bool restore = !selectedId.isEmpty() && selectedId!=lib.lastInstance;
    if (restore)
        lib.lastInstance = selectedId;
    if (!catalog)
        rebuild();
    else
        selection();
    if (restore)
        save();

    // 已完成任务只显示短暂的成功提示，启动新任务时会先停止隐藏计时器。
    transferIcon->setPixmap(icon("check","#83d9c6").pixmap(22,22));
    phase->setText(transferName + "   ·   已完成");
    phase->setToolTip(Qt::convertFromPlainText(phase->text()));
    progress->hide();
    count->hide();
    stop->hide();
    dismissNotice->start(3000);
}

void Window::cancelTransfer()
{
    // 根据任务来源取消，不能按当前可见页面选择下载器。
    if (transfer==Transfer::Vanilla)
        installer.cancel();
    else if (transfer==Transfer::Curse && curse)
        curse->cancel();
}

bool Window::canLaunch(const Instance &instance) const
{
    // 新建实例不影响现有实例。修复共享游戏版本时，同版本实例需等客户端文件写完。
    if (instance.path.isEmpty())
        return false;
    if (target.isEmpty())
        return true;
    if (instance.path==target)
        return false;
    if (transfer==Transfer::Vanilla)
        for (const auto &item : std::as_const(lib.instances))
            if (item.path==target && item.version==instance.version)
                return false;
    return true;
}

void Window::play()
{
    // 固定启动目标。下载完成引起的后台重扫不能改变这次微软验证对应的实例。
    launchTarget = current();
    if (!canLaunch(launchTarget))
        return;
    followTransfer = false;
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
    // 核验期间后台可能重扫实例库，只使用点击启动那一刻选定的实例。
    const auto &inst = launchTarget;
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
    (lib.mirror ? autoSource : official)->setIcon(icon("check","#8fe3ce"));
    const auto chosen = menu.exec(source->mapToGlobal(QPoint(0,source->height()+4)));
    if (!chosen || (chosen == autoSource) == lib.mirror)
        return;
    lib.mirror = chosen == autoSource;
    save();
    versions = {};
    showPage(true);
}

void Window::resizeEvent(QResizeEvent *event)
{
    QWidget::resizeEvent(event);
    mast->setGeometry(0,0,width(),64);
    if (profile) {
        updateProfile();
        fitTitle();
    }
}

void Window::fitTitle()
{
    // 窗口放大后恢复完整名称。加载器版本单独测量，不把超长名称挤到小屋上。
    const int span = qBound(340,int(width()*0.535),880);
    auto fit = [span](QLabel *field, const QString &value) {
        const auto visible = field->fontMetrics().elidedText(value,Qt::ElideRight,span);
        field->setText(visible);
        field->setToolTip(value == visible ? QString{} : value);
    };
    fit(title,fullTitle);
    fit(subtitle,fullDetail);
}

void Window::updateProfile()
{
    // 优先给窗口按钮与三个导航项留出独立点击范围。头像在窄屏仍可打开账号菜单。
    const auto &account = lib.accounts.first();
    const int available = qMin(136,width()-952);
    const auto name = available < 65 ? QString{} : " " + profile->fontMetrics().elidedText(account.name,Qt::ElideRight,available);
    profile->setText(name);
    profile->setToolTip(account.name+" · 切换或添加账号");
    if (profile->property("uuid").toString() != account.uuid) {
        profile->setProperty("uuid",account.uuid);
        profile->setIcon(portrait(account.uuid));
    }
}

void Window::accountMenu()
{
    followTransfer = false;
    QMenu menu(this);
    for (int i = 0; i < lib.accounts.size(); ++i) {
        const auto &a = lib.accounts.at(i);
        const auto text = a.name + (a.offline() ? "    本地" : "    微软");
        auto *item = menu.addAction(i == 0 ? icon("check","#8fe3ce") : portrait(a.uuid),text);
        connect(item,&QAction::triggered,this,[this,i] {
            if (!i)
                return;
            lib.accounts.move(i,0);
            session = {};
            updateProfile();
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
    styleDialog(dialog);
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
    followTransfer = false;
    QDialog dialog(this);
    styleDialog(dialog);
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
    notice(this,"KoLauncher",message);
}

void Window::closeEvent(QCloseEvent *event)
{
    // 游戏仍在运行时关闭窗口只是最小化，不中断后台任务。
    if (state == State::Playing || state == State::Starting) {
        event->ignore();
        showMinimized();
        return;
    }
    cancelTransfer();
    if (transfer!=Transfer::None) {
        // 整合包已进入不可中断的提交阶段，等待实例索引写完。
        event->ignore();
        return;
    }
    if (state == State::Fetching)
        catalogReader.cancel();
    if (state == State::Verifying)
        license.cancel();
    event->accept();
}
