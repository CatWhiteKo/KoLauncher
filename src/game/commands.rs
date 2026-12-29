//! 一次启动独享一份全局命令快照。实例、整合包和版本清单只能提供数据，不能指定要运行的程序。

use super::launch::native;
use crate::{global::Global, io::java_command, job::Job, library::Instance};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

/// 先完成全部命令的分词和校验，避免执行了前置任务才发现后续命令的引号不完整。
struct Program {
    path: PathBuf,
    args: Vec<String>,
}

impl Program {
    fn parse(text: &str, root: &Path, stage: &str) -> Result<Option<Self>> {
        // 仅单引号和双引号有分组作用。保留 Windows 路径的反斜线、相邻片段及显式空参数。
        let mut input = text.chars().peekable();
        let mut words = Vec::new();
        while let Some(&first) = input.peek() {
            ensure!(
                !first.is_control() || first == '\t',
                "{stage}含有控制字符。"
            );
            if first.is_whitespace() {
                input.next();
                continue;
            }
            let mut word = String::new();
            let mut quote = None;
            for ch in input.by_ref() {
                ensure!(!ch.is_control() || ch == '\t', "{stage}含有控制字符。");
                if quote.is_none() && ch.is_whitespace() {
                    break;
                } else if quote.is_none() && matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                } else if quote == Some(ch) {
                    quote = None;
                } else {
                    word.push(ch);
                }
            }
            ensure!(quote.is_none(), "{stage}的引号未闭合。");
            words.push(word);
        }
        // 未填写的阶段不会创建进程。程序名始终来自用户原文，不从可被实例控制的变量展开。
        let mut words = words.into_iter();
        let Some(executable) = words.next() else {
            return Ok(None);
        };
        ensure!(!executable.is_empty(), "{stage}缺少程序路径。");
        let mut path = PathBuf::from(executable);
        // 显式相对路径从启动器数据目录解析；裸程序名交由系统按 PATH 查找。包装器也遵循此规则。
        if path.is_relative() && path.components().count() > 1 {
            path = root.join(path);
        }
        Ok(Some(Self {
            path,
            args: words.collect(),
        }))
    }

    fn command(&self, variables: &BTreeMap<&str, String>) -> Result<Command> {
        // 唯一允许充当程序的内建变量是由启动器探测、核对过的 Java。加载前还没有此路径。
        let path = match self.path.to_str() {
            Some("$INST_JAVA" | "${INST_JAVA}") => {
                let java = variables
                    .get("INST_JAVA")
                    .filter(|path| !path.is_empty())
                    .context("加载前尚未选定 Java，请在启动前或退出后使用 $INST_JAVA。")?;
                Path::new(java)
            }
            _ => self.path.as_path(),
        };
        // 复用 Java 入口的隐窗和清理策略。先分词，再按完整参数替换实例变量，空格不会改变参数个数。
        let mut cmd = java_command(path);
        cmd.envs(variables);
        // 用户显式指定解释器时，由脚本通过进程环境取值，不能把实例名替换进要执行的脚本文本。
        // cmd 和 PowerShell 可能把开关后的多个参数合并为一段脚本；其余解释器的内联代码只占一项。
        let interpreter = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let mut script = false;
        let mut code = false;
        for arg in &self.args {
            let key = arg.strip_prefix('$').map(|name| {
                name.strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .unwrap_or(name)
            });
            let value = key
                .filter(|_| !script && !code)
                .and_then(|key| variables.get(key));
            cmd.arg(value.unwrap_or(arg));
            let flag = arg.to_ascii_lowercase();
            script |= matches!(
                (interpreter.as_str(), flag.as_str()),
                ("cmd", "/c" | "/k") | ("powershell" | "pwsh", "-c" | "-command")
            );
            code = matches!(flag.as_str(), "-c" | "-e" | "--eval")
                && (matches!(
                    interpreter.as_str(),
                    "sh" | "bash" | "dash" | "zsh" | "fish" | "node" | "ruby" | "perl" | "py"
                ) || interpreter.starts_with("python"));
        }
        Ok(cmd)
    }
}

/// 只有自定义命令使用这份文本。实际执行 Java 时始终保留原始参数数组，不会重新解析或记录它。
fn public_arguments(args: &[String]) -> String {
    let mut visible = Vec::new();
    let mut input = args.iter();
    while let Some(arg) = input.next() {
        // 账号参数整对省略，不能把登录令牌或玩家身份复制给前置、退出后命令及其派生进程。
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), false), |(key, _)| (key, true));
        let key = key.to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "--username"
                | "--uuid"
                | "--accesstoken"
                | "--clientid"
                | "--xuid"
                | "--session"
                | "--userproperties"
                | "--profileproperties"
                // 快速进入目标可能含私人服务器地址或存档名称，不能传播给自定义命令。
                | "--quickplaysingleplayer"
                | "--quickplaymultiplayer"
        ) {
            if !inline {
                input.next();
            }
            continue;
        }
        // 用户 JVM 属性也可能包含敏感值。保留常规的内存、目录、模块和加载器参数。
        if key.starts_with("-d")
            && ["token", "secret", "password", "key"]
                .iter()
                .any(|word| key.contains(word))
        {
            continue;
        }
        // 给带空格的参数加上边界。路径中的反斜线保持原样，便于脚本读取中文目录。
        visible.push(
            if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.clone()
            },
        );
    }
    visible.join(" ")
}

