//! 实例操作、创建时机与下次启动时使用的日志策略。
use super::widgets::{choice, setting_icon, slot, toggle};
use crate::{
    design::{MINT, MUTED, TEXT, face, line, liquid, rect},
    library::{Library, preferences::RenameMode},
};
use anyhow::Result;
use egui::*;

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if crate::locale::english() { en } else { zh }
}

/// 分组标题与首个单选项的文字、下方图标的左缘对齐。用字重和留白分组，不叠加底板。
fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(4.);
    ui.horizontal(|ui| {
        ui.add_space(12.);
        // 窄窗允许英文标题自然换行，下面的选项仍按各自的实际字宽排列。
        let title = RichText::new(text)
            .font(face(17., true))
            .color(liquid::mix(TEXT, MINT, 0.45));
        ui.add(Label::new(title).wrap());
    });
}

pub(super) fn show(ui: &mut Ui, lib: &mut Library) -> Result<()> {
    // 只编辑本帧副本，持久化失败时不会让界面显示未保存的值。
    let mut value = lib.behavior();
    heading(ui, t("重命名实例时", "When renaming an instance"));
    ui.horizontal_wrapped(|ui| {
        for (mode, label) in [
            (RenameMode::Ask, t("每次询问", "Ask each time")),
            (
                RenameMode::Folder,
                t("同时重命名文件夹", "Rename the folder too"),
            ),
            (
                RenameMode::Display,
                t("仅修改显示名称", "Display name only"),
            ),
        ] {
            choice(ui, &mut value.rename, mode, label, None);
        }
    });
    toggle(
        ui,
        "gear",
        t("双击打开实例设置", "Double-click to edit"),
        t(
            "关闭时，双击实例直接启动游戏。",
            "When off, double-click to launch the game.",
        ),
        &mut value.double_click_edit,
    );
    toggle(
        ui,
        "grid",
        t("用菜单栏替代工具栏", "Use a menu bar"),
        t(
            "将实例快捷操作收进分组菜单。",
            "Group instance actions into menus.",
        ),
        &mut value.menu_bar,
    );

    // 整合包和单独创建的实例原本有不同的准备时机，分别保存，升级不会改变用户习惯。
    heading(ui, t("创建实例", "Create instances"));
    toggle(
        ui,
        "download",
        t("创建游戏实例时下载游戏文件", "Download files for new games"),
        t(
            "关闭时只创建实例，首次启动再准备游戏和加载器。",
            "When off, prepare the game and loader on first launch.",
        ),
        &mut value.prepare_games,
    );
    toggle(
        ui,
        "package",
        t(
            "安装整合包时下载游戏文件",
            "Download game files with modpacks",
        ),
        t(
            "提前下载原版游戏文件，整合包内容始终在安装时下载。",
            "Fetch vanilla files early. Pack contents always download during installation.",
        ),
        &mut value.prepare_packs,
    );

    // 输入框右缘对齐下方开关，日志图标和标题复用设置行的列宽，整行不额外响应点击。
    heading(ui, t("控制台", "Console"));
    let row = slot(ui, 40.);
    let field = rect(row.right() - 133., row.center().y - 15., 120., 30.);
    let label = setting_icon(ui, row, field, "log", 20., liquid::mix(MUTED, MINT, 0.35));
    line(
        ui,
        label,
        t("日志行数上限", "Line limit"),
        15.,
        true,
        TEXT,
        Align::Min,
    );
    // 保留拖动微调与键入两种操作，完成一次键盘编辑再应用范围限制。
    ui.put(
        field,
        DragValue::new(&mut value.console_lines)
            .range(1..=1_000_000)
            .speed(10.)
            .update_while_editing(false),
    );
    toggle(
        ui,
        "terminal",
        t("达到上限时停止记录", "Stop at the limit"),
        t(
            "关闭时滚动保留最新日志。下次启动游戏或服务端时生效。",
            "When off, keep the latest lines. Applies on the next game or server start.",
        ),
        &mut value.stop_at_limit,
    );
    if value != lib.behavior() {
        lib.set_behavior(value)?;
        ui.ctx().request_repaint();
    }
    Ok(())
}
