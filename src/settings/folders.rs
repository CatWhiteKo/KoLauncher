//! 各路径整行选择，复位只清除本机配置。附加目录移除只取消关联，不移动或删除目录。
use super::widgets;
use crate::{
    design::{self, AMBER, MINT, Tone, btn, centered, glyph},
    job::Task,
    library::{
        Library,
        folders::{self, Folders},
    },
};
use anyhow::Result;
use egui::*;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy)]
enum Field {
    Instances,
    Template,
    Icons,
    Mods,
    Java,
    Skins,
    Extra(usize),
    Add,
}

impl Field {
    /// 字段同时用于读取、选择与重置，避免不同入口用两份配置描述同一路径。
    fn path(self, folders: &mut Folders) -> &mut PathBuf {
        match self {
            Self::Instances => &mut folders.instances,
            Self::Template => &mut folders.template,
            Self::Icons => &mut folders.icons,
            Self::Mods => &mut folders.mods,
            Self::Java => &mut folders.java,
            Self::Skins => &mut folders.skins,
            Self::Extra(i) => &mut folders.extra[i],
            Self::Add => unreachable!("添加前没有已绑定目录"),
        }
    }
}

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

// 系统选择器独立运行，用户取消时绝不写入；同时只保留一个选择请求。
type Picker = Arc<Mutex<Option<Task<Option<(Field, PathBuf)>>>>>;

/// 诊断跟随当前生效的库，不从失败列表反推或删除配置行。大量只读实例也不能挤掉解绑入口。
fn scan_warnings(ui: &mut Ui, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    let row = widgets::slot(ui, 28.);
    glyph(
        ui,
        "notice",
        centered(row.left_center() + vec2(12., 0.), 18.),
        AMBER,
    );
    design::line(
        ui,
        row.with_min_x(row.left() + 28.),
        t(
            "本次扫描已跳过，修复后可在主页按 F5 重试",
            "Skipped during scan. Press F5 on Home to retry after fixing.",
        ),
        14.,
        true,
        AMBER,
        Align::Min,
    );
    ScrollArea::vertical()
        .id_salt("instance-scan-warnings")
        .max_height(112.)
        .show_rows(ui, 22., warnings.len(), |ui, range| {
            for index in range {
                let area = widgets::slot(ui, 22.);
                let message = &warnings[index];
                if widgets::path_line(ui, area, message, 13., AMBER) {
                    ui.interact(area, ui.id().with(("scan-warning", index)), Sense::hover())
                        .on_hover_text(message);
                }
            }
        });
}

