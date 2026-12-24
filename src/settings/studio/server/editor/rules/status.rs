//! 运行中的当前值和停服后的存档值共用同一套展示逻辑。切换进程时不沿用存档快照。
use super::*;
use rule_state::State::{Flag as On, Loading, Number as Integer, Unknown};

type Saved = HashMap<String, String>;

#[derive(Default)]
pub(super) struct Snapshot {
    last_frame: Option<u64>,
    task: Option<Task<Saved>>,
    result: Option<Result<Saved, String>>,
}

impl Snapshot {
    /// 仅在停服后首次进入这一页时打开一次世界，避免每帧解压 level.dat。
    pub(super) fn load(&mut self, ui: &Ui, folder: &Path) {
        // 切换服务端、标签或关闭设置页期间可能改过世界，重新进入时丢弃旧任务的接收端。
        let frame = ui.ctx().cumulative_frame_nr();
        if self.last_frame.is_some_and(|last| last + 1 < frame) {
            *self = Self::default();
        }
        self.last_frame = Some(frame);
        if let Some(result) = Task::take(&mut self.task) {
            self.result = Some(result.map_err(|e| format!("{e:#}")));
        }
        if self.task.is_none() && self.result.is_none() {
            let root = folder.to_owned();
            self.task = Some(Task::start(
                ui.ctx(),
                "读取已保存的游戏规则",
                move |_| offline::read(&root),
            ));
        }
    }

    pub(super) fn failure(&self) -> Option<&str> {
        self.result.as_ref()?.as_ref().err().map(String::as_str)
    }

    /// 没写进存档的规则保持未知。注册表默认命名空间在存档和控制台可有不同写法。
    fn get(&self, key: &str) -> State {
        match &self.result {
            Some(Ok(values)) => values
                .get(key)
                .or_else(|| values.get(rule_state::canonical(key)))
                .or_else(|| {
                    (!key.contains(':'))
                        .then(|| values.get(&format!("minecraft:{key}")))
                        .flatten()
                })
                .map_or(Unknown, |raw| State::parse(raw)),
            Some(Err(_)) => Unknown,
            None => Loading,
        }
    }
}

impl Rules {
    /// 开服期间只读当前进程。自定义规则保留命令字面含义，预设在展示和提交时做对称转换。
    pub(super) fn current(&self, rule: &Rule, process: Option<&Running>) -> State {
        let key = if rule.id.is_empty() {
            // 输入中的半个 ID 不应向服务器发送；完成输入后先复用设置命令的名称校验。
            if !self.custom_ready {
                return Unknown;
            }
            &self.custom
        } else {
            &rule.key
        };
        let raw = match process {
            Some(p) if p.stopping => return Unknown,
            Some(p) => p.rules.read(&p.tx, key),
            None => self.saved.get(key),
        };
        match (rule.kind, raw) {
            (Flag, On(value)) => On(value ^ rule.inverted),
            (Flag, Integer(_)) | (Number(..), On(_)) => Unknown,
            _ => raw,
        }
    }
}

/// 网格、只读栏及辅助功能使用相同的正向状态说明，反向命令名不会改变用户看到的含义。
pub(super) fn description(state: State) -> String {
    match state {
        On(true) => t("已开启", "On").to_owned(),
        On(false) => t("已关闭", "Off").to_owned(),
        Integer(value) => value.to_string(),
        Loading => t("正在读取", "Loading").to_owned(),
        Unknown => t("未获取到当前值", "Unavailable").to_owned(),
    }
}
