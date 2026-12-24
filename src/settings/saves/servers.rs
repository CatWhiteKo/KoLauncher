//! 服务器使用标准 servers.dat。编辑时保留未展示字段，提交前比较原始文件，防止覆盖游戏刚写入的数据。
mod lan;
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
pub(super) use lan::Target as LanTarget;
use nbt::{Entry, List};

#[derive(Default)]
pub(super) struct Servers {
    pub(super) quick: Option<Quick>,
    // 实例之间不共享发现结果。默认没有套接字，只有用户点开局域网入口才开始接收。
    lan: lan::Panel,
    multiplayer: bool,
    // 每次只对用户点选的一项发起状态请求，未触发的行不会访问网络。
    ping: Option<Task<String>>,
    checking: Option<usize>,
    status: std::collections::HashMap<usize, (String, bool)>,
    query: String,
    state: Option<List>,
    snapshot: Option<Vec<u8>>,
    pictures: Vec<Picture>,
    edit: Option<Edit>,
    error: String,
    was_busy: bool,
}

#[derive(Clone)]
enum Edit {
    // 显式确认移除，避免错点行尾图标立即修改游戏列表。
    Remove(usize),
    Form {
        index: Option<usize>,
        name: String,
        address: String,
        textures: Option<bool>,
        hidden: bool,
    },
}

enum Change {
    Swap(usize, usize),
    Confirm(Edit),
}

pub(super) fn read(item: &Instance) -> Result<Option<Vec<u8>>> {
    let path = item.game_dir().join("servers.dat");
    if exists(&path, false)? {
        return Ok(Some(io::read_limited(&path, io::MAX_CONFIG)?));
    }
    Ok(None)
}

impl Servers {
    fn invalidate(&mut self) {
        if let Some(task) = self.ping.take() {
            task.job.cancel();
        }
        self.checking = None;
        self.status.clear();
    }

    fn refresh(&mut self, item: &Instance) -> Result<()> {
        self.invalidate();
        self.edit = None;
        self.pictures.clear();
        self.state = None;
        let _guard = guard(item)?;
        self.snapshot = read(item)?;
        let state = List::parse(self.snapshot.as_deref())
            .context("无法读取 servers.dat，未改动原文件。")?;
        self.pictures
            .resize_with(state.entries.len(), Picture::default);
        self.state = Some(state);
        self.error.clear();
        Ok(())
    }

    /// 清单和游戏列表各自读取。列表损坏时仍然允许复制、快速加入，清单缺失时仍能管理列表。
    fn reload(&mut self, item: &Instance) {
        // 只在进入、刷新或实例解除占用时读取版本文件，避免每帧访问磁盘。
        self.multiplayer = match item.needs_preparation() {
            Ok(true) => false,
            Ok(false) => match item.metadata() {
                Ok(metadata) => quick::supports(&metadata, quick::MULTIPLAYER),
                Err(err) => {
                    eprintln!("无法读取多人快速进入参数，{err:#}");
                    false
                }
            },
            Err(err) => {
                eprintln!("无法检查实例准备状态，{err:#}");
                false
            }
        };
        if let Err(err) = self.refresh(item) {
            self.error = format!("{err:#}");
            eprintln!("{}", self.error);
        }
    }

