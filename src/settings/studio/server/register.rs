//! 从已有服务端登记或修复入口。选择、识别、登记和执行相互独立，拖入文件绝不会开服。
use super::*;

/// 记住检测开始时要修复的记录，不能用任务结束时恰好选中的另一项替代。
pub(super) struct Found {
    pub(super) root: PathBuf,
    pub(super) entries: Vec<PathBuf>,
    pub(super) relink: Option<String>,
    // 扫描超出限制时给出原因，同时保留可信文件选择器，避免被迫重新扫描相同目录。
    pub(super) issue: Option<String>,
}

impl Panel {
    /// 入口可能在启动器关闭期间被移动。重进页面只复核选中项，不扫描其它服务端目录。
    pub(in crate::settings::studio) fn reveal(&mut self) {
        self.reveal = true;
        // 即使创建页暂时收起，下一次打开也须先复核离开期间可能变化的模组集合。
        self.creator.revisit();
        for state in self.sessions.values_mut() {
            state.checked = None;
        }
    }

    /// 从文件夹、拖放或显式文件选择进入同一条后台路径。扫描只读取本机文件。
    pub(in crate::settings::studio) fn import(
        &mut self,
        ctx: &Context,
        path: PathBuf,
        relink: Option<String>,
    ) -> Result<()> {
        ensure!(self.job().is_none(), "请等待当前服务端文件任务完成。");
        self.choices = None;
        self.creating = false;
        self.discovering = Some(Task::start(
            ctx,
            t("识别服务端入口", "Finding server entries"),
            move |job| {
                job.check()?;
                let meta = fs::symlink_metadata(&path)?;
                ensure!(io::regular(&meta), "请选择普通目录或服务端文件。");
                let (root, entries, issue) = if meta.is_dir() {
                    packs::check_local(&path)?;
                    match detect::entries(&path) {
                        Ok(entries) => (path, entries, None),
                        Err(error) => {
                            eprintln!("未能识别服务端目录，{error:#}");
                            (path, vec![], Some(format!("{error:#}")))
                        }
                    }
                } else {
                    // 手选的非标准核心同样必须通过根目录、文件类型及固定相对路径检查。
                    let root = validate(&path)?.to_owned();
                    (root, vec![path], None)
                };
                job.check()?;
                Ok(Found {
                    root,
                    entries,
                    relink,
                    issue,
                })
            },
        ));
        Ok(())
    }

    /// 所有来源最终都登记实际发布的入口。配置成功写入后再切换视图，避免界面假装已经保存。
    pub(super) fn register(
        &mut self,
        lib: &mut Library,
        entry: PathBuf,
        java: Option<PathBuf>,
        relink: Option<&str>,
        select: bool,
    ) -> Result<()> {
        let folder = validate(&entry)?;
        if let Some(id) = relink {
            ensure!(
                self.sessions.get(id).is_none_or(|s| s.process.is_none()),
                "请先停止要更换入口的服务端。"
            );
            lib.relink_server(id, entry)?;
            // 路径已改变，与旧目录绑定的输入、配置快照与日志都不再可用。
            self.sessions.remove(id);
        } else {
            let name = folder
                .file_name()
                .and_then(|name| name.to_str())
                .context("无法读取服务端目录名。")?
                .to_owned();
            lib.add_server(entry, java, &name, select)?;
            if !select {
                return Ok(());
            }
        }
        self.choices = None;
        self.creating = false;
        self.filter.clear();
        self.reveal();
        Ok(())
    }

    /// 文件选择用于自定义核心及更换入口，普通导入优先让用户直接提供整个文件夹。
    fn pick_file(
        &mut self,
        ctx: &Context,
        relink: Option<String>,
        base: Option<&Path>,
    ) -> Result<()> {
        let mut picker = rfd::FileDialog::new()
            .set_title(t(
                "选择可信的服务端启动文件",
                "Choose a trusted server entry",
            ))
            .add_filter("JAR / Forge / NeoForge", &["jar", "txt"]);
        if let Some(folder) = base {
            picker = picker.set_directory(folder);
        }
        if let Some(entry) = picker.pick_file() {
            self.import(ctx, entry, relink)?;
        }
        Ok(())
    }

