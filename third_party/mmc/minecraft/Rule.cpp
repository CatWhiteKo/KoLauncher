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

// Kolauncher 修改自 MultiMC 的 launcher/minecraft/Rule.cpp，适配 Qt 6 原版启动流程。
#include "Rule.h"

#include <QJsonArray>
#include <QRegularExpression>
#include <QSysInfo>
#include <QVersionNumber>

static RuleAction RuleAction_fromString(const QString &name)
{
    // 未知操作不应改变已有规则的结果。
    if (name == "allow")
        return Allow;
    if (name == "disallow")
        return Disallow;
    return Defer;
}

QList<Rule> rulesFromJsonV4(const QJsonObject &objectWithRules)
{
    QList<Rule> rules;
    // 按上游顺序读取，允许只声明架构、功能开关或完全没有条件的规则。
    const auto ruleList = objectWithRules.value("rules").toArray();
    for (const auto &ruleVal : ruleList)
    {
        const auto ruleObj = ruleVal.toObject();
        const auto action = RuleAction_fromString(ruleObj.value("action").toString());
        if (action == Defer)
            continue;

        // 缺少条件视为无条件；存在但类型不正确时不能误判为无条件匹配。
        if ((ruleObj.contains("os") && !ruleObj.value("os").isObject()) ||
            (ruleObj.contains("features") && !ruleObj.value("features").isObject()))
            continue;
        rules.append(Rule{action, ruleObj.value("os").toObject(), ruleObj.value("features").toObject()});
    }
    return rules;
}

RuleAction Rule::apply(bool demo) const
{
    // MultiMC 原有的系统匹配，加上 Mojang 的架构名与操作系统版本条件。
    if (os.contains("name") && OpSys_fromString(os.value("name").toString()) != currentSystem)
        return Defer;
    if (os.contains("arch"))
    {
        const auto arch = QSysInfo::buildCpuArchitecture();
        const auto requested = os.value("arch").toString();
        if (requested != arch && !(arch == "x86_64" && requested == "amd64") &&
            !(arch == "arm64" && requested == "aarch64"))
            return Defer;
    }
    // 旧式版本条件为正则表达式，现代 versionRange 采用左闭右开区间。
    if (os.contains("version"))
    {
        const QRegularExpression pattern(os.value("version").toString());
        if (!pattern.isValid() || !pattern.match(QSysInfo::kernelVersion()).hasMatch())
            return Defer;
    }
    if (os.contains("versionRange"))
    {
        const auto range = os.value("versionRange").toObject();
        const auto kernel = QVersionNumber::fromString(QSysInfo::kernelVersion());
        if ((range.contains("min") && kernel < QVersionNumber::fromString(range.value("min").toString())) ||
            (range.contains("max") && kernel >= QVersionNumber::fromString(range.value("max").toString())))
            return Defer;
    }
    // 本启动器没有接入 Quick Play 与指定分辨率，不传入相应占位符。
    for (auto it = features.begin(); it != features.end(); ++it)
    {
        const bool enabled = it.key() == "is_demo_user" && demo;
        if (!it.value().isBool() || it.value().toBool() != enabled)
            return Defer;
    }
    return m_result;
}

bool rulesAllow(const QJsonObject &entry, bool demo)
{
    // 无规则时可用，有规则时由最后一条匹配结果决定，全部未命中则禁用。
    if (!entry.contains("rules"))
        return true;
    RuleAction result = Disallow;
    for (const auto &rule : rulesFromJsonV4(entry))
    {
        const auto decision = rule.apply(demo);
        if (decision != Defer)
            result = decision;
    }
    return result == Allow;
}
