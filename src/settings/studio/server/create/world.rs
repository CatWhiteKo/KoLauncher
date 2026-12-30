//! 从单人世界创建专用服务端：源目录始终只读，世界和启动入口在同一次目录发布中生效。
use super::*;
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const LEVEL_LIMIT: u64 = 32 << 20;

/// 选择只属于本次创建；没有用户明确授权时不复制标准玩家数据。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Players {
    Omit,
    Single,
    File,
}

impl Players {
    fn label(self, compact: bool) -> &'static str {
        match self {
            Self::Omit => t("不带玩家", "No players"),
            Self::Single if compact => t("单人优先", "Prefer solo"),
            Self::File if compact => t("独立档优先", "Prefer files"),
            Self::Single => t(
                "保留玩家 · 单人记录优先",
                "Keep players · Prefer singleplayer",
            ),
            Self::File => t(
                "保留玩家 · 独立档优先",
                "Keep players · Prefer player files",
            ),
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Self::Omit => t(
                "不复制标准玩家档、统计和进度。区块和模组数据中的身份信息不会匿名化。",
                "Exclude standard player files, stats and advancements. Chunks and mod data may still identify players.",
            ),
            Self::Single => t(
                "保留所有玩家。同一 UUID 的背包、位置等冲突时用单人世界内嵌记录；没有内嵌记录则使用独立档。档案损坏或身份不符时停止创建。",
                "Keep all players. For the same UUID, prefer the embedded inventory and position, falling back to the player file. Invalid data or a UUID mismatch stops creation.",
            ),
            Self::File => t(
                "保留所有玩家。同一 UUID 的背包、位置等冲突时用独立档；没有独立档则使用单人世界内嵌记录。档案损坏或身份不符时停止创建。",
                "Keep all players. For the same UUID, prefer the player file for inventory and position, falling back to the embedded record. Invalid data or a UUID mismatch stops creation.",
            ),
        }
    }
}

#[derive(Clone)]
pub(super) struct Selection {
    pub(super) source: saves::ServerWorld,
    pub(super) players: Players,
}

/// 复制完成后继续持有实例、游戏、saves、世界目录与会话，直到服务端发布结束。
pub(super) struct Mounted<'a> {
    choice: &'a Selection,
    _game: (File, File, File),
    saves: (File, library::DirectoryId),
    tree: tree::Tree,
    target: PathBuf,
    identity: library::DirectoryId,
    level: (u64, u128),
}

impl Selection {
    pub(super) fn header(&mut self, ui: &mut Ui, area: Rect, idle: bool) -> bool {
        // 先给移除入口和世界图标留出固定间距。窄窗只缩短当前选项，弹层仍展示三个完整选择。
        let close = centered(area.right_center() - vec2(17., 0.), 34.);
        let full: f32 = if english() { 258. } else { 208. };
        let compact = area.width() < full + 170.;
        let width = (if compact { 126. } else { full }).min((area.width() - 82.).max(1.));
        let choice = rect(close.left() - width - 6., area.center().y - 16., width, 32.);
        let title = area.with_max_x(choice.left() - 8.);
        glyph(
            ui,
            "world",
            centered(title.left_center() + vec2(14., 0.), 24.),
            MINT,
        );
        if title.width() > 45. {
            middle_line(
                ui,
                title.with_min_x(title.left() + 34.),
                &self.source.title,
                18.,
                true,
                TEXT,
            );
        }
        ui.interact(title, ui.id().with("server-world"), Sense::hover())
            .on_hover_text(format!(
                "{}\n{}\n{}",
                self.source.title,
                self.source.dir.display(),
                t(
                    "只复制到新服，不改原世界",
                    "Copy to a new server without changing the original"
                )
            ));
        // 下拉只改本次选择的副本，切换世界后不会继承前一个世界的玩家授权或弹层状态。
        let mut control = widgets::pane(ui, choice, ("server-player-data", &self.source.dir));
        if !idle {
            control.disable();
        }
        control.spacing_mut().interact_size.y = choice.height();
        crate::design::combo("player-source")
            .width(width)
            .truncate()
            .selected_text(RichText::new(self.players.label(compact)).color(
                if self.players == Players::Omit {
                    TEXT
                } else {
                    AMBER
                },
            ))
            .show_ui(&mut control, |ui| {
                ui.set_min_width(full - 16.);
                for option in [Players::Omit, Players::Single, Players::File] {
                    ui.selectable_value(&mut self.players, option, option.label(false))
                        .on_hover_text(option.tip());
                }
            })
            .response
            .on_hover_text(self.players.tip());
        widgets::tool(
            ui,
            close,
            "close",
            t("不带入这个世界", "Detach this world"),
            Tone::Tab,
            idle,
        )
    }

