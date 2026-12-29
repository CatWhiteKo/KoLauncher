//! 实例目录使用可读名称。名称只决定 instances 下的一个子目录，不允许覆盖已有目录。
use super::{Config, Instance, Library, directory, identify_directory, instance_id};
use crate::{io, job::Job, mmc, packs};
use anyhow::{Context, Result, ensure};
use std::{fs, io::ErrorKind, path::Path};
use uuid::Uuid;

impl Instance {
    /// 只在目录采用同名编号时展示编号。原始标题保留给重命名输入框，避免反复追加后缀。
    pub fn label(&self) -> &str {
        let leaf = self.id.rsplit('/').next().unwrap_or(&self.id);
        let numbered = leaf
            .strip_prefix(&self.name)
            .and_then(|tail| tail.strip_prefix(" ("))
            .and_then(|tail| tail.strip_suffix(')'))
            .is_some_and(|n| n.parse::<u64>().is_ok_and(|value| value >= 2));
        if numbered { leaf } else { &self.name }
    }
}

fn available_name(folder: &Path, title: &str, current: Option<&Instance>) -> Result<String> {
    let stem = packs::instance_stem(title);
    ensure!(
        instance_id(&stem) && directory(folder),
        "实例名称或实例库目录无效。"
    );
    // 导入和复制可能耗时很长，提交前再次确认父目录没有被替换成外部快照。
    super::folders::check_layout(folder)?;
    // 按自然顺序尝试名称。空目录、损坏的实例和失效的链接也算占用，不能只看界面列表。
    let mut candidate = stem.clone();
    let mut number = 1_u64;
    loop {
        let path = folder.join(&candidate);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error).context("无法检查实例目录是否已存在。"),
            Ok(meta) => {
                // 在大小写不敏感的文件系统上，单独修改字母大小写不应产生重名后缀。
                if let Some(item) = current
                    && meta.is_dir()
                    && io::regular(&meta)
                    && (item
                        .path
                        .file_name()
                        .is_some_and(|name| name == candidate.as_str())
                        || (item
                            .id
                            .rsplit('/')
                            .next()
                            .is_some_and(|name| name.to_lowercase() == candidate.to_lowercase())
                            && item.directory_id == Some(identify_directory(&path)?.1)))
                {
                    return Ok(candidate);
                }
            }
        }
        number += 1;
        candidate = format!("{stem} ({number})");
    }
}

pub(crate) fn publish_directory(
    folder: &Path,
    stage: &Path,
    title: &str,
    job: &Job,
) -> Result<String> {
    // 在同一卷上一次性发布，名称检查后即使有人抢先创建目标，系统也会拒绝覆盖。
    let id = available_name(folder, title, None)?;
    job.commit()?;
    io::move_directory(stage, &folder.join(&id))
        .context("无法提交实例目录，请检查目录占用和权限。")?;
    Ok(id)
}

impl Config {
    pub(super) fn move_preferences(&mut self, old: &str, new: &str) {
        // 只移动对应实例的配置键，保留 JVM 下尚未识别的扩展字段。
        if let Some(uuid) = self.instance_identities.remove(old) {
            self.instance_identities.insert(new.to_owned(), uuid);
        }
        if self.last_instance == old {
            self.last_instance = new.to_owned();
        }
        if let Some(path) = self.java.instances.remove(old) {
            self.java.instances.insert(new.to_owned(), path);
        }
        // 显示名触发目录改名时，游戏偏好与时长迁移到新键，不复制继承中的全局设置。
        if let Some(game) = self.game_overrides.remove(old) {
            self.game_overrides.insert(new.to_owned(), game);
        }
        if let Some(seconds) = self.play_seconds.remove(old) {
            self.play_seconds.insert(new.to_owned(), seconds);
        }
        if let Some(items) = self
            .jvm
            .get_mut("instances")
            .and_then(|v| v.as_object_mut())
            && let Some(value) = items.remove(old)
        {
            items.insert(new.to_owned(), value);
        }
    }
}

impl Library {
    pub(super) fn name_existing_instances(&mut self) -> Result<()> {
        // 询问和仅显示名两种模式均不允许后台自行改名。
        if self.behavior().rename != super::preferences::RenameMode::Folder {
            return Ok(());
        }
        // 只处理启动器曾生成的 32 位 UUID v4 目录。用户自行命名的文件夹不应被启动时的扫描改写。
        let pending: Vec<_> = self
            .instances
            .iter()
            .filter(|item| {
                // 外部启动器也会使用 UUID。没有本机运行记录的目录不能因扫描自动改名。
                // 只对原生数据目录执行既有命名规则，接入外部实例库不会自动重命名文件夹。
                item.path.parent() == Some(self.root.join("instances").as_path())
                    && item.id.len() == 32
                    && item.path.join("version.json").is_file()
                    && item.id != item.name
                    && Uuid::parse_str(&item.id).is_ok_and(|id| {
                        id.get_version_num() == 4 && id.simple().to_string() == item.id
                    })
            })
            .cloned()
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        for item in pending {
            // 已有实例只移动目录，不重写名称和存档。占用中的实例继续保留，其他实例仍能使用。
            if let Err(error) = self.move_instance(&item, &item.name) {
                eprintln!("暂未能将实例目录改为 {}，{error:#}", item.name);
            }
        }
        self.scan()
    }

