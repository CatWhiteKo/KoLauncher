#include "CursePage.h"
#include "CurseKey.h"
#include "Design.h"

#include <QCheckBox>
#include <QBuffer>
#include <QComboBox>
#include <QDesktopServices>
#include <QDialog>
#include <QFileDialog>
#include <QFileInfo>
#include <QHBoxLayout>
#include <QImageReader>
#include <QLineEdit>
#include <QListWidget>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QPainter>
#include <QPainterPath>
#include <QPixmapCache>
#include <QSignalBlocker>
#include <QShortcut>
#include <QStackedWidget>
#include <QTimer>
#include <algorithm>

using namespace Design;
using namespace CurseForge;

namespace {

// 项目链接只接受 CurseForge 自己的 HTTPS 网页，不把远程文本解释成任意协议。
bool trusted(const QUrl &url)
{
    return url.isValid() && url.scheme() == "https" && url.port(443) == 443 && url.userInfo().isEmpty()
        && (url.host() == "www.curseforge.com" || url.host() == "curseforge.com");
}

QUrl projectLink(const QJsonObject &item)
{
    return QUrl(item.value("links").toObject().value("websiteUrl").toString(), QUrl::StrictMode);
}

// 保留原生下拉菜单与键盘操作。选中值过长时省略右侧文字，始终为箭头保留独立空间。
class FilterBox final : public QComboBox {
protected:
    void paintEvent(QPaintEvent *) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(QColor(hasFocus() ? "#87ddc7" : underMouse() ? "#59737f" : "#2c4350"));
        painter.setBrush(QColor(isEnabled() ? "#1a303c" : "#172a34"));
        painter.drawRoundedRect(QRectF(rect()).adjusted(0.5,0.5,-0.5,-0.5),8,8);
        const auto area=rect().adjusted(12,0,-34,0);
        const QString color=isEnabled() ? "#e2eef1" : "#90a9b4";
        painter.setPen(QColor(color));
        painter.drawText(area,Qt::AlignVCenter | Qt::AlignLeft | Qt::TextSingleLine,
                         fontMetrics().elidedText(currentText(),Qt::ElideRight,area.width()));
        icon("down",color).paint(&painter,width()-27,(height()-18)/2,18,18);
    }
};

// 远程项目名、作者名和摘要只按单行纯文本绘制，预留下载量和交互图标的位置。
class ResultRow final : public QStyledItemDelegate {
public:
    using QStyledItemDelegate::QStyledItemDelegate;
    enum Field { Record = Qt::UserRole, Detail, Author, Metric, Glyph, IsFile, Blocked, Description };
    QSize sizeHint(const QStyleOptionViewItem &, const QModelIndex &) const override { return {140,76}; }
    void paint(QPainter *p, const QStyleOptionViewItem &style, const QModelIndex &item) const override
    {
        p->save();
        p->setRenderHint(QPainter::Antialiasing);
        const QRect box = style.rect.adjusted(2,2,-2,-2);
        const bool selected = style.state & QStyle::State_Selected;
        const bool hovered = style.state & QStyle::State_MouseOver;
        p->setPen(Qt::NoPen);
        if (selected || hovered) {
            p->setBrush(QColor(selected ? "#1e3e46" : "#1a313d"));
            p->drawRoundedRect(box,10,10);
        }
        // 项目与文件使用不同底色，辅助识别当前层级。
        const bool file = item.data(IsFile).toBool();
        const int y = box.center().y();
        p->setBrush(QColor(file ? "#23444b" : "#43372c"));
        const QRect tile(box.left()+12,y-21,42,42);
        const auto logo=item.data(Qt::DecorationRole).value<QPixmap>();
        if (logo.isNull()) {
            p->drawRoundedRect(tile,10,10);
            icon(item.data(Glyph).toString(),file ? "#87dfc6" : "#ffc681").paint(p,box.left()+21,y-12,24,24);
        } else {
            // 图标与占位图共用尺寸，异步加载后不改变文字位置。
            QPainterPath mask;
            mask.addRoundedRect(tile,9,9);
            p->save();
            p->setClipPath(mask);
            p->setRenderHint(QPainter::SmoothPixmapTransform);
            p->drawPixmap(tile,logo);
            p->restore();
        }
        auto font = style.font;
        auto line = [&](QRect rect, QString value, int size, bool bold, const char *color, int align = Qt::AlignLeft) {
            font.setPixelSize(size);
            font.setBold(bold);
            p->setFont(font);
            p->setPen(QColor(color));
            value = p->fontMetrics().elidedText(value,Qt::ElideRight,qMax(0,rect.width()));
            p->drawText(rect,align | Qt::AlignVCenter | Qt::TextSingleLine,value);
            return p->fontMetrics().horizontalAdvance(value);
        };
        const int x = box.left()+68;
        const int width = box.width()-230;
        const auto title = item.data().toString();
        const auto author = item.data(Author).toString();
        const int used = line({x,y-24,author.isEmpty() ? width : width*3/4,24},title,15,true,"#f3f7fa");
        if (!author.isEmpty())
            line({x+used+12,y-23,width-used-12,23},author,12,false,"#a4b9c5");
        line({x,y+2,width,22},item.data(Detail).toString(),13,false,"#aec2cc");
        line({box.right()-146,y-13,106,26},item.data(Metric).toString(),13,false,"#b0c4cf",Qt::AlignRight);
        // 项目行进入版本选择，文件行表示实际下载；不把两类动作都画成外链。
        if (file) {
            // 写入任务冲突时保留文件信息和滚动操作，只淡化右侧的下载入口。
            icon("download",item.data(Blocked).toBool() ? "#a9b9b2" : "#91dfca").paint(p,box.right()-31,y-9,18,18);
        } else {
            p->translate(box.right()-22,y);
            p->rotate(-90);
            icon("down","#91dfca").paint(p,-9,-9,18,18);
        }
        p->restore();
    }
};

