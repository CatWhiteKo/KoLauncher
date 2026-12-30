//! 从平台实际发布构建游戏版本与加载器矩阵。一个格子必须由同一发布同时声明两个维度。
use super::*;
use crate::{
    game::{LoaderVersion, ModLoader},
    packs::{Project, Query, minecraft_version, modrinth, rows, text},
};
use jiff::Timestamp;

pub(crate) const MAX_PICKS: usize = 32;
const KINDS: [ModLoader; 4] = [
    ModLoader::Fabric,
    ModLoader::Quilt,
    ModLoader::Forge,
    ModLoader::NeoForge,
];

// 游戏下标对应当前 Mojang 目录的顺序。每个项目在同一组合上只保留最新可核验的正式版。
type Pair = (usize, ModLoader);
type Releases = HashMap<Pair, (Timestamp, Arc<Candidate>)>;

pub(crate) struct Coverage {
    pub(crate) mc: String,
    pub(crate) kind: ModLoader,
    pub(crate) missing: Vec<usize>,
    files: Vec<Option<Arc<Candidate>>>,
}

pub(crate) struct Matrix {
    projects: Vec<Choice>,
    pub(crate) targets: Vec<Coverage>,
}

pub(crate) struct Builds {
    matrix: Arc<Matrix>,
    target: usize,
    pub(crate) entries: Vec<LoaderVersion>,
}

/// 单站响应本身有字节限制；再约束连续翻页、版本笛卡尔展开和常驻的依赖关系总量。
#[derive(Default)]
struct Budget {
    releases: usize,
    pairs: usize,
    edges: usize,
}

impl Budget {
    fn account(&mut self, amount: usize) -> Result<()> {
        self.releases += amount;
        ensure!(
            self.releases <= 32_768,
            "所选模组的历史发布过多，请减少项目后重试。"
        );
        Ok(())
    }
}

struct Index<'a> {
    games: &'a HashMap<String, usize>,
    budget: &'a mut Budget,
    releases: Releases,
    invalid: Option<anyhow::Error>,
}

