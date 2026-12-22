//! 快捷键编辑器按需列出当前窗口，并用运行时同一套窗口标识读取规则字段。

use egui::{ScrollArea, Ui};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
};

use crate::foreground::WindowInfo;
use crate::keys::tr;
use crate::util::Hw;

#[derive(Default)]
pub(super) struct Picker {
    windows: Option<Vec<Entry>>,
    unavailable: bool,
}

struct Entry {
    window: Hw,
    pid: u32,
    title: String,
}

impl Picker {
    /// 只在用户打开列表时枚举窗口，选中后才查询目标进程。
    pub(super) fn ui(&mut self, ui: &mut Ui, en: bool) -> Option<(String, String)> {
        let open = self.windows.is_some();
        let label = if open {
            tr(en, "关闭窗口列表", "Close window list")
        } else {
            tr(en, "从打开的窗口选取", "Choose an open window")
        };
        if ui.button(label).clicked() {
            self.windows = (!open).then(visible_windows);
            self.unavailable = false;
        }

        let mut selected = None;
        if let Some(entries) = &self.windows {
            if entries.is_empty() {
                ui.label(tr(en, "没有可选的窗口。", "No windows available."));
            }
            ScrollArea::vertical()
                .id_salt("shortcut-window-picker")
                .max_height(155.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for entry in entries {
                        if ui.selectable_label(false, &entry.title).clicked() {
                            selected = Some(entry.fields());
                        }
                    }
                });
        }
        if let Some(fields) = selected {
            self.windows = None;
            self.unavailable = fields.is_none();
            if fields.is_some() {
                return fields;
            }
        }
        if self.unavailable {
            ui.colored_label(
                ui.visuals().error_fg_color,
                tr(
                    en,
                    "无法读取该窗口，请重新选取或手动填写。",
                    "Could not identify that window. Choose again or enter the fields manually.",
                ),
            );
        }
        None
    }
}

impl Entry {
    /// 确认选中的窗口还属于同一进程，再读取 EXE 和类。
    fn fields(&self) -> Option<(String, String)> {
        let hwnd = self.window.get();
        let mut pid = 0;
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return None;
        }
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != self.pid {
            return None;
        }
        let info = WindowInfo::read(hwnd);
        let exe = info
            .exe
            .as_deref()
            .and_then(|path| std::path::Path::new(path).file_name())
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        let class = info.class.unwrap_or_default();
        (!exe.is_empty() || !class.is_empty()).then_some((exe, class))
    }
}

/// 返回可见、有标题的顶层窗口。快照保存在设置会话内。
fn visible_windows() -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect_window),
            LPARAM((&mut entries as *mut Vec<Entry>) as isize),
        );
    }
    entries.sort_by_cached_key(|entry| entry.title.to_lowercase());
    entries
}

/// EnumWindows 同步执行回调，参数指向本次调用独占的列表。
unsafe extern "system" fn collect_window(hwnd: HWND, param: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd).as_bool() {
        let mut title = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut title);
        if len > 0 {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                let entries = &mut *(param.0 as *mut Vec<Entry>);
                entries.push(Entry {
                    window: Hw(hwnd.0 as isize),
                    pid,
                    title: String::from_utf16_lossy(&title[..len as usize]),
                });
            }
        }
    }
    BOOL(1)
}
