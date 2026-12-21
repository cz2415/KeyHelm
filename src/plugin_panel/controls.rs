//! 复制插件控件并按宿主的 egui 样式渲染。

use std::{ffi::c_void, slice};

use keyhelm_plugin_api::{command::Utf8, panel as abi};

use crate::keys::tr;

const MAX_CONTROLS: usize = 512;
const MAX_CHOICES: usize = 64;
const MAX_VIEW_BYTES: usize = 512 * 1024;
const MAX_LABEL_BYTES: usize = 16 * 1024;
const MAX_FIELD_CHARS: usize = 4096;

pub(super) struct Control {
    key: String,
    label: String,
    content: Content,
}

enum Content {
    Heading,
    Text,
    Row {
        detail: String,
        search: String,
    },
    Button,
    TextField(String),
    Toggle(bool),
    Choice {
        selected: usize,
        options: Vec<Choice>,
    },
    Integer {
        draft: String,
        min: i64,
        max: i64,
    },
}

struct Choice {
    value: String,
    label: String,
}

struct Collector {
    controls: Vec<Control>,
    remaining: usize,
    failed: bool,
}

/// 插件的控件数据仅在同步回调内有效，宿主必须在这里全部复制。
pub(super) fn collect(
    session: *mut c_void,
    view: unsafe extern "C" fn(*mut c_void, abi::Emit, *mut c_void) -> u8,
) -> Option<Vec<Control>> {
    let mut collector = Collector {
        controls: Vec::new(),
        remaining: MAX_VIEW_BYTES,
        failed: false,
    };
    let context = (&mut collector as *mut Collector).cast();
    let status = unsafe { view(session, emit, context) };
    (status == 1 && !collector.failed).then_some(collector.controls)
}

/// 校验所有输入上限，同一视图只接收唯一的控件键。
unsafe extern "C" fn emit(context: *mut c_void, raw: *const abi::Element) -> u8 {
    let Some(collector) = context.cast::<Collector>().as_mut() else {
        return 0;
    };
    if collector.failed {
        return 0;
    }
    if raw.is_null() || !raw.is_aligned() || collector.controls.len() >= MAX_CONTROLS {
        collector.failed = true;
        return 0;
    }
    let raw = &*raw;
    if !(abi::HEADING..=abi::INTEGER).contains(&raw.kind) {
        return 1;
    }
    let Some(control) = Control::copy(raw, &mut collector.remaining) else {
        collector.failed = true;
        return 0;
    };
    if !control.key.is_empty()
        && collector
            .controls
            .iter()
            .any(|item| item.key == control.key)
    {
        collector.failed = true;
        return 0;
    }
    collector.controls.push(control);
    1
}

impl Control {
    /// 对 C ABI 数据完成限长、键名、选项和数值校验后复制到宿主。
    unsafe fn copy(raw: &abi::Element, remaining: &mut usize) -> Option<Self> {
        let label = read(&raw.label, MAX_LABEL_BYTES, remaining)?.to_owned();
        let key = if matches!(raw.kind, abi::HEADING | abi::TEXT) {
            String::new()
        } else {
            let id = read(&raw.key, 128, remaining)?;
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.'))
            {
                return None;
            }
            id.to_owned()
        };
        let content = match raw.kind {
            abi::HEADING => Content::Heading,
            abi::TEXT => Content::Text,
            abi::ROW => {
                let detail = read(&raw.detail, MAX_LABEL_BYTES, remaining)?.to_owned();
                let search = format!("{label} {detail}").to_lowercase();
                Content::Row { detail, search }
            }
            abi::BUTTON => Content::Button,
            abi::TEXT_FIELD => {
                let value = read(&raw.value, MAX_FIELD_CHARS * 4, remaining)?;
                if value.chars().count() > MAX_FIELD_CHARS || value.contains(['\r', '\n']) {
                    return None;
                }
                Content::TextField(value.to_owned())
            }
            abi::TOGGLE if raw.number == 0 || raw.number == 1 => Content::Toggle(raw.number == 1),
            abi::CHOICE => copy_choices(raw, remaining)?,
            abi::INTEGER if (raw.min..=raw.max).contains(&raw.number) => Content::Integer {
                draft: raw.number.to_string(),
                min: raw.min,
                max: raw.max,
            },
            _ => return None,
        };
        Some(Self {
            key,
            label,
            content,
        })
    }
}

