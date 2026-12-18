//! 控件标签、输入框定位与屏幕文字识别。

use keyhelm_plugin_api::scan::{self, Api, Entry, ACTION, EDITABLE, FOCUSABLE, SYMBOL};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
#[cfg(any(feature = "diagnostics", test))]
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

#[cfg(any(feature = "diagnostics", test))]
use crate::gfx::Canvas;
use crate::keys::tr;
use crate::util::{cursor_pos, monitor_work, virtual_screen, window_rect, Rect};

#[path = "src/logic.rs"]
pub(crate) mod logic;
#[path = "src/model.rs"]
#[allow(dead_code)]
mod model;
#[cfg(any(feature = "diagnostics", test))]
#[path = "src/ocr.rs"]
pub(crate) mod ocr;
#[cfg(any(feature = "diagnostics", test))]
#[path = "src/uia.rs"]
pub(crate) mod uia;

use logic::{build_hints, build_image_hints, build_input_hints, Hint, Picker, RawCand, TextHit};
use model::ScanOut;
#[cfg(any(feature = "diagnostics", test))]
use ocr::Ocr;
#[cfg(any(feature = "diagnostics", test))]
use uia::Uia;

/// 请求须带上选择模式或已有控件标签，让界面线程独立完成标签整理。
pub(crate) enum ScanKind {
    Controls { inputs_only: bool },
    Image { base: Arc<Vec<Hint>> },
}

/// 已分配好标签的控件扫描结果。
pub(crate) struct ControlsOut {
    hints: Arc<Vec<Hint>>,
    ms: u32,
    truncated: bool,
}

/// 已过滤并分配好标签的屏幕文字识别结果。
pub(crate) struct OcrOut {
    hints: Arc<Vec<Hint>>,
    pub text_runs: usize,
    pub ms: u32,
}

/// 目标窗口在虚拟桌面上的可见范围。窗口不可见时使用鼠标所在屏幕的工作区。
pub(crate) fn target_area(target: HWND) -> Rect {
    visible_window(target).unwrap_or_else(|| monitor_work(cursor_pos().unwrap_or_default()))
}

/// 截屏只使用目标窗口的可见范围。
fn visible_window(target: HWND) -> Option<Rect> {
    window_rect(target)
        .map(|rect| rect.intersect(virtual_screen()))
        .filter(|rect| !rect.is_empty())
}

/// 插件运行于界面线程，活跃时才初始化扫描所需的 COM 和引擎。
pub(crate) struct Scanner {
    external: Option<ExternalScanner>,
    #[cfg(any(feature = "diagnostics", test))]
    local: Option<LocalScanner>,
}

struct ExternalScanner {
    api: Api,
    session: NonNull<c_void>,
}

impl ExternalScanner {
    /// 在界面线程上建立一份独占的外置插件扫描会话。
    fn open() -> Option<Self> {
        let module = crate::plugin_host::module("screen_search")?;
        let entry: Entry = unsafe { module.symbol(SYMBOL)? };
        let api = *unsafe { entry().as_ref()? };
        Some(Self {
            api,
            session: NonNull::new(unsafe { (api.create)() })?,
        })
    }
}

impl Drop for ExternalScanner {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.session.as_ptr()) };
    }
}

impl Scanner {
    /// 模式关闭后由界面线程释放整个扫描会话。
    pub fn new() -> Self {
        let external = ExternalScanner::open();
        #[cfg(any(feature = "diagnostics", test))]
        let local = external.is_none().then(LocalScanner::new);
        Self {
            external,
            #[cfg(any(feature = "diagnostics", test))]
            local,
        }
    }

