//! 离线验签、在线下载和退出交接共用同一套发布包身份与流式校验。
use crate::{io, job::Job};
use anyhow::{Context, Result, ensure};
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Path};

// 公钥随启动器编译，不能从发布资产、用户配置或运行时环境中替换。
pub(super) const PUBLIC_KEY: &str = env!("KO_UPDATE_PUBLIC_KEY");

// Arch 的包名遵守 pacman 约定，pkgrel 和架构均包含在签名覆盖的后缀内。
const ARCH_PACKAGE: &str = "-1-x86_64.pkg.tar.zst";
fn prefix(target: &str) -> &'static str {
    if target == ARCH_PACKAGE {
        "kolauncher-"
    } else {
        "KoLauncher-"
    }
}

/// 从受信任的清单中提取唯一匹配项，版本和目标平台均是签名覆盖的文件名的一部分。
pub(super) fn expected(
    key: &[u8],
    sums: &[u8],
    signature: &[u8],
    name: &str,
    target: &str,
) -> Result<[u8; 32]> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(sums, signature)
        .map_err(|_| anyhow::anyhow!("发布签名无效，请勿安装此文件。"))?;
    let version = name
        .strip_prefix(prefix(target))
        .and_then(|s| s.strip_suffix(target))
        .context("请选择与当前系统和架构匹配的 KoLauncher 发布包。")?;
    let version = Version::parse(version).context("发布包版本格式不正确。")?;
    ensure!(
        version.pre.is_empty()
            && version.build.is_empty()
            && version >= Version::parse(env!("CARGO_PKG_VERSION"))?,
        "版本早于当前版本或不属于正式版，未通过更新检查。"
    );
    // 与 sha256sum 的两空格格式一致，只按文件名精确匹配，不解释清单中的路径。
    let mut result = None;
    for line in std::str::from_utf8(sums)?.lines() {
        let (digest, file) = line.split_once("  ").context("发布清单格式错误。")?;
        if file == name {
            ensure!(result.is_none(), "发布清单中存在重复的文件名。");
            let mut value = [0; 32];
            hex::decode_to_slice(digest, &mut value).context("清单中的 SHA-256 格式错误。")?;
            result = Some(value);
        }
    }
    result.context("已签名的清单中没有此文件，请核对版本和原始文件名。")
}

pub(super) fn target() -> Result<&'static str> {
    // 使用本程序的编译目标，避免将其他架构或其他平台的压缩包标记为可用。
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "-Windows-x86_64.zip",
        ("linux", "x86_64") => "-Linux-x86_64.tar.gz",
        ("macos", "aarch64") => "-macOS-arm64.zip",
        _ => anyhow::bail!("当前平台没有匹配的官方发布包。"),
    };
    Ok(target)
}

/// 从检查新版到系统交接始终携带同一个安装目标，不能由下载地址或文件关联选择安装程序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Installer {
    Setup,
    Pacman,
    Deb,
    Dmg,
}

impl Installer {
    pub(super) fn current() -> Result<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => Ok(Self::Setup),
            ("macos", "aarch64") => Ok(Self::Dmg),
            ("linux", "x86_64") => {
                // 部分 Arch 衍生版没有 arch-release。Debian 上单独装了 pacman 工具时仍应选 DEB。
                let arch = Path::new("/etc/arch-release").is_file();
                let debian = Path::new("/etc/debian_version").is_file();
                if arch || (!debian && Path::new("/usr/bin/pacman").is_file()) {
                    Ok(Self::Pacman)
                } else if debian || Path::new("/usr/bin/dpkg").is_file() {
                    Ok(Self::Deb)
                } else {
                    anyhow::bail!("当前 Linux 系统没有匹配的官方安装包。")
                }
            }
            _ => anyhow::bail!("当前平台没有匹配的官方安装包。"),
        }
    }

    pub(super) fn suffix(self) -> &'static str {
        match self {
            Self::Setup => "-Windows-x86_64-Setup.exe",
            Self::Pacman => ARCH_PACKAGE,
            Self::Deb => "-Linux-x86_64.deb",
            Self::Dmg => "-macOS-arm64.dmg",
        }
    }

    pub(super) fn filename(self, version: &Version) -> String {
        let suffix = self.suffix();
        format!("{}{version}{suffix}", prefix(suffix))
    }
}

/// 先拒绝链接，再核对已打开的常规文件。Windows 同时禁止写入和替换，直至安装程序启动。
pub(super) fn open_package(path: &Path) -> Result<fs::File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        io::regular(&metadata) && metadata.is_file() && metadata.len() > 0,
        "需要选择非空的常规文件。"
    );
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && io::regular(&opened) && opened.len() == metadata.len(),
        "校验期间安装包已被替换。"
    );
    Ok(file)
}

pub(super) fn check(path: &Path, job: &Job) -> Result<String> {
    verify_file(path, Some(job), &open_package(path)?)
}

