#include "WindowFrame.h"

#include <QAbstractButton>
#include <QAbstractScrollArea>
#include <QApplication>
#include <QLabel>
#include <QMouseEvent>
#include <QWindow>

#ifdef Q_OS_WIN
#include <qt_windows.h>
#include <dwmapi.h>
#endif

namespace {
// 使用 Qt 逻辑像素，移动到不同缩放比例的屏幕时无需换算原生坐标。
Qt::Edges borders(const QWidget *window, const QPoint &point)
{
    if (window->isMaximized() || window->isFullScreen() || !window->rect().contains(point))
        return {};

    // 先找窄边，再给四个角多留一点抓取空间。窗口中部不做子控件命中查询。
    constexpr int edge = 6;
    constexpr int corner = 12;
    const int right = window->width() - point.x();
    const int bottom = window->height() - point.y();
    if (point.x() >= edge && right > edge && point.y() >= edge && bottom > edge)
        return {};

    Qt::Edges result;
    if (point.x() < corner)
        result |= Qt::LeftEdge;
    else if (right <= corner)
        result |= Qt::RightEdge;
    if (point.y() < corner)
        result |= Qt::TopEdge;
    else if (bottom <= corner)
        result |= Qt::BottomEdge;
    return result;
}

// 从点击位置向上追溯，防止按钮内嵌的标签或图标把点击误交给窗口。
bool available(QWidget *window, const QPoint &point, bool resizing)
{
    bool allowed = resizing || point.y() < 64;
    for (auto *item = window->childAt(point); item && item != window; item = item->parentWidget()) {
        // 输入框、下拉菜单等通常具有焦点策略；额外排除无焦点按钮、滚动区和可选择文本。
        if (item->focusPolicy() != Qt::NoFocus || qobject_cast<QAbstractButton *>(item)
            || qobject_cast<QAbstractScrollArea *>(item) || item->testAttribute(Qt::WA_SetCursor))
            return false;
        if (const auto *label = qobject_cast<QLabel *>(item);
            label && label->textInteractionFlags().testFlag(Qt::TextSelectableByMouse))
            return false;
        if (!allowed)
            allowed = item->property("dragArea").toBool();
    }
    return allowed;
}

#ifdef Q_OS_WIN
void decorate(HWND hwnd, bool maximized)
{
    // Qt 的 Windows 平台插件已载入 DWM。使用系统阴影和圆角，不创建透明副窗口。
    const auto dwm = GetModuleHandleW(L"dwmapi.dll");
    if (!dwm)
        return;
    const auto attribute = reinterpret_cast<decltype(&DwmSetWindowAttribute)>(
        GetProcAddress(dwm, "DwmSetWindowAttribute"));
    const auto extend = reinterpret_cast<decltype(&DwmExtendFrameIntoClientArea)>(
        GetProcAddress(dwm, "DwmExtendFrameIntoClientArea"));
    if (attribute) {
        // Qt 的无边框最大化可能只是将窗口铺满当前屏幕的工作区，因此显式恢复直角。
        const auto preference = maximized ? DWMWCP_DONOTROUND : DWMWCP_ROUND;
        attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &preference, sizeof(preference));
        const auto rendering = DWMNCRP_ENABLED;
        attribute(hwnd, DWMWA_NCRENDERING_POLICY, &rendering, sizeof(rendering));
    }
    if (extend) {
        // 只把一像素交给系统合成，最大化时取消外缘，以免遮住任务栏边界。
        const int inset = maximized ? 0 : 1;
        const MARGINS margins{inset, inset, inset, inset};
        extend(hwnd, &margins);
    }
}
#endif
} // namespace

WindowFrame::WindowFrame(QWidget *window) : QObject(window), window(window)
{
    // 保留顶层窗口身份及系统任务栏操作，隐藏系统标题和边框。
    window->setWindowFlags(window->windowFlags() | Qt::FramelessWindowHint
                           | Qt::WindowMinMaxButtonsHint | Qt::WindowCloseButtonHint);
    window->installEventFilter(this);
    if (window->internalWinId())
        attach();
}

void WindowFrame::attach()
{
    // 只监听本窗口的 QWindow。鼠标事件在分发到 QWidget 前即可按坐标判断所属区域。
    auto *handle = window->windowHandle();
    if (handle && surface != handle) {
        if (surface)
            surface->removeEventFilter(this);
        surface = handle;
        surface->installEventFilter(this);
    }
#ifdef Q_OS_WIN
    if (const auto id = window->internalWinId())
        decorate(reinterpret_cast<HWND>(id), window->isMaximized());
#endif
}

void WindowFrame::toggleMaximized()
{
    // 使用窗口管理器的还原位置与当前屏幕工作区，不自行假设主屏尺寸或任务栏方向。
    if (window->isMaximized())
        window->showNormal();
    else
        window->showMaximized();
}

void WindowFrame::edgeCursor(Qt::Edges edges)
{
    if (hovered == edges)
        return;
    hovered = edges;
    // 只修改主窗口继承的默认指针，离开边缘后输入框和链接仍使用自己的光标。
    if (!edges)
        window->unsetCursor();
    else if (edges == Qt::TopEdge || edges == Qt::BottomEdge)
        window->setCursor(Qt::SizeVerCursor);
    else if (edges == Qt::LeftEdge || edges == Qt::RightEdge)
        window->setCursor(Qt::SizeHorCursor);
    else if (edges == (Qt::TopEdge | Qt::LeftEdge) || edges == (Qt::BottomEdge | Qt::RightEdge))
        window->setCursor(Qt::SizeFDiagCursor);
    else
        window->setCursor(Qt::SizeBDiagCursor);
}

