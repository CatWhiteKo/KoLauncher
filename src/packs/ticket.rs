//! 队列只存项目和发布编号，恢复时通过固定平台重新核验，绝不从本地队列读取下载地址或命令。
use super::*;
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub source: Source,
    pub kind: Kind,
    pub id: String,
    pub release: Option<String>,
    pub name: String,
}
impl Ticket {
    pub fn new(p: &Project, r: Option<&Release>) -> Self {
        Self {
            source: p.source,
            kind: p.kind,
            id: p.id.clone(),
            release: r.map(|v| v.id.clone()),
            name: p.name.clone(),
        }
    }
    pub fn resolve(&self, mc: &str, loader: &str, job: &Job) -> Result<(Project, Option<Release>)> {
        // 平台标识只允许官方格式。目录缓存和展示用名称不能决定依赖路径或文件摘要。
        for key in std::iter::once(&self.id).chain(self.release.iter()) {
            ensure!(
                match self.source {
                    Source::Modrinth => modrinth::id(key),
                    _ => key
                        .parse::<i32>()
                        .is_ok_and(|n| n > 0 && n.to_string() == *key),
                },
                "队列中的平台编号无效。"
            );
        }
        let mut query = Query {
            source: self.source,
            kind: self.kind,
            mc: mc.to_owned(),
            loader: loader.to_owned(),
            limit: 30,
            ..Default::default()
        };
        query.validate()?;
        let mut p = Project {
            source: self.source,
            kind: self.kind,
            id: self.id.clone(),
            name: String::new(),
            author: String::new(),
            description: String::new(),
            website: String::new(),
            icon: String::new(),
            data: Arc::new(serde_json::json!({"id": self.id.parse::<u64>().ok()})),
        };
        job.check()?;
        match self.source {
            Source::CurseForge => p = p.confirm_source(job)?,
            Source::Modrinth => {
                let data = modrinth::details(&p, job)?;
                p.name = text(&data["title"]).to_owned();
                p.website = format!(
                    "https://modrinth.com/{}/{}",
                    text(&data["project_type"]),
                    p.id
                );
                p.data = Arc::new(data);
            }
            Source::Ftb => {
                let data = ftb::details(&p, job)?;
                p.name = text(&data["name"]).to_owned();
                p.website = format!("https://www.feed-the-beast.com/modpacks/{}", p.id);
            }
        }
        ensure!(
            p.id == self.id && valid_text(&p.name, 256),
            "项目身份已变化。"
        );
        let Some(id) = &self.release else {
            return Ok((p, None));
        };
        // 精确版本从原项目分页查找，发布被删除时交还选择权，不自动换成最新构建。
        loop {
            job.check()?;
            query.validate()?;
            let page = fetch_versions(&query, &p, job)?;
            if let Some(r) = page.items.into_iter().find(|r| &r.id == id) {
                r.validate_file(&p)?;
                return Ok((p, Some(r)));
            }
            query.offset += query.limit;
            ensure!(
                query.offset < page.total && query.offset < 10000,
                "找不到原先选择的发布版本，请重新选择。"
            );
        }
    }
}
