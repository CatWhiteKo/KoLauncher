# KoLauncher 的 CurseForge 服务

Cloudflare Worker 为桌面端查询 Minecraft 目录，并在获得授权后鉴权转发指定文件。玩家只需要安装启动器。项目密钥仅存在 Cloudflare Secret 中，客户端没有填写密钥的入口。

## 启用前

1. 按 [CurseForge 申请说明](https://support.curseforge.com/support/solutions/articles/9000208346-about-the-curseforge-api-and-how-to-apply-for-a-key) 为 [KoLauncher](https://github.com/CatWhiteKo/KoLauncher) 申请项目密钥。向官方说明桌面端、Worker 运行位置和用户标识、预计用量、目录查询、CDN 流式转发、客户端内容复用与实例记录。确认获批范围覆盖实际架构。请核对[第三方 API 条款](https://support.curseforge.com/support/solutions/articles/9000207405-curseforge-3rd-party-api-terms-and-conditions)，特别是代理、身份识别、密钥使用及保存 API 数据的限制。
2. [wrangler.jsonc](wrangler.jsonc) 中的 `CF_FILE_RELAY` 初始为字符串 `"false"`。仅目录查询获批时保持关闭。此时没有下载票据，文件端点返回 503。只有官方明确允许该项目通过 Worker 转发文件，才将值改为 `"true"` 后部署。[官方 CDN 鉴权说明](https://blog.curseforge.com/introducing-api-key-authentication-for-curseforge-file-downloads/)列出了文件鉴权所需的请求头。
3. 在 Cloudflare 账号内确认限流命名空间未被其他服务占用，并按获批额度设置。初始策略每分钟按连接地址限制 180 次目录请求、600 次文件请求，按单个边缘节点限制 600 次上游 API 调用、2400 次 CDN 请求（含跳转）。[Workers 限流](https://developers.cloudflare.com/workers/runtime-apis/bindings/rate-limit/)按边缘节点计数。接口对玩家公开，票据在有效期内可以重用，公开发布前应配置用量告警和滥用防护。
4. 密钥只用 [Cloudflare Secret](https://developers.cloudflare.com/workers/configuration/secrets/) 保存。不要把它发到聊天、写入客户端或 CMake、提交到仓库或填入 Worker 的普通变量。仓库未配置生产账号、域名或项目密钥。

## 本地构建

[请求入口](src/lib.rs)、[目录校验](src/contract.rs) 和 [文件转发](src/relay.rs) 由 Rust 实现。此目录有独立的 `Cargo.toml` 和锁文件。使用稳定版 Rust、目标 `wasm32-unknown-unknown` 和 `worker-build` 0.9.0。在仓库根目录执行以下命令，不需要登录 Cloudflare 或提供密钥。

```bash
rustup target add wasm32-unknown-unknown
cargo install worker-build --version 0.9.0 --locked
cd server/curseforge
worker-build --release --no-opt -- --locked
```

工具生成 `build/index_bg.wasm` 和入口 `build/index.js`。JavaScript 仅用于加载 Wasm，由工具链生成。构建目录不提交。需要预装绑定工具时使用与锁文件一致的 `wasm-bindgen-cli`，并将 `WASM_BINDGEN_BIN` 指向该可执行文件。当前 Windows 工作区的两项工具均在 `build-windows/worker-tools/bin` 下。

[Wrangler 配置](wrangler.jsonc) 使用同一构建命令。在独立的本地环境中可使用 `npx wrangler@4.173.1 dev --local`。没有必要绑定时，`/healthz` 会返回 503。真实目录查询需要项目密钥，调试时同样不要把它编入桌面端。

## 部署和换钥

在项目根目录进入 `server/curseforge`。以下命令用于获得授权后的正式部署，实际执行会发布 Worker。首次部署将 `KO_WORKER_SECRETS_JSON` 设为仓库外受保护的 JSON 文件路径。文件只包含名为 `CURSEFORGE_API_KEY` 的字符串字段。使用 JSON 可以保留密钥中的美元符号。

```bash
cd server/curseforge
npx wrangler@4.173.1 login
npx wrangler@4.173.1 deploy --secrets-file "${KO_WORKER_SECRETS_JSON:?请指定密钥文件路径}"
```

后续轮换只需在此目录执行 `npx wrangler@4.173.1 secret put CURSEFORGE_API_KEY`，在交互提示中输入新值。该操作会立即发布新版本。公开地址不变时客户端无需重编译。

## 连接桌面端

将部署得到的 **HTTPS 根地址** 赋给维护者环境变量 `KO_CURSEFORGE_PROXY_URL`。只包含协议、主机和可选端口，路径由程序添加。先检查 `GET /healthz`。响应中的 `ready` 表示密钥格式和所需限流绑定就绪，`fileRelay` 表示本地文件转发开关可用。健康检查不访问上游。部署后仍需用获批项目测试实际搜索和下载。

在项目根目录的 Windows Git Bash 中执行以下命令，即可把公开地址编入启动器。普通玩家无需配置环境变量。

```bash
export PATH="$PWD/build-windows/ucrt64/bin:$PATH"
cmake -S . -B build-windows/native -DKO_CURSEFORGE_PROXY_URL="${KO_CURSEFORGE_PROXY_URL:?请指定 Worker 根地址}"
cmake --build build-windows/native --parallel
```

其他平台可在其 CMake 配置步骤传入同名选项。macOS 手动工作流读取同名仓库变量。已编入的地址优先且固定。没有内置地址时，开发者可以用同名进程环境变量联调，明文 HTTP 仅接受 `127.0.0.1` 和 `[::1]`。未设置地址时，客户端保留官网入口与本地导入，FTB 自有地址不受影响。

## 接口和故障定位

客户端以 JSON 向 `/v1/curseforge/` 下的六个操作发送 POST 请求，正文上限 4 KiB。前四个操作返回 `data` 数组及可选的 `pagination.totalCount`。参数定义见 [查询契约](src/contract.rs)，上游字段参考 [CurseForge REST API](https://docs.curseforge.com/rest-api/)。

| 操作 | 参数 | 用途 |
| --- | --- | --- |
| `search` | `classId`、`sortField`、`index`、`pageSize`，可加搜索词、游戏版本和加载器 | 按分类搜索，游戏固定为 Minecraft |
| `versions` | `projectId`、`index`、`pageSize`，可加游戏版本和加载器 | 选择具体文件、解析必需依赖 |
| `projects` | `modIds`，最多 50 个 | 核对游戏、项目分类和分发许可 |
| `files` | `fileIds`，最多 50 个 | 按整合包或 FTB 清单精确查询 |
| `description` | `projectId` | 读取当前项目的作者介绍和截图 |
| `download` | `projectId`、`fileId`、`sha1`、`size`、`ticket` | 检查短期票据并返回 `application/octet-stream` |

### 项目介绍

`description` 只接收单个正整数项目编号。Worker 先从项目详情核对 Minecraft 和支持的分类，再调用 [Get Mod Description](https://docs.curseforge.com/rest-api/#get-mod-description)。两次查询共用 18 秒时限，分别消耗一次上游配额。该操作不依赖文件转发开关。

返回的 `data` 对象包含 `projectId`、`gameId`、`classId`、`body` 和 `screenshots`。正文最多 512 KiB，截图仅保留前 24 项中通过验证的 ForgeCDN 图片。客户端将 HTML 当作静态数据排版，核对归属后再加载受支持的图片。正文或图片失败不阻塞版本查询。

### 文件处理

目录每页最多 30 条，分页终点不超过 10000。Worker 先核对文件所属游戏、项目分发许可、文件状态、大小、SHA-1 和官方 API 实际返回的下载地址。只有获准转发的文件才包含 `downloadTicket`。文件地址不会作为字段发给客户端。[作者禁止第三方分发](https://support.curseforge.com/support/solutions/articles/9000207877)时不会签发票据，也不会尝试拼接地址。

[文件转发模块](src/relay.rs) 通过 HKDF 派生独立票据密钥，使用 AES-GCM 将授权地址和十分钟有效期绑定到精确的项目、版本、摘要及字节数。下载接口拒绝任意 URL、自定义请求头和未知字段。更换密钥后旧票据失效，启动器会重新查询一次相同文件，核对文件身份后再下载。

Worker 只向 `api.curseforge.com` 和 `edge.forgecdn.net` 发送 `x-api-key`。CDN 跳转限于同一文件的官方 HTTPS 主机，其他主机不携带密钥。文件上限 2 GiB，按块读取并检查长度，客户端断开或连续等待文件数据超过 45 秒时中止。响应禁用缓存，Worker 不持久化上游元数据或文件。客户端流式写入临时文件，核对字节数和 SHA-1 后才提交。本机已下载内容可按摘要复用，FTB 清单如有 SHA-256 或 SHA-512，写入实例时也会验证。

没有分发票据时，启动器可向 Modrinth 仅提交文件 SHA-1，检查该平台公开的同一份附件。余下文件由玩家在原站下载并在本机匹配。游戏账户、玩家选取的本地文件和目录不会上传给 Worker。

### 状态码

- **400 / 413 / 415** 表示字段、请求大小或内容类型有误。
- **403 / 404** 可能是文件受限或已移除。文件端点只在已有可核验元数据时进入同文件匹配或手动补齐。
- **410** 表示票据已过期或验证失败，客户端只刷新一次。
- **429** 表示达到限流阈值。文件请求的 `Retry-After` 在 1 到 60 秒内时，启动器暂停发起新传输，倒计时后仅恢复未完成项。每个文件最多自动等待一次，等候期间可以取消。
- **503** 表示文件转发未启用、绑定缺失、密钥不可用或上游拒绝授权。先查健康检查，再核对项目授权。
- **502 / 504** 表示上游格式异常、重定向、连接故障或超时。错误正文不会回传给客户端。
