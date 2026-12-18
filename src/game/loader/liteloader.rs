//! LiteLoader 在 MMC 中仍使用 SNAPSHOT 坐标。只接受已逐项核实的游戏版本、构建与依赖，
//! 不根据实例提供的仓库、启动参数或可变的最新构建地址下载代码。

use super::{checked_path, dependency, download};
use crate::{
    io,
    job::{FileAction, Job},
};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

/// 坐标决定本地路径，来源与摘要固定在同一条记录中。启动校验和安装使用同一份数据。
struct Jar {
    coordinate: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

impl Jar {
    fn verified(&self, bytes: &[u8]) -> bool {
        // 先核对原始长度，再校验完整内容。错误页、截断文件和同名的其他构建均不能进入类路径。
        bytes.len() as u64 == self.size && hex::encode(Sha256::digest(bytes)) == self.sha256
    }
}

// 从 Mojang 和 Maven Central 获取共享库，核对同仓库的 SHA-1 后固定文件长与 SHA-256。
// 两代 LaunchWrapper 和 ASM 各有对应的组件声明，不能统一替换为较新的版本。
const WRAPPER_112: Jar = Jar {
    coordinate: "net.minecraft:launchwrapper:1.12",
    url: "https://libraries.minecraft.net/net/minecraft/launchwrapper/1.12/launchwrapper-1.12.jar",
    size: 32_999,
    sha256: "57f402b626d16cc2705bf2a37add7adbb074f0ca3b3102fa6e23aa303dae682f",
};
const WRAPPER_111: Jar = Jar {
    coordinate: "net.minecraft:launchwrapper:1.11",
    url: "https://libraries.minecraft.net/net/minecraft/launchwrapper/1.11/launchwrapper-1.11.jar",
    size: 33_143,
    sha256: "e74b65b8948446982a506a96176dd8baf4688237ba4903f56ca6f667b6c7ee42",
};
const ASM_52: Jar = Jar {
    coordinate: "org.ow2.asm:asm-all:5.2",
    url: "https://repo.maven.apache.org/maven2/org/ow2/asm/asm-all/5.2/asm-all-5.2.jar",
    size: 247_787,
    sha256: "7fbffbc1db3422e2101689fd88df8384b15817b52b9b2b267b9f6d2511dc198d",
};
const ASM_503: Jar = Jar {
    coordinate: "org.ow2.asm:asm-all:5.0.3",
    url: "https://repo.maven.apache.org/maven2/org/ow2/asm/asm-all/5.0.3/asm-all-5.0.3.jar",
    size: 241_639,
    sha256: "09d44e6adddaab9fd89ea3164c439f71c755769fa8d3a940352ab3d2003b98ff",
};

struct Build {
    mc: &'static str,
    version: &'static str,
    jars: [Jar; 3],
}

// 编译期生成精确坐标与完整 URL。Jenkins 真正供玩家使用的文件带 -release 后缀，
// 但写入共享库时必须使用 MMC 清单中的标准文件名，避免取到同批次的开发版。
macro_rules! snapshot {
    ($mc:literal, $build:literal, $wrapper:ident, $asm:ident, $size:literal, $sha256:literal) => {
        Build {
            mc: $mc,
            version: concat!($mc, "-SNAPSHOT"),
            jars: [
                $wrapper,
                $asm,
                Jar {
                    coordinate: concat!("com.mumfrey:liteloader:", $mc, "-SNAPSHOT"),
                    url: concat!(
                        "https://jenkins.liteloader.com/job/LiteLoader%20",
                        $mc,
                        "/",
                        $build,
                        "/artifact/build/libs/liteloader-",
                        $mc,
                        "-SNAPSHOT-release.jar"
                    ),
                    size: $size,
                    sha256: $sha256,
                },
            ],
        }
    };
}

// 组件及依赖顺序来自 https://meta.prismlauncher.org/v1/com.mumfrey.liteloader/index.json
// 按官方 Jenkins 的固定构建号读取发行文件，与 BMCLAPI 对应版本记录和入口类交叉核对。
// 1.12.2 还与镜像实际文件逐字节比对过。运行时始终使用下表的 SHA-256 校验。
#[rustfmt::skip]
static BUILDS: &[Build] = &[
    snapshot!("1.12.2", 4, WRAPPER_112, ASM_52, 1_680_383,
        "d7d6dbfb704e5e4393d4337c4af0ba21f680a6d42b36ddae4a2c7db59885d30e"),
    snapshot!("1.12.1", 3, WRAPPER_112, ASM_503, 1_687_807,
        "cf2b8f1cf7d20f5774b39bcaf96efe8448aac5aaed07b5230d449042b3c36a13"),
    snapshot!("1.12", 9, WRAPPER_112, ASM_503, 1_687_699,
        "24fe09c49bb823a1685b4bc5f35f63c7a8c15e51e863dea5a3700f3cad3f08ad"),
    snapshot!("1.11.2", 13, WRAPPER_112, ASM_503, 1_685_422,
        "f063b4c03bb01993bfbc5bda2e74a15e9a22a98933a61e9c823e2cc1f07f2a60"),
    snapshot!("1.11", 13, WRAPPER_112, ASM_503, 1_577_336,
        "07550fd53387aa79e7862574c34042024f94fe0a7a5f42b55ef956d15bbe1943"),
    snapshot!("1.10", 4, WRAPPER_112, ASM_503, 1_397_049,
        "37fd1433112abf554ea11a3dcb835efded7d9d2b8ef0932a3d3341065ce19ba1"),
    snapshot!("1.9", 23, WRAPPER_111, ASM_503, 1_380_321,
        "a685eb2bacddbd84536c48e59df2dec2780510f4e77db835fa8b0ed2de65a605"),
    snapshot!("1.8.9", 8, WRAPPER_111, ASM_503, 1_280_555,
        "63a5ee3e0bb633176458bcc7ba014df9f72ea185c86a23dfb81723ad29cc4b03"),
];

/// 下载器只接受上述完整地址，不能仅校验 Jenkins 域名就允许访问任意项目。
pub(crate) fn allowed_url(url: &str) -> bool {
    BUILDS
        .iter()
        .any(|b| b.jars.iter().any(|jar| jar.url == url))
}

/// 以游戏版本和 LiteLoader 版本共同定位构建，拒绝相邻小版本和未经核实的构建。
fn select(mc: &str, version: &str) -> Result<&'static Build> {
    BUILDS
        .iter()
        .find(|b| b.mc == mc && b.version == version)
        .with_context(|| format!("没有适用于 Minecraft {mc} 的已核验 LiteLoader {version} 构建。"))
}