bool WindowFrame::press(QMouseEvent *event)
{
    if (event->button() != Qt::LeftButton || window->isFullScreen()
        || QWidget::mouseGrabber() || QApplication::activePopupWidget())
        return false;
    const QPoint point = event->position().toPoint();
    sizing = borders(window, point);
    if (!available(window, point, bool(sizing)))
        return false;

    drag = Drag::None;
    // 先处理实际双击，再忽略 Qt 为双击合成的按下，避免重复进入系统拖动循环。
    if (event->type() == QEvent::MouseButtonDblClick) {
        if (!sizing)
            toggleMaximized();
        return true;
    }

    if (event->flags().testFlag(Qt::MouseEventCreatedDoubleClick))
        return true;
    origin = event->globalPosition().toPoint();
    initial = window->geometry();
    if (sizing) {
        // 原生缩放保留窗口管理器的最小尺寸与跨屏处理。
        if (!surface->startSystemResize(sizing))
            drag = Drag::Resize;
    } else {
#ifdef Q_OS_WIN
        // Qt 对 Windows 无边框窗口采用工作区大小模拟最大化。单击不还原，真正拖动才还原。
        if (window->isMaximized()) {
            drag = Drag::Restore;
            return true;
        }
#endif
        // Wayland 的移动请求需要对应的按下序号，在按下事件内直接交给合成器。
        if (!surface->startSystemMove())
            drag = window->isMaximized() ? Drag::Restore : Drag::Move;
    }
    return true;
}

bool WindowFrame::move(QMouseEvent *event)
{
    if (!event->buttons()) {
        drag = Drag::None;
        const auto point = event->position().toPoint();
        const auto edges = borders(window, point);
        edgeCursor(edges && available(window, point, true) ? edges : Qt::Edges{});
        return false;
    }
    if (drag == Drag::None || !event->buttons().testFlag(Qt::LeftButton))
        return false;

    const auto global = event->globalPosition().toPoint();
    const auto delta = global - origin;
    if (drag == Drag::Restore) {
        if (delta.manhattanLength() < QApplication::startDragDistance())
            return true;
        // 还原后鼠标在标题栏中的水平比例保持不变，随后把移动交回系统以保留贴边吸附。
        const auto offset = origin - initial.topLeft();
        window->showNormal();
        window->move(global - QPoint(qRound(qreal(offset.x()) * window->width() / initial.width()),
                                     qMin(32, offset.y())));
        origin = global;
        initial = window->geometry();
        drag = surface->startSystemMove() ? Drag::None : Drag::Move;
    } else if (drag == Drag::Move) {
        window->move(initial.topLeft() + delta);
    } else {
        // 仅在平台未实现系统缩放时手动改变几何尺寸，限制到最小尺寸后固定对边。
        auto rect = initial;
        const auto minimum = window->minimumSize().expandedTo(window->minimumSizeHint());
        if (sizing.testFlag(Qt::LeftEdge))
            rect.setLeft(qMin(initial.left() + delta.x(), initial.right() - minimum.width() + 1));
        if (sizing.testFlag(Qt::RightEdge))
            rect.setRight(qMax(initial.right() + delta.x(), initial.left() + minimum.width() - 1));
        if (sizing.testFlag(Qt::TopEdge))
            rect.setTop(qMin(initial.top() + delta.y(), initial.bottom() - minimum.height() + 1));
        if (sizing.testFlag(Qt::BottomEdge))
            rect.setBottom(qMax(initial.bottom() + delta.y(), initial.top() + minimum.height() - 1));
        window->setGeometry(rect);
    }
    return true;
}

bool WindowFrame::eventFilter(QObject *watched, QEvent *event)
{
    if (watched == window) {
        // 等 Qt 完成原生句柄创建。以后即使平台重建了窗口也可重新绑定。
        if (event->type() == QEvent::WinIdChange && window->internalWinId())
            attach();
        else if (event->type() == QEvent::Show && !surface)
            attach();
        else if (event->type() == QEvent::WindowStateChange) {
            edgeCursor({});
            if (!window->isMinimized()) {
#ifdef Q_OS_WIN
                if (const auto id = window->internalWinId())
                    decorate(reinterpret_cast<HWND>(id), window->isMaximized());
#endif
                emit maximizedChanged(window->isMaximized());
            }
        }
        return false;
    }

    // 弹窗、菜单和系统文件选择框使用独立句柄，不受主窗口的过滤器影响。
    switch (event->type()) {
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonDblClick:
        return press(static_cast<QMouseEvent *>(event));
    case QEvent::MouseMove:
        return move(static_cast<QMouseEvent *>(event));
    case QEvent::MouseButtonRelease:
        if (static_cast<QMouseEvent *>(event)->button() == Qt::LeftButton)
            drag = Drag::None;
        break;
    case QEvent::WindowDeactivate:
        drag = Drag::None;
        [[fallthrough]];
    case QEvent::Leave:
        edgeCursor({});
        break;
    default:
        break;
    }
    return false;
}