    fn guard(&self, item: &Instance) -> Result<((File, File, File), (File, library::DirectoryId))> {
        let handles = saves::guard(item)?;
        let parent = item.game_dir().join("saves");
        ensure!(
            self.source.dir.parent() == Some(parent.as_path()),
            "世界不属于此实例。"
        );
        let saves = identify_directory(&parent)?;
        ensure!(
            identify_directory(&self.source.dir)?.1 == self.source.identity,
            "原世界目录已被替换。"
        );
        Ok((handles, saves))
    }

    pub(super) fn preflight(&self, item: &Instance, job: &Job) -> Result<()> {
        let _guard = self.guard(item)?;
        let _world = identify_directory(&self.source.dir)?;
        let session = saves::ServerSession::open(&self.source.dir)?;
        // 不提前扫描所有区块。只核对本次明确选择的入口，后续复制时再核对真正读到的字节。
        let mut level = packs::open_local(&self.source.dir.join("level.dat"))?;
        let bytes = level.metadata()?.len();
        ensure!(bytes <= LEVEL_LIMIT, "level.dat 超过 32 MiB。");
        let mut hash = Sha256::new();
        tree::copy(&mut level, &mut hash, bytes, job)?;
        ensure!(
            <[u8; 32]>::from(hash.finalize()) == self.source.fingerprint,
            "{}",
            t(
                "世界已变化，请重新选择。",
                "The world changed. Select it again."
            )
        );
        session.check(&self.source.dir)
    }

    fn include(&self, name: &str, directory: bool) -> Result<bool> {
        // 仅识别世界根下的标准玩家目录，不误删数据包或维度内部同名的资源。
        let first = name
            .split('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let stem = first.split('.').next().unwrap_or_default();
        if self.players == Players::Omit
            && matches!(
                stem,
                "players" | "playerdata" | "player_data" | "stats" | "advancements"
            )
        {
            return Ok(false);
        }
        // 旧入口、保存中断的临时 NBT 和本机私有文件都可能另含单人玩家副本，不能绕过上面的选择。
        if first.starts_with('.')
            || (first.starts_with("level.dat") && first != "level.dat")
            || matches!(
                first.as_str(),
                "eula.txt"
                    | "usercache.json"
                    | "session.dat"
                    | "logs"
                    | "crash-reports"
                    | "backups"
            )
        {
            return Ok(false);
        }
        Ok(directory
            || name.contains('/')
            || first == "level.dat"
            || !(first.starts_with("level") && first.ends_with(".dat")))
    }

    pub(super) fn stage<'a>(
        &'a self,
        item: &Instance,
        stage: &Path,
        job: &Job,
    ) -> Result<Mounted<'a>> {
        job.check()?;
        job.progress(t("核对单人世界", "Checking singleplayer world"), 0, 0);
        let (game, saves) = self.guard(item)?;
        let include = |name: &str, directory| self.include(name, directory);
        let tree = tree::Tree::open(&self.source.dir, &include, job)?;
        ensure!(
            identify_directory(&self.source.dir)?.1 == self.source.identity,
            "世界已被替换。"
        );
        io::space::require(stage, tree.bytes)?;

        // 固定目录与配置成对创建，不以世界标题拼接路径或 Java 属性。已有文件冲突直接中止。
        let target = stage.join("world");
        fs::create_dir(&target).context("核心已包含同名世界，未覆盖。")?;
        let (_world, identity) = identify_directory(&target)?;
        let mut properties = tree::new_file(stage, "server.properties")?;
        properties.write_all(b"level-name=world\n")?;
        properties.sync_all()?;
        drop(properties);

