//! 本地服务端只登记用户选择的启动入口。读取列表、恢复选择和移除记录均不访问服务端目录。
use super::*;
use std::path::Component;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Server {
    // 身份与显示名、入口路径分离，同名服务端也可以独立管理。
    pub id: String,
    pub name: String,
    pub entry: PathBuf,
    // 未指定时由启动界面解析当前全局 Java，不把当时的全局路径固化在记录里。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java: Option<PathBuf>,
}

impl Server {
    /// 显式指定的路径即使失效也不偷偷换成另一套 Java，展示、重选和真实启动使用同一个来源。
    pub(crate) fn java_path<'a>(&'a self, lib: &'a Library) -> Option<&'a Path> {
        self.java.as_deref().or_else(|| lib.choice(""))
    }
}

/// 只为比较折叠路径组件，实际启动仍使用界面验证过的原路径。
/// 复用项目对 Windows 大小写、分隔符和扩展路径前缀的处理，不对离线目录调用 canonicalize。
fn entry_key(entry: &Path) -> PathBuf {
    let key = java::path_key(entry);
    let mut normalized = PathBuf::new();
    for part in Path::new(&key).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(part),
        }
    }
    normalized
}

/// 创建任务只持有目标父目录和登记路径快照，不借用界面列表，也不要求旧服仍然在线。
pub(crate) struct ServerDestination {
    pub(crate) parent: PathBuf,
    reserved: BTreeSet<PathBuf>,
}

impl ServerDestination {
    pub(crate) fn new<'a>(parent: PathBuf, folders: impl Iterator<Item = &'a Path>) -> Self {
        // 与重复导入使用相同的路径比较规则。保留整个工作目录，而非某个特定版本的启动文件。
        let reserved = folders.map(entry_key).collect();
        Self { parent, reserved }
    }

    pub(crate) fn available(&self, title: &str) -> Result<PathBuf> {
        let stem = packs::instance_stem(title);
        ensure!(instance_id(&stem), "服务端目录名无效。");
        // 在截短并清洗过的名称后追加编号，不再二次截短，以免长名称丢掉区分新旧服的后缀。
        let mut number = 1_u64;
        let mut candidate = self.parent.join(&stem);
        loop {
            if !self.reserved.contains(&entry_key(&candidate)) {
                // 失效链接和空目录仍算占用。没有权限核实的路径不能按空闲处理。
                match fs::symlink_metadata(&candidate) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
                    Err(error) => return Err(error).context("无法检查服务端目录是否已存在。"),
                    Ok(_) => {}
                }
            }
            number += 1;
            candidate = self.parent.join(format!("{stem} ({number})"));
        }
    }

    pub(crate) fn publish(&self, stage: &Path, title: &str, job: &Job) -> Result<PathBuf> {
        // 沿用实例发布的布局检查与同卷无覆盖改名；预览之后新出现的目录同样不能被覆盖。
        ensure!(directory(&self.parent), "服务端上级目录无效。");
        folders::check_layout(&self.parent)?;
        let folder = self.available(title)?;
        job.commit()?;
        io::move_directory(stage, &folder).context("无法提交服务端目录，请检查目录占用和权限。")?;
        Ok(folder)
    }
}

/// 名称只用于显示，允许重名，不参与目录拼接或文件重命名。
fn display_name(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && !name.contains(char::is_control),
        "请输入有效的服务端名称。"
    );
    Ok(name.to_owned())
}

impl Library {
    /// 创建、启动和改绑共用同一个回收门禁，避免关闭设置页后从服务端工作区反向占用 Java。
    pub(crate) fn ensure_server_java_idle(&self) -> Result<()> {
        ensure!(
            !self.java_removal_pending(),
            "请等待 Java 回收完成并写回设置后再操作服务端。"
        );
        Ok(())
    }

    pub(crate) fn servers(&self) -> &[Server] {
        &self.config.local_servers
    }

