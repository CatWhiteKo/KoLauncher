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

// Kolauncher 修改自 MultiMC 的 launcher/minecraft/OpSys.cpp，适配 Qt 6 原版启动流程。
#include "OpSys.h"

// 把清单中的 Mojang 平台名转换成 MultiMC 的枚举。
OpSys OpSys_fromString(QString name)
{
    if (name == "freebsd")
        return Os_FreeBSD;
    if (name == "linux")
        return Os_Linux;
    if (name == "windows")
        return Os_Windows;
    if (name == "osx")
        return Os_OSX;
    return Os_Other;
}

// 将枚举还原为清单约定的系统名，用于错误提示。
QString OpSys_toString(OpSys name)
{
    switch (name)
    {
    case Os_FreeBSD:
        return "freebsd";
    case Os_Linux:
        return "linux";
    case Os_OSX:
        return "osx";
    case Os_Windows:
        return "windows";
    default:
        return "other";
    }
}
