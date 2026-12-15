//! 目录契约只负责校验与字段投影，不接触密钥或网络。
use serde_json::{Value, json};
use std::collections::HashSet;
use url::Url;
pub const MAX_FILE: u64 = 2 * 1024 * 1024 * 1024;

pub struct Plan {
    pub url: Url,
    pub body: Option<Value>,
    requested: HashSet<u64>,
    limit: usize,
}

pub fn id(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| (1..=i32::MAX as u64).contains(n))
}

fn text(value: &Value, limit: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| s.encode_utf16().count() <= limit && !s.contains(char::is_control))
}

pub fn plan(op: &str, input: &Value) -> Option<Plan> {
    // 构造完全独立的上游请求。外部字段不参与选择站点、方法或请求头。
    let mut url = Url::parse("https://api.curseforge.com/v1/").ok()?;
    let fields = input.as_object()?;
    let mut requested = HashSet::new();
    if matches!(op, "metadata" | "description") {
        // 客户端只能指定正整数编号。metadata 仅由服务内部调用，不能让用户指定上游 URL。
        let project = id(&input["projectId"])?;
        if fields.len() != 1 {
            return None;
        }
        let suffix = if op == "description" {
            "/description"
        } else {
            ""
        };
        return Some(Plan {
            url: url.join(&format!("mods/{project}{suffix}")).ok()?,
            body: None,
            limit: 1,
            requested,
        });
    }
    if matches!(op, "projects" | "files") {
        let (key, endpoint) = if op == "projects" {
            ("modIds", "mods")
        } else {
            ("fileIds", "mods/files")
        };
        let ids = input[key].as_array()?;
        if fields.len() != 1 || !(1..=50).contains(&ids.len()) {
            return None;
        }
        let mut values = vec![];
        for item in ids {
            let number = id(item)?;
            if requested.insert(number) {
                values.push(number);
            }
        }
        return Some(Plan {
            url: url.join(endpoint).ok()?,
            body: Some(json!({(key):values})),
            limit: values.len(),
            requested,
        });
    }
    // 目录与版本共用分页规则，加载器必须与明确的游戏版本同时提供。
    let search = op == "search";
    if !search && op != "versions" {
        return None;
    }
    for key in fields.keys().map(String::as_str) {
        if !matches!(key, "index" | "pageSize" | "gameVersion" | "modLoaderType")
            && !(if search {
                matches!(key, "classId" | "sortField" | "searchFilter")
            } else {
                key == "projectId"
            })
        {
            return None;
        }
    }
    let start = input["index"].as_u64()?;
    let count = input["pageSize"].as_u64()?;
    if !(1..=30).contains(&count) || start > 10000 - count {
        return None;
    }
    let version = if fields.contains_key("gameVersion") {
        text(&input["gameVersion"], 64)?
    } else {
        ""
    };
    if search {
        let class = input["classId"].as_u64()?;
        let sort = input["sortField"].as_u64()?;
        if !matches!(class, 6 | 12 | 4471 | 6552) || !matches!(sort, 2 | 3 | 6) {
            return None;
        }
        url = url.join("mods/search").ok()?;
        let mut q = url.query_pairs_mut();
        q.append_pair("gameId", "432")
            .append_pair("classId", &class.to_string())
            .append_pair("sortField", &sort.to_string())
            .append_pair("sortOrder", "desc");
        if fields.contains_key("searchFilter") {
            let filter = text(&input["searchFilter"], 128)?;
            if !filter.is_empty() {
                q.append_pair("searchFilter", filter);
            }
        }
    } else {
        url = url
            .join(&format!("mods/{}/files", id(&input["projectId"])?))
            .ok()?;
    }
    if !version.trim().is_empty() {
        url.query_pairs_mut().append_pair("gameVersion", version);
    }
    if fields.contains_key("modLoaderType") {
        let kind = input["modLoaderType"].as_u64()?;
        if version.trim().is_empty() || !matches!(kind, 1 | 4 | 5 | 6) {
            return None;
        }
        url.query_pairs_mut()
            .append_pair("modLoaderType", &kind.to_string());
    }
    url.query_pairs_mut()
        .append_pair("index", &start.to_string())
        .append_pair("pageSize", &count.to_string());
    Some(Plan {
        url,
        body: None,
        requested,
        limit: count as usize,
    })
}

