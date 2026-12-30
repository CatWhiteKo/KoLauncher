//! 压缩包原样导入。扫描、缩略图和文件复制均在工作线程完成，不在界面帧内解压大文件。
use super::*;
use std::io::{Read, Write};
use tempfile::NamedTempFile;

pub(super) fn dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(info) => {
            ensure!(
                io::regular(&info) && info.is_dir(),
                "目录无效或含链接，已停止访问 {}",
                path.display()
            );
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn ensure_dir(path: &Path) -> Result<()> {
    if !dir(path)? {
        fs::create_dir(path)?;
    }
    ensure!(dir(path)?, "无法访问目录。");
    Ok(())
}

#[derive(Clone)]
pub(super) struct Entry {
    pub name: String,
    pub stamp: Stamp,
    pub note: String,
    pub error: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub folder: bool,
    pub modified: Option<std::time::SystemTime>,
    pub size: u64,
}

impl Stamp {
    pub fn read(path: &Path) -> Result<Self> {
        let m = fs::symlink_metadata(path)?;
        ensure!(
            io::regular(&m) && (m.is_dir() || m.is_file()),
            "文件已变化或不是常规文件。"
        );
        Ok(Self {
            folder: m.is_dir(),
            modified: m.modified().ok(),
            size: m.len(),
        })
    }
}

impl Entry {
    pub fn check(&self, item: &Instance, kind: Kind) -> Result<PathBuf> {
        let _guard = item.cover_guard()?;
        let base = item.game_dir();
        let folder = base.join(kind.folder());
        let path = folder.join(&self.name);
        ensure!(
            dir(&base)? && dir(&folder)? && Stamp::read(&path)? == self.stamp,
            "文件已在外部被改动，请刷新列表。"
        );
        Ok(path)
    }

    pub fn size(&self) -> String {
        if self.stamp.folder {
            return "文件夹".to_owned();
        }
        let bytes = self.stamp.size;
        if bytes >= 1 << 20 {
            format!("{:.1} MB", bytes as f64 / 1048576.)
        } else {
            format!("{} KB", bytes.div_ceil(1024))
        }
    }
}

/// 只允许读根目录的清单和图标。对压缩大小和实际读取量都设上限，不把包中的路径拿到本机展开。
fn member(path: &Path, key: &str, limit: u64) -> Result<Vec<u8>> {
    let stamp = Stamp::read(path)?;
    if stamp.folder {
        return io::read_limited(&path.join(key), limit);
    }
    ensure!(stamp.size <= 1024 * 1024 * 1024, "压缩包超过 1 GiB。");
    // 包列表会先读清单和图标；在这里也要先限制资源包中央目录，不能等打开覆盖预览后才检查。
    let file = crate::packs::open_local(path)?;
    let mut zip = if key == "shaders" {
        zip::ZipArchive::new(std::io::BufReader::new(file))?
    } else {
        super::overrides::archive(file)?
    };
    ensure!(zip.len() <= 100_000, "压缩包内的文件数量过多。");
    if key == "shaders" {
        ensure!(
            zip.file_names()
                .any(|name| name.starts_with("shaders/") && !name.ends_with('/')),
            "压缩包中未找到 shaders 目录。"
        );
        return Ok(vec![]);
    }
    let file = zip
        .by_name(key)
        .with_context(|| format!("压缩包内缺少 {key}"))?;
    ensure!(
        file.is_file()
            && !file.is_symlink()
            && !file.encrypted()
            && file.size() <= limit
            && file.compressed_size() <= limit * 2,
        "包内 {key} 文件无效或过大。"
    );
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "包内 {key} 过大。");
    Ok(data)
}

fn description(path: &Path, kind: Kind, folder: bool) -> Result<String> {
    match kind {
        Kind::Photo => Ok(String::new()),
        Kind::Shaders => {
            if folder {
                ensure!(dir(&path.join("shaders"))?, "未找到 shaders 子目录。");
            } else {
                member(path, "shaders", 0)?;
            }
            Ok(if folder {
                "光影目录"
            } else {
                "光影压缩包"
            }
            .into())
        }
        Kind::Pack(Format::Texture) => {
            if !folder {
                // 早期材质包可以没有描述文件，仍要求是一个有效的 ZIP。
                let zip = zip::ZipArchive::new(fs::File::open(path)?)?;
                ensure!(
                    zip.file_names().any(|n| n.ends_with(".png")),
                    "材质包中没有 PNG 图片。"
                );
            }
            Ok("旧版材质包".into())
        }
        Kind::Pack(_) => {
            let value: serde_json::Value =
                serde_json::from_slice(&member(path, "pack.mcmeta", 512 * 1024)?)?;
            let pack = value
                .get("pack")
                .and_then(|v| v.as_object())
                .context("缺少 pack 元数据。")?;
            let text = pack
                .get("description")
                .and_then(|d| {
                    d.as_str()
                        .or_else(|| d["text"].as_str())
                        .or_else(|| d["translate"].as_str())
                })
                .unwrap_or_default();
            // 去除 Minecraft 的内联颜色指令，限制极端描述长度。
            let mut style = false;
            let label: String = text
                .chars()
                .filter(|&c| {
                    if style {
                        style = false;
                        false
                    } else {
                        style = c == '§';
                        !style
                    }
                })
                .take(220)
                .collect();
            let format = pack
                .get("pack_format")
                .or_else(|| pack.get("min_format"))
                .map_or(String::new(), |n| format!("格式 {n}"));
            Ok([format, label]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("   ·   "))
        }
    }
}

