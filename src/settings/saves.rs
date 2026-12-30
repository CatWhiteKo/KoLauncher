//! 世界和服务器使用游戏原本的数据文件，不在启动器配置中维护第二份列表。
pub(super) mod archive;
mod datapacks;
mod nbt;
mod servers;
mod quick;
pub(crate) use quick::Quick;
use crate::locale::tr;
mod worlds;
pub(super) use worlds::{Catalog, Edits};
pub(crate) use worlds::{RecentWorld, downgrade_risks, recent_worlds};
pub(crate) use worlds::timeline::continuity;
pub(super) use worlds::timeline::sync_identity;

/// 初次检查和玩家的启动前命令执行后共用。同步工具可能保留目录名、替换世界内容。
pub(crate) fn protect_for_launch(root: &Path, item: &Instance, job: &Job) -> Result<()> {
    // 不用上一次的世界列表判断保护范围；先确认这仍是启动时选定的实例。
    job.check()?;
    ensure!(item.read_target(root)? == *item, "实例已变化，请刷新后重试。");
    // 确认不是目录联接后再检测写权限；首次启动尚未创建游戏目录时只测试实例目录。
    let game = item.game_dir();
    let destination = if game.try_exists()? { &game } else { &item.path };
    io::space::require(destination, 1)?;
    tempfile::tempfile_in(destination).context("无法写入游戏目录，请检查磁盘和访问权限。")?;
    let risks = downgrade_risks(root, item, &item.version, job)?;
    if !risks.is_empty() {
        // 比较已有保护快照的完整内容，存档没有变化时不重复写入备份。
        let worlds = risks.iter().map(|risk| (risk.dir.as_path(), risk.identity));
        crate::library::history::protect_worlds(root, item, worlds, job)
            .context("无法完成存档保护备份，已停止启动。")?;
    }
    job.check()?;
    Ok(())
}

/// 由退出任务在游戏进程释放存档后调用，独立于整实例快照开关。
pub(crate) fn auto_backup(root: &Path, item: &Instance, job: &Job) -> Result<Vec<String>> {
    // 退出收尾可能晚于目录置换。仅凭路径不能取得新实例的自动备份、旧记录轮换权限。
    let _guard = guard(item)?;
    ensure!(item.read_target(root)? == *item, "实例身份已变化，已停止世界自动备份。");
    worlds::timeline::auto_backup(&item.game_dir(), job)
}

use super::widgets;
use crate::{
    design::{
        AMBER, CORNER_RADIUS, DIVIDER, ERROR, HOVER, MINT, MUTED, TEXT, Tone, btn, centered, glyph,
        hit, line, rect, row_highlight, search,
    },
    io,
    job::{Job, Task},
    library::{Instance, identify_directory},
};
use anyhow::{Context as _, Result, ensure};
use egui::*;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// 跨设备同步只接受可读取的世界，复用同一套 NBT 解码与解压上限。
pub(super) fn validate_world(path: &Path) -> Result<()> {
    worlds::metadata(path).map(|_| ())
}

/// 世界行只交出本轮扫描的身份，真正的读取和复制留给开服后台任务。
#[derive(Clone)]
pub(crate) struct ServerWorld {
    pub(super) dir: PathBuf,
    pub(super) identity: crate::library::DirectoryId,
    pub(super) fingerprint: [u8; 32],
    pub(super) title: String,
}

impl ServerWorld {
    /// 世界列表和设置容器在同一帧交接一次；临时数据既不序列化，也不进入快速启动参数。
    fn request(self, ctx: &Context, item: &Instance) {
        ctx.data_mut(|data| {
            data.insert_temp(Id::new("host-instance-world"), Some((item.clone(), self)));
        });
    }

    pub(super) fn take(ctx: &Context) -> Option<(Instance, Self)> {
        ctx.data_mut(|data| data.remove_temp::<Option<(Instance, Self)>>(Id::new("host-instance-world")))
            .flatten()
    }
}

/// 服务端复制、实例环境替换和同步复用存档模块的进程内占位及 Java 字节锁。
/// 只持有已有锁，源世界没有锁时绝不新建；提交前再检查是否有游戏刚刚打开世界。
pub(crate) struct ServerSession(Option<datapacks::Session>);

impl ServerSession {
    pub(crate) fn open(world: &Path) -> Result<Self> {
        Ok(Self(datapacks::Session::existing(world)?))
    }

    pub(crate) fn check(&self, world: &Path) -> Result<()> {
        if let Some(session) = &self.0 {
            return session.check(world);
        }
        ensure!(!exists(&world.join("session.lock"), false)?, "复制期间世界已被打开。");
        Ok(())
    }
}

/// 两种玩家来源都只认可存档指定的 UUID，不把当前登录的账号映射到已有背包。
pub(super) enum ServerPlayer {
    Embedded(uuid::Uuid, Vec<u8>),
    Separate(uuid::Uuid),
}

