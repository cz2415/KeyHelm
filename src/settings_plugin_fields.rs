//! 由插件清单构建设置表单，编辑内容仅在保存时交给配置和输入线程。

use super::*;
use crate::plugin_definition::{Setting, SettingKind};

const HEADER: i32 = 270;
const LIST: i32 = 271;
const VALUE: i32 = 272;
const CHOICE: i32 = 273;
const SAVE: i32 = 274;
const STATUS: i32 = 275;
const PANEL: [i32; 6] = [HEADER, LIST, VALUE, CHOICE, SAVE, STATUS];

struct Editor {
    plugin: String,
    version: String,
    selected: usize,
    values: Vec<String>,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

/// 复用父窗口的字体、主题和键盘焦点处理，页中只建一组字段控件。
pub(super) unsafe fn build(hwnd: HWND, en: bool) {
    discard();
    let title = heading(
        hwnd,
        HEADER,
        keys::tr(en, "插件设置", "Plugin settings"),
        DETAIL_X,
        195,
        DETAIL_W,
    );
    bind(title, "插件设置", "Plugin settings");
    add(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32,
        0,
        LIST,
        DETAIL_X,
        223,
        DETAIL_W,
        84,
        false,
    );
    edit(hwnd, VALUE, DETAIL_X, 317, DETAIL_W - 111);
    combo(hwnd, CHOICE, DETAIL_X, 317, DETAIL_W - 111, false);
    let _ = SetWindowSubclass(ctl(hwnd, CHOICE), Some(combo_proc), 1, 0);
    button_t(
        hwnd,
        en,
        "保存插件设置",
        "Save changes",
        SAVE,
        W - PAD - 101,
        317,
        101,
    );
    small_text(hwnd, STATUS, DETAIL_X, 349, DETAIL_W, 23);
    close(hwnd);
}

/// 判断父窗口的控件通知是否属于插件字段编辑器。
pub(super) fn owns(id: i32) -> bool {
    matches!(id, LIST | VALUE | CHOICE | SAVE)
}

/// 停用或切换插件时立即隐藏编辑器，已保存的值继续由配置持有。
pub(super) unsafe fn close(hwnd: HWND) {
    discard();
    for id in PANEL {
        let _ = ShowWindow(ctl(hwnd, id), SW_HIDE);
    }
}

pub(super) fn discard() {
    EDITOR.with(|editor| editor.borrow_mut().take());
}

/// 已安装详情按当前选中的清单显示设置，重复刷新时保留用户还没保存的值。
pub(super) unsafe fn sync(hwnd: HWND, cfg: &Config, definition: &Definition, en: bool) {
    if !cfg.plugins.active(&definition.id) || definition.settings.is_empty() {
        close(hwnd);
        return;
    }
    if mounted(cfg).is_some_and(|active| active.id == definition.id) {
        refresh(hwnd, cfg, en);
        return;
    }
    let values = definition
        .settings
        .iter()
        .map(|setting| {
            cfg.plugin_setting(&definition.id, &setting.key)
                .unwrap_or_else(|| setting.default.clone())
        })
        .collect();
    EDITOR.with(|editor| {
        *editor.borrow_mut() = Some(Editor {
            plugin: definition.id.clone(),
            version: definition.version.clone(),
            selected: 0,
            values,
        })
    });
    paint_panel(hwnd, definition, en);
}

/// 查询当前面板仍可编辑的插件；切换版本后需要重新打开其表单。
fn mounted(cfg: &Config) -> Option<&Definition> {
    EDITOR.with(|editor| {
        let editor = editor.borrow();
        let editor = editor.as_ref()?;
        installed(cfg, &editor.plugin).filter(|plugin| {
            cfg.plugins.active(&plugin.id)
                && plugin.version == editor.version
                && plugin.settings.len() == editor.values.len()
        })
    })
}

/// 原地改写字段名称；保留未提交的输入值和当前选择。
unsafe fn refresh(hwnd: HWND, cfg: &Config, en: bool) {
    let Some(definition) = mounted(cfg) else {
        close(hwnd);
        return;
    };
    capture(hwnd, definition);
    paint_panel(hwnd, definition, en);
}

fn selected() -> Option<usize> {
    EDITOR.with(|editor| editor.borrow().as_ref().map(|editor| editor.selected))
}

/// 将当前字段的输入缓存到表单，以便切换到其他字段继续编辑。
fn capture(hwnd: HWND, definition: &Definition) {
    let Some(index) = selected() else { return };
    let Some(setting) = definition.settings.get(index) else {
        return;
    };
    let current = send(hwnd, CHOICE, CB_GETCURSEL, 0, 0) as usize;
    let value = match &setting.kind {
        SettingKind::Boolean => ["true", "false"].get(current).map(|v| (*v).to_owned()),
        SettingKind::Choice(choices) => choices.get(current).cloned(),
        SettingKind::Integer { .. } | SettingKind::Text => Some(text(hwnd, VALUE)),
    };
    if let Some(value) = value {
        EDITOR.with(|editor| {
            if let Some(editor) = editor.borrow_mut().as_mut() {
                editor.values[index] = value;
            }
        });
    }
}

fn label(setting: &Setting, en: bool) -> &str {
    if en {
        &setting.label_en
    } else {
        &setting.label_zh
    }
}

/// 只有插件页显示编辑器；原地语言刷新时也遵循当前页的可见性。
unsafe fn paint_panel(hwnd: HWND, definition: &Definition, en: bool) {
    send(hwnd, LIST, LB_RESETCONTENT, 0, 0);
    for setting in &definition.settings {
        let display = wide(label(setting, en));
        send(hwnd, LIST, LB_ADDSTRING, 0, display.as_ptr() as isize);
    }
    show_value(hwnd, definition, en);
}

/// 根据字段类型复用同一位置的编辑框或下拉框，不额外创建窗口。
unsafe fn show_value(hwnd: HWND, definition: &Definition, en: bool) {
    let visible = with_ui(|ui| ui.page == PLUGINS).unwrap_or(false);
    if !visible {
        return;
    }
    let Some((index, value)) = EDITOR.with(|editor| {
        let editor = editor.borrow();
        let editor = editor.as_ref()?;
        Some((editor.selected, editor.values.get(editor.selected)?.clone()))
    }) else {
        return;
    };
    let Some(setting) = definition.settings.get(index) else {
        return;
    };
    send(hwnd, LIST, LB_SETCURSEL, index, 0);
    for id in [HEADER, LIST, SAVE, STATUS] {
        let _ = ShowWindow(ctl(hwnd, id), SW_SHOWNA);
    }
    let dropdown = matches!(setting.kind, SettingKind::Boolean | SettingKind::Choice(_));
    let _ = ShowWindow(ctl(hwnd, VALUE), if dropdown { SW_HIDE } else { SW_SHOWNA });
    let _ = ShowWindow(
        ctl(hwnd, CHOICE),
        if dropdown { SW_SHOWNA } else { SW_HIDE },
    );
    match &setting.kind {
        SettingKind::Boolean => {
            let values = [keys::tr(en, "开启", "On"), keys::tr(en, "关闭", "Off")];
            let selected = ["true", "false"]
                .iter()
                .position(|&candidate| candidate == value);
            fill_choice(hwnd, values, selected);
        }
        SettingKind::Choice(choices) => {
            let selected = choices.iter().position(|item| item == &value);
            fill_choice(hwnd, choices.iter().map(String::as_str), selected);
        }
        SettingKind::Integer { .. } | SettingKind::Text => set_text(hwnd, VALUE, &value),
    }
    let detail = match setting.kind {
        SettingKind::Integer { min, max } => {
            format!("{} {min}–{max}", keys::tr(en, "允许范围", "Allowed range"))
        }
        _ => String::new(),
    };
    set_text(hwnd, STATUS, &detail);
}

fn fill_choice<'a>(hwnd: HWND, labels: impl IntoIterator<Item = &'a str>, selected: Option<usize>) {
    send(hwnd, CHOICE, CB_RESETCONTENT, 0, 0);
    for label in labels {
        let display = wide(label);
        send(hwnd, CHOICE, CB_ADDSTRING, 0, display.as_ptr() as isize);
    }
    send(
        hwnd,
        CHOICE,
        CB_SETCURSEL,
        selected.unwrap_or(usize::MAX),
        0,
    );
}

