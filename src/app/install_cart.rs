//! 模组、资源包和光影包共用待安装列表。每类按来源和项目编号去重，详情页可指定版本。
use crate::locale::tr;
use super::*;
use std::sync::{Arc, OnceLock};

pub(super) struct Pick {
    pub project: packs::Project,
    pub release: Option<packs::Release>,
}

impl Pick {
    fn matches(&self, project: &packs::Project) -> bool {
        self.project.source == project.source && self.project.id == project.id
    }
}

/// 队列与工作线程共用每一项的提交凭据。重启后只信任票据中的平台编号，不能复用旧下载地址。
pub(super) struct BatchItem {
    pub ticket: packs::Ticket,
    pub selected: Option<Arc<Pick>>,
    // 安装通知和线程结果走不同通道。即使结果先到，结算也能排除已经成功发布的项目。
    pub installed: OnceLock<Arc<Pick>>,
}

impl BatchItem {
    pub fn new(ticket: packs::Ticket, selected: Option<Arc<Pick>>) -> Self {
        Self { ticket, selected, installed: OnceLock::new() }
    }

    pub fn resolve(&self, mc: &str, loader: &str, job: &Job) -> Result<Arc<Pick>> {
        // 本次会话沿用原引用，安装成功时只取消这一次勾选；恢复时逐项核对原发布，不降级为最新版。
        if let Some(pick) = &self.selected {
            return Ok(pick.clone());
        }
        let (project, release) = self.ticket.resolve(mc, loader, job)?;
        Ok(Arc::new(Pick { project, release }))
    }
}

#[derive(Default)]
pub(super) struct Cart {
    target: Option<Instance>,
    loader: String,
    // 保留点击顺序。用独立引用区分安装中又取消勾选、重新选入的同一个项目。
    pub items: Vec<Arc<Pick>>,
    anchor: Option<(Source, String)>,
}

impl Cart {
    /// 只允许在同一实例、游戏版本和加载器间共享，目录被同名替换时丢弃旧选择。
    pub fn bind(&mut self, target: &Instance, loader: &str) {
        if self.loader == loader && self.target.as_ref() == Some(target) {
            return;
        }
        // 首次安装成功后，主线程的目录扫描可能比子任务通知更早或更晚完成。
        // 只有同一目录由原版变为已选加载器时才沿用勾选，始终以实例库的当前快照为准。
        let added_loader = self.loader == loader
            && self.target.as_ref().is_some_and(|old| {
                old.loader.is_empty()
                    && target.loader == loader
                    && old.same_directory(target)
                    && old.version == target.version
                    && old.game_dir() == target.game_dir()
            });
        if !added_loader {
            self.clear();
        }
        self.target = Some(target.clone());
        self.loader = loader.to_owned();
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.anchor = None;
    }

    pub fn is_selected(&self, project: &packs::Project, release: Option<&packs::Release>) -> bool {
        self.items.iter().any(|pick| {
            pick.matches(project)
                && release.is_none_or(|v| {
                    pick.release
                        .as_ref()
                        .is_some_and(|current| current.id == v.id)
                })
        })
    }

    /// 项目页取消勾选移除整个项目。版本页只切换该项目的版本，不会生成两份相互冲突的任务。
    pub fn toggle(&mut self, project: &packs::Project, release: Option<&packs::Release>) {
        if let Some(index) = self.items.iter().position(|item| item.matches(project)) {
            if self.is_selected(project, release) {
                self.items.remove(index);
            } else {
                self.items[index] = Arc::new(Pick {
                    project: project.clone(),
                    release: release.cloned(),
                });
            }
        } else {
            self.items.push(Arc::new(Pick {
                project: project.clone(),
                release: release.cloned(),
            }));
        }
        self.anchor = Some((project.source, project.id.clone()));
    }

    /// Shift 扩选仅使用本页可见顺序，保留早先在详情页指定的构建。
    pub fn select(&mut self, projects: &[packs::Project], index: usize, shift: bool) {
        if shift
            && let Some((source, id)) = &self.anchor
            && let Some(start) = projects
                .iter()
                .position(|row| row.source == *source && row.id == *id)
        {
            self.add_page(&projects[start.min(index)..=start.max(index)]);
        } else {
            self.toggle(&projects[index], None);
        }
    }

