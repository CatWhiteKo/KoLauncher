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

class Window final : public QWidget {
public:
    explicit Window(Library &library);
protected:
    void closeEvent(QCloseEvent *event) override;
private:
    // “安装游戏”和“实例库”共用列表布局，不让一个版本出现两套选择控件。
    void showLogin(bool launching = false);
    void home();
    void showPage(bool catalog);
    void fetch();
    void rebuild();
    void selection();
    void accountMenu();
    void settings();
    void renameInstance();
    void sourceMenu();
    void perform();
    void download(bool repair);
    void play();
    void launchVerified();
    void reset();
    void save();
    void warn(const QString &message);
    void open(const QString &path);
    Instance current() const;

    // 所有下载、校验和 Java 探测均异步执行，界面只在操作完成时刷新。
    enum class State { Idle, Fetching, Installing, Verifying, Starting, Playing };
    State state = State::Idle;
    Library &lib;
    Installer installer;
    GameProcess game;
    QJsonArray versions;
    Player session;
    Microsoft license;
    bool catalog = false;
    QString target;
    QString picked;

    QStackedLayout *stack;
    QWidget *main = nullptr, *types, *bar, *hero, *shortcuts;
    QPushButton *library, *install, *profile, *options, *source, *refresh, *release, *snapshot;
    QPushButton *action, *folder, *edit, *repair, *stop;
    QLabel *title, *subtitle, *phase, *empty, *heading;
    QProgressBar *progress;
    QLineEdit *search;
    QListWidget *list;
};
