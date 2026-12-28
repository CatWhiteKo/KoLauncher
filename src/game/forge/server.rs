//! 只接受实例锁定的游戏与加载器构建号。安装器和运行库由启动器核验，绝不运行实例或模板中的脚本。
use super::*;
use crate::{
    game::{Console, install},
    library::{
        identify_directory,
        network::{Mode, Network},
    },
};
use std::process::Command;

/// 进程只收到安装所需的目录和网络设置。临时文件、安装日志不会落入独立服务端或用户主目录。
pub(super) fn configure(command: &mut Command, work: &Path) -> Result<()> {
    command.arg(format!("-Djava.io.tmpdir={}", native(work)?));
    let network = Network::current();
    match network.mode {
        Mode::System => {
            command.arg("-Djava.net.useSystemProxies=true");
        }
        Mode::Direct => {}
        Mode::Manual => {
            // JVM 自带的代理参数只能表达普通 HTTP 代理。其他传输仍由支持该代理的启动器预取。
            network.proxy()?;
            let endpoint = url::Url::parse(&network.endpoint)?;
            if endpoint.scheme() == "http" {
                let host = endpoint.host_str().context("代理地址缺少主机。")?;
                let port = endpoint
                    .port_or_known_default()
                    .context("代理地址缺少端口。")?;
                for protocol in ["http", "https"] {
                    command.arg(format!("-D{protocol}.proxyHost={host}"));
                    command.arg(format!("-D{protocol}.proxyPort={port}"));
                }
            }
        }
    }
    // 文件重定向避免外部进程因管道填满而卡住，临时日志随本轮工作目录自动释放。
    // 重试时重开同一份工作日志，诊断始终取最后一次安装的输出。
    let output = fs::File::options()
        .create(true)
        .append(true)
        .open(work.join("install.log"))?;
    command.stdout(output.try_clone()?).stderr(output);
    Ok(())
}

/// 仅在出错时读取有界日志尾部，复用启动器控制台过滤敏感参数和控制符。
pub(super) fn diagnostic(work: &Path) -> String {
    use std::io::{Seek, SeekFrom};
    let fallback = "请检查 Java 和 Maven 仓库连接。";
    let read = || -> Result<Vec<u8>> {
        let mut file = fs::File::open(work.join("install.log"))?;
        file.seek(SeekFrom::Start(
            file.metadata()?.len().saturating_sub(32768),
        ))?;
        let mut tail = Vec::new();
        file.take(32768).read_to_end(&mut tail)?;
        Ok(tail)
    };
    let Ok(tail) = read() else {
        return fallback.into();
    };
    let console = Console::default();
    console.push(&String::from_utf8_lossy(&tail), true);
    let lines = console.lines();
    for (_, _, line) in lines.iter().rev().take(26).rev() {
        eprintln!("服务端安装器，{line}");
    }
    lines
        .iter()
        .rev()
        .find(|(_, _, line)| {
            let lower = line.to_ascii_lowercase();
            !lower.contains("there was an error during installation")
                && ["exception", "error", "failed", "could not"]
                    .iter()
                    .any(|s| lower.contains(s))
        })
        .map(|(_, _, line)| line.chars().take(220).collect())
        .unwrap_or_else(|| fallback.into())
}

/// 只认启动器支持的两家仓库。缺失构建号时不允许 fetch 自动挑选推荐版，否则服务端会与实例分叉。
fn exact_build(mc: &str, loader: &str, version: &str) -> Result<(Repository, String)> {
    ensure!(
        matches!(loader, "forge" | "neoforge"),
        "未知的服务端加载器。"
    );
    let repo = repository(mc, loader == "forge");
    let prefix = build_prefix(mc, repo).context("无法确认该游戏版本的加载器坐标。")?;
    ensure!(
        valid_number(version),
        "缺少有效的加载器构建号，请先检查实例版本。"
    );
    let coordinate = repo.coordinate(mc, version);
    ensure!(
        build_key(&coordinate, &prefix, repo.artifact == "forge").is_some(),
        "加载器构建号与游戏版本不匹配。"
    );
    Ok((repo, coordinate))
}

/// 服务端原版 JAR 的位置由官方安装清单声明，限定在安装目标内，拒绝把清单字段当作绝对路径。
fn vanilla_path(profile: &Value, mc: &str) -> Result<String> {
    let template = field(profile, "serverJarPath")?;
    let path = template
        .strip_prefix("{LIBRARY_DIR}/")
        .map(|tail| format!("libraries/{tail}"))
        .or_else(|| template.strip_prefix("{ROOT}/").map(str::to_owned))
        .context("安装器未声明可用的原版服务端位置。")?
        .replace("{MINECRAFT_VERSION}", mc);
    ensure!(
        crate::packs::safe_relative(&path) && !path.contains(['{', '}']) && path.ends_with(".jar"),
        "原版服务端文件名无效。"
    );
    Ok(path)
}

