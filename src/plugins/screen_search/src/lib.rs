//! 官方屏幕搜索插件，提供控件标签、文字识别和九宫格模式。

use std::ffi::c_void;
use std::time::Duration;

use keyhelm_plugin_api::scan::{
    self, Api, Cancel, Control, Document, Outcome, Text, ACTION, EDITABLE, FOCUSABLE,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

// 复用宿主的画布和坐标处理。链接器仅保留 OCR 所用的部分。
#[path = "../../../gfx.rs"]
#[allow(dead_code)]
mod gfx;
#[path = "../../../util.rs"]
#[allow(dead_code)]
mod util;

// 九宫格与宿主的快捷键状态机使用相同的基础动作。
#[path = "../../../logic.rs"]
#[allow(dead_code)]
mod logic;
mod grid_engine;
mod grid_ffi;

mod keys {
    /// 为复用的纯逻辑切换插件提示语言。
    pub fn tr<'a>(en: bool, zh: &'a str, eng: &'a str) -> &'a str {
        if en { eng } else { zh }
    }
}

#[allow(dead_code)]
mod model;
// 源码诊断直接使用的辅助函数只在宿主的诊断入口调用。
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
mod ocr;
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
mod uia;

use gfx::Canvas;
use ocr::Ocr;
use uia::Uia;
use util::Rect;

/// 插件身份由宿主加载后验证。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity("screen_search")
}

/// 同一个扫描会话重复使用已创建的引擎。
#[no_mangle]
pub extern "C" fn keyhelm_scan_v1() -> *const Api {
    static API: Api = Api {
        create,
        destroy,
        controls,
        image,
    };
    &API
}

struct Scanner {
    uia: Option<Uia>,
    ocr: Option<Option<Ocr>>,
    com_initialized: bool,
}

impl Drop for Scanner {
    fn drop(&mut self) {
        // 引擎对象必须在结束本次 COM 初始化前释放。
        self.ocr = None;
        self.uia = None;
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// 启动会话时初始化 COM，UIA 和 OCR 分别在第一次使用时初始化。
unsafe extern "C" fn create() -> *mut c_void {
    Box::into_raw(Box::new(Scanner {
        uia: None,
        ocr: None,
        com_initialized: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(),
    }))
    .cast()
}

/// 模式退出后，由同一线程释放引擎。
unsafe extern "C" fn destroy(scanner: *mut c_void) {
    if !scanner.is_null() {
        drop(Box::from_raw(scanner.cast::<Scanner>()));
    }
}

/// 按照预算扫描无障碍控件，将候选和文档区域交给宿主。
unsafe extern "C" fn controls(
    scanner: *mut c_void,
    hwnd: isize,
    budget_ms: u32,
    cancelled: Cancel,
    cancel_context: *const c_void,
    emit_control: Control,
    emit_document: Document,
    emit_context: *mut c_void,
) -> Outcome {
    let Some(scanner) = scanner.cast::<Scanner>().as_mut() else {
        return Outcome::default();
    };
    let cancelled = || cancelled(cancel_context) != 0;
    if cancelled() {
        return Outcome::default();
    }
    if scanner.uia.is_none() {
        scanner.uia = Uia::new().ok();
    }
    let Some(uia) = scanner.uia.as_ref() else {
        return Outcome::default();
    };
    let Ok(out) = uia.scan_until(
        HWND(hwnd as *mut c_void),
        Duration::from_millis(u64::from(budget_ms)),
        cancelled,
    ) else {
        return Outcome::default();
    };
    if cancelled() {
        return Outcome::default();
    }
    for candidate in &out.cands {
        let flags = (u8::from(candidate.action) * ACTION)
            | (u8::from(candidate.focusable) * FOCUSABLE)
            | (u8::from(candidate.editable) * EDITABLE);
        #[cfg(any(feature = "diagnostics", test))]
        let name = candidate.name.as_bytes();
        #[cfg(not(any(feature = "diagnostics", test)))]
        let name: &[u8] = &[];
        emit_control(
            emit_context,
            abi_rect(candidate.rect),
            candidate.ctype,
            flags,
            name.as_ptr(),
            name.len(),
        );
    }
    for rect in out.texts {
        emit_document(emit_context, abi_rect(rect));
    }
    Outcome {
        ms: out.ms,
        valid: 1,
        truncated: u8::from(out.truncated),
    }
}

/// 识别指定区域并把每段文字转换为虚拟桌面坐标。
unsafe extern "C" fn image(
    scanner: *mut c_void,
    area: scan::Rect,
    cancelled: Cancel,
    cancel_context: *const c_void,
    emit: Text,
    emit_context: *mut c_void,
) -> Outcome {
    let Some(scanner) = scanner.cast::<Scanner>().as_mut() else {
        return Outcome::default();
    };
    let area = Rect::new(area.l, area.t, area.r, area.b);
    if area.is_empty() || cancelled(cancel_context) != 0 {
        return Outcome::default();
    }
    let Some(engine) = scanner.ocr.get_or_insert_with(|| Ocr::new().ok()).as_ref() else {
        return Outcome::default();
    };
    let Some(mut canvas) = Canvas::capture(area) else {
        return Outcome::default();
    };
    if cancelled(cancel_context) != 0 {
        return Outcome::default();
    }
    let Ok((hits, ms)) = engine.read(&mut canvas) else {
        return Outcome::default();
    };
    drop(canvas);
    if cancelled(cancel_context) != 0 {
        return Outcome::default();
    }
    for hit in hits {
        emit(
            emit_context,
            abi_rect(hit.rect.moved(area.l, area.t)),
            hit.text.as_ptr(),
            hit.text.len(),
        );
    }
    Outcome {
        ms,
        valid: 1,
        truncated: 0,
    }
}

/// 坐标在 ABI 上用固定宽度字段传递。
fn abi_rect(rect: Rect) -> scan::Rect {
    scan::Rect {
        l: rect.l,
        t: rect.t,
        r: rect.r,
        b: rect.b,
    }
}