    pub fn add_page(&mut self, projects: &[packs::Project]) {
        for project in projects {
            if !self.is_selected(project, None) {
                self.items.push(Arc::new(Pick {
                    project: project.clone(),
                    release: None,
                }));
            }
        }
    }

    /// 只移除后台已经成功提交的那次选择，后续失败项仍可重试。
    pub fn installed(&mut self, pick: &Arc<Pick>) {
        if let Some(index) = self.items.iter().position(|item| Arc::ptr_eq(item, pick)) {
            self.items.remove(index);
        }
    }

    /// 菜单只列出已选项，跨来源和分页后也能核对或移除。长名称和版本号都在固定列内裁剪。
    fn review(&mut self, ui: &mut Ui, area: Rect) {
        let pick = btn(
            ui,
            area,
            "down",
            &format!("已选 {}", self.items.len()),
            tr("查看待安装列表"),
            Tone::Tab,
        );
        Popup::menu(&pick).show(|ui| {
            ui.set_width(328.);
            let mut remove = None;
            ScrollArea::vertical().max_height(240.).show(ui, |ui| {
                for (index, entry) in self.items.iter().enumerate() {
                    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 46.));
                    let source = if entry.project.source == Source::Modrinth {
                        "mountain"
                    } else {
                        "package"
                    };
                    glyph(
                        ui,
                        source,
                        centered(row.left_center() + vec2(14., 0.), 19.),
                        MINT,
                    );
                    let version = entry
                        .release
                        .as_ref()
                        .map_or(tr("最新兼容正式版"), |v| v.name.as_str());
                    for (offset, text, size, color) in [
                        (0., entry.project.name.as_str(), 14., TEXT),
                        (22., version, 13., MUTED),
                    ] {
                        let space =
                            rect(row.left() + 32., row.top() + offset, row.width() - 72., 22.);
                        if line(ui, space, text, size, offset == 0., color, Align::Min)
                            >= space.width() - 3.
                        {
                            ui.interact(
                                space,
                                ui.id().with((index, offset as i32)),
                                Sense::hover(),
                            )
                            .on_hover_text(text);
                        }
                    }
                    ui.push_id(index, |ui| {
                        if btn(
                            ui,
                            centered(row.right_center() - vec2(18., 0.), 30.),
                            "close",
                            "",
                            tr("移出待安装列表"),
                            Tone::Tab,
                        )
                        .clicked()
                        {
                            remove = Some(index);
                        }
                    });
                }
            });
            if let Some(index) = remove {
                self.items.remove(index);
            }
        });
    }
}

impl Launcher {
    /// 操作区和分页区分别占据页脚两侧。详情页借用介绍栏底部，避免挤压较窄的版本列表。
    pub(super) fn install_cart_bar(&mut self, key: &(String, Kind), ui: &mut Ui, bar: Rect) {
        let Some(target) = self.carts.get(key).and_then(|cart| cart.target.clone()) else {
            return;
        };
        let blocked = self.install_blocker(&target, key.1);
        let cart = self.carts.get_mut(key).expect("已绑定目标实例");
        // 本帧刚移除最后一项时，立即隐藏按钮，下一帧列表恢复原始布局。
        if cart.items.is_empty() {
            return;
        }
        ui.painter().rect_filled(bar, CORNER_RADIUS, SURFACE);
        let y = bar.top() + 4.;
        let left = bar.left() + 4.;
        let width = (bar.width() - 158.).clamp(80., 114.);
        cart.review(ui, rect(left, y, width, 32.));
        if btn(
            ui,
            rect(left + width, y, 32., 32.),
            "close",
            "",
            tr("清空选择 · Esc"),
            Tone::Tab,
        )
        .clicked()
        {
            cart.clear();
        }
        let area = rect(
            left + width + 38.,
            y,
            (bar.right() - left - width - 42.).min(120.),
            32.,
        );
        let mut controls = ui.new_child(
            UiBuilder::new()
                .max_rect(area)
                .id_salt(("install-selection", key)),
        );
        if blocked.is_some() || cart.items.is_empty() {
            controls.disable();
        }
        let tip = if let Some(reason) = blocked {
            reason
        } else if key.1 == Kind::Shader {
            tr("按游戏版本安装所选光影包，需自行启用并配置光影加载器")
        } else if key.1 == Kind::Resource {
            tr("按游戏版本安装所选资源包，保留当前启用顺序")
        } else {
            tr("安装已选模组和必需依赖，未指定版本时使用最新兼容正式版")
        };
        if btn(&controls, area, "download", tr("一键安装"), tip, Tone::Primary).clicked() {
            self.pending_cart = Some(key.clone());
        }
    }