pub fn cdn(host: &str) -> bool {
    host.strip_suffix(".forgecdn.net").is_some_and(|prefix| {
        prefix.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    })
}

fn trusted(value: &Value, website: bool) -> Option<Url> {
    // 在 URL 规范化前先拒绝反斜杠、用户信息、主机转义和片段。
    let raw = text(value, 8192)?;
    let (authority, _) = raw.split_once("://")?.1.split_once('/')?;
    if raw.contains(['\\', '#'])
        || !authority
            .strip_suffix(":443")
            .unwrap_or(authority)
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https" || url.as_str().len() > 8192 || url.port().is_some() {
        return None;
    }
    (if website {
        matches!(host, "curseforge.com" | "www.curseforge.com")
    } else {
        cdn(host)
    })
    .then_some(url)
}

fn project(row: &Value, class: Option<&Value>) -> Option<Value> {
    id(&row["classId"])?;
    if class.is_some_and(|c| *c != row["classId"])
        || !matches!(row["allowModDistribution"], Value::Bool(_) | Value::Null)
    {
        return None;
    }
    // 查询归属时不下发作者等展示字段，搜索才额外输出可展示的项目信息。
    let mut out = json!({"id":row["id"],"gameId":432,"classId":row["classId"],"allowModDistribution":row["allowModDistribution"]});
    if let Some(site) = trusted(&row["links"]["websiteUrl"], true) {
        out["links"] = json!({"websiteUrl":site.as_str()})
    }
    if class.is_none() {
        return Some(out);
    }
    let name = row["name"].as_str().filter(|s| !s.trim().is_empty())?;
    out["name"] = json!(name);
    if row["summary"].is_string() {
        out["summary"] = row["summary"].clone()
    }
    if let Some(count) = row["downloadCount"]
        .as_u64()
        .filter(|n| *n <= 9007199254740991)
    {
        out["downloadCount"] = json!(count)
    }
    if let Some(name) = row["authors"][0]["name"].as_str() {
        out["authors"] = json!([{"name":name}]);
    }
    if let Some(icon) = trusted(&row["logo"]["thumbnailUrl"], false) {
        out["logo"] = json!({"thumbnailUrl":icon.as_str()})
    }
    Some(out)
}

fn sha1(hashes: &Value) -> Option<String> {
    // 同一条文件记录中的多个 SHA-1 必须一致，否则仅作展示，绝不签发下载票据。
    let mut found = None;
    for hash in hashes.as_array()?.iter().filter(|h| h["algo"] == 1) {
        let digest = hash["value"].as_str()?.to_ascii_lowercase();
        if digest.len() != 40
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || found.as_ref().is_some_and(|d| d != &digest)
        {
            return None;
        }
        found = Some(digest);
    }
    found
}