// 统一确认框显示来源、目标及风险。所有外部字符串交给纯文本控件，避免注入可点击内容。
bool confirm(QWidget *parent, const QString &title, const QString &detail, const QString &action,
             int optional = 0, bool *include = nullptr, bool missingKey = false)
{
    QDialog dialog(parent);
    styleDialog(dialog);
    dialog.setWindowTitle("CurseForge");
    dialog.setFixedWidth(466);
    auto *box = new QVBoxLayout(&dialog);
    box->setContentsMargins(26,24,26,22);
    box->setSpacing(14);
    auto add = [&](const QString &value,int pixels,bool bold,const QString &style) {
        auto *text = label(value,pixels,bold);
        text->setObjectName(style);
        text->setWordWrap(true);
        box->addWidget(text);
    };
    add(title,19,true,{});
    add(detail,14,false,{});
    auto *choice = new QCheckBox(QString("同时安装 %1 个可选文件").arg(optional));
    choice->setVisible(optional > 0);
    choice->setEnabled(!missingKey);
    box->addWidget(choice);
    add(missingKey ? "此整合包引用了线上文件，请先在 CurseForge 页配置 API Key。"
                   : "模组和加载器可以运行第三方代码，请确认来源可信。",13,false,missingKey ? "error" : "muted");
    auto *row = new QHBoxLayout;
    row->addStretch();
    auto *cancel = button(missingKey ? "关闭" : "取消",{},{});
    auto *accept = button(action,"download",{},"primary");
    accept->setVisible(!missingKey);
    accept->setEnabled(!missingKey);
    row->addWidget(cancel);
    row->addWidget(accept);
    box->addLayout(row);
    QObject::connect(cancel,&QPushButton::clicked,&dialog,&QDialog::reject);
    QObject::connect(accept,&QPushButton::clicked,&dialog,&QDialog::accept);
    cancel->setFocus();
    if (dialog.exec() != QDialog::Accepted || missingKey)
        return false;
    if (include)
        *include = choice->isChecked();
    return true;
}
}

