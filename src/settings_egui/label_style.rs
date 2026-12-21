//! 屏幕标签插件的外观编辑器，沿用已有的 `[style]` 配置。

use egui::{ComboBox, DragValue, TextEdit, Ui};

use crate::{config::Config, keys::tr};

use super::super::preview::Preview;

pub(super) struct Editor {
    original: Values,
    draft: Config,
    preview: Preview,
}

#[derive(PartialEq, Eq)]
struct Values {
    mask: [u8; 4],
    pill: [u8; 4],
    ink: [u8; 4],
    tile: [u8; 3],
    font: String,
    size: i32,
    radius: i32,
    pad: i32,
}

impl Values {
    /// 只记录插件拥有的字段，用它判断编辑状态并合并配置。
    fn read(cfg: &Config) -> Self {
        Self {
            mask: cfg.mask,
            pill: cfg.pill,
            ink: cfg.ink,
            tile: cfg.tile,
            font: cfg.font.clone(),
            size: cfg.font_px,
            radius: cfg.radius,
            pad: cfg.pad,
        }
    }
}

impl Editor {
    pub(super) fn new(cfg: &Config) -> Self {
        Self {
            original: Values::read(cfg),
            draft: cfg.clone(),
            preview: Preview::default(),
        }
    }

    /// 离开插件详情后释放预览纹理，同时保留当前编辑。
    pub(super) fn hide(&mut self) {
        self.preview = Preview::default();
    }

    /// 提交改动前以磁盘当前配置为基线，避免覆盖其他页面的设置及未编辑的标签样式。
    pub(super) fn apply_to(&self, cfg: &mut Config) {
        let original = &self.original;
        let draft = &self.draft;
        if draft.mask != original.mask {
            cfg.mask = draft.mask;
        }
        if draft.pill != original.pill {
            cfg.pill = draft.pill;
        }
        if draft.ink != original.ink {
            cfg.ink = draft.ink;
        }
        if draft.tile != original.tile {
            cfg.tile = draft.tile;
        }
        if draft.font_px != original.size {
            cfg.font_px = draft.font_px;
        }
        if draft.radius != original.radius {
            cfg.radius = draft.radius;
        }
        if draft.pad != original.pad {
            cfg.pad = draft.pad;
        }
        let font = draft.font.trim();
        if font != original.font && !font.is_empty() {
            cfg.font = font.to_owned();
        }
    }

    /// 显示标签样式和实际渲染预览，返回用户是否请求独立保存。
    pub(super) fn ui(&mut self, ui: &mut Ui, en: bool, enabled: bool) -> bool {
        ui.add_space(6.0);
        ui.separator();
        ui.strong(tr(en, "标签外观", "Label appearance"));
        ui.add_space(4.0);
        if self.draft.is_en() != en {
            self.draft.lang = tr(en, "zh", "en").into();
        }
        appearance_ui(ui, &mut self.draft, en);
        self.preview.ui(ui, &self.draft);
        ui.add_space(4.0);
        let dirty = self.original != Values::read(&self.draft);
        ui.add_enabled(
            enabled && dirty,
            egui::Button::new(tr(en, "保存标签外观", "Save label appearance")),
        )
        .clicked()
    }
}

/// 标签控件采用可缩放列宽，使插件详情在窄窗口仍能显示完整。
fn appearance_ui(ui: &mut Ui, cfg: &mut Config, en: bool) {
    egui::Grid::new("screen-label-style")
        .num_columns(2)
        .min_col_width(22.0)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            for (label, color) in [
                (tr(en, "遮罩颜色", "Mask color"), &mut cfg.mask),
                (tr(en, "标签底色", "Label background"), &mut cfg.pill),
            ] {
                ui.label(label);
                ui.color_edit_button_srgba_unmultiplied(color);
                ui.end_row();
            }
            ui.label(tr(en, "文字颜色", "Text color"));
            let mut ink = [cfg.ink[0], cfg.ink[1], cfg.ink[2]];
            if ui.color_edit_button_srgb(&mut ink).changed() {
                cfg.ink[..3].copy_from_slice(&ink);
            }
            ui.end_row();
            ui.label(tr(en, "文字格底色", "Text cell color"));
            ui.color_edit_button_srgb(&mut cfg.tile);
            ui.end_row();
            for (label, value, range) in [
                (tr(en, "字号", "Font size"), &mut cfg.font_px, 6..=48),
                (tr(en, "圆角", "Corner radius"), &mut cfg.radius, 0..=20),
                (tr(en, "内边距", "Padding"), &mut cfg.pad, 0..=24),
            ] {
                ui.label(label);
                ui.add(DragValue::new(value).range(range));
                ui.end_row();
            }
        });
    ui.add_space(3.0);
    ui.label(tr(en, "字体", "Font"));
    ui.horizontal_wrapped(|ui| {
        ui.add(TextEdit::singleline(&mut cfg.font).desired_width(146.0));
        ComboBox::from_id_salt("label-font-suggestions")
            .selected_text(tr(en, "常用字体", "Popular fonts"))
            .show_ui(ui, |ui| {
                for font in [
                    "Microsoft YaHei UI",
                    "Segoe UI",
                    "Microsoft YaHei",
                    "Consolas",
                    "Cascadia Mono",
                    "SimHei",
                    "Noto Sans SC",
                    "Arial",
                ] {
                    if ui.selectable_label(cfg.font == font, font).clicked() {
                        cfg.font = font.into();
                    }
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_save_only_merges_fields_edited_in_plugin() {
        let cfg = Config::default();
        let mut edit = Editor::new(&cfg);
        edit.draft.pad = 12;
        edit.draft.font = "  Segoe UI  ".into();

        let mut latest = cfg;
        latest.mask = [24, 25, 26, 112];
        latest.theme = crate::config::Theme::Dark;
        latest.speed = 150;
        edit.apply_to(&mut latest);

        assert_eq!(latest.pad, 12);
        assert_eq!(latest.font, "Segoe UI");
        assert_eq!(latest.mask, [24, 25, 26, 112]);
        assert_eq!(latest.theme, crate::config::Theme::Dark);
        assert_eq!(latest.speed, 150);
    }
}