/// 文件名、签名清单仍取自本次下载目录；摘要只从即将交给安装工具的已打开文件读取。
pub(super) fn verify_file(path: &Path, job: Option<&Job>, mut file: &fs::File) -> Result<String> {
    ensure!(!PUBLIC_KEY.is_empty(), "当前构建没有内置发布公钥。");
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("文件名不正确。")?;
    // 离线检查允许核验同架构 Linux 的两种系统包，在线安装另外严格限定本机包管理器。
    let archive = target()?;
    let target = if name.ends_with(archive) {
        archive
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        if name.ends_with(ARCH_PACKAGE) {
            ARCH_PACKAGE
        } else {
            Installer::Deb.suffix()
        }
    } else {
        Installer::current()?.suffix()
    };
    let sums = io::read_limited(&path.with_file_name("SHA256SUMS"), 16384)
        .context("无法读取同目录的 SHA256SUMS，请下载对应版本的校验清单。")?;
    let signature = io::read_limited(&path.with_file_name("SHA256SUMS.sig"), 64)
        .context("无法读取同目录的 SHA256SUMS.sig，请下载对应版本的签名。")?;
    let digest = expected(&hex::decode(PUBLIC_KEY)?, &sums, &signature, name, target)?;

    // 在工作线程逐块计算哈希，关闭窗口后及时取消。仅读取普通文件，不解压或执行包内内容。
    let mut remaining = file.metadata()?.len();
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        if let Some(job) = job {
            job.check()?;
        }
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(count as u64)
            .context("校验期间安装包大小发生变化。")?;
        hasher.update(&buffer[..count]);
    }
    ensure!(
        remaining == 0 && hasher.finalize()[..] == digest,
        "SHA-256 与已签名的清单不符，请勿安装此文件。"
    );
    Ok(name.to_owned())
}

#[cfg(test)]
#[test]
fn signed_manifest_binds_name_hash_and_platform() -> Result<()> {
    use ring::signature::{Ed25519KeyPair, KeyPair};
    // 一次性内存测试密钥。无真实发布凭据、网络请求或磁盘文件。
    let pair = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(pair.as_ref()).unwrap();
    let key = pair.public_key().as_ref();
    let target = "-Windows-x86_64.zip";
    let name = format!("KoLauncher-{}{target}", env!("CARGO_PKG_VERSION"));
    let hash = Sha256::digest(b"example");
    let mut sums = format!("{}  {name}\n", hex::encode(hash)).into_bytes();
    // 同一份清单应能同时验证便携包和原生 pacman 包，并拒绝使用错误的包名大小写。
    let arch = format!("kolauncher-{}{ARCH_PACKAGE}", env!("CARGO_PKG_VERSION"));
    sums.extend_from_slice(format!("{}  {arch}\n", hex::encode(hash)).as_bytes());
    // 同一版本的安装器和便携归档不能相互替用，即使两者都列在同一份签名清单中。
    let setup = "-Windows-x86_64-Setup.exe";
    let installer = format!("KoLauncher-{}{setup}", env!("CARGO_PKG_VERSION"));
    sums.extend_from_slice(format!("{}  {installer}\n", hex::encode(hash)).as_bytes());
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let mac = Installer::Dmg.filename(&current);
    let deb = Installer::Deb.filename(&current);
    assert_eq!(Installer::Pacman.filename(&current), arch);
    assert_eq!(mac, format!("KoLauncher-{current}-macOS-arm64.dmg"));
    assert_eq!(deb, format!("KoLauncher-{current}-Linux-x86_64.deb"));
    for file in [&mac, &deb] {
        sums.extend_from_slice(format!("{}  {file}\n", hex::encode(hash)).as_bytes());
    }
    let signature = pair.sign(&sums);
    let sig = signature.as_ref();
    assert_eq!(
        expected(key, &sums, sig, &mac, Installer::Dmg.suffix())?[..],
        hash[..]
    );
    assert_eq!(
        expected(key, &sums, sig, &deb, Installer::Deb.suffix())?[..],
        hash[..]
    );
    assert!(expected(key, &sums, sig, &deb, ARCH_PACKAGE).is_err());
    assert!(expected(key, &sums, sig, &mac, "-macOS-arm64.zip").is_err());
    assert_eq!(expected(key, &sums, sig, &installer, setup)?[..], hash[..]);
    assert!(expected(key, &sums, sig, &name, setup).is_err());
    assert_eq!(expected(key, &sums, sig, &name, target)?[..], hash[..]);
    assert_eq!(
        expected(key, &sums, sig, &arch, ARCH_PACKAGE)?[..],
        hash[..]
    );
    let wrong_case = arch.replace("kolauncher-", "KoLauncher-");
    assert!(expected(key, &sums, sig, &wrong_case, ARCH_PACKAGE).is_err());
    assert!(expected(key, &sums, sig, &arch, target).is_err());
    assert!(expected(key, &sums, sig, &name, "-macOS-arm64.zip").is_err());
    sums[0] ^= 1;
    assert!(expected(key, &sums, sig, &name, target).is_err());
    Ok(())
}
