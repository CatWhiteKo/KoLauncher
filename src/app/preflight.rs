//! 后台检查实例，只有需要玩家决定时才借用主窗口。每轮独立应答，关闭等同取消。
use super::*;
use crate::{
    library::history as archive,
    locale::{english, tr},
};

pub(super) struct Question {
    title: String,
    worlds: Vec<String>,
    issues: Vec<String>,
    changing: bool,
    mods: bool,
    job: Job,
    reply: Sender<Choice>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Choice {
    Continue,
    Copy,
    Mods,
    Cancel,
}

fn ask(
    hooks: &Hooks,
    job: &Job,
    item: &Instance,
    mc: &str,
    worlds: Vec<String>,
    issues: Vec<String>,
    changing: bool,
    mods: bool,
) -> Result<Choice> {
    if worlds.is_empty() && issues.is_empty() {
        return Ok(Choice::Continue);
    }
    let (reply, answer) = mpsc::channel();
    job.progress("等待确认检查结果", 0, 0);
    hooks.send(Prompt::Check(Question {
        title: format!("{}  ·  Minecraft {mc}", item.label()),
        worlds,
        issues,
        changing,
        mods,
        job: job.clone(),
        reply,
    }));
    // 关闭进度条或退出时不要求主线程一定会再画一帧弹窗。
    loop {
        job.check()?;
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(Choice::Cancel) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("任务已取消。")
            }
            Ok(choice) => return Ok(choice),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
}

/// 副本先以新身份完整发布，再在新目录变更组件。后续安装失败也不会损失原世界。
pub(super) fn duplicate(root: &Path, item: &Instance, job: &Job) -> Result<String> {
    let name = format!(
        "{} · {}",
        if english() { "Copy" } else { "副本" },
        item.name.chars().take(28).collect::<String>()
    );
    archive::duplicate(root, item, &name, &job.batch_item(1, 1, "复制实例"))
}

pub(super) fn before_change(
    root: &Path,
    item: Instance,
    mc: &str,
    backup: bool,
    hooks: &Hooks,
    job: &Job,
) -> Result<Instance> {
    job.progress("检查存档版本", 0, 0);
    let risks = crate::settings::saves::downgrade_risks(root, &item, mc, job)?;
    let protected = !risks.is_empty();
    if ask(hooks, job, &item, mc, risks, vec![], true, false)? == Choice::Copy {
        let id = duplicate(root, &item, job)?;
        return Instance::load(crate::library::folders::resolve(root, &id)?);
    }
    // 需要降级保护时只生成一份完整快照，无须再执行相同的自动备份。
    if protected || backup {
        archive::save_reason(
            root,
            &item,
            if protected {
                "降级保护"
            } else {
                "切换版本前"
            },
            job,
        )?;
    }
    Ok(item)
}

/// 复用本轮的完整模组扫描给崩溃诊断。Java、环境变量和加载器分别由各自的原有校验器强制校验。
pub(super) fn before_play(
    root: &Path,
    item: &Instance,
    jvm: &[String],
    hooks: &Hooks,
    detect_conflicts: bool,
    job: &Job,
) -> Result<(Choice, diagnose::Inventory)> {
    job.progress("检查运行环境和存档", 0, 0);
    ensure!(
        item.read_target(root)? == *item,
        "实例已变化，请刷新后重试。"
    );
    let game = item.game_dir();
    // 探测实际写权限，首次运行可能尚无游戏目录。仅创建自动回收的空临时文件。
    let destination = if game.try_exists()? {
        &game
    } else {
        &item.path
    };
    crate::io::space::require(destination, 1)?;
    tempfile::tempfile_in(destination).context("无法写入游戏目录，请检查磁盘和访问权限。")?;
    let worlds = crate::settings::saves::downgrade_risks(root, item, &item.version, job)?;
    let protected = !worlds.is_empty();
    let mut issues = Vec::new();
    let total = java::physical_mib();
    if let Some(heap) = jvm.iter().find_map(|arg| {
        arg.strip_prefix("-Xmx")?
            .strip_suffix('M')?
            .parse::<u32>()
            .ok()
    }) && total > 0
        && heap >= total
    {
        issues.push(if english() {
            format!("Java heap {heap} MiB · Physical memory {total} MiB")
        } else {
            format!("Java 堆 {heap} MiB 已达到或超过物理内存 {total} MiB，请调低内存分配。")
        });
    }
    let mut mods = false;
    let inventory = if !game.try_exists()? {
        diagnose::Inventory::from_items(&[])
    } else {
        // 关闭声明冲突提醒不影响依赖、版本锁或启动参数校验。
        job.progress(if detect_conflicts { "检查模组依赖与冲突" } else { "检查模组依赖" }, 0, 0);
        match packs::managed::rescan(root, &item.target(), &[], detect_conflicts, job) {
            Ok(items) => {
                if item.loader.is_empty() && items.iter().any(|m| m.enabled) {
                    issues.push(
                        if english() {
                            "No mod loader installed"
                        } else {
                            "存在启用的模组，但没有安装加载器。"
                        }
                        .to_owned(),
                    );
                    mods = true;
                }
                for m in items.iter().filter(|m| m.enabled && m.issues > 0) {
                    for (_, problem) in m.relations.iter().filter(|(bad, _)| *bad) {
                        issues.push(format!("{}  ·  {problem}", m.name));
                        mods = true;
                    }
                }
                diagnose::Inventory::from_items(&items)
            }
            Err(error) => {
                job.check()?;
                issues.push(format!("{}  ·  {error:#}", tr("模组")));
                mods = true;
                diagnose::Inventory::default()
            }
        }
    };
    let choice = ask(hooks, job, item, &item.version, worlds, issues, false, mods)?;
    // 用户决定前实例目录可能已被外部替换，恢复执行前再次检查物理身份。
    ensure!(item.read_target(root)? == *item, "实例已改变，请重新启动。");
    if protected && choice == Choice::Continue {
        archive::save_reason(root, item, "降级保护", job)?;
    }
    job.check()?;
    Ok((choice, inventory))
}

impl Launcher {
    pub(super) fn check_dialog(&mut self, ctx: &Context) {
        self.checks.retain(|q| !q.job.cancelled());
        let Some(q) = self.checks.front() else {
            return;
        };
        let mut decision = None;
        let en = english();
        let result = dialogs::modal("preflight").show(ctx,|ui| {
            ui.set_width((ctx.content_rect().width()-72.).clamp(270.,560.));
            dialogs::heading(ui,"notice",if en {"Preflight checks"}else{"运行检查"},AMBER);
            ui.add(Label::new(&q.title).truncate()).on_hover_text(&q.title);
            ui.separator();
            ScrollArea::vertical().max_height((ctx.content_rect().height()-270.).clamp(84.,320.)).show(ui,|ui| {
                if !q.worlds.is_empty() {
                    ui.colored_label(AMBER,if en {"Opening these worlds may damage them. Keep a copy or back up before continuing."}else{"以下世界可能不兼容，打开后可能损坏。请先创建副本或备份。"});
                    for world in &q.worlds { ui.add(Label::new(world).wrap()); }
                }
                for issue in &q.issues { ui.add(Label::new(issue).wrap()); }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if button(ui,"",tr("取消"),false).clicked(){decision=Some(Choice::Cancel);}
                if q.mods && button(ui,"",if en {"Manage mods"}else{"管理模组"},false).clicked(){decision=Some(Choice::Mods);}
                if !q.worlds.is_empty() {
                    let copy=match (en,q.changing) {
                        (true,true)=>"Change copy", (true,false)=>"Create and select copy", (false,true)=>"在副本中切换", (false,false)=>"创建并选中副本",
                    };
                    if button(ui,"copy",copy,true).clicked(){decision=Some(Choice::Copy);}
                }
                let next=match (en,q.worlds.is_empty()) {
                    (true,true)=>"Launch anyway", (true,false)=>"Back up and continue", (false,true)=>"仍然启动", (false,false)=>"备份后继续",
                };
                if button(ui,"",next,false).clicked(){decision=Some(Choice::Continue);}
            });
        });
        if result.should_close() {
            decision = Some(Choice::Cancel);
        }
        if let Some(choice) = decision {
            let _ = q.reply.send(choice);
            self.checks.pop_front();
        }
    }
}
