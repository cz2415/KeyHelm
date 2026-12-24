//! 设置、启动器和插件面板共用颜色与基础控件样式。

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Frame, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Visuals,
};

use crate::config::Theme;
use crate::keys::tr;

const TEAL: Color32 = Color32::from_rgb(0, 115, 107);

/// 用应用配色保留 egui 的焦点、按下与禁用状态。
pub(crate) fn visuals(theme: Theme) -> Visuals {
    let dark = theme.is_dark();
    let mut style = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    let (canvas, surface, rail, field, edge, text, muted, tint, emphasis) = if dark {
        (
            Color32::from_rgb(20, 25, 33),
            Color32::from_rgb(30, 38, 49),
            Color32::from_rgb(24, 31, 40),
            Color32::from_rgb(23, 30, 39),
            Color32::from_rgb(53, 65, 79),
            Color32::from_rgb(232, 239, 247),
            Color32::from_rgb(165, 178, 192),
            Color32::from_rgb(33, 68, 68),
            Color32::from_rgb(110, 220, 202),
        )
    } else {
        (
            Color32::from_rgb(245, 247, 250),
            Color32::WHITE,
            Color32::from_rgb(237, 242, 247),
            Color32::from_rgb(248, 250, 252),
            Color32::from_rgb(211, 221, 231),
            Color32::from_rgb(28, 40, 54),
            Color32::from_rgb(86, 101, 117),
            Color32::from_rgb(218, 241, 237),
            Color32::from_rgb(0, 105, 98),
        )
    };
    style.panel_fill = canvas;
    style.window_fill = surface;
    style.extreme_bg_color = field;
    style.text_edit_bg_color = Some(field);
    style.faint_bg_color = rail;
    style.window_stroke = Stroke::new(1.0, edge);
    style.window_corner_radius = CornerRadius::same(11);
    style.menu_corner_radius = CornerRadius::same(8);
    style.hyperlink_color = emphasis;
    style.weak_text_color = Some(muted);
    style.selection.bg_fill = tint;
    style.selection.stroke = Stroke::new(1.0, emphasis);
    let widgets = &mut style.widgets;
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.fg_stroke.color = text;
        widget.corner_radius = CornerRadius::same(6);
    }
    widgets.noninteractive.bg_fill = canvas;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, edge);
    widgets.inactive.bg_fill = surface;
    widgets.inactive.weak_bg_fill = surface;
    widgets.inactive.bg_stroke = Stroke::new(1.0, edge);
    widgets.hovered.bg_fill = rail;
    widgets.hovered.weak_bg_fill = rail;
    widgets.hovered.bg_stroke = Stroke::new(1.0, emphasis);
    widgets.active.bg_fill = tint;
    widgets.active.weak_bg_fill = tint;
    widgets.active.bg_stroke = Stroke::new(1.0, emphasis);
    widgets.open.bg_fill = rail;
    widgets.open.weak_bg_fill = rail;
    widgets.open.bg_stroke = Stroke::new(1.0, emphasis);
    style
}

/// 紧凑卡片把相关设置分组，并允许子内容按窗口宽度展开。
pub(super) fn card(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(ui.visuals().window_stroke)
        .corner_radius(10)
        .inner_margin(16)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(16.0).strong());
            ui.add_space(7.0);
            content(ui);
        });
}

/// 应用首选设置的主要动作。
pub(super) fn primary(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(TEAL)
        .min_size(vec2(108.0, 31.0))
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    General,
    Appearance,
    Shortcuts,
    Plugins,
    Commands,
    PinnedApps,
    Home,
}