/// 接受字段导航和保存，编辑时的原生变更通知由 Win32 自己处理。
pub(super) unsafe fn command(hwnd: HWND, id: i32, note: u32) {
    if (id, note) != (LIST, LBN_SELCHANGE) && (id, note) != (SAVE, BN_CLICKED) {
        return;
    }
    let cfg = current_config();
    let en = with_ui(|ui| ui.draft.is_en()).unwrap_or(false);
    let Some(definition) = mounted(&cfg) else {
        close(hwnd);
        return;
    };
    capture(hwnd, definition);
    if id == LIST {
        let next = send(hwnd, LIST, LB_GETCURSEL, 0, 0) as usize;
        if next < definition.settings.len() {
            set_selected(next);
        }
        show_value(hwnd, definition, en);
    } else {
        save(hwnd, &cfg, definition, en);
    }
}

fn set_selected(index: usize) {
    EDITOR.with(|editor| {
        if let Some(editor) = editor.borrow_mut().as_mut() {
            editor.selected = index;
        }
    });
}

/// 验证所有字段，再原子保存一份新配置。其他页未保存的草稿继续保留。
unsafe fn save(hwnd: HWND, cfg: &Config, definition: &Definition, en: bool) {
    let values = EDITOR.with(|editor| editor.borrow().as_ref().map(|editor| editor.values.clone()));
    let Some(values) = values else { return };
    let mut next = cfg.clone();
    for (index, (setting, value)) in definition.settings.iter().zip(values).enumerate() {
        if !setting.accepts(&value) {
            set_selected(index);
            show_value(hwnd, definition, en);
            let error = keys::tr(en, "请检查字段", "Check the value for");
            set_text(hwnd, STATUS, &format!("{error} {}", label(setting, en)));
            return;
        }
        let saved = cfg
            .plugin_setting(&definition.id, &setting.key)
            .unwrap_or_else(|| setting.default.clone());
        if value != saved {
            if let Err(error) = next.set_plugin_setting(&definition.id, &setting.key, &value) {
                set_text(hwnd, STATUS, &error);
                return;
            }
        }
    }
    let next = next.finish();
    if let Err(error) = next.save() {
        let title = keys::tr(en, "无法保存插件设置", "Could not save plugin settings");
        set_text(hwnd, STATUS, &format!("{title} ({error})"));
        return;
    }
    hook::apply_config(Arc::new(next));
    set_text(hwnd, STATUS, keys::tr(en, "已保存", "Saved"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens the plugin settings controls off screen without injecting input"]
    fn plugin_fields_update_language_and_close_on_disable() {
        unsafe {
            let mut cfg = Config::default();
            let hwnd = create(cfg.clone(), true).expect("offscreen settings window");
            select_page(hwnd, PLUGINS);
            let mouse = cfg.plugins.definition("mouse").unwrap();
            // 安装的键盘鼠标清单声明了一个整数设置，不写入用户配置。
            EDITOR.with(|editor| {
                *editor.borrow_mut() = Some(Editor {
                    plugin: mouse.id.clone(),
                    version: mouse.version.clone(),
                    selected: 0,
                    values: vec!["125".into()],
                })
            });
            paint_panel(hwnd, mouse, false);
            assert!(IsWindowVisible(ctl(hwnd, VALUE)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, CHOICE)).as_bool());
            assert_eq!(text(hwnd, VALUE), "125");
            set_text(hwnd, VALUE, "333");
            refresh(hwnd, &cfg, true);
            assert_eq!(text(hwnd, VALUE), "333");
            assert!(text(hwnd, STATUS).starts_with("Allowed range "));
            set_text(hwnd, VALUE, "invalid");
            capture(hwnd, mouse);
            save(hwnd, &cfg, mouse, true);
            assert!(text(hwnd, STATUS).starts_with("Check the value for "));
            cfg.plugins.set_enabled("mouse", false);
            refresh(hwnd, &cfg, true);
            assert!(!IsWindowVisible(ctl(hwnd, VALUE)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, HEADER)).as_bool());
            let _ = DestroyWindow(hwnd);
        }
    }
}
