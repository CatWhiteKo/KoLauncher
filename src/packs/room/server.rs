//! 只读取已登记、正在提供本轮房源的入口。陌生核心没有可信的组件声明时保留“未知”，绝不按标题猜版本。
use super::*;
use crate::{game, library::identify_directory, packs::archive::Archive};
use std::io::Read;

fn unique<'a>(mut values: impl Iterator<Item = &'a str>) -> Result<String> {
    let value = values.next().context("无法确认服务端组件版本。")?;
    ensure!(
        !value.is_empty() && values.next().is_none(),
        "服务端版本声明有歧义。"
    );
    Ok(value.to_owned())
}

fn jar(entry: &Path, job: &Job) -> Result<Profile> {
    // 只访问固定成员且限制实际解压长度。主类不是标准服务端时不把自定义核心认成原版。
    let mut jar = Archive::open(entry, None, job)?;
    let manifest = String::from_utf8(jar.member("META-INF/MANIFEST.MF", 512 * 1024, job)?)?;
    let main = unique(manifest.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case("Main-Class").then(|| value.trim())
    }))?;
    if main.starts_with("net.fabricmc.") && jar.contains_file(|name| name == "install.properties") {
        let text = String::from_utf8(jar.member("install.properties", 64 * 1024, job)?)?;
        let property = |key: &str| {
            unique(text.lines().filter_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name.trim() == key).then(|| value.trim())
            }))
        };
        return Ok(Profile {
            mc: property("game-version")?,
            loader: "fabric".into(),
            loader_version: property("fabric-loader-version")?,
        });
    }
    ensure!(
        matches!(
            main.as_str(),
            "net.minecraft.bundler.Main"
                | "net.minecraft.server.Main"
                | "net.minecraft.server.MinecraftServer"
        ),
        "该服务端未提供可核验的加载器声明。"
    );
    let mc = if jar.contains_file(|name| name == "version.json") {
        let raw = jar.member("version.json", 256 * 1024, job)?;
        serde_json::from_slice::<serde_json::Value>(&raw)?["id"]
            .as_str()
            .context("服务端缺少游戏版本。")?
            .to_owned()
    } else {
        let text = String::from_utf8(jar.member("META-INF/versions.list", 64 * 1024, job)?)?;
        unique(text.lines().filter_map(|line| line.split('\t').nth(1)))?
    };
    Ok(Profile {
        mc,
        ..Default::default()
    })
}

fn forge(root: &Path, entry: &Path) -> Result<Profile> {
    // 只按启动器支持的两种官方参数入口读取 FML 明示的版本。完全忽略 classpath、仓库和其它参数。
    let relative = entry
        .strip_prefix(root)?
        .to_str()
        .context("服务端入口无效。")?
        .replace('\\', "/");
    let parts: Vec<_> = relative.split('/').collect();
    let system = if cfg!(windows) {
        "win_args.txt"
    } else {
        "unix_args.txt"
    };
    let loader = match parts.as_slice() {
        ["libraries", "net", "minecraftforge", "forge", _, file] if *file == system => "forge",
        [
            "libraries",
            "net",
            "neoforged",
            "neoforge" | "forge",
            _,
            file,
        ] if *file == system => "neoforge",
        _ => anyhow::bail!("无法识别服务端参数入口。"),
    };
    let mut text = String::new();
    files::open(&game::checked_path(root, &relative, false)?)?
        .take(1024 * 1024 + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= 1024 * 1024, "服务端参数过大。");
    let words: Vec<_> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(|word| word.trim_matches('"'))
        .collect();
    let argument = |keys: &[&str]| {
        unique(words.iter().enumerate().filter_map(|(index, word)| {
            let (key, value) = word
                .split_once('=')
                .unwrap_or((word, words.get(index + 1).copied().unwrap_or("")));
            keys.contains(&key).then(|| value.trim_matches('"'))
        }))
    };
    Ok(Profile {
        mc: argument(&["--fml.mcVersion"])?,
        loader: loader.into(),
        loader_version: argument(&["--fml.forgeVersion", "--fml.neoForgeVersion"])?,
    })
}

pub(super) fn read(entry: &Path, job: &Job) -> Result<Manifest> {
    job.check()?;
    let is_jar = entry
        .extension()
        .is_some_and(|name| name.eq_ignore_ascii_case("jar"));
    let root = entry
        .ancestors()
        .nth(if is_jar { 1 } else { 6 })
        .context("服务端入口无效。")?;
    files::local_root(root)?;
    let (_guard, directory) = identify_directory(root)?;
    let relative = entry
        .strip_prefix(root)?
        .to_str()
        .context("服务端入口无效。")?
        .replace('\\', "/");
    let checked = game::checked_path(root, &relative, false)?;
    let identity = files::identity(&checked)?;
    let profile = if is_jar {
        jar(&checked, job)?
    } else {
        forge(root, &checked)?
    };
    profile.validate(false)?;
    let mods = inventory::read_server(root, &profile.loader, job)?;
    ensure!(
        identify_directory(root)?.1 == directory && files::identity(&checked)? == identity,
        "服务端入口在扫描期间已变化。"
    );
    let value = Manifest {
        mc: profile.mc,
        loader: profile.loader,
        build: profile.loader_version,
        mods,
    };
    value.encode()?;
    Ok(value)
}