    /// 同一帧只渲染一个目录。等设置页归还 Java 任务状态后，再提交本次选择。
    pub(super) fn submit_cart(&mut self) {
        if let Some(key) = self.pending_cart.take()
            && let Some(cart) = self.carts.get(&key)
            && let Some(target) = cart.target.clone()
        {
            let result = self.install_batch(target, cart.loader.clone(), cart.items.clone());
            self.report(result);
        }
    }
}

#[cfg(test)]
#[test]
fn install_selection_keeps_only_failed_items() -> Result<()> {
    for (kind, loader, folder, ext) in [
        (Kind::Resource, "", "resourcepacks", "zip"),
        (Kind::Shader, "", "shaderpacks", "zip"),
        (Kind::Mod, "fabric", "mods", "jar"),
    ] {
        // 原版实例安装资源和光影，Fabric 实例安装模组，第二项故意绑定其他项目的发布，验证失败后第三项仍能完成。
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let path = root.join("instances/batch");
        let game = path.join(".minecraft");
        let file = |index: usize| game.join(folder).join(format!("test{index}.{ext}"));
        std::fs::create_dir_all(&game)?;
        crate::io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
        if kind == Kind::Mod {
            crate::io::write_json(
                &path.join("loader.json"),
                &json!({"loader":"fabric","minecraft":"1.21.1","version":"0.16.14"}),
            )?;
        }
        library::stage_instance(&path, "测试实例", "1.21.1")?;
        let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
        let target = app.lib.instance("batch").unwrap().clone();
        let entries = (1..=3)
            .map(|i| packs::cached_test_project(&root, i, kind))
            .collect::<Result<Vec<_>>>()?;
        let projects: Vec<_> = entries.iter().map(|(p, _)| p.clone()).collect();
        let key = (target.id.clone(), kind);
        let cart = app.carts.entry(key.clone()).or_default();
        cart.bind(&target, loader);
        cart.select(&projects, 0, false);
        cart.select(&projects, 2, true);
        for index in [0, 1, 2] {
            cart.toggle(
                &projects[index],
                Some(&entries[if index == 1 { 0 } else { index }].1),
            );
        }
        cart.add_page(&projects);
        assert_eq!(cart.items.len(), 3);
        // 同一项目修正版本后直接重试，已安装的两个文件无需重新选择。
        for attempt in 0..2 {
            app.install_batch(target.clone(), loader.into(), app.carts[&key].items.clone())?;
            let deadline = Instant::now() + Duration::from_secs(8);
            while app.transfer.is_some() {
                ensure!(Instant::now() < deadline, "批量安装超时");
                app.poll_tasks();
                std::thread::sleep(Duration::from_millis(5));
            }
            app.poll_tasks();
            assert!(file(1).is_file() && file(3).is_file());
            if attempt == 0 {
                let cart = app.carts.get_mut(&key).unwrap();
                assert!(!file(2).exists());
                assert_eq!(cart.items.len(), 1);
                assert!(cart.is_selected(&projects[1], None));
                cart.toggle(&projects[1], Some(&entries[1].1));
            }
        }
        assert!(app.carts[&key].items.is_empty() && file(2).is_file());
    }
    Ok(())
}