fn safe_name(value: &Value) -> Option<&str> {
    let name = text(value, 240)?;
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next()?;
    if name.starts_with('.')
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || matches!(stem, "con" | "prn" | "aux" | "nul")
        || ((stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
        || !(lower.ends_with(".jar") || lower.ends_with(".zip"))
    {
        return None;
    }
    Some(name)
}

fn file(row: &Value, project: Option<&Value>) -> Option<Value> {
    id(&row["modId"])?;
    if project.is_some_and(|p| *p != row["modId"])
        || !matches!(row["isServerPack"], Value::Bool(_) | Value::Null)
    {
        return None;
    }
    let mut out =
        json!({"id":row["id"],"modId":row["modId"],"isAvailable":row["isAvailable"]==true});
    if row["isServerPack"].is_boolean() {
        out["isServerPack"] = row["isServerPack"].clone()
    }
    if project.is_some() {
        for key in ["displayName", "fileDate"] {
            if row[key].is_string() {
                out[key] = row[key].clone()
            }
        }
        if matches!(row["releaseType"].as_u64(), Some(1..=3)) {
            out["releaseType"] = row["releaseType"].clone()
        }
        if let Some(versions) = row["gameVersions"].as_array() {
            out["gameVersions"] = json!(
                versions
                    .iter()
                    .filter_map(|v| text(v, 64))
                    .collect::<Vec<_>>()
            );
        }
        // 必需和冲突关系不能静默丢失，遇到损坏的关系直接拒绝整批。
        if let Some(deps) = row.get("dependencies") {
            let mut relations = vec![];
            for d in deps.as_array()? {
                let (item, kind) = (id(&d["modId"])?, id(&d["relationType"])?);
                if matches!(kind, 3 | 5) {
                    relations.push(json!({"modId":item,"relationType":kind}));
                }
            }
            out["dependencies"] = json!(relations);
        }
    }
    if let Some(name) = safe_name(&row["fileName"]) {
        out["fileName"] = json!(name)
    }
    if let Some(len) = row["fileLength"]
        .as_u64()
        .filter(|n| (1..=9007199254740991).contains(n))
    {
        out["fileLength"] = json!(len)
    }
    if let Some(digest) = sha1(&row["hashes"]) {
        out["hashes"] = json!([{"algo":1,"value":digest}])
    }
    // 只在内部临时保留上游的实际直链。输出时无条件移除，授权项目才换成短期票据。
    if (row["allowModDistribution"].is_null() || row["allowModDistribution"] == true)
        && out["isAvailable"] == true
        && out["isServerPack"] != true
        && out["fileName"].is_string()
        && out["fileLength"]
            .as_u64()
            .is_some_and(|len| len <= MAX_FILE)
        && out["hashes"].is_array()
        && let Some(url) = trusted(&row["downloadUrl"], false)
    {
        out["downloadUrl"] = json!(url.as_str());
    }
    Some(out)
}

pub fn project_response(op: &str, input: &Value, plan: &Plan, upstream: &Value) -> Option<Value> {
    if op == "metadata" {
        // 先核对游戏和分类。描述接口本身只返回字符串，无法说明它属于哪个游戏。
        let row = &upstream["data"];
        if row["gameId"] != 432
            || id(&row["id"])? != id(&input["projectId"])?
            || !matches!(id(&row["classId"])?, 4471 | 6 | 12 | 6552)
        {
            return None;
        }
        let screenshots = row["screenshots"]
            .as_array()
            .into_iter()
            .flatten()
            .take(24)
            .filter_map(|pic| {
                let url = trusted(&pic["url"], false)?;
                Some(json!({"url":url.as_str(),
                    "title":text(&pic["title"], 256).unwrap_or(""),
                    "description":text(&pic["description"], 512).unwrap_or("")}))
            })
            .collect::<Vec<_>>();
        return Some(
            json!({"projectId":row["id"],"gameId":432,"classId":row["classId"],
                           "screenshots":screenshots}),
        );
    }
    if op == "description" {
        // 正文作为 JSON 字符串交给客户端静态排版。拒绝异常长度和无效的二进制内容。
        let body = upstream["data"].as_str()?;
        if body.len() > 512 * 1024 || body.contains('\0') {
            return None;
        }
        return Some(json!(body));
    }
    let data = upstream["data"].as_array()?;
    if data.len() > plan.limit {
        return None;
    }
    let mut seen = HashSet::new();
    let mut projected = Vec::with_capacity(data.len());
    for row in data {
        // 批量结果可以缺项、乱序，不可多项、重复或跨游戏。
        let item = id(&row["id"])?;
        if row["gameId"] != 432
            || !seen.insert(item)
            || (!plan.requested.is_empty() && !plan.requested.contains(&item))
        {
            return None;
        }
        projected.push(if matches!(op, "projects" | "search") {
            project(row, input.get("classId"))?
        } else {
            file(row, input.get("projectId"))?
        });
    }
    let mut out = json!({"data":projected});
    if plan.body.is_none()
        && let Some(page) = upstream.get("pagination")
    {
        let total = page["totalCount"]
            .as_u64()
            .filter(|n| *n <= 9007199254740991)?;
        out["pagination"] = json!({"totalCount":total.min(10000)});
    }
    Some(out)
}