/// 长度须同时满足单字段和整个快照的预算。
unsafe fn read<'a>(raw: &'a Utf8, limit: usize, remaining: &mut usize) -> Option<&'a str> {
    if raw.len > limit || raw.len > *remaining {
        return None;
    }
    let value = raw.read()?;
    *remaining -= value.len();
    Some(value)
}

/// 下拉框必须有一个合法初始选项，每个选项的值保持唯一。
unsafe fn copy_choices(raw: &abi::Element, remaining: &mut usize) -> Option<Content> {
    if raw.choices_len == 0
        || raw.choices_len > MAX_CHOICES
        || raw.choices.is_null()
        || !raw.choices.is_aligned()
    {
        return None;
    }
    let value = read(&raw.value, MAX_FIELD_CHARS * 4, remaining)?;
    let mut options = Vec::<Choice>::with_capacity(raw.choices_len);
    for choice in slice::from_raw_parts(raw.choices, raw.choices_len) {
        let key = read(&choice.value, MAX_FIELD_CHARS * 4, remaining)?;
        if options.iter().any(|choice| choice.value == key) {
            return None;
        }
        let label = read(&choice.label, MAX_LABEL_BYTES, remaining)?.to_owned();
        options.push(Choice {
            value: key.to_owned(),
            label,
        });
    }
    let selected = options.iter().position(|choice| choice.value == value)?;
    Some(Content::Choice { selected, options })
}

/// 页面内容与筛选输入随面板实例移动，视口本地的焦点重新取得。
#[derive(Default)]
pub(super) struct Controls {
    elements: Vec<Control>,
    query: String,
    selected: Option<String>,
    search_viewport: Option<egui::ViewportId>,
    ime_viewport: Option<egui::ViewportId>,
    ime_active: bool,
    ime_busy: bool,
}

impl Controls {
    /// 替换插件最新提供的控件，保留用户的筛选和可匹配的行键。
    pub(super) fn replace(&mut self, elements: Vec<Control>) {
        self.elements = elements;
    }

    /// 按清单顺序返回输入值。非法数字让本次操作留在界面内。
    pub(super) fn fields(&self) -> Option<Vec<(String, String)>> {
        let mut fields = Vec::new();
        for element in &self.elements {
            let value = match &element.content {
                Content::TextField(value) => value.clone(),
                Content::Toggle(value) => value.to_string(),
                Content::Choice { selected, options } => options[*selected].value.clone(),
                Content::Integer { draft, min, max } => {
                    parse_number(draft, *min, *max)?.to_string()
                }
                _ => continue,
            };
            fields.push((element.key.clone(), value));
        }
        Some(fields)
    }

