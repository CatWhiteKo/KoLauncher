// MultiMC Contributors, launcher/net/ChecksumValidator.h @ b56ab2eb，许可见 ../COPYING.md。
// Kolauncher 修改版，调整 Qt 6 依赖；保留分块写入及摘要校验接口。
#pragma once

#include "Validator.h"
#include <QCryptographicHash>
#include <QDebug>

namespace Net {
class ChecksumValidator: public Validator
{
public: /* con/des */
    ChecksumValidator(QCryptographicHash::Algorithm algorithm, QByteArray expected = QByteArray())
        :m_checksum(algorithm), m_expected(expected)
    {
    };
    virtual ~ChecksumValidator() {};

public: /* methods */
    bool init(QNetworkRequest &) override
    {
        m_checksum.reset();
        return true;
    }
    bool write(QByteArray & data) override
    {
        m_checksum.addData(QByteArrayView(data));
        return true;
    }
    bool abort() override
    {
        return true;
    }
    bool validate(QNetworkReply &) override
    {
        if(m_expected.size() && m_expected != hash())
        {
            qWarning() << "Checksum mismatch, download is bad.";
            return false;
        }
        return true;
    }
    QByteArray hash()
    {
        return m_checksum.result();
    }
    void setExpected(QByteArray expected)
    {
        m_expected = expected;
    }

private: /* data */
    QCryptographicHash m_checksum;
    QByteArray m_expected;
};
}
