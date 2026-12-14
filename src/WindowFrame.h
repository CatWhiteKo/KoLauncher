#pragma once

#include <QObject>
#include <QPointer>
#include <QRect>

class QMouseEvent;
class QWidget;
class QWindow;

// 仅接管指定主窗口的装饰区。子页面可用 dragArea 属性声明额外的空白拖动区。
class WindowFrame final : public QObject {
    Q_OBJECT
public:
    explicit WindowFrame(QWidget *window);
    void toggleMaximized();

signals:
    // 系统快捷键、双击标题栏和自绘按钮都通过实际窗口状态同步图标。
    void maximizedChanged(bool maximized);

protected:
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    void attach();
    void edgeCursor(Qt::Edges edges);
    bool press(QMouseEvent *event);
    bool move(QMouseEvent *event);

    QWidget *window;
    QPointer<QWindow> surface;
    Qt::Edges hovered;
    // 系统不支持原生调整时，保存按下时的几何信息，避免每次移动累积误差。
    enum class Drag { None, Restore, Move, Resize };
    Drag drag = Drag::None;
    QPoint origin;
    QRect initial;
    Qt::Edges sizing;
};