/// 单人引用与玩家档用同一套 UUID 解码规则。整数数组必须恰好包含四个大端整数。
fn server_uuid(raw: nbt::Tag<'_>) -> Result<uuid::Uuid> {
    let id = if raw.kind() == 11 {
        uuid::Uuid::from_slice(raw.map_array(11)?)?
    } else {
        uuid::Uuid::parse_str(&raw.text()?)?
    };
    ensure!(!id.is_nil(), "玩家 UUID 无效。");
    Ok(id)
}

/// 只认玩家根复合标签中的身份；缺少、重复或同时存在两套标识时不推测背包归属。
fn server_player_id(player: nbt::Tag<'_>) -> Result<uuid::Uuid> {
    match player.map_fields(["UUID", "uuid"])? {
        [Some(raw), None] | [None, Some(raw)] => server_uuid(raw),
        _ => anyhow::bail!("玩家档缺少唯一的 UUID。"),
    }
}

/// 入口已限制磁盘和解压大小，这里再校验完整 NBT 边界及独立档与文件名的对应关系。
pub(super) fn validate_server_player(bytes: &[u8], expected: uuid::Uuid) -> Result<()> {
    let player = nbt::Tag::root(bytes)?;
    ensure!(server_player_id(player)? == expected, "独立玩家档身份与文件名不符。");
    Ok(())
}

/// 只改内存副本。两种来源同时出现时一并交给转服流程，不能在这里悄悄丢弃内嵌记录。
pub(super) fn server_level(bytes: &[u8], players: bool) -> Result<(Vec<u8>, Vec<ServerPlayer>)> {
    let root = nbt::Tag::root(bytes)?;
    let data = root.get("Data")?.context("存档缺少 Data 标签。")?;
    let [embedded, separate] = data.map_fields(["Player", "singleplayer_uuid"])?;
    let mut sources = Vec::new();
    if embedded.is_none() && separate.is_none() {
        return Ok((bytes.to_vec(), sources));
    }
    // 不带玩家时不解析私人字段。保留时只把原复合载荷加上独立根头，未知模组字段原样保留。
    if players && let Some(player) = embedded {
        let id = server_player_id(player)?;
        let mut record = vec![10, 0, 0];
        record.extend_from_slice(player.payload());
        sources.push(ServerPlayer::Embedded(id, record));
    }
    // 独立引用指定实际存储布局和必须存在的玩家，不以登录账号或目录中的第一个文件代替。
    if players && let Some(raw) = separate {
        sources.push(ServerPlayer::Separate(server_uuid(raw)?));
    }
    // 所有模式均移除单人专用字段；选中的记录只写往新服的独立玩家目录。
    let cleaned = data.rewrite(&[("Player", None), ("singleplayer_uuid", None)])?;
    let payload = root.rewrite(&[("Data", Some((10, &cleaned)))])?;
    Ok((nbt::with_root(bytes, &payload)?, sources))
}

/// 与世界元数据读取保持相同的 32 MiB 上限，磁盘文件和解压结果分别限长。
fn read_world_dat(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;

    // 先校验普通文件和实际读取长度。未压缩的 NBT 可以直接交给根标签解析器。
    const LIMIT: u64 = 32 * 1024 * 1024;
    let raw = io::read_limited(path, LIMIT)
        .with_context(|| format!("无法读取 {}。", path.display()))?;
    if !raw.starts_with(&[0x1f, 0x8b]) {
        return Ok(raw);
    }

    // 多读取一个字节区分刚好达到上限与超限，避免把截断的载荷当作完整存档。
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(raw.as_slice())
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("无法解压 {}。", path.display()))?;
    ensure!(bytes.len() as u64 <= LIMIT, "解压后的存档数据过大。");
    Ok(bytes)
}

/// 从实际存档结构选择规则来源，不根据启动入口的版本推测世界是否已升级。
pub(super) fn world_game_rules(world: &Path) -> Result<std::collections::HashMap<String, String>> {
    // 在整个读取期间持有世界目录句柄，拒绝目录联接和符号链接。
    let _world = identify_directory(world).context("无法打开服务端世界目录。")?;
    {
        // 一次遍历定位两种内嵌规则表。若两者并存，拒绝自行选择或混合不同来源。
        let bytes = read_world_dat(&world.join("level.dat"))?;
        let data = nbt::Tag::root(&bytes)?
            .get("Data")?
            .context("存档缺少 Data 标签。")?;
        match data.map_fields(["GameRules", "game_rules"])? {
            [Some(rules), None] => return rules.game_rules(false),
            [None, Some(rules)] => return rules.game_rules(true),
            [Some(_), Some(_)] => anyhow::bail!("存档同时包含两种游戏规则表。"),
            [None, None] => {}
        }
    }

    // 26.1 将规则拆到独立文件。只有内嵌表缺失时才逐级打开子目录，损坏的表直接报错。
    let data = world.join("data");
    let _data = identify_directory(&data).context("存档缺少可读取的规则数据目录。")?;
    let namespace = data.join("minecraft");
    let _namespace = identify_directory(&namespace).context("无法打开存档的 data/minecraft 目录。")?;
    let bytes = read_world_dat(&namespace.join("game_rules.dat"))?;
    nbt::Tag::root(&bytes)?
        .get("data")?
        .context("game_rules.dat 缺少 data 标签。")?
        .game_rules(true)
}