pub(crate) fn supported(mc: &str, version: &str) -> bool {
    select(mc, version).is_ok()
}

/// 依赖列表、锁文件和启动类路径均保持 MMC 的声明顺序。
pub(crate) fn coordinates(mc: &str, version: &str) -> Result<Vec<&'static str>> {
    Ok(select(mc, version)?
        .jars
        .iter()
        .map(|jar| jar.coordinate)
        .collect())
}

/// 启动只检查共享缓存。安装和修复时先找出缺失或损坏的库，确实需要下载才创建网络客户端。
pub(crate) fn libraries(
    root: &Path,
    mc: &str,
    version: &str,
    job: &Job,
    prepare: bool,
) -> Result<Vec<PathBuf>> {
    let build = select(mc, version)?;
    let mut seen = HashSet::new();
    let mut paths = Vec::with_capacity(build.jars.len());
    let mut missing = Vec::new();
    for jar in &build.jars {
        job.check()?;
        // 复用其他加载器的 Maven 路径检查，拒绝符号链接、目录联接和重复目标。
        let (path, relative) = dependency(root, jar.coordinate, &mut seen)?;
        let valid = path.try_exists()?
            && path.metadata()?.len() == jar.size
            && jar.verified(&io::read_limited(&path, jar.size)?);
        if !valid {
            ensure!(
                prepare,
                "LiteLoader 依赖 {} 缺失或损坏，请修复实例。",
                jar.coordinate
            );
            missing.push((jar, relative));
        } else if prepare {
            // 只有准备实例时需要记录复用，启动前的普通校验无需登记。
            job.track_file(&relative, jar.size, FileAction::Reuse)
                .finish();
        }
        paths.push(path);
    }
    if missing.is_empty() {
        return Ok(paths);
    }

    // 复用同一个可取消的异步任务，只下载失效条目，校验通过前将内容保留在内存中。
    io::run(job, async {
        let client = io::async_client()?;
        let total = missing.len();
        job.progress("下载 LiteLoader 依赖", 0, total);
        for (index, (jar, relative)) in missing.into_iter().enumerate() {
            job.check()?;
            // 使用固定清单中的长度显示进度，校验并写入成功后才从活动列表移走。
            let progress = job.track_file(&relative, jar.size, FileAction::Download);
            let bytes = download::loader_file(
                &client,
                jar.url,
                jar.size,
                job.tracks_install().then_some(&progress),
                Some((job, jar.sha256, true)),
            )
            .await?;
            ensure!(
                jar.verified(&bytes),
                "LiteLoader 依赖 {} 校验失败。",
                jar.coordinate
            );
            // 下载期间目录可能发生变化，写入前逐层复核，再原子替换，保留未成功更新的缓存。
            job.check()?;
            let path = checked_path(root, &format!("loader-libraries/{relative}"), false)?;
            io::write_atomic(&path, &bytes)?;
            progress.finish();
            job.progress("下载 LiteLoader 依赖", index + 1, total);
        }
        Ok(())
    })?;
    Ok(paths)
}
