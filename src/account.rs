//! 离线身份和微软授权。配置只接收 Account，含访问令牌的 Player 既不能序列化，也不实现 Debug。
use crate::{callback::Listener, io, job::Job, locale::tr};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use md5::Md5;
use rand::{RngCore, rngs::OsRng};
use reqwest::blocking::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    sync::Mutex,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

mod credentials;
pub mod profile;

pub use credentials::forget;

const OAUTH: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/";
const MC: &str = "https://api.minecraftservices.com";
const SCOPES: &str = "XboxLive.signin offline_access";

// 本机应用只编入公开的应用程序 ID。浏览器登录的身份校验材料是每次生成的 PKCE 验证串。
pub fn client_id() -> &'static str {
    env!("KO_CLIENT_ID")
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub uuid: String,
    #[serde(default, rename = "clientId")]
    pub client_id: String,
}

#[derive(Clone)]
pub struct Player {
    pub account: Account,
    pub access_token: String,
    pub xuid: String,
}

impl Player {
    /// 昵称可以变更，登录身份由当前应用注册和玩家 UUID 共同确定。
    pub(crate) fn belongs_to(&self, account: &Account) -> bool {
        self.account.client_id == client_id()
            && account.client_id == self.account.client_id
            && account.uuid.eq_ignore_ascii_case(&self.account.uuid)
    }
}

impl Account {
    pub fn offline(&self) -> bool {
        self.client_id.is_empty()
    }

    pub fn local(name: &str) -> Result<Self> {
        // 与 Java 的 UUID.nameUUIDFromBytes 相同，使用区分大小写的 UTF-8 玩家名和版本 3 变体。
        let name = name.trim();
        ensure!(
            valid_name(name),
            tr("玩家名需为 3–16 位英文字母、数字或下划线。")
        );
        let mut digest = Md5::digest(format!("OfflinePlayer:{name}"));
        digest[6] = (digest[6] & 15) | 0x30;
        digest[8] = (digest[8] & 63) | 0x80;
        Ok(Self {
            name: name.to_owned(),
            uuid: hex::encode(digest),
            client_id: String::new(),
        })
    }

    pub fn valid(&self) -> bool {
        // 避免把丢失应用 ID 的在线档案当作同名离线玩家。
        valid_name(&self.name)
            && if self.offline() {
                Self::local(&self.name).is_ok_and(|a| a.uuid == self.uuid)
            } else {
                self.uuid.len() == 32
                    && self.uuid.bytes().all(|b| b.is_ascii_hexdigit())
                    && Uuid::parse_str(&self.client_id).is_ok_and(|id| !id.is_nil())
            }
    }
}

/// 离线角色、正版改名表单和发送请求前的最后一次检查共用同一组字符限制。
pub fn valid_name(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Clone, Copy)]
pub enum Method {
    Browser,
    Device,
    Resume,
}

/// 静默恢复没有可用授权时，由界面提供手动入口，不主动打开浏览器。
#[derive(Debug)]
pub struct AuthorizationRequired;

impl std::fmt::Display for AuthorizationRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("此账号没有可用的微软授权。"))
    }
}

impl std::error::Error for AuthorizationRequired {}

pub enum AuthEvent {
    // 设备授权仅公开 user_code，轮询所用的 device_code 从不离开当前线程。
    Open { url: String, code: String },
    Checking,
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
        .context(tr("登录服务返回的身份资料不完整。"))
}

