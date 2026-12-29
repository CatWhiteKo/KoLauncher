//! 异步 Java 操作只写回发起时的实例。运行时安装成功与偏好是否仍可写入是两件事。
use super::{Instance, Library, folders};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub(crate) struct JavaScope {
    pub id: String,
    // 保留 UUID、物理目录编号及路径。换版允许组件变化，但同名替换不能继承原任务。
    target: Option<Box<Instance>>,
    // 分开记录直接指定和全局候选，避免相同路径在“继承”和“独立指定”之间切换时误写。
    local: Option<PathBuf>,
    global: Option<PathBuf>,
}

impl JavaScope {
    pub(crate) fn capture(lib: &Library, id: &str) -> Self {
        Self {
            id: id.to_owned(),
            target: lib.instance(id).cloned().map(Box::new),
            local: lib.choice(id).filter(|_| !id.is_empty()).map(Path::to_owned),
            global: lib.choice("").map(Path::to_owned),
        }
    }

    /// 新建实例和换版副本此前没有独立偏好。在发布线程交回结果前固定新身份，绝不继承来源的写入权。
    pub(crate) fn published(&self, root: &Path, id: &str) -> Result<Self> {
        if self.id == id {
            return Ok(self.clone());
        }
        let path = folders::resolve(root, id)?;
        ensure!(folders::key(root, &path)? == id, "新实例的目录已变化。");
        let mut target = Instance::load(path)?;
        target.id = id.to_owned();
        Ok(Self {
            id: id.to_owned(),
            target: Some(Box::new(target)),
            local: None,
            global: self.global.clone(),
        })
    }

    pub(crate) fn save(&self, lib: &mut Library, path: &Path) -> Result<()> {
        // 先核对两层偏好。用户已明确改选时仅保留安装结果，不弹窗、不覆盖选择。
        if self.global.as_deref() != lib.choice("")
            || (!self.id.is_empty() && self.local.as_deref() != lib.choice(&self.id))
        {
            return Ok(());
        }
        // 同时核对库索引和磁盘实物；即使外部替换尚未被轮询捕捉，也不能写入新目录。
        let _guard = if self.id.is_empty() {
            None
        } else {
            let original = self.target.as_ref().context("缺少原实例的 Java 选择记录。")?;
            ensure!(
                lib.instance(&self.id).is_some_and(|item| original.same_directory(item)),
                "实例已移走或替换，未更改 Java 偏好。"
            );
            Some(original.cover_guard().context("原实例已变化，未更改 Java 偏好。")?)
        };
        lib.set_java(&self.id, Some(path))
    }
}

#[cfg(test)]
#[test]
fn stale_java_choice_cannot_rebind_an_instance() -> Result<()> {
    // 只用临时实例和占位路径，不启动 Java，也不改动玩家的运行时目录。
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = root.join("instances/demo");
    let create = || -> Result<()> {
        std::fs::create_dir_all(dir.join(".minecraft"))?;
        super::stage_mmc(&dir, "demo", &super::component_index("1.20.1", "", "")?)?;
        Ok(())
    };
    create()?;
    let mut lib = Library::open(root.to_owned())?;
    let first = root.join("first");
    let second = root.join("second");
    let pending = JavaScope::capture(&lib, "demo");
    lib.set_java("demo", Some(&second))?;
    pending.save(&mut lib, &first)?;
    assert_eq!(lib.choice("demo"), Some(second.as_path()));

    // 在索引刷新前和刷新后都应拒绝接管同名目录；新的独立任务才允许选择运行时。
    let original = JavaScope::capture(&lib, "demo");
    std::fs::rename(&dir, root.join("original"))?;
    create()?;
    assert!(original.save(&mut lib, &first).is_err());
    lib.scan()?;
    // 新实例没有旧偏好，旧任务被视为已经过时而不再写回。
    original.save(&mut lib, &first)?;
    assert!(lib.choice("demo").is_none());
    JavaScope::capture(&lib, "demo").save(&mut lib, &second)?;
    assert_eq!(lib.choice("demo"), Some(second.as_path()));
    Ok(())
}