    /// 扫描控件后在宿主整理标签，取消时丢弃部分结果。
    pub fn read_controls<F: Fn() -> bool>(
        &mut self,
        target: HWND,
        budget: Duration,
        inputs_only: bool,
        should_cancel: F,
    ) -> Result<ControlsOut, String> {
        #[cfg(any(feature = "diagnostics", test))]
        if let Some(local) = self.local.as_mut() {
            return local.read_controls(target, budget, inputs_only, should_cancel);
        }
        let external = self.external.as_ref().ok_or("screen plugin unavailable")?;
        let mut out = ScanOut::default();
        let status = unsafe {
            (external.api.controls)(
                external.session.as_ptr(),
                target.0 as isize,
                budget.as_millis().min(u128::from(u32::MAX)) as u32,
                cancelled::<F>,
                (&should_cancel as *const F).cast(),
                control,
                document,
                (&mut out as *mut ScanOut).cast(),
            )
        };
        if should_cancel() || status.valid == 0 {
            return Err("screen scan cancelled or unavailable".into());
        }
        out.ms = status.ms;
        out.truncated = status.truncated != 0;
        Ok(prepare_controls(out, inputs_only, target_area(target)))
    }

    /// 识别屏幕文字后过滤已有控件，保留原有标签回退逻辑。
    pub fn read_image<F: Fn() -> bool>(
        &mut self,
        target: HWND,
        base: &[Hint],
        should_cancel: F,
    ) -> Result<OcrOut, String> {
        #[cfg(any(feature = "diagnostics", test))]
        if let Some(local) = self.local.as_mut() {
            return local.read_image(target, base, should_cancel);
        }
        let external = self.external.as_ref().ok_or("screen plugin unavailable")?;
        let area = visible_window(target).ok_or("no window to capture")?;
        let mut hits = Vec::new();
        let status = unsafe {
            (external.api.image)(
                external.session.as_ptr(),
                scan::Rect {
                    l: area.l,
                    t: area.t,
                    r: area.r,
                    b: area.b,
                },
                cancelled::<F>,
                (&should_cancel as *const F).cast(),
                text,
                (&mut hits as *mut Vec<TextHit>).cast(),
            )
        };
        if should_cancel() || status.valid == 0 {
            return Err("screen OCR cancelled or unavailable".into());
        }
        let hints = Arc::new(build_image_hints(base, &hits, target_area(target)));
        Ok(OcrOut {
            hints,
            text_runs: hits.len(),
            ms: status.ms,
        })
    }
}

/// 扫描接口调用结束前，地址指向界面线程上原有的取消条件。
unsafe extern "C" fn cancelled<F: Fn() -> bool>(context: *const c_void) -> u8 {
    u8::from((&*context.cast::<F>())())
}

/// 复制一项控件，限制回调产生的结果大小。
unsafe extern "C" fn control(
    context: *mut c_void,
    area: scan::Rect,
    ctype: i32,
    flags: u8,
    _name: *const u8,
    _len: usize,
) {
    let out = &mut *context.cast::<ScanOut>();
    if out.cands.len() >= 60_000 {
        return;
    }
    out.cands.push(RawCand {
        rect: Rect::new(area.l, area.t, area.r, area.b),
        #[cfg(any(feature = "diagnostics", test))]
        name: copy_text(_name, _len),
        ctype,
        action: flags & ACTION != 0,
        focusable: flags & FOCUSABLE != 0,
        editable: flags & EDITABLE != 0,
    });
}

/// 复制一个可再分割的文档区域。
unsafe extern "C" fn document(context: *mut c_void, area: scan::Rect) {
    let out = &mut *context.cast::<ScanOut>();
    if out.texts.len() < 60_000 {
        out.texts.push(Rect::new(area.l, area.t, area.r, area.b));
    }
}

/// 诊断界面需要 OCR 文字，日常标签只保留位置。
unsafe extern "C" fn text(context: *mut c_void, area: scan::Rect, _value: *const u8, _len: usize) {
    let hits = &mut *context.cast::<Vec<TextHit>>();
    if hits.len() < 60_000 {
        hits.push(TextHit {
            rect: Rect::new(area.l, area.t, area.r, area.b),
            #[cfg(any(feature = "diagnostics", test))]
            text: copy_text(_value, _len),
            #[cfg(not(any(feature = "diagnostics", test)))]
            text: String::new(),
        });
    }
}

/// 对输出的 UTF-8 施加与正常扫描结果一致的长度限制。
#[cfg(any(feature = "diagnostics", test))]
unsafe fn copy_text(value: *const u8, len: usize) -> String {
    if value.is_null() || len == 0 || len > 65_536 {
        return String::new();
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(value, len)).into_owned()
}