fn failure(label: &str, status: u16, body: &Value) -> anyhow::Error {
    // 只映射明确的服务错误，不向日志或错误对话框写入原始响应。
    if label == "登录 Minecraft" && status == 403 {
        if body["details"]["reason"] == "ACCOUNT_SUSPENDED" {
            return anyhow!(tr("Minecraft 账户已被暂停使用（HTTP 403）。"));
        }
        if body["errorMessage"].as_str().is_some_and(|s| {
            s.to_ascii_lowercase()
                .starts_with("invalid app registration")
        }) {
            return anyhow!(tr("Minecraft 未接受此应用的注册（HTTP 403），请核对游戏服务 API 授权。"));
        }
        return anyhow!(tr("Minecraft 拒绝登录（HTTP 403），尚未核验游戏许可。"));
    }
    if status == 404 && label == "读取角色" {
        return anyhow!(tr("请先在 minecraft.net 创建 Java 版角色。"));
    }
    if status == 429 {
        return anyhow!(tr("登录请求过于频繁，请稍后重试。"));
    }
    if let Some(codes) = body["error_codes"].as_array() {
        if codes.contains(&json!(50011)) {
            return anyhow!(tr("微软未接受桌面回调地址，请改用设备码登录。"));
        }
        if codes.contains(&json!(700016)) {
            return anyhow!(tr("微软个人账户未识别此应用，请核对客户端 ID 和账户类型。"));
        }
    }
    let why = match body["error"].as_str().unwrap_or("") {
        "authorization_declined" | "access_denied" => "已拒绝微软登录。",
        "expired_token" | "bad_verification_code" => "设备代码已失效，请重新登录。",
        "invalid_grant" | "interaction_required" => "微软授权已失效，请重新登录。",
        "invalid_client" | "unauthorized_client" | "invalid_request" => {
            "微软未允许此应用登录，请检查公共客户端流设置。"
        }
        "invalid_scope" => "应用无法请求 Xbox 权限，请检查微软应用注册。",
        _ => match body["XErr"].as_u64().unwrap_or(0) {
            2148916227 => "Xbox 账户已被限制，请检查账户状态。",
            2148916229 | 2148916238 => "请让监护人在微软家庭设置中检查 Xbox 账户权限。",
            2148916233 => "请先在 xbox.com 创建 Xbox 档案。",
            2148916234 => "请先登录 xbox.com 接受 Xbox 服务条款。",
            2148916235 => "当前地区无法使用 Xbox 服务。",
            2148916236 => "请先在微软账户中完成年龄验证。",
            2148916237 => "已达到家庭设置中的游戏时长限制。",
            _ => return anyhow!("{label}失败（HTTP {status}）。"),
        },
    };
    // 只翻译已匹配出的本地固定提示，不修改上方的操作标识、协议字段或返回值。
    anyhow!("{}", tr(why))
}

struct Session<'a> {
    client: Client,
    job: &'a Job,
    // 只有进入登录界面后才传入通知回调。账号中心的后台刷新不允许自行打开浏览器。
    notify: Option<&'a dyn Fn(AuthEvent)>,
}