    /// 所有插件控件采用同一套 egui 视觉，并保持键盘可操作。
    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        en: bool,
        enabled: bool,
        toolbar: impl FnOnce(&mut egui::Ui),
    ) -> Option<String> {
        self.update_ime(ui);
        let has_list = self
            .elements
            .iter()
            .any(|item| matches!(item.content, Content::Row { .. }));
        let navigation = if has_list {
            ui.add_enabled_ui(enabled, |ui| self.search(ui, en)).inner
        } else {
            Navigation::None
        };
        toolbar(ui);
        if self.elements.is_empty() {
            return None;
        }
        ui.add_enabled_ui(enabled, |ui| self.render(ui, en, has_list, navigation))
            .inner
            .filter(|_| enabled)
    }

    /// 候选确认的同一帧也忽略 KeyHelm 导航键。
    pub(super) fn ime_busy(&self) -> bool {
        self.ime_busy
    }

    /// 保留输入法组合期间的 Enter、Esc 和方向键，切换视口时重置组合状态。
    fn update_ime(&mut self, ui: &egui::Ui) {
        let viewport = ui.ctx().viewport_id();
        if self.ime_viewport != Some(viewport) || !ui.input(|input| input.focused) {
            self.ime_viewport = Some(viewport);
            self.ime_active = false;
        }
        self.ime_busy = self.ime_active;
        ui.input(|input| {
            for event in &input.events {
                if let egui::Event::Ime(event) = event {
                    self.ime_busy = true;
                    match event {
                        egui::ImeEvent::Preedit { text, .. } => self.ime_active = !text.is_empty(),
                        egui::ImeEvent::Commit(_) => self.ime_active = false,
                        _ => {}
                    }
                }
            }
        });
    }

    /// 分组、输入和动作按描述顺序展示，列表项由统一搜索框筛选。
    fn render(
        &mut self,
        ui: &mut egui::Ui,
        en: bool,
        has_list: bool,
        navigation: Navigation,
    ) -> Option<String> {
        let query = self.query.to_lowercase();
        let rows = self
            .elements
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match &item.content {
                Content::Row { search, .. }
                    if query.split_whitespace().all(|part| search.contains(part)) =>
                {
                    Some(index)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let current = rows
            .iter()
            .position(|&i| Some(&self.elements[i].key) == self.selected.as_ref());
        let selected = selected_row(&rows, current, navigation);
        self.selected = selected.map(|i| self.elements[i].key.clone());
        let mut action = if navigation == Navigation::Run {
            self.selected.clone()
        } else {
            None
        };
        let mut next_row = rows.iter().copied().peekable();

        // 启动器允许内容撑开窗口，独立窗口根据可用高度调整滚动区。
        let max_height = if ui.ctx().viewport_id() == egui::ViewportId::ROOT {
            400.0
        } else {
            ui.available_height()
        };
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, item) in self.elements.iter_mut().enumerate() {
                    if let Content::Row { detail, .. } = &item.content {
                        if next_row.peek() != Some(&index) {
                            continue;
                        }
                        next_row.next();
                        let label = if detail.is_empty() {
                            item.label.clone()
                        } else {
                            format!("{}\n{detail}", item.label)
                        };
                        let active = selected == Some(index);
                        let height = if detail.is_empty() { 26.0 } else { 42.0 };
                        let response = ui.add_sized(
                            [ui.available_width(), height],
                            egui::Button::new(label).selected(active),
                        );
                        if active && matches!(navigation, Navigation::Down | Navigation::Up) {
                            response.scroll_to_me(Some(egui::Align::Center));
                        }
                        if response.clicked() {
                            self.selected = Some(item.key.clone());
                            action = Some(item.key.clone());
                        }
                    } else if ui.push_id(index, |ui| render_control(ui, item, en)).inner {
                        action = Some(item.key.clone());
                    }
                }
            });
        if has_list && rows.is_empty() {
            ui.weak(tr(en, "没有匹配项", "No matches"));
        }
        action
    }

    /// 列表获得焦点时拦截方向键和回车，表单字段保留自己的键盘行为。
    fn search(&mut self, ui: &mut egui::Ui, en: bool) -> Navigation {
        let id = ui.make_persistent_id("plugin-panel-search");
        let viewport = ui.ctx().viewport_id();
        let initial_focus = ui.is_enabled() && self.search_viewport != Some(viewport);
        let navigation =
            if ui.is_enabled() && !self.ime_busy && ui.memory(|memory| memory.has_focus(id)) {
                ui.input_mut(|input| {
                    use egui::{Key, Modifiers};
                    if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                        Navigation::Down
                    } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                        Navigation::Up
                    } else if input.consume_key(Modifiers::NONE, Key::Enter) {
                        Navigation::Run
                    } else {
                        Navigation::None
                    }
                })
            } else {
                Navigation::None
            };
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .char_limit(MAX_FIELD_CHARS)
                .desired_width(f32::INFINITY)
                .hint_text(tr(en, "筛选列表", "Filter list")),
        );
        if initial_focus {
            self.search_viewport = Some(viewport);
            response.request_focus();
        }
        if response.changed() {
            self.selected = None;
        }
        navigation
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Navigation {
    None,
    Up,
    Down,
    Run,
}

