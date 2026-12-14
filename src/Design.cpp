#include "Design.h"

#include <QApplication>
#include <QFile>
#include <QHBoxLayout>
#include <QDialog>
#include <QTextEdit>
#include <QSet>
#include <QImageReader>
#include <QPainter>
#include <QPainterPath>

#include <QSvgRenderer>

namespace Design {
void apply()
{
    // 使用稳定的原生控件度量；中文字体按平台回退，数字和版本号优先用系统西文无衬线体。
    QApplication::setStyle("Fusion");
    QFont font;
    font.setFamilies({"Inter", "Segoe UI", "Helvetica Neue", "DejaVu Sans", "PingFang SC",
                      "Microsoft YaHei UI", "Noto Sans CJK SC", "Source Han Sans SC"});
    font.setPixelSize(14);
    QApplication::setFont(font);
    auto palette = QApplication::palette();
    // 显式设置原生编辑器、勾选框、系统弹窗子控件的前景和禁用颜色。
    palette.setColor(QPalette::PlaceholderText, QColor("#93aab8"));
    palette.setColor(QPalette::ButtonText, QColor("#eef4f6"));
    palette.setColor(QPalette::Button, QColor("#213845"));
    palette.setColor(QPalette::Disabled, QPalette::Text, QColor("#869ca7"));
    palette.setColor(QPalette::Disabled, QPalette::ButtonText, QColor("#869ca7"));
    palette.setColor(QPalette::WindowText, QColor("#f2f6f6"));
    palette.setColor(QPalette::Base, QColor("#192e3b"));
    palette.setColor(QPalette::Text, QColor("#f2f6f6"));
    palette.setColor(QPalette::Window, QColor("#101e27"));
    palette.setColor(QPalette::Highlight, QColor("#286056"));
    palette.setColor(QPalette::HighlightedText, Qt::white);
    QApplication::setPalette(palette);
    QFile style(":/assets/launcher.qss");
    if (style.open(QIODevice::ReadOnly))
        qApp->setStyleSheet(QString::fromUtf8(style.readAll()));
}

void styleDialog(QDialog &dialog)
{
    // 对话框由各自的确认、取消或关闭按钮结束，同时保留 Esc。
    dialog.setWindowFlag(Qt::FramelessWindowHint);
    dialog.setWindowFlag(Qt::WindowContextHelpButtonHint, false);
}

// 统一以 SVG 路径绘制图标，避免字体符号在不同系统上的形态差异。
QIcon icon(const QString &key, const QString &color)
{
    static const QHash<QString, QString> paths{
        {"minimize","M4.5 12h15"},
        {"maximize","M5 5h14v14H5z"},
        {"restore","M4 8h12v12H4zM8 8V4h12v12h-4"},
        {"exit","M5 5l14 14M19 5 5 19"},
        {"grid","M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z"},
        {"gear","M10 2h4l.65 2.4 2.15.92 2.25-1.18 2.7 3.5-1.7 1.95.18 2.38 1.82 1.65-1.65 4-2.53-.08-1.94 1.45-.45 2.53H8.67l-.56-2.51-1.94-1.45-2.56.1-1.65-4.04 1.85-1.68.15-2.38-1.67-1.96 2.7-3.49L7.2 5.3l2.12-.9ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0Z"},
        {"package","M3 4h18v5H3zM5 9v11h14V9M10 13h4"},
        {"mountain", "M2 20 9 5l5 9 3-5 5 11ZM6.3 11l3 2 2-2"},
        {"photo", "M3 4h18v16H3zM3 17l6-6 5 5 3-3 4 4M16 9a1 1 0 1 1-2 0 1 1 0 1 1 2 0Z"},
        {"log", "M5 2h10l4 4v16H5zM14 2v5h5M9 12h6M9 16h5"},
        {"cube", "M12 2 3 7v10l9 5 9-5V7L12 2ZM3 7l9 5 9-5M12 12v10M7.5 4.5l9 5"},
        {"download", "M12 3v12m-5-5 5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4"},
        {"play", "M6 4.7a1 1 0 0 1 1.6-.8l12 7.25a1 1 0 0 1 0 1.7l-12 7.25a1 1 0 0 1-1.6-.8Z"},
        {"settings", "M4 7h7m4 0h5M4 17h3m4 0h9M15 7a2 2 0 1 0-4 0 2 2 0 1 0 4 0ZM11 17a2 2 0 1 0-4 0 2 2 0 1 0 4 0Z"},
        {"user","M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0ZM4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1"},
        {"folder","M3 8V6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2ZM3 10h18"},
        {"check","m5 12 4 4 10-10"},
        {"down","m6 9 6 6 6-6"},
        {"add","M12 4v16M4 12h16"},
        {"back","m11 5-7 7 7 7M4 12h16"},
        {"search","M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0Zm-2 5 6 6"},
        {"edit","M14 5 19 10M4 15 16 3a2 2 0 0 1 3 0l2 2a2 2 0 0 1 0 3L9 20l-6 1Z"},
        {"refresh","M20 10a8.2 8.2 0 0 0-14-4L3 9m0-5v5h5m-4 5a8.2 8.2 0 0 0 14 4l3-3m0 5v-5h-5"},
        {"close","M6 6l12 12M18 6 6 18"},
        {"notice","M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 7v6m0 4v-.2"},
        {"copy","M8 8h13v13H8zM16 5V3H3v13h2"},
        {"link","M13 4h7v7m0-7L9 15M9 5H5a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4"},
        {"server","M3 4h18v6H3ZM3 14h18v6H3ZM7 7h1m-1 10h1"},
        {"repair","M21 7a6 6 0 0 1-7.9 6.7L6.4 20.4a2.7 2.7 0 0 1-3.8-3.8l6.7-6.7A6 6 0 0 1 17 2.5L13 7l4 4Z"}
    };
    static QHash<QString, QIcon> cache;
    const QString id = key + color;
    if (cache.contains(id))
        return cache.value(id);
    QString svg = QStringLiteral("<svg viewBox='0 0 24 24' xmlns='http://www.w3.org/2000/svg'>");
    if (key == "microsoft")
        svg += "<path fill='#f35325' d='M2 2h9v9H2z'/><path fill='#81bc06' d='M13 2h9v9h-9z'/>"
               "<path fill='#05a6f0' d='M2 13h9v9H2z'/><path fill='#ffba08' d='M13 13h9v9h-9z'/>";
    else
        svg += QStringLiteral("<path stroke='%1' fill='%2' stroke-width='1.85' stroke-linejoin='round' "
                              "stroke-linecap='round' d='%3'/>").arg(color, key == "play" ? color : "none", paths.value(key));
    QSvgRenderer renderer((svg + "</svg>").toUtf8());
    // 将精绘像素图标放入相同的图标缓存，按窗口的设备像素比选用清晰尺寸。
    static const QSet<QString> art{"ko","fox","world","chest","camera","book"};
    if (art.contains(key))
        renderer.load(QStringLiteral(":/assets/%1.svg").arg(key));
    QPixmap pix(key == "fox" ? QSize(224,160) : QSize(120,120));
    pix.fill(Qt::transparent);
    QPainter painter(&pix);
    renderer.render(&painter);
    painter.end();
    QIcon result(pix);
    result.addPixmap(pix, QIcon::Active);
    result.addPixmap(pix, QIcon::Selected);
    cache.insert(id, result);
    return result;
}

QIcon portrait(const QString &uuid)
{
    // 从 UUID 推导小狐狸围巾的颜色，账号选择无需下载或缓存玩家皮肤。
    static const char *rows[] = {
        "aa........aa","aba......aba","abbaaaaaabba","aaaaaaaaaaaa",
        "aaaaccccaaaa","caaccccccaac","ccbdccccdbcc","ccbbccccbbcc",
        "cccccccccccc",".ccccbbcccc.","..eeeeeeee..","...ffffff..."};
    QPixmap result(72,72);
    result.fill(Qt::transparent);
    QPainter p(&result);
    const QColor scarf = QColor::fromHsv(uuid.left(3).toInt(nullptr, 16) % 360, 150, 174);
    const QColor palette[] = {QColor("#df7636"), QColor("#362e2d"), QColor("#ffe3b7"),
                               QColor("#ffffff"), scarf, scarf.darker(135)};
    for (int y = 0; y < 12; ++y)
        for (int x = 0; x < 12; ++x) {
            auto c = rows[y][x];
            if (c >= 'a' && c <= 'f')
                p.fillRect(x*6, y*6, 6, 6, palette[c - 'a']);
        }
    return QIcon(result);
}

QLabel *label(const QString &text, int pixels, bool bold)
{
    auto *result = new QLabel(text);
    result->setTextFormat(Qt::PlainText);
    auto f = result->font();
    f.setPixelSize(pixels);
    f.setWeight(bold ? QFont::Bold : QFont::Normal);
    result->setFont(f);
    return result;
}

QPushButton *button(const QString &text, const QString &glyph, const QString &tip, const QString &style)
{
    auto *result = new QPushButton(text);
    result->setObjectName(style);
    // 鼠标按下时保持按钮纯净，键盘 Tab 走到控件时才绘制焦点线。
    result->setFocusPolicy(Qt::TabFocus);
    result->setCursor(Qt::PointingHandCursor);
    result->setToolTip(tip);
    result->setAccessibleName(tip.isEmpty() ? text.trimmed() : tip);
    result->setFixedHeight(38);
    if (text.isEmpty())
        result->setFixedWidth(38);
    if (!glyph.isEmpty()) {
        const bool amber = style == "glow" || style == "primary";
        const QString color = amber ? "#282117" : style == "link" ? "#9be1d1" : "#edf4f5";
        QIcon glyphIcon = icon(glyph,color);
        if (style == "nav") {
            // 选中态和悬停态分别缓存，键盘切页与鼠标操作显示相同结果。
            const auto active = icon(glyph,"#ffda98").pixmap(96,96);
            glyphIcon.addPixmap(active,QIcon::Normal,QIcon::On);
            glyphIcon.addPixmap(active,QIcon::Active,QIcon::On);
        }
        result->setIcon(glyphIcon);
        result->setIconSize(QSize(19,19));
    }
    return result;
}

bool notice(QWidget *parent, const QString &title, const QString &message, const QString &action)
{
    // 启动错误与下载提示使用相同的紧凑弹窗，避免系统消息框重新绘制标题栏。
    QDialog dialog(parent);
    styleDialog(dialog);
    dialog.setWindowTitle(title);
    dialog.setFixedWidth(420);
    auto *body = new QVBoxLayout(&dialog);
    body->setContentsMargins(24,22,24,20);
    body->setSpacing(14);
    auto *heading = new QHBoxLayout;
    auto *mark = new QLabel;
    mark->setPixmap(icon("notice","#ffcd82").pixmap(24,24));
    heading->addWidget(mark);
    heading->addWidget(label(title,18,true),1);
    body->addLayout(heading);

    // 远端错误按纯文本显示，可复制。长路径自动换行，过长的诊断仅在正文内滚动。
    auto *details = new QTextEdit;
    details->setAccessibleName(title);
    details->setReadOnly(true);
    details->setFrameShape(QFrame::NoFrame);
    details->setObjectName("noticeBody");
    details->setPlainText(message);
    details->document()->setDocumentMargin(0);
    details->document()->setTextWidth(dialog.width() - 48);
    details->setFixedHeight(qMin(218, qCeil(details->document()->size().height()) + 4));
    body->addWidget(details);

    // 默认仅关闭提示。只有明确点击项目链接才允许调用方访问对应地址。
    auto *row = new QHBoxLayout;
    row->addStretch();
    auto *close = button(action.isEmpty() ? "确定" : "关闭",{},{},action.isEmpty() ? "primary" : "plain");
    row->addWidget(close);
    QObject::connect(close,&QPushButton::clicked,&dialog,&QDialog::reject);
    close->setDefault(true);
    if (!action.isEmpty()) {
        auto *open = button(action,"link",{},"primary");
        row->addWidget(open);
        QObject::connect(open,&QPushButton::clicked,&dialog,&QDialog::accept);
    }
    body->addLayout(row);
    close->setFocus();
    return dialog.exec() == QDialog::Accepted && !action.isEmpty();
}

QWidget *brand()
{
    auto *bar = new QWidget;
    bar->setAttribute(Qt::WA_TransparentForMouseEvents);
    auto *row = new QHBoxLayout(bar);
    row->setContentsMargins(0,0,0,0);
    row->setSpacing(9);
    auto *logo = new QLabel;
    logo->setPixmap(icon("ko").pixmap(34,34));
    row->addWidget(logo);
    auto *title = label("KoLauncher", 20, true);
    auto f = title->font();
    f.setLetterSpacing(QFont::AbsoluteSpacing, -0.85);
    title->setFont(f);
    row->addWidget(title);
    return bar;
}

Panorama::Panorama(bool cover, QWidget *parent) : QWidget(parent), cover(cover)
{
    setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Expanding);
}

