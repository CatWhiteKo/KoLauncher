#pragma once
#include "Installer.h"
#include "Library.h"
#include "Microsoft.h"
#include "Vanilla.h"

#include <QWidget>

class QLabel;
class QLineEdit;
class QListWidget;
class QPushButton;
class QProgressBar;
class QStackedLayout;
class QTimer;
class CursePage;
namespace Design { class Panorama; }

class Window final : public QWidget {
public:
    explicit Window(Library &library);
protected:
    void closeEvent(QCloseEvent *event) override;
    void resizeEvent(QResizeEvent *event) override;
    void dragEnterEvent(QDragEnterEvent *event) override;
    void dropEvent(QDropEvent *event) override;
private:
    // “安装游戏”和“实例库”共用列表布局，不让一个版本出现两套选择控件。
    void showLogin(bool launching = false);
    void createMast();
    void home();
    void showPage(bool catalog);
    void showCurseForge();
    bool canImport() const;
    void fetch();
    void rebuild();
    void selection();
    void accountMenu();
    void updateProfile();
    void settings();
    void renameInstance();
    void sourceMenu();
    void perform();
    void download(bool repair);
    // 下载任务独立于前台页面。版本查询、账号验证和游戏进程均不接管后台下载。
    enum class Transfer { None, Vanilla, Curse };
    void beginTransfer(Transfer kind, const QString &name, const QString &path);
    void updateTransfer(const QString &step, int done, int total);
    void finishTransfer(bool published);
    void cancelTransfer();
    bool canLaunch(const Instance &instance) const;
    void play();
    void launchVerified();
    void reset();
    void save();
    void warn(const QString &message);
    void open(const QString &path);
    Instance current() const;

    // 所有下载、校验和 Java 探测均异步执行，界面只在操作完成时刷新。
    enum class State { Idle, Fetching, Verifying, Starting, Playing };
    State state = State::Idle;
    Library &lib;
    // 各自持有请求序号和取消信号，切换下载源或刷新目录不会废弃安装任务。
    Installer catalogReader, installer;
    GameProcess game;
    QJsonArray versions;
    Player session;
    Microsoft license;
    bool catalog = false;
    Transfer transfer = Transfer::None;
    QString target, transferName;
    bool followTransfer = false;
    Instance launchTarget;
    QString picked;
    QString fullTitle, fullDetail;
    void fitTitle();

    QStackedLayout *stack, *pages = nullptr;
    CursePage *curse = nullptr;
    QPushButton *resources;
    QWidget *mast, *navigation;
    QWidget *main = nullptr, *types, *bar, *shortcuts;
    Design::Panorama *hero = nullptr;
    QPushButton *library, *install, *profile = nullptr, *options, *source, *refresh, *release, *snapshot;
    QPushButton *action, *folder, *edit, *repair, *stop;
    QLabel *title, *subtitle, *phase, *empty, *heading, *transferIcon, *count;
    QProgressBar *progress;
    QTimer *dismissNotice;
    QLineEdit *search;
    QListWidget *list;
};