    fn commit(&mut self, item: &Instance, change: Change) -> Result<()> {
        let _guard = guard(item)?;
        ensure!(
            read(item)? == self.snapshot,
            "服务器文件已在外部修改，请刷新后再操作。"
        );
        // 只有在列表内手动新增才需要清空筛选以展示新行。从发现视图添加时保留原先的筛选。
        let reveal_new = self.edit.is_some()
            && matches!(&change, Change::Confirm(Edit::Form { index: None, .. }));
        // 在独立副本上执行修改，校验失败时原界面和磁盘内容都保持不变。
        let mut candidate = List::parse(self.snapshot.as_deref())?;
        let rows = &mut candidate.entries;
        match change {
            Change::Swap(a, b) => rows.swap(a, b),
            Change::Confirm(Edit::Remove(i)) => {
                rows.remove(i);
            }
            Change::Confirm(Edit::Form {
                index,
                name,
                address,
                textures,
                hidden,
            }) => {
                let name = name.trim();
                let address = address.trim();
                quick::endpoint(address)?;
                ensure!(
                    !name.is_empty() && !name.contains(char::is_control),
                    "请输入有效的服务器名称。"
                );
                if let Some(i) = index {
                    rows[i].update(name, address, textures, hidden)?;
                } else {
                    let mut row = Entry::default();
                    row.update(name, address, textures, hidden)?;
                    rows.push(row);
                }
            }
        }
        let data = candidate.encode()?;
        ensure!(
            data.len() <= io::MAX_CONFIG as usize,
            "服务器列表过大，未写入。"
        );
        // 文件完整落盘后才更新内存快照，写入失败仍保留本次编辑。
        let path = item.game_dir().join("servers.dat");
        ensure!(
            read(item)? == self.snapshot,
            "服务器文件已更改，请刷新列表。"
        );
        io::write_atomic(&path, &data)?;
        if reveal_new {
            self.query.clear();
        }
        self.snapshot = Some(data);
        self.invalidate();
        self.pictures.clear();
        self.pictures
            .resize_with(candidate.entries.len(), Picture::default);
        self.state = Some(candidate);
        self.edit = None;
        self.error.clear();
        Ok(())
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        item: &Instance,
        busy: bool,
    ) -> Result<()> {
        // 发现视图和已保存列表共用实例与写入保护，返回列表后仍保留原搜索条件和滚动位置。
        let released = self.was_busy && !busy;
        self.was_busy = busy;
        if self.show_lan(ui, area, item, busy, released)? {
            return Ok(());
        }
        let (top, body) = bar(ui, area, &mut self.query, "搜索名称或服务器地址", 3);
        let reload = tool(ui, top, 0, "refresh", "重新读取服务器列表", true);
        if tool(
            ui,
            top,
            2,
            "lan-broadcast",
            if crate::locale::english() {
                "Discover LAN worlds"
            } else {
                "发现局域网世界"
            },
            true,
        ) {
            self.open_lan(ui.ctx(), item);
            ui.ctx().request_repaint();
            return Ok(());
        }
        if reload || released || (self.state.is_none() && self.error.is_empty()) {
            self.reload(item);
        }
        if busy {
            self.edit = None;
        }
        let can_edit = !busy && self.state.is_some();
        if tool(
            ui,
            top,
            1,
            "add",
            if busy {
                "实例正在使用，暂时只能查看"
            } else {
                "添加服务器"
            },
            can_edit,
        ) {
            self.edit = Some(Edit::Form {
                index: None,
                name: String::new(),
                address: String::new(),
                textures: None,
                hidden: false,
            });
        }
        if let Some(result) = Task::take(&mut self.ping)
            && let Some(index) = self.checking.take()
        {
            self.status.insert(
                index,
                match result {
                    Ok(label) => (label, true),
                    Err(error) => (format!("{}  ·  {error}", tr("状态查询失败")), false),
                },
            );
        }
        let Some(list) = &self.state else {
            empty(ui, body, "notice", &self.error);
            return Ok(());
        };
        let rows = &list.entries;
        let needle = self.query.trim().to_lowercase();
        let visible: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.name.to_lowercase().contains(&needle)
                    || row.address.to_lowercase().contains(&needle)
            })
            .collect();
        if visible.is_empty() {
            empty(
                ui,
                body,
                "server",
                if rows.is_empty() {
                    "还没有保存的服务器"
                } else {
                    "没有匹配的服务器"
                },
            );
        }
        let mut change = None;
        let mut pane = widgets::pane(ui, body, "servers");
        // 旧客户端省去快速进入。窄窗口把操作区放在地址下方，给刚添加的局域网端点留足显示宽度。
        let columns = if self.multiplayer { 7 } else { 6 };
        let tools_width = columns as f32 * 40.;
        let stacked = body.width() < tools_width + 276.;
        let height = if stacked { 100. } else { 60. };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(&mut pane, height, visible.len(), |ui, range| {
                for i in range {
                    let (index, entry) = visible[i];
                    let row = widgets::slot(ui, height);
                    let mut pane = widgets::pane(ui, row, ("server", index));
                    let ui = &mut pane;
                    let enabled = can_edit && needle.is_empty();
                    let width = if stacked {
                        row.width()
                    } else {
                        row.width() - tools_width
                    };
                    let target = rect(row.left(), row.top(), width, 60.);
                    let r = hit(
                        ui,
                        target,
                        "open",
                        if can_edit {
                            "编辑服务器"
                        } else {
                            "复制服务器地址"
                        },
                    );
                    row_highlight(ui, r.id, row, r.hovered(), HOVER);
                    self.pictures[index].show(
                        ui,
                        centered(target.left_center() + vec2(27., 0.), 38.),
                        "server",
                        || {
                            let icon = entry.icon.as_deref()?;
                            STANDARD
                                .decode(icon.strip_prefix("data:image/png;base64,").unwrap_or(icon))
                                .ok()
                        },
                    );
                    // 状态单独占用一行，长地址与名称仍可悬停核对。
                    let status = self.status.get(&index);
                    let name = if entry.hidden {
                        format!("{}  ·  已隐藏", entry.name)
                    } else {
                        entry.name.clone()
                    };
                    line(
                        ui,
                        rect(row.left() + 59., row.top() + 5., target.width() - 63., 26.),
                        &name,
                        15.,
                        true,
                        if entry.hidden { AMBER } else { TEXT },
                        Align::Min,
                    );
                    line(
                        ui,
                        rect(row.left() + 59., row.top() + 31., target.width() - 63., 22.),
                        status.map_or(entry.address.as_str(), |s| s.0.as_str()),
                        13.,
                        false,
                        status.map_or(MUTED, |s| if s.1 { MINT } else { ERROR }),
                        Align::Min,
                    );
                    r.clone().on_hover_text(format!(
                        "{}\n{}\n{}",
                        name,
                        entry.address,
                        status.map_or("", |s| s.0.as_str())
                    ));
                    // 图标、查询中的旋转指示器共用一条基线，窄窗口内整组居中。
                    let row = if stacked {
                        let width = tools_width - 6.;
                        rect(row.center().x - width / 2., row.bottom() - 38., width, 34.)
                    } else {
                        row
                    };
                    if self.checking == Some(index) {
                        ui.put(
                            centered(
                                row.right_center() - vec2(17. + (columns - 1) as f32 * 40., 0.),
                                20.,
                            ),
                            Spinner::new(),
                        );
                    } else if tool(
                        ui,
                        row,
                        columns - 1,
                        "signal",
                        tr("查询服务器状态"),
                        self.ping.is_none(),
                    ) {
                        let (item, address) = (item.clone(), entry.address.clone());
                        self.checking = Some(index);
                        self.status.remove(&index);
                        self.ping = Some(Task::start(
                            ui.ctx(),
                            tr("查询服务器状态"),
                            move |job| quick::status(&item, index, &address, job),
                        ));
                    }
                    if self.multiplayer && tool(ui, row, 5, "play", tr("快速加入服务器"), can_edit)
                    {
                        self.quick = Some(Quick::Server(index, entry.address.clone()));
                    }
                    if tool(ui, row, 4, "copy", "复制服务器地址", true)
                        || (!can_edit && r.clicked())
                    {
                        ui.ctx().copy_text(entry.address.clone());
                    }
                    if tool(ui, row, 3, "up", "上移", enabled && index > 0) {
                        change = Some(Change::Swap(index, index - 1));
                    }
                    if tool(
                        ui,
                        row,
                        2,
                        "down",
                        "下移",
                        enabled && index + 1 < rows.len(),
                    ) {
                        change = Some(Change::Swap(index, index + 1));
                    }
                    if tool(ui, row, 1, "edit", "编辑服务器", can_edit) || (can_edit && r.clicked())
                    {
                        self.edit = Some(Edit::Form {
                            index: Some(index),
                            name: entry.name.clone(),
                            address: entry.address.clone(),
                            textures: entry.textures,
                            hidden: entry.hidden,
                        });
                    }
                    if tool(ui, row, 0, "trash", "移除服务器", can_edit) {
                        self.edit = Some(Edit::Remove(index));
                    }
                }
            });

        if let Some(edit) = self.edit.as_mut() {
            let modal = Modal::new(ui.id().with("server-edit")).show(ui.ctx(), |ui| {
                ui.set_width(374.);
                ui.spacing_mut().item_spacing.y = 10.;
                let deleting = matches!(edit, Edit::Remove(_));
                match edit {
                    Edit::Remove(index) => {
                        ui.heading("移除服务器？");
                        ui.label(&rows[*index].name);
                        ui.colored_label(MUTED, &rows[*index].address);
                    }
                    Edit::Form {
                        index,
                        name,
                        address,
                        textures,
                        hidden,
                    } => {
                        ui.heading(if index.is_some() {
                            "编辑服务器"
                        } else {
                            "添加服务器"
                        });
                        for (title, text, hint) in [
                            ("名称", name, "服务器名称"),
                            ("地址", &mut *address, "域名或 IP，可附加端口"),
                        ] {
                            ui.label(title);
                            ui.add(
                                TextEdit::singleline(text)
                                    .hint_text(hint)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(512),
                            );
                        }
                        // 改变地址时重置资源包选择，防止默认允许来自另一主机的资源包。
                        let moved = index.is_some_and(|i| rows[i].address != address.trim());
                        if moved {
                            *textures = None;
                        }
                        ui.horizontal(|ui| {
                            ui.label("资源包");
                            ui.add_enabled_ui(!moved, |ui| {
                                for (label, v) in
                                    [("询问", None), ("允许", Some(true)), ("拒绝", Some(false))]
                                {
                                    ui.selectable_value(textures, v, label);
                                }
                            });
                        });
                        ui.add(crate::design::pixel_check(hidden, "在游戏的多人列表中隐藏"));
                    }
                }
                if !self.error.is_empty() {
                    ui.colored_label(ERROR, &self.error);
                }
                ui.horizontal(|ui| {
                    if crate::design::button(
                        ui,
                        if deleting { "trash" } else { "check" },
                        if deleting { "确认移除" } else { "确定" },
                        true,
                    )
                    .clicked()
                    {
                        change = Some(Change::Confirm(edit.clone()));
                    }
                    if crate::design::button(ui, "", "取消", false).clicked() {
                        ui.close();
                    }
                });
            });
            if modal.should_close() {
                self.edit = None;
                self.error.clear();
            }
        }
        if let Some(change) = change {
            if let Err(err) = self.commit(item, change) {
                if self.edit.is_none() {
                    return Err(err);
                }
                self.error = format!("{err:#}");
            }
            ui.ctx().request_repaint();
        }
        Ok(())
    }
}