/// 仅检查安装器直接下载的原始服务器映射。Forge 处理后的 tsrg 与原始文本使用不同摘要。
fn incomplete_mapping(stage: &Path, profile: &Value, metadata: &Value, job: &Job) -> Result<bool> {
    let Some(raw) = profile["data"]["MOJMAPS"]["server"]
        .as_str()
        .and_then(|v| v.strip_prefix('['))
        .and_then(|v| v.strip_suffix("@txt]"))
    else {
        return Ok(false);
    };
    let (artifact, _) = mmc::gradle(raw)?;
    let name = artifact
        .strip_suffix(".jar")
        .context("映射文件坐标无效。")?;
    let path = checked_path(stage, &format!("libraries/{name}.txt"), false)?;
    if !path.try_exists()? {
        return Ok(false);
    }
    let record = &metadata["downloads"]["server_mappings"];
    let size = record["size"]
        .as_u64()
        .context("原版清单缺少服务端映射大小。")?;
    let hash = field(record, "sha1")?;
    let complete = matches_file(&path, size, hash, job)?;
    if !complete {
        eprintln!(
            "服务端映射下载不完整，应为 {size} 字节，实际 {} 字节。",
            path.metadata()?.len()
        );
    }
    Ok(!complete)
}

/// 补丁产物由游戏加载器运行时动态查找，可能不在启动参数的类路径中。只读取服务端侧的声明。
fn verify_patch(stage: &Path, profile: &Value, job: &Job) -> Result<()> {
    let Some(raw) = profile["data"]["PATCHED"]["server"].as_str() else {
        return Ok(());
    };
    let coordinate = raw
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .context("服务端补丁缺少 Maven 坐标。")?;
    let relative = format!("libraries/{}", mmc::gradle(coordinate)?.0);
    let path = checked_path(stage, &relative, false)?;
    let size = path
        .metadata()
        .with_context(|| format!("安装器没有生成补丁文件 {relative}。"))?
        .len();
    ensure!((1..=JAR_LIMIT).contains(&size), "服务端补丁大小异常。");
    if let Some(hash) = profile["data"]["PATCHED_SHA"]["server"].as_str() {
        let hash = hash.trim_matches('\'');
        ensure!(
            matches_file(&path, size, hash, job)?,
            "服务端补丁校验失败。"
        );
    } else {
        // 未单列摘要的安装器同样需要生成可打开的 JAR。
        ensure!(
            !ZipArchive::new(fs::File::open(path)?)?.is_empty(),
            "服务端补丁为空。"
        );
    }
    Ok(())
}

/// 回读安装器真正生成的服务端参数。新 Forge 只指向根目录的 shim JAR，NeoForge 可使用独立的主类。
/// 直接比对官方安装器内同一份参数，避免靠猜测启动主类或查找某个容易变化的 FML 参数来判断成功。
fn verify_entry(
    stage: &Path,
    repo: Repository,
    coordinate: &str,
    installer: &[u8],
    profile: &Value,
    job: &Job,
) -> Result<String> {
    let name = if cfg!(windows) {
        "win_args.txt"
    } else {
        "unix_args.txt"
    };
    let group = repo.group.replace('.', "/");
    let entry = format!("libraries/{group}/{}/{coordinate}/{name}", repo.artifact);
    // 部分官方构建只发布可执行的 shim。只有安装清单明确指向它且归档本身没有参数时才能直启。
    let declared = format!("{}:{}:{coordinate}:shim", repo.group, repo.artifact);
    let shim = format!("{}-{coordinate}-shim.jar", repo.artifact);
    let expected = match installer_file(installer, &format!("data/{name}")) {
        Ok(bytes) => bytes,
        Err(error)
            if profile["path"] == declared
                && matches!(
                    error.downcast_ref::<zip::result::ZipError>(),
                    Some(zip::result::ZipError::FileNotFound)
                ) =>
        {
            verify_shim(stage, installer, &group, repo, coordinate, &shim)?;
            return Ok(shim);
        }
        Err(error) => return Err(error),
    };
    let actual = read_limited(&checked_path(stage, &entry, false)?, PROFILE_LIMIT)
        .with_context(|| format!("安装器没有生成 {entry}。"))?;
    ensure!(actual == expected, "服务端启动参数与官方安装器不一致。");
    let text = std::str::from_utf8(&actual)?;
    let mut count = 0;
    // 参数中的路径均由已核验的官方文件给出，逐一核对直接启动所需的 JAR。
    for path in
        text.split(|ch: char| ch.is_whitespace() || matches!(ch, '=' | ';' | ':' | '"' | '\''))
    {
        if !path.ends_with(".jar") || !path.starts_with("libraries/") {
            continue;
        }
        job.check()?;
        let file = checked_path(stage, path, false)?;
        ensure!(
            file.is_file() && file.metadata()?.len() > 0,
            "服务端缺少运行库 {path}。"
        );
        count += 1;
    }
    // 参数入口指向 shim 时还须确认文件确实从同一安装器中提取，不能选择其他同名启动文件。
    let mut tokens = text.split_whitespace();
    if tokens.any(|token| token == "-jar") {
        let jar = tokens
            .next()
            .context("启动参数缺少服务端 JAR。")?
            .trim_matches('"');
        ensure!(
            jar == shim && profile["path"] == declared,
            "服务端引导文件与加载器不匹配。"
        );
        verify_shim(stage, installer, &group, repo, coordinate, jar)?;
    } else {
        ensure!(count > 0, "未找到服务端运行库。");
    }
    Ok(entry)
}