CursePage::CursePage(Library &library,QWidget *parent) : QWidget(parent), lib(library)
{
    // 顶栏由主窗口提供，页面底部始终保留唯一的本地密钥入口。
    auto *body = new QVBoxLayout(this);
    body->setContentsMargins(0,0,0,24);
    body->setSpacing(14);
    pages = new QStackedWidget;
    body->addWidget(pages,1);
    credentials = new CurseKey(this);
    // 密钥输入与搜索页左右对齐，不限制上方插画延伸到窗口边缘。
    auto *keyRow = new QHBoxLayout;
    keyRow->setContentsMargins(32,0,32,0);
    keyRow->addWidget(credentials);
    body->addLayout(keyRow);
    debounce = new QTimer(this);
    debounce->setSingleShot(true);
    debounce->setInterval(380);
    connect(debounce,&QTimer::timeout,this,[this] { search(); });
    connect(credentials,&CurseKey::changed,this,[this] {
        // 新凭据仅供之后的查询和下载使用，不触碰现有的安装任务。
        needsSearch = true;
        if (entered)
            search(query.index);
    });

    // 无密钥也能预览和导入本地整合包，不展示一整排暂时不能用的搜索控件。
    auto *workshop = new Panorama(false);
    workshop->setScene(Panorama::Scene::Forge);
    welcome = workshop;
    pages->addWidget(welcome);
    auto *intro = new QVBoxLayout(welcome);
    welcome->setProperty("dragArea",true);
    intro->setContentsMargins(44,80,38,28);
    intro->setSpacing(8);
    intro->addStretch();
    auto *title = label("导入整合包",36,true);
    title->setObjectName("white");
    intro->addWidget(title);
    auto *hint = label("将 CurseForge 导出的 ZIP 拖到窗口中",15);
    hint->setObjectName("soft");
    intro->addWidget(hint);
    intro->addSpacing(14);
    chooseFile = button(" 选择 ZIP 文件","folder",{},"glow");
    chooseFile->setFixedHeight(48);
    auto *localActions = new QHBoxLayout;
    localActions->addWidget(chooseFile);
    // 未配置 API 时保留作者原站浏览入口，允许用户自行选择可用的 ZIP。
    auto *browse = button({},"link","在浏览器打开 CurseForge 的 Minecraft 项目","glass");
    browse->setFixedSize(48,48);
    localActions->addWidget(browse);
    localActions->addStretch();
    intro->addLayout(localActions);
    connect(browse,&QPushButton::clicked,this,[] {
        QDesktopServices::openUrl(QUrl("https://www.curseforge.com/minecraft"));
    });
    intro->addStretch();
    auto pickZip = [this] {
        const QString path = QFileDialog::getOpenFileName(this,"导入 CurseForge 整合包",{},"CurseForge (*.zip *.ZIP)");
        if (!path.isEmpty())
            importZip(path);
    };
    connect(chooseFile,&QPushButton::clicked,this,pickZip);

    // 在线浏览页的项目搜索与文件选择共用列表，按返回键恢复之前的页码与筛选。
    browser = new QWidget;
    pages->addWidget(browser);
    auto *layout = new QVBoxLayout(browser);
    layout->setContentsMargins(32,83,32,0);
    layout->setSpacing(11);
    auto *top = new QHBoxLayout;
    layout->addLayout(top);
    categories = new QWidget;
    categories->setObjectName("segments");
    auto *tabs = new QHBoxLayout(categories);
    tabs->setContentsMargins(4,4,4,4);
    tabs->setSpacing(2);
    for (const auto &[kind,text] : QList<QPair<int,QString>>{{Pack,"整合包"},{Mod,"模组"},{Resource,"资源包"},{Shader,"光影"}}) {
        auto *tab = button(text,{},{},"segment");
        tab->setFixedHeight(32);
        tab->setCheckable(true);
        tab->setAutoExclusive(true);
        tabs->addWidget(tab);
        tab->setChecked(kind == Pack);
        connect(tab,&QPushButton::clicked,this,[this,kind] {
            if (query.kind == kind)
                return;
            query.kind = kind;
            term->clear();
            filters();
        });
    }
    top->addWidget(categories);
    term = new QLineEdit;
    term->setClearButtonEnabled(true);
    term->setFixedHeight(40);
    term->setMaxLength(128);
    term->setPlaceholderText("搜索 CurseForge");
    term->addAction(icon("search"),QLineEdit::LeadingPosition);
    top->addWidget(term,1);
    zip = button(" 导入 ZIP","folder","导入本地整合包","outline");
    connect(zip,&QPushButton::clicked,this,pickZip);
    // 文件页隐藏分类与搜索框，改用项目名及官网跳转按钮。
    back = button({},"back","返回搜索结果","outline");
    heading = label({},18,true);
    heading->setSizePolicy(QSizePolicy::Ignored,QSizePolicy::Preferred);
    website = button({},"link","在 CurseForge 查看项目","outline");
    top->addWidget(back);
    top->addWidget(heading,1);
    top->addWidget(website);
    top->addWidget(zip);
    connect(back,&QPushButton::clicked,this,[this] {
        project = {};
        search(resultOffset);
    });
    connect(website,&QPushButton::clicked,this,[this] {
        const auto url = projectLink(project);
        if (trusted(url))
            QDesktopServices::openUrl(url);
    });

    // 资源必须明确落到某个实例；已有加载器的实例不可在下载过程中切换到其他加载器。
    filterBar = new QWidget;
    layout->addWidget(filterBar);
    auto *filtersRow = new QHBoxLayout(filterBar);
    filtersRow->setContentsMargins(0,0,0,0);
    auto combo = [&](const QString &name) {
        auto *box = new FilterBox;
        box->setAccessibleName(name);
        box->setToolTip(name);
        box->setFixedHeight(36);
        box->setSizeAdjustPolicy(QComboBox::AdjustToMinimumContentsLengthWithIcon);
        box->setCursor(Qt::PointingHandCursor);
        filtersRow->addWidget(box);
        return box;
    };
    target = combo("安装至实例");
    target->setMinimumWidth(170);
    filtersRow->setStretchFactor(target,2);
    minecraft = new QLineEdit;
    minecraft->setFixedHeight(36);
    minecraft->setPlaceholderText("游戏版本，如 1.21.1");
    minecraft->setMaxLength(64);
    minecraft->setClearButtonEnabled(true);
    filtersRow->addWidget(minecraft,2);
    loader = combo("模组加载器");
    loader->setMinimumWidth(136);
    loader->addItem("全部加载器","");
    for (const QString id : {"fabric","quilt","forge","neoforge"})
        loader->addItem(loaderName(id),id);
    filtersRow->addStretch();
    order = combo("排序方式");
    order->setMinimumWidth(121);
    order->addItem("热门推荐",2);
    order->addItem("最多下载",6);
    order->addItem("最近更新",3);
    auto *refresh = button({},"refresh","重新加载","outline");
    filtersRow->addWidget(refresh);
    connect(refresh,&QPushButton::clicked,this,[this] { search(query.index); });
    connect(target,&QComboBox::currentIndexChanged,this,[this] { filters(); });
    for (auto *box : {loader,order})
        connect(box,&QComboBox::currentIndexChanged,this,[this] { search(); });
    for (auto *edit : {term,minecraft}) {
        connect(edit,&QLineEdit::textEdited,this,[this] {
            // 筛选已经变化时立即使旧列表失效，避免键入期间误点历史结果。
            lookup.cancel();
            query.index = 0;
            needsSearch = true;
            list->clear();
            pager->hide();
            debounce->start();
        });
        connect(edit,&QLineEdit::returnPressed,this,[this] { search(); });
    }

    list = new QListWidget;
    images = new QNetworkAccessManager(this);
    list->setUniformItemSizes(true);
    list->setItemDelegate(new ResultRow(list));
    list->setMouseTracking(true);
    list->setCursor(Qt::PointingHandCursor);
    list->setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
    list->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    layout->addWidget(list,1);
    message = label({},15);
    message->setObjectName("muted");
    message->setAlignment(Qt::AlignCenter);
    message->setWordWrap(true);
    layout->addWidget(message,1);
    // 单击和键盘激活都直接进入下一层，避免额外的“查看版本”操作。
    connect(list,&QListWidget::itemClicked,this,&CursePage::choose);
    for (auto key : {Qt::Key_Return,Qt::Key_Enter}) {
        auto *shortcut = new QShortcut(QKeySequence(key),list);
        shortcut->setContext(Qt::WidgetShortcut);
        connect(shortcut,&QShortcut::activated,this,[this] { choose(list->currentItem()); });
    }
    pager = new QWidget;
    auto *arrows = new QHBoxLayout(pager);
    arrows->setContentsMargins(0,0,0,0);
    arrows->addStretch();
    previous = button({},"back","上一页","tool");
    next = button({},{},"下一页","tool");
    next->setIcon(QIcon(icon("back").pixmap(40,40).transformed(QTransform().rotate(180))));
    pageInfo = label({},13,true);
    pageInfo->setAlignment(Qt::AlignCenter);
    pageInfo->setMinimumWidth(98);
    arrows->addWidget(previous);
    arrows->addWidget(pageInfo);
    arrows->addWidget(next);
    arrows->addStretch();
    layout->addWidget(pager);
    connect(previous,&QPushButton::clicked,this,[this] { search(query.index-PageSize); });
    connect(next,&QPushButton::clicked,this,[this] { search(query.index+PageSize); });

    // 只读请求失败只在浏览区域展示，不中止任何正在后台执行的下载或安装。
    connect(&lookup,&Service::listed,this,&CursePage::showRows);
    connect(&lookup,&Service::failed,this,[this](const QString &reason) {
        if (!entered)
            return;
        needsSearch = false;
        list->hide();
        pager->hide();
        message->setText(reason);
        message->show();
    });

    // 预览、原版准备和资源写入共用一个任务，调用方在最终提交阶段关闭取消入口。
    connect(&service,&Service::inspected,this,&CursePage::preview);
    connect(&service,&Service::progress,this,&CursePage::progress);
    connect(&service,&Service::committing,this,&CursePage::committing);
    connect(&service,&Service::installed,this,&CursePage::publish);
    connect(&service,&Service::failed,this,&CursePage::fail);
    connect(&installer,&Installer::progress,this,&CursePage::progress);
    connect(&installer,&Installer::failed,this,[this](const QString &reason) { fail(reason); });
    connect(&installer,&Installer::installed,this,[this](const QJsonObject &vanilla) {
        request.vanilla = vanilla;
        service.install(installKey,request);
    });
}

