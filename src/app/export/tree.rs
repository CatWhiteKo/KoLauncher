//! 导出内容树。每个文件只保存一个勾选状态，目录和筛选结果都操作这份状态。
use super::*;
use packs::ExportFile;
use rules::Rules;
use std::ops::Range;

/// 按目录段排序后，一个目录的所有后代都是连续文件。折叠只影响绘制，不改变导出范围。
struct Node {
    depth: usize,
    name: String,
    range: Range<usize>,
    size: u64,
    folder: bool,
    expanded: bool,
}

pub(super) struct Tree {
    files: Vec<ExportFile>,
    nodes: Vec<Node>,
    checked: Vec<bool>,
    // 与排序后的文件下标一一绑定。折叠、搜索和整夹勾选都不能丢失已编辑的分发设置。
    rules: Vec<Rules>,
    // 前缀计数使展开多层目录时每行的半选状态都能直接算出。
    counts: Vec<usize>,
    total_size: u64,
    query: String,
    visible: Vec<usize>,
    // 搜索命中数只在筛选或勾选变化时统计，不在每个动画帧遍历全部结果。
    matched_selected: usize,
    reset_scroll: bool,
}

impl Tree {
    pub(super) fn new(mut files: Vec<ExportFile>, job: &Job) -> Result<Self> {
        job.check()?;
        // 逐段比较可以让相似前缀的目录彼此独立，同时把同级目录排在文件前面。
        fn parts(file: &ExportFile) -> impl Iterator<Item = (bool, &str)> {
            let (base, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            base.split_terminator('/')
                .map(|part| (false, part))
                .chain(std::iter::once((!file.empty_folder(), name)))
        }
        files.sort_unstable_by(|a, b| parts(a).cmp(parts(b)));
        let mut nodes: Vec<Node> = Vec::new();
        let mut parents: Vec<usize> = Vec::new();
        for (index, file) in files.iter().enumerate() {
            // 索引仍在读取任务的后台线程构建。关闭弹窗后不继续展开巨型存档树。
            job.check()?;
            let mut parts = file.path.split('/').peekable();
            let mut depth = 0;
            while let Some(name) = parts.next() {
                let folder = parts.peek().is_some();
                // 复用相同的父路径。进入新分支时先结束旧分支，避免把同名子目录合并。
                if folder
                    && let Some(&id) = parents.get(depth)
                    && nodes[id].name == name
                {
                    nodes[id].range.end = index + 1;
                    nodes[id].size += file.size;
                } else {
                    parents.truncate(depth);
                    if folder {
                        parents.push(nodes.len());
                    }
                    nodes.push(Node {
                        depth,
                        name: name.to_owned(),
                        range: index..index + 1,
                        size: file.size,
                        folder,
                        expanded: false,
                    });
                }
                depth += 1;
            }
        }
        let mut tree = Self {
            // 排序完成后再逐项绑定默认状态。目录计数和半选标记都从相同的叶子状态计算。
            checked: files.iter().map(|file| file.default_selected).collect(),
            rules: vec![Rules::default(); files.len()],
            files,
            nodes,
            counts: Vec::new(),
            total_size: 0,
            query: String::new(),
            visible: Vec::new(),
            matched_selected: 0,
            reset_scroll: true,
        };
        tree.recount();
        tree.rows();
        job.check()?;
        Ok(tree)
    }

    /// 从已确认的快照中移出每个勾选文件，搜索词和折叠状态不参与过滤。
    pub(super) fn selected(self, format: ExportFormat) -> Vec<ExportFile> {
        self.files
            .into_iter()
            .zip(self.checked)
            .zip(self.rules)
            .filter_map(|((mut file, on), rules)| {
                file.rule = rules.selected(format);
                on.then_some(file)
            })
            .collect()
    }

    fn recount(&mut self) {
        self.total_size = 0;
        self.counts.clear();
        self.counts.push(0);
        let mut count = 0;
        for (file, &on) in self.files.iter().zip(&self.checked) {
            if on {
                count += 1;
                self.total_size += file.size;
            }
            self.counts.push(count);
        }
        self.count_matches();
    }

    fn count_matches(&mut self) {
        self.matched_selected = if self.query.trim().is_empty() {
            0
        } else {
            self.visible.iter().filter(|&&id| self.checked[self.nodes[id].range.start]).count()
        };
    }

    fn count(&self, range: &Range<usize>) -> usize {
        self.counts[range.end] - self.counts[range.start]
    }

    /// 不论目录是否展开，整段统一切换。叶子文件只占其中一个位置。
    fn toggle(&mut self, id: usize) {
        let range = self.nodes[id].range.clone();
        let on = self.count(&range) != range.len();
        self.checked[range].fill(on);
        self.recount();
    }

    /// 搜索直接列出匹配文件的相对路径，清除搜索可回到原有展开层级。
    fn rows(&mut self) {
        self.visible.clear();
        let term = self
            .query
            .trim()
            .to_lowercase()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let mut depth = 0;
        for (id, node) in self.nodes.iter().enumerate() {
            if !term.is_empty() {
                if !node.folder
                    && self.files[node.range.start]
                        .path
                        .to_lowercase()
                        .contains(&term)
                {
                    self.visible.push(id);
                }
            } else if node.depth <= depth {
                self.visible.push(id);
                depth = node.depth + usize::from(node.expanded);
            }
        }
        self.count_matches();
    }

    /// 搜索期间只切换匹配的叶子，避免影响看不见的其他目录。半选时点击补齐选择。
    fn toggle_all(&mut self, on: bool) {
        if self.query.trim().is_empty() {
            self.checked.fill(on);
        } else {
            for &id in &self.visible {
                self.checked[self.nodes[id].range.start] = on;
            }
        }
        self.recount();
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect) {
        // 搜索、选择统计与全选共享一行；窄窗优先缩短搜索框，保留勾选数量。
        let width = (area.width() * 0.37).clamp(130., 242.);
        let field = rect(area.right() - width, area.top(), width, area.height());
        if search(
            ui,
            field,
            "export-search",
            &mut self.query,
            language("搜索文件或文件夹", "Search files or folders"),
        )
        .changed()
        {
            // 限制粘贴的超长筛选词，不用整段文本反复匹配大型目录。
            self.query.truncate(self.query.floor_char_boundary(512));
            self.rows();
            self.reset_scroll = true;
        }
        let search = !self.query.trim().is_empty();
        let (count, total) = if search {
            (self.matched_selected, self.visible.len())
        } else {
            (self.counts[self.files.len()], self.files.len())
        };
        let label = if search { language("全选结果", "Results") } else { tr("全选") };
        let toggle = rect(area.left(), area.top(), if area.width() < 400. { 72. } else { 106. }, area.height());
        let r = hit(
            ui,
            toggle,
            "export-all",
            if search {
                language("只切换当前搜索结果", "Toggle only the current results")
            } else {
                language("切换所有项目，包括存档和设置", "Toggle all files, including saves and settings")
            },
        );
        if r.clicked() && total > 0 {
            self.toggle_all(count != total);
        }
        r.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                total > 0,
                count > 0 && count == total,
                label,
            )
        });
        checkbox(
            ui,
            r.id,
            toggle.left_center() + vec2(17., 0.),
            count > 0,
            count > 0 && count < total,
            r.hovered() || r.has_focus(),
        );
        line(
            ui,
            rect(toggle.left() + 36., area.top(), toggle.width() - 36., area.height()),
            if toggle.width() < 90. { language("全选", "All") } else { label },
            15.,
            true,
            if total == 0 { MUTED } else { TEXT },
            Align::Min,
        );
        let selected = self.counts[self.files.len()];
        let summary = if selected == 0 {
            language("仅导出整合包信息", "Metadata only").to_owned()
        } else {
            format!(
                "{} {selected} / {}   ·   {}",
                language("已选", "Selected"),
                self.files.len(),
                size_text(self.total_size)
            )
        };
        let info = rect(
            toggle.right(),
            area.top(),
            field.left() - toggle.right() - 9.,
            area.height(),
        );
        line(
            ui,
            info,
            &summary,
            14.,
            false,
            if selected == 0 { AMBER } else { MINT },
            Align::Min,
        );
        ui.interact(info, ui.id().with("selection-size"), Sense::hover())
            .on_hover_text(format!("{summary} · {}", language("按本地文件大小统计", "Local file sizes")));
    }

    /// 文件夹的箭头与名称负责展开，复选框独立切换整棵子树。文件可直接点击整行。
    fn row(&mut self, ui: &Ui, area: Rect, id: usize, format: ExportFormat) -> bool {
        let node = &self.nodes[id];
        let range = node.range.clone();
        let count = self.count(&range);
        let full = count == range.len();
        let partial = count != 0 && !full;
        let search = !self.query.trim().is_empty();
        let path = &self.files[range.start].path;
        let name = if search { path } else { &node.name };
        let y = area.center().y;
        // 按文件而非目录设置分发规则。窄窗把大小移到提示，右端菜单不与文件勾选命中区重叠。
        let controls = if full && !node.folder { Rules::width(format, area.width()) } else { 0. };
        let show_size = area.width() - controls >= 346.;
        let content_right = area.right() - controls - if controls > 0. { 8. } else { 0. };
        let size_width = if show_size { 89. } else { 0. };
        let count_width = if node.folder { 96. } else { 0. };
        let right = content_right - size_width - count_width;
        let max_depth = ((right - area.left() - 152.) / 17.).clamp(0., 10.) as usize;
        let depth = if search { 0 } else { node.depth.min(max_depth) };
        let x = area.left() + 17. * depth as f32;
        let split = x + 34.;
        let tip = if node.folder {
            language("勾选或取消整个文件夹", "Select or deselect the whole folder").to_owned()
        } else if !show_size {
            format!("{path} · {}", size_text(node.size))
        } else {
            path.clone()
        };
        let pick = hit(
            ui,
            rect(
                x,
                area.top(),
                if node.folder { 34. } else { content_right - x },
                area.height(),
            ),
            ("export-check", id),
            &tip,
        );
        let mut hovered = pick.hovered() || pick.has_focus();
        let mut expand = false;
        if node.folder {
            let folder = path
                .split('/')
                .take(node.depth + 1)
                .collect::<Vec<_>>()
                .join("/");
            let open = hit(
                ui,
                rect(split, area.top(), area.right() - split, area.height()),
                ("export-folder", id),
                &folder,
            );
            expand = open.clicked();
            hovered |= open.hovered() || open.has_focus();
        }
        row_highlight(ui, pick.id, area, hovered, HOVER);
        pick.widget_info(|| {
            WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), full, name)
        });
        checkbox(ui, pick.id, pos2(x + 17., y), count > 0, partial, hovered);
        let mut left = split;
        if node.folder {
            glyph(
                ui,
                if node.expanded { "down" } else { "tree-right" },
                centered(pos2(left + 9., y), 16.),
                MUTED,
            );
            left += 20.;
        }
        // 空目录作为可选叶子保留文件夹图标，不显示无效的展开箭头。
        let empty_folder = !node.folder && self.files[range.start].empty_folder();
        let (symbol, tint) = if node.folder || empty_folder {
            ("folder", AMBER)
        } else if name.ends_with(".jar") {
            ("mods", MINT)
        } else if name.ends_with(".zip") {
            ("package", MINT)
        } else {
            ("log", MUTED)
        };
        glyph(
            ui,
            symbol,
            centered(pos2(left + 10., y), 18.),
            if count > 0 { tint } else { MUTED },
        );
        left += 27.;
        if show_size {
            line(
                ui,
                rect(content_right - size_width, area.top(), size_width - 8., area.height()),
                &if empty_folder {
                    language("空文件夹", "Empty folder").to_owned()
                } else {
                    size_text(node.size)
                },
                13.,
                false,
                MUTED,
                Align::Max,
            );
        }
        if node.folder {
            line(
                ui,
                rect(right, area.top(), count_width - 8., area.height()),
                &format!("{count} / {}", range.len()),
                13.,
                false,
                if partial { MINT } else { MUTED },
                Align::Max,
            );
        } else if controls > 0. {
            // 菜单只绑定叶子，不会批量修改搜索结果中不可见的文件。
            self.rules[range.start].show(
                ui,
                rect(area.right() - controls, area.top(), controls, area.height()),
                id,
                format,
                &self.files[range.start],
            );
        }
        let width = right - left - 6.;
        let label = browser::release_title(ui, name, width);
        line(
            ui,
            rect(left, area.top(), width, area.height()),
            &label,
            15.,
            node.folder,
            if count > 0 { TEXT } else { MUTED },
            Align::Min,
        );
        if pick.clicked() {
            self.toggle(id);
            ui.ctx().request_repaint();
        }
        if expand {
            self.nodes[id].expanded = !self.nodes[id].expanded;
        }
        expand
    }

    pub(super) fn show(&mut self, ui: &mut Ui, height: f32, format: ExportFormat) {
        let (_, panel) = ui.allocate_space(vec2(ui.available_width(), height));
        let head = rect(panel.left(), panel.top(), panel.width(), 34.);
        self.toolbar(ui, head);
        let body = Rect::from_min_max(pos2(panel.left(), head.bottom() + 6.), panel.max);
        ui.painter().rect_filled(body, CORNER_RADIUS, BG);
        if self.visible.is_empty() {
            let caption = if self.files.is_empty() {
                language("此实例没有可分享的游戏文件", "No shareable game files in this instance")
            } else {
                language("没有匹配的文件", "No matching files")
            };
            line(ui, body, caption, 15., false, MUTED, Align::Center);
            return;
        }
        // 仅布局可见行。点击展开后在本帧末尾重建索引，避免滚动期间行号和点击对象错位。
        let mut pane = ui.new_child(
            UiBuilder::new()
                .id_salt("export-list")
                .max_rect(body.shrink2(vec2(0., 4.))),
        );
        pane.shrink_clip_rect(body);
        pane.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut changed = false;
        scroll.show_rows(&mut pane, 32., self.visible.len(), |ui, range| {
            for index in range {
                let (_, area) = ui.allocate_space(vec2(ui.available_width() - 9., 32.));
                changed |= self.row(ui, area, self.visible[index], format);
            }
        });
        if changed {
            self.rows();
            ui.ctx().request_repaint();
        }
    }
}