impl Session<'_> {
    fn request(&self, req: RequestBuilder, label: &str) -> Result<(u16, Value)> {
        self.request_timed(req, label, Duration::from_secs(30))
    }

    /// 身份交换需要较长超时，资料页的附加查询可单独缩短等待。两者共用响应上限和错误脱敏。
    fn request_timed(
        &self,
        req: RequestBuilder,
        label: &str,
        timeout: Duration,
    ) -> Result<(u16, Value)> {
        self.job.check()?;
        // 认证只与官方端点直连，不使用游戏镜像、Cookie 或下载缓存。限制每阶段大小和时长。
        let response = req
            .timeout(crate::library::network::bounded(timeout))
            .header("Accept", "application/json")
            .header("Cache-Control", "no-store")
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut))
                        .context(format!("{label}超时。"))
                } else {
                    anyhow!("{label}时网络连接失败。")
                }
            })?;
        let status = response.status().as_u16();
        let mut data = Vec::new();
        response
            .take(1024 * 1024 + 1)
            .read_to_end(&mut data)
            // 网络库的底层错误链可能包含请求地址。只对界面和日志提供受控的操作名。
            .map_err(|_| anyhow!("接收{label}响应失败。"))?;
        self.job.check()?;
        ensure!(data.len() <= 1024 * 1024, "{label}响应超过大小限制。");
        let value = serde_json::from_slice::<Value>(&data).unwrap_or(Value::Null);
        ensure!(
            status != 200 || value.is_object(),
            "{label}时收到无效的服务响应。"
        );
        Ok((status, value))
    }

    fn send(&self, req: RequestBuilder, label: &str) -> Result<Value> {
        let (status, body) = self.request(req, label)?;
        if status != 200 {
            return Err(failure(label, status, &body));
        }
        Ok(body)
    }

    fn browser(&self) -> Result<Value> {
        // 静默会话无凭据或授权已失效时立即返回，不绑定端口，也不等待不可见的登录回调。
        let notify = self.notify.context(tr("请先重新登录此微软账号。"))?;
        // state 与 PKCE 验证串独立取样。浏览器只拿到 S256 挑战值和本次随机回环端口。
        let random = || {
            let mut bytes = [0u8; 32];
            OsRng.fill_bytes(&mut bytes);
            URL_SAFE_NO_PAD.encode(bytes)
        };
        let (state, verifier) = (random(), random());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let listener = Listener::bind()?;
        let redirect = listener.redirect();
        let mut url = Url::parse(&format!("{OAUTH}authorize"))?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", client_id()),
            ("scope", SCOPES),
            ("response_type", "code"),
            ("response_mode", "query"),
            ("prompt", "select_account"),
            ("redirect_uri", &redirect),
            ("state", &state),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        self.job.check()?;
        notify(AuthEvent::Open {
            url: url.into(),
            code: String::new(),
        });
        let code = listener.wait(&state, self.job)?;
        notify(AuthEvent::Checking);
        self.send(
            self.client.post(format!("{OAUTH}token")).form(&[
                ("client_id", client_id()),
                ("scope", SCOPES),
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &verifier),
            ]),
            "兑换微软授权码",
        )
    }

    fn device(&self) -> Result<Value> {
        let notify = self.notify.context(tr("请先重新登录此微软账号。"))?;
        // 仅允许微软 HTTPS 验证页，短码可复制，长票据不能通过浏览器地址、界面或日志离开进程。
        let info = self.send(
            self.client
                .post(format!("{OAUTH}devicecode"))
                .form(&[("client_id", client_id()), ("scope", SCOPES)]),
            "申请设备代码",
        )?;
        let uri = Url::parse(field(&info, "verification_uri")?)?;
        let user = field(&info, "user_code")?;
        let device = field(&info, "device_code")?;
        let seconds = |key: &str| {
            info[key]
                .as_u64()
                .or_else(|| info[key].as_str()?.parse().ok())
                .unwrap_or(0)
        };
        let (lifetime, mut interval) = (seconds("expires_in"), seconds("interval"));
        let verification_page = |url: &Url| {
            url.scheme() == "https"
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    url.host_str(),
                    Some("www.microsoft.com" | "microsoft.com" | "login.microsoftonline.com")
                )
                && !url.as_str().contains(device)
                && percent_encoding::percent_decode_str(url.as_str())
                    .decode_utf8()
                    .is_ok_and(|decoded| !decoded.contains(device))
                && !url.query_pairs().any(|(_, v)| v.contains(device))
        };
        ensure!(
            verification_page(&uri)
                && !user.contains(device)
                && (1..=86400).contains(&lifetime)
                && (1..lifetime).contains(&interval),
            tr("微软返回的设备代码或验证地址无效。")
        );
        // 仅采用服务端明确提供且与验证入口同源的预填链接，绝不拼接轮询凭据。
        let uri = info["verification_uri_complete"]
            .as_str()
            .and_then(|value| Url::parse(value).ok())
            .filter(|page| verification_page(page) && page.origin() == uri.origin())
            .unwrap_or(uri);
        let deadline = Instant::now() + Duration::from_secs(lifetime);
        notify(AuthEvent::Open {
            url: uri.into(),
            code: user.to_owned(),
        });
        loop {
            // 单调时钟限制总时长，等待时按小步检查取消，轮询不重叠。
            let next = deadline.min(Instant::now() + Duration::from_secs(interval));
            while Instant::now() < next {
                self.job.check()?;
                std::thread::sleep(
                    next.saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(100)),
                );
            }
            ensure!(Instant::now() < deadline, tr("设备代码已过期，请重新登录。"));
            let request = self.client.post(format!("{OAUTH}token")).form(&[
                ("client_id", client_id()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device),
            ]);
            let (status, data) = match self.request(request, "获取微软授权") {
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) =>
                {
                    interval = (interval * 2).min(lifetime);
                    continue;
                }
                other => other?,
            };
            if status == 200 {
                notify(AuthEvent::Checking);
                return Ok(data);
            }
            match data["error"].as_str() {
                Some("authorization_pending") => continue,
                Some("slow_down") => interval += 5,
                _ => return Err(failure("获取微软授权", status, &data)),
            }
        }
    }

    fn license(&self, access: &str) -> Result<bool> {
        // 每次在线启动重新核验，只有过期的访问令牌才触发续期，断网或无许可均直接阻止启动。
        ensure!(
            !access.is_empty() && access != "0" && !access.contains(char::is_control),
            tr("Minecraft 登录令牌无效。")
        );
        let req = self
            .client
            .get(format!(
                "{MC}/entitlements/license?requestId={}",
                Uuid::new_v4()
            ))
            .bearer_auth(access);
        let (status, body) = self.request(req, "查询游戏许可")?;
        if status == 401 {
            return Ok(false);
        }
        if status != 200 {
            return Err(failure("查询游戏许可", status, &body));
        }
        let items = body["items"]
            .as_array()
            .context(tr("无法读取 Minecraft 游戏许可。"))?;
        ensure!(
            items.iter().any(|v| matches!(
                v["name"].as_str(),
                Some("game_minecraft" | "product_minecraft")
            )),
            tr("此账户没有有效的 Minecraft Java 版许可，请检查购买或订阅状态。")
        );
        Ok(true)
    }

    fn exchange(&self, token: &Value) -> Result<(Player, Value)> {
        // 先取得 Xbox 用户票据，再分别请求 XUID 与 Minecraft 接受的 XSTS 票据。
        let xbox = self.send(
            self.client
                .post("https://user.auth.xboxlive.com/user/authenticate")
                .header("x-xbl-contract-version", "1")
                .json(&json!({
                    "Properties":{"AuthMethod":"RPS","SiteName":"user.auth.xboxlive.com",
                        "RpsTicket":format!("d={}",field(token,"access_token")?)},
                    "RelyingParty":"http://auth.xboxlive.com","TokenType":"JWT"
                })),
            "登录 Xbox",
        )?;
        let hash = field(&xbox["DisplayClaims"]["xui"][0], "uhs")?;
        let user = field(&xbox, "Token")?;
        let xsts = |party: &str| -> Result<Value> {
            let v=self.send(self.client.post("https://xsts.auth.xboxlive.com/xsts/authorize")
                .header("x-xbl-contract-version","1").json(&json!({
                    "Properties":{"SandboxId":"RETAIL","UserTokens":[user]},"RelyingParty":party,"TokenType":"JWT"
                })),"获取 Xbox 授权")?;
            ensure!(
                field(&v["DisplayClaims"]["xui"][0], "uhs")? == hash,
                tr("Xbox 授权信息不一致。")
            );
            field(&v, "Token")?;
            Ok(v)
        };
        let identity = xsts("http://xboxlive.com")?;
        let xuid = field(&identity["DisplayClaims"]["xui"][0], "xid")?;
        ensure!(
            xuid.parse::<u64>().is_ok_and(|id| id != 0),
            tr("Xbox 未返回有效的玩家 ID。")
        );
        let game = xsts("rp://api.minecraftservices.com/")?;
        let login=self.send(self.client.post(format!("{MC}/launcher/login")).json(&json!({
            "xtoken":format!("XBL3.0 x={hash};{}",field(&game,"Token")?),"platform":"PC_LAUNCHER"
        })),"登录 Minecraft")?;
        // 许可和玩家资料必须来自同一个游戏令牌，只有两者都通过才向主窗口交付会话。
        let access = field(&login, "access_token")?;
        ensure!(self.license(access)?, tr("游戏令牌已过期，请重新登录。"));
        let profile = self.send(
            self.client
                .get(format!("{MC}/minecraft/profile"))
                .bearer_auth(access),
            "读取角色",
        )?;
        let account = Account {
            name: field(&profile, "name")?.into(),
            uuid: field(&profile, "id")?.to_lowercase(),
            client_id: client_id().into(),
        };
        ensure!(account.valid(), tr("Minecraft 返回的玩家档案不完整。"));
        // 换票时已经读取了最新正版资料，衣柜可以直接使用，避免重复发送一次档案请求。
        Ok((
            Player {
                account,
                access_token: access.to_owned(),
                xuid: xuid.to_owned(),
            },
            profile,
        ))
    }
}