void CursePage::enter(const QString &instancePath)
{
    // 重新进入只刷新独立的浏览服务，后台任务的目标已在安装前固定。
    const bool resumeSearch = !entered && needsSearch;
    entered = true;
    fillTargets(instancePath,resumeSearch);
}

void CursePage::refreshTargets()
{
    // 后台任务完成时仅刷新当前页，离开期间的变化由下次进入统一处理。
    if (entered)
        fillTargets({},false);
}

void CursePage::fillTargets(const QString &path,bool resumeSearch)
{
    // 目标按实际路径恢复，重扫、重命名或新增实例不会意外改变选中的目标。
    const auto previousTarget = target->currentData().toString();
    const QSignalBlocker blockTarget(target);
    target->clear();
    for (const auto &instance : std::as_const(lib.instances)) {
        auto title = instance.name;
        if (!title.contains(instance.version))
            title += "  ·  " + instance.version;
        target->addItem(target->fontMetrics().elidedText(title,Qt::ElideRight,300),instance.path);
        target->setItemData(target->count()-1,title,Qt::ToolTipRole);
    }
    int index = target->findData(path);
    if (index < 0)
        index = target->findData(previousTarget);
    if (index >= 0)
        target->setCurrentIndex(index);
    // 首次进入时按默认整合包分类隐藏目标实例选择，未配置密钥时也要完成初始化。
    if (!initialized) {
        initialized = true;
        filters();
        return;
    }
    const auto instance = selected();
    // 整合包完全独立于现有实例，新增实例也无需改变当前项目、搜索词或页码。
    if (query.kind != Pack) {
        if (previousTarget != instance.path) {
            project = {};
            filters();
            return;
        }
        // 原版安装前选中的加载器保留到安装完成，已有的固定加载器只更新锁定状态。
        const QSignalBlocker block(loader);
        if (!instance.loader.isEmpty())
            loader->setCurrentIndex(qMax(0,loader->findData(instance.loader)));
        loader->setEnabled(instance.loader.isEmpty());
        if (query.minecraft != instance.version || (query.kind == Mod && query.loader != loader->currentData().toString())) {
            search();
            return;
        }
    }
    // 离页时若查询或输入防抖被中断，恢复原来的分页。安装后刷新实例时不重新发起在途请求。
    if (resumeSearch)
        search(query.index);
}