        // 根入口优先于其他文件处理；同一份源清单只读一遍，不依赖玩家目录的大小写排序。
        let mut players = PlayerFiles::default();
        let mut found = false;
        tree.visit(
            t("复制单人世界", "Copying singleplayer world"),
            job,
            |name, input, bytes| {
                if !name.eq_ignore_ascii_case("level.dat") {
                    ensure!(found, "单人世界缺少 level.dat。");
                    // 只有两个标准目录的直属玩家文件参与冲突裁决；统计、进度和模组文件按原路径复制。
                    if self.players != Players::Omit
                        && let Some((folder, id)) = player_path(name)?
                    {
                        return players.copy(
                            &target,
                            folder,
                            id,
                            read_record(input, bytes, job)?,
                            self.players,
                            job,
                        );
                    }
                    let mut output = tree::new_file(&target, name)?;
                    tree::copy(input, &mut output, bytes, job)?;
                    output.sync_all()?;
                    return Ok(());
                }
                // 磁盘大小、解压后大小各自限长，比较原文摘要后才允许改写内存中的玩家标签。
                ensure!(!found, "世界入口重复。");
                found = true;
                let raw = read_record(input, bytes, job)?;
                ensure!(
                    <[u8; 32]>::from(Sha256::digest(&raw)) == self.source.fingerprint,
                    "{}",
                    t(
                        "世界入口已变化。",
                        "World metadata changed during creation."
                    )
                );
                let data = decode_record(&raw, job)?;
                job.check()?;
                let (level, sources) = saves::server_level(&data, self.players != Players::Omit)
                    .context(t(
                        "无法核对单人世界或玩家身份。",
                        "Cannot verify the singleplayer world or player identity.",
                    ))?;
                // 两种来源可以同时存在。保留各自的 UUID，绝不让 A 的记录替代 B 的独立引用。
                for source in sources {
                    match source {
                        saves::ServerPlayer::Embedded(id, record) => {
                            players.embedded = Some((id, record))
                        }
                        saves::ServerPlayer::Separate(id) => players.reference = Some(id),
                    }
                }
                write_nbt(&target, "level.dat", &level, job)
            },
        )?;
        ensure!(found, "单人世界缺少 level.dat。");
        // 只在确实没有选用同一玩家的独立档时才新建内嵌副本，从不覆盖已复制的任何文件。
        players.finish(&target, job)?;
        saves::validate_world(&target)?;
        let level = io::physical::file_id(&packs::open_local(&target.join("level.dat"))?)?;
        Ok(Mounted {
            choice: self,
            _game: game,
            saves,
            tree,
            target,
            identity,
            level,
        })
    }
}

/// 世界入口和玩家文件共用磁盘上限。用清单已验证的句柄读取，避免按同一文件名二次打开。
fn read_record(input: &mut File, bytes: u64, job: &Job) -> Result<Vec<u8>> {
    ensure!(
        bytes <= LEVEL_LIMIT,
        "{}",
        t(
            "世界或玩家档超过 32 MiB。",
            "World or player file exceeds 32 MiB."
        )
    );
    let mut raw = Vec::with_capacity(bytes as usize);
    tree::copy(input, &mut raw, bytes, job)?;
    Ok(raw)
}

/// 限制展开量，逐块响应取消。完整读到 gzip 尾部校验 CRC，同时拒绝尾随第二份载荷。
fn decode_record<'a>(raw: &'a [u8], job: &Job) -> Result<std::borrow::Cow<'a, [u8]>> {
    job.check()?;
    if !raw.starts_with(&[0x1f, 0x8b]) {
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    let mut decoder = GzDecoder::new(raw);
    let mut decoded = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        job.check()?;
        let count = decoder.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        ensure!(
            decoded.len() + count <= LEVEL_LIMIT as usize,
            "{}",
            t(
                "世界或玩家档解压后超过 32 MiB。",
                "Expanded world or player file exceeds 32 MiB."
            )
        );
        decoded.extend_from_slice(&buffer[..count]);
    }
    ensure!(
        decoder.into_inner().is_empty(),
        "{}",
        t(
            "压缩存档含多余数据。",
            "Unexpected data after compressed NBT."
        )
    );
    Ok(std::borrow::Cow::Owned(decoded))
}