    /// 列表与详情共用这一处操作分发。写入都绑定稳定标识，先前的排序与搜索结果不参与写入。
    pub(super) fn apply(&mut self, ctx: &Context, lib: &mut Library, action: Action) -> Result<()> {
        ctx.request_repaint();
        match action {
            Action::Select(id) => {
                lib.select_server(&id)?;
                // 重新选服意味着离开入口识别。丢弃只读扫描任务会请求取消，迟到的结果不能覆盖新选择。
                self.discovering = None;
                self.creating = false;
                self.choices = None;
                let state = self.sessions.entry(id).or_default();
                state.checked = None;
                state.forgetting = false;
                state.force = false;
            }
            Action::Create => {
                // 即使是空列表欢迎页，也不能在回收期间启动创建流程。
                lib.ensure_server_java_idle()?;
                // 从同一工作区的控制台返回创建草稿时，不一定会重新触发主导航的 reveal。
                if !self.creating {
                    self.creator.revisit();
                }
                self.choices = None;
                self.creating = true;
            }
            Action::Back => {
                self.choices = None;
                self.creating = false;
            }
            Action::Browse | Action::Locate => {
                let target = if matches!(action, Action::Locate) {
                    Some(lib.selected_server().context("请选择服务端。")?.id.clone())
                } else {
                    None
                };
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(t("选择可信的服务端目录", "Choose a trusted server folder"))
                    .pick_folder()
                {
                    self.import(ctx, path, target)?;
                }
            }
            Action::File => {
                let relink = self.choices.as_ref().and_then(|found| found.relink.clone());
                let folder = self.choices.as_ref().map(|found| found.root.clone());
                self.pick_file(ctx, relink, folder.as_deref())?;
            }
            Action::Register(path) => {
                let relink = self.choices.as_ref().and_then(|found| found.relink.clone());
                self.register(lib, path, None, relink.as_deref(), true)?;
            }
            action => {
                let server = lib.selected_server().context("请先选择服务端。")?.clone();
                let id = &server.id;
                // 运行中可以随时浏览其他条目，但不能修改启动入口、Java、备份或移除该进程的记录。
                ensure!(
                    self.sessions.get(id).is_none_or(|s| s.process.is_none()),
                    "请先停止这个服务端。"
                );
                ensure!(self.job().is_none(), "请等待当前服务端文件任务完成。");
                // 工作区打开后 Java 也可能被外部移走；此时同一次点击转入重选，不启动失效路径。
                let action = if matches!(action, Action::Start)
                    && !server.java_path(lib).is_some_and(usable_java)
                {
                    self.sessions.entry(id.clone()).or_default().checked = None;
                    Action::Java
                } else {
                    action
                };
                match action {
                    Action::Start | Action::Backup => {
                        // 文件可能在打开页面之后移走。让下一帧同步显示可重新定位的入口状态。
                        self.sessions.entry(id.clone()).or_default().checked = None;
                        if matches!(action, Action::Start) {
                            self.start(lib, &server)?;
                        } else {
                            self.start_backup(ctx, lib, &server)?;
                        }
                    }
                    Action::Restore(record) => self.start_restore(ctx, lib, &server, *record)?,
                    Action::Relink => {
                        let folder = server_root(&server.entry).ok().filter(|p| p.is_dir());
                        self.pick_file(ctx, Some(id.clone()), folder)?;
                    }
                    Action::Forget => {
                        // 只撤掉本地登记，绝不触碰原有服务器目录、配置、玩家数据或存档。
                        lib.forget_server(id)?;
                        self.sessions.remove(id);
                        self.filter.clear();
                        self.reveal();
                    }
                    Action::Java => {
                        lib.ensure_server_java_idle()?;
                        if let Some(path) = rfd::FileDialog::new()
                            .set_title(t("选择 Java 可执行文件", "Choose Java executable"))
                            .pick_file()
                        {
                            ensure!(usable_java(&path), "所选 Java 文件不可用。");
                            lib.set_server_java(id, Some(path))?;
                            // 用户可能在原位置重新安装后选回同一路径，也必须重新核验。
                            self.sessions.entry(id.clone()).or_default().checked = None;
                        }
                    }
                    Action::InheritJava => lib.set_server_java(id, None)?,
                    _ => unreachable!("不依赖当前选中项的操作已在上方处理"),
                }
            }
        }
        Ok(())
    }
}