/// 小型配置文件显示字节数，避免四舍五入成零。
fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        browser::bytes_text(bytes)
    }
}

/// 同名子目录各自独立，搜索切换不触及隐藏项。用最终的 MMC 归档验证选择边界。
#[cfg(test)]
#[test]
fn export_tree_roundtrip() -> Result<()> {
    use std::fs;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("instances/tree");
    let game = path.join(".minecraft");
    for folder in [
        "config/a/shared",
        "config/b/shared",
        "mods",
        "saves/世界/region",
        "saves/世界/空目录",
        "shaderpacks",
        "logs",
        "defaultconfigs",
    ] {
        fs::create_dir_all(game.join(folder))?;
    }
    for file in [
        "config/a/shared/first.toml",
        "config/a/shared/second.toml",
        "config/b/shared/first.toml",
        "mods/demo.jar",
        "saves/世界/level.dat",
        "saves/世界/region/r.0.0.mca",
        "shaderpacks/demo.zip",
        "shaderpacks/demo.zip.txt",
        "optionsof.txt",
        "defaultconfigs/server.toml",
        "logs/latest.log",
        "说明.txt",
    ] {
        fs::write(game.join(file), b"data")?;
    }
    fs::write(game.join("options.txt"), "lastServer:127.0.0.1")?;
    crate::io::write_json(&path.join("version.json"), &json!({"id":"1.21.1"}))?;
    library::stage_instance(&path, "tree", "1.21.1")?;
    let lib = Library::open(root.clone())?;
    let item = lib.instance("tree").context("缺少测试实例")?;
    let job = || Job::new(&Context::default(), "检查勾选文件");
    let mut tree = Tree::new(packs::export_files(&root, item, &job())?, &job())?;
    let node = |tree: &Tree, name: &str| tree.nodes.iter().position(|n| n.name == name).unwrap();
    // 只有模组和光影包默认选中，同目录的光影个人参数保持未选。
    assert_eq!(tree.files.len(), 14);
    assert_eq!(tree.total_size, 8);
    assert_eq!(tree.count(&tree.nodes[node(&tree, "shaderpacks")].range), 1);
    assert_eq!(tree.count(&tree.nodes[node(&tree, "mods")].range), 1);
    tree.toggle_all(true);
    assert!(tree.checked.iter().all(|on| *on));
    tree.toggle_all(false);
    let config = node(&tree, "config");
    tree.nodes[config].expanded = true;
    tree.rows();
    assert!(tree.visible.contains(&node(&tree, "b")));
    tree.toggle(node(&tree, "b"));
    assert_eq!(tree.count(&tree.nodes[config].range), 1);
    tree.query = "SECOND".into();
    tree.rows();
    tree.toggle_all(true);
    assert_eq!(tree.matched_selected, 1);
    assert_eq!(tree.total_size, 8);
    tree.query.clear();
    tree.rows();
    // 手选整个世界、根目录游戏设置和同名文件夹内的不同文件。
    tree.toggle(node(&tree, "世界"));
    tree.toggle(node(&tree, "options.txt"));
    let selected = tree.selected(ExportFormat::Mmc);
    assert_eq!(
        selected.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        [
            "config/a/shared/second.toml",
            "config/b/shared/first.toml",
            "saves/世界/region/r.0.0.mca",
            "saves/世界/空目录",
            "saves/世界/level.dat",
            "options.txt"
        ]
    );
    let destination = root.join("selection.zip");
    packs::export_pack(
        &root,
        item,
        &destination,
        ExportFormat::Mmc,
        "",
        "",
        &selected,
        &job(),
    )?;
    let mut preview = packs::local_pack(&destination, &job())?;
    assert_eq!(preview.required, 5);
    preview.instance_name = "测试还原".to_owned();
    let restored = packs::install(
        &root,
        &preview,
        &[],
        None,
        None,
        &packs::Options::default(),
        &|_| panic!("离线导入不应请求补齐"),
        &job(),
    )?
    .join(".minecraft");
    assert!(restored.join("saves/世界/空目录").is_dir());
    assert_eq!(
        fs::read(restored.join("saves/世界/region/r.0.0.mca"))?,
        b"data"
    );
    assert!(!restored.join("logs/latest.log").exists());
    Ok(())
}