void CursePage::leave()
{
    // 仅终止列表请求，已经启动的 ZIP 预览、依赖下载和实例安装均在后台继续。
    entered = false;
    debounce->stop();
    lookup.cancel();
}

void CursePage::focusSearch()
{
    // 查看文件版本时先恢复项目页，保留当前筛选项与页码。
    if (credentials->key().isEmpty())
        return;
    if (!project.isEmpty())
        back->click();
    term->setFocus(Qt::ShortcutFocusReason);
    term->selectAll();
}

Instance CursePage::selected() const
{
    const auto path = target->currentData().toString();
    for (const auto &instance : std::as_const(lib.instances))
        if (instance.path == path)
            return instance;
    return {};
}

void CursePage::filters()
{
    const bool pack = query.kind == Pack;
    const auto instance = selected();
    // 整合包自建实例。单个模组装入原版时必须显式选择加载器，资源包和光影不强行改变加载器。
    target->setVisible(!pack);
    minecraft->setVisible(pack);
    loader->setVisible(query.kind == Mod || pack);
    const QSignalBlocker block(loader);
    loader->setItemText(0,pack ? "全部加载器" : "选择加载器");
    loader->setCurrentIndex(pack ? 0 : qMax(0,loader->findData(instance.loader)));
    loader->setEnabled(pack || instance.loader.isEmpty());
    search();
}

