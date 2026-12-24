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
