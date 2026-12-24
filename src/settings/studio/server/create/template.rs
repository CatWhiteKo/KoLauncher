//! 离线来源只复制运行所需的 JAR。模板的脚本、世界、玩家与协议文件不参与。
use super::*;
use zip::ZipArchive;

/// 只允许 libraries 下面的普通 JAR。部分加载器按 Maven 坐标动态查找依赖，不能仅复制显式类路径。
fn libraries(root: &Path, stage: &Path, job: &Job) -> Result<()> {
    let dir = game::checked_path(root, "libraries", true)?;
    if !dir.try_exists()? {
        return Ok(());
    }
    let mut jars = Vec::new();
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(&dir).follow_root_links(false) {
        job.check()?;
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            io::regular(&meta) && (meta.is_file() || meta.is_dir()),
            "运行库包含链接或异常文件。"
        );
        if !meta.is_file()
            || !entry
                .path()
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("jar"))
        {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("模板路径无法编码。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(packs::safe_relative(&relative), "运行库路径无效。");
        total = total.checked_add(meta.len()).context("运行库体积异常。")?;
        jars.push(relative);
    }
    io::space::require(stage, total)?;
    for (index, name) in jars.iter().enumerate() {
        job.progress(
            t("复制服务端依赖", "Copying server libraries"),
            index,
            jars.len(),
        );
        publish::copy(
            &game::checked_path(root, name, false)?,
            stage,
            name,
            None,
            job,
        )?;
    }
    Ok(())
}

/// 只读取清单和少量版本信息。绝不解压归档中的路径，且对实际解压量单独设限。
fn text(jar: &mut ZipArchive<File>, name: &str) -> Result<Option<String>> {
    let entry = match jar.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut value = String::new();
    entry.take(256 * 1024 + 1).read_to_string(&mut value)?;
    ensure!(value.len() <= 256 * 1024, "服务端 JAR 元数据过大。");
    Ok(Some(value))
}

fn manifest(jar: &mut ZipArchive<File>) -> Result<String> {
    // Java 清单允许长行折叠。只看第一个空行前的主属性，避免误取签名分段中的字段。
    let raw = text(jar, "META-INF/MANIFEST.MF")?.context("服务端 JAR 缺少启动清单。")?;
    let lines = raw.replace("\r\n", "\n").replace("\n ", "");
    Ok(lines.split("\n\n").next().unwrap_or_default().to_owned())
}

fn attribute<'a>(manifest: &'a str, key: &str) -> Option<&'a str> {
    manifest
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.trim())
}

pub(super) fn validate_jar(stage: &Path, name: &str, item: &Instance) -> Result<()> {
    let mut jar = ZipArchive::new(packs::open_local(&game::checked_path(stage, name, false)?)?)
        .context("文件不是有效的服务端 JAR。")?;
    let info = manifest(&mut jar)?;
    let main = attribute(&info, "Main-Class")
        .filter(|v| !v.is_empty())
        .context("缺少 Main-Class。")?;
    let lower = main.to_ascii_lowercase();
    ensure!(
        !lower.contains("minecraft.client")
            && !lower.ends_with("knotclient")
            && !lower.contains("installer.simpleinstaller")
            && !lower.ends_with("installer.main"),
        "请选择可独立启动的服务端，不支持客户端或安装器。"
    );
    // 可以核对的版本必须一致。第三方自定义核心没有通用版本字段，由用户明确选择可信文件。
    if let Some(properties) = text(&mut jar, "install.properties")? {
        for (key, value) in properties.lines().filter_map(|line| line.split_once('=')) {
            match key.trim() {
                "fabric-loader-version" => ensure!(
                    item.loader == "fabric" && value.trim() == item.loader_version,
                    "Fabric 启动器的加载器版本与实例不符。"
                ),
                "game-version" => {
                    ensure!(value.trim() == item.version, "服务端游戏版本与实例不符。")
                }
                _ => (),
            }
        }
    }
    if let Some(raw) = text(&mut jar, "version.json")?
        && let Ok(version) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(id) = version["id"].as_str()
    {
        ensure!(id == item.version, "服务端声明的游戏版本 {id} 与实例不符。");
    }
    if let Some(paths) = attribute(&info, "Class-Path") {
        for path in paths.split_whitespace() {
            ensure!(
                packs::safe_relative(path) && game::checked_path(stage, path, false)?.is_file(),
                "缺少服务端运行库 {path}，请提供完整模板。"
            );
        }
    }
    let class = format!("{}.class", main.replace('.', "/"));
    ensure!(
        jar.by_name(&class).is_ok() || attribute(&info, "Class-Path").is_some(),
        "服务端 JAR 中没有声明的入口类。"
    );
    Ok(())
}

pub(super) fn jar(path: &Path, template: bool, stage: &Path, job: &Job) -> Result<String> {
    let root = path.parent().context("核心缺少父目录。")?;
    packs::check_local(root)?;
    let _guard = identify_directory(root)?;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("服务端核心名称无效。")?;
    ensure!(
        name.to_ascii_lowercase().ends_with(".jar"),
        "请选择服务端 JAR。"
    );
    io::space::require(stage, fs::symlink_metadata(path)?.len())?;
    publish::copy(path, stage, name, None, job)?;
    if template {
        libraries(root, stage, job)?;
        // 模板只追加启动清单明确引用的根级依赖，不根据目录里的其他 JAR 猜入口。
        let mut jar = ZipArchive::new(packs::open_local(&stage.join(name))?)?;
        let info = manifest(&mut jar)?;
        if let Some(paths) = attribute(&info, "Class-Path") {
            for dep in paths
                .split_whitespace()
                .filter(|p| !p.contains('/') && *p != name)
            {
                ensure!(
                    packs::safe_relative(dep) && dep.to_ascii_lowercase().ends_with(".jar"),
                    "模板引用了非运行库文件。"
                );
                publish::copy(
                    &game::checked_path(root, dep, false)?,
                    stage,
                    dep,
                    None,
                    job,
                )?;
            }
        }
    }
    Ok(name.to_owned())
}
