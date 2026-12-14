#pragma once
#include <QWidget>

class QLineEdit;
class QLabel;

// 环境变量优先。界面输入仅交由系统密钥环保管，日志与实例配置均不接触密钥。
class CurseKey final : public QWidget {
    Q_OBJECT
public:
    explicit CurseKey(QWidget *parent = nullptr);
    QByteArray key() const { return current; }
signals:
    void changed();
private:
    void setKey(const QByteArray &key);
    void acceptInput();
    QLineEdit *input;
    QLabel *notice;
    QByteArray current;
};
