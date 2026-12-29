//! 直接启动不等待用户确认。只有手动切换版本且存档有风险时，才允许选择在副本中操作。
use super::*;
use crate::{
    library::history as archive,
    locale::{english, tr},
};

pub(super) struct Question {
    title: String,
    worlds: Vec<String>,
    job: Job,
    reply: Sender<Choice>,
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Continue,
    Copy,
    Cancel,
}

/// 仅由手动换版流程调用。每个问题持有独立应答通道，关闭窗口或取消任务都不会继续换版。
fn ask(
    hooks: &Hooks,
    job: &Job,
    item: &Instance,
    mc: &str,
    worlds: Vec<String>,
) -> Result<Choice> {
    let (reply, answer) = mpsc::channel();
    job.progress("等待确认存档保护方式", 0, 0);
    hooks.send(Prompt::Check(Question {
        title: format!("{}  ·  Minecraft {mc}", item.label()),
        worlds,
        job: job.clone(),
        reply,
    }));
    // 关闭进度条或退出时不要求主线程一定会再画一帧弹窗。
    loop {
        job.check()?;
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(Choice::Cancel) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                job.cancel();
                anyhow::bail!("任务已取消。")
            }
            Ok(choice) => return Ok(choice),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
}

/// 副本先以新身份完整发布，再在新目录变更组件。后续安装失败也不会损失原世界。
fn duplicate(root: &Path, item: &Instance, job: &Job) -> Result<String> {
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
    if protected {
        // 手动换版仍展示每个风险世界，玩家可以明确要求在副本内变更组件。
        let warnings = risks.into_iter().map(|risk| risk.warning).collect();
        if ask(hooks, job, &item, mc, warnings)? == Choice::Copy {
            let id = duplicate(root, &item, job)?;
            return Instance::load(crate::library::folders::resolve(root, &id)?);
        }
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

/// 启动流程没有弹窗通道。保留目录、写权限和存档安全检查，不对运行时版本或模组兼容性作预判。
pub(super) fn before_play(root: &Path, item: &Instance, job: &Job) -> Result<diagnose::Inventory> {
    job.check()?;
    job.progress("检查运行环境和存档", 0, 0);
    ensure!(
        item.read_target(root)? == *item,
        "实例已变化，请刷新后重试。"
    );
    // 首次运行可能尚未创建游戏目录，在可用的父目录内探测实际写权限，不留下测试文件。
    let game = item.game_dir();
    let destination = if game.try_exists()? { &game } else { &item.path };
    crate::io::space::require(destination, 1)?;
    tempfile::tempfile_in(destination).context("无法写入游戏目录，请检查磁盘和访问权限。")?;

    // 存档格式过新或无法判定时必须有可恢复副本。只有全部风险世界均未变化才允许复用。
    let risks = crate::settings::saves::downgrade_risks(root, item, &item.version, job)?;
    if !risks.is_empty() {
        let worlds = risks.iter().map(|risk| (risk.dir.as_path(), risk.identity));
        archive::protect_worlds(root, item, worlds, job)
            .context("无法完成存档保护备份，已停止启动。")?;
    }

    // 只为异常退出比较保留启用文件的摘要。诊断失败时不覆盖旧清单，也不能吞掉用户主动取消。
    let inventory = match diagnose::Inventory::for_launch(root, item, job) {
        Ok(inventory) => inventory,
        Err(error) => {
            job.check()?;
            eprintln!("无法记录本次启动的模组清单，{error:#}");
            diagnose::Inventory::default()
        }
    };
    // 备份和读取清单期间实例可能被外部替换，继续启动前再次核对物理身份和组件。
    job.check()?;
    ensure!(item.read_target(root)? == *item, "实例已改变，请重新启动。");
    Ok(inventory)
}

#[cfg(test)]
#[test]
fn silent_launch_protects_world_before_play() -> Result<()> {
    use std::{fs, io::Write};

    // 全部数据只存在于本轮临时目录，不读取、备份或启动玩家的实例。
    let sandbox = tempfile::tempdir()?;
    // 使用正常的本地绝对路径，避免 Windows 规范化后带上备份中心拒绝的设备前缀。
    let root = sandbox.path();
    let folder = root.join("instances/demo");
    let game = folder.join(".minecraft");
    fs::create_dir_all(game.join("mods"))?;
    let item = library::stage_mmc(&folder, "demo", &library::component_index("1.20.1", "", "")?)?;
    let job = Job::new(&Context::default(), "无弹窗启动");
    // 没有加载器的实例含模组时也不弹窗，不存在存档风险时不创建多余的备份。
    fs::write(game.join("mods/example.jar"), b"sample")?;
    before_play(root, &item, &job)?;
    assert!(archive::list(root, &item.id, &job)?.is_empty());

    // 构造无法确认兼容性的世界，验证无须交互就会创建包含原始文件的完整保护快照。
    let world = game.join("saves/Test");
    fs::create_dir_all(world.join("region"))?;
    fs::write(world.join("level.dat"), b"unknown format")?;
    let region = world.join("region/r.0.0.mca");
    fs::write(&region, b"first")?;
    let versions = root.join("versions/1.20.1");
    fs::create_dir_all(&versions)?;
    let mut client = zip::ZipWriter::new(fs::File::create(versions.join("1.20.1.jar"))?);
    client.start_file("version.json", zip::write::SimpleFileOptions::default())?;
    client.write_all(br#"{"world_version":42}"#)?;
    drop(client.finish()?);

    before_play(root, &item, &job)?;
    let snapshots = archive::list(root, &item.id, &job)?;
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].reason, tr("降级保护"));
    let backup = snapshots[0].path.join("instance/.minecraft/saves/Test/level.dat");
    assert_eq!(fs::read(backup)?, b"unknown format");
    assert!(job.can_cancel());

    // 快进服务器或停留在主菜单只改变日志，不应反复复制同一个整合包。
    fs::write(game.join("latest.log"), b"new run")?;
    before_play(root, &item, &job)?;
    assert_eq!(archive::list(root, &item.id, &job)?.len(), 1);

    // 不动 level.dat，等长替换区块仍须建立新的完整副本，不能仅比较世界名、时间或大小。
    fs::write(&region, b"later")?;
    before_play(root, &item, &job)?;
    let snapshots = archive::list(root, &item.id, &job)?;
    assert_eq!(snapshots.len(), 2);
    let saved = snapshots[0].path.join("instance/.minecraft/saves/Test/region/r.0.0.mca");
    assert_eq!(fs::read(&saved)?, b"later");
    // 无论快照里的存档损坏还是其他文件损坏，整实例恢复都会失败，必须重新保护。
    fs::write(saved, b"wrong")?;
    before_play(root, &item, &job)?;
    let snapshots = archive::list(root, &item.id, &job)?;
    assert_eq!(snapshots.len(), 3);
    fs::write(snapshots[0].path.join("instance/.minecraft/mods/example.jar"), b"broken")?;
    before_play(root, &item, &job)?;
    assert_eq!(archive::list(root, &item.id, &job)?.len(), 4);

    // 临时库里用同名文件模拟备份目录不可用。不能跳过失败的备份，也不能改写原存档。
    let home = root.join("snapshots");
    fs::rename(&home, root.join("previous-snapshots"))?;
    fs::write(&home, b"not a directory")?;
    assert!(matches!(
        before_play(root, &item, &job),
        Err(error) if error.to_string().contains("无法完成存档保护备份")
    ));
    assert_eq!(fs::read(world.join("level.dat"))?, b"unknown format");
    Ok(())
}

impl Launcher {
    /// 手动切换游戏版本时保留原有的取消、切换副本和备份后继续三种选择。
    pub(super) fn check_dialog(&mut self, ctx: &Context) {
        self.checks.retain(|question| !question.job.cancelled());
        let Some(question) = self.checks.front() else {
            return;
        };
        let mut decision = None;
        let en = english();
        let result = dialogs::modal("world-downgrade").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 72.).clamp(270., 560.));
            dialogs::heading(ui, "notice", tr("降级保护"), AMBER);
            ui.add(Label::new(&question.title).truncate()).on_hover_text(&question.title);
            ui.separator();
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 270.).clamp(84., 320.))
                .show(ui, |ui| {
                    ui.colored_label(AMBER, if en {
                        "Opening these worlds may damage them. Keep a copy or back up before continuing."
                    } else {
                        "以下世界可能不兼容，打开后可能损坏。请先创建副本或备份。"
                    });
                    for world in &question.worlds {
                        ui.add(Label::new(world).wrap());
                    }
                });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if button(ui, "", tr("取消"), false).clicked() {
                    decision = Some(Choice::Cancel);
                }
                let copy = if en { "Change copy" } else { "在副本中切换" };
                if button(ui, "copy", copy, true).clicked() {
                    decision = Some(Choice::Copy);
                }
                let next = if en { "Back up and continue" } else { "备份后继续" };
                if button(ui, "", next, false).clicked() {
                    decision = Some(Choice::Continue);
                }
            });
        });
        if result.should_close() {
            decision = Some(Choice::Cancel);
        }
        if let Some(choice) = decision {
            // 先在主线程标记取消，避免下载队列先读到失败状态、下一帧才收到取消通知。
            if choice == Choice::Cancel {
                question.job.cancel();
            }
            let _ = question.reply.send(choice);
            self.checks.pop_front();
        }
    }
}