/// 两页各自持有查询、滚动位置和后台任务，不跨实例复用选择或图标。
#[derive(Default)]
pub(super) struct Saves {
    worlds: worlds::Worlds,
    servers: servers::Servers,
}

impl Saves {
    // 草稿尚未启动写盘任务，不能仅根据工作台是否忙碌决定能否退出。
    pub(super) fn pending_blocks(&self) -> bool {
        self.worlds.pending_blocks()
    }

    // 设置窗口完成本帧编辑后，主窗口接收一次性的目标并负责完整启动流程。
    pub(super) fn take_quick(&mut self)->Option<Quick>{self.worlds.quick.take().or_else(||self.servers.quick.take())}
    pub(super) fn worlds(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
        edits: &mut Edits,
    ) -> Result<()> {
        self.worlds.show(ui, area, item, busy, edits)
    }
    pub(super) fn servers(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        self.servers.show(ui, area, item, busy)
    }
}

/// 读写前重新核对打开时的实例身份，在整个操作内持有上级目录句柄。
pub(super) fn guard(item: &Instance) -> Result<(fs::File, fs::File, fs::File)> {
    let (base, instance) = item.cover_guard()?;
    let (game, _) = identify_directory(&item.game_dir())?;
    Ok((base, instance, game))
}

/// 缺失可以是首次运行，拒绝把符号链接、无权限或损坏的文件视为新数据。
pub(super) fn exists(path: &Path, dir: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                io::regular(&meta) && if dir { meta.is_dir() } else { meta.is_file() },
                "路径不是普通{}，请检查 {}。",
                if dir { "目录" } else { "文件" },
                path.display()
            );
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// 搜索框和右侧操作列按可用宽度分配。滚动列表单独裁切，不会遮住工具栏。
fn bar(ui: &mut Ui, area: Rect, query: &mut String, hint: &'static str, buttons: usize) -> (Rect, Rect) {
    let top = rect(area.left(), area.top() + 8., area.width(), 34.);
    let mut field = top;
    field.max.x -= (buttons as f32) * 40. + 8.;
    // 固定原文只作控件标识，切换语言不会重建输入框或改变玩家的查询。
    search(ui, field, hint, query, tr(hint));
    ui.painter().hline(
        area.x_range(),
        top.bottom() + 9.,
        Stroke::new(1.0_f32, DIVIDER),
    );
    let mut body = area;
    body.min.y = top.bottom() + 12.;
    (top, body)
}

/// 便于每行按照相同的右对齐网格安排管理操作，点击目标与文本区域互不重叠。
fn tool(ui: &mut Ui, row: Rect, column: usize, icon: &str, tip: &str, enabled: bool) -> bool {
    let center = row.right_center() - vec2(17. + column as f32 * 40., 0.);
    widgets::tool(ui, centered(center, 34.), icon, tip, Tone::Tab, enabled)
}

fn empty(ui: &Ui, area: Rect, icon: &str, caption: &str) {
    glyph(
        ui,
        icon,
        centered(area.center() - vec2(0., 19.), 34.),
        MUTED,
    );
    line(
        ui,
        rect(area.left(), area.center().y + 8., area.width(), 26.),
        caption,
        14.,
        false,
        MUTED,
        Align::Center,
    );
}

/// 首页和列表共用 PNG 校验、解码上限和缩略尺寸；后台只返回像素，不创建界面纹理。
fn decode_icon(data: &[u8]) -> Option<ColorImage> {
    // 不接受仅改了扩展名的其他图片格式，损坏或超限的图标不影响条目本身。
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let img = io::decode_image(data, true).ok()?.thumbnail(80, 80).to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, &img))
}

/// 图片不可信。只解码可见行的有限大小 PNG，源图异常时仍能管理该条目。
#[derive(Default)]
struct Picture {
    texture: Option<TextureHandle>,
    tried: bool,
}
impl Picture {
    fn show(
        &mut self,
        ui: &Ui,
        area: Rect,
        fallback: &str,
        bytes: impl FnOnce() -> Option<Vec<u8>>,
    ) {
        if !self.tried {
            self.tried = true;
            if let Some(image) = bytes().as_deref().and_then(decode_icon) {
                self.texture = Some(ui.ctx().load_texture(
                    "列表图标",
                    image,
                    TextureOptions::NEAREST,
                ));
            }
        }
        if let Some(handle) = &self.texture {
            // 世界与服务器图标沿用实例列表的裁切尺寸，保留原纹理的像素采样方式。
            Image::new((handle.id(), area.size()))
                .corner_radius(CORNER_RADIUS)
                .paint_at(ui, area);
        } else {
            glyph(ui, fallback, area, MINT);
        }
    }
}
