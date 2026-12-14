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

// Kolauncher 修改自 MultiMC 的 launcher/minecraft/Rule.h，适配 Qt 6 原版启动流程。
#pragma once

#include "OpSys.h"
#include <QJsonObject>
#include <QList>

// 沿用 MultiMC 三态语义。未命中规则时 Defer 保留上一条已命中规则的结果。
enum RuleAction
{
    Allow,
    Disallow,
    Defer
};

// 安装和启动共用一套规则。这里只读取规则，去掉编辑器用的反序列化回写和多态对象。
struct Rule
{
    RuleAction m_result;
    QJsonObject os;
    QJsonObject features;
    RuleAction apply(bool demo) const;
};

QList<Rule> rulesFromJsonV4(const QJsonObject &objectWithRules);
bool rulesAllow(const QJsonObject &entry, bool demo = false);