pub(super) struct Inventory {
    pub rows: Vec<Entry>,
    pub config: Vec<Config>,
    pub problem: Option<String>,
}

pub(super) fn scan(item: &Instance, kind: Kind, job: &Job) -> Result<Inventory> {
    let _guard = item.cover_guard()?;
    let game = item.game_dir();
    ensure!(dir(&game)?, "找不到此实例的游戏目录。");
    let folder = game.join(kind.folder());
    let mut rows = Vec::new();
    // 仅截图需要本地日期，单批扫描复用系统时区，避免每帧重复换算。
    let zone = (kind == Kind::Photo).then(jiff::tz::TimeZone::system);
    if dir(&folder)? {
        for result in fs::read_dir(folder)? {
            job.check()?;
            let file = result?;
            let Some(name) = file.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !crate::packs::safe_relative(&name) || name.starts_with('.') {
                continue;
            }
            let path = file.path();
            let Ok(stamp) = Stamp::read(&path) else {
                continue;
            };
            let ext = path
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if kind == Kind::Photo {
                if stamp.folder || !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                    continue;
                }
            } else if !stamp.folder && ext != "zip" {
                continue;
            }
            // 原版文件名保留拍摄时的当地日期；重命名图片则按文件修改日期归类。
            let info = if let Some(zone) = &zone {
                let day = name.get(..10).and_then(|s| s.parse::<jiff::civil::Date>().ok())
                    .or_else(|| stamp.modified.and_then(|date| jiff::Timestamp::try_from(date).ok())
                        .map(|stamp| zone.to_datetime(stamp).date()));
                Ok(day.map(|d| d.to_string()).unwrap_or_default())
            } else {
                description(&path, kind, stamp.folder)
            };
            rows.push(Entry {
                name,
                stamp,
                error: info.is_err(),
                note: info.unwrap_or_else(|e| format!("{e:#}")),
            });
        }
    }
    rows.sort_unstable_by(|x, y| {
        if kind == Kind::Photo {
            y.stamp
                .modified
                .cmp(&x.stamp.modified)
                .then(y.name.cmp(&x.name))
        } else {
            x.name.cmp(&y.name)
        }
    });
    let (config, problem) = match config::configs(&game, kind) {
        Ok(config) => (config, None),
        Err(error) => (vec![], Some(format!("{error:#}"))),
    };
    Ok(Inventory {
        rows,
        config,
        problem,
    })
}

/// 返回显示用像素和文件原尺寸。只有用户点击「复制原图」时不限制输出分辨率。
pub(super) fn picture(
    item: &Instance,
    kind: Kind,
    row: &Entry,
    bounds: Option<[u32; 2]>,
    job: &Job,
) -> Result<(ColorImage, [u32; 2])> {
    // 快速翻图时，上一次解码可能尚未退出。串行读取截图，在占用大块内存前跳过已取消的请求。
    static PHOTOS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let photo = kind == Kind::Photo;
    let _guard = if photo {
        Some(
            PHOTOS
                .lock()
                .map_err(|_| anyhow::anyhow!("截图解码线程异常退出。"))?,
        )
    } else {
        None
    };
    job.check()?;
    let path = row.check(item, kind)?;
    let data = if photo {
        io::read_limited(&path, 64 * 1024 * 1024)?
    } else {
        member(&path, "pack.png", 4 * 1024 * 1024)?
    };
    let mut image = io::decode_image(&data, !photo)?;
    drop(data);
    job.check()?;
    let source = [image.width(), image.height()];
    // 缩放后立即释放原始大图，再生成 egui 所需的像素格式。
    if let Some([width, height]) = bounds
        && (source[0] > width || source[1] > height)
    {
        image = image.thumbnail(width, height);
    }
    let dims = [image.width() as usize, image.height() as usize];
    let pixels = ColorImage::from_rgba_unmultiplied(dims, image.into_rgba8().as_raw());
    Ok((pixels, source))
}

fn copy(from: &Path, to: &Path, job: &Job) -> Result<NamedTempFile> {
    let stamp = Stamp::read(from)?;
    ensure!(
        !stamp.folder && stamp.size > 0 && stamp.size <= 1024 * 1024 * 1024,
        "文件无效或超过 1 GiB。"
    );
    let mut source = fs::File::open(from)?.take(stamp.size + 1);
    let mut staged = NamedTempFile::new_in(to)?;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        job.check()?;
        let n = source.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        staged.write_all(&buffer[..n])?;
    }
    ensure!(
        stamp == Stamp::read(from)? && staged.as_file().metadata()?.len() == stamp.size,
        "复制期间源文件发生变化。"
    );
    staged.as_file().sync_all()?;
    Ok(staged)
}