pub(crate) struct Commands {
    root: PathBuf,
    pre_load: Option<Program>,
    pre_launch: Option<Program>,
    wrapper: Option<Program>,
    post_exit: Option<Program>,
    variables: BTreeMap<&'static str, String>,
    environment: BTreeMap<String, String>,
}

impl Commands {
    pub fn new(options: &Global, item: &Instance, root: &Path, jvm: &[String]) -> Result<Self> {
        // 所有环境变更都只附加在本次子进程上，不修改启动器环境，避免并行实例互相覆盖。
        options.validate_env()?;
        let environment = options
            .environment
            .iter()
            .filter(|entry| entry.enabled)
            .map(|entry| (entry.name.clone(), entry.value.clone()))
            .collect();
        // 加载前尚未解析版本或选择 Java。此时只提供已知的 JVM 偏好，不能伪造运行时路径。
        let variables = BTreeMap::from([
            ("INST_NAME", item.name.clone()),
            // 命令变量表示实际目录名，不暴露附加库内部标识。
            ("INST_ID", item.id.rsplit('/').next().unwrap_or(&item.id).to_owned()),
            ("INST_DIR", native(&item.path)?),
            ("INST_MC_DIR", native(&item.game_dir())?),
            ("INST_JAVA", String::new()),
            ("INST_JAVA_ARGS", public_arguments(jvm)),
        ]);
        Ok(Self {
            root: root.to_owned(),
            pre_load: Program::parse(&options.pre_load, root, "加载前命令")?,
            pre_launch: Program::parse(&options.pre_launch, root, "启动前命令")?,
            // 程序路径或引号错误会早于进程创建失败，两个阶段都应提示真正生效的配置入口。
            wrapper: Program::parse(&options.wrapper, root, "包装器命令")
                .context(options.wrapper_error())?,
            post_exit: Program::parse(&options.post_exit, root, "退出后命令")?,
            variables,
            environment,
        })
    }

    pub fn before_load(&self, job: &Job) -> Result<()> {
        self.run(&self.pre_load, "加载前命令", job)
    }

    pub fn before_launch(&mut self, java: &Path, args: &[String], job: &Job) -> Result<()> {
        // Java 补选、原版和加载器参数已经确定。包装器及退出后命令共享同一份已脱敏快照。
        if self.pre_launch.is_some() || self.wrapper.is_some() || self.post_exit.is_some() {
            self.variables.insert("INST_JAVA", native(java)?);
            self.variables
                .insert("INST_JAVA_ARGS", public_arguments(args));
        }
        self.run(&self.pre_launch, "启动前命令", job)
    }

    pub fn game(&self, java: &Path, args: &[String], game_dir: &Path) -> Result<Command> {
        // 包装器接收原始 Java 入口和每个独立参数，工作目录沿用游戏目录，输出仍走游戏日志管道。
        let mut cmd = if let Some(wrapper) = &self.wrapper {
            let mut cmd = wrapper.command(&self.variables)?;
            cmd.arg(java);
            cmd
        } else {
            java_command(java)
        };
        cmd.args(args)
            .current_dir(game_dir)
            .envs(&self.environment)
            .stdin(Stdio::null());
        Ok(cmd)
    }

    pub fn after_exit(&self, job: &Job) -> Result<()> {
        self.run(&self.post_exit, "退出后命令", job)
    }

    fn run(&self, program: &Option<Program>, stage: &str, job: &Job) -> Result<()> {
        job.check()?;
        let Some(program) = program else {
            return Ok(());
        };
        job.progress(stage, 0, 0);
        // 命令输出可能包含本机敏感配置，默认不转发。失败时只报告阶段及系统错误或退出状态。
        let mut child = program
            .command(&self.variables)?
            .current_dir(&self.root)
            .envs(&self.environment)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("无法执行{stage}，请检查程序路径。"))?;
        loop {
            // 等待期间响应启动取消。只回收本次创建的子进程，不影响其他实例的命令。
            if job.cancelled() {
                let _ = child.kill();
                child
                    .wait()
                    .with_context(|| format!("无法回收{stage}进程。"))?;
                return job.check();
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    ensure!(status.success(), "{stage}失败（{status}）。");
                    return job.check();
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error).with_context(|| format!("无法读取{stage}退出状态。"));
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn command_boundaries_and_private_arguments() -> Result<()> {
    // 仅检查内存中的 Command，不启动进程。路径、空参数和含元字符的实例名各自占一个参数。
    let root = Path::new(".");
    let program = Program::parse(
        r#""tool name" "C:\My Pack\mods" '' $INST_NAME '${INST_NAME}'"#,
        root,
        "测试命令",
    )?
    .expect("测试命令非空");
    let name = "初始世界 & $INST_DIR";
    let cmd = program.command(&BTreeMap::from([("INST_NAME", name.to_owned())]))?;
    assert_eq!(cmd.get_program(), "tool name");
    assert!(cmd.get_args().eq([r"C:\My Pack\mods", "", name, name]));
    assert!(Program::parse("tool '", root, "测试命令").is_err());

    // 账号标识、访问凭据和敏感 JVM 属性不能出现在 INST_JAVA_ARGS 中。
    let args = [
        "-Xmx2G",
        "-Dsecret=private",
        "--accessToken",
        "private",
        "--xuid=private",
        "--uuid",
        "private",
        "--gameDir",
        "游戏 目录",
    ]
    .map(String::from);
    assert_eq!(public_arguments(&args), r#"-Xmx2G --gameDir "游戏 目录""#);
    Ok(())
}