void Panorama::setScene(Scene next)
{
    // 切换版本、搜索和刷新列表时画面本身不变，无需重复加载。
    if (scene == next)
        return;
    scene = next;
    update();
}

void Panorama::paintEvent(QPaintEvent *)
{
    // 应用一次只显示一个页面。只缓存当前原图，不把三个场景同时放进 Qt 的贴图缓存。
    static Scene loaded = Scene::Valley;
    static QImage panorama;
    if (panorama.isNull() || loaded != scene) {
        const auto path = scene == Scene::Sky ? QStringLiteral(":/assets/sky.png")
                        : scene == Scene::Forge ? QStringLiteral(":/assets/forge.png")
                        : QStringLiteral(":/assets/valley.png");
        panorama = QImageReader(path).read();
        loaded = scene;
    }
    if (panorama.isNull() || width() <= 0 || height() <= 0)
        return;
    QPainter p(this);
    p.setRenderHint(QPainter::SmoothPixmapTransform, true);
    const qreal scale = qMax(qreal(width()) / panorama.width(), qreal(height()) / panorama.height());
    const auto span = QSizeF(width()/scale,height()/scale);
    // 三张原画的主体都位于画面右侧。窄屏保留主体，超宽时保持地平线高度。
    const auto left = qBound(0.,panorama.width()*0.678-span.width()*0.735,panorama.width()-span.width()+0.001);
    const auto top = (panorama.height()-span.height()) * 0.52;
    p.drawImage(QRectF(rect()),panorama,QRectF(QPointF(left,top),span));

    // 文字下方增加局部对比度，右侧完整保留原画中的天空和窗灯。
    QLinearGradient side(0,0,width(),0);
    side.setColorAt(0,QColor(7,22,32,229));
    side.setColorAt(0.27,QColor(8,24,36,cover ? 212 : 164));
    side.setColorAt(0.53,QColor(9,25,36,cover ? 100 : 46));
    side.setColorAt(0.77,QColor(8,22,32,0));
    p.fillRect(rect(),side);

    // 顶部导航直接覆盖画面，底部渐隐到列表画布，不需要额外标题栏或横向分隔线。
    QLinearGradient sky(0,0,0,qMin(154,height()/2));
    sky.setColorAt(0,QColor(7,20,31,208));
    sky.setColorAt(0.43,QColor(7,20,31,138));
    sky.setColorAt(1,QColor(7,20,31,0));
    p.fillRect(rect(),sky);
    QLinearGradient ground(0,height(),0,height()-qMin(165,int(height()*0.31)));
    ground.setColorAt(0,QColor(16,30,39,cover ? 125 : 255));
    ground.setColorAt(0.50,QColor(16,30,39,cover ? 50 : 117));
    ground.setColorAt(1,QColor(16,30,39,0));
    p.fillRect(rect(),ground);
}