    pub fn rename_instance(&mut self, item: &Instance, title: &str) -> Result<String> {
        Instance::validate_name(title)?;
        let id = self.move_instance(item, title.trim())?;
        // 同步刷新并丢弃改名前的目录检查结果，后续操作只使用新路径。
        self.scan()?;
        Ok(id)
    }

    fn move_instance(&mut self, item: &Instance, title: &str) -> Result<String> {
        // 从已加锁的数据根重新定位原目录，拒绝替换过的实例和仍在回收的配置。
        let folder = super::folders::parent(&self.root, &item.path)?;
        let (_root, root_id) = identify_directory(&self.root)?;
        let (_parent, _) = identify_directory(&folder)?;
        ensure!(
            self.root_id == Some(root_id)
                && self.config.pending_instance_removal.is_none()
                && item.directory_id.is_some()
                && item.read_target(&self.root)? == *item,
            "实例已变化，请刷新后再重命名。"
        );
        let leaf = available_name(folder, title, Some(item))?;
        let to = folder.join(leaf);
        let id = super::folders::key(&self.root, &to)?;
        let moved = id != item.id;
        // 先确定旧库同名实例的偏好能否安全暂存；仅修改显示名不涉及身份换键。
        let reserved = if moved {
            self.rename_reservation(item, &id)?
        } else {
            None
        };
        let original = (title != item.name)
            .then(|| io::read_limited(&item.path.join("instance.cfg"), 256 * 1024))
            .transpose()?;
        if moved {
            io::move_directory(&item.path, &to)
                .context("无法改名，请关闭正在使用此实例的程序。")?;
        }
        // 成功移动之后才写显示名和偏好，任一步失败都恢复已改动的内容。
        let mut wrote = false;
        let result: Result<()> = (|| {
            if let Some(bytes) = &original {
                mmc::save_instance(&to.join("instance.cfg"), Some(bytes), title)?;
                wrote = true;
            }
            if moved {
                // 先给旧 UUID 让出独立保留键，再把当前实例迁到空出的名称。两步一次发布，失败时一起回滚。
                self.edit(|config| {
                    if let Some(reserved) = reserved {
                        config.move_preferences(&id, &reserved);
                    }
                    config.move_preferences(&item.id, &id);
                })?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            if wrote && let Some(bytes) = original {
                io::write_atomic(&to.join("instance.cfg"), &bytes)
                    .with_context(|| format!("改名失败且无法恢复实例配置，{error:#}"))?;
            }
            if moved {
                io::move_directory(&to, &item.path).with_context(|| {
                    format!("无法恢复目录，实例仍在 {}，{error:#}", to.display())
                })?;
            }
            return Err(error);
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::stage_instance;
    use serde_json::json;

    #[test]
    fn named_folder_keeps_instance_and_preferences() -> Result<()> {
        // 只操作独立临时库，模拟已有随机目录和一个重名的用户目录。
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let folder = root.join("instances");
        let old = Uuid::new_v4().simple().to_string();
        let source = folder.join(&old);
        fs::create_dir_all(source.join(".minecraft/saves"))?;
        fs::create_dir(folder.join("我的世界 1.21"))?;
        io::write_json(&source.join("version.json"), &json!({"id":"1.21"}))?;
        stage_instance(&source, "我的世界 1.21", "1.21")?;
        let identity = identify_directory(&source)?.1;
        io::write_json(
            &root.join("launcher.json"),
            &json!({
                "lastInstance": old,
                "java":{"instances":{(old.clone()):"runtime"}},
                "gameOverrides":{(old.clone()):{"width":1280}},
                "jvm":{"instances":{(old.clone()):{"arguments":"-ea"}}}
            }),
        )?;
        let mut lib = Library::open(root.to_owned())?;
        let item = lib.instances[0].clone();
        assert_eq!(item.id, "我的世界 1.21 (2)");
        assert_eq!(lib.last(), item.id);
        assert!(folder.join("我的世界 1.21").is_dir());
        // 修改显示名时保留原始标点，目录禁止路径分隔符，移动前后的目录身份保持一致。
        let new = lib.rename_instance(&item, "生存:测试/二")?;
        assert_eq!(new, "生存_测试_二");
        assert_eq!(lib.last(), new);
        assert_eq!(lib.choice(&new), Some(Path::new("runtime")));
        assert_eq!(lib.jvm(&new)?.arguments.as_deref(), Some("-ea"));
        // 自动整理目录和手动改名各迁移一次，只有最终目录名保留独立配置。
        assert!(lib.game_overrides(&old).is_none() && lib.game_overrides(&item.id).is_none());
        assert_eq!(lib.game_options(&new).width, 1280);
        let item = lib.instance(&new).unwrap();
        assert_eq!(item.name, "生存:测试/二");
        assert!(item.directory_id == Some(identity) && item.game_dir().join("saves").is_dir());
        Ok(())
    }
}