/// 只处理标准的独立玩家档。文件名必须可无歧义地还原 UUID，不能从内容猜测目标文件名。
fn player_path(name: &str) -> Result<Option<(&'static str, Uuid)>> {
    let Some((parent, leaf)) = name.rsplit_once('/') else {
        return Ok(None);
    };
    let Some(folder) = ["playerdata", "players/data"]
        .into_iter()
        .find(|folder| parent.eq_ignore_ascii_case(folder))
    else {
        return Ok(None);
    };
    let Some((stem, extension)) = leaf.rsplit_once('.') else {
        return Ok(None);
    };
    if !extension.eq_ignore_ascii_case("dat") {
        return Ok(None);
    }
    let invalid = t(
        "独立玩家档的 UUID 文件名无效。",
        "Invalid player UUID filename.",
    );
    let id = Uuid::parse_str(stem).map_err(|_| anyhow::anyhow!("{invalid}"))?;
    ensure!(
        !id.is_nil() && stem.eq_ignore_ascii_case(&id.to_string()),
        "{invalid}"
    );
    Ok(Some((folder, id)))
}

#[derive(Default)]
struct PlayerFiles {
    embedded: Option<(Uuid, Vec<u8>)>,
    reference: Option<Uuid>,
    reference_ready: bool,
    expanded: u64,
}

impl PlayerFiles {
    /// 带 singleplayer_uuid 的世界使用 players/data 布局；普通内嵌记录转到 playerdata。
    fn folder(&self) -> &'static str {
        if self.reference.is_some() {
            "players/data"
        } else {
            "playerdata"
        }
    }

    fn copy(
        &mut self,
        target: &Path,
        folder: &str,
        id: Uuid,
        raw: Vec<u8>,
        policy: Players,
        job: &Job,
    ) -> Result<()> {
        // 所有待保留的独立档都校验完整 NBT 和内部身份。坏档不能仅因文件存在就顶掉有效记录。
        let decoded = decode_record(&raw, job)?;
        self.expanded = self
            .expanded
            .checked_add(decoded.len() as u64)
            .filter(|total| *total <= tree::MAX_BYTES)
            .context(t(
                "玩家档展开总量过大。",
                "Expanded player data is too large.",
            ))?;
        saves::validate_server_player(&decoded, id).map_err(|_| {
            anyhow::anyhow!(
                "{}",
                t(
                    "独立玩家档损坏或 UUID 与文件名不符，未创建服务端。",
                    "Invalid player data or a mismatched UUID. No server was created.",
                )
            )
        })?;
        job.check()?;
        // 仅裁决当前布局里同一 UUID 的冲突。选内嵌时不先写再覆盖，其他玩家仍各自保留。
        if folder == self.folder()
            && self
                .embedded
                .as_ref()
                .is_some_and(|(owner, _)| *owner == id)
        {
            if policy == Players::Single {
                return Ok(());
            }
            self.embedded = None;
        }
        // 原本就是 gzip 的独立档逐字节保留；明文 NBT 只补上专用服需要的压缩外层，不重建标签。
        let path = format!("{folder}/{id}.dat");
        if raw.starts_with(&[0x1f, 0x8b]) {
            let mut output = tree::new_file(target, &path)?;
            tree::copy(&mut raw.as_slice(), &mut output, raw.len() as u64, job)?;
            output.sync_all()?;
        } else {
            write_nbt(target, &path, &decoded, job)?;
        }
        // 仅成功写入引用目录、且身份完全相符的文件才能满足单人独立档引用。
        self.reference_ready |= folder == "players/data" && self.reference == Some(id);
        Ok(())
    }

    fn finish(mut self, target: &Path, job: &Job) -> Result<()> {
        // 用户选择单人优先，或没有可冲突的独立档时，从原载荷生成专用服可读取的压缩 NBT。
        if let Some((id, record)) = self.embedded.take() {
            write_nbt(target, &format!("{}/{id}.dat", self.folder()), &record, job)?;
            self.reference_ready |= self.reference == Some(id);
        }
        ensure!(
            self.reference.is_none() || self.reference_ready,
            "{}",
            t(
                "缺少单人世界引用的玩家档，请核对原存档或选择“不带玩家”。",
                "The referenced player file is missing. Check the source or choose No players.",
            )
        );
        Ok(())
    }
}