impl Index<'_> {
    /// CurseForge 将游戏与加载器混排在 gameVersions，Modrinth 分列。两者都不猜无标签发布的加载器。
    fn collect(
        &mut self,
        games: &[Value],
        loaders: &[Value],
        date: &str,
        curse: bool,
        parse: impl FnOnce(&str, ModLoader) -> Result<Candidate>,
    ) -> Result<()> {
        ensure!(
            games.len() <= 1024 && loaders.len() <= 1024,
            "单个发布的适配标签过多。"
        );
        let kinds: Vec<_> = KINDS
            .into_iter()
            .filter(|kind| {
                loaders.iter().any(|value| {
                    let name = text(value);
                    if curse {
                        name.eq_ignore_ascii_case(kind.id())
                    } else {
                        name == kind.id()
                    }
                })
            })
            .collect();
        let versions: Vec<_> = games
            .iter()
            .map(text)
            .filter_map(|mc| self.games.get(mc).map(|&index| (index, mc)))
            .collect();
        let (Some(&kind), Some(&(_, mc))) = (kinds.first(), versions.first()) else {
            return Ok(());
        };
        self.budget.pairs += kinds.len() * versions.len();
        ensure!(self.budget.pairs <= 262_144, "模组适配组合过多。");
        // 同一个发布只校验一次主附件和声明；其余格子共享相同身份，避免重复保存地址和依赖。
        let parsed = date
            .parse::<Timestamp>()
            .context("平台发布日期无效。")
            .and_then(|stamp| Ok((stamp, parse(mc, kind)?)));
        let (stamp, file) = match parsed {
            Ok(result) => result,
            Err(error) => {
                self.invalid = Some(error);
                return Ok(());
            }
        };
        self.budget.edges += file.needs.len() + file.excludes.len();
        ensure!(self.budget.edges <= 262_144, "模组历史发布包含过多关系。");
        let file = Arc::new(file);
        for (index, _) in versions {
            for &kind in &kinds {
                let pair = (index, kind);
                // 相同日期按照发布号稳定破同分，不让平台的分页顺序改变用户将要看到的文件。
                if self.releases.get(&pair).is_none_or(|(prior, other)| {
                    stamp > *prior || (stamp == *prior && file.version > other.version)
                }) {
                    self.releases.insert(pair, (stamp, file.clone()));
                }
            }
        }
        Ok(())
    }

    fn modrinth(
        &mut self,
        project: &str,
        data: &Value,
        side: Option<&'static str>,
        job: &Job,
    ) -> Result<()> {
        let entries = data
            .as_array()
            .filter(|entries| entries.len() <= 4096)
            .context("Modrinth 发布列表无效或过长。")?;
        self.budget.account(entries.len())?;
        let mut seen = HashSet::new();
        for entry in entries {
            job.check()?;
            let version = text(&entry["id"]);
            ensure!(
                entry["project_id"] == project && modrinth::id(version) && seen.insert(version),
                "Modrinth 发布项目不符或编号重复。"
            );
            if entry["version_type"] != "release"
                || entry["status"] != "listed"
                || entry["environment"] == "dedicated_server_only"
            {
                continue;
            }
            self.collect(
                rows(&entry["game_versions"]),
                rows(&entry["loaders"]),
                text(&entry["date_published"]),
                false,
                |mc, kind| {
                    let mut file = catalog::mod_candidate(
                        entry,
                        &Profile {
                            mc: mc.into(),
                            loader: kind.id().into(),
                            ..Default::default()
                        },
                    )?;
                    // 发布本身有标注时优先采用，仅在缺省时参考已确认的项目详情。
                    file.environment = file.environment.or(side);
                    Ok(file)
                },
            )?;
        }
        Ok(())
    }

    fn curse(&mut self, project: &Project, job: &Job) -> Result<()> {
        // 逐页核对项目号与文件号，不依据项目首页列出的“最近支持版本”计算交集。
        let mut query = Query {
            source: Source::CurseForge,
            kind: Kind::Mod,
            limit: 30,
            ..Default::default()
        };
        let mut seen = HashSet::new();
        loop {
            job.check()?;
            query.validate()?;
            let page = curse::versions(&query, project, job)?;
            ensure!(page.total <= 4096, "CurseForge 模组发布过多。");
            self.budget.account(page.items.len())?;
            for release in page.items {
                job.check()?;
                ensure!(
                    seen.insert(release.id.clone()),
                    "CurseForge 发布重复，请刷新重试。"
                );
                if release.data["releaseType"] != 1 || release.data["isAvailable"] != true {
                    continue;
                }
                let tags = rows(&release.data["gameVersions"]);
                self.collect(tags, tags, text(&release.data["fileDate"]), true, |_, _| {
                    catalog::curse_candidate(project, &release)
                })?;
            }
            query.offset += query.limit;
            if query.offset >= page.total {
                break;
            }
        }
        Ok(())
    }

    fn read(mut self, choice: &Choice, job: &Job) -> Result<Releases> {
        let project = catalog::confirmed(&choice.key(), job)?;
        match choice.source {
            Source::Modrinth => {
                let data = modrinth::project_data(&project, true, job)?;
                let side = crate::packs::jarinfo::Environment::modrinth(&project.data).record();
                self.modrinth(&project.id, &data, side, job)?;
            }
            Source::CurseForge => self.curse(&project, job)?,
            Source::Ftb => anyhow::bail!("不支持的模组来源。"),
        }
        // 某个旧文件不合规时仍可选择其他正式版；完全不可核验时不能把平台错误当作没有适配。
        if self.releases.is_empty()
            && let Some(error) = self.invalid
        {
            return Err(error);
        }
        Ok(self.releases)
    }
}

impl Matrix {
    pub(crate) fn compute(projects: Vec<Choice>, games: Vec<String>, job: &Job) -> Result<Self> {
        ensure!(
            (1..=MAX_PICKS).contains(&projects.len()),
            "请选择 1 至 {MAX_PICKS} 个模组。"
        );
        ensure!(
            !games.is_empty() && games.len() <= 4096,
            "请先刷新 Minecraft 版本目录。"
        );
        let mut distinct = HashSet::new();
        for choice in &projects {
            choice.validate()?;
            ensure!(distinct.insert(choice.key()), "选择了重复的模组项目。");
        }
        let positions: HashMap<_, _> = games
            .iter()
            .enumerate()
            .filter(|(_, mc)| minecraft_version(mc) && !mc.contains(' '))
            .map(|(index, mc)| (mc.clone(), index))
            .collect();
        ensure!(!positions.is_empty(), "当前没有可用于模组的游戏版本。");
        // 顺序读取各项目，任一时刻只持有一份完整原站响应；限流或取消后不会继续发起下一轮。
        let mut budget = Budget::default();
        let mut tables = Vec::with_capacity(projects.len());
        for (index, choice) in projects.iter().enumerate() {
            job.check()?;
            job.progress(&choice.name, index, projects.len());
            let table = Index {
                games: &positions,
                budget: &mut budget,
                releases: HashMap::new(),
                invalid: None,
            }
            .read(choice, job)
            .with_context(|| {
                format!(
                    "{} · {}",
                    wording("无法核对正式版", "Could not verify releases"),
                    choice.name
                )
            })?;
            tables.push(table);
        }
        Self::join(projects, &games, tables, job)
    }

