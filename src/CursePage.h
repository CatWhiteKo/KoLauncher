#pragma once

#include "CurseForge.h"
#include "Installer.h"
#include <QWidget>

class CurseKey;
class QComboBox;
class QLabel;
class QLineEdit;
class QListWidget;
class QListWidgetItem;
class QNetworkAccessManager;
class QPushButton;
class QStackedWidget;
class QTimer;

// 独立资源页只负责编排交互，网络、摘要校验和 ZIP 解析由后台服务负责。
class CursePage final : public QWidget {
    Q_OBJECT
public:
    explicit CursePage(Library &lib, QWidget *parent = nullptr);
    void enter(const QString &instancePath);
    void focusSearch();
    void leave();
    void importZip(const QString &path);
    bool busy() const { return working; }
    void cancel();
    void setInstallEnabled(bool enabled);
    void refreshTargets();

signals:
    // 进度与取消统一由主窗口展示，切换到其他页面时仍可管理当前任务。
    void started(const QString &name, const QString &targetPath);
    void progress(const QString &phase, int done, int total);
    void committing();
    void finished(bool published);

private:
    void fillTargets(const QString &path, bool resumeSearch);
    void updateInstallActions();
    void filters();
    void search(int offset = 0);
    void showRows(const QJsonArray &items, int total);
    void thumbnail(QListWidgetItem *item, const QUrl &url);
    void choose(QListWidgetItem *item);
    void preview(const CurseForge::Preview &pack);
    void start(const QString &name, const QString &phase);
    void stop(bool published);
    void fail(const QString &reason, const QUrl &url = {});
    void publish(const QString &path, const QString &name);
    Instance selected() const;

    Library &lib;
    // 两个服务的取消序号、网络管理器和线程池相互独立，查询的任何结果都不影响安装。
    CurseForge::Service lookup, service;
    Installer installer;
    CurseForge::Query query;
    CurseForge::Install request;
    // 安装只使用开始时的配置。浏览时更改密钥、下载源或 Java 路径只影响后续任务。
    QByteArray installKey;
    bool installMirror = false;
    QJsonObject project;
    int resultOffset = 0;
    // 首次进入须初始化分类控件。后续只恢复因离页中断的查询，不重复获取已显示的结果。
    bool initialized = false, needsSearch = false;
    bool entered = false, working = false, installEnabled = true;

    // 后台安装不占用页面，用户可继续搜索、翻页或查看项目。
    CurseKey *credentials;
    QStackedWidget *pages;
    QWidget *browser, *welcome, *categories, *filterBar, *pager;
    QComboBox *target, *loader, *order;
    QLineEdit *term, *minecraft;
    QListWidget *list;
    QNetworkAccessManager *images;
    QLabel *message, *heading, *pageInfo;
    QPushButton *previous, *next, *back, *website, *zip, *chooseFile;
    QTimer *debounce;
};