#[derive(Default)]
pub(super) struct Import {
    staged: Vec<(String, NamedTempFile)>,
    failed: usize,
    first: Option<String>,
}

impl Import {
    /// 所有失败都记录原始路径和错误链。界面只显示首个文件的简短原因和总数。
    fn skip(&mut self, path: &Path, error: anyhow::Error) {
        eprintln!("导入压缩包失败，{}，{error:#}", path.display());
        self.failed += 1;
        self.first.get_or_insert_with(|| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!("{name}：{error}")
        });
    }

    pub fn pick(item: &Instance, kind: Kind, job: &Job) -> Result<Option<Self>> {
        let Some(paths) = rfd::FileDialog::new()
            .set_title(format!("导入{}（可多选）", kind.title()))
            .add_filter("ZIP", &["zip"])
            .pick_files()
        else {
            return Ok(None);
        };
        job.check()?;
        if paths.is_empty() {
            return Ok(None);
        }
        // 选择完成后锁定实例。逐个暂存有效文件，取消任务时整批临时副本随任务释放。
        let _guard = item.cover_guard()?;
        let game = item.game_dir();
        ensure!(dir(&game)?, "未找到游戏目录。");
        let target = game.join(kind.folder());
        let mut batch = Self::default();
        for path in paths {
            job.check()?;
            match Self::stage(&path, &game, &target, kind, job) {
                Ok(file) => batch.staged.push(file),
                Err(error) => {
                    job.check()?;
                    batch.skip(&path, error);
                }
            }
        }
        Ok(Some(batch))
    }

    /// 逐个检查文件名、目标目录、源文件快照和包内元数据，校验失败只丢弃当前副本。
    fn stage(
        path: &Path,
        game: &Path,
        target: &Path,
        kind: Kind,
        job: &Job,
    ) -> Result<(String, NamedTempFile)> {
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("文件名无效。")?
            .to_owned();
        ensure!(
            crate::packs::safe_relative(&name)
                && !name.starts_with('.')
                && name.to_ascii_lowercase().ends_with(".zip"),
            "请选择有效的 ZIP 压缩包。"
        );
        if dir(target).context("无法访问目标目录。")? {
            ensure!(
                !target
                    .join(&name)
                    .try_exists()
                    .context("无法检查目标文件。")?,
                "此实例已有同名文件。"
            );
        }
        let staged = copy(path, game, job).context("复制失败，请检查文件大小、权限和可用空间。")?;
        description(staged.path(), kind, false)
            .with_context(|| format!("无法识别为{}，请检查 ZIP 内容。", kind.title()))?;
        Ok((name, staged))
    }

    /// 临时文件仅在页面确认仍允许新增后发布，重名时拒绝覆盖。
    pub fn publish(mut self, item: &Instance, kind: Kind) -> Result<(usize, Option<String>)> {
        let _guard = item.cover_guard()?;
        let game = item.game_dir();
        ensure!(
            dir(&game)?
                && self
                    .staged
                    .iter()
                    .all(|(_, file)| file.path().parent() == Some(game.as_path())),
            "实例已变化。"
        );
        let folder = game.join(kind.folder());
        let mut added = 0;
        if !self.staged.is_empty() {
            ensure_dir(&folder)?;
            // 持有目标目录句柄直到整批完成，防止发布期间目录被换成链接。
            let _folder = crate::library::identify_directory(&folder)?;
            for (name, file) in std::mem::take(&mut self.staged) {
                let path = folder.join(name);
                // 同批重名或校验后出现的文件也由系统独占创建保护，无需先删除旧文件。
                if let Err(error) = file.persist_noclobber(&path) {
                    let reason = if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                        "已有同名文件，已跳过。"
                    } else {
                        "无法写入，请检查目录权限和可用空间。"
                    };
                    self.skip(&path, anyhow::Error::new(error.error).context(reason));
                } else {
                    added += 1;
                }
            }
        }
        let problem = self.first.map(|first| {
            if added + self.failed == 1 {
                first
            } else {
                format!("已导入 {added} 个，跳过 {} 个。{first}", self.failed)
            }
        });
        Ok((added, problem))
    }
}

pub(super) fn export(item: &Instance, kind: Kind, row: &Entry, job: &Job) -> Result<()> {
    let Some(dest) = rfd::FileDialog::new()
        .set_file_name(&row.name)
        .set_title("另存为")
        .save_file()
    else {
        return Ok(());
    };
    job.check()?;
    let src = row.check(item, kind)?;
    ensure!(
        src.extension() == dest.extension(),
        "请保留原文件的扩展名。"
    );
    ensure!(!dest.try_exists()?, "目标已存在，请使用新的文件名。");
    let folder = dest.parent().context("保存目录无效。")?;
    let temp = copy(&src, folder, job)?;
    job.check()?;
    temp.persist_noclobber(dest).context("无法保存文件。")?;
    Ok(())
}
