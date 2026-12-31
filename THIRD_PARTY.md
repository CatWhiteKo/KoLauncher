# KoLauncher 第三方组件与许可

KoLauncher 自身的软件、品牌和原创素材授权见[项目许可](LICENSING.md)。本页说明第三方依赖、数据和素材的许可范围。发行包中的 `THIRD_PARTY_NOTICES.txt` 按平台列出 Cargo 依赖、版本、源码、许可标识和随附声明原文。两份文件应一并查阅。

## 直接 Rust 依赖

下表含各平台构建依赖，许可取自 crate 元数据。`OR` 表示任选，`AND` 表示同时适用。等价表达式已合并，`Unlicense/MIT` 写作 `Unlicense OR MIT`。

| 许可 | crate |
| --- | --- |
| MIT OR Apache-2.0 | anyhow、arboard、base64、crc32fast、dbus、dirs、eframe、egui、egui-winit、flate2、futures-util、hex、image、iroh、keyring、libc、md-5、percent-encoding、png、rand、rayon、regex、reqwest、resvg、semver、serde、serde_json、sha1、sha2、simd_cesu8、tar、tempfile、toml、toml_edit、url、uuid、wgpu、windows、windows-sys、x11rb |
| MIT | open、pinyin、pulldown-cmark、quick-xml、rfd、serde_yaml_ng、tokio、trash、webview2-com、winreg、winresource、zip |
| Apache-2.0 | winit |
| Apache-2.0 AND ISC | ring，另见随附的 BoringSSL 等来源声明 |
| ISC | ego-tree、scraper |
| Unlicense OR MIT | jiff、walkdir |
| (MIT OR Apache-2.0) AND Unicode-3.0 | unicode-normalization |

## 公网联机