/// 根目录的引导 JAR 必须与安装器内同一坐标的原始工件逐字节匹配。
fn verify_shim(
    stage: &Path,
    installer: &[u8],
    group: &str,
    repo: Repository,
    coordinate: &str,
    jar: &str,
) -> Result<()> {
    let embedded = format!("maven/{group}/{}/{coordinate}/{jar}", repo.artifact);
    let original = installer_file(installer, &embedded)?;
    ensure!(
        read_limited(&checked_path(stage, jar, false)?, PROFILE_LIMIT)? == original,
        "服务端引导文件与官方安装器不一致。"
    );
    Ok(())
}

/// 在调用方提供的空白暂存目录中安装。失败或取消时仅释放本轮的两个临时目录，外层负责最终发布。
pub(crate) fn install_forge_server(
    root: &Path,
    stage: &Path,
    mc: &str,
    loader: &str,
    version: &str,
    resolve: impl FnOnce(&Value, &Job) -> Result<java::Runtime>,
    job: &Job,
) -> Result<(String, PathBuf)> {
    job.check()?;
    let (repo, coordinate) = exact_build(mc, loader, version)?;
    let title = if loader == "forge" {
        "Forge"
    } else {
        "NeoForge"
    };
    let (_guard, identity) = identify_directory(stage)?;
    ensure!(
        fs::read_dir(stage)?.next().is_none(),
        "安装目标必须是空白暂存目录。"
    );
    let folder = stage.parent().context("无法定位服务端暂存目录。")?;
    let scratch = Builder::new().prefix(".ko-installer-").tempdir_in(folder)?;
    let work = scratch.path();
    // 尚未启动过的实例也能直接开服。这里仅取官方版本描述，不准备客户端和游戏资产。
    let metadata = run(job, async {
        install::version_metadata(&async_client()?, root, mc, job).await
    })?;
    let major = required_java(&metadata)?;
    // 自动探测与缺失时的补选由启动器统一处理，安装器仍会在启动前重新检测所选文件。
    let runtime = resolve(&metadata, job)?;
    ensure!(
        runtime.compatible(major),
        "安装 {title} 需要匹配的 Java {major}。"
    );

    // 完整坐标、仓库来源和摘要均由客户端安装路径统一处理。再核对服务端安装清单与客户端是否同一构建。
    job.progress(&format!("下载 {title} {version} 官方安装器"), 0, 0);
    let (_, installer, profile) = run(job, fetch(root, mc, loader, version, job))
        .with_context(|| format!("无法获取 Minecraft {mc} 对应的 {title} {version} 安装器。"))?;
    check_identity(&profile, mc, loader, version)?;
    let installation = installer_profile(&installer, "install_profile.json")?;
    ensure!(
        installation["minecraft"] == mc && installation["version"] == profile["id"],
        "安装器声明的游戏或加载器构建号不匹配。"
    );
    let vanilla = vanilla_path(&installation, mc)?;
    let destination = checked_path(stage, &vanilla, false)?;
    // 预取原版服务端和依赖，复用启动器的 HTTPS、镜像偏好和本机已核验缓存。原始 JAR 只移入本轮目标。
    run(job, async {
        install::server_jar(&async_client()?, work, &metadata, job).await?;
        job.check()?;
        fs::create_dir_all(destination.parent().context("无法建立服务端目录。")?)?;
        fs::rename(work.join("server.jar"), &destination)?;
        libraries::prepare(root, stage, &installation, &profile, title, job).await
    })?;
    job.check()?;
    ensure!(
        identify_directory(stage)?.1 == identity,
        "服务端安装位置已改变。"
    );
    write_atomic(&work.join("installer.jar"), &installer)?;
    job.progress(&format!("安装 {title} {version} 服务端并应用补丁"), 0, 0);
    // 部分官方处理器直接保存网络响应，短读时会在下一步合并映射时报解析异常。
    // 仅在 Mojang 摘要证明该输入不完整时重试，复用同一暂存目录中已核实的依赖。
    let retries = crate::library::network::retries();
    for attempt in 0..=retries {
        let result = run_installer(&runtime.path, work, major, Some(stage), job);
        job.check()?;
        if !incomplete_mapping(stage, &installation, &metadata, job)? {
            result?;
            break;
        }
        ensure!(
            attempt < retries,
            "官方安装器未能完整下载服务端映射，请检查网络后重试。"
        );
        job.progress(
            &format!("重新下载服务端映射（{}/{retries}）", attempt + 1),
            0,
            0,
        );
    }
    // 只交还准确的系统启动入口和通过检测的 Java。此处不启动游戏服务端，也不接受协议。
    job.progress(&format!("校验 {title} 服务端"), 0, 0);
    ensure!(
        identify_directory(stage)?.1 == identity,
        "服务端目录已变化。"
    );
    verify_patch(stage, &installation, job)?;
    let entry = verify_entry(stage, repo, &coordinate, &installer, &installation, job)?;
    Ok((entry, runtime.path))
}
