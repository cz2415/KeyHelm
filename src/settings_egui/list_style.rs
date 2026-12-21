use egui::{
    text::LayoutJob, Button, FontId, Frame, Margin, Response, TextFormat, Ui, Vec2, WidgetText,
};

/// 列表和编辑区共用主题的容器颜色，窄窗口也会保持同样的内边距。
pub(crate) fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let frame = Frame::new()
        .inner_margin(Margin::same(12))
        .corner_radius(9)
        .fill(ui.visuals().window_fill())
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke);
    frame
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// 主名称和辅助说明属于同一个可聚焦按钮，整行可以点击。
pub(crate) fn row(ui: &mut Ui, active: bool, title: &str, detail: &str) -> Response {
    let mut text = LayoutJob::default();
    text.append(
        title,
        0.0,
        TextFormat::simple(FontId::proportional(13.0), ui.visuals().text_color()),
    );
    text.append("\n", 0.0, TextFormat::default());
    text.append(
        detail,
        0.0,
        TextFormat::simple(FontId::proportional(11.0), ui.visuals().weak_text_color()),
    );
    // 先限制两行排版，按钮仍能使用完整原文作为无障碍名称。
    let width = ui.available_width();
    text.wrap.max_width = (width - 22.0).max(1.0);
    text.wrap.max_rows = 2;
    text.wrap.break_anywhere = true;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(text));
    ui.add(
        Button::selectable(active, ())
            .left_text(WidgetText::from(galley))
            .min_size(Vec2::new(width, 39.0)),
    )
}

/// 搜索无结果时留在列表区内说明，编辑区仍保留手头的草稿。
pub(crate) fn empty(ui: &mut Ui, message: &str) {
    ui.add_space(12.0);
    ui.weak(message);
    ui.add_space(12.0);
}
