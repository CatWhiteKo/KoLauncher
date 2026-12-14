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

// Kolauncher 修改自 MultiMC 的 launcher/minecraft/OpSys.h，适配 Qt 6 原版启动流程。
#pragma once
#include <QString>
enum OpSys
{
    Os_Windows,
    Os_FreeBSD,
    Os_Linux,
    Os_OSX,
    Os_Other
};

OpSys OpSys_fromString(QString);
QString OpSys_toString(OpSys);

// 区分运行平台与原版清单所用字符串，未知平台不能自动归为 Linux。
#if defined(Q_OS_WIN)
inline constexpr OpSys currentSystem = Os_Windows;
#elif defined(Q_OS_MACOS)
inline constexpr OpSys currentSystem = Os_OSX;
#elif defined(Q_OS_LINUX)
inline constexpr OpSys currentSystem = Os_Linux;
#elif defined(Q_OS_FREEBSD)
inline constexpr OpSys currentSystem = Os_FreeBSD;
#else
inline constexpr OpSys currentSystem = Os_Other;
#endif