impl Mounted<'_> {
    pub(super) fn verify(&self, job: &Job) -> Result<()> {
        let parent = self
            .choice
            .source
            .dir
            .parent()
            .context("无法定位原存档目录。")?;
        ensure!(
            identify_directory(parent)?.1 == self.saves.1,
            "存档目录已变化。"
        );
        self.tree
            .verify(&|name, directory| self.choice.include(name, directory), job)?;
        // 安装完成后仍有模组复核阶段。发布前拒绝被移走、换绑或已被外部游戏打开的暂存世界。
        ensure!(
            identify_directory(&self.target)?.1 == self.identity
                && io::physical::file_id(&packs::open_local(&self.target.join("level.dat"))?)?
                    == self.level
                && !saves::exists(&self.target.join("session.lock"), false)?,
            "{}",
            t(
                "暂存世界已变化，未发布。",
                "The staged world changed. No server was published."
            )
        );
        Ok(())
    }
}

fn write_nbt(root: &Path, name: &str, data: &[u8], job: &Job) -> Result<()> {
    // 独立服务端使用压缩 NBT，分块写出以便取消；只有全部成功才进入外层目录发布。
    let mut encoder = GzEncoder::new(tree::new_file(root, name)?, Compression::fast());
    for chunk in data.chunks(65536) {
        job.check()?;
        encoder.write_all(chunk)?;
    }
    encoder.finish()?.sync_all()?;
    Ok(())
}

