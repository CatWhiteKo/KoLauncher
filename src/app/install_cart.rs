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

/// 只在会话内使用。来源不参与分组，同名的跨站项目仍由 Pick 分开识别。
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CartKey {
    root: PathBuf,
    pub(super) id: String,
    uuid: String,
    mc: String,
    loader: String,
    kind: Kind,
}

impl CartKey {
    /// 原版实例还没有实际加载器，必须记录本轮检索选择的加载器，而不是实例的空值。
    pub(super) fn new(lib: &Library, target: &Instance, loader: &str, kind: Kind) -> Self {
        Self {
            root: lib.root.clone(),
            id: target.id.clone(),
            uuid: target.uuid.clone(),
            mc: target.version.clone(),
            loader: loader.to_owned(),
            kind,
        }
    }
}

/// 模组允许在原版实例上试选加载器；资源包和光影包只使用游戏版本，不借用模组的筛选。
fn compatible(target: &Instance, kind: Kind, loader: &str) -> bool {
    match kind {
        Kind::Mod => !loader.is_empty() && (target.loader.is_empty() || target.loader == loader),
        Kind::Resource | Kind::Shader => loader.is_empty(),
        Kind::Pack => false,
    }
}

pub(super) struct Cart {
    // 保留原始目录和配置快照，单凭路径、版本甚至 UUID 都无法识别同名还原的副本。
    target: Instance,
    // 保留点击顺序。用独立引用区分安装中又取消勾选、重新选入的同一个项目。
    pub items: Vec<Arc<Pick>>,
    anchor: Option<(Source, String)>,
}

impl Cart {
    fn new(target: &Instance) -> Self {
        Self {
            target: target.clone(),
            items: Vec::new(),
            anchor: None,
        }
    }

    /// 只在已核对兼容范围后更新快照。首次安装加载器时可能先收到目录扫描，也可能先收到成功回调。
    fn sync_target(&mut self, target: &Instance) -> bool {
        if &self.target == target {
            return true;
        }
        // 同目录从原版升级到兼容加载器时保留失败项和媒体草稿，其他配置替换一律作废。
        if self.target.loader.is_empty()
            && !target.loader.is_empty()
            && self.target.same_directory(target)
            && self.target.version == target.version
            && self.target.game_dir() == target.game_dir()
        {
            self.target.clone_from(target);
            return true;
        }
        false
    }

