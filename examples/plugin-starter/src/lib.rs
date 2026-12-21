//! 第三方插件模板。宿主绘制控件，插件实现查询、动作和面板数据。

use std::ffi::c_void;
use std::ptr;

use keyhelm_plugin_api::command::{Invocation, Utf8};
use keyhelm_plugin_api::{main_push, panel};

const PLUGIN_ID: &str = "demo.snippets";
const SNIPPETS: &[(&str, &str, &str, &str)] = &[
    ("hello", "你好", "Greeting", "Hello from KeyHelm!"),
    (
        "meeting",
        "会议纪要",
        "Meeting notes",
        "Agenda:\nDecisions:\nNext steps:",
    ),
    ("todo", "待办", "To-do", "- [ ] First task\n- [ ] Follow-up"),
];

#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity(PLUGIN_ID)
}

#[no_mangle]
pub extern "C" fn keyhelm_main_push_v1() -> *const main_push::Api {
    &main_push::Api { query, select }
}

#[no_mangle]
pub extern "C" fn keyhelm_panel_v1() -> *const panel::Api {
    &panel::Api {
        open,
        view,
        action,
        close,
    }
}

/// 将匹配的条目同步交回宿主。条目 ID 保持稳定，标题跟随宿主语言。
unsafe extern "C" fn query(
    call: *const main_push::Query,
    emit: main_push::Emit,
    context: *mut c_void,
) {
    let Some(call) = call.as_ref() else {
        return;
    };
    let en = call.language.read() == Some("en");
    let text = call.text.read().unwrap_or_default().trim().to_lowercase();
    let matches = SNIPPETS.iter().filter(|(id, zh, english, content)| {
        [*id, *zh, *english, *content]
            .iter()
            .any(|part| part.to_lowercase().contains(&text))
    });
    for &(id, zh, english, content) in matches.take(call.limit) {
        let title = if en { english } else { zh };
        let preview = content.lines().next().unwrap_or_default();
        if emit(context, Utf8::new(id), Utf8::new(title), Utf8::new(preview)) == 0 {
            break;
        }
    }
}

/// 选择搜索结果后，请求宿主在搜索框下方展示该条目的面板。
unsafe extern "C" fn select(call: *const main_push::Select) -> u8 {
    let Some(id) = call.as_ref().and_then(|call| call.id.read()) else {
        return main_push::FAILED;
    };
    if SNIPPETS.iter().any(|&(key, ..)| key == id) {
        main_push::OPEN_PANEL
    } else {
        main_push::FAILED
    }
}

struct Session {
    en: bool,
    selected: String,
    prefix: String,
    compact: bool,
}

/// 字符串与设置只在回调内借用，面板会话复制它们到自己的内存。
unsafe extern "C" fn open(call: *const panel::Open) -> *mut c_void {
    let Some(call) = call.as_ref() else {
        return ptr::null_mut();
    };
    Box::into_raw(Box::new(Session {
        en: call.language.read() == Some("en"),
        selected: call.value.read().unwrap_or_default().to_owned(),
        prefix: setting(&call.invocation, "prefix")
            .unwrap_or("KeyHelm")
            .to_owned(),
        compact: false,
    }))
    .cast()
}

/// 将列表、当前预览和常见字段交给宿主。分离窗口时仍使用同一份 Session。
unsafe extern "C" fn view(handle: *mut c_void, emit: panel::Emit, context: *mut c_void) -> u8 {
    let Some(state) = handle.cast::<Session>().as_ref() else {
        return 0;
    };
    let send = |element: panel::Element| emit(context, &element) != 0;
    let heading = if state.en { "Snippets" } else { "文本片段" };
    if !send(panel::Element::heading(heading)) {
        return 0;
    }
    for &(id, zh, en, content) in SNIPPETS {
        let preview = content.lines().next().unwrap_or_default();
        if !send(panel::Element::row(
            id,
            if state.en { en } else { zh },
            preview,
        )) {
            return 0;
        }
    }
    if let Some(&(_, _, _, content)) = SNIPPETS.iter().find(|&&(id, ..)| id == state.selected) {
        let body = if state.compact {
            content.lines().next().unwrap_or_default()
        } else {
            content
        };
        let preview = format!("{}\n{}", state.prefix, body);
        if !send(panel::Element::text(&preview)) {
            return 0;
        }
    }
    u8::from(
        send(panel::Element::text_field(
            "prefix",
            if state.en { "Prefix" } else { "前缀" },
            &state.prefix,
        )) && send(panel::Element::toggle(
            "compact",
            if state.en {
                "Preview first line"
            } else {
                "只预览首行"
            },
            state.compact,
        )) && send(panel::Element::button(
            "apply",
            if state.en {
                "Update preview"
            } else {
                "更新预览"
            },
        )) && send(panel::Element::button(
            "close",
            if state.en { "Done" } else { "完成" },
        )),
    )
}

/// 根据控件 key 执行动作，并从宿主快照中读取最新输入。
unsafe extern "C" fn action(handle: *mut c_void, call: *const panel::Action) -> u8 {
    let Some(state) = handle.cast::<Session>().as_mut() else {
        return panel::FAILED;
    };
    let Some(call) = call.as_ref() else {
        return panel::FAILED;
    };
    let Some(key) = call.key.read() else {
        return panel::FAILED;
    };
    if key == "close" {
        return panel::CLOSE;
    }
    if key != "apply" && !SNIPPETS.iter().any(|&(id, ..)| id == key) {
        return panel::FAILED;
    }
    if key != "apply" {
        state.selected = key.to_owned();
    }
    if let Some(value) = read_value(call.fields, call.fields_len, "prefix") {
        state.prefix = value.to_owned();
    }
    if let Some(value) = read_value(call.fields, call.fields_len, "compact") {
        state.compact = value == "true";
    }
    panel::REFRESH
}

/// 将 open 交给宿主的指针还原为插件分配的 Box。
unsafe extern "C" fn close(handle: *mut c_void) {
    if !handle.is_null() {
        drop(Box::from_raw(handle.cast::<Session>()));
    }
}

/// 在当前回调的生命周期中读取插件设置。
unsafe fn setting<'a>(call: &'a Invocation, key: &str) -> Option<&'a str> {
    read_value(call.settings, call.settings_len, key)
}

/// 读取宿主借出的键值快照。空快照可以携带空指针。
unsafe fn read_value<'a>(
    fields: *const keyhelm_plugin_api::command::Setting,
    len: usize,
    key: &str,
) -> Option<&'a str> {
    if fields.is_null() || len == 0 {
        return None;
    }
    std::slice::from_raw_parts(fields, len)
        .iter()
        .find(|field| field.key.read() == Some(key))
        .and_then(|field| field.value.read())
}
