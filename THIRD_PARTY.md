# KoLauncher 第三方组件与许可

正式分发包中的 `THIRD_PARTY_NOTICES.txt` 按平台列出 Cargo 依赖、版本、对应源码、许可标识和本地可取得的声明原文。下表覆盖项目在所有平台的直接依赖，包含构建工具。不同系统编入的组件有所不同，具体版本以 `Cargo.lock` 和发行清单为准。

## 直接 Rust 依赖

许可表达式来自 crate 自身的发布元数据。`OR` 表示可选其中一项，`AND` 表示各项均适用。下表合并了顺序相反的等价表达式，将历史写法 `Unlicense/MIT` 展示为 `Unlicense OR MIT`。

| 许可 | crate |
| --- | --- |
| MIT OR Apache-2.0 | anyhow、arboard、base64、crc32fast、dirs、eframe、egui、egui-winit、flate2、futures-util、hex、image、keyring、libc、md-5、percent-encoding、png、rand、rayon、regex、reqwest、resvg、semver、serde、serde_json、sha1、sha2、simd_cesu8、tar、tempfile、toml、url、uuid、wgpu、windows、windows-sys、x11rb |
| MIT | open、pulldown-cmark、quick-xml、rfd、tokio、trash、webview2-com、winreg、winresource、zip |
| Apache-2.0 | winit |
| Apache-2.0 AND ISC | ring，另见随附的 BoringSSL 等来源声明 |
| ISC | ego-tree、scraper |
| Unlicense OR MIT | jiff、walkdir |
| (MIT OR Apache-2.0) AND Unicode-3.0 | unicode-normalization |

## 字体、图形与平台资源

- `epaint_default_fonts` 含 Hack、Noto Emoji、Ubuntu Light 和 emoji-icon-font。清单另收录其 `Hack-Regular.txt`、`OFL.txt`、`UFL.txt` 和图标字体 MIT 声明。本机读取的系统字体仍受系统及字体提供方条款约束。
- KoLauncher 标志、界面图标和「山谷信使」皮肤由项目制作。山谷和飞艇插画由 AI 生成。微软标志、游戏名、加载器及平台名称等权利归相应所有者。KoLauncher 独立开发，未获 Mojang 或 Microsoft 官方背书。
- Windows 嵌入视频使用 Microsoft Edge WebView2。Rust 绑定的 MIT 声明与 Microsoft 的 [WebView2 SDK 和运行时分发条款](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution) 分开适用。如包含 Visual C++ 运行库，还须遵守 [Microsoft 的再分发条款](https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files)。macOS 的系统框架与 SDK 绑定另见 [objc2 的许可说明](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md)。

## 数据来源与游戏内容

- 内置 `assets/catalog/` 的游戏及加载器索引源自 Mojang、Fabric、Quilt、Forge、NeoForge 和 [Prism 元数据](https://meta.prismlauncher.org/)。项目列表、名称、简介、版本与图片链接等来自 Modrinth、CurseForge 及 [Modpack Index](https://www.modpackindex.com/)。展示数据的权利归各平台和内容作者。发布前须核对目录快照的再分发与署名条件，尤其是项目介绍及第三方图片。
- 在线目录和资源还可能使用 FTB、[MCIM](https://www.mcimirror.top/guide/platform/curseforge)、BMCLAPI 和 CFWidget。翻译使用哔哩哔哩 [Index-Translate](https://github.com/bilibili/Index-Translate)。外部内容和服务各自适用提供方的条款。数据流向见 [隐私说明](PRIVACY.md)。
- Minecraft、Java、加载器、LegacyFix、模组、资源包、光影和整合包按需获取。下载权限不代表有权重新发布，分享前应逐项检查各作者的许可。MultiMC 和 Prism Launcher 实例格式由本项目使用 Rust 读写，早期 MultiMC C++ 桥接代码已移除。

## 许可补充与源码获取

发行清单中的 crates.io 下载地址指向相应版本的源码归档。涉及 MPL-2.0 的组件可据此获取源代码，许可见 [Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/)。例如 `selectors` 的许可文本也可在同包 `cssparser` 的声明中查阅。`clipboard-win` 声明的 [Boost Software License 1.0](https://www.boost.org/LICENSE_1_0.txt) 可在同包 `error-code` 的声明中查阅。

以下上游采用 MIT 许可，其 crate 可能未附根目录的许可文件。这里保留对应版权行和共用的 MIT 授权文本。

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

在目标系统上按锁文件原生编译后执行 `python packaging/notices.py <输出文本路径>`。脚本离线读取本机 Cargo 依赖，按组件关联并去重附带的许可原文。它会列出缺少声明文件或许可标识的组件。请在发布前对照各平台清单核对上述补充声明，并复查新增依赖、嵌入资源、SDK 和运行库的适用条款。此清单不授予 KoLauncher 自身源代码的使用许可。