/// 在筛选结果内循环导航，不把显示顺序暴露给插件。
fn selected_row(rows: &[usize], current: Option<usize>, navigation: Navigation) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let index = match (current, navigation) {
        (Some(current), Navigation::Down) => (current + 1) % rows.len(),
        (Some(0) | None, Navigation::Up) => rows.len() - 1,
        (Some(current), Navigation::Up) => current - 1,
        (current, _) => current.unwrap_or(0),
    };
    rows.get(index).copied()
}

/// 使用宿主的主题、交互和标签渲染非列表控件。
fn render_control(ui: &mut egui::Ui, item: &mut Control, en: bool) -> bool {
    match &mut item.content {
        Content::Heading => {
            ui.heading(&item.label);
        }
        Content::Text => {
            ui.label(&item.label);
        }
        Content::Button => return ui.button(&item.label).clicked(),
        Content::TextField(value) => {
            let label = ui.label(&item.label);
            ui.add(
                egui::TextEdit::singleline(value)
                    .char_limit(MAX_FIELD_CHARS)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        }
        Content::Toggle(value) => {
            ui.checkbox(value, &item.label);
        }
        Content::Choice { selected, options } => {
            let label = ui.label(&item.label);
            egui::ComboBox::from_id_salt("plugin-choice")
                .selected_text(&options[*selected].label)
                .show_ui(ui, |ui| {
                    for (index, option) in options.iter().enumerate() {
                        ui.selectable_value(selected, index, &option.label);
                    }
                })
                .response
                .labelled_by(label.id);
        }
        Content::Integer { draft, min, max } => {
            let label = ui.label(&item.label);
            ui.add(egui::TextEdit::singleline(draft).char_limit(20))
                .labelled_by(label.id);
            if parse_number(draft, *min, *max).is_none() {
                let prompt = tr(en, "整数范围", "Integer range");
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{prompt} {min} – {max}"),
                );
            }
        }
        Content::Row { .. } => {}
    }
    false
}

/// 整数保持 i64 精度，避免渲染控件的浮点转换改变大数。
fn parse_number(value: &str, min: i64, max: i64) -> Option<i64> {
    value
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|value| (min..=max).contains(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_navigation_wraps_and_skips_filtered_rows() {
        let rows = [1, 3, 5];
        assert_eq!(selected_row(&rows, Some(2), Navigation::Down), Some(1));
        assert_eq!(selected_row(&rows, Some(0), Navigation::Up), Some(5));
        assert_eq!(selected_row(&rows, None, Navigation::None), Some(1));
        assert_eq!(selected_row(&[], None, Navigation::Run), None);
    }

    #[test]
    fn panel_rejects_duplicate_keys_and_invalid_fields() {
        unsafe extern "C" fn duplicate(
            _: *mut c_void,
            emit: abi::Emit,
            context: *mut c_void,
        ) -> u8 {
            assert_eq!(emit(context, &abi::Element::row("same", "first", "")), 1);
            assert_eq!(emit(context, &abi::Element::button("same", "second")), 0);
            1
        }
        assert!(collect(std::ptr::null_mut(), duplicate).is_none());
        assert!(unsafe {
            Control::copy(
                &abi::Element::integer("count", "Count", 3, 1, 2),
                &mut MAX_VIEW_BYTES.clone(),
            )
        }
        .is_none());
    }

    #[test]
    fn field_snapshot_uses_option_values_and_keeps_integer_precision() {
        let choices = [abi::Choice::new("compact", "Compact")];
        let raw = [
            abi::Element::choice("mode", "Mode", "compact", &choices),
            abi::Element::integer("number", "Number", i64::MAX, i64::MIN, i64::MAX),
            abi::Element::toggle("enabled", "Enabled", true),
        ];
        let mut remaining = MAX_VIEW_BYTES;
        let elements = raw
            .iter()
            .map(|item| unsafe { Control::copy(item, &mut remaining) }.unwrap())
            .collect();
        let form = Controls {
            elements,
            ..Controls::default()
        };
        assert_eq!(
            form.fields().unwrap(),
            [
                ("mode".to_owned(), "compact".to_owned()),
                ("number".to_owned(), i64::MAX.to_string()),
                ("enabled".to_owned(), "true".to_owned()),
            ]
        );
    }
}
