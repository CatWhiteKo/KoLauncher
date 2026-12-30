//! 模组安装与更新共用的全局偏好。输入只绑定库中的配置，保存失败由外层显示。
use super::widgets::{SETTING_INSET, setting_label, toggle};
use crate::{
    design::{TEXT, face},
    library::Library,
    locale::english,
    packs::preferences::Channel,
};
use anyhow::Result;
use egui::{RichText, Ui};

/// 选择当前界面语言；设置值只保存枚举，切换语言后无需重新选择。
fn t(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

pub(super) fn show(ui: &mut Ui, lib: &mut Library) -> Result<()> {
    // 编辑本帧副本，仅在内容改变时写盘，后台下载继续使用提交时的快照。
    let mut prefs = lib.mod_preferences().clone();
    toggle(
        ui,
        "track-metadata",
        t("跟踪模组元数据", "Track mod metadata"),
        t(
            "为新安装的模组记录来源和版本，已有记录会保留。",
            "Record sources and versions for new mods. Keep existing records.",
        ),
        &mut prefs.track_metadata,
    );
    toggle(
        ui,
        "install-dependencies",
        t("自动安装必需依赖", "Install required dependencies"),
        t(
            "安装或更新单个模组及批量选择时补齐前置模组。",
            "Include required dependencies when installing or updating mods.",
        ),
        &mut prefs.dependencies,
    );
    toggle(
        ui,
        "detect-conflicts",
        t("检测并显示模组冲突", "Detect mod conflicts"),
        t(
            "在模组列表中标记模组声明的冲突。",
            "Show declared conflicts in the mod list.",
        ),
        &mut prefs.conflicts,
    );
    toggle(
        ui,
        "suggest-upgrade",
        t(
            "提示更新已有整合包实例",
            "Offer to update existing modpacks",
        ),
        t(
            "安装同一项目的其他版本时列出可以更新的实例。",
            "List matching instances when installing another release.",
        ),
        &mut prefs.suggest_upgrade,
    );

    // 指定渠道时同时约束手选和批量更新。默认仅在批量更新时跟随已装版本。
    ui.add_space(6.);
    ui.horizontal_wrapped(|ui| {
        // 渠道标题与上下开关共用文字起点，选项仍按正文可用宽度换行。
        ui.add_space(SETTING_INSET);
        ui.label(
            RichText::new(t("模组更新渠道", "Mod update channel"))
                .font(face(15., true))
                .color(TEXT),
        );
        let channels = [
            (
                Channel::Installed,
                t(
                    "批量更新跟随已装版本",
                    "Bulk updates follow installed release",
                ),
            ),
            (Channel::Release, t("仅正式版", "Release only")),
            (Channel::Beta, t("正式版和 Beta", "Release and Beta")),
            (
                Channel::Alpha,
                t("全部（正式版、Beta、Alpha）", "Release, Beta and Alpha"),
            ),
        ];
        let selected = channels
            .iter()
            .find(|(channel, _)| *channel == prefs.channel)
            .expect("更新渠道选项完整")
            .1;
        crate::design::combo("mod-update-channel")
            .selected_text(selected)
            .width(238.)
            .show_ui(ui, |ui| {
                for (value, label) in channels {
                    ui.selectable_value(&mut prefs.channel, value, label);
                }
            });
    });
    ui.add_space(16.);
    setting_label(
        ui,
        RichText::new(t("受限文件补齐", "Restricted files"))
            .font(face(17., true))
            .color(TEXT),
    );
    toggle(
        ui,
        "scan-subfolders",
        t("搜索下载目录的子文件夹", "Search download subfolders"),
        t(
            "同时检查临时添加的目录，跳过符号链接和目录联接。",
            "Include manually added folders. Skip links and junctions.",
        ),
        &mut prefs.scan_subfolders,
    );
    toggle(
        ui,
        "move-matched",
        t("移动匹配的模组", "Move matching mods"),
        t(
            "匹配的 JAR 移入缓存，跨盘时先核验副本再回收原件。",
            "Move verified downloads into the cache and remove them from their original location.",
        ),
        &mut prefs.move_matched,
    );
    if prefs != *lib.mod_preferences() {
        lib.set_mod_preferences(prefs)?;
        ui.ctx().request_repaint();
    }
    Ok(())
}