pub(super) fn show(ui: &mut Ui, lib: &mut Library) -> Result<()> {
    let id = ui.id().with("public-folders");
    let handle: Picker = ui
        .ctx()
        .data_mut(|data| data.get_temp_mut_or_default::<Picker>(id).clone());
    let mut picker = handle.lock().expect("目录选择任务锁异常");
    let mut values = lib.folders().clone();
    if let Some(result) = Task::take(&mut *picker)
        && let Some((field, path)) = result?
    {
        match field {
            Field::Add => values.extra.push(path),
            Field::Extra(i) if i >= values.extra.len() => return Ok(()),
            _ => *field.path(&mut values) = path,
        }
        lib.set_folders(values.clone())?;
    }
    scan_warnings(ui, lib.instance_scan_warnings());
    let mut active = folders::active(&lib.root);
    let idle = picker.is_none();
    let mut selected = None;
    let mut reset = None;
    let mut changed = false;
    let mut heading = |ui: &mut Ui, text: &str, restart: bool, add: bool| {
        let row = widgets::slot(ui, 38.);
        // 标题在窄窗口里也必须为重新启动提示和新增入口保留空间。
        let reserve = if add { 40. } else { 0. } + if restart { 28. } else { 0. };
        let span = design::line(
            ui,
            row.shrink2(vec2(8., 0.))
                .with_max_x(row.right() - reserve - 8.),
            text,
            17.,
            true,
            MINT,
            Align::Min,
        );
        if restart {
            let icon = centered(row.left_center() + vec2(span + 26., 0.), 18.);
            glyph(ui, "refresh", icon, AMBER);
            ui.interact(icon, ui.id().with(("folder-restart", text)), Sense::hover())
                .on_hover_text(t(
                    "重启启动器后生效，不移动原文件",
                    "Applies after restart. Existing files stay in place.",
                ));
        }
        if add
            && idle
            && btn(
                ui,
                centered(row.right_center() - vec2(18., 0.), 32.),
                "add",
                "",
                t("添加实例目录", "Add instance folder"),
                Tone::Tab,
            )
            .clicked()
        {
            selected = Some((Field::Add, PathBuf::new()));
        }
    };
    // 每行统一使用目录选择器。长路径沿用中间省略，悬停查看完整路径及目录用途。
    let base = crate::io::launcher_dir()?;
    let mut rows = vec![
        (
            Field::Instances,
            "grid",
            t("实例", "Instances"),
            lib.root.join("instances"),
            t("新实例的保存位置", "Location for new instances"),
        ),
        (
            Field::Template,
            "folder",
            t("实例模板", "Instance template"),
            lib.root.join("instance-template"),
            t(
                "将模板内容复制到新游戏实例，不覆盖已有文件",
                "Copy into new game instances without overwriting files",
            ),
        ),
        (
            Field::Icons,
            "photo",
            t("实例图标", "Instance icons"),
            lib.root.join("icons"),
            t(
                "按实例目录名或 iconKey 查找 PNG 图标",
                "Load PNGs by folder name or iconKey",
            ),
        ),
        (
            Field::Mods,
            "mods",
            t("Mod 快速访问", "Local mod imports"),
            lib.root.join("mods"),
            t(
                "导入本地 JAR 时打开此位置",
                "Open here when importing local JARs",
            ),
        ),
        (
            Field::Java,
            "java",
            t("自动下载的 Java", "Managed Java"),
            base.join("java"),
            t(
                "受管 Java 运行环境的安装目录",
                "Install managed runtimes here",
            ),
        ),
        (
            Field::Skins,
            "brush",
            t("皮肤", "Skins"),
            lib.root.clone(),
            t(
                "保存衣柜收藏和头像的 wardrobe.json 所在目录",
                "Stores wardrobe.json with favorites and portraits",
            ),
        ),
    ];
    // 附加目录使用与主目录相同的选择操作，另用移除图标取消关联。
    let count = rows.len();
    for i in 0..values.extra.len() {
        rows.push((
            Field::Extra(i),
            "folder",
            t("实例目录", "Instance folder"),
            PathBuf::new(),
            t(
                "读取此目录内的实例，不复制文件",
                "Read instances here without copying",
            ),
        ));
    }
    // 用局部返回值区分新增和更换已有路径，确保选择器结束后只写一项。
    let extra_changed = values.extra != active.extra;
    for (i, (field, symbol, label, default, tip)) in rows.into_iter().enumerate() {
        if i == count {
            heading(
                ui,
                t("额外实例文件夹", "Additional instance folders"),
                extra_changed,
                true,
            );
        }
        ui.push_id(("folder", i), |ui| {
            let extra = matches!(field, Field::Extra(_));
            let current = field.path(&mut values);
            let custom = !current.as_os_str().is_empty();
            let location = if custom { current.clone() } else { default };
            let row = widgets::slot(ui, 55.);
            let pending = !extra && current != field.path(&mut active);
            let bounds = row.with_max_x(row.right() - if custom { 42. } else { 0. });
            let area = bounds.with_max_x(bounds.right() - if pending { 34. } else { 0. });
            let clicked = widgets::setting_row(
                ui,
                area,
                symbol,
                label,
                &location.display().to_string(),
                None,
                idle,
            );
            if ui.rect_contains_pointer(area) {
                ui.interact(area, ui.id().with("folder-hint"), Sense::hover())
                    .on_hover_text(tip);
            }
            if clicked {
                reset = Some((field, Some(location)));
            }
            if pending {
                let icon = centered(bounds.right_center() - vec2(17., 0.), 17.);
                glyph(ui, "refresh", icon, AMBER);
                ui.interact(icon, ui.id().with("restart"), Sense::hover())
                    .on_hover_text(t(
                        "重启启动器后生效，不移动原文件",
                        "Applies after restart. Existing files stay in place.",
                    ));
            }
            if custom && idle {
                let (key, hint) = if extra {
                    (
                        "close",
                        t("取消关联，保留文件", "Unlink without deleting files"),
                    )
                } else {
                    ("reset", t("恢复默认位置", "Restore default location"))
                };
                if btn(
                    ui,
                    centered(row.right_center() - vec2(18., 0.), 32.),
                    key,
                    "",
                    hint,
                    Tone::Tab,
                )
                .clicked()
                {
                    reset = Some((field, None));
                }
            }
        });
    }
    if values.extra.is_empty() {
        heading(
            ui,
            t("额外实例文件夹", "Additional instance folders"),
            extra_changed,
            true,
        );
    }
    if let Some((field, path)) = reset {
        if let Some(path) = path {
            selected = Some((field, path));
        } else {
            if let Field::Extra(i) = field {
                values.extra.remove(i);
            } else {
                field.path(&mut values).clear();
            }
            changed = true;
        }
    }
    if changed {
        lib.set_folders(values)?;
        ui.ctx().request_repaint();
    }
    if let Some((field, path)) = selected {
        *picker = Some(Task::start(ui.ctx(), "选择目录", move |job| {
            let mut dialog = rfd::FileDialog::new();
            if path.is_dir() {
                dialog = dialog.set_directory(path);
            }
            let picked = dialog.pick_folder();
            job.check()?;
            Ok(picked.map(|path| (field, path)))
        }));
    }
    Ok(())
}