/// 本地扫描只用于源码诊断和既有测试。
#[cfg(any(feature = "diagnostics", test))]
struct LocalScanner {
    uia: Option<Uia>,
    ocr: Option<Result<Ocr, String>>,
    com_initialized: bool,
}

#[cfg(any(feature = "diagnostics", test))]
impl LocalScanner {
    /// 在首次扫描时创建。同一次屏幕搜索期间复用已创建的引擎。
    pub fn new() -> Self {
        Self {
            uia: None,
            ocr: None,
            com_initialized: unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() },
        }
    }

    /// 按需读取 UIA 树。请求失效后尽快结束遍历。
    pub fn read_controls(
        &mut self,
        target: HWND,
        budget: Duration,
        inputs_only: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<ControlsOut, String> {
        if self.uia.is_none() && !cancelled() {
            self.uia = Uia::new().ok();
        }
        let uia = self.uia.as_ref().ok_or("UI Automation init failed")?;
        let out = uia
            .scan_until(target, budget, &cancelled)
            .map_err(|error| error.to_string())?;
        if cancelled() {
            return Err("screen scan cancelled".into());
        }
        Ok(prepare_controls(out, inputs_only, target_area(target)))
    }

    /// 截取目标区域并识别图像，识别结果换算成屏幕坐标。
    pub fn read_image(
        &mut self,
        target: HWND,
        base: &[Hint],
        cancelled: impl Fn() -> bool,
    ) -> Result<OcrOut, String> {
        if cancelled() {
            return Err("screen scan cancelled".into());
        }
        let engine = self
            .ocr
            .get_or_insert_with(|| Ocr::new().map_err(|error| error.to_string()))
            .as_ref()
            .map_err(Clone::clone)?;
        let area = visible_window(target).ok_or("no window to capture")?;
        let mut canvas = Canvas::capture(area).ok_or("screen capture failed")?;
        if cancelled() {
            return Err("screen scan cancelled".into());
        }
        let (mut hits, ms) = engine
            .read(&mut canvas)
            .map_err(|error| error.to_string())?;
        drop(canvas);
        if cancelled() {
            return Err("screen scan cancelled".into());
        }
        for hit in &mut hits {
            hit.rect = hit.rect.moved(area.l, area.t);
        }
        let hints = Arc::new(build_image_hints(base, &hits, target_area(target)));
        Ok(OcrOut {
            hints,
            text_runs: hits.len(),
            ms,
        })
    }
}

/// 对扫描得到的候选做裁剪、去重和标签分配，再把有上限的结果交给钩子线程。
pub(crate) fn prepare_controls(out: ScanOut, inputs_only: bool, clip: Rect) -> ControlsOut {
    let hints = if inputs_only {
        build_input_hints(&out.cands, clip)
    } else {
        build_hints(&out.cands, &out.texts, clip)
    };
    ControlsOut {
        hints: Arc::new(hints),
        ms: out.ms,
        truncated: out.truncated,
    }
}