    fn join(
        projects: Vec<Choice>,
        games: &[String],
        tables: Vec<Releases>,
        job: &Job,
    ) -> Result<Self> {
        // 先按官方游戏目录和固定加载器顺序取并集，再稳定地按缺项数排序，完整交集自然排在前面。
        let mut targets = Vec::new();
        for (index, mc) in games.iter().enumerate() {
            job.check()?;
            for kind in KINDS {
                let key = (index, kind);
                if !tables.iter().any(|table| table.contains_key(&key)) {
                    continue;
                }
                let files: Vec<_> = tables
                    .iter()
                    .map(|table| table.get(&key).map(|(_, file)| file.clone()))
                    .collect();
                let missing = files
                    .iter()
                    .enumerate()
                    .filter_map(|(position, file)| file.is_none().then_some(position))
                    .collect();
                targets.push(Coverage {
                    mc: mc.clone(),
                    kind,
                    missing,
                    files,
                });
            }
        }
        targets.sort_by_key(|target| target.missing.len());
        Ok(Self { projects, targets })
    }

    /// 刷新会按缺项数重新排序，只允许恢复完全相同的游戏版本和加载器。
    pub(crate) fn locate(&self, mc: &str, kind: ModLoader) -> Option<usize> {
        self.targets
            .iter()
            .position(|pair| pair.mc == mc && pair.kind == kind)
    }

    pub(crate) fn builds(self: &Arc<Self>, target: usize, job: &Job) -> Result<Builds> {
        job.check()?;
        let pair = self.targets.get(target).context("请重新选择游戏版本。")?;
        // 只为点中的组合请求官方构建，不把模组元数据当作加载器安装版本，也不逐版本联网探测。
        let entries = game::loader_versions(&pair.mc, pair.kind, job)?;
        job.check()?;
        // 空目录与查询失败要分开，重新检查时才能退回已经更新的组合列表。
        ensure!(
            entries.len() <= 8192,
            "{}",
            wording("加载器构建过多。", "Too many loader builds.")
        );
        Ok(Builds {
            matrix: self.clone(),
            target,
            entries,
        })
    }
}

impl Builds {
    pub(crate) fn matrix(&self) -> Arc<Matrix> {
        self.matrix.clone()
    }

    pub(crate) fn pair(&self) -> (&str, ModLoader) {
        let target = &self.matrix.targets[self.target];
        (&target.mc, target.kind)
    }

    /// 预览版后缀也是构建身份的一部分，不能按前缀或推荐标记回退。
    pub(crate) fn locate(&self, version: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.version == version)
    }

    pub(crate) fn review(&self, build: usize, dependencies: bool, job: &Job) -> Result<Plan> {
        let pair = &self.matrix.targets[self.target];
        let version = &self
            .entries
            .get(build)
            .context("请选择加载器构建。")?
            .version;
        let profile = Profile {
            mc: pair.mc.clone(),
            loader: pair.kind.id().into(),
            loader_version: version.clone(),
        };
        profile.validate(false)?;
        // 根项目与缺项一起占位，防止未适配的项目又被某条必需关系以其他版本悄悄装入。
        let mut positions = HashMap::new();
        let mut rows = Vec::with_capacity(pair.files.len());
        for (index, choice) in self.matrix.projects.iter().enumerate() {
            job.check()?;
            let key = choice.key();
            let candidate = pair.files[index].clone();
            ensure!(
                candidate.as_ref().is_none_or(|file| file.key == key),
                "模组发布身份已变化。"
            );
            positions.insert(key.clone(), index);
            rows.push(Row {
                name: choice.name.clone(),
                current: String::new(),
                enabled: true,
                search: String::new(),
                project: Some(key),
                replacement: None,
                status: if candidate.is_some() {
                    Status::Download
                } else {
                    Status::Unavailable
                },
                candidate,
                preferred: None,
                required_indices: Vec::new(),
            });
        }
        let mut plan = Plan {
            source: None,
            original: Arc::from([]),
            mc: pair.mc.clone(),
            loader: LoaderSelection {
                kind: pair.kind,
                version: version.clone(),
                optifine: None,
            },
            roots: rows.len(),
            rows,
            dependencies,
        };
        // 与迁移共享精确版本、传递前置、冲突及孤立依赖消除，不允许跳过失败项后冒充完整创建。
        plan.expand(&profile, &positions, HashSet::new(), job)?;
        plan.reconcile(job)?;
        job.check()?;
        Ok(plan)
    }
}

