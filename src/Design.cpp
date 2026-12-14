#include "Design.h"

#include <QApplication>
#include <QFile>
#include <QHBoxLayout>
#include <QImageReader>
#include <QPainter>
#include <QPainterPath>
#include <QPixmapCache>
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
    palette.setColor(QPalette::PlaceholderText, QColor("#758a80"));
    palette.setColor(QPalette::WindowText, QColor("#173b34"));
    palette.setColor(QPalette::Base, Qt::white);
    palette.setColor(QPalette::Text, QColor("#173b34"));
    palette.setColor(QPalette::Window, QColor("#f5f8f6"));
    palette.setColor(QPalette::Highlight, QColor("#147255"));
    palette.setColor(QPalette::HighlightedText, Qt::white);
    QApplication::setPalette(palette);
    QFile style(":/assets/launcher.qss");
    if (style.open(QIODevice::ReadOnly))
        qApp->setStyleSheet(QString::fromUtf8(style.readAll()));
}

// 统一以 SVG 路径绘制图标，避免字体符号在不同系统上的形态差异。
QIcon icon(const QString &key, const QString &color)
{
    static const QHash<QString, QString> paths{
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
    if (key == "ko")
        renderer.load(QStringLiteral(":/assets/ko.svg"));
    QPixmap pix(96, 96);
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
    result->setCursor(Qt::PointingHandCursor);
    result->setToolTip(tip);
    result->setAccessibleName(tip.isEmpty() ? text.trimmed() : tip);
    result->setFixedHeight(38);
    if (text.isEmpty())
        result->setFixedWidth(38);
    if (!glyph.isEmpty()) {
        result->setIcon(icon(glyph, style == "glass" || style == "primary" ? "#ffffff" : "#244e42"));
        result->setIconSize(QSize(19,19));
    }
    return result;
}

QWidget *brand()
{
    auto *bar = new QWidget;
    auto *row = new QHBoxLayout(bar);
    row->setContentsMargins(0,0,0,0);
    row->setSpacing(9);
    auto *logo = new QLabel;
    logo->setPixmap(icon("ko").pixmap(37,37));
    row->addWidget(logo);
    auto *title = label("KoLauncher", 21, true);
    auto f = title->font();
    f.setLetterSpacing(QFont::AbsoluteSpacing, -0.85);
    title->setFont(f);
    row->addWidget(title);
    return bar;
}

Valley::Valley(bool cover, QWidget *parent) : QWidget(parent), cover(cover)
{
    setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Expanding);
}

void Valley::paintEvent(QPaintEvent *)
{
    // 欢迎页采用竖幅，聚焦小屋。主界面裁到宽幅，左边加深供实例名与操作使用。
    const auto ratio = devicePixelRatioF();
    if (pixels.size() != size() * ratio || pixels.devicePixelRatio() != ratio) {
        QImageReader source(":/assets/valley.png");
        const QSize original = source.size();
        if (original.isEmpty())
            return;
        const auto full = original.scaled(size(), Qt::KeepAspectRatioByExpanding);
        const auto x = qBound(0, int(full.width() * (cover ? 0.648 : 0.50) - width() * 0.5), full.width() - width());
        const auto y = int((full.height() - height()) * 0.49);
        const qreal scale = qreal(original.width()) / full.width();
        source.setClipRect(QRectF(x * scale, y * scale, width() * scale, height() * scale).toAlignedRect());
        pixels = QPixmap::fromImage(source.read().scaled(size() * ratio, Qt::IgnoreAspectRatio, Qt::SmoothTransformation));
        pixels.setDevicePixelRatio(ratio);
    }
    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing);
    QPainterPath bounds;
    bounds.addRoundedRect(QRectF(rect()), cover ? 0 : 18, cover ? 0 : 18);
    p.setClipPath(bounds);
    p.drawPixmap(0, 0, pixels);
    if (!cover) {
        QLinearGradient shade(0, 0, width() * 0.68, 0);
        shade.setColorAt(0, QColor(3,32,32,215));
        shade.setColorAt(0.52, QColor(3,32,32,148));
        shade.setColorAt(1, Qt::transparent);
        p.fillRect(rect(), shade);
    }
}

QSize Row::sizeHint(const QStyleOptionViewItem &, const QModelIndex &) const { return {120, 64}; }

void Row::paint(QPainter *p, const QStyleOptionViewItem &option, const QModelIndex &idx) const
{
    p->save();
    p->setRenderHint(QPainter::Antialiasing);
    const auto r = option.rect.adjusted(1, 1, -1, -1);
    const bool selected = option.state & QStyle::State_Selected;
    const bool hovered = option.state & QStyle::State_MouseOver;
    const bool snapshot = idx.data(Kind) == "snapshot";
    if (selected || hovered) {
        p->setPen(Qt::NoPen);
        p->setBrush(QColor(selected ? "#e2f4eb" : "#f1f6f3"));
        p->drawRoundedRect(r, 9, 9);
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
    p->setPen(QColor("#16392f"));
    const auto name = p->fontMetrics().elidedText(idx.data().toString(), Qt::ElideRight, r.width()-355);
    const int left = r.left()+67;
    p->drawText(QRect(left,mid-17,r.width()-340,34), Qt::AlignVCenter, name);
    const int end = left + p->fontMetrics().horizontalAdvance(name);
    const auto tag = idx.data(Tag).toString();
    font.setPixelSize(12);
    font.setBold(false);
    p->setFont(font);
    if (!tag.isEmpty()) {
        QRect badge(end+12,mid-11,p->fontMetrics().horizontalAdvance(tag)+18,22);
        p->setBrush(QColor("#d1ecde"));
        p->setPen(Qt::NoPen);
        p->drawRoundedRect(badge,6,6);
        p->setPen(QColor("#0d654d"));
        p->drawText(badge,Qt::AlignCenter,tag);
    }
    font.setPixelSize(13);
    p->setFont(font);
    p->setPen(QColor("#526d61"));
    p->drawText(r.adjusted(0,0,-64,0),Qt::AlignRight|Qt::AlignVCenter,idx.data(Detail).toString());
    if (selected)
        icon("check","#147657").paint(p,QRect(r.right()-40,mid-11,22,22));
    p->restore();
}
} // namespace Design
