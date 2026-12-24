//! 首页区块按常规设置草稿编辑，保存时统一刷新启动器。

use egui::{Align, Button, Label, Layout, Ui};

use crate::config::Config;
use crate::keys::tr;

/// 在同一列表中切换区块显示状态并调整顺序。
pub(super) fn editor(ui: &mut Ui, cfg: &mut Config, en: bool) {
    let sections = cfg.home_sections();
    let mut visibility = None;
    let mut movement = None;
    for (index, section) in sections.iter().enumerate() {
        let mut visible = section.visible;
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.push_id(section.id, |ui| {
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        index + 1 < sections.len(),
                        Button::new(tr(en, "下移", "Move down")),
                    )
                    .clicked()
                {
                    movement = Some((index, index + 1));
                }
                if ui
                    .add_enabled(index > 0, Button::new(tr(en, "上移", "Move up")))
                    .clicked()
                {
                    movement = Some((index, index - 1));
                }
                if ui.checkbox(&mut visible, tr(en, "显示", "Show")).changed() {
                    visibility = Some((section.id.to_owned(), visible));
                }
                let space = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(space, Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(section.title).truncate())
                        .on_hover_text(section.id);
                });
            });
        });
    }
    if let Some((id, visible)) = visibility {
        cfg.set_home_section_visible(&id, visible);
    }
    if let Some((from, to)) = movement {
        cfg.move_home_section(from, to);
    }
}

/// 另一编辑来源更新了首页偏好时，引导用户重新加载。
pub(super) fn conflict(en: bool) -> &'static str {
    tr(
        en,
        "首页布局已在其他地方修改。载入保存的布局后再编辑。",
        "The home layout changed elsewhere. Reload the saved layout before editing.",
    )
}