void CursePage::search(int offset)
{
    debounce->stop();
    if (!entered)
        return;
    lookup.cancel();
    needsSearch = false;
    if (credentials->key().isEmpty()) {
        pages->setCurrentWidget(welcome);
        return;
    }
    // 重新从当前筛选项构造查询，切换分类时不携带被隐藏的旧条件。
    pages->setCurrentWidget(browser);
    const auto instance = selected();
    query.project = project.value("id").toInteger();
    query.term = term->text().trimmed();
    query.sort = order->currentData().toInt();
    query.index = qMax(0,offset);
    query.minecraft = query.kind == Pack ? minecraft->text().trimmed() : instance.version;
    query.loader = query.kind == Pack || query.kind == Mod ? loader->currentData().toString() : QString{};
    const bool files = query.project > 0;
    categories->setVisible(!files);
    term->setVisible(!files);
    filterBar->setVisible(!files);
    back->setVisible(files);
    heading->setVisible(files);
    website->setVisible(files && trusted(projectLink(project)));
    const auto title = project.value("name").toString().simplified();
    heading->setText(heading->fontMetrics().elidedText(title,Qt::ElideRight,qMax(240,width()-360)));
    heading->setToolTip(title);
    list->clear();
    list->hide();
    pager->hide();
    message->show();
    if (query.kind != Pack && instance.path.isEmpty())
        return message->setText("请先在「版本下载」安装一个游戏实例。");
    if (query.kind == Mod && query.loader.isEmpty())
        return message->setText("为目标实例选择模组加载器，再浏览兼容模组。");
    if (query.kind == Pack && !query.loader.isEmpty() && query.minecraft.isEmpty())
        return message->setText("按加载器筛选时，请同时填写 Minecraft 版本。");
    message->setText(files ? "正在获取可用版本…" : "正在搜索…");
    needsSearch = true;
    lookup.list(credentials->key(),query);
}

void CursePage::thumbnail(QListWidgetItem *item,const QUrl &url)
{
    // 使用 API 返回的缩略图，不发送密钥，也不接受重定向到其他站点。
    if (!url.isValid() || url.scheme()!="https" || !url.userInfo().isEmpty()
        || !url.host().endsWith(".forgecdn.net") || url.port(443)!=443)
        return;
    const auto key="curseforge/"+url.toString();
    QPixmap cached;
    if (QPixmapCache::find(key,&cached))
        return item->setData(Qt::DecorationRole,cached);
    QNetworkRequest req(url);
    req.setTransferTimeout(10000);
    req.setAttribute(QNetworkRequest::RedirectPolicyAttribute,QNetworkRequest::ManualRedirectPolicy);
    auto *reply=images->get(req);
    const QPersistentModelIndex index(list->indexFromItem(item));
    // 结果被清空时同步停止本轮缩略图，避免将上一页内容赋给同一行号。
    connect(list->model(),&QAbstractItemModel::modelAboutToBeReset,reply,&QNetworkReply::abort);
    connect(reply,&QIODevice::readyRead,reply,[reply] {
        if (reply->bytesAvailable()>1024*1024)
            reply->abort();
    });
    connect(reply,&QNetworkReply::finished,this,[this,reply,index,key] {
        reply->deleteLater();
        if (!index.isValid() || reply->error()!=QNetworkReply::NoError || reply->bytesAvailable()>1024*1024)
            return;
        // 限定图片格式及解码像素，损坏或过大的项目图保持原有分类图标。
        QBuffer buffer;
        buffer.setData(reply->readAll());
        buffer.open(QIODevice::ReadOnly);
        QImageReader reader(&buffer);
        const auto format=reader.format();
        if (format!="png" && format!="jpeg" && format!="webp")
            return;
        const auto size=reader.size();
        if (size.isEmpty() || size.width()>1024 || size.height()>1024)
            return;
        // 先裁方形，再缩放，避免极端长宽比在缩放过程中申请巨大中间图。
        const auto decoded=reader.read();
        if (decoded.isNull())
            return;
        const int side=qMin(decoded.width(),decoded.height());
        const auto crop=decoded.copy((decoded.width()-side)/2,(decoded.height()-side)/2,side,side);
        const auto square=QPixmap::fromImage(crop.scaled(84,84,Qt::IgnoreAspectRatio,Qt::SmoothTransformation));
        QPixmapCache::insert(key,square);
        list->model()->setData(index,square,Qt::DecorationRole);
    });
}