#[cfg(test)]
#[test]
fn server_world_conversion_copies_reviewed_mods_and_isolates_players() -> Result<()> {
    // 只构造一个临时 Fabric 实例、本地核心和最小 NBT，不下载任何内容，也不运行 Java。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let instance = root.join("instances/demo");
    let game = instance.join(".minecraft");
    let source = game.join("saves/example");
    fs::create_dir_all(source.join("region"))?;
    fs::create_dir_all(source.join("stats"))?;
    fs::create_dir_all(game.join("mods"))?;
    let item = library::stage_mmc(
        &instance,
        "demo",
        &library::component_index("1.20.1", "fabric", "0.15.11")?,
    )?;
    let mut level =
        b"\x0a\0\0\x0a\0\x04Data\x01\0\x04Test\x01\x0a\0\x06Player\x0b\0\x04UUID\0\0\0\x04"
            .to_vec();
    let owner = uuid::Uuid::new_v4();
    level.extend_from_slice(owner.as_bytes());
    level.extend_from_slice(&[0, 0, 0]);
    fs::write(source.join("level.dat"), &level)?;
    fs::write(source.join("level.dat_old"), &level)?;
    fs::write(source.join("region/r.0.0.mca"), b"region")?;
    fs::write(source.join("stats/demo.json"), b"{}")?;
    fs::write(source.join("session.lock"), b"original")?;
    let mut choice = Selection {
        source: saves::ServerWorld {
            dir: source.clone(),
            identity: identify_directory(&source)?.1,
            fingerprint: Sha256::digest(&level).into(),
            title: "example".into(),
        },
        players: Players::Omit,
    };
    let mut archive = ZipWriter::new(File::create(game.join("mods/shared.jar"))?);
    archive.start_file("fabric.mod.json", SimpleFileOptions::default())?;
    archive.write_all(br#"{"schemaVersion":1,"id":"shared","version":"1","environment":"*"}"#)?;
    drop(archive.finish()?);
    let jar = root.join("server.jar");
    let mut archive = ZipWriter::new(File::create(&jar)?);
    for (name, text) in [
        ("META-INF/MANIFEST.MF", "Main-Class: example.Server\n\n"),
        ("example/Server.class", "test"),
        (
            "install.properties",
            "game-version=1.20.1\nfabric-loader-version=0.15.11\n",
        ),
    ] {
        archive.start_file(name, SimpleFileOptions::default())?;
        archive.write_all(text.as_bytes())?;
    }
    drop(archive.finish()?);
    let context = Context::default();
    let job = Job::new(&context, "使用此世界开服");
    let plan = review::scan(root.to_owned(), item.clone(), &job)?;
    let target = tempfile::tempdir()?;
    let destination =
        library::servers::ServerDestination::new(target.path().to_owned(), std::iter::empty());
    let created = publish::create(
        root,
        &item,
        &Core::Jar(jar),
        &destination,
        plan.selected(),
        Some(&choice),
        |_, _| anyhow::bail!("本地核心不应调用安装器。"),
        &job,
    )?;
    let server = validate(&created.entry)?;
    assert!(server.join("mods/shared.jar").is_file());
    assert_eq!(fs::read(server.join("world/region/r.0.0.mca"))?, b"region");
    assert_eq!(editor::world_name(server)?.as_deref(), Some("world"));
    for excluded in [
        "eula.txt",
        "world/stats",
        "world/session.lock",
        "world/playerdata",
        "world/level.dat_old",
    ] {
        assert!(!server.join(excluded).exists());
    }
    let mut cleaned = Vec::new();
    flate2::read::GzDecoder::new(File::open(server.join("world/level.dat"))?)
        .read_to_end(&mut cleaned)?;
    assert_eq!(cleaned, b"\x0a\0\0\x0a\0\x04Data\x01\0\x04Test\x01\0\0");
    // 显式选择后才能将内嵌玩家转换为同 UUID 独立档。旧快照不能再用于已经变化的源世界。
    let scratch = tempfile::tempdir()?;
    let job = Job::new(&context, "保留玩家数据");
    choice.players = Players::Single;
    let mounted = choice.stage(&item, scratch.path(), &job)?;
    mounted.verify(&job)?;
    assert!(
        scratch
            .path()
            .join(format!("world/playerdata/{owner}.dat"))
            .is_file()
    );
    assert!(scratch.path().join("world/stats/demo.json").is_file());
    drop(mounted);
    assert_eq!(fs::read(source.join("session.lock"))?, b"original");
    assert_eq!(fs::read(source.join("level.dat"))?, level);
    fs::write(source.join("level.dat"), b"changed")?;
    assert!(choice.preflight(&item, &job).is_err());
    // 已使用独立玩家文件的世界也必须移除单人身份引用，不能只清理旧的内嵌 Player。
    let mut separate = b"\x0a\0\0\x0a\0\x04Data\x0b\0\x11singleplayer_uuid\0\0\0\x04".to_vec();
    separate.extend_from_slice(owner.as_bytes());
    separate.extend_from_slice(&[0, 0]);
    assert_eq!(
        saves::server_level(&separate, false)?.0,
        b"\x0a\0\0\x0a\0\x04Data\0\0"
    );
    assert!(matches!(saves::server_level(&separate, true)?.1.as_slice(),
        [saves::ServerPlayer::Separate(id)] if *id == owner));
    Ok(())
}

#[cfg(test)]
#[test]
fn server_world_player_conflict_respects_selection_and_uuid() -> Result<()> {
    // 用不同的 NBT 数值区分内嵌、同 UUID 独立档和另一玩家；不读取真实账号或运行服务端。
    let temp = tempfile::tempdir()?;
    let instance = temp.path().join("instances/players");
    let source = instance.join(".minecraft/saves/example");
    fs::create_dir_all(source.join("playerdata"))?;
    let item = library::stage_mmc(
        &instance,
        "players",
        &library::component_index("1.20.1", "", "")?,
    )?;
    let player = |id: Uuid, marker: u8| {
        let mut bytes = b"\x0a\0\0\x0b\0\x04UUID\0\0\0\x04".to_vec();
        bytes.extend_from_slice(id.as_bytes());
        bytes.extend_from_slice(b"\x01\0\x04Test");
        bytes.extend_from_slice(&[marker, 0]);
        bytes
    };
    let owner = Uuid::new_v4();
    let other = Uuid::new_v4();
    let embedded = player(owner, 1);
    let mut level = b"\x0a\0\0\x0a\0\x04Data\x0a\0\x06Player".to_vec();
    level.extend_from_slice(&embedded[3..]);
    level.extend_from_slice(&[0, 0]);
    fs::write(source.join("level.dat"), &level)?;
    let job = Job::new(&Context::default(), "玩家来源");
    let owner_name = format!("playerdata/{owner}.dat");
    let other_name = format!("playerdata/{other}.dat");
    write_nbt(&source, &owner_name, &player(owner, 2), &job)?;
    write_nbt(&source, &other_name, &player(other, 3), &job)?;
    let original = fs::read(source.join(&owner_name))?;
    let mut choice = Selection {
        source: saves::ServerWorld {
            dir: source.clone(),
            identity: identify_directory(&source)?.1,
            fingerprint: Sha256::digest(&level).into(),
            title: "example".into(),
        },
        players: Players::Omit,
    };
    // 从实际暂存树回读结果，默认不写任何玩家；两种保留方式都不能影响另一个玩家和源文件。
    for policy in [Players::Omit, Players::Single, Players::File] {
        choice.players = policy;
        let stage = tempfile::tempdir()?;
        let mounted = choice.stage(&item, stage.path(), &job)?;
        mounted.verify(&job)?;
        let target = stage.path().join("world");
        if policy == Players::Omit {
            assert!(!target.join("playerdata").exists());
        } else {
            let saved = fs::read(target.join(&owner_name))?;
            if policy == Players::Single {
                assert_eq!(decode_record(&saved, &job)?.as_ref(), embedded.as_slice());
            } else {
                assert_eq!(saved, original);
            }
            assert_eq!(
                fs::read(target.join(&other_name))?,
                fs::read(source.join(&other_name))?
            );
        }
        assert_eq!(fs::read(source.join(&owner_name))?, original);
        assert_eq!(fs::read(source.join("level.dat"))?, level);
    }
    // 文件存在不代表它是目标玩家的完整存档。错身和损坏的实际副本都必须阻止发布。
    for invalid in [player(other, 4), vec![10, 0, 0, 11]] {
        fs::write(source.join(&owner_name), invalid)?;
        let stage = tempfile::tempdir()?;
        assert!(choice.stage(&item, stage.path(), &job).is_err());
    }
    // 迁移中的世界可能同时含旧内嵌记录与新布局引用。另一玩家的旧布局档不能冒充被引用的新档。
    fs::write(source.join(&owner_name), &original)?;
    level.truncate(level.len() - 2);
    level.extend_from_slice(b"\x0b\0\x11singleplayer_uuid\0\0\0\x04");
    level.extend_from_slice(other.as_bytes());
    level.extend_from_slice(&[0, 0]);
    fs::write(source.join("level.dat"), &level)?;
    choice.source.fingerprint = Sha256::digest(&level).into();
    choice.players = Players::Single;
    let missing = tempfile::tempdir()?;
    assert!(choice.stage(&item, missing.path(), &job).is_err());
    // 补齐真实引用后，两人的记录应同时存在。明文独立档转成 gzip 后仍保留原始 NBT。
    fs::create_dir_all(source.join("players/data"))?;
    let reference = format!("players/data/{other}.dat");
    let separate = player(other, 5);
    fs::write(source.join(&reference), &separate)?;
    let stage = tempfile::tempdir()?;
    let mounted = choice.stage(&item, stage.path(), &job)?;
    mounted.verify(&job)?;
    let target = stage.path().join("world");
    let solo = fs::read(target.join(format!("players/data/{owner}.dat")))?;
    let saved = fs::read(target.join(&reference))?;
    assert_eq!(decode_record(&solo, &job)?.as_ref(), embedded.as_slice());
    assert!(saved.starts_with(&[0x1f, 0x8b]));
    assert_eq!(decode_record(&saved, &job)?.as_ref(), separate.as_slice());
    assert_eq!(fs::read(source.join(&reference))?, separate);
    Ok(())
}