    pub(crate) fn selected_server(&self) -> Option<&Server> {
        // 如果配置中引用的记录已经不存在，不擅自切换到另一份启动入口。
        self.servers()
            .iter()
            .find(|server| server.id == self.config.last_local_server)
    }

    /// 按稳定标识重新定位，拒绝已经失效的界面操作，避免按旧行号修改相邻项。
    fn server_index(&self, id: &str) -> Result<usize> {
        self.servers()
            .iter()
            .position(|server| server.id == id)
            .context("服务端记录不存在，请重新选择。")
    }

    fn server_by_entry(&self, entry: &Path) -> Result<Option<usize>> {
        ensure!(
            entry.is_absolute() && entry.to_str().is_some(),
            "服务端入口需要可保存的绝对路径。"
        );
        let key = entry_key(entry);
        Ok(self
            .servers()
            .iter()
            .position(|server| entry_key(&server.entry) == key))
    }

    pub(crate) fn add_server(
        &mut self,
        entry: PathBuf,
        java: Option<PathBuf>,
        name: &str,
        select: bool,
    ) -> Result<()> {
        // 用户在后台创建期间可能已经回到另一个控制台，不让迟到的任务改掉他的操作目标。
        let select = select || self.selected_server().is_none();
        // 重复导入只恢复选择，不能让本次导入的建议名称或 Java 覆盖已有设置。
        if let Some(index) = self.server_by_entry(&entry)? {
            if !select {
                return Ok(());
            }
            return self.edit(|config| {
                config
                    .last_local_server
                    .clone_from(&config.local_servers[index].id);
            });
        }
        // 新记录即使没有独立路径也会继承全局 Java；旧记录仅恢复选择，不改变回收范围。
        self.ensure_server_java_idle()?;
        let server = Server {
            id: Uuid::new_v4().simple().to_string(),
            name: display_name(name)?,
            entry,
            java,
        };
        // 新增和选中必须一次写入，磁盘冲突或写入失败时内存列表也保持原样。
        self.edit(|config| {
            if select {
                config.last_local_server.clone_from(&server.id);
            }
            config.local_servers.push(server);
        })
    }

    pub(crate) fn select_server(&mut self, id: &str) -> Result<()> {
        self.server_index(id)?;
        self.edit(|config| config.last_local_server = id.to_owned())
    }

    pub(crate) fn rename_server(&mut self, id: &str, name: &str) -> Result<()> {
        let index = self.server_index(id)?;
        let name = display_name(name)?;
        self.edit(|config| config.local_servers[index].name = name)
    }

    pub(crate) fn set_server_java(&mut self, id: &str, path: Option<PathBuf>) -> Result<()> {
        // 恢复继承也可能重新指向正在回收的全局安装，不能只拦截显式选择。
        self.ensure_server_java_idle()?;
        let index = self.server_index(id)?;
        self.edit(|config| config.local_servers[index].java = path)
    }

    pub(crate) fn relink_server(&mut self, id: &str, entry: PathBuf) -> Result<()> {
        let index = self.server_index(id)?;
        // 允许重新选取自身的入口，不允许把两个独立记录指向同一启动文件。
        ensure!(
            self.server_by_entry(&entry)?
                .is_none_or(|other| other == index),
            "该启动入口已登记在另一个服务端中。"
        );
        self.edit(|config| config.local_servers[index].entry = entry)
    }

    pub(crate) fn forget_server(&mut self, id: &str) -> Result<()> {
        let index = self.server_index(id)?;
        self.edit(|config| {
            // 只移除配置中的一条记录。移除非当前项时保持选中对象不变。
            let servers = &mut config.local_servers;
            servers.remove(index);
            if config.last_local_server == id {
                // 原位置现在是下一项。若刚移除末项则选上一项，空列表清除选择。
                config.last_local_server = servers
                    .get(index)
                    .or_else(|| servers.last())
                    .map(|server| server.id.clone())
                    .unwrap_or_default();
            }
        })
    }
}