pub struct Authorized {
    pub player: Player,
    pub warning: Option<&'static str>,
    profile: Option<Value>,
}

fn authorized(
    player: Player,
    profile: Option<Value>,
    refresh: Option<&str>,
    job: &Job,
) -> Result<Authorized> {
    let persisted = credentials::save(&player.account, refresh, job)?;
    Ok(Authorized {
        player,
        warning: (!persisted).then_some(credentials::WARNING),
        profile,
    })
}

pub fn authenticate(
    method: Method,
    expected: Option<Account>,
    cached: Option<Player>,
    notify: impl Fn(AuthEvent),
    job: &Job,
) -> Result<Authorized> {
    let session = Session {
        client: io::client()?,
        job,
        notify: Some(&notify),
    };
    authorize(&session, method, expected, cached)
}

/// 登录界面与账号中心复用同一个凭据续期入口，只有实际换票时才附带刚读取的角色资料。
fn authorize(
    session: &Session<'_>,
    method: Method,
    expected: Option<Account>,
    cached: Option<Player>,
) -> Result<Authorized> {
    session.job.check()?;
    if matches!(method, Method::Resume) {
        let selected = expected.as_ref().context(tr("启动时未指定微软玩家。"))?;
        ensure!(
            selected.valid() && !selected.offline(),
            tr("微软玩家资料无效。")
        );
        if let Some(player) = cached.filter(|p| p.belongs_to(selected))
            && session.license(&player.access_token)?
        {
            // 许可仍有效时也重试之前未能持久化的刷新凭据。
            return authorized(player, None, None, session.job);
        }
        if selected.client_id.eq_ignore_ascii_case(client_id()) {
            // 启动与账号中心的续期串行，后到的任务读取最新凭据。等待浏览器时释放锁。
            static REFRESH: Mutex<()> = Mutex::new(());
            let _guard = REFRESH.lock().expect("微软续期锁异常");
            session.job.check()?;
            if let Some(secret) = credentials::load(selected)? {
                let (status, data) = session.request(
                    session.client.post(format!("{OAUTH}token")).form(&[
                        ("client_id", client_id()),
                        ("scope", SCOPES),
                        ("grant_type", "refresh_token"),
                        ("refresh_token", &secret),
                    ]),
                    "刷新微软授权",
                )?;
                if let Some(token) = refresh_response(status, data)? {
                    return finish(session, Some(selected), &token, Some(&secret));
                }
            }
        }
    }
    let token = match method {
        Method::Device => session.device()?,
        Method::Browser => session.browser()?,
        Method::Resume => return Err(AuthorizationRequired.into()),
    };
    finish(session, expected.as_ref(), &token, None)
}

