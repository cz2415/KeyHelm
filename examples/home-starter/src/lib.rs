//! 第三方首页区块示例。宿主渲染卡片，插件响应选中动作。

use std::{
    ffi::c_void,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use keyhelm_plugin_api::{command::Utf8, home};

const PLUGIN_ID: &str = "demo.home";
static SHOW_CONTROL_PANEL: AtomicBool = AtomicBool::new(false);

struct Tool {
    id: &'static str,
    zh: &'static str,
    en: &'static str,
    relative_path: &'static str,
}

const TOOLS: &[Tool] = &[
    Tool {
        id: "notepad",
        zh: "记事本",
        en: "Notepad",
        relative_path: r"System32\notepad.exe",
    },
    Tool {
        id: "explorer",
        zh: "资源管理器",
        en: "File Explorer",
        relative_path: "explorer.exe",
    },
    Tool {
        id: "control",
        zh: "控制面板",
        en: "Control Panel",
        relative_path: r"System32\control.exe",
    },
];

/// 安装后由宿主校验插件 ID。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity(PLUGIN_ID)
}

/// 返回静态首页函数表。
#[no_mangle]
pub extern "C" fn keyhelm_home_v1() -> *const home::Api {
    static API: home::Api = home::Api { query, select };
    &API
}

/// 从 Windows 目录构建系统工具的绝对路径。
fn tool_path(tool: &Tool) -> Option<PathBuf> {
    if tool.relative_path.is_empty() {
        return None;
    }
    let root = PathBuf::from(std::env::var_os("SystemRoot")?);
    root.is_absolute().then(|| root.join(tool.relative_path))
}

/// 按宿主语言和条目上限发出卡片。没有图标路径时由宿主绘制占位图。
unsafe extern "C" fn query(call: *const home::Query, emit: home::Emit, context: *mut c_void) {
    let Some(call) = call.as_ref() else { return };
    let en = call.language.read() == Some("en");
    let expanded = SHOW_CONTROL_PANEL.load(Ordering::Relaxed);
    let tools = if expanded { TOOLS } else { &TOOLS[..2] };
    let toggle = Tool {
        id: "info",
        zh: if expanded {
            "收起工具"
        } else {
            "更多工具"
        },
        en: if expanded {
            "Fewer tools"
        } else {
            "More tools"
        },
        relative_path: "",
    };
    for tool in tools.iter().chain([&toggle]).take(call.limit) {
        let path = tool_path(tool);
        let icon = path.as_deref().and_then(|path| path.to_str()).unwrap_or("");
        let name = if en { tool.en } else { tool.zh };
        if emit(
            context,
            Utf8::new(tool.id),
            Utf8::new(name),
            Utf8::new(icon),
        ) == 0
        {
            break;
        }
    }
}

/// 展开工具列表或启动插件交给宿主的工具 ID 对应的程序。
unsafe extern "C" fn select(call: *const home::Select) -> u8 {
    let Some(id) = call.as_ref().and_then(|call| call.id.read()) else {
        return home::FAILED;
    };
    if id == "info" {
        SHOW_CONTROL_PANEL.fetch_xor(true, Ordering::Relaxed);
        return home::KEEP;
    }
    let Some(path) = TOOLS.iter().find(|tool| tool.id == id).and_then(tool_path) else {
        return home::FAILED;
    };
    if Command::new(path).spawn().is_ok() {
        home::DISMISS
    } else {
        home::FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 宿主只需传入 ABI 请求即可取得本地化卡片，回调可以随时停止枚举。
    #[test]
    fn emits_localized_items_and_stops_on_request() {
        unsafe extern "C" fn take_one(context: *mut c_void, id: Utf8, title: Utf8, _: Utf8) -> u8 {
            let entries = &mut *context.cast::<Vec<(String, String)>>();
            entries.push((id.read().unwrap().into(), title.read().unwrap().into()));
            0
        }

        let mut entries: Vec<(String, String)> = Vec::new();
        let context = (&mut entries as *mut Vec<(String, String)>).cast();
        let call = home::Query {
            language: Utf8::new("en"),
            limit: home::MAX_ITEMS,
        };
        unsafe { query(&call, take_one, context) };
        assert_eq!(entries, [("notepad".into(), "Notepad".into())]);
    }
}
