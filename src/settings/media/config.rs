//! 游戏选项仅更新当前字段，保留原换行、注释、模组注册的资源包及其相对顺序。
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Texture,
    Single,
    Plain,
    Prefix,
    Iris,
    Oculus,
    Optifine,
}

impl Format {
    /// 新旧资源包的目录和标识格式不同。快照使用官方发行日期判断所属代际。
    pub fn resources(item: &Instance) -> Self {
        let v = item.metadata().unwrap_or_default();
        let date = v["releaseTime"].as_str().and_then(|s| s.get(..10));
        let minor = item
            .version
            .strip_prefix("1.")
            .and_then(|s| s.split(['.', '-', ' ']).next()?.parse::<u32>().ok());
        if crate::game::legacy_textures(&item.version, &v) {
            Self::Texture
        } else if minor == Some(6) || date.is_some_and(|d| d < "2013-09-05") {
            Self::Single
        } else if minor.is_some_and(|n| n < 13) || date.is_some_and(|d| d < "2018-07-18") {
            Self::Plain
        } else {
            Self::Prefix
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Iris => "config/iris.properties",
            Self::Oculus => "config/oculus.properties",
            Self::Optifine => "optionsshaders.txt",
            _ => "options.txt",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Iris => "Iris",
            Self::Oculus => "Oculus",
            Self::Optifine => "OptiFine",
            _ => "Minecraft",
        }
    }

    fn properties(self) -> bool {
        matches!(self, Self::Iris | Self::Oculus | Self::Optifine)
    }
}

// Java Properties 使用 UTF-16 转义，写出非 ASCII 字符时不改变原文件编码。
fn property_name(text: &str) -> Result<String> {
    let mut units = Vec::new();
    let mut iter = text.chars();
    while let Some(c) = iter.next() {
        if c != '\\' {
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            continue;
        }
        let next = iter.next().context("光影包配置包含未完成的转义。")?;
        if next == 'u' {
            let hex = iter.by_ref().take(4).collect::<String>();
            ensure!(hex.len() == 4, "光影包配置中的字符转义不完整。");
            units.push(u16::from_str_radix(&hex, 16)?);
        } else {
            units.extend_from_slice(next.encode_utf16(&mut [0; 2]));
        }
    }
    Ok(String::from_utf16(&units)?)
}

fn escaped(name: &str) -> String {
    let mut value = String::new();
    for unit in name.encode_utf16() {
        match unit {
            33..=126 if unit != 92 => value.push(unit as u8 as char),
            _ => value.push_str(&format!("\\u{unit:04X}")),
        }
    }
    value
}