QSize Row::sizeHint(const QStyleOptionViewItem &, const QModelIndex &) const { return {120, 64}; }

void Row::paint(QPainter *p, const QStyleOptionViewItem &option, const QModelIndex &idx) const
{
    p->save();
    p->setRenderHint(QPainter::Antialiasing);
    const auto r = option.rect.adjusted(1, 2, -5, -2);
    const bool selected = option.state & QStyle::State_Selected;
    const bool hovered = option.state & QStyle::State_MouseOver;
    const bool snapshot = idx.data(Kind) == "snapshot";
    if (selected || hovered) {
        p->setPen(Qt::NoPen);
        p->setBrush(QColor(selected ? "#1e3e46" : "#1a313d"));
        p->drawRoundedRect(r, 12, 12);
        if (selected) {
            p->setBrush(QColor("#85e4ca"));
            p->drawRoundedRect(r.x()+1,r.center().y()-11,3,22,1.5,1.5);
        }
    } else {
        p->setPen(QColor(185,221,231,19));
        p->drawLine(r.left()+64,r.bottom(),r.right()-20,r.bottom());
    }

    // 用不同材质的像素方块区分正式版与快照版，缩放时仍保持锐利的台阶边缘。
    const auto mid = r.center().y();
    p->translate(r.left()+17, mid-17);
    p->setPen(Qt::NoPen);
    auto face = [&](const char *color, QPolygon shape) {
        p->setBrush(QColor(color));
        p->drawPolygon(shape);
    };
    face(snapshot ? "#febf62" : "#85d87c", {{0,9},{16,0},{32,9},{16,18}});
    face(snapshot ? "#d37c32" : "#a97451", {{0,9},{16,18},{16,35},{0,26}});
    face(snapshot ? "#a8512a" : "#785039", {{16,18},{32,9},{32,26},{16,35}});
    face(snapshot ? "#f69f42" : "#58ae61", {{0,9},{16,18},{16,24},{10,21},{10,24},{5,21},{5,17},{0,15}});
    face(snapshot ? "#ca6829" : "#358755", {{16,18},{32,9},{32,15},{28,17},{28,20},{23,23},{23,20},{16,24}});
    face(snapshot ? "#ffdf92" : "#b2ed92", {{6,8},{13,4},{16,6},{9,10}});
    face(snapshot ? "#ffe8b3" : "#b2ed92", {{16,12},{21,9},{24,11},{19,14}});
    face(snapshot ? "#af5328" : "#875638", {{3,21},{7,23},{7,27},{3,25}});
    p->translate(-r.left()-17, 17-mid);

    // 中间列按可用宽度截断，预留日期、状态和选中图标的独立空间。
    auto font = option.font;
    font.setPixelSize(15);
    font.setBold(true);
    p->setFont(font);
    p->setPen(QColor("#f1f7f8"));
    const auto name = p->fontMetrics().elidedText(idx.data().toString(), Qt::ElideRight, qMax(0,r.width()-355));
    const int left = r.left()+67;
    p->drawText(QRect(left,mid-17,r.width()-340,34), Qt::AlignVCenter, name);
    const int end = left + p->fontMetrics().horizontalAdvance(name);
    const auto tag = idx.data(Tag).toString();
    font.setPixelSize(12);
    font.setBold(false);
    p->setFont(font);
    if (!tag.isEmpty()) {
        QRect badge(end+12,mid-11,p->fontMetrics().horizontalAdvance(tag)+18,22);
        p->setBrush(QColor("#305958"));
        p->setPen(Qt::NoPen);
        p->drawRoundedRect(badge,6,6);
        p->setPen(QColor("#a8f0da"));
        p->drawText(badge,Qt::AlignCenter,tag);
    }
    font.setPixelSize(13);
    p->setFont(font);
    p->setPen(QColor("#a8becb"));
    const auto detail = p->fontMetrics().elidedText(idx.data(Detail).toString(),Qt::ElideRight,160);
    p->drawText(r.adjusted(0,0,-64,0),Qt::AlignRight|Qt::AlignVCenter,detail);
    if (selected)
        icon("check","#90e4c6").paint(p,QRect(r.right()-40,mid-11,22,22));
    p->restore();
}
} // namespace Design
