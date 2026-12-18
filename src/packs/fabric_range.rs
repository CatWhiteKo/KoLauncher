//! Fabric 的依赖表达式和 Cargo 的版本要求并不相同。仅在能验证父模组允许本地版本时才代替推荐文件。
//! https://wiki.fabricmc.net/documentation:fabric_mod_json_spec
use semver::Version;
use serde_json::Value;
use std::cmp::Ordering;

// 比较时忽略 +mc 构建标记。Fabric 允许 1、1.2 这类省略尾零的版本和 1.2.3- 这种预发布下界。
fn numeric(value: &str) -> Option<(Version, bool)> {
    let raw = value.split('+').next()?;
    let (base, pre) = raw
        .split_once('-')
        .map_or((raw, None), |(v, p)| (v, Some(p)));
    let mut normalized = base.to_owned();
    for _ in base.matches('.').count()..2 {
        normalized.push_str(".0");
    }
    if let Some(p) = pre.filter(|p| !p.is_empty()) {
        normalized.push('-');
        normalized.push_str(p);
    }
    Some((Version::parse(&normalized).ok()?, pre == Some("")))
}

fn predicate(term: &str, actual: &str) -> Option<bool> {
    if term == "*" {
        return Some(true);
    }
    let op = [">=", "<=", ">", "<", "=", "~", "^"]
        .into_iter()
        .find(|s| term.starts_with(s))
        .unwrap_or("");
    let expected = &term[op.len()..];
    if expected.is_empty() {
        return None;
    }
    if matches!(op, "" | "=") && expected == actual {
        return Some(true);
    }
    let (value, low) = numeric(actual)?;
    // 通配符只对前缀生效，后续分量也必须都是通配符。
    if matches!(op, "" | "=") {
        let parts = expected.split('.').collect::<Vec<_>>();
        let wildcard = |s: &&str| matches!(*s, "*" | "x" | "X");
        if let Some(n) = parts.iter().position(wildcard) {
            if n > 2 || !parts[n..].iter().all(wildcard) {
                return None;
            }
            for (part, number) in parts[..n].iter().zip([value.major, value.minor]) {
                if part.parse::<u64>().ok()? != number {
                    return Some(false);
                }
            }
            return Some(true);
        }
    }
    let (bound, floor) = numeric(expected)?;
    let order = (value.major, value.minor, value.patch)
        .cmp(&(bound.major, bound.minor, bound.patch))
        .then_with(|| floor.cmp(&low))
        .then_with(|| value.pre.cmp(&bound.pre));
    Some(match op {
        ">" => order == Ordering::Greater,
        ">=" => order != Ordering::Less,
        "<" => order == Ordering::Less,
        "<=" => order != Ordering::Greater,
        "^" => !order.is_lt() && value.major == bound.major,
        "~" => !order.is_lt() && value.major == bound.major && value.minor == bound.minor,
        _ => order.is_eq(),
    })
}

// 数组中的范围为任选一个，字符串中按空格分开的条件必须同时成立。未知表达式不能当作满足条件。
pub(super) fn matches(rule: &Value, version: &str) -> Option<bool> {
    let test = |expression: &str| {
        if expression.trim().is_empty() {
            return None;
        }
        for part in expression.split_whitespace() {
            if !predicate(part, version)? {
                return Some(false);
            }
        }
        Some(true)
    };
    if let Some(s) = rule.as_str() {
        return test(s);
    }
    let choices = rule.as_array()?;
    if choices.is_empty() {
        return None;
    }
    for choice in choices {
        if test(choice.as_str()?)? {
            return Some(true);
        }
    }
    Some(false)
}

fn permits(parent: &Value, other: &Value, required: bool) -> bool {
    let (Some(id), Some(version)) = (other["id"].as_str(), other["version"].as_str()) else {
        return false;
    };
    let depends = &parent["depends"];
    let allowed = match depends.get(id) {
        Some(rule) => matches(rule, version) == Some(true),
        None => !required && (depends.is_null() || depends.is_object()),
    };
    // breaks 是加载器硬性冲突。双向检查可防止旧主模组搭配明确拒绝它的新版依赖。
    let breaks = &parent["breaks"];
    allowed
        && match breaks.get(id) {
            Some(rule) => matches(rule, version) == Some(false),
            None => breaks.is_object() || breaks.is_null(),
        }
}

// 替换精确发布必须存在明确的允许范围，普通项目依赖仅需排除声明中的不兼容关系。
pub(super) fn compatible(parent: &Value, dependency: &Value, pinned: bool) -> bool {
    permits(parent, dependency, pinned) && permits(dependency, parent, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_patch_release_but_honours_breaks_and_exact_versions() {
        let mut shader = json!({"id":"shader","version":"1.12.3+mc26.3","depends":{"renderer":[">=0.9.3- <0.10"]}});
        let renderer =
            json!({"id":"renderer","version":"0.9.4+mc26.3","breaks":{"shader":"<=1.12.0"}});
        assert!(compatible(&shader, &renderer, true));
        shader["depends"]["renderer"] = json!("0.9.3");
        assert!(!compatible(&shader, &renderer, true));
        shader["depends"]["renderer"] = json!("0.9.x");
        assert!(compatible(&shader, &renderer, true));
        shader["depends"] = json!({});
        assert!(!compatible(&shader, &renderer, true));
        assert!(compatible(&shader, &renderer, false));
        shader["version"] = json!("1.12.0");
        assert!(!compatible(&shader, &renderer, false));
    }
}