#[cfg(test)]
#[test]
fn matrix_uses_release_pairs_and_preserves_missing_roots() -> Result<()> {
    // 完全离线：同一项目两个版本的加载器不同，不能把“游戏版本并集 × 加载器并集”当成真实支持。
    let job = Job::new(&egui::Context::default(), "组合");
    let games = vec![String::from("1.21.1"), String::from("1.20.1")];
    let positions = HashMap::from([(games[0].clone(), 0), (games[1].clone(), 1)]);
    let mut budget = Budget::default();
    let mut index = Index {
        games: &positions,
        budget: &mut budget,
        releases: HashMap::new(),
        invalid: None,
    };
    let release = |id: &str, mc: &str, loader: &str, channel: &str, day: u8| {
        json!({
            "project_id":"project1","id":id,"version_type":channel,"status":"listed",
            "date_published":format!("2025-01-{day:02}T00:00:00Z"),
            "game_versions":[mc],"loaders":[loader],"dependencies":[],
            "files":[{"primary":true,"size":123,"filename":format!("{id}.jar"),
                "url":format!("https://cdn.modrinth.com/data/project1/versions/{id}/{id}.jar"),
                "hashes":{"sha1":"1".repeat(40)}}]
        })
    };
    index.modrinth(
        "project1",
        &json!([
            release("version1", "1.21.1", "fabric", "release", 2),
            release("version2", "1.20.1", "forge", "release", 3),
            release("version3", "1.20.1", "fabric", "beta", 4),
            release("version4", "1.21.1", "fabric", "release", 1)
        ]),
        Some("client_only"),
        &job,
    )?;
    let first = std::mem::take(&mut index.releases);
    assert_eq!(first.len(), 2);
    assert_eq!(first[&(0, ModLoader::Fabric)].1.version, "version1");
    assert_eq!(
        first[&(0, ModLoader::Fabric)].1.environment,
        Some("client_only")
    );
    // 混排标签中无加载器时不得猜测；只有共同支持的 Forge 组合排在缺一项的 Fabric 前面。
    let tags = json!(["1.20.1", "Forge", "Java 17"]);
    index.collect(
        rows(&tags),
        rows(&tags),
        "2025-01-04T00:00:00Z",
        true,
        |_, _| {
            let mut file = first[&(1, ModLoader::Forge)].1.as_ref().clone();
            file.key = (Source::CurseForge, "42".into());
            Ok(file)
        },
    )?;
    index.collect(
        rows(&json!(["1.21.1"])),
        &[],
        "",
        true,
        |_, _| unreachable!(),
    )?;
    let projects = vec![
        Choice {
            source: Source::Modrinth,
            id: "project1".into(),
            name: "甲".into(),
        },
        Choice {
            source: Source::CurseForge,
            id: "42".into(),
            name: "乙".into(),
        },
    ];
    let matrix = Matrix::join(projects, &games, vec![first, index.releases], &job)?;
    assert_eq!(matrix.targets.len(), 2);
    assert_eq!(matrix.targets[0].kind, ModLoader::Forge);
    assert!(matrix.targets[0].missing.is_empty());
    assert_eq!(matrix.targets[1].missing, [1]);
    // 重新检查后完整组合与推荐构建均可能换到首位；只能按原游戏、加载器、完整构建号恢复。
    assert_eq!(matrix.locate("1.21.1", ModLoader::Forge), None);
    let target = matrix.locate("1.21.1", ModLoader::Fabric).unwrap();
    assert_eq!(target, 1);
    let builds = Builds {
        matrix: Arc::new(matrix),
        target,
        entries: vec![
            LoaderVersion {
                version: "0.16.11".into(),
                recommended: true,
                preview: false,
            },
            LoaderVersion {
                version: "0.16.10".into(),
                recommended: false,
                preview: false,
            },
        ],
    };
    assert_eq!(builds.locate("0.16.10-beta"), None);
    let selected = builds.locate("0.16.10").unwrap();
    assert_eq!(selected, 1);
    // 不调用真实加载器接口，仅注入已确认构建，缺项必须保留为跳过行，不能成为自动前置。
    let plan = builds.review(selected, true, &job)?;
    assert_eq!(plan.loader.version, "0.16.10");
    assert!(plan.ready() && plan.original_count() == 2);
    assert!(matches!(plan.rows()[1].status, Status::Unavailable));
    assert!(!plan.rows()[1].replaceable());
    Ok(())
}