#[cfg(any(feature = "diagnostics", test))]
impl Drop for LocalScanner {
    fn drop(&mut self) {
        // UIA 和 OCR 对象先释放，再结束本次扫描的 COM 初始化。
        self.ocr = None;
        self.uia = None;
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// 处理扫描结果后，请宿主决定显示当前标签、切换检测或进入网格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanOutcome {
    Render,
    RetryImage,
    RestoreControls,
    Grid,
}

/// 更新常规标签或输入框标签。常规检测结果为空时自动尝试 OCR。
pub(crate) fn apply_controls(
    picker: &mut Picker,
    base: &mut Arc<Vec<Hint>>,
    out: Result<ControlsOut, String>,
) -> ScanOutcome {
    let en = picker.en;
    if picker.inputs_only {
        match out {
            Ok(out) => {
                let hints = out.hints;
                let mut info = if hints.is_empty() {
                    tr(en, "未找到可编辑输入框", "No editable input fields found").to_string()
                } else if en {
                    format!("Input fields: {}", hints.len())
                } else {
                    format!("{} 个输入框", hints.len())
                };
                if out.truncated {
                    info.push_str(tr(en, " · 扫描未完成", " · scan incomplete"));
                }
                picker.set_prepared(hints, info);
            }
            Err(_) => picker.set_prepared(
                Arc::default(),
                tr(en, "无法读取输入框", "Could not read input fields").to_string(),
            ),
        }
        return ScanOutcome::Render;
    }
    let Ok(out) = out else {
        return ScanOutcome::RetryImage;
    };
    let hints = out.hints;
    if hints.is_empty() {
        return ScanOutcome::RetryImage;
    }
    let info = if en {
        format!(
            "{} targets · {} ms{}",
            hints.len(),
            out.ms,
            if out.truncated {
                " (cut off: over the time budget)"
            } else {
                ""
            },
        )
    } else {
        format!(
            "{} 个目标 · {} ms{}",
            hints.len(),
            out.ms,
            if out.truncated {
                " (超出时间预算, 已截断)"
            } else {
                ""
            },
        )
    };
    *base = Arc::clone(&hints);
    picker.set_prepared(hints, info);
    ScanOutcome::Render
}

/// OCR 只增加控件扫描遗漏的文字，失败时保留可用的标签。
pub(crate) fn apply_image(
    picker: &mut Picker,
    base: &Arc<Vec<Hint>>,
    out: Result<OcrOut, String>,
) -> ScanOutcome {
    let en = picker.en;
    let (note, failed) = match out {
        Ok(out) => {
            let hints = out.hints;
            if !hints.is_empty() {
                let info = if en {
                    format!(
                        "{} targets · {} text runs · {} ms",
                        hints.len(),
                        out.text_runs,
                        out.ms
                    )
                } else {
                    format!(
                        "{} 个目标 · 文字识别 {} 段 · {} ms",
                        hints.len(),
                        out.text_runs,
                        out.ms
                    )
                };
                picker.set_prepared(hints, info);
                return ScanOutcome::Render;
            }
            (
                tr(
                    en,
                    "屏幕上的字都已经在标签里",
                    "every text on screen is already labeled",
                ),
                false,
            )
        }
        Err(_) => (
            tr(
                en,
                "屏幕文字识别不可用",
                "screen text recognition unavailable",
            ),
            true,
        ),
    };
    if !base.is_empty() {
        let info = format!("{} · {note}", picker.info());
        picker.set_prepared(Arc::clone(base), info);
        ScanOutcome::RestoreControls
    } else if !failed || picker.hints.is_empty() {
        ScanOutcome::Grid
    } else {
        picker.set_info(note.to_string());
        ScanOutcome::Render
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_controls_fall_back_to_ocr_but_missing_edit_fields_do_not() {
        let mut picker = Picker::new();
        let mut base = Arc::default();
        let clip = Rect::wh(0, 0, 120, 80);
        assert_eq!(
            apply_controls(
                &mut picker,
                &mut base,
                Ok(prepare_controls(ScanOut::default(), false, clip))
            ),
            ScanOutcome::RetryImage,
        );
        picker.inputs_only = true;
        assert_eq!(
            apply_controls(
                &mut picker,
                &mut base,
                Ok(prepare_controls(ScanOut::default(), true, clip))
            ),
            ScanOutcome::Render
        );
        assert_eq!(picker.info(), "未找到可编辑输入框");
    }

    #[test]
    fn missing_ocr_restores_controls_or_falls_back_to_grid() {
        let mut picker = Picker::new();
        let unavailable = || Err("OCR unavailable".to_string());
        assert_eq!(
            apply_image(&mut picker, &Arc::default(), unavailable()),
            ScanOutcome::Grid
        );
        let base = Arc::new(vec![Hint {
            rect: Rect::wh(4, 4, 20, 20),
            label: "s".to_string(),
            name: "Button".to_string(),
            tile: false,
            screen_text: false,
        }]);
        assert_eq!(
            apply_image(&mut picker, &base, unavailable()),
            ScanOutcome::RestoreControls
        );
        assert!(Arc::ptr_eq(&picker.hints, &base));
    }
}