#[cfg(test)]
#[test]
fn server_java_removal_tracks_bindings_and_guards_changes() -> Result<()> {
    // 只在临时库模拟配置事务，不创建、运行或移动真实的 Java 安装。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut lib = Library::open_portable(root)?;
    let version = "21.0.1+12";
    let entry = java::managed_path(version).context("无法推导受管 Java 入口。")?;
    let other = root.join("other-java");
    lib.register("receipt".into(), version.into())?;
    lib.set_java("", Some(&entry))?;
    lib.add_server(root.join("a.jar"), Some(entry.clone()), "同名", true)?;
    lib.add_server(root.join("b.jar"), None, "同名", false)?;
    lib.add_server(root.join("c.jar"), Some(other.clone()), "其他", false)?;
    let id = lib.servers()[0].id.clone();
    let plan = lib.removal(version, "receipt").unwrap();
    assert_eq!(plan.direct_servers.as_slice(), &lib.servers()[..1]);
    assert_eq!(plan.inherited_servers.as_slice(), &lib.servers()[1..2]);
    assert_eq!(lib.servers()[1].java_path(&lib), Some(entry.as_path()));

    // 确认后改为继承即使仍使用同一 Java，也不能沿用先前的清理清单。
    lib.set_server_java(&id, None)?;
    assert!(lib.begin_removal(&plan).is_err());
    lib.set_server_java(&id, Some(entry.clone()))?;
    lib.begin_removal(&plan)?;
    assert!(lib.ensure_server_java_idle().is_err());
    assert!(lib.set_server_java(&id, None).is_err());
    assert!(lib.set_server_java(&id, Some(other.clone())).is_err());
    assert!(lib.add_server(root.join("d.jar"), None, "新服", false).is_err());
    lib.finish_removal(false)?;
    assert_eq!(lib.servers()[0].java.as_ref(), Some(&entry));
    assert_eq!(lib.choice(""), Some(entry.as_path()));

    // 移动成功才清掉目标安装，未受影响的独立绑定不变，后续改绑也应恢复。
    lib.begin_removal(&plan)?;
    lib.finish_removal(true)?;
    lib.ensure_server_java_idle()?;
    assert!(lib.servers()[0].java.is_none() && lib.choice("").is_none());
    assert!(lib.servers()[1].java_path(&lib).is_none());
    assert_eq!(lib.servers()[2].java.as_ref(), Some(&other));
    lib.set_server_java(&id, Some(other))?;
    Ok(())
}

#[cfg(test)]
#[test]
fn local_server_selection_survives_restart() -> Result<()> {
    // 不创建真实服务端，覆盖离线入口的去重、选择恢复与相邻项回退。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut lib = Library::open_portable(root)?;
    lib.add_server(root.join("one.jar"), None, "一", true)?;
    let id = lib.selected_server().unwrap().id.clone();
    lib.rename_server(&id, "主服")?;
    lib.set_server_java(&id, Some(root.join("java")))?;
    lib.relink_server(&id, root.join("main.jar"))?;
    lib.add_server(root.join("two.jar"), None, "二", true)?;
    let second = lib.selected_server().unwrap().id.clone();
    assert!(lib.relink_server(&id, root.join("two.jar")).is_err());
    lib.add_server(root.join("sub/../main.jar"), None, "重复导入", true)?;
    drop(lib);

    let mut lib = Library::open_portable(root)?;
    assert_eq!(lib.servers().len(), 2);
    let restored = lib.selected_server().unwrap();
    assert_eq!(restored.id, id);
    assert_eq!(restored.name, "主服");
    assert_eq!(restored.java, Some(root.join("java")));
    lib.select_server(&second)?;
    lib.forget_server(&second)?;
    assert_eq!(lib.selected_server().unwrap().id, id);
    lib.forget_server(&id)?;
    assert!(lib.selected_server().is_none() && lib.servers().is_empty());
    Ok(())
}