/// 绘制带可聚焦键盘目标的小型导航项。
pub(super) fn nav_item(ui: &mut Ui, label: &str, icon: Icon, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 35.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let active = ui.visuals().selection;
    let border = if response.has_focus() {
        active.stroke
    } else {
        Stroke::NONE
    };
    let fill = if selected {
        active.bg_fill
    } else if response.hovered() {
        ui.visuals().window_fill
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect(rect, 7, fill, border, StrokeKind::Inside);
    let ink = if selected {
        active.stroke.color
    } else {
        ui.visuals().text_color()
    };
    let center = pos2(rect.left() + 16.0, rect.center().y);
    paint_icon(painter, center, icon, Stroke::new(1.35, ink));
    painter.text(
        pos2(rect.left() + 33.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        ink,
    );
    response
}

/// 小图标使用与文字同色的线条，浅色与深色下保持对比。
fn paint_icon(painter: &egui::Painter, center: egui::Pos2, icon: Icon, stroke: Stroke) {
    let point = |x, y| center + vec2(x, y);
    let line = |x, y, to_x, to_y| {
        painter.line_segment([point(x, y), point(to_x, to_y)], stroke);
    };
    let outline = |x, y, w, h, radius| {
        painter.rect_stroke(
            Rect::from_min_size(point(x, y), vec2(w, h)),
            radius,
            stroke,
            StrokeKind::Inside,
        );
    };
    match icon {
        Icon::General => {
            for (y, x) in [(-4.0, -2.0), (0.0, 2.0), (4.0, -1.0)] {
                line(-6.0, y, 6.0, y);
                painter.circle_filled(point(x, y), 1.55, stroke.color);
            }
        }
        Icon::Appearance => {
            outline(-6.0, -5.0, 12.0, 9.0, 2);
            line(-2.5, 6.0, 2.5, 6.0);
        }
        Icon::Shortcuts => {
            outline(-6.5, -4.5, 13.0, 9.0, 2);
            line(-3.5, -1.0, 3.5, -1.0);
            line(-2.0, 1.8, 2.0, 1.8);
        }
        Icon::Plugins => {
            for (x, y) in [(-6.0, -6.0), (1.0, -6.0), (-6.0, 1.0), (1.0, 1.0)] {
                outline(x, y, 5.0, 5.0, 1);
            }
        }
        Icon::Commands => {
            outline(-6.5, -5.0, 13.0, 10.0, 2);
            line(-3.5, -2.0, -1.2, 0.0);
            line(-1.2, 0.0, -3.5, 2.0);
            line(1.0, 2.0, 3.5, 2.0);
        }
        Icon::PinnedApps => {
            painter.line(
                vec![
                    point(-2.5, -5.5),
                    point(3.5, -5.5),
                    point(2.4, -0.5),
                    point(4.5, 2.0),
                    point(-4.5, 2.0),
                    point(-2.4, -0.5),
                    point(-2.5, -5.5),
                ],
                stroke,
            );
            line(0.0, 2.0, 0.0, 6.0);
        }
        Icon::Home => {
            painter.line(
                vec![point(-6.0, -0.5), point(0.0, -6.0), point(6.0, -0.5)],
                stroke,
            );
            painter.line(
                vec![
                    point(-4.5, -1.8), point(-4.5, 5.5), point(4.5, 5.5), point(4.5, -1.8),
                ],
                stroke,
            );
        }
    }
}

/// 每种主题用实际宿主配色画出一张可点击预览。
pub(super) fn theme_picker(ui: &mut Ui, theme: &mut Theme, en: bool) {
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let width = ((ui.available_width() - gap) / 2.0).clamp(112.0, 224.0);
        for (candidate, label) in [
            (Theme::Light, tr(en, "浅色", "Light")),
            (Theme::Dark, tr(en, "深色", "Dark")),
        ] {
            if theme_option(ui, width, candidate, *theme == candidate, label).clicked() {
                *theme = candidate;
                ui.ctx().request_repaint();
            }
        }
    });
}

fn theme_option(
    ui: &mut Ui,
    width: f32,
    candidate: Theme,
    selected: bool,
    label: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 135.0), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    let theme = visuals(candidate);
    let accent = ui.visuals().selection.stroke.color;
    let painter = ui.painter();
    let border = if selected || response.has_focus() {
        Stroke::new(1.5, accent)
    } else if response.hovered() {
        Stroke::new(1.0, accent)
    } else {
        ui.visuals().window_stroke
    };
    painter.rect(
        rect,
        10,
        ui.visuals().panel_fill,
        border,
        StrokeKind::Inside,
    );
    let sample = Rect::from_min_max(
        rect.min + vec2(10.0, 10.0),
        pos2(rect.right() - 10.0, rect.bottom() - 34.0),
    );
    painter.rect(
        sample,
        6,
        theme.panel_fill,
        theme.window_stroke,
        StrokeKind::Inside,
    );
    let header = Rect::from_min_size(
        sample.min + vec2(1.0, 1.0),
        vec2(sample.width() - 2.0, 15.0),
    );
    painter.rect_filled(
        header,
        CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        },
        theme.window_fill,
    );
    for i in 0..3 {
        painter.circle_filled(
            pos2(header.right() - 9.0 - i as f32 * 8.0, header.center().y),
            1.5,
            theme.weak_text_color(),
        );
    }
    painter.rect_filled(
        Rect::from_min_size(
            sample.min + vec2(2.0, 17.0),
            vec2(sample.width() * 0.24, sample.height() - 19.0),
        ),
        0,
        theme.faint_bg_color,
    );
    let content = sample.min + vec2(sample.width() * 0.24 + 10.0, 26.0);
    painter.rect_filled(
        Rect::from_min_size(content, vec2(sample.width() * 0.42, 5.0)),
        2,
        theme.text_color(),
    );
    for (offset, width) in [(13.0, 0.57), (24.0, 0.47)] {
        painter.rect_filled(
            Rect::from_min_size(
                content + vec2(0.0, offset),
                vec2(sample.width() * width, 5.0),
            ),
            2,
            theme.window_stroke.color,
        );
    }
    painter.rect_filled(
        Rect::from_min_size(content + vec2(0.0, 37.0), vec2(sample.width() * 0.30, 9.0)),
        3,
        theme.selection.bg_fill,
    );
    let radio = pos2(rect.right() - 20.0, rect.bottom() - 17.0);
    painter.circle_stroke(
        radio,
        5.5,
        Stroke::new(
            1.3,
            if selected {
                accent
            } else {
                ui.visuals().weak_text_color()
            },
        ),
    );
    if selected {
        painter.circle_filled(radio, 2.8, accent);
    }
    painter.text(
        pos2(rect.left() + 13.0, radio.y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        ui.visuals().text_color(),
    );
    response
}