- 邀请码联机使用 [iroh 1.7.0](https://github.com/n0-computer/iroh/blob/21eba9a79aacee3542db5ca2e820c8414e36f26f/iroh/Cargo.toml)。下方补充了部分 crate 未附带的 MIT 声明。
- `iroh` 和 `iroh-relay` 含源自 Tailscale 的代码，另适用 BSD-3-Clause。Copyright (c) 2020 Tailscale Inc & AUTHORS. 两个组件各自的 `LICENSE-BSD3` 全文见随包清单。分发二进制时应同时保留版权声明、许可条件和免责声明。
- 公共中继由 n0 提供，适用独立的[服务条款](https://www.iroh.computer/legal)。[官方部署说明](https://docs.iroh.computer/add-a-relay)将默认公共中继定位为开发和测试用途，转发受限速。生产部署建议采用经认证的共享中继、专用中继或自建中继。连接时可见的网络信息见[隐私说明](PRIVACY.md#哪些操作会联网)。

## 字体、图形与平台资源

- `epaint_default_fonts` 含 Hack、Noto Emoji、Ubuntu Light 和 emoji-icon-font。清单收录 `Hack-Regular.txt`、`OFL.txt`、`UFL.txt` 和图标字体 MIT 声明。系统字体遵循系统及字体提供方条款。
- KoLauncher 标志、像素图标和「山谷信使」皮肤由项目制作。微软标志、游戏名、加载器及平台名称等权利归相应所有者。KoLauncher 独立开发，未获 Mojang 或 Microsoft 官方背书。
- 十张实例封面和十张角色场景底图均在项目自建的 Minecraft: Java Edition 1.20.1 世界中拍摄，使用 Iris Shaders 加载 Complementary Unbound r5.10.1 光影包。启动器内嵌截图的显示、缩略与柔焦版本，不附带游戏客户端、游戏模型与材质文件、拍摄模组或光影包。角色的原版手持物在运行时读取本机 Java 版客户端中的模型和材质，在内存中构建。游戏内容及第三方作品归各自权利人所有。
- Windows 嵌入视频使用 Microsoft Edge WebView2。Rust 绑定的 MIT 声明与 Microsoft 的 [WebView2 SDK 和运行时分发条款](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution) 分开适用。如包含 Visual C++ 运行库，还须遵守 [Microsoft 的再分发条款](https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files)。macOS 的系统框架与 SDK 绑定另见 [objc2 的许可说明](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md)。

## 数据来源与游戏内容

- 中文检索使用 `pinyin` 的拼音表，数据来自 [pinyin-data 0.15.0](https://github.com/mozillazg/pinyin-data/blob/v0.15.0/LICENSE)，适用 MIT 许可。部分网络组件使用 `webpki-roots` 提供的根证书数据，其 CDLA-Permissive-2.0 原文见随包清单。
- 内置 `assets/catalog/` 的游戏及加载器索引源自 Mojang、Fabric、Quilt、Forge、NeoForge 和 [Prism 元数据](https://meta.prismlauncher.org/)。项目资料与图片链接来自 Modrinth、CurseForge 及 [Modpack Index](https://www.modpackindex.com/)。权利归各平台和作者。发布目录快照前须核对再分发与署名条件，尤其是介绍和图片。
- 在线目录和资源还可能使用 FTB、[MCIM](https://www.mcimirror.top/guide/platform/curseforge)、BMCLAPI 和 CFWidget。翻译使用哔哩哔哩 [Index-Translate](https://github.com/bilibili/Index-Translate)。外部内容和服务各自适用提供方的条款。数据流向见 [隐私说明](PRIVACY.md)。
- Minecraft、Java、加载器、LegacyFix、模组、资源包、光影和整合包按需获取。下载权限不代表有权重新发布，分享前应逐项检查各作者的许可。本项目用 Rust 读写 MultiMC 和 Prism Launcher 实例格式。

## 许可补充与源码获取

发行清单中的 crates.io 下载地址指向相应版本的源码归档。`cssparser`、`cssparser-macros`、`dtoa-short`、`option-ext` 和 `selectors` 按 [MPL-2.0](https://www.mozilla.org/MPL/2.0/) 提供源码，可在清单内搜索组件名下载。`selectors` 的许可全文可在同包 `cssparser` 的声明中查阅。

`clipboard-win` 的 [Boost Software License 1.0](https://www.boost.org/LICENSE_1_0.txt) 可在同包 `error-code` 的声明中查阅。[enum-assoc 1.5.0](https://github.com/Eolu/enum-assoc/blob/495d2f25a34ae94f866e91a5538871915d97e82c/Cargo.toml) 声明 MIT OR Apache-2.0，但未随 crate 附带许可文件。该构建组件按 [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0) 使用，全文可在同包 `iroh-metrics` 的 `LICENSE-APACHE` 中查阅。

以下组件的 MIT 版权声明共用下方授权条款。

- [iroh、iroh-base、iroh-dns、iroh-relay](https://github.com/n0-computer/iroh/blob/21eba9a79aacee3542db5ca2e820c8414e36f26f/LICENSE-MIT) — Copyright 2025 N0, INC.
- [netwatch](https://github.com/n0-computer/net-tools/blob/900a2e64d244f21bbf0dfd610506d511fae5a45a/LICENSE-MIT) — Copyright 2023 N0, INC.
- [iroh-metrics-derive](https://github.com/n0-computer/iroh-metrics/blob/a9afb7cd49bb3804fffefec61647993851f9b8c8/LICENSE-MIT)、[n0-error-macros](https://github.com/n0-computer/n0-error/blob/43c4be4c27ad4601b722ad2b97dc85b768756ac9/LICENSE-MIT) — Copyright 2026 N0, INC.
- pinyin、pinyin-data — Copyright (c) 2016 mozillazg
- [egui 及同仓库组件](https://github.com/emilk/egui/blob/44cdd653e2317d300fb8a6c9c36b03f23991e803/LICENSE-MIT) — Copyright (c) 2018-2021 Emil Ernerfeldt <emil.ernerfeldt@gmail.com>
- [profiling](https://github.com/aclysma/profiling/blob/8271551172eb6fa4cba47369aedd93790c623df9/LICENSE-MIT) — Copyright (c) 2020 Philip Degarmo and other contributors
- [webview2-com 及 webview2-com-sys](https://github.com/wravery/webview2-rs/blob/edc2caf886175ccaebe86078c9cfe1ae2a187328/LICENSE)、[webview2-com-macros](https://github.com/wravery/webview2-rs/blob/dffa41a8a46d3f5565eefbff2de57d38d399f158/LICENSE) — Copyright (c) 2021 Bill Avery

> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.

## 维护者复核

在目标系统按锁文件构建后，执行 `python packaging/notices.py <输出文本路径>`。脚本离线汇总并去重许可原文，标出缺少声明或许可标识的组件。发布前请逐平台复核补充声明、新依赖、嵌入资源、SDK 和运行库条款。

升级联机依赖时，请按新版本源码核对上述版权年份、组件名和许可文本。若修改了 MPL-2.0 覆盖的文件，须向接收者提供包含修改的对应源码和获取方式，仅指向未修改的上游归档不足以满足这一要求。