/// 缓存配置原文并在每次提交前复核，防止覆盖玩家在外部修改的设置。
pub(super) struct Config {
    pub format: Format,
    path: PathBuf,
    original: Option<String>,
    active: Vec<String>,
    incompatible: Vec<String>,
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(Some(String::from_utf8(io::read_limited(
            path,
            io::MAX_CONFIG,
        )?)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// options.txt 只在第一个冒号处分割，包名等字段的其他冒号不参与解析。
fn field(line: &str, properties: bool) -> Option<(&str, &str)> {
    let line = line.trim_start_matches('\u{feff}').trim_start();
    if line.starts_with(['#', '!']) {
        return None;
    }
    if properties {
        let (k, v) = line.split_once(['=', ':'])?;
        Some((k.trim_end(), v.trim_start()))
    } else {
        line.split_once(':')
    }
}

impl MediaBatch {
    /// 分享只承认媒体页实际管理的三个相对路径，不按扩展名或文件名后缀猜测配置类型。
    pub(crate) fn is_shader_config(path: &str) -> bool {
        [Format::Iris, Format::Oculus, Format::Optifine]
            .iter()
            .any(|format| format.path() == path)
    }

    /// 只处理已核对来源摘要的内存副本。沿用启停时的 Java 属性解码和 UTF-16 转义规则。
    pub(crate) fn rewrite_shader_config(
        path: &str,
        bytes: &[u8],
        names: &HashMap<String, String>,
    ) -> Result<String> {
        ensure!(Self::is_shader_config(path), "不支持的光影配置路径。");
        let input = std::str::from_utf8(bytes).context("无法解析所选光影配置的编码。")?;
        let mut output = String::with_capacity(input.len());
        let mut continued = false;
        for line in input.split_inclusive('\n') {
            // 只匹配独立属性；其他键的续行即使形似 shaderPack 也不参与改写。
            let body = line.trim_end_matches(['\r', '\n']);
            let continuation = continued;
            continued = (continuation || !body.trim_start().starts_with(['#', '!']))
                && (body.len() - body.trim_end_matches('\\').len()) % 2 == 1;
            if !continuation && let Some(("shaderPack", value)) = field(body, true) {
                let raw = value.trim_end();
                let local = property_name(raw)?;
                if let Some(official) = names.get(&local) {
                    // 只替换值本身，原样保留 BOM、缩进、分隔符、尾部空白、换行以及 enableShaders。
                    let start = body.len() - value.len();
                    output.push_str(&line[..start]);
                    output.push_str(&escaped(official));
                    output.push_str(&line[start + raw.len()..]);
                    ensure!(output.len() as u64 <= io::MAX_CONFIG, "导出的光影配置过大。");
                    continue;
                }
            }
            output.push_str(line);
        }
        ensure!(output.len() as u64 <= io::MAX_CONFIG, "导出的光影配置过大。");
        Ok(output)
    }
}

impl Config {
    fn load(game: &Path, mut format: Format) -> Result<Self> {
        let path = game.join(format.path());
        let original = read(&path)?;
        let mut properties = HashMap::new();
        for row in original.as_deref().unwrap_or_default().lines() {
            if let Some((k, v)) = field(row, format.properties()) {
                properties.insert(k, v);
            }
        }
        let get = |name: &str| properties.get(name).copied();
        let mut incompatible = Vec::new();
        let mut active = if format.properties() {
            let name = property_name(get("shaderPack").unwrap_or_default())?;
            if matches!(name.as_str(), "" | "OFF" | "(internal)")
                || get("enableShaders") == Some("false")
            {
                vec![]
            } else {
                vec![name]
            }
        } else if matches!(format, Format::Texture | Format::Single)
            && get("resourcePacks").is_none()
        {
            get("skin")
                .filter(|s| !matches!(*s, "" | "Default"))
                .map(|n| vec![n.to_owned()])
                .unwrap_or_default()
        } else {
            let packs: Vec<String> = serde_json::from_str(get("resourcePacks").unwrap_or("[]"))
                .context("无法解析 options.txt 的资源包列表，请在游戏中检查。")?;
            incompatible = serde_json::from_str(get("incompatibleResourcePacks").unwrap_or("[]"))?;
            if packs.iter().any(|s| s.starts_with("file/")) {
                format = Format::Prefix;
            } else if matches!(format, Format::Texture | Format::Single) {
                format = Format::Plain;
            }
            packs
        };
        // options.txt 中最后一项优先级最高，界面以自上而下的覆盖顺序展示。
        active.reverse();
        Ok(Self {
            format,
            path,
            original,
            active,
            incompatible,
        })
    }

    fn matches(&self, id: &str, name: &str) -> bool {
        // 现代客户端中的 vanilla 等裸标识可能指向内置包，不应被同名文件夹开关移除。
        if self.format == Format::Prefix {
            id.strip_prefix("file/") == Some(name)
        } else {
            id == name
        }
    }

    pub fn rank(&self, name: &str) -> Option<usize> {
        self.active.iter().position(|id| self.matches(id, name))
    }

    pub fn multiple(&self) -> bool {
        matches!(self.format, Format::Plain | Format::Prefix)
    }

    pub fn change(&self, item: &Instance, name: &str, neighbor: Option<&str>) -> Result<()> {
        let game = item.game_dir();
        let _guard = item.cover_guard()?;
        ensure!(
            dir(&game)? && self.path == game.join(self.format.path()),
            "实例配置位置已变化。"
        );
        if self.format.properties() && self.format != Format::Optifine {
            let parent = game.join("config");
            ensure_dir(&parent)?;
        }
        let mut order = self.active.clone();
        let mut edits = Vec::new();
        let active = self.rank(name);
        if let Some(other) = neighbor {
            // 仅交换两个目标元素，模组或内置资源包不参与排序，仍保留其原始槽位。
            order.swap(
                active.context("未启用资源包。")?,
                self.rank(other).context("资源包已变化。")?,
            );
        } else if active.is_some() {
            order.retain(|id| !self.matches(id, name));
            if self.incompatible.iter().any(|id| self.matches(id, name)) {
                let keep: Vec<_> = self
                    .incompatible
                    .iter()
                    .filter(|id| !self.matches(id, name))
                    .collect();
                edits.push(("incompatibleResourcePacks", serde_json::to_string(&keep)?));
            }
        } else {
            if !self.multiple() {
                order.clear();
            }
            let id = if self.format == Format::Prefix {
                format!("file/{name}")
            } else {
                name.to_owned()
            };
            order.insert(0, id);
        }
        let single = order.first().map(String::as_str);
        if self.format.properties() {
            let off = if self.format == Format::Optifine {
                "OFF"
            } else {
                ""
            };
            edits.push(("shaderPack", escaped(single.unwrap_or(off))));
            if self.format != Format::Optifine {
                edits.push(("enableShaders", single.is_some().to_string()));
            }
        } else if self.multiple() {
            order.reverse();
            edits.push(("resourcePacks", serde_json::to_string(&order)?));
        } else {
            edits.push(("skin", single.unwrap_or("Default").to_string()));
        }
        let base = self.original.as_deref().unwrap_or_default();
        let sep = if self.format.properties() { '=' } else { ':' };
        let newline = if base.contains("\r\n") { "\r\n" } else { "\n" };
        let mut output = String::new();
        let mut seen = std::collections::HashSet::new();
        for line in base.split_inclusive('\n') {
            if let Some((key, _)) = field(line, self.format.properties())
                && let Some((_, value)) = edits.iter().find(|(k, _)| *k == key)
            {
                ensure!(seen.insert(key), "配置包含重复字段 {key}，请先检查文件。");
                if line.starts_with('\u{feff}') {
                    output.push('\u{feff}');
                }
                output.push_str(&format!("{key}{sep}{value}{newline}"));
            } else {
                output.push_str(line);
            }
        }
        for (key, value) in edits {
            if !seen.contains(key) {
                if !output.is_empty() && !output.ends_with('\n') {
                    output.push_str(newline);
                }
                output.push_str(&format!("{key}{sep}{value}{newline}"));
            }
        }
        ensure!(
            read(&self.path)? == self.original,
            "游戏配置已被外部修改，请刷新列表后重试。"
        );
        io::write_atomic(&self.path, output.as_bytes())
    }
}

/// 仅选择有据可查的光影配置。多套模组共存时在界面上列出目标，避免同时写多个文件。
pub(super) fn configs(game: &Path, kind: Kind) -> Result<Vec<Config>> {
    match kind {
        Kind::Photo => Ok(vec![]),
        Kind::Pack(format) => Ok(vec![Config::load(game, format)?]),
        Kind::Shaders => {
            let mut formats = Vec::new();
            let mods = game.join("mods");
            let mut names = Vec::new();
            if dir(&mods)? {
                for entry in fs::read_dir(mods)? {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.ends_with(".jar") && entry.file_type()?.is_file() {
                        names.push(name);
                    }
                }
            }
            let config = dir(&game.join("config"))?;
            for (format, prefix) in [
                (Format::Iris, "iris"),
                (Format::Oculus, "oculus"),
                (Format::Optifine, "optifine"),
            ] {
                let exists = (format == Format::Optifine || config)
                    && game.join(format.path()).try_exists()?;
                let installed = names.iter().any(|name| {
                    let name = if format == Format::Optifine {
                        name.strip_prefix("preview_").unwrap_or(name)
                    } else {
                        name
                    };
                    name.strip_prefix(prefix)
                        .is_some_and(|tail| tail.starts_with(['-', '_', '.']))
                });
                if installed || exists {
                    let cfg = Config::load(game, format)?;
                    if installed {
                        formats.insert(0, cfg);
                    } else {
                        formats.push(cfg);
                    }
                }
            }
            Ok(formats)
        }
    }
}

/// 在独立临时库里核对资源包优先级、同名内置项、外部编辑保护及 Java Unicode 属性往返。
#[cfg(test)]
#[test]
fn resource_priority_and_shader_names() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("instances").join("media");
    let game = path.join(".minecraft");
    fs::create_dir_all(&game)?;
    io::write_json(
        &path.join("version.json"),
        &serde_json::json!({"id":"1.21.1"}),
    )?;
    crate::library::stage_instance(&path, "media", "1.21.1")?;
    let library = crate::library::Library::open(temp.path().to_owned())?;
    let item = &library.instances[0];
    let options = game.join("options.txt");
    fs::write(
        &options,
        concat!(
            "lang:zh_cn\r\n",
            r#"resourcePacks:["vanilla","file/a.zip","mod:id","file/b.zip"]"#,
            "\r\n"
        ),
    )?;
    let config = Config::load(&game, Format::Prefix)?;
    assert_eq!(config.rank("b.zip"), Some(0));
    assert!(config.rank("vanilla").is_none());
    config.change(item, "a.zip", Some("b.zip"))?;
    assert_eq!(
        fs::read_to_string(&options)?,
        concat!(
            "lang:zh_cn\r\n",
            r#"resourcePacks:["vanilla","file/b.zip","mod:id","file/a.zip"]"#,
            "\r\n"
        )
    );
    assert!(config.change(item, "a.zip", None).is_err());
    let shader = "云层 光影🌤.zip";
    Config::load(&game, Format::Iris)?.change(item, shader, None)?;
    assert_eq!(Config::load(&game, Format::Iris)?.rank(shader), Some(0));
    fs::create_dir_all(game.join("mods"))?;
    fs::write(game.join("mods/preview_OptiFine_1.8.9_HD_U_M6_pre2.jar"), [])?;
    assert!(configs(&game, Kind::Shaders)?[0].format == Format::Optifine);
    Ok(())
}
