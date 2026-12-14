#pragma once

#include <QIcon>
#include <QLabel>
#include <QPushButton>
#include <QStyledItemDelegate>
#include <QWidget>

// 整个界面共用图标、字阶与控件尺寸，按钮的无障碍名称与悬浮提示一致。
namespace Design {
void apply();
QIcon icon(const QString &key, const QString &color = "#bcd0d9");
QIcon portrait(const QString &uuid);
QLabel *label(const QString &text, int pixels = 14, bool bold = false);
QPushButton *button(const QString &text, const QString &glyph, const QString &tip,
                    const QString &style = "plain");
QWidget *brand();

// 单独为程序内的弹窗统一移除系统标题栏，原生文件选择器保持平台行为。
void styleDialog(QDialog &dialog);
// 提示框只有明确选择额外操作时才返回 true，关闭和 Esc 都返回 false。
bool notice(QWidget *parent, const QString &title, const QString &message, const QString &action = {});

// 按页面选择背景，缩放窗口时只更新取景区域。
class Panorama final : public QWidget {
public:
    enum class Scene { Valley, Sky, Forge };
    explicit Panorama(bool cover, QWidget *parent = nullptr);
    void setScene(Scene next);
protected:
    void paintEvent(QPaintEvent *) override;
private:
    bool cover;
    Scene scene = Scene::Valley;
};

// 列表通过一个委托按需绘制可见行，不为每个版本分配一组 QWidget。
class Row final : public QStyledItemDelegate {
public:
    using QStyledItemDelegate::QStyledItemDelegate;
    enum Roles { Detail = Qt::UserRole + 1, Version, Tag, Kind };
    QSize sizeHint(const QStyleOptionViewItem &, const QModelIndex &) const override;
    void paint(QPainter *, const QStyleOptionViewItem &, const QModelIndex &) const override;
};
}
