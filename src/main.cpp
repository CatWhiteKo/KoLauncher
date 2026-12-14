#include "Design.h"
#include "Window.h"

#include <QApplication>
#include <QDebug>
#include <QDir>
#include <QElapsedTimer>
#include <QLockFile>
#include <QScreen>
#include <QTimer>
#include <QStandardPaths>

// 首次绘制耗时从进入 main 算起，按需输出到控制台，不写日志文件。
class FirstFrame final : public QObject {
public:
    explicit FirstFrame(QElapsedTimer clock) : clock(clock) {}
    bool eventFilter(QObject *, QEvent *event) override
    {
        if (!reported && event->type() == QEvent::Paint) {
            reported = true;
            QTimer::singleShot(0, this, [this] {
                qInfo() << "首帧绘制" << clock.elapsed() << "ms";
                qApp->removeEventFilter(this);
            });
        }
        return false;
    }
private:
    QElapsedTimer clock;
    bool reported = false;
};

// 数据目录或进程锁异常时主窗口还没创建，单独给出可关闭的无边框提示。
static void startupError(const QString &message)
{
    Design::notice(nullptr,"KoLauncher",message);
}

int main(int argc, char **argv)
{
    QElapsedTimer clock;
    clock.start();
    QApplication app(argc,argv);
    app.setApplicationName("KoLauncher");
#ifdef Q_OS_LINUX
    // 让 Wayland 和桌面环境将窗口关联到安装的桌面入口。
    app.setDesktopFileName("kolauncher");
#endif
    app.setApplicationVersion(KO_VERSION);
    app.setWindowIcon(Design::icon("ko"));
    Design::apply();
    FirstFrame timing(clock);
    if (app.arguments().contains("--profile"))
        app.installEventFilter(&timing);

    // 使用平台标准本地数据目录，避免把游戏文件写进只读的程序包或同步漫游目录。
    const auto root = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (root.isEmpty() || !QDir().mkpath(root)) {
        startupError("无法创建启动器数据目录。");
        return 1;
    }
    // 同一数据目录只允许一个写入者，避免两个启动进程覆盖账号与共享资源。
    QLockFile lock(root + "/launcher.lock");
    lock.setStaleLockTime(0);
    if (!lock.tryLock()) {
        startupError("数据目录被占用或不可写，请检查是否已启动 KoLauncher。");
        return 1;
    }
    Library library(root);
    if (!library.error.isEmpty()) {
        startupError(library.error);
        return 1;
    }

    // 尊重桌面工作区，在小屏与高 DPI 下不跨出系统保留区域。
    Window window(library);
    auto screen = app.primaryScreen()->availableGeometry();
    window.resize(QSize(1040,720).boundedTo(screen.size() - QSize(32,58)));
    window.move(screen.center() - window.rect().center());
    window.show();
    return app.exec();
}
