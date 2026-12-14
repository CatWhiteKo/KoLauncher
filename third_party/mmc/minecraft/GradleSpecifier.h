/* Copyright 2013-2021 MultiMC Contributors
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// Kolauncher 修改自 MultiMC 的 launcher/minecraft/GradleSpecifier.h，适配 Qt 6 原版启动流程。
#pragma once

#include <QRegularExpression>
#include <QString>

// 保留 MultiMC 坐标解析和路径推导。原版客户端只允许 JAR，无须 Gradle 的任意扩展名。
struct GradleSpecifier
{
    explicit GradleSpecifier(const QString &value)
    {
        // group:artifact:version[:classifier]，拒绝冒号之外的分隔符、绝对路径与路径穿越。
        static const QRegularExpression matcher(
            R"(\A([A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)*):([A-Za-z0-9_-][A-Za-z0-9_.+-]*):([A-Za-z0-9_-][A-Za-z0-9_.+-]*)(?::([A-Za-z0-9_-][A-Za-z0-9_.+-]*))?(?:@jar)?\z)");
        const auto match = matcher.match(value);
        if (!match.hasMatch())
            return;

        // 各部分单独保存，以便同时选择本机架构与核对下载路径。
        m_groupId = match.captured(1);
        m_artifactId = match.captured(2);
        m_version = match.captured(3);
        m_classifier = match.captured(4);
    }

    QString getFileName() const
    {
        // 分类器为空时，Maven 文件名中没有额外的短横线。
        QString filename = m_artifactId + '-' + m_version;
        if (!m_classifier.isEmpty())
            filename += "-" + m_classifier;
        return filename + ".jar";
    }

    QString toPath() const
    {
        // 清单必须给出同样的 Maven 相对路径，禁止下载到任意文件名。
        if (!valid())
            return {};
        QString path = m_groupId;
        path.replace('.', '/');
        path += '/' + m_artifactId + '/' + m_version + '/' + getFileName();
        return path;
    }

    bool valid() const { return !m_groupId.isEmpty(); }
    QString classifier() const { return m_classifier; }

private:
    QString m_groupId;
    QString m_artifactId;
    QString m_version;
    QString m_classifier;
};
