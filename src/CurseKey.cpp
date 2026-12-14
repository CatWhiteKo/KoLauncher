#include "CurseKey.h"
#include "Design.h"
#include <QDesktopServices>
#include <QHBoxLayout>
#include <QLineEdit>
#include <QUrl>

#ifdef KO_KEYCHAIN
#include <qt6keychain/keychain.h>
#endif

CurseKey::CurseKey(QWidget *parent) : QWidget(parent)
{
    // 密钥只能来自当前开发者自己的配置，不在公开发布的二进制、源码与 CMake 缓存中保存。
    auto *row = new QHBoxLayout(this);
    row->setContentsMargins(0,0,0,0);
    row->setSpacing(10);
    input = new QLineEdit;
    input->setEchoMode(QLineEdit::Password);
    input->setAccessibleName("CurseForge API Key");
    input->setPlaceholderText("输入 CurseForge API Key 开启在线搜索");
    input->setMaxLength(512);
    input->setMinimumWidth(220);
    input->setFixedHeight(38);
    row->addWidget(input,1);
    notice = Design::label({},13);
    notice->setObjectName("error");
    notice->hide();
    row->addWidget(notice);
    auto *apply = Design::button("申请密钥","link","打开 CurseForge 官方 API 申请表","link");
    row->addWidget(apply);
    connect(apply,&QPushButton::clicked,this,[] {
        QDesktopServices::openUrl(QUrl("https://forms.monday.com/forms/dce5ccb7afda9a1c21dab1a1aa1d84eb?r=use1"));
    });

    // 部署方设置环境变量时只提供一个来源，避免界面输入与启动环境不一致。
    const auto fromEnv = qgetenv("CURSEFORGE_API_KEY").trimmed();
    if (!fromEnv.isEmpty()) {
        setKey(fromEnv);
        input->setPlaceholderText("CurseForge API Key · 环境变量");
        input->setReadOnly(true);
        return;
    }
    connect(input,&QLineEdit::editingFinished,this,&CurseKey::acceptInput);
#ifdef KO_KEYCHAIN
    // 异步读凭据。读取过程中允许用户直接输入，迟到的旧值不能覆盖本次修改。
    auto *job = new QKeychain::ReadPasswordJob("KoLauncher",this);
    job->setKey("CurseForge/API");
    job->setInsecureFallback(false);
    connect(job,&QKeychain::Job::finished,this,[this,job] {
        if (current.isEmpty() && input->text().isEmpty() && job->error()==QKeychain::NoError)
            setKey(job->textData().toUtf8().trimmed());
    });
    job->start();
#endif
}

void CurseKey::setKey(const QByteArray &key)
{
    if (key.isEmpty() || key==current)
        return;
    current = key;
    // 不将已保存的值回填到文本控件，避免选择或复制时泄露。
    input->clear();
    input->setPlaceholderText("CurseForge API Key    ••••••••");
    input->setToolTip("输入新的 API Key 可替换当前密钥");
    emit changed();
}

void CurseKey::acceptInput()
{
    // 回车或焦点离开后生效。密钥环不可用时只在内存中保存，不回退到明文文件。
    const auto next = input->text().toUtf8().trimmed();
    input->clear();
    if (next.isEmpty() || next==current)
        return;
    notice->hide();
    setKey(next);
#ifdef KO_KEYCHAIN
    auto *job = new QKeychain::WritePasswordJob("KoLauncher",this);
    job->setKey("CurseForge/API");
    job->setTextData(QString::fromUtf8(next));
    job->setInsecureFallback(false);
    connect(job,&QKeychain::Job::finished,this,[this,job] {
        if (job->error()!=QKeychain::NoError) {
            notice->setText("密钥环写入失败，仅本次有效");
            notice->show();
        }
    });
    job->start();
#else
    notice->setText("无系统密钥环，仅本次有效");
    notice->show();
#endif
}