void CursePage::showRows(const QJsonArray &items,int total)
{
    if (!entered)
        return;
    needsSearch = false;
    // 项目展示作者与累计下载量，文件展示发行通道、适用游戏版本及实际下载大小。
    const bool files = query.project > 0;
    list->clear();
    for (const auto value : items) {
        const auto data = value.toObject();
        if (data.value("id").toInteger() <= 0 || (files && (data.value("modId").toInteger() != query.project
            || data.value("isServerPack").toBool())))
            continue;
        QString name, detail, author, metric;
        if (files) {
            name = data.value("displayName").toString();
            if (name.isEmpty())
                name = data.value("fileName").toString();
            const int channel = data.value("releaseType").toInt();
            author = QStringList{"","正式版","测试版","预览版"}.value(channel);
            QStringList tags;
            for (const auto tag : data.value("gameVersions").toArray())
                tags << tag.toString();
            detail = data.value("fileDate").toString().left(10) + "    " + tags.join("  ·  ");
            metric = QLocale().formattedDataSize(data.value("fileLength").toInteger(),1);
        } else {
            name = data.value("name").toString();
            detail = data.value("summary").toString();
            author = data.value("authors").toArray().at(0).toObject().value("name").toString();
            const auto count = data.value("downloadCount").toInteger();
            metric = (count >= 100000000 ? QString::number(count/1e8,'f',1)+"亿"
                      : count >= 10000 ? QString::number(count/1e4,'f',1)+"万" : QString::number(count)) + " 次下载";
        }
        auto *row = new QListWidgetItem(name.simplified(),list);
        row->setData(ResultRow::Record,data);
        row->setData(ResultRow::Detail,detail.simplified());
        row->setData(ResultRow::Author,author.simplified());
        row->setData(ResultRow::Metric,metric);
        row->setData(ResultRow::IsFile,files);
        row->setData(ResultRow::Glyph,files ? "package" : query.kind == Pack ? "cube" :
                     query.kind == Mod ? "repair" : query.kind == Resource ? "photo" : "mountain");
        row->setData(ResultRow::Description,Qt::convertFromPlainText((name+"\n"+detail).left(500)));
        if (!files)
            thumbnail(row,QUrl(data.value("logo").toObject().value("thumbnailUrl").toString()));
    }
    // 结果页仅在多页时显示翻页控件，最后一页按实际总数禁用下一页。
    list->setVisible(list->count() > 0);
    message->setVisible(!list->count());
    message->setText(files ? "没有适用于当前筛选条件的文件。" : "没有找到匹配的项目。");
    const auto count = qMax(1,(total+PageSize-1)/PageSize);
    pageInfo->setText(QString("%1 / %2").arg(query.index/PageSize+1).arg(count));
    pager->setVisible(count > 1 || query.index > 0);
    previous->setEnabled(query.index > 0);
    next->setEnabled(query.index+PageSize < total);
    updateInstallActions();
    list->scrollToTop();
}

void CursePage::setInstallEnabled(bool enabled)
{
    // 窗口会同时协调原版安装、CurseForge 导入和游戏占用，页面只锁定真正写入实例的操作。
    installEnabled = enabled;
    updateInstallActions();
}

void CursePage::updateInstallActions()
{
    const bool allowed = installEnabled && !working;
    const auto hint = QStringLiteral("当前任务进行中，结束后即可安装。");
    for (auto *entry : {chooseFile,zip}) {
        entry->setEnabled(allowed);
        entry->setToolTip(allowed ? QStringLiteral("导入本地整合包") : hint);
    }
    // 版本仍可滚动、选择和查看详细信息。加载新列表时也同步应用当前状态。
    list->setCursor(!allowed && query.project ? Qt::ForbiddenCursor : Qt::PointingHandCursor);
    for (int i=0; i<list->count(); ++i) {
        auto *item = list->item(i);
        const bool blocked = !allowed && item->data(ResultRow::IsFile).toBool();
        item->setData(ResultRow::Blocked,blocked);
        auto description = item->data(ResultRow::Description).toString();
        if (blocked)
            description = "<p><b>" + hint + "</b></p>" + description;
        item->setToolTip(description);
    }
}

void CursePage::choose(QListWidgetItem *row)
{
    if (!row || !entered)
        return;
    // 点击项目只获取版本，不自动下载文件；选择具体版本后显示目标和风险提示。
    const auto data = row->data(ResultRow::Record).toJsonObject();
    if (!query.project) {
        resultOffset = query.index;
        project = data;
        search();
        return;
    }
    // 浏览项目和翻页不锁定，只有真正下载文件时才检查当前是否允许安装。
    if (working || !installEnabled || data.value("modId").toInteger() != query.project)
        return;
    // 已知作者未允许分发时直接提供原站链接，避免先要求用户确认一次注定失败的安装。
    if (!project.value("allowModDistribution").toBool(true) || !data.value("isAvailable").toBool()
        || data.value("downloadUrl").toString().isEmpty()) {
        const auto url = projectLink(project);
        const auto action = trusted(url) ? QStringLiteral("查看项目") : QString{};
        if (notice(this,"CurseForge","此版本未开放第三方下载。",action))
            QDesktopServices::openUrl(url);
        return;
    }
    const bool pack = query.kind == Pack;
    const auto instance = selected();
    const auto filename = data.value("fileName").toString();
    auto detail = "CurseForge  ·  " + filename;
    if (!pack) {
        detail += "\n安装到  " + instance.name + "  ·  " + instance.version;
        if (query.kind == Mod)
            detail += "\n" + loaderName(query.loader) + "  ·  包含必要依赖";
        if (query.kind == Shader)
            detail += "\n光影需在游戏中通过兼容的渲染模组启用。";
    }
    const auto name = project.value("name").toString().simplified();
    if (!confirm(this,name.left(120),detail.left(400),pack ? "下载并预览" : "安装") || working || !installEnabled)
        return;
    request = {};
    request.kind = query.kind;
    request.root = lib.root;
    request.javaPath = lib.java;
    request.file = data;
    request.instance = pack ? Instance{} : instance;
    request.loader = query.loader;
    start(name.isEmpty() ? filename : name,"正在准备下载…");
    if (pack)
        service.preview(installKey,{},data);
    else
        service.install(installKey,request);
}