    /// 刷新实例库、延迟提交和异步回执都核对最初的草稿，不依赖当前正在浏览的页面。
    pub(super) fn revalidate(&mut self, key: &CartKey, lib: &Library) -> bool {
        key.root == lib.root
            && lib.instance(&key.id).is_some_and(|target| {
                target.uuid == key.uuid
                    && target.version == key.mc
                    && compatible(target, key.kind, &key.loader)
                    && self.sync_target(target)
            })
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
    /// 仅在目录与实际实例一致时开放勾选，切换来源或切回原加载器直接恢复对应草稿。
    pub(super) fn bind_cart(&mut self, id: &str, query: &packs::Query) -> Option<CartKey> {
        let target = self.lib.instance(id)?;
        if target.version != query.mc || !compatible(target, query.kind, &query.loader) {
            return None;
        }
        let key = CartKey::new(&self.lib, target, &query.loader, query.kind);
        // 目录每帧都会绑定一次。命中时只借用键，不重复复制库路径和版本等字段。
        if let Some(cart) = self.carts.get_mut(&key)
            && cart.sync_target(target)
        {
            return Some(key);
        }
        // 即使目录替换保留了旧 UUID，也不能继承旧的勾选、精确发布或 Shift 起点。
        self.carts.insert(key.clone(), Cart::new(target));
        Some(key)
    }

    /// 操作区和分页区分别占据页脚两侧。详情页借用介绍栏底部，避免挤压较窄的版本列表。
    pub(super) fn install_cart_bar(&mut self, key: &CartKey, ui: &mut Ui, bar: Rect) {
        let Some(cart) = self.carts.get(key) else {
            return;
        };
        let blocked = self.install_blocker(&cart.target, key.kind);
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
        } else if key.kind == Kind::Shader {
            tr("按游戏版本安装所选光影包，需自行启用并配置光影加载器")
        } else if key.kind == Kind::Resource {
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
            && let Some(cart) = self.carts.get_mut(&key)
        {
            // 同帧的其它操作可能更新实例库。丢弃失效选择，不向替换后的目录派发任务。
            if !cart.revalidate(&key, &self.lib) {
                self.carts.remove(&key);
                self.warn(if crate::locale::english() {
                    "The instance has changed. Select the items again."
                } else {
                    "实例已变化，请重新选择。"
                });
                return;
            }
            let target = cart.target.clone();
            let picks = cart.items.clone();
            let result = self.install_batch(target, key.loader, picks);
            self.report(result);
        }
    }
}

#[cfg(test)]
#[test]
fn cart_drafts_follow_loader_and_original_pick() -> Result<()> {
    // 用临时原版实例模拟切换加载器，项目与发布来自本地测试缓存。
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("instances/drafts");
    std::fs::create_dir_all(path.join(".minecraft"))?;
    library::stage_mmc(
        &path,
        "drafts",
        &library::component_index("1.21.1", "", "")?,
    )?;
    let mut app = Launcher::new(Context::default(), Library::open(root.clone())?, None);
    let target = app.lib.instances[0].clone();
    let (project, release) = packs::cached_test_project(&root, 1, Kind::Mod)?;
    let mut query = packs::Query {
        kind: Kind::Mod,
        source: Source::Modrinth,
        mc: target.version.clone(),
        loader: "fabric".into(),
        ..Default::default()
    };
    let fabric = app.bind_cart(&target.id, &query).unwrap();
    let cart = app.carts.get_mut(&fabric).unwrap();
    cart.toggle(&project, Some(&release));
    let submitted = cart.items[0].clone();

    // 同编号跨站共存，切到 Forge 是独立草稿，切回 Fabric 后精确发布仍保留。
    query.source = Source::CurseForge;
    let shared = app.bind_cart(&target.id, &query).unwrap();
    let mut other = project.clone();
    other.source = Source::CurseForge;
    app.carts.get_mut(&shared).unwrap().toggle(&other, None);
    query.loader = "forge".into();
    let forge = app.bind_cart(&target.id, &query).unwrap();
    assert!(app.carts[&forge].items.is_empty());
    app.carts.get_mut(&forge).unwrap().toggle(&project, None);
    query.loader = "fabric".into();
    let restored = app.bind_cart(&target.id, &query).unwrap();
    assert!(app.carts[&restored].is_selected(&project, Some(&release)));
    assert!(app.carts[&restored].is_selected(&other, None));

    // 成功回执只移除原勾选，不影响另一站、另一加载器或随后重新选入的同一发布。
    let receipt = || Prompt::Installed(Arc::new(fabric.clone()), submitted.clone(), None);
    app.hooks.send(receipt());
    app.poll_tasks();
    assert!(!app.carts[&fabric].is_selected(&project, None));
    assert!(app.carts[&fabric].is_selected(&other, None));
    assert!(app.carts[&forge].is_selected(&project, None));
    app.carts
        .get_mut(&fabric)
        .unwrap()
        .toggle(&project, Some(&release));
    app.hooks.send(receipt());
    app.poll_tasks();
    assert!(app.carts[&fabric].is_selected(&project, Some(&release)));

    // 真正装入 Fabric 后只保留兼容草稿；原位置换成其他实例时连隐藏的选择也要作废。
    app.lib.instances[0].loader = "fabric".into();
    app.instances_changed();
    assert_eq!(app.carts[&fabric].items.len(), 2);
    assert!(!app.carts.contains_key(&forge));
    app.lib.instances[0].uuid = "replacement".into();
    app.instances_changed();
    assert!(app.carts.is_empty());
    Ok(())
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
        let query = packs::Query {
            kind,
            mc: target.version.clone(),
            loader: loader.into(),
            ..Default::default()
        };
        let key = app.bind_cart(&target.id, &query).unwrap();
        let cart = app.carts.get_mut(&key).unwrap();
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