fn refresh_response(status: u16, data: Value) -> Result<Option<Value>> {
    match (status, data["error"].as_str()) {
        (200, _) => Ok(Some(data)),
        (400 | 401, Some("invalid_grant" | "interaction_required")) => Ok(None),
        _ => Err(failure("刷新微软授权", status, &data)),
    }
}

fn finish(
    session: &Session<'_>,
    expected: Option<&Account>,
    token: &Value,
    previous: Option<&str>,
) -> Result<Authorized> {
    // 交互式授权需要完整的刷新凭据。静默刷新没有轮换时，继续保留同一玩家原来的刷新令牌。
    let refresh = refresh_token(token, previous)?;
    let (player, profile) = session.exchange(token)?;
    ensure!(
        expected.is_none_or(|a| a.uuid.eq_ignore_ascii_case(&player.account.uuid)),
        tr("登录的玩家不一致，请返回后添加新账号。")
    );
    authorized(player, Some(profile), Some(refresh), session.job)
}

fn refresh_token<'a>(token: &'a Value, previous: Option<&'a str>) -> Result<&'a str> {
    token["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
        .or(previous)
        .context(tr("微软未返回完整授权，请重新登录。"))
}

#[test]
fn refresh_uses_rotation_and_only_reauthorizes_on_explicit_expiry() -> Result<()> {
    let old = Some("previous");
    let data = refresh_response(200, json!({"refresh_token": "rotated"}))?.unwrap();
    assert_eq!(refresh_token(&data, old)?, "rotated");
    assert_eq!(refresh_token(&json!({}), old)?, "previous");
    assert!(refresh_token(&json!({}), None).is_err());
    for reason in ["invalid_grant", "interaction_required"] {
        assert!(refresh_response(400, json!({"error": reason}))?.is_none());
    }
    for status in [429, 500, 503] {
        assert!(refresh_response(status, json!({"error":"invalid_grant"})).is_err());
    }
    Ok(())
}

#[test]
fn resume_never_opens_browser_when_authorization_unavailable() {
    let account = Account {
        name: "Test_User".into(),
        uuid: Uuid::new_v4().simple().to_string(),
        client_id: Uuid::new_v4().to_string(),
    };
    let job = Job::new(&egui::Context::default(), "验证账号");
    let result = authenticate(
        Method::Resume,
        Some(account),
        None,
        |_| panic!("自动恢复不应触发交互登录"),
        &job,
    );
    assert!(result.is_err_and(|error| error.is::<AuthorizationRequired>()));
}
