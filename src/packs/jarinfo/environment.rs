//! 运行侧只取自整个模组的声明。依赖、入口点、网络握手和 mixin 的适用侧都不能代替它。
use super::{Descriptor, Value};

/// 双端表示两侧都允许加载，不代表每一侧都必须安装。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Environment {
    Client,
    Server,
    Both,
    #[default]
    Unknown,
}

impl Environment {
    // 安装记录只写入已识别的分类。未知保持空值，后续仍能按文件里的声明判定。
    pub(in crate::packs) fn record(self) -> Option<&'static str> {
        match self {
            Self::Client => Some("client_only"),
            Self::Server => Some("server_only"),
            Self::Both => Some("client_and_server"),
            Self::Unknown => None,
        }
    }

    /// 只读取本地记录中已有的发布环境或项目侧声明，不触发平台请求。
    pub(in crate::packs) fn modrinth(row: &Value) -> Self {
        // 发布级声明比项目整体更具体。保留 server_only 与独立服务端的加载语义差异，
        // 两者都可展示为服务端，但不能用这个分类排除单人游戏中的依赖。
        match row["environment"].as_str() {
            Some("client_only") => return Self::Client,
            Some("server_only" | "dedicated_server_only") => return Self::Server,
            Some("client_and_server") => return Self::Both,
            _ => (),
        }
        // 项目和整合包索引都需要两侧信息完整。缺少一侧不能推出另一侧不支持。
        let support = |value: &Value| match value.as_str() {
            Some("required" | "optional") => Some(true),
            Some("unsupported") => Some(false),
            _ => None,
        };
        let (client, server) = if let Some(env) = row.get("env") {
            (&env["client"], &env["server"])
        } else {
            (&row["client_side"], &row["server_side"])
        };
        match (support(client), support(server)) {
            (Some(true), Some(false)) => Self::Client,
            (Some(false), Some(true)) => Self::Server,
            (Some(true), Some(true)) => Self::Both,
            _ => Self::Unknown,
        }
    }
}

impl Descriptor {
    pub(super) fn json_environment(&mut self, root: &Value, quilt: bool) {
        // 两种格式的字段位置和服务端枚举不同。只对已识别的第一版清单使用缺省双端。
        let (value, field, schema) = if quilt {
            (
                root["minecraft"].get("environment"),
                "quilt.mod.json · minecraft.environment",
                "schema_version",
            )
        } else {
            (
                root.get("environment"),
                "fabric.mod.json · environment",
                "schemaVersion",
            )
        };
        let valid_schema =
            root[schema] == 1 && (!quilt || root.get("minecraft").is_none_or(Value::is_object));
        self.environment = match value.and_then(Value::as_str) {
            Some("client") => Environment::Client,
            Some("dedicated_server") if quilt => Environment::Server,
            Some("*" | "") => Environment::Both,
            Some(v) if !quilt && v.eq_ignore_ascii_case("client") => Environment::Client,
            Some(v) if !quilt && v.eq_ignore_ascii_case("server") => Environment::Server,
            None if value.is_none() && valid_schema => Environment::Both,
            _ => Environment::Unknown,
        };
        // 显式声明与规范缺省分开标记，以便已核验的平台信息补充默认值。
        if self.environment != Environment::Unknown {
            self.manifest.default_environment = value.is_none();
            self.environment_source = if value.is_none() {
                format!("{field}（默认）")
            } else {
                field.to_owned()
            };
        }
        self.declarations.server = self.environment == Environment::Server;
    }

    pub(super) fn finish_environment(&mut self, loader: &str) {
        // clientSideOnly 是 Forge 文件级开关。NeoForge 的依赖 side、displayTest
        // 和可选安装设置都不能证明模组自身仅在客户端运行。
        match self.manifest.path {
            "META-INF/mods.toml"
                if loader != "neoforge" && self.environment == Environment::Client =>
            {
                self.environment_source = "META-INF/mods.toml · clientSideOnly".into();
            }
            "META-INF/mods.toml" | "META-INF/neoforge.mods.toml" => {
                self.environment = Environment::Unknown;
            }
            _ => (),
        }
    }

    pub(in crate::packs) fn supplement_environment(&mut self, side: Environment) {
        // 不覆盖 JAR 中的明确运行侧，也不改变加载器解析出的 server 过滤条件。
        if self.environment == Environment::Unknown || self.manifest.default_environment {
            self.environment = side;
            self.environment_source = "Modrinth · modrinth.json".into();
        }
    }
}