void CursePage::importZip(const QString &path)
{
    if (working || !installEnabled || path.isEmpty())
        return;
    // 文件选择和窗口拖放使用相同的任务快照，保留用户正在浏览的在线项目。
    request = {};
    request.kind = Pack;
    request.root = lib.root;
    request.javaPath = lib.java;
    start(QFileInfo(path).fileName(),"正在读取整合包…");
    service.preview(installKey,path);
}

void CursePage::preview(const Preview &pack)
{
    // 清单中的文件引用需要 API 解析。完全由本地 overrides 构成的整合包无需配置密钥。
    const auto &manifest = pack.manifest;
    const int required = int(std::count_if(manifest.files.cbegin(),manifest.files.cend(),
                                          [](const CursePack::File &file){ return file.required; }));
    const int optional = int(manifest.files.size())-required;
    const auto source = request.file.isEmpty() ? QFileInfo(pack.path).fileName() : QStringLiteral("CurseForge");
    const auto details = QString("%1  ·  %2\nMinecraft %3  ·  %4 %5\n%6 个必要文件  ·  将创建独立实例")
        .arg(source.left(100),manifest.version,manifest.mc,loaderName(manifest.loader),manifest.loaderVersion)
        .arg(required);
    bool include = false;
    const bool missing = installKey.isEmpty() && required > 0;
    if (!confirm(window(),manifest.name,details,"安装整合包",installKey.isEmpty() ? 0 : optional,&include,missing))
        return stop(false);
    if (!working)
        return;
    // 原版文件先由现有安装器通过官方清单验证，完成后再展开整合包并准备加载器。
    request.pack = pack;
    request.optional = include;
    emit progress("正在准备 Minecraft "+manifest.mc,0,0);
    installer.install(QJsonObject{{"id",manifest.mc}},request.root,installMirror);
}

void CursePage::start(const QString &name,const QString &phase)
{
    // 开始时一次性保留安装所需密钥和下载源，切页、换密钥和切源都不重定向此任务。
    installKey = credentials->key();
    installMirror = lib.mirror;
    working = true;
    emit started(name,request.instance.path);
    emit progress(phase,0,0);
}

void CursePage::cancel()
{
    // 发布阶段不可中途取消。按钮隐藏前已排队的点击也受同一把锁保护。
    if (!working || !service.cancel())
        return;
    installer.cancel();
    stop(false);
}

void CursePage::stop(bool published)
{
    // 任务完成后及时清除密钥快照和安装状态，搜索控件和浏览列表完全不受影响。
    if (!working)
        return;
    working = false;
    installKey.clear();
    request = {};
    emit finished(published);
}

void CursePage::fail(const QString &reason,const QUrl &url)
{
    // 安装失败才结束写入任务。使用主窗口承载提示，切换页面后仍可查看原站链接。
    if (!working)
        return;
    stop(false);
    const auto action = trusted(url) ? QStringLiteral("查看项目") : QString{};
    if (notice(window(),"CurseForge",reason,action))
        QDesktopServices::openUrl(url);
}

void CursePage::publish(const QString &path,const QString &name)
{
    // 新整合包登记独立实例。向已有实例安装时同步加载器索引及上次选择，不改动其他实例。
    if (!name.isEmpty()) {
        if (!lib.publish(request.vanilla,path,name))
            return fail("整合包已解压，但无法写入实例配置。");
    } else {
        if (!lib.recordLoader(path))
            return fail("无法更新实例的加载器信息。");
        lib.scan();
        lib.lastInstance = QFileInfo(path).fileName();
        if (!lib.save())
            return fail("无法保存当前实例选择。");
    }
    stop(true);
}
