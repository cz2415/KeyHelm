//! 设置窗口 (主线程). 托盘菜单里点"设置"打开, 或者跑 `KeyHelm settings`.
//! 改动立刻反映在窗口里的预览上; 点"保存"写进 KeyHelm.ini 并马上生效.
//!
//! 用的全是 user32 自带的老控件 (按钮、输入框、列表框、组合框), 不依赖 comctl32.
//! 窗口在前台的时候钩子不拦按键, 所以在里面打字是正常的打字.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
#[cfg(any(feature = "diagnostics", test))]
use std::path::Path;
use std::sync::Arc;
#[cfg(feature = "diagnostics")]
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETCUEBANNER, EM_SETMARGINS, MEASUREITEMSTRUCT, ODS_COMBOBOXEDIT, ODS_FOCUS, ODS_SELECTED, ODT_COMBOBOX, SetWindowTheme};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetKeyState, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::app::{self, Style, View};
use crate::config::{self, Config, Theme};
use crate::gfx::{self, Canvas, Text};
use crate::keys;
use crate::plugins::screen_search::logic::{self, Hint};
use crate::plugins::remap::{self, Mapping};
use crate::plugins::PluginSettings;
use crate::settings_action::{self as action, Kind, KINDS};
use crate::settings_paint::{self as paint, Button};
use crate::util::{cursor_pos, monitor_work, virtual_screen, Pt, Rect};
use crate::hook;

#[path = "settings_plugins.rs"]
mod plugin_page;

/// 钩子录到了按键：wParam 是原始 VK（usize::MAX 表示取消），lParam 是左右修饰键和 Leader 标记。
pub const WM_REC_DONE: u32 = WM_APP + 11;

// ---- 控件 id ----
const ED_TRIGGER: i32 = 100;
const BT_REC_TRIGGER: i32 = 101;
const ED_LEADER: i32 = 102;
const BT_REC_LEADER: i32 = 103;
const ED_MOVE: i32 = 104;
const BT_REC_MOVE: i32 = 105;
const ED_LAUNCHER: i32 = 106;
const BT_REC_LAUNCHER: i32 = 107;
const ED_WAIT: i32 = 110;
const ED_SPEED: i32 = 120;
const BT_MASK: i32 = 130;
const ED_MASK_A: i32 = 131;
const BT_PILL: i32 = 140;
const ED_PILL_A: i32 = 141;
const BT_TILE: i32 = 144;
const BT_INK: i32 = 150;
const CB_FONT: i32 = 160;
const ED_SIZE: i32 = 170;
const ED_RADIUS: i32 = 180;
const ED_PAD: i32 = 190;
const PV_SAMPLE: i32 = 200;
const LB_MAPS: i32 = 210;
const ED_TRIG: i32 = 211;
const ED_ACT: i32 = 212;
const CK_DOUBLE: i32 = 213;
const BT_MAP_NEW: i32 = 214;
const BT_MAP_DEL: i32 = 215;
const BT_MAP_MENU: i32 = 216;
const BT_REC_TRIG: i32 = 217;
const CK_PASS: i32 = 218;
const ED_SEARCH: i32 = 219;
const ST_MAP_NOTE: i32 = 220;
const ST_MAP_ERR: i32 = 221;
const ST_PATH: i32 = 222;
const CB_LANG: i32 = 225;
const CB_THEME: i32 = 226;
const BT_SAVE: i32 = 230;
const BT_CANCEL: i32 = 231;
const BT_TAB_KEYS: i32 = 240;
const BT_TAB_PLUGINS: i32 = 243;
const BT_BROWSE: i32 = 245;
const BT_SYNTAX: i32 = 246;
const BT_REVERT: i32 = 247;
const BT_CONFLICT: i32 = 248;
const CB_KIND: i32 = 249;
const CB_ACTION: i32 = 250;
const ED_ARGS: i32 = 251;
const ST_EDITOR_TITLE: i32 = 252;
const ST_ACT_LABEL: i32 = 253;
const ST_ARGS_LABEL: i32 = 254;
const ST_MAP_COUNT: i32 = 255;
const ST_CONFIG_ERR: i32 = 256;
const ST_TRIGGER_KEY: i32 = 280;
const ST_MOVE_KEY: i32 = 281;
const ST_LEADER_KEY: i32 = 282;
const ST_LEADER_WAIT: i32 = 283;
const ST_LEADER_WAIT_NOTE: i32 = 284;
const ST_POINTER_SPEED: i32 = 285;
const ST_POINTER_SPEED_NOTE: i32 = 286;
const ST_PLUGIN_CONTROLS: i32 = 287;
const ST_TRIGGER_LABEL: i32 = 288;
const ST_KIND_LABEL: i32 = 289;
const ST_EDITOR_EMPTY: i32 = 290;

/// 数字输入框: 输入框后面跟着 - 和 + 两个按钮 (id + 1, id + 2).
struct Num {
    edit: i32,
    lo: i32,
    hi: i32,
    step: i32,
}

const NUMS: [Num; 7] = [
    Num { edit: ED_WAIT, lo: 0, hi: 500, step: 10 },
    Num { edit: ED_SPEED, lo: 10, hi: 400, step: 10 },
    Num { edit: ED_MASK_A, lo: 0, hi: 100, step: 5 },
    Num { edit: ED_PILL_A, lo: 0, hi: 100, step: 5 },
    Num { edit: ED_SIZE, lo: 6, hi: 48, step: 1 },
    Num { edit: ED_RADIUS, lo: 0, hi: 20, step: 1 },
    Num { edit: ED_PAD, lo: 0, hi: 24, step: 1 },
];

/// 改了就要重新读一遍设置的输入框.
const LIVE: [i32; 12] = [ED_TRIGGER, ED_MOVE, ED_LEADER, ED_LAUNCHER, ED_WAIT, ED_SPEED, ED_MASK_A, ED_PILL_A, CB_FONT, ED_SIZE, ED_RADIUS, ED_PAD];

/// 客户区大小, 96 dpi 下的像素.
const W: i32 = 804;
const H: i32 = 452;
const PAD: i32 = 18;
pub(crate) const TAB_RULE: i32 = 40;
pub(crate) const FOOTER_TOP: i32 = H - 46;
pub(crate) const MAP_DIVIDER: i32 = 417;
const MAP_LIST_WIDTH: i32 = 386;
const MAP_ROW_H: i32 = 28;
const MAP_VISIBLE_ROWS: i32 = 10;
const EDITOR_X: i32 = 430;
const EDITOR_W: i32 = W - PAD - EDITOR_X;
const BROWSE_W: i32 = 78;
const FIELD_H: i32 = 26;
const GENERAL_FIELD_W: i32 = 154;

const SHORTCUTS: usize = 0;
const GENERAL: usize = 1;
const APPEARANCE: usize = 2;
const PLUGINS: usize = 3;
const PAGE_COUNT: usize = 4;
const STATIC_LITERAL_TEXT: u32 = 0x80; // SS_NOPREFIX

const FONTS: [&str; 8] =
    ["Microsoft YaHei UI", "Segoe UI", "Microsoft YaHei", "Consolas", "Cascadia Mono", "SimHei", "Noto Sans SC", "Arial"];

struct Ui {
    font: HFONT,
    small: HFONT,
    heading: HFONT,
    sc: f32,
    brushes: Brushes,
    /// 窗口里现在的值, 还没保存.
    draft: Config,
    /// 插件页即时保存后，用上次已应用的值找到确实变化的通用字段。
    applied_motion: (u32, u32),
    /// 正在给哪个输入框录按键: (输入框, 要不要带修饰键).
    rec: Option<(i32, bool)>,
    /// 随语言切换的控件文字: (控件句柄, 中文, 英文).
    texts: Vec<(isize, &'static str, &'static str)>,
    page: usize,
    building: Option<usize>,
    pages: [Vec<HWND>; PAGE_COUNT],
    rows: Vec<MapRow>,
    editing: Option<usize>,
    kind: Kind,
    dirty: bool,
    filling: bool,
    conflict: Option<usize>,
}

/// 列表行对应的配置下标和显示内容，搜索时只替换可见行。
struct MapRow {
    index: usize,
    trigger: String,
    action: String,
    pass: bool,
    invalid: bool,
}

/// 两种主题各自的窗口底色和输入区画刷。原生输入框要求返回真实 HBRUSH，随窗口释放。
struct Brushes {
    light_window: HBRUSH,
    light_field: HBRUSH,
    dark_window: HBRUSH,
    dark_field: HBRUSH,
}

impl Brushes {
    unsafe fn new() -> Brushes {
        let p = paint::palette;
        Brushes {
            light_window: CreateSolidBrush(p(Theme::Light).background),
            light_field: CreateSolidBrush(p(Theme::Light).field),
            dark_window: CreateSolidBrush(p(Theme::Dark).background),
            dark_field: CreateSolidBrush(p(Theme::Dark).field),
        }
    }

    fn window(&self, theme: Theme) -> HBRUSH {
        if theme.is_dark() { self.dark_window } else { self.light_window }
    }

    fn field(&self, theme: Theme) -> HBRUSH {
        if theme.is_dark() { self.dark_field } else { self.light_field }
    }

    unsafe fn delete(self) {
        for brush in [self.light_window, self.light_field, self.dark_window, self.dark_field] {
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static WIN: Cell<isize> = const { Cell::new(0) };
    static CUST: RefCell<[COLORREF; 16]> = RefCell::new([COLORREF(0xFFFF_FFFF); 16]);
}

fn with_ui<T>(f: impl FnOnce(&mut Ui) -> T) -> Option<T> {
    UI.with(|u| u.borrow_mut().as_mut().map(f))
}

fn win() -> HWND {
    HWND(WIN.get() as *mut c_void)
}

fn instance() -> HINSTANCE {
    unsafe { HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default()) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn ctl(hwnd: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id).unwrap_or_default() }
}

fn text(hwnd: HWND, id: i32) -> String {
    unsafe {
        let h = ctl(hwnd, id);
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let k = GetWindowTextW(h, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..k.min(n)])
    }
}

fn set_text(hwnd: HWND, id: i32, s: &str) {
    let s = wide(s);
    unsafe {
        let _ = SetWindowTextW(ctl(hwnd, id), PCWSTR(s.as_ptr()));
    }
}

fn send(hwnd: HWND, id: i32, msg: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(ctl(hwnd, id), msg, Some(WPARAM(w)), Some(LPARAM(l))).0 as isize }
}

fn checked(hwnd: HWND, id: i32) -> bool {
    send(hwnd, id, BM_GETCHECK, 0, 0) != 0
}

fn set_check(hwnd: HWND, id: i32, on: bool) {
    send(hwnd, id, BM_SETCHECK, on as usize, 0);
}

/// 设置窗口是不是在最前面 (或者在它开出来的对话框里). 这时按键是给它的.
pub fn is_foreground() -> bool {
    let h = win();
    if h.0 as isize == 0 {
        return false;
    }
    unsafe {
        let fg = GetForegroundWindow();
        fg == h || (!fg.is_invalid() && GetAncestor(fg, GA_ROOTOWNER) == h)
    }
}

/// 设置窗口里的按键导航 (Tab 换控件). 返回真表示这条消息已经处理过了.
pub fn translate(msg: &MSG) -> bool {
    let h = win();
    if h.is_invalid() || !(msg.hwnd == h || unsafe { IsChild(h, msg.hwnd) }.as_bool()) {
        return false;
    }
    unsafe {
        if msg.message == WM_KEYDOWN && GetKeyState(0x11) < 0 {
            let page = with_ui(|u| u.page).unwrap_or(SHORTCUTS);
            match msg.wParam.0 {
                0x53 => { save(h); return true; }
                0x4e => {
                    select_page(h, SHORTCUTS);
                    new_map(h);
                    return true;
                }
                0x09 => {
                    let backwards = GetKeyState(0x10) < 0;
                    let page = with_ui(|u| next_page(&u.draft.plugins, page, backwards)).unwrap_or(page);
                    select_page(h, page);
                    let _ = SetFocus(Some(ctl(h, BT_TAB_KEYS + page as i32)));
                    return true;
                }
                _ => {}
            }
        }
        plugin_page::translate(h, msg) || IsDialogMessageW(h, msg).as_bool()
    }
}

/// 开设置窗口. 已经开着就拿到前面来. `offscreen`: 开到屏幕外 (截图用).
pub fn open(offscreen: bool) {
    let _ = open_window(offscreen, false);
}

/// 插件状态变化时刷新同一个窗口，保留表单和未保存的草稿。
pub(crate) fn apply_plugins(cfg: &Config) {
    let hwnd = win();
    if hwnd.is_invalid() { return; }
    unsafe {
        let Some((page, kind, en)) = with_ui(|u| (u.page, u.kind, u.draft.is_en())) else { return };
        let main = primary_value(hwnd, kind, en);
        let args = text(hwnd, ED_ARGS);
        let Some((speed, wait)) = with_ui(|u| {
            let (speed, wait) = u.applied_motion;
            u.applied_motion = (cfg.speed, cfg.leader_wait);
            u.draft.plugins = cfg.plugins.clone();
            u.filling = true;
            let speed = (page == PLUGINS && speed != cfg.speed).then_some(cfg.speed);
            let wait = (page == PLUGINS && wait != cfg.leader_wait).then_some(cfg.leader_wait);
            if let Some(value) = speed { u.draft.speed = value; }
            if let Some(value) = wait { u.draft.leader_wait = value; }
            (speed, wait)
        }) else { return };
        if let Some(value) = speed { set_text(hwnd, ED_SPEED, &value.to_string()); }
        if let Some(value) = wait { set_text(hwnd, ED_WAIT, &value.to_string()); }
        let (next, selection) = with_ui(|u| {
            let selection = u.editing.filter(|&index| !u.dirty && !binding_available(&u.draft, index))
                .map(|_| (0..u.draft.maps.len()).find(|&index| binding_available(&u.draft, index)));
            if !u.dirty && u.editing.is_none() && !kind_available(&u.draft.plugins, u.kind) {
                u.kind = default_kind(&u.draft.plugins);
            }
            (u.kind, selection)
        }).unwrap_or((kind, None));
        fill_kind_labels(hwnd, en);
        if let Some(index) = selection { load_editor(hwnd, index); }
        else if next == kind { put_action(hwnd, kind, &main, &args, en); }
        else { put_action(hwnd, next, "", "", en); }
        with_ui(|u| u.filling = false);
        let recording_disabled = with_ui(|u| u.rec.is_some_and(|(target, _)| {
            match target {
                ED_TRIGGER => !u.draft.plugins.active("screen_search"),
                ED_MOVE => !u.draft.plugins.mouse_enabled(),
                ED_LEADER => !u.draft.plugins.remap_enabled(),
                ED_TRIG => !editor_available(u),
                _ => false,
            }
        })).unwrap_or(false);
        if recording_disabled { cancel_rec(hwnd); }
        refresh_general(hwnd);
        refresh_list(hwnd);
        update_form(hwnd);
        collect(hwnd);
        if !page_available(&cfg.plugins, page) {
            // 在当前页失效时返回插件管理，原页草稿和控件仍留在窗口内。
            select_page(hwnd, PLUGINS);
            if GetForegroundWindow() == hwnd { let _ = SetFocus(Some(ctl(hwnd, BT_TAB_PLUGINS))); }
        } else {
            refresh_tabs(hwnd);
            if page == PLUGINS { plugin_page::refresh(hwnd); }
        }
    }
}

/// 双击启动时直接给出界面。空宿主首次从插件页开始，已有窗口保留当前页。
pub(crate) fn open_entry() {
    if !open_window(false, true) {
        let en = hook::shared().is_some_and(|shared| shared.cfg.lock().unwrap().is_en());
        show_start_error(keys::tr(en, "无法打开 KeyHelm 设置窗口。", "Could not open the KeyHelm settings window."));
    }
}

pub(crate) fn show_start_error(message: &str) {
    let message = wide(message);
    unsafe { MessageBoxW(None, PCWSTR(message.as_ptr()), w!("KeyHelm"), MB_ICONERROR | MB_OK); }
}

fn open_window(offscreen: bool, from_entry: bool) -> bool {
    let h = win();
    if h.0 as isize != 0 {
        if !offscreen {
            unsafe {
                let _ = ShowWindow(h, SW_RESTORE);
                if !SetForegroundWindow(h).as_bool() { let _ = FlashWindow(h, true); }
            }
        }
        return true;
    }
    let Some(shared) = hook::shared() else { return false };
    let draft = shared.cfg.lock().unwrap().as_ref().clone();
    let plugins_page = from_entry && crate::plugins::OFFICIAL.iter().all(|plugin| !draft.plugins.active(plugin.id));
    unsafe {
        let Some(hwnd) = create(draft, offscreen) else { return false };
        if plugins_page { select_page(hwnd, PLUGINS); }
    }
    true
}

/// `KeyHelm settings-shot`: 把设置窗口开到屏幕外, 截一张图存下来, 马上关掉. 不抢焦点.
#[cfg(feature = "diagnostics")]
pub fn screenshot(path: &Path) -> Result<String, String> {
    open(true);
    let h = win();
    if h.0 as isize == 0 {
        return Err("the settings window could not be created".to_string());
    }
    // 控件要处理完一批消息才画得全
    let end = Instant::now() + Duration::from_millis(400);
    while Instant::now() < end {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                let _ = DispatchMessageW(&m);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let out = capture_window(h, path);
    let _ = unsafe { DestroyWindow(h) };
    out
}

/// 让窗口和子控件将当前页面绘到离屏位图。
#[cfg(any(feature = "diagnostics", test))]
fn capture_window(h: HWND, path: &Path) -> Result<String, String> {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let mut cv = Canvas::new(r.right - r.left, r.bottom - r.top).ok_or("screen capture failed")?;
        let _ = SendMessageW(
            h, WM_PRINT, Some(WPARAM(cv.hdc().0 as usize)),
            Some(LPARAM((PRF_NONCLIENT | PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize)),
        );
        let _ = GdiFlush();
        let (w, h2) = (cv.w, cv.h);
        for p in cv.px().iter_mut() {
            *p |= 0xFF00_0000;
        }
        gfx::write_png(path, w, h2, cv.px()).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(format!("the settings window in {}", path.display()))
    }
}

unsafe fn create(draft: Config, offscreen: bool) -> Option<HWND> {
    let inst = instance();
    let sc = GetDpiForSystem() as f32 / 96.0;
    let font = ui_font(100, false)?;
    let small = ui_font(91, false)?;
    let heading = ui_font(126, true)?;
    static REG: std::sync::Once = std::sync::Once::new();
    REG.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hIcon: crate::tray::icon(32).unwrap_or_default(),
            hIconSm: crate::tray::icon(16).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hInstance: inst,
            lpszClassName: w!("KeyHelm_settings"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(preview_proc),
            hInstance: inst,
            lpszClassName: w!("KeyHelm_preview"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
    let en = draft.is_en();
    let (cw, ch) = ((W as f32 * sc).round() as i32, (H as f32 * sc).round() as i32);
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT,
        w!("KeyHelm_settings"),
        if en { w!("KeyHelm Settings") } else { w!("KeyHelm 设置") },
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
        0,
        0,
        cw,
        ch,
        None,
        None,
        Some(inst),
        None,
    )
    .ok()?;
    WIN.with(|w| w.set(hwnd.0 as isize));
    UI.with(|u| *u.borrow_mut() = Some(Ui {
        applied_motion: (draft.speed, draft.leader_wait),
        font, small, heading, sc, brushes: Brushes::new(), draft, rec: None, texts: Vec::new(), page: SHORTCUTS,
        building: None, pages: Default::default(), rows: Vec::new(), editing: None,
        kind: Kind::Keys, dirty: false, filling: false, conflict: None,
    }));
    build(hwnd, en);
    fill(hwnd);
    collect(hwnd);
    for id in [CB_LANG, CB_THEME, CB_FONT, CB_KIND, CB_ACTION] {
        let c = ctl(hwnd, id);
        if !c.0.is_null() {
            let _ = SetWindowSubclass(c, Some(combo_proc), 1, 0);
        }
    }
    apply_theme(hwnd, with_ui(|u| u.draft.theme).unwrap_or_default());
    select_page(hwnd, SHORTCUTS);
    // 客户区调成 cw × ch, 放在指针所在屏幕的工作区中间 (或者屏幕外)
    let (mut r, mut c) = (RECT::default(), RECT::default());
    let _ = GetWindowRect(hwnd, &mut r);
    let _ = GetClientRect(hwnd, &mut c);
    let (ww, wh) = (cw + r.right - r.left - c.right, ch + r.bottom - r.top - c.bottom);
    let work = monitor_work(cursor_pos().unwrap_or_default());
    let (x, y) = if offscreen {
        (virtual_screen().r + 200, work.t)
    } else {
        (work.l + (work.w() - ww).max(0) / 2, work.t + (work.h() - wh).max(0) / 2)
    };
    let _ = SetWindowPos(hwnd, None, x, y, ww, wh.min(work.h()), SWP_NOZORDER | SWP_NOACTIVATE);
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    if !offscreen {
        if !SetForegroundWindow(hwnd).as_bool() { let _ = FlashWindow(hwnd, true); }
    }
    Some(hwnd)
}

/// 系统的界面字体 (百分之 `size` 大小).
unsafe fn ui_font(size: i32, title: bool) -> Option<HFONT> {
    let mut m = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
    SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, m.cbSize, Some(&mut m as *mut _ as *mut c_void), Default::default()).ok()?;
    let mut lf = m.lfMessageFont;
    lf.lfHeight = (lf.lfHeight as i64 * size as i64 / 100) as i32;
    if title {
        lf.lfWeight = FW_SEMIBOLD.0 as i32;
    }
    let f = CreateFontIndirectW(&lf);
    (!f.is_invalid()).then_some(f)
}

unsafe fn add(hwnd: HWND, class: PCWSTR, s: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, w: i32, h: i32, small: bool) -> HWND {
    let (sc, font) = with_ui(|u| (u.sc, if small { u.small } else { u.font })).unwrap_or((1.0, HFONT::default()));
    let t = wide(s);
    let px = |v: i32| (v as f32 * sc).round() as i32;
    let h = CreateWindowExW(
        WINDOW_EX_STYLE(ex),
        class,
        PCWSTR(t.as_ptr()),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
        px(x),
        px(y),
        px(w),
        px(h),
        Some(hwnd),
        Some(HMENU(id as isize as *mut c_void)),
        Some(instance()),
        None,
    )
    .unwrap_or_default();
    let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    with_ui(|u| {
        if let Some(page) = u.building {
            u.pages[page].push(h);
        }
    });
    h
}

fn bind(h: HWND, zh: &'static str, en: &'static str) {
    with_ui(|u| u.texts.push((h.0 as isize, zh, en)));
}

unsafe fn label(hwnd: HWND, x: i32, y: i32, w: i32, s: &str) -> HWND {
    add(hwnd, w!("STATIC"), s, 0, 0, 0, x, y, w, 20, false)
}

unsafe fn label_t(hwnd: HWND, x: i32, y: i32, w: i32, en: bool, zh: &'static str, eng: &'static str) {
    label_id(hwnd, 0, x, y, w, en, (zh, eng));
}

/// 带 ID 的标题可随插件状态移动和隐藏。
unsafe fn label_id(hwnd: HWND, id: i32, x: i32, y: i32, w: i32, en: bool, names: (&'static str, &'static str)) {
    let (zh, eng) = names;
    let h = if id == 0 { label(hwnd, x, y, w, keys::tr(en, zh, eng)) }
        else { add(hwnd, w!("STATIC"), keys::tr(en, zh, eng), 0, 0, id, x, y, w, 20, false) };
    bind(h, zh, eng);
}

/// 创建保留键盘焦点的自绘按钮，外观跟随主题。
unsafe fn button_t(hwnd: HWND, en: bool, zh: &'static str, eng: &'static str, id: i32, x: i32, y: i32, w: i32) {
    let c = add(hwnd, w!("BUTTON"), keys::tr(en, zh, eng), WS_TABSTOP.0 | BS_OWNERDRAW as u32, 0, id, x, y, w, FIELD_H, false);
    bind(c, zh, eng);
}

/// 自绘按钮沿用 Windows 的点击、焦点和键盘行为。
unsafe fn soft_button(hwnd: HWND, en: bool, id: i32, spec: (&'static str, &'static str), r: Rect) {
    let c = add(hwnd, w!("BUTTON"), keys::tr(en, spec.0, spec.1), WS_TABSTOP.0 | BS_OWNERDRAW as u32, 0,
        id, r.l, r.t, r.w(), r.h(), false);
    bind(c, spec.0, spec.1);
}

unsafe fn heading(hwnd: HWND, id: i32, s: &str, x: i32, y: i32, w: i32) -> HWND {
    let h = add(hwnd, w!("STATIC"), s, STATIC_LITERAL_TEXT, 0, id, x, y, w, 25, false);
    let font = with_ui(|u| u.heading).unwrap_or_default();
    let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    h
}

unsafe fn edit(hwnd: HWND, id: i32, x: i32, y: i32, w: i32) {
    let align = if matches!(id, ED_LAUNCHER | ED_TRIGGER | ED_MOVE | ED_LEADER | ED_TRIG) { ES_CENTER } else { ES_LEFT };
    edit_field(hwnd, id, x, y, w, ES_AUTOHSCROLL | align);
}

/// 创建单行字段，文字和光标仍交给原生 EDIT。
unsafe fn edit_field(hwnd: HWND, id: i32, x: i32, y: i32, w: i32, style: i32) {
    let h = add(hwnd, w!("EDIT"), "", WS_TABSTOP.0 | style as u32, 0, id, x, y, w, FIELD_H, false);
    let pad = with_ui(|u| (6.0 * u.sc).round() as isize).unwrap_or(6);
    let _ = SendMessageW(h, EM_SETMARGINS, Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)), Some(LPARAM(pad | (pad << 16))));
    let dc = GetDC(Some(h));
    if dc.is_invalid() { return; }
    let font = SendMessageW(h, WM_GETFONT, None, None).0;
    let old = SelectObject(dc, HGDIOBJ(font as *mut c_void));
    let mut metrics = TEXTMETRICW::default();
    let measured = GetTextMetricsW(dc, &mut metrics).as_bool();
    let _ = SelectObject(dc, old);
    ReleaseDC(Some(h), dc);
    if measured && SetWindowSubclass(h, Some(edit_field_proc), 1, metrics.tmHeight as usize).as_bool() {
        let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

/// 单行 EDIT 从客户区顶部画文字，因此将一行高的客户区放在外框中央。
unsafe extern "system" fn edit_field_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, line: usize) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            // 两种 wParam 形式的第一项都是待调整的 RECT。
            let r = &mut *(lp.0 as *mut RECT);
            let spare = (r.bottom - r.top - line as i32).max(0);
            r.top += spare / 2;
            r.bottom -= spare - spare / 2;
            r.left += 1;
            r.right = (r.right - 1).max(r.left);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_NCPAINT => {
            let dc = GetWindowDC(Some(hwnd));
            if !dc.is_invalid() {
                paint_edit_frame(hwnd, dc);
                ReleaseDC(Some(hwnd), dc);
            }
            LRESULT(0)
        }
        WM_PRINT => {
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            if lp.0 & PRF_NONCLIENT as isize != 0 {
                paint_edit_frame(hwnd, HDC(wp.0 as *mut c_void));
            }
            result
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

/// 补齐原生客户区外的留白和边线，屏幕与离屏预览共用同一套颜色。
unsafe fn paint_edit_frame(hwnd: HWND, dc: HDC) {
    let (mut outer, mut client, mut origin) = (RECT::default(), RECT::default(), Default::default());
    if GetWindowRect(hwnd, &mut outer).is_err() || GetClientRect(hwnd, &mut client).is_err()
        || !ClientToScreen(hwnd, &mut origin).as_bool() { return; }
    let (x, y) = (origin.x - outer.left, origin.y - outer.top);
    let bounds = RECT { right: outer.right - outer.left, bottom: outer.bottom - outer.top, ..RECT::default() };
    let palette = paint::palette(with_ui(|u| u.draft.theme).unwrap_or_default());
    let saved = SaveDC(dc);
    if saved == 0 { return; }
    let _ = ExcludeClipRect(dc, x, y, x + client.right, y + client.bottom);
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    let _ = SetDCBrushColor(dc, palette.field);
    let _ = FillRect(dc, &bounds, brush);
    let _ = SetDCBrushColor(dc, palette.border);
    let _ = FrameRect(dc, &bounds, brush);
    let _ = RestoreDC(dc, saved);
}

/// 调整收起时的选择区高度，展开列表沿用原生窗口尺寸。
unsafe fn combo(hwnd: HWND, id: i32, x: i32, y: i32, w: i32, editable: bool) {
    // 自绘条目让下拉列表和收起后的文本区都跟随主题; 颜色由 draw_combo_item 填充。
    let kind = if editable { CBS_DROPDOWN | CBS_AUTOHSCROLL } else { CBS_DROPDOWNLIST };
    let style = kind | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS;
    let h = add(hwnd, w!("COMBOBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | style as u32, 0, id, x, y, w, 220, false);
    let mut r = RECT::default();
    let item = SendMessageW(h, CB_GETITEMHEIGHT, Some(WPARAM(usize::MAX)), None).0;
    if item >= 0 && GetWindowRect(h, &mut r).is_ok() {
        let target = with_ui(|u| (FIELD_H as f32 * u.sc).round() as i32).unwrap_or(FIELD_H);
        let frame = r.bottom - r.top - item as i32;
        let _ = SendMessageW(h, CB_SETITEMHEIGHT, Some(WPARAM(usize::MAX)), Some(LPARAM((target - frame).max(1) as isize)));
    }
}

/// 自绘下拉框的条目和收起后的选中文本。列表里选中的一项用强调色，其余用输入区底色。
unsafe fn draw_combo_item(d: &DRAWITEMSTRUCT) {
    let (dc, r) = (d.hDC, d.rcItem);
    let Some((font, sc, palette)) = with_ui(|u| (u.font, u.sc, paint::palette(u.draft.theme))) else { return };
    // 重建列表时 Win32 会要求绘制没有选中项的空字段。
    let len = if d.itemID == u32::MAX { 0 } else {
        SendMessageW(d.hwndItem, CB_GETLBTEXTLEN, Some(WPARAM(d.itemID as usize)), Some(LPARAM(0))).0
    };
    let mut label = String::new();
    if len > 0 {
        let mut buf = vec![0u16; len as usize + 1];
        let copied = SendMessageW(d.hwndItem, CB_GETLBTEXT, Some(WPARAM(d.itemID as usize)), Some(LPARAM(buf.as_mut_ptr() as isize))).0;
        if copied > 0 {
            label = String::from_utf16_lossy(&buf[..(copied as usize).min(buf.len())]);
        }
    }
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    let closed = d.itemState.0 & ODS_COMBOBOXEDIT.0 != 0;
    let (bg, fg) = if selected && !closed { (palette.accent, palette.on_accent) } else { (palette.field, palette.ink) };
    let saved = SaveDC(dc);
    let _ = SetDCBrushColor(dc, bg);
    let _ = FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
    let _ = SelectObject(dc, HGDIOBJ(font.0));
    let pad = (8.0 * sc).round() as i32;
    let centered = closed && matches!(d.CtlID as i32, CB_LANG | CB_THEME);
    let mut text_rect = RECT { left: r.left + pad, right: r.right - if centered { pad } else { pad / 2 }, ..r };
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, fg);
    let mut w: Vec<u16> = label.encode_utf16().collect();
    let align = if centered { DT_CENTER } else { DT_LEFT };
    let _ = DrawTextW(dc, &mut w, &mut text_rect, align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
    let _ = RestoreDC(dc, saved);
}

/// 深色下组合框的原生边框和下拉按钮仍是浅色立体边，这里在组合框自绘后统一盖上
/// 一圈主题边框、箭头区的输入区底色和向下箭头。浅色保持系统原样。
unsafe fn paint_combo_arrow(hwnd: HWND, dc: HDC) {
    let theme = with_ui(|u| u.draft.theme).unwrap_or_default();
    if !theme.is_dark() {
        return;
    }
    let p = paint::palette(theme);
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    let sc = with_ui(|u| u.sc).unwrap_or(1.0);
    let edge = ((2.0 * sc).round() as i32).max(2);
    let arrow = GetSystemMetrics(SM_CXVSCROLL).max(12);
    if r.right - r.left <= arrow + edge * 2 || r.bottom - r.top <= edge * 2 {
        return;
    }
    let saved = SaveDC(dc);
    if saved == 0 { return; }
    let bottom = r.bottom - edge;
    let right = r.right - edge;
    let left = (right - arrow - 2).max(r.left + edge);
    // 四个边框条覆盖原生浅色立体边。
    let _ = SetDCBrushColor(dc, p.border);
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    let _ = FillRect(dc, &RECT { left: r.left, top: r.top, right: r.right, bottom: r.top + edge }, brush);
    let _ = FillRect(dc, &RECT { left: r.left, top: bottom, right: r.right, bottom: r.bottom }, brush);
    let _ = FillRect(dc, &RECT { left: r.left, top: r.top, right: r.left + edge, bottom: r.bottom }, brush);
    let _ = FillRect(dc, &RECT { left: right, top: r.top, right: r.right, bottom: r.bottom }, brush);
    // 箭头区: 输入区底色盖住原生按钮高光, 再画向下折线。
    let area = RECT { left, top: r.top + edge, right, bottom };
    let _ = SetDCBrushColor(dc, p.field);
    let _ = FillRect(dc, &area, brush);
    let _ = SelectObject(dc, GetStockObject(DC_PEN));
    let _ = SetDCPenColor(dc, p.muted);
    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let s = (arrow as f32 * 0.17).round().max(3.0) as i32;
    let _ = MoveToEx(dc, cx - s, cy - s / 2, None);
    let _ = LineTo(dc, cx, cy + s / 2 + 1);
    let _ = LineTo(dc, cx + s + 1, cy - s / 2);
    let _ = RestoreDC(dc, saved);
}

/// 自绘下拉框收到给内部编辑框/列表的配色通知时套用主题画刷。
unsafe extern "system" fn combo_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_PAINT {
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        let dc = GetDC(Some(hwnd));
        if !dc.is_invalid() {
            paint_combo_arrow(hwnd, dc);
            ReleaseDC(Some(hwnd), dc);
        }
        return result;
    }
    if msg == WM_PRINT && lp.0 & PRF_CLIENT as isize != 0 {
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        paint_combo_arrow(hwnd, HDC(wp.0 as *mut c_void));
        return result;
    }
    if matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC) {
        let dc = HDC(wp.0 as *mut c_void);
        let Some((theme, brush)) = with_ui(|u| {
            let theme = u.draft.theme;
            (theme, if msg == WM_CTLCOLORSTATIC { u.brushes.window(theme) } else { u.brushes.field(theme) })
        }) else {
            return DefSubclassProc(hwnd, msg, wp, lp);
        };
        let p = paint::palette(theme);
        let _ = SetBkMode(dc, if msg == WM_CTLCOLORSTATIC { TRANSPARENT } else { OPAQUE });
        let _ = SetTextColor(dc, p.ink);
        let _ = SetBkColor(dc, p.field);
        return LRESULT(brush.0 as isize);
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// 创建数字输入框和等高的步进按钮。
unsafe fn num(hwnd: HWND, id: i32, x: i32, y: i32, w: i32) {
    edit_field(hwnd, id, x, y, w, ES_NUMBER | ES_CENTER);
    add(hwnd, w!("BUTTON"), "−", WS_TABSTOP.0 | BS_OWNERDRAW as u32, 0, id + 1, x + w + 5, y, 24, FIELD_H, false);
    add(hwnd, w!("BUTTON"), "+", WS_TABSTOP.0 | BS_OWNERDRAW as u32, 0, id + 2, x + w + 33, y, 24, FIELD_H, false);
}

unsafe fn color(hwnd: HWND, id: i32, x: i32, y: i32, w: i32) {
    add(hwnd, w!("BUTTON"), "", WS_TABSTOP.0 | BS_OWNERDRAW as u32, 0, id, x, y, w, 26, false);
}

unsafe fn small_text(hwnd: HWND, id: i32, x: i32, y: i32, w: i32, h: i32) -> HWND {
    add(hwnd, w!("STATIC"), "", STATIC_LITERAL_TEXT, 0, id, x, y, w, h, true)
}

unsafe fn build(hwnd: HWND, en: bool) {
    for (i, spec) in [("快捷键", "Shortcuts"), ("基本控制", "Controls"), ("标签外观", "Label appearance"), ("插件", "Plugins")].into_iter().enumerate() {
        soft_button(hwnd, en, BT_TAB_KEYS + i as i32, spec, Rect::wh(PAD + i as i32 * 118, 4, 112, TAB_RULE - 4));
    }
    for (page, build_page) in [
        (SHORTCUTS, build_shortcuts as unsafe fn(HWND, bool)),
        (GENERAL, build_general),
        (APPEARANCE, build_appearance),
        (PLUGINS, plugin_page::build),
    ] {
        with_ui(|u| u.building = Some(page));
        build_page(hwnd, en);
    }
    with_ui(|u| u.building = None);
    let y = FOOTER_TOP + 8;
    let save_x = W - PAD - 100;
    small_text(hwnd, ST_CONFIG_ERR, PAD, y, save_x - PAD - 112, 30);
    soft_button(hwnd, en, BT_CANCEL, ("取消", "Cancel"), Rect::wh(save_x - 98, y, 90, 28));
    soft_button(hwnd, en, BT_SAVE, ("保存设置", "Save settings"), Rect::wh(save_x, y, 100, 28));
}

/// 快捷键页。左边查找和选择，右边编辑当前条目。
unsafe fn build_shortcuts(hwnd: HWND, en: bool) {
    let list_y = 103;
    let list_h = MAP_ROW_H * MAP_VISIBLE_ROWS;
    let right = EDITOR_X + EDITOR_W;
    edit(hwnd, ED_SEARCH, PAD, 54, 252);
    soft_button(hwnd, en, BT_MAP_NEW, ("＋ 新建", "+ New"), Rect::wh(278, 54, 78, FIELD_H));
    soft_button(hwnd, en, BT_MAP_MENU, ("更多", "More"), Rect::wh(364, 54, 40, FIELD_H));
    let header = small_text(hwnd, 0, PAD + 10, 86, paint::TRIGGER_COLUMN - 10, 17);
    bind(header, "触发键", "Trigger");
    let header = small_text(hwnd, 0, PAD + paint::TRIGGER_COLUMN, 86, MAP_LIST_WIDTH - paint::TRIGGER_COLUMN, 17);
    bind(header, "动作", "Action");
    add(hwnd, w!("LISTBOX"), "", WS_TABSTOP.0 | WS_VSCROLL.0 | LBS_NOTIFY as u32 |
        LBS_OWNERDRAWFIXED as u32 | LBS_HASSTRINGS as u32 | LBS_NOINTEGRALHEIGHT as u32,
        0, LB_MAPS, PAD, list_y, MAP_LIST_WIDTH, list_h, false);
    let height = with_ui(|u| (MAP_ROW_H as f32 * u.sc).round() as isize).unwrap_or(MAP_ROW_H as isize);
    send(hwnd, LB_MAPS, LB_SETITEMHEIGHT, 0, height);
    small_text(hwnd, ST_MAP_COUNT, PAD, list_y + list_h + 4, MAP_LIST_WIDTH, 17);

    heading(hwnd, ST_EDITOR_TITLE, "", EDITOR_X, 54, 164);
    soft_button(hwnd, en, BT_REVERT, ("撤销编辑", "Revert edit"), Rect::wh(right - 180, 54, 86, 25));
    soft_button(hwnd, en, BT_MAP_DEL, ("删除", "Delete"), Rect::wh(right - 86, 54, 86, 25));
    label_id(hwnd, ST_TRIGGER_LABEL, EDITOR_X, 85, EDITOR_W, en, ("触发组合", "Trigger"));
    edit(hwnd, ED_TRIG, EDITOR_X, 105, EDITOR_W - 98);
    button_t(hwnd, en, "录制", "Record", BT_REC_TRIG, right - 90, 105, 90);
    for (id, r, zh, eng) in [
        (CK_DOUBLE, Rect::wh(EDITOR_X, 138, 129, 22), "连按两次", "Double tap"),
        (CK_PASS, Rect::wh(EDITOR_X + 136, 138, EDITOR_W - 136, 22), "放行原键", "Pass key through"),
    ] {
        let c = add(hwnd, w!("BUTTON"), keys::tr(en, zh, eng), WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
            0, id, r.l, r.t, r.w(), r.h(), false);
        bind(c, zh, eng);
    }
    small_text(hwnd, ST_MAP_NOTE, EDITOR_X, 164, EDITOR_W, 30);
    label_id(hwnd, ST_KIND_LABEL, EDITOR_X, 199, 168, en, ("动作类型", "Action type"));
    soft_button(hwnd, en, BT_SYNTAX, ("编辑语法", "Edit syntax"), Rect::wh(right - 104, 194, 104, 25));
    combo(hwnd, CB_KIND, EDITOR_X, 223, EDITOR_W, false);
    small_text(hwnd, ST_ACT_LABEL, EDITOR_X, 252, EDITOR_W, 19);
    edit(hwnd, ED_ACT, EDITOR_X, 272, EDITOR_W);
    combo(hwnd, CB_ACTION, EDITOR_X, 272, EDITOR_W, true);
    button_t(hwnd, en, "浏览…", "Browse…", BT_BROWSE, right - BROWSE_W, 272, BROWSE_W);
    small_text(hwnd, ST_ARGS_LABEL, EDITOR_X, 304, EDITOR_W, 19);
    edit(hwnd, ED_ARGS, EDITOR_X, 324, EDITOR_W);
    small_text(hwnd, ST_MAP_ERR, EDITOR_X, 358, EDITOR_W, 38);
    small_text(hwnd, ST_EDITOR_EMPTY, EDITOR_X, 87, EDITOR_W, 60);
    soft_button(hwnd, en, BT_CONFLICT, ("编辑已有快捷键", "Edit existing shortcut"), Rect::wh(right - 156, 363, 156, 25));
    fill_kind_labels(hwnd, en);
}

/// 基本控制使用一致的标题、输入区和辅助说明。
unsafe fn build_general(hwnd: HWND, en: bool) {
    let h = heading(hwnd, 0, keys::tr(en, "基本设置", "General settings"), PAD, 54, 250);
    bind(h, "基本设置", "General settings");
    label_t(hwnd, PAD, 90, 138, en, "启动器快捷键", "Launcher shortcut");
    edit(hwnd, ED_LAUNCHER, 164, 86, GENERAL_FIELD_W);
    button_t(hwnd, en, "录制", "Record", BT_REC_LAUNCHER, 326, 86, 82);
    label_t(hwnd, EDITOR_X, 90, EDITOR_W, en, "纯修饰键全部松开时触发 · 填 none 关闭", "Release all modifiers to trigger · enter none to disable");
    label_t(hwnd, PAD, 134, 138, en, "界面语言", "Language");
    combo(hwnd, CB_LANG, 164, 129, GENERAL_FIELD_W, false);
    for l in ["中文", "English"] {
        let s = wide(l);
        send(hwnd, CB_LANG, CB_ADDSTRING, 0, s.as_ptr() as isize);
    }
    label_t(hwnd, 346, 134, 56, en, "主题", "Theme");
    combo(hwnd, CB_THEME, 402, 129, GENERAL_FIELD_W, false);

    let h = heading(hwnd, ST_PLUGIN_CONTROLS, keys::tr(en, "插件控制", "Plugin controls"), PAD, 169, 250);
    bind(h, "插件控制", "Plugin controls");
    for (label, id, record, names) in [
        (ST_TRIGGER_KEY, ED_TRIGGER, BT_REC_TRIGGER, ("标签模式触发键", "Label mode trigger")),
        (ST_MOVE_KEY, ED_MOVE, BT_REC_MOVE, ("按住移动键", "Hold to move")),
        (ST_LEADER_KEY, ED_LEADER, BT_REC_LEADER, ("Leader 键", "Leader key")),
    ] {
        label_id(hwnd, label, PAD, 203, 138, en, names);
        edit(hwnd, id, 164, 199, GENERAL_FIELD_W);
        button_t(hwnd, en, "录制", "Record", record, 326, 199, 82);
    }
    label_id(hwnd, ST_LEADER_WAIT, PAD, 203, 138, en, ("Leader 按住时长", "Leader delay"));
    num(hwnd, ED_WAIT, 164, 199, 62);
    label_id(hwnd, ST_LEADER_WAIT_NOTE, 292, 203, 430, en, ("毫秒 · 0 表示立即响应", "ms · 0 responds immediately"));
    label_id(hwnd, ST_POINTER_SPEED, PAD, 203, 138, en, ("指针移动速度", "Pointer speed"));
    num(hwnd, ED_SPEED, 164, 199, 62);
    label_id(hwnd, ST_POINTER_SPEED_NOTE, 292, 203, 460, en, ("% · 100 为原速", "% · 100 is the default"));
    small_text(hwnd, ST_PATH, PAD, 373, W - 2 * PAD, 20);
}

/// 根据实际加载的插件排布基本控制，保留隐藏控件里的草稿。
unsafe fn refresh_general(hwnd: HWND) {
    let Some((GENERAL, sc, screen, mouse, remap)) = with_ui(|u| {
        let plugins = &u.draft.plugins;
        (u.page, u.sc, plugins.active("screen_search"), plugins.mouse_enabled(), plugins.remap_enabled())
    }) else { return };
    let rows: [(bool, &[(i32, i32, i32)]); 5] = [
        (screen, &[(ST_TRIGGER_KEY, PAD, 4), (ED_TRIGGER, 164, 0), (BT_REC_TRIGGER, 326, 0)]),
        (mouse, &[(ST_MOVE_KEY, PAD, 4), (ED_MOVE, 164, 0), (BT_REC_MOVE, 326, 0)]),
        (mouse, &[(ST_POINTER_SPEED, PAD, 4), (ED_SPEED, 164, 0), (ED_SPEED + 1, 231, 0),
            (ED_SPEED + 2, 259, 0), (ST_POINTER_SPEED_NOTE, 292, 4)]),
        (remap, &[(ST_LEADER_KEY, PAD, 4), (ED_LEADER, 164, 0), (BT_REC_LEADER, 326, 0)]),
        (remap, &[(ST_LEADER_WAIT, PAD, 4), (ED_WAIT, 164, 0), (ED_WAIT + 1, 231, 0),
            (ED_WAIT + 2, 259, 0), (ST_LEADER_WAIT_NOTE, 292, 4)]),
    ];
    let px = |value: i32| (value as f32 * sc).round() as i32;
    let mut y = 199;
    control_visible(hwnd, ST_PLUGIN_CONTROLS, screen || mouse || remap);
    for (active, fields) in rows {
        for &(id, x, offset) in fields {
            if active {
                let _ = SetWindowPos(ctl(hwnd, id), None, px(x), px(y + offset), 0, 0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            control_visible(hwnd, id, active);
        }
        if active { y += 34; }
    }
}

/// 主题下拉的选项跟着界面语言走，保留当前选中的主题。
unsafe fn fill_theme_items(hwnd: HWND, en: bool) {
    let theme = with_ui(|u| u.draft.theme).unwrap_or_default();
    send(hwnd, CB_THEME, CB_RESETCONTENT, 0, 0);
    for label in [keys::tr(en, "浅色", "Light"), keys::tr(en, "深色", "Dark")] {
        let s = wide(label);
        send(hwnd, CB_THEME, CB_ADDSTRING, 0, s.as_ptr() as isize);
    }
    send(hwnd, CB_THEME, CB_SETCURSEL, usize::from(theme.is_dark()), 0);
}

/// 把主题立即应用到已创建的设置窗口：深色标题栏、原生控件主题与整窗重绘。
unsafe fn apply_theme(hwnd: HWND, theme: Theme) {
    // DWM 的开关是 4 字节 BOOL; 较老的系统不认识这个属性会直接忽略.
    let dark: i32 = i32::from(theme.is_dark());
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const i32 as *const c_void,
        size_of::<i32>() as u32,
    );
    let mut controls: Vec<HWND> = with_ui(|u| u.pages.iter().flatten().copied().collect()).unwrap_or_default();
    controls.extend([ctl(hwnd, ST_CONFIG_ERR), ctl(hwnd, BT_CANCEL), ctl(hwnd, BT_SAVE)]);
    for control in controls {
        if control.0.is_null() {
            continue;
        }
        let mut class = [0u16; 16];
        let n = GetClassNameW(control, &mut class).max(0) as usize;
        let class_name = String::from_utf16_lossy(&class[..n]);
        // 组合框在深色下关掉视觉样式, 否则边框是一圈亮边; 箭头由 combo_proc 自绘.
        // 浅色恢复默认系统主题, 其他控件深色时切到暗色滚动条/边框.
        let (sub_app, sub_id) = if theme.is_dark() {
            if class_name.eq_ignore_ascii_case("combobox") { (w!(""), w!("")) } else { (w!("DarkMode_Explorer"), PCWSTR::null()) }
        } else {
            (PCWSTR::null(), PCWSTR::null())
        };
        let _ = SetWindowTheme(control, sub_app, sub_id);
    }
    let _ = RedrawWindow(Some(hwnd), None, None, RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME);
}

/// 外观参数保持左侧实时编辑，右侧使用现有渲染器预览。
unsafe fn build_appearance(hwnd: HWND, en: bool) {
    let h = heading(hwnd, 0, keys::tr(en, "颜色与字体", "Colors and type"), PAD, 54, 315);
    bind(h, "颜色与字体", "Colors and type");
    for (y, id, zh, eng) in [
        (90, BT_MASK, "遮罩颜色", "Mask color"),
        (125, BT_PILL, "标签底色", "Label background"),
        (160, BT_INK, "文字颜色", "Text color"),
        (195, BT_TILE, "文字格底色", "Text cell color"),
    ] {
        label_t(hwnd, PAD, y + 4, 110, en, zh, eng);
        color(hwnd, id, 132, y, 80);
    }
    for (y, id) in [(90, ED_MASK_A), (125, ED_PILL_A)] {
        num(hwnd, id, 221, y, 42);
        label(hwnd, 327, y + 4, 22, "%");
    }
    label_t(hwnd, PAD, 234, 110, en, "字体", "Font");
    combo(hwnd, CB_FONT, 132, 230, 188, true);
    for f in FONTS {
        let s = wide(f);
        send(hwnd, CB_FONT, CB_ADDSTRING, 0, s.as_ptr() as isize);
    }
    for (y, id, zh, eng) in [
        (265, ED_SIZE, "字号", "Font size"),
        (300, ED_RADIUS, "圆角", "Corner radius"),
        (335, ED_PAD, "内边距", "Padding"),
    ] {
        label_t(hwnd, PAD, y + 4, 110, en, zh, eng);
        num(hwnd, id, 132, y, 50);
    }
    let preview_x = 360;
    let preview_w = W - PAD - preview_x;
    let h = heading(hwnd, 0, keys::tr(en, "实时预览", "Live preview"), preview_x, 54, preview_w);
    bind(h, "实时预览", "Live preview");
    label_t(hwnd, preview_x, 89, 180, en, "浅色背景", "Light background");
    label_t(hwnd, preview_x + (preview_w + 12) / 2, 89, 180, en, "深色背景", "Dark background");
    add(hwnd, w!("KeyHelm_preview"), "", 0, 0, PV_SAMPLE, preview_x, 111, preview_w, 196, false);
}

/// 标签外观编辑器和预览只在屏幕标签插件实际生效时使用。
fn page_available(plugins: &PluginSettings, page: usize) -> bool {
    page < PAGE_COUNT && (page != APPEARANCE || plugins.mode_enabled(keys::Builtin::Hints))
}

/// 键盘换页跳过不可见的页签，并保留双向循环。
fn next_page(plugins: &PluginSettings, current: usize, backwards: bool) -> usize {
    let step = if backwards { PAGE_COUNT - 1 } else { 1 };
    (1..=PAGE_COUNT).map(|n| (current + n * step) % PAGE_COUNT)
        .find(|&page| page_available(plugins, page)).unwrap_or(current)
}

/// 在插件启停后重新排布可用页签，不重建窗口和页面。
unsafe fn refresh_tabs(hwnd: HWND) {
    let Some((visible, scale)) = with_ui(|u| {
        (std::array::from_fn::<_, PAGE_COUNT, _>(|page| page_available(&u.draft.plugins, page)), u.sc)
    }) else { return };
    let mut slot = 0;
    for (index, available) in visible.into_iter().enumerate() {
        let control = ctl(hwnd, BT_TAB_KEYS + index as i32);
        let _ = ShowWindow(control, if available { SW_SHOWNA } else { SW_HIDE });
        if available {
            let x = ((PAD + slot * 118) as f32 * scale).round() as i32;
            let _ = SetWindowPos(control, None, x, (4.0 * scale).round() as i32, 0, 0,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE);
            slot += 1;
        }
    }
}

/// 切换页签只隐藏或显示已有控件，保留当前未保存的编辑状态。
unsafe fn select_page(hwnd: HWND, page: usize) {
    if with_ui(|u| page_available(&u.draft.plugins, page)) != Some(true) { return; }
    cancel_rec(hwnd);
    let Some(pages) = with_ui(|u| {
        u.page = page;
        u.pages.clone()
    }) else { return };
    refresh_tabs(hwnd);
    for (i, controls) in pages.iter().enumerate() {
        for &control in controls {
            let _ = ShowWindow(control, if i == page { SW_SHOWNA } else { SW_HIDE });
        }
        let _ = InvalidateRect(Some(ctl(hwnd, BT_TAB_KEYS + i as i32)), None, false);
    }
    if page == SHORTCUTS {
        refresh_list(hwnd);
        update_form(hwnd);
    }
    if page == GENERAL { refresh_general(hwnd); }
    if page == PLUGINS { plugin_page::enter(hwnd); }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

/// 原地切换语言: 锁重绘再批量改文字, 不销毁窗口, 不闪烁.
unsafe fn apply_lang(hwnd: HWND, en: bool) {
    let kind = with_ui(|u| { u.filling = true; u.kind }).unwrap_or(Kind::Keys);
    let main = primary_value(hwnd, kind, !en);
    let args = text(hwnd, ED_ARGS);
    let _ = SendMessageW(hwnd, WM_SETREDRAW, Some(WPARAM(0)), Some(LPARAM(0)));
    let _ = SetWindowTextW(hwnd, if en { w!("KeyHelm Settings") } else { w!("KeyHelm 设置") });
    let items: Vec<_> = with_ui(|u| u.texts.clone()).unwrap_or_default();
    for (h, zh, eng) in items {
        let s = wide(if en { eng } else { zh });
        let _ = SetWindowTextW(HWND(h as *mut c_void), PCWSTR(s.as_ptr()));
    }
    set_text(hwnd, ST_PATH, &format!("{}: {}", if en { "Config file" } else { "设置文件" }, config::path_label()));
    fill_kind_labels(hwnd, en);
    fill_theme_items(hwnd, en);
    put_action(hwnd, kind, &main, &args, en);
    plugin_page::refresh(hwnd);
    with_ui(|u| u.filling = false);
    refresh_list(hwnd);
    update_form(hwnd);
    collect(hwnd);
    let _ = SendMessageW(hwnd, WM_SETREDRAW, Some(WPARAM(1)), Some(LPARAM(0)));
    let _ = RedrawWindow(Some(hwnd), None, None, RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN);
}

/// 把窗口里的设置值写进各个控件.
unsafe fn fill(hwnd: HWND) {
    let c = with_ui(|u| { u.filling = true; u.draft.clone() }).unwrap_or_default();
    set_text(hwnd, ED_TRIGGER, &keys::key_name(c.trigger));
    set_text(hwnd, ED_MOVE, &keys::key_name(c.move_key));
    set_text(hwnd, ED_LAUNCHER, &c.launcher.as_ref().map(keys::chord_text).unwrap_or_else(|| "none".into()));
    set_text(hwnd, ED_LEADER, &c.leader.map(keys::key_name).unwrap_or_else(|| "none".to_string()));
    set_text(hwnd, ED_WAIT, &c.leader_wait.to_string());
    set_text(hwnd, ED_SPEED, &c.speed.to_string());
    set_text(hwnd, ED_MASK_A, &config::percent(c.mask[3]).to_string());
    set_text(hwnd, ED_PILL_A, &config::percent(c.pill[3]).to_string());
    send(hwnd, CB_LANG, CB_SETCURSEL, if c.is_en() { 1 } else { 0 }, 0);
    fill_theme_items(hwnd, c.is_en());
    set_text(hwnd, CB_FONT, &c.font);
    set_text(hwnd, ED_SIZE, &c.font_px.to_string());
    set_text(hwnd, ED_RADIUS, &c.radius.to_string());
    set_text(hwnd, ED_PAD, &c.pad.to_string());
    set_text(hwnd, ST_PATH, &format!("{}: {}", keys::tr(c.is_en(), "设置文件", "Config file"), config::path_label()));
    load_editor(hwnd, (0..c.maps.len()).find(|&index| binding_available(&c, index)));
    refresh_list(hwnd);
}

/// 把各个控件里的值读进 draft, 顺便检查一遍. 有问题写到底下的红字里.
unsafe fn collect(hwnd: HWND) {
    let mut err = String::new();
    with_ui(|u| {
        let c = &mut u.draft;
        let en = c.is_en();
        let screen = c.plugins.active("screen_search");
        let mouse = c.plugins.mouse_enabled();
        let advanced = c.plugins.remap_enabled();
        if screen {
            let t = text(hwnd, ED_TRIGGER);
            if !t.trim().is_empty() {
                match keys::parse_key(&t) {
                    Some(vk) => c.trigger = vk,
                    None => err = unknown(en, "触发键", "Trigger", t.trim()),
                }
            }
        }
        if mouse {
            let m = text(hwnd, ED_MOVE);
            if !m.trim().is_empty() {
                match keys::parse_key(&m) {
                    Some(vk) => c.move_key = vk,
                    None => err = unknown(en, "移动键", "Move key", m.trim()),
                }
            }
            c.speed = num_val(hwnd, ED_SPEED, c.speed as i32) as u32;
        }
        match keys::parse_launcher_shortcut(&text(hwnd, ED_LAUNCHER), en) {
            Ok(shortcut) => c.launcher = shortcut,
            Err(message) => err = message,
        }
        if advanced {
            let l = text(hwnd, ED_LEADER);
            let l = l.trim();
            if l.is_empty() || l.eq_ignore_ascii_case("none") {
                c.leader = None;
            } else if let Some(vk) = keys::parse_key(l) {
                c.leader = Some(vk);
            } else {
                err = unknown(en, "Leader", "Leader", l);
            }
            c.leader_wait = num_val(hwnd, ED_WAIT, c.leader_wait as i32) as u32;
        }
        c.mask[3] = config::from_percent(num_val(hwnd, ED_MASK_A, config::percent(c.mask[3]) as i32));
        c.pill[3] = config::from_percent(num_val(hwnd, ED_PILL_A, config::percent(c.pill[3]) as i32));
        c.font_px = num_val(hwnd, ED_SIZE, c.font_px);
        c.radius = num_val(hwnd, ED_RADIUS, c.radius);
        c.pad = num_val(hwnd, ED_PAD, c.pad);
        let f = text(hwnd, CB_FONT);
        if !f.trim().is_empty() {
            c.font = f.trim().to_string();
        }
        c.theme = if send(hwnd, CB_THEME, CB_GETCURSEL, 0, 0) == 1 { Theme::Dark } else { Theme::Light };
        if err.is_empty() && advanced && screen && c.leader == Some(c.trigger) {
            err = keys::tr(en, "触发键和 Leader 不能是同一个键", "The trigger and the leader cannot be the same key").to_string();
        }
        if err.is_empty() && advanced && mouse && c.leader == Some(c.move_key) {
            err = keys::tr(en, "移动键和 Leader 不能是同一个键", "The move key and the leader cannot be the same key").to_string();
        }
    });
    set_text(hwnd, ST_CONFIG_ERR, &err);
    let _ = InvalidateRect(Some(ctl(hwnd, PV_SAMPLE)), None, false);
}

fn unknown(en: bool, what: &str, what_en: &str, key: &str) -> String {
    if en {
        format!("{what_en}: unknown key \"{key}\"")
    } else {
        format!("{what}: 不认识 “{key}”")
    }
}

/// 输入框里的数, 限制在这项的范围内. 还没输完 (空着) 就用 `fallback`.
unsafe fn num_val(hwnd: HWND, id: i32, fallback: i32) -> i32 {
    let n = NUMS.iter().find(|n| n.edit == id).expect("a number field");
    text(hwnd, id).trim().parse::<i32>().unwrap_or(fallback).clamp(n.lo, n.hi)
}

/// - / + 按钮.
unsafe fn bump(hwnd: HWND, id: i32, up: bool) {
    let Some(n) = NUMS.iter().find(|n| id == n.edit + 1 || id == n.edit + 2) else { return };
    let v = (num_val(hwnd, n.edit, n.lo) + if up { n.step } else { -n.step }).clamp(n.lo, n.hi);
    set_text(hwnd, n.edit, &v.to_string());
}

/// 根据当前语言建立动作类型列表，保留当前表单类型。
unsafe fn fill_kind_labels(hwnd: HWND, en: bool) {
    let Some((kinds, selected)) = with_ui(|u| (editor_kinds(&u.draft.plugins), u.kind)) else { return };
    // 隐藏原生自绘框后再重建，避免绘制正在释放的选中项。
    control_visible(hwnd, CB_KIND, false);
    send(hwnd, CB_KIND, CB_RESETCONTENT, 0, 0);
    for &kind in &kinds {
        let (zh, eng) = match kind {
            Kind::Keys => ("发送按键", "Send keys"),
            Kind::Mouse => ("鼠标操作", "Mouse action"),
            Kind::Program => ("运行程序", "Run a program"),
            Kind::Command => ("插件命令", "Plugin command"),
            Kind::Raw => ("配置语法", "Configuration syntax"),
        };
        let title = wide(keys::tr(en, zh, eng));
        send(hwnd, CB_KIND, CB_ADDSTRING, 0, title.as_ptr() as isize);
    }
    let i = kinds.iter().position(|&kind| kind == selected).unwrap_or(usize::MAX);
    send(hwnd, CB_KIND, CB_SETCURSEL, i, 0);
    let cue = wide(keys::tr(en, "搜索键位或动作", "Search shortcuts or actions"));
    send(hwnd, ED_SEARCH, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
}

fn kind_available(plugins: &PluginSettings, kind: Kind) -> bool {
    if kind == Kind::Command {
        plugins.commands().next().is_some()
    } else {
        plugins.remap_enabled()
    }
}

fn editor_kinds(plugins: &PluginSettings) -> Vec<Kind> {
    KINDS.into_iter().filter(|&kind| kind_available(plugins, kind)).collect()
}

fn default_kind(plugins: &PluginSettings) -> Kind {
    if plugins.remap_enabled() { Kind::Keys } else { Kind::Command }
}

/// 用运行时相同的条件隐藏停用插件的绑定，保留原始配置和编辑内容。
fn binding_available(cfg: &Config, index: usize) -> bool {
    let Some((trigger, raw)) = cfg.maps.get(index) else { return false };
    Mapping::parse(trigger, raw, cfg.leader, cfg.is_en()).map_or_else(
        |_| cfg.plugins.remap_enabled(),
        |mapping| cfg.mapping_available(&mapping),
    )
}

fn editor_available(ui: &Ui) -> bool {
    kind_available(&ui.draft.plugins, ui.kind)
        && ui.editing.is_none_or(|index| binding_available(&ui.draft, index))
}

/// 从已启用插件的清单生成命令下拉。保留两个官方命令的既有语法，推荐键只作提示。
fn action_picks(plugins: &PluginSettings, kind: Kind, en: bool) -> Vec<(String, String)> {
    if kind == Kind::Command {
        return plugins.commands().map(|(id, command)| {
            let builtin = match (id, command.key.as_str()) {
                ("screen_search", "grid") => Some("{keyhelm:grid}"),
                ("screen_search", "open") => Some("{keyhelm:hints}"),
                _ => None,
            };
            let value = builtin.map_or_else(|| format!("{{plugin:{id}/{}}}", command.key), str::to_owned);
            let mut shown = if en { &command.label_en } else { &command.label_zh }.clone();
            if let Some(shortcut) = &command.shortcut {
                shown.push_str(keys::tr(en, " · 推荐 ", " · Suggested "));
                shown.push_str(shortcut);
            }
            if builtin.is_none() {
                // 同名命令在下拉里仍能还原成各自的插件和命令键。
                shown.push_str(&format!(" ({id}/{})", command.key));
            }
            (value, shown)
        }).collect();
    }
    if kind == Kind::Mouse {
        return [
            ("{mouse:left}", "左键单击", "Left click"),
            ("{mouse:right}", "右键单击", "Right click"),
            ("{mouse:middle}", "中键单击", "Middle click"),
            ("{mouse:double}", "左键双击", "Double click"),
            ("{mouse:wheel:1}", "滚轮向上", "Scroll up"),
            ("{mouse:wheel:-1}", "滚轮向下", "Scroll down"),
            ("{mouse:hwheel:1}", "滚轮向右", "Scroll right"),
            ("{mouse:move:20,0}", "指针向右移动 20 像素", "Move pointer right by 20 px"),
        ].into_iter().map(|(raw, zh, eng)| (raw.into(), keys::tr(en, zh, eng).into())).collect();
    }
    Vec::new()
}

fn pick_label<'a>(picks: &'a [(String, String)], token: &str) -> Option<&'a str> {
    picks.iter().find(|(raw, _)| raw.eq_ignore_ascii_case(token.trim())).map(|(_, label)| label.as_str())
}

fn uses_action_combo(kind: Kind) -> bool {
    matches!(kind, Kind::Command | Kind::Mouse)
}

/// 同一动作可在下拉中显示名称，保存时还原为原有配置语法。
fn primary_value(hwnd: HWND, kind: Kind, en: bool) -> String {
    if !uses_action_combo(kind) {
        return text(hwnd, ED_ACT);
    }
    let shown = text(hwnd, CB_ACTION);
    let picks = with_ui(|u| action_picks(&u.draft.plugins, kind, en)).unwrap_or_default();
    picks.into_iter().find(|(_, label)| *label == shown).map_or(shown, |(raw, _)| raw)
}

unsafe fn put_action(hwnd: HWND, kind: Kind, value: &str, args: &str, en: bool) {
    let Some((picks, i)) = with_ui(|u| {
        let plugins = &u.draft.plugins;
        (action_picks(plugins, kind, en), editor_kinds(plugins).iter().position(|&k| k == kind))
    }) else { return };
    send(hwnd, CB_KIND, CB_SETCURSEL, i.unwrap_or(usize::MAX), 0);
    control_visible(hwnd, CB_ACTION, false);
    send(hwnd, CB_ACTION, CB_RESETCONTENT, 0, 0);
    for (_, label) in &picks {
        let label = wide(label);
        send(hwnd, CB_ACTION, CB_ADDSTRING, 0, label.as_ptr() as isize);
    }
    if uses_action_combo(kind) {
        set_text(hwnd, CB_ACTION, pick_label(&picks, value).unwrap_or(value));
    } else {
        set_text(hwnd, ED_ACT, value);
    }
    set_text(hwnd, ED_ARGS, args);
}

unsafe fn control_visible(hwnd: HWND, id: i32, visible: bool) {
    let _ = ShowWindow(ctl(hwnd, id), if visible { SW_SHOWNA } else { SW_HIDE });
}

/// 只按当前类型展示相关字段，放行复选框对应外部动作的 [pass]。
unsafe fn update_form(hwnd: HWND) {
    let Some((SHORTCUTS, kind, en, editing, dirty, conflict, sc, rec, advanced, commands, editable)) =
        with_ui(|u| (u.page, u.kind, u.draft.is_en(), u.editing, u.dirty, u.conflict, u.sc, u.rec,
            u.draft.plugins.remap_enabled(), kind_available(&u.draft.plugins, Kind::Command), editor_available(u)))
    else { return };
    let action_combo = uses_action_combo(kind);
    let program = kind == Kind::Program;
    let external = program || (kind == Kind::Raw &&
        keys::parse_run(&text(hwnd, ED_ACT), en).ok().flatten().is_some());
    for id in [ST_EDITOR_TITLE, ST_TRIGGER_LABEL, ED_TRIG, BT_REC_TRIG, ST_MAP_NOTE, ST_ACT_LABEL, ST_ARGS_LABEL, ST_MAP_ERR] {
        control_visible(hwnd, id, editable);
    }
    for (id, visible) in [
        (BT_MAP_NEW, advanced || commands), (BT_MAP_MENU, advanced), (ST_EDITOR_EMPTY, !editable),
        (CB_ACTION, editable && action_combo), (ED_ACT, editable && !action_combo), (BT_REVERT, dirty),
        (CK_DOUBLE, editable && advanced), (CK_PASS, editable && advanced), (CB_KIND, editable && advanced),
        (ST_KIND_LABEL, editable && advanced), (BT_BROWSE, editable && program), (ED_ARGS, editable && program),
        (BT_SYNTAX, editable && advanced && kind != Kind::Raw), (BT_MAP_DEL, editable && editing.is_some()),
        (BT_CONFLICT, editable && conflict.is_some()),
    ] {
        control_visible(hwnd, id, visible);
    }
    let px = |val: i32| (val as f32 * sc).round() as i32;
    for (id, y) in [
        (ST_MAP_NOTE, if advanced { 164 } else { 223 }),
        (ST_ACT_LABEL, if advanced { 252 } else { 144 }),
        (CB_ACTION, if advanced { 272 } else { 164 }),
        (ST_ARGS_LABEL, if advanced { 304 } else { 196 }),
    ] {
        let _ = SetWindowPos(ctl(hwnd, id), None, px(EDITOR_X), px(y), 0, 0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    let resize = |id, w, h| SetWindowPos(ctl(hwnd, id), None, 0, 0, px(w), px(h),
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    let _ = resize(ED_ACT, if program { EDITOR_W - BROWSE_W - 8 } else { EDITOR_W }, FIELD_H);
    let _ = resize(ST_MAP_ERR, if conflict.is_some() { EDITOR_W - 164 } else { EDITOR_W }, 38);
    let _ = EnableWindow(ctl(hwnd, CK_PASS), external);
    let title = if editing.is_some() { keys::tr(en, "编辑快捷键", "Edit shortcut") } else { keys::tr(en, "新建快捷键", "New shortcut") };
    set_text(hwnd, ST_EDITOR_TITLE, title);
    if !editable {
        let note = if dirty {
            keys::tr(en, "还有未完成的快捷键编辑。启用对应插件以继续，或撤销编辑。",
                "A shortcut edit is pending. Enable its plugin to continue, or revert the edit.")
        } else {
            keys::tr(en, "启用提供快捷键功能的插件后，可在此设置。",
                "Enable a plugin with shortcut actions to configure them here.")
        };
        set_text(hwnd, ST_EDITOR_EMPTY, note);
    }
    set_text(hwnd, ST_ACT_LABEL, match kind {
        Kind::Keys => keys::tr(en, "按键序列", "Key sequence"),
        Kind::Mouse => keys::tr(en, "鼠标操作", "Mouse action"),
        Kind::Program => keys::tr(en, "程序名或路径", "Program name or path"),
        Kind::Command => keys::tr(en, "命令", "Command"),
        Kind::Raw => keys::tr(en, "动作语法", "Action syntax"),
    });
    set_text(hwnd, ST_ARGS_LABEL, match kind {
        Kind::Keys => keys::tr(en, "例：Home Shift+End Delete", "Example: Home Shift+End Delete"),
        Kind::Mouse => keys::tr(en, "可选择常用动作，或输入 {mouse:wheel:2} 等语法。", "Choose an action or enter syntax such as {mouse:wheel:2}."),
        Kind::Program => keys::tr(en, "参数（可选）", "Arguments (optional)"),
        Kind::Command => keys::tr(en, "安装并启用对应的插件后生效。", "The command works while its plugin is installed and enabled."),
        Kind::Raw => keys::tr(en, "直接编辑 KeyHelm.ini 的动作部分，例如 Home {mouse:left}。", "Edit the action as written in KeyHelm.ini, e.g. Home {mouse:left}."),
    });
    set_text(hwnd, ST_MAP_NOTE, if rec.is_some_and(|(id, _)| id == ED_TRIG) {
        keys::tr(en, "按下要绑定的组合，或点击「取消录制」。", "Press the shortcut to record it, or click Cancel.")
    } else if external && checked(hwnd, CK_PASS) {
        keys::tr(en, "前台应用会收到原键，松开主键后运行动作。", "The app receives the key. The action runs on release.")
    } else if external {
        keys::tr(en, "前台应用不会收到此组合的主键。", "The app won’t receive this shortcut’s main key.")
    } else {
        keys::tr(en, "录制区分左右键，手填 win、ctrl、alt、shift 匹配任一侧。", "Recording keeps the side. Type win, ctrl, alt or shift for either side.")
    });
}

/// 搜索使用规范键名、显示名称和动作全文，选中项仍以配置下标为准。
unsafe fn refresh_list(hwnd: HWND) {
    // WM_SETREDRAW(TRUE) 会使隐藏控件恢复 WS_VISIBLE，只刷新当前显示的快捷键页。
    if with_ui(|u| u.page) != Some(SHORTCUTS) { return; }
    let query = text(hwnd, ED_SEARCH).to_lowercase().replace('+', " ");
    let Some((en, count, at)) = with_ui(|u| {
        let en = u.draft.is_en();
        let leader = u.draft.leader;
        let commands = action_picks(&u.draft.plugins, Kind::Command, en);
        u.rows = u.draft.maps.iter().enumerate().filter_map(|(index, (trigger, raw))| {
            let (trigger_label, pass, invalid) = match Mapping::parse(trigger, raw, leader, en) {
                Ok(mapping) if u.draft.mapping_available(&mapping) => {
                    let mut chord = mapping.chord;
                    chord.double = false;
                    let mut name = keys::chord_label(&chord, leader, en);
                    if mapping.chord.double {
                        name.push_str(" ×2");
                    }
                    (name, mapping.pass, false)
                }
                Err(_) if u.draft.plugins.remap_enabled() => (trigger.clone(), false, true),
                _ => return None,
            };
            let action = pick_label(&commands, raw).map_or_else(|| action::summary(raw, en), str::to_owned);
            let haystack = format!("{trigger} {trigger_label} {action} {raw}").to_lowercase().replace('+', " ");
            query.split_whitespace().all(|term| haystack.contains(term))
                .then_some(MapRow { index, trigger: trigger_label, action, pass, invalid })
        }).collect();
        (en, u.rows.len(), u.rows.iter().position(|row| Some(row.index) == u.editing))
    }) else { return };
    let list = ctl(hwnd, LB_MAPS);
    let labels = with_ui(|u| u.rows.iter().map(|row| {
        let pass = if row.pass { keys::tr(en, "（放行）", " (pass through)") } else { "" };
        wide(&format!("{}{pass}  {}", row.trigger, row.action))
    }).collect::<Vec<_>>()).unwrap_or_default();
    let old_top = send(hwnd, LB_MAPS, LB_GETTOPINDEX, 0, 0).max(0) as usize;
    let _ = SendMessageW(list, WM_SETREDRAW, Some(WPARAM(0)), Some(LPARAM(0)));
    send(hwnd, LB_MAPS, LB_RESETCONTENT, 0, 0);
    for label in labels {
        send(hwnd, LB_MAPS, LB_ADDSTRING, 0, label.as_ptr() as isize);
    }
    send(hwnd, LB_MAPS, LB_SETCURSEL, at.unwrap_or(usize::MAX), 0);
    if let Some(at) = at {
        if old_top <= at && at - old_top < MAP_VISIBLE_ROWS as usize {
            send(hwnd, LB_MAPS, LB_SETTOPINDEX, old_top, 0);
        }
    }
    let _ = SendMessageW(list, WM_SETREDRAW, Some(WPARAM(1)), Some(LPARAM(0)));
    let _ = InvalidateRect(Some(list), None, false);
    set_text(hwnd, ST_MAP_COUNT, &if count == 0 {
        keys::tr(en, "没有匹配的快捷键", "No matching shortcuts").to_string()
    } else if en {
        format!("{count} shortcut{}", if count == 1 { "" } else { "s" })
    } else {
        format!("{count} 条快捷键")
    });
}

fn selected(hwnd: HWND) -> Option<usize> {
    let list_row = usize::try_from(send(hwnd, LB_MAPS, LB_GETCURSEL, 0, 0)).ok()?;
    with_ui(|u| u.rows.get(list_row).map(|row| row.index)).flatten()
}

/// 加载原始配置到表单；初始化时屏蔽来自 Win32 的编辑通知。
unsafe fn load_editor(hwnd: HWND, index: Option<usize>) {
    let Some((mapping, en, default)) = with_ui(|u| {
        u.editing = index;
        u.dirty = false;
        u.filling = true;
        u.conflict = None;
        (index.and_then(|i| u.draft.maps.get(i).cloned()), u.draft.is_en(), default_kind(&u.draft.plugins))
    }) else { return };
    let (trigger, pass, double, kind, main, args) = match mapping {
        Some((trigger, raw)) => {
            let (trigger, pass) = remap::split_pass(&trigger);
            let short = trigger.strip_suffix("*2");
            let (kind, main, args) = action::decode(&raw, en);
            (short.unwrap_or(trigger).to_string(), pass, short.is_some(), kind, main, args)
        }
        None => (String::new(), false, false, default, String::new(), String::new()),
    };
    set_text(hwnd, ED_TRIG, &trigger);
    set_check(hwnd, CK_DOUBLE, double);
    set_check(hwnd, CK_PASS, pass);
    put_action(hwnd, kind, &main, &args, en);
    set_text(hwnd, ST_MAP_ERR, "");
    with_ui(|u| { u.kind = kind; u.filling = false; });
    update_form(hwnd);
}

/// 表单变化先保留在编辑器里，切条目或保存时统一校验。
unsafe fn edited(hwnd: HWND) {
    if with_ui(|u| {
        if u.filling { return false; }
        u.dirty = true;
        u.conflict = None;
        true
    }).unwrap_or(false) {
        set_text(hwnd, ST_MAP_ERR, "");
        update_form(hwnd);
        // 触发冲突可以在离开输入栏前看到。
        let Some((leader, index, en)) = with_ui(|u| (u.draft.leader, u.editing, u.draft.is_en())) else { return };
        if let Ok(chord) = keys::parse_chord(remap::split_pass(&trigger_text(hwnd)).0, leader, en) {
            show_conflict(hwnd, chord, index);
        }
    }
}

fn trigger_text(hwnd: HWND) -> String {
    let input = text(hwnd, ED_TRIG);
    let (trigger, inline_pass) = remap::split_pass(input.trim());
    let no_double = trigger.strip_suffix("*2");
    let double = no_double.is_some() || checked(hwnd, CK_DOUBLE);
    let pass = inline_pass || checked(hwnd, CK_PASS);
    format!("{}{}{}", no_double.unwrap_or(trigger), if double { "*2" } else { "" }, if pass { " [pass]" } else { "" })
}

/// 普通绑定和高级重映射使用相同的冲突判断，单击与双击占用同一个首键。
unsafe fn show_conflict(hwnd: HWND, chord: keys::Chord, index: Option<usize>) -> bool {
    let Some((conflict, launcher, en)) = with_ui(|u| {
        (u.draft.maps.iter().enumerate().rev().find(|(i, (other, _))| Some(*i) != index &&
            keys::parse_chord(remap::split_pass(other).0, u.draft.leader, u.draft.is_en()).is_ok_and(|c| remap::same_trigger(c, chord)))
            .map(|(i, _)| (i, binding_available(&u.draft, i))),
            u.draft.launcher.is_some_and(|key| remap::launcher_conflicts(key, chord, u.draft.leader)), u.draft.is_en())
    }) else { return false };
    if let Some((conflict, visible)) = conflict {
        with_ui(|u| u.conflict = visible.then_some(conflict));
        let message = if visible {
            keys::tr(en, "此组合已绑定。", "This shortcut is already bound.")
        } else {
            keys::tr(en, "此组合已保留给停用的规则。启用相关插件后可编辑。",
                "A disabled rule reserves this shortcut. Enable its plugin to edit it.")
        };
        set_text(hwnd, ST_MAP_ERR, message);
        update_form(hwnd);
        return true;
    }
    if launcher {
        set_text(hwnd, ST_MAP_ERR, keys::tr(en, "此组合已用于唤出输入框。", "This shortcut opens the launcher."));
        return true;
    }
    false
}

/// 校验当前编辑内容并合入窗口草稿，统一保存仍由页脚按钮完成。
unsafe fn commit_editor(hwnd: HWND) -> bool {
    let Some((dirty, index, kind, leader, en)) = with_ui(|u| (u.dirty, u.editing, u.kind, u.draft.leader, u.draft.is_en())) else {
        return false;
    };
    if !dirty {
        return true;
    }
    let trigger = trigger_text(hwnd);
    let result = keys::parse_chord(remap::split_pass(&trigger).0, leader, en).and_then(|chord| {
        let act = action::encode(kind, &primary_value(hwnd, kind, en), &text(hwnd, ED_ARGS), en)?;
        Mapping::parse(&trigger, &act, leader, en).map(|mapping| (chord, mapping.pass, act))
    });
    let (chord, pass, act) = match result {
        Ok(result) => result,
        Err(err) => {
            set_text(hwnd, ST_MAP_ERR, &err);
            return false;
        }
    };
    if show_conflict(hwnd, chord, index) {
        return false;
    }
    let canonical = keys::chord_text(&chord);
    let mut trigger = if keys::parse_chord(&canonical, leader, en).ok() == Some(chord) {
        canonical
    } else {
        // 当一侧修饰键是 Leader 时，保留另一侧主键的写法，避免归一化后重载成 Leader。
        remap::split_pass(&trigger).0.to_string()
    };
    if pass {
        trigger.push_str(" [pass]");
    }
    with_ui(|u| {
        if let Some(index) = index {
            u.draft.maps[index] = (trigger, act);
        } else {
            u.editing = Some(u.draft.maps.len());
            u.draft.maps.push((trigger, act));
        }
        u.dirty = false;
    });
    set_text(hwnd, ST_MAP_ERR, "");
    true
}

/// 列表选中项变更时先提交上一条，校验失败时保留原编辑对象。
unsafe fn load_row(hwnd: HWND) {
    let index = selected(hwnd);
    if index == with_ui(|u| u.editing).flatten() {
        return;
    }
    cancel_rec(hwnd);
    if commit_editor(hwnd) {
        load_editor(hwnd, index);
    }
    refresh_list(hwnd);
}

unsafe fn new_map(hwnd: HWND) {
    if !commit_editor(hwnd) {
        refresh_list(hwnd);
        return;
    }
    cancel_rec(hwnd);
    load_editor(hwnd, None);
    set_text(hwnd, ED_SEARCH, "");
    refresh_list(hwnd);
    let _ = SetFocus(Some(ctl(hwnd, ED_TRIG)));
}

unsafe fn map_del(hwnd: HWND) {
    cancel_rec(hwnd);
    let next = with_ui(|u| {
        let index = u.editing?;
        u.draft.maps.remove(index);
        u.rows.iter().find(|row| row.index > index).map(|row| row.index - 1)
            .or_else(|| u.rows.iter().rev().find(|row| row.index < index).map(|row| row.index))
    }).flatten();
    load_editor(hwnd, next);
    refresh_list(hwnd);
}

unsafe fn change_kind(hwnd: HWND, kind: Kind) {
    let Some((previous, en, kinds)) = with_ui(|u| (u.kind, u.draft.is_en(), editor_kinds(&u.draft.plugins))) else { return };
    if kind == previous {
        return;
    }
    let current = primary_value(hwnd, previous, en);
    let arguments = text(hwnd, ED_ARGS);
    let (main, args) = if kind == Kind::Raw {
        match action::encode(previous, &current, &arguments, en) {
            Ok(raw) => (raw, String::new()),
            Err(err) if previous == Kind::Program && !current.trim().is_empty() => {
                set_text(hwnd, ST_MAP_ERR, &err);
                send(hwnd, CB_KIND, CB_SETCURSEL, kinds.iter().position(|&k| k == previous).unwrap_or(usize::MAX), 0);
                return;
            }
            Err(_) => (current, String::new()),
        }
    } else if previous == Kind::Raw {
        let (decoded, main, args) = action::decode(&current, en);
        if decoded == kind { (main, args) } else { (String::new(), String::new()) }
    } else {
        (String::new(), String::new())
    };
    with_ui(|u| { u.kind = kind; u.filling = true; });
    put_action(hwnd, kind, &main, &args, en);
    if matches!(kind, Kind::Keys | Kind::Mouse | Kind::Command) {
        set_check(hwnd, CK_PASS, false);
    }
    with_ui(|u| u.filling = false);
    edited(hwnd);
}

unsafe fn browse_action(hwnd: HWND) {
    let Some((kind, en)) = with_ui(|u| (u.kind, u.draft.is_en())) else { return };
    if kind != Kind::Program { return; }
    let filter = wide(keys::tr(en, "可执行文件 (*.exe)\0*.exe\0所有文件\0*.*\0", "Executables (*.exe)\0*.exe\0All files\0*.*\0"));
    let title = wide(keys::tr(en, "选择要运行的程序", "Choose a program to run"));
    let mut path = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32, hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()), lpstrTitle: PCWSTR(title.as_ptr()), nFilterIndex: 1,
        lpstrFile: PWSTR(path.as_mut_ptr()), nMaxFile: path.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut dialog).as_bool() {
        let end = path.iter().position(|&ch| ch == 0).unwrap_or(path.len());
        set_text(hwnd, ED_ACT, &String::from_utf16_lossy(&path[..end]));
    }
}

/// 将恢复默认放在「更多」菜单中，替换结果先留在窗口草稿。
unsafe fn map_menu(hwnd: HWND) {
    let en = with_ui(|u| u.draft.is_en()).unwrap_or(false);
    let Ok(menu) = CreatePopupMenu() else { return };
    let item = wide(keys::tr(en, "恢复默认快捷键", "Restore default shortcuts"));
    let _ = AppendMenuW(menu, MF_STRING, 1, PCWSTR(item.as_ptr()));
    let mut r = RECT::default();
    let _ = GetWindowRect(ctl(hwnd, BT_MAP_MENU), &mut r);
    let selected = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN, r.right, r.bottom, None, hwnd, None);
    let _ = DestroyMenu(menu);
    if selected.0 == 1 {
        with_ui(|u| u.draft.maps = Config::default_maps());
        load_editor(hwnd, Some(0));
        refresh_list(hwnd);
    }
}

fn rgb(c: [u8; 4]) -> u32 {
    c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16
}

unsafe fn pick(hwnd: HWND, id: i32) {
    let cur = with_ui(|u| match id {
        BT_MASK => rgb(u.draft.mask),
        BT_PILL => rgb(u.draft.pill),
        BT_TILE => rgb([u.draft.tile[0], u.draft.tile[1], u.draft.tile[2], 255]),
        _ => rgb(u.draft.ink),
    })
    .unwrap_or(0);
    let mut cc = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd,
        rgbResult: COLORREF(cur),
        lpCustColors: CUST.with(|c| c.borrow_mut().as_mut_ptr()),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        ..Default::default()
    };
    if !ChooseColorW(&mut cc).as_bool() {
        return;
    }
    let v = cc.rgbResult.0;
    let c = [v as u8, (v >> 8) as u8, (v >> 16) as u8];
    with_ui(|u| match id {
        BT_MASK => u.draft.mask[..3].copy_from_slice(&c),
        BT_PILL => u.draft.pill[..3].copy_from_slice(&c),
        BT_TILE => u.draft.tile = c,
        _ => u.draft.ink[..3].copy_from_slice(&c),
    });
    let _ = InvalidateRect(Some(ctl(hwnd, id)), None, true);
    let _ = InvalidateRect(Some(ctl(hwnd, PV_SAMPLE)), None, false);
}

/// 录制按钮: 记下在给哪个输入框录, 交给钩子去截下一个按键.
unsafe fn start_rec(hwnd: HWND, target: i32, chord: bool) {
    let prev = with_ui(|u| u.rec).flatten();
    cancel_rec(hwnd);
    if prev == Some((target, chord)) {
        return;
    }
    let (en, leader) = with_ui(|u| {
        u.rec = Some((target, chord));
        (u.draft.is_en(), u.draft.leader)
    })
    .unwrap_or_default();
    hook::start_rec(hwnd, chord, if target == ED_LAUNCHER { None } else { leader });
    set_text(hwnd, rec_button(target), keys::tr(en, "取消录制", "Cancel"));
    update_form(hwnd);
}

fn rec_button(target: i32) -> i32 {
    match target {
        ED_TRIGGER => BT_REC_TRIGGER,
        ED_MOVE => BT_REC_MOVE,
        ED_LEADER => BT_REC_LEADER,
        ED_LAUNCHER => BT_REC_LAUNCHER,
        _ => BT_REC_TRIG,
    }
}

unsafe fn cancel_rec(hwnd: HWND) {
    let Some((target, _)) = with_ui(|u| u.rec.take()).flatten() else { return };
    hook::stop_rec();
    let en = with_ui(|u| u.draft.is_en()).unwrap_or(false);
    set_text(hwnd, rec_button(target), keys::tr(en, "录制", "Record"));
    update_form(hwnd);
}

/// 钩子录到了.
unsafe fn rec_done(hwnd: HWND, wp: WPARAM, lp: LPARAM) {
    let (key, mods) = (wp.0, lp.0 as u16);
    let Some((target, chord)) = with_ui(|u| u.rec.take()).flatten() else { return };
    let (en, leader) = with_ui(|u| (u.draft.is_en(), u.draft.leader)).unwrap_or_default();
    set_text(hwnd, rec_button(target), keys::tr(en, "录制", "Record"));
    update_form(hwnd);
    if key == usize::MAX {
        return;
    }
    if chord {
        // 使用同一套序列化规则显示录制结果，物理左 Win 写成 lwin。
        let key = key as u16;
        let leader_main = target != ED_LAUNCHER && leader == Some(key);
        let binding = keys::Chord {
            leader: leader_main || mods & keys::REC_LEADER != 0,
            mods: mods & !keys::REC_LEADER,
            key: if leader_main { 0 } else { key },
            exact_key: !leader_main && keys::trigger_mod(key) & keys::SIDE_MODS != 0,
            double: false,
        };
        set_text(hwnd, target, &keys::chord_text(&binding));
    } else {
        // 触发键、移动键和 Leader 按物理键匹配，左右 Win、Ctrl 等不能合并。
        set_text(hwnd, target, &keys::key_name(key as u16));
    }
}

unsafe fn save(hwnd: HWND) {
    collect(hwnd);
    if !text(hwnd, ST_CONFIG_ERR).is_empty() {
        select_page(hwnd, GENERAL);
        return;
    }
    if !commit_editor(hwnd) {
        select_page(hwnd, SHORTCUTS);
        return;
    }
    let Some(mut cfg) = with_ui(|u| u.draft.clone()) else { return };
    if cfg.launcher.is_some_and(|key| cfg.maps.iter().any(|(trigger, _)| {
        keys::parse_chord(remap::split_pass(trigger).0, cfg.leader, cfg.is_en())
            .is_ok_and(|chord| remap::launcher_conflicts(key, chord, cfg.leader))
    })) {
        select_page(hwnd, GENERAL);
        set_text(hwnd, ST_CONFIG_ERR, keys::tr(cfg.is_en(), "输入框入口与已有快捷键冲突。", "The launcher shortcut conflicts with an existing binding."));
        return;
    }
    // 插件页立即保存启停操作，较早的设置草稿不能覆盖它。
    if let Some(current) = Config::read_existing() {
        cfg.merge_plugin_preferences(current);
    }
    let cfg = cfg.with_installed_plugins();
    if let Err(e) = cfg.save() {
        let (t, c) = (
            wide(&format!(
                "{}:\n{e}",
                keys::tr(cfg.is_en(), "设置已经生效, 但是写不进设置文件", "The settings are in effect, but the file could not be written")
            )),
            wide("KeyHelm"),
        );
        MessageBoxW(Some(hwnd), PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), MB_ICONERROR | MB_OK);
    }
    hook::apply_config(Arc::new(cfg));
    let _ = DestroyWindow(hwnd);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            command(hwnd, wp);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == plugin_page::POLL_TIMER => {
            plugin_page::poll(hwnd);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            draw_control(hwnd, &*(lp.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        WM_MEASUREITEM if matches!(wp.0 as i32, LB_MAPS | plugin_page::LIST) => {
            let item = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
            let height = if wp.0 as i32 == LB_MAPS { MAP_ROW_H } else { plugin_page::ROW_H };
            item.itemHeight = with_ui(|u| (height as f32 * u.sc).round() as u32).unwrap_or(height as u32);
            LRESULT(1)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            draw_background(hwnd, dc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            draw_background(hwnd, HDC(wp.0 as *mut c_void));
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            // 静态文字、复选框与页底色一致；校验错误与辅助文字使用各自主题色。
            let (h, dc) = (HWND(lp.0 as *mut c_void), HDC(wp.0 as *mut c_void));
            let Some((theme, brush)) = with_ui(|u| (u.draft.theme, u.brushes.window(u.draft.theme))) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let p = paint::palette(theme);
            let _ = SetBkMode(dc, TRANSPARENT);
            let color = match GetDlgCtrlID(h) {
                ST_MAP_ERR | ST_CONFIG_ERR => p.error,
                ST_PATH | ST_MAP_NOTE | ST_MAP_COUNT | ST_ARGS_LABEL | ST_ACT_LABEL => p.muted,
                _ => p.ink,
            };
            let _ = SetTextColor(dc, color);
            let _ = SetBkColor(dc, p.background);
            LRESULT(brush.0 as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            // 输入框、下拉框和列表底色用主题的输入区颜色，深色下保持浅字。
            let dc = HDC(wp.0 as *mut c_void);
            let Some((theme, brush)) = with_ui(|u| (u.draft.theme, u.brushes.field(u.draft.theme))) else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let p = paint::palette(theme);
            let _ = SetTextColor(dc, p.ink);
            let _ = SetBkColor(dc, p.field);
            LRESULT(brush.0 as isize)
        }
        WM_ACTIVATE => {
            // 切到别的窗口: 录制取消, 免得把之后的打字吃掉
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                cancel_rec(hwnd);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_REC_DONE => {
            rec_done(hwnd, wp, lp);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            cancel_rec(hwnd);
            plugin_page::close();
            UI.with(|u| {
                if let Some(ui) = u.borrow_mut().take() {
                    let _ = DeleteObject(HGDIOBJ(ui.font.0));
                    let _ = DeleteObject(HGDIOBJ(ui.small.0));
                    let _ = DeleteObject(HGDIOBJ(ui.heading.0));
                    ui.brushes.delete();
                }
            });
            WIN.with(|w| w.set(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn command(hwnd: HWND, wp: WPARAM) {
    let id = (wp.0 & 0xFFFF) as i32;
    let note = ((wp.0 >> 16) & 0xFFFF) as u32;
    if with_ui(|u| u.filling).unwrap_or(true) {
        return;
    }
    if plugin_page::command(hwnd, id, note) { return; }
    if note == EN_CHANGE && LIVE.contains(&id) {
        collect(hwnd);
        return;
    }
    if id == LB_MAPS && note == LBN_SELCHANGE {
        load_row(hwnd);
        return;
    }
    if id == ED_SEARCH && note == EN_CHANGE {
        refresh_list(hwnd);
        return;
    }
    if (note == EN_CHANGE && matches!(id, ED_TRIG | ED_ACT | ED_ARGS)) ||
        (id == CB_ACTION && matches!(note, CBN_SELCHANGE | CBN_EDITCHANGE)) {
        edited(hwnd);
        return;
    }
    if id == CB_KIND && note == CBN_SELCHANGE {
        let at = send(hwnd, CB_KIND, CB_GETCURSEL, 0, 0) as usize;
        if let Some(kind) = with_ui(|u| editor_kinds(&u.draft.plugins).get(at).copied()).flatten() {
            change_kind(hwnd, kind);
        }
        return;
    }
    if id == CB_LANG && note == CBN_SELCHANGE {
        let at = send(hwnd, CB_LANG, CB_GETCURSEL, 0, 0);
        let new_lang = if at == 1 { "en" } else { "zh" };
        let changed = with_ui(|u| {
            if u.draft.lang != new_lang {
                u.draft.lang = new_lang.to_string();
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
        if changed {
            apply_lang(hwnd, new_lang == "en");
        }
        return;
    }
    if id == CB_THEME && note == CBN_SELCHANGE {
        let theme = if send(hwnd, CB_THEME, CB_GETCURSEL, 0, 0) == 1 { Theme::Dark } else { Theme::Light };
        let changed = with_ui(|u| {
            if u.draft.theme != theme {
                u.draft.theme = theme;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
        if changed {
            apply_theme(hwnd, theme);
        }
        return;
    }
    if id == CB_FONT && note == CBN_SELCHANGE {
        // 从下拉里选了字体: 抄进输入框 (会触发 collect)
        let at = send(hwnd, CB_FONT, CB_GETCURSEL, 0, 0);
        if at >= 0 {
            let mut buf = [0u16; 64];
            send(hwnd, CB_FONT, CB_GETLBTEXT, at as usize, buf.as_mut_ptr() as isize);
            let s = String::from_utf16_lossy(&buf);
            set_text(hwnd, CB_FONT, s.trim_end_matches('\0'));
        }
        return;
    }
    if note != BN_CLICKED {
        return;
    }
    match id {
        BT_REC_TRIGGER => start_rec(hwnd, ED_TRIGGER, false),
        BT_REC_MOVE => start_rec(hwnd, ED_MOVE, false),
        BT_REC_LEADER => start_rec(hwnd, ED_LEADER, false),
        BT_REC_LAUNCHER => start_rec(hwnd, ED_LAUNCHER, true),
        BT_REC_TRIG => start_rec(hwnd, ED_TRIG, true),
        BT_MASK | BT_PILL | BT_TILE | BT_INK => pick(hwnd, id),
        BT_TAB_KEYS..=BT_TAB_PLUGINS => select_page(hwnd, (id - BT_TAB_KEYS) as usize),
        CK_DOUBLE | CK_PASS => edited(hwnd),
        BT_MAP_NEW => new_map(hwnd),
        BT_MAP_DEL => map_del(hwnd),
        BT_MAP_MENU => map_menu(hwnd),
        BT_BROWSE => browse_action(hwnd),
        BT_SYNTAX => change_kind(hwnd, Kind::Raw),
        BT_REVERT => {
            cancel_rec(hwnd);
            load_editor(hwnd, with_ui(|u| u.editing).flatten());
            refresh_list(hwnd);
        }
        BT_CONFLICT => {
            cancel_rec(hwnd);
            load_editor(hwnd, with_ui(|u| u.conflict).flatten());
            refresh_list(hwnd);
        }
        1 | BT_SAVE => save(hwnd),
        2 | BT_CANCEL => {
            let _ = DestroyWindow(hwnd);
        }
        _ => bump(hwnd, id, NUMS.iter().any(|n| id == n.edit + 2)),
    }
}

/// 窗口本身只负责页面底色与分隔线，其余内容仍由可聚焦的 Win32 控件管理。
unsafe fn draw_background(hwnd: HWND, dc: HDC) {
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let (sc, page, theme) = with_ui(|u| (u.sc, u.page, u.draft.theme)).unwrap_or((1.0, SHORTCUTS, Theme::Light));
    paint::background(dc, &rect, sc, page, paint::palette(theme));
    if page == PLUGINS {
        let saved = SaveDC(dc);
        let x = (plugin_page::DIVIDER as f32 * sc).round() as i32;
        let r = RECT { left: x, top: (98.0 * sc).round() as i32, right: x + 1, bottom: (386.0 * sc).round() as i32 };
        let _ = SetDCBrushColor(dc, paint::palette(theme).border);
        let _ = FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        let _ = RestoreDC(dc, saved);
    }
}

unsafe fn draw_control(hwnd: HWND, d: &DRAWITEMSTRUCT) {
    let id = d.CtlID as i32;
    let palette = paint::palette(with_ui(|u| u.draft.theme).unwrap_or_default());
    if d.CtlType == ODT_COMBOBOX {
        draw_combo_item(d);
        return;
    }
    if matches!(id, BT_MASK | BT_PILL | BT_TILE | BT_INK) {
        draw_color(d);
        return;
    }
    if id == LB_MAPS {
        with_ui(|u| {
            if let Some(row) = u.rows.get(d.itemID as usize) {
                paint::row(d, &row.trigger, &row.action, u.font, u.sc, row.pass, row.invalid, palette);
            }
        });
        return;
    }
    let (font, sc, page) = with_ui(|u| (u.font, u.sc, u.page)).unwrap_or_default();
    if id == plugin_page::LIST {
        plugin_page::draw_row(d, font, sc, palette);
        return;
    }
    let label = text(hwnd, id);
    let style = match id {
        BT_TAB_KEYS..=BT_TAB_PLUGINS => Button::Tab((id - BT_TAB_KEYS) as usize == page),
        plugin_page::MARKETPLACE | plugin_page::INSTALLED => Button::Tab(plugin_page::tab_selected(id)),
        BT_SAVE | BT_MAP_NEW | plugin_page::INSTALL => Button::Primary,
        _ => Button::Secondary,
    };
    paint::button(d, &label, font, sc, style, palette);
}

/// 画显示颜色的按钮.
unsafe fn draw_color(d: &DRAWITEMSTRUCT) {
    let Some((c, font, palette)) = with_ui(|u| {
        let c = match d.CtlID as i32 {
            BT_MASK => u.draft.mask,
            BT_PILL => u.draft.pill,
            BT_TILE => [u.draft.tile[0], u.draft.tile[1], u.draft.tile[2], 255],
            _ => u.draft.ink,
        };
        (c, u.font, paint::palette(u.draft.theme))
    }) else {
        return;
    };
    let dc = d.hDC;
    let mut r = d.rcItem;
    let brush = CreateSolidBrush(COLORREF(rgb(c)));
    FillRect(dc, &r, brush);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let pen = CreatePen(PS_SOLID, 1, palette.swatch_border);
    let old = SelectObject(dc, HGDIOBJ(pen.0));
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let _ = Rectangle(dc, r.left, r.top, r.right, r.bottom);
    SelectObject(dc, old);
    SelectObject(dc, old_brush);
    let _ = DeleteObject(HGDIOBJ(pen.0));
    // 字取和底色反差大的那个
    let lum = (c[0] as u32 * 299 + c[1] as u32 * 587 + c[2] as u32 * 114) / 1000;
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(if lum > 128 { 0x20_2020 } else { 0xF0_F0F0 }));
    SelectObject(dc, HGDIOBJ(font.0));
    let mut s = wide(&format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]));
    let _ = DrawTextW(dc, &mut s, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    if d.itemState.0 & ODS_FOCUS.0 != 0 {
        let _ = DrawFocusRect(dc, &r);
    }
}

unsafe extern "system" fn preview_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            paint_preview(hwnd, dc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        // 截图时 (WM_PRINT) 画到给定的 DC 上
        0x0318 => {
            paint_preview(hwnd, HDC(wp.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 预览: 假装窗口的左半是浅色界面、右半是深色界面, 上面贴几个标签, 盖上遮罩.
fn paint_preview(hwnd: HWND, dc: HDC) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    let (w, h) = (r.right, r.bottom);
    let Some((cfg, sc)) = with_ui(|u| (u.draft.clone(), u.sc)) else { return };
    let family: Vec<u16> = cfg.font.encode_utf16().chain([0]).collect();
    let px = ((cfg.font_px as f32 * sc).round() as i32).max(8);
    // bg 是假装的界面; layer 是盖上去的遮罩和标签, 带透明度, 最后合成到 bg 上
    let (Some(mut bg), Some(mut layer), Some(mut tx)) =
        (Canvas::new(w, h), Canvas::new(w, h), Text::new(256, 48, PCWSTR(family.as_ptr()), px))
    else {
        return;
    };
    let s = |v: i32| (v as f32 * sc).round() as i32;
    let gap = s(12);
    let half = (w - gap) / 2;
    let right = half + gap;
    // 两张预览使用同样的控件位置，便于比对标签在浅色和深色底上的效果。
    gfx::fill(bg.px(), w, h, Rect::wh(0, 0, half, h), [252, 253, 255, 255]);
    gfx::fill(bg.px(), w, h, Rect::wh(right, 0, w - right, h), [32, 39, 51, 255]);
    let widgets = [
        (18, 17, 38, 8, false),
        (18, 43, 80, 28, true),
        (110, 43, 78, 28, true),
        (18, 86, 170, 52, true),
        (30, 98, 134, 4, false),
        (30, 108, 116, 4, false),
        (30, 118, 78, 4, false),
        (18, 154, 170, 25, true),
    ];
    for (x0, face, line) in [(0, [218, 230, 246, 255], [149, 169, 197, 255]), (right, [59, 72, 92, 255], [148, 166, 195, 255])] {
        for (x, y, ww, hh, raised) in widgets {
            gfx::fill(bg.px(), w, h, Rect::wh(x0 + s(x), s(y), s(ww), s(hh)), if raised { face } else { line });
        }
    }
    let view = sample(sc, right);
    app::draw_body(layer.px(), w, h, &mut tx, &view, Pt::new(0, 0), sc, &Style::new(&cfg, sc));
    {
        let (dst, src) = (bg.px(), layer.px());
        for (d, s) in dst.iter_mut().zip(src.iter()) {
            *d = gfx::over(*d, *s);
        }
    }
    gfx::fill(bg.px(), w, h, Rect::wh(half, 0, gap, h), [247, 249, 252, 255]);
    unsafe {
        let _ = BitBlt(dc, 0, 0, w, h, Some(bg.hdc()), 0, 0, SRCCOPY);
    }
}

/// 分别在浅色和深色预览里贴两个按钮、一个文字格和一个输入框。
fn sample(sc: f32, right: i32) -> View {
    let s = |v: i32| (v as f32 * sc).round() as i32;
    let targets = [(18, 43, 80, 28), (110, 43, 78, 28), (18, 86, 170, 52), (18, 154, 170, 25)];
    let labels = logic::labels(targets.len());
    let mut hints = Vec::with_capacity(targets.len() * 2);
    for x0 in [0, right] {
        for (i, (x, y, w, h)) in targets.into_iter().enumerate() {
            hints.push(Hint {
                rect: Rect::wh(x0 + s(x), s(y), s(w), s(h)),
                label: labels[i].clone(),
                #[cfg(any(feature = "diagnostics", test))]
                name: String::new(),
                tile: i == 2,
                screen_text: false,
            });
        }
    }
    let n = hints.len();
    View::Hints {
        area: Rect::default(),
        shift: Pt::default(),
        hints: Arc::new(hints),
        active: Arc::new(vec![true; n]),
        chips: Arc::new(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_navigation_skips_label_appearance_when_screen_labels_are_inactive() {
        let mut plugins = PluginSettings::default();
        plugins.set_enabled("screen_search", false);
        assert_eq!(next_page(&plugins, GENERAL, false), PLUGINS);
        assert_eq!(next_page(&plugins, PLUGINS, true), GENERAL);
        assert_eq!(next_page(&plugins, PLUGINS, false), SHORTCUTS);
        plugins.set_enabled("screen_search", true);
        assert_eq!(next_page(&plugins, GENERAL, false), APPEARANCE);
        assert_eq!(next_page(&plugins, PLUGINS, true), APPEARANCE);
    }

    #[test]
    #[ignore = "opens the settings controls off screen without injecting input"]
    fn appearance_tab_tracks_screen_labels_and_preserves_unsaved_values() {
        unsafe {
            let mut empty = Config::default();
            for plugin in crate::plugins::OFFICIAL { empty.plugins.set_enabled(plugin.id, false); }
            let hwnd = create(empty.clone(), true).expect("offscreen settings window");
            let tab = ctl(hwnd, BT_TAB_KEYS + APPEARANCE as i32);
            let visible = |h| IsWindowVisible(h).as_bool();
            assert!(!visible(tab));
            select_page(hwnd, APPEARANCE);
            assert!(!visible(ctl(hwnd, PV_SAMPLE)));

            let active = Config::default();
            apply_plugins(&active);
            assert!(visible(tab));
            select_page(hwnd, APPEARANCE);
            assert!(visible(ctl(hwnd, PV_SAMPLE)));
            set_text(hwnd, ED_SIZE, "22");

            let mut grid_only = active.clone();
            grid_only.plugins.set_enabled("screen_search", false);
            apply_plugins(&grid_only);
            assert_eq!(with_ui(|u| u.page), Some(PLUGINS));
            assert!(!visible(tab));
            assert!(!visible(ctl(hwnd, PV_SAMPLE)));

            apply_plugins(&active);
            assert_eq!(with_ui(|u| u.page), Some(PLUGINS));
            select_page(hwnd, APPEARANCE);
            assert_eq!(text(hwnd, ED_SIZE), "22");
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    #[ignore = "opens the settings controls off screen without injecting input"]
    fn settings_hide_inactive_plugins_without_discarding_drafts() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let mut active = Config::default();
            let grid = active.maps.len();
            active.maps.push(("f9".into(), "{keyhelm:grid}".into()));
            active.maps.push(("f10".into(), "{keyhelm:hints}".into()));
            let hwnd = create(active.clone(), true).expect("offscreen settings window");
            let original = with_ui(|u| u.draft.maps.clone()).unwrap();
            let visible = |id| IsWindowVisible(ctl(hwnd, id)).as_bool();
            assert!(visible(CB_KIND));
            set_text(hwnd, ED_TRIG, "f21");
            select_page(hwnd, GENERAL);
            set_text(hwnd, ED_MOVE, "rctrl");
            set_text(hwnd, ED_SPEED, "175");

            let mut limited = active.clone();
            for id in ["screen_search", "mouse", "remap"] { limited.plugins.set_enabled(id, false); }
            apply_plugins(&limited);
            assert_eq!(win(), hwnd);
            for id in [ST_PLUGIN_CONTROLS, ED_TRIGGER, ST_MOVE_KEY, ED_MOVE, ED_SPEED, ED_LEADER, ED_WAIT] {
                assert!(!visible(id), "hidden control {id}");
            }
            for id in [ED_LAUNCHER, CB_LANG, CB_THEME] {
                assert!(visible(id), "visible control {id}");
            }

            select_page(hwnd, SHORTCUTS);
            assert!(!visible(CB_KIND));
            assert!(!visible(BT_SYNTAX));
            assert!(visible(BT_REVERT));
            assert_eq!(send(hwnd, LB_MAPS, LB_GETCOUNT, 0, 0), 0);
            assert_eq!(text(hwnd, ED_TRIG), "f21");
            assert_eq!(with_ui(|u| u.draft.maps.clone()).unwrap(), original);

            apply_plugins(&active);
            assert!(visible(CB_KIND));
            assert!(visible(CK_DOUBLE));
            assert_eq!(text(hwnd, ED_TRIG), "f21");
            select_page(hwnd, GENERAL);
            assert!(visible(ED_MOVE));
            assert_eq!(text(hwnd, ED_MOVE), "rctrl");
            assert_eq!(text(hwnd, ED_SPEED), "175");
            // 动态插件设置只同步按插件页新保存的字段。
            select_page(hwnd, PLUGINS);
            active.speed = 215;
            apply_plugins(&active);
            assert_eq!(text(hwnd, ED_SPEED), "215");
            assert_eq!(text(hwnd, ED_MOVE), "rctrl");
            assert_eq!(with_ui(|u| u.draft.speed), Some(215));

            select_page(hwnd, SHORTCUTS);
            limited.plugins.set_enabled("screen_search", true);
            apply_plugins(&limited);
            load_editor(hwnd, Some(grid));
            assert!(visible(CB_ACTION));
            assert!(!visible(CB_KIND));
            assert!(!visible(CK_DOUBLE));
            assert!(!visible(CK_PASS));
            assert_eq!(send(hwnd, CB_ACTION, CB_GETCOUNT, 0, 0), 2);
            assert_eq!(text(hwnd, CB_ACTION), "进入九宫格");
            assert_eq!(primary_value(hwnd, Kind::Command, false), "{keyhelm:grid}");
            assert_eq!(with_ui(|u| u.draft.maps.clone()).unwrap(), original);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    #[ignore = "opens the settings controls off screen without injecting input"]
    fn settings_window_edits_and_filters_shortcuts() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let hwnd = create(Config::default(), true).expect("offscreen settings window");
            let original = with_ui(|u| u.draft.maps.len()).unwrap();
            assert!(IsWindowVisible(ctl(hwnd, LB_MAPS)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, ED_TRIGGER)).as_bool());

            // 走录制结果、通用程序表单和 [pass] 的真实控件通知，不启动脚本。
            assert_eq!(send(hwnd, CB_KIND, CB_GETCOUNT, 0, 0), 5);
            new_map(hwnd);
            start_rec(hwnd, ED_TRIG, true);
            rec_done(hwnd, WPARAM(0x1b), LPARAM(0));
            assert_eq!(text(hwnd, ED_TRIG), "esc");
            change_kind(hwnd, Kind::Program);
            set_text(hwnd, ED_ACT, "powershell.exe");
            set_text(hwnd, ED_ARGS, r#"-NoProfile -NonInteractive -File "D:\My Scripts\Switch-EnglishInput.ps1""#);
            set_check(hwnd, CK_PASS, true);
            edited(hwnd);
            assert!(commit_editor(hwnd));
            let entry = with_ui(|u| u.draft.maps[original].clone()).unwrap();
            assert_eq!(entry.0, "esc [pass]");
            assert_eq!(keys::parse_run(&entry.1, true).unwrap().unwrap().args[3], r"D:\My Scripts\Switch-EnglishInput.ps1");
            set_text(hwnd, ED_SEARCH, "switch-english");
            assert_eq!(send(hwnd, LB_MAPS, LB_GETCOUNT, 0, 0), 1);

            new_map(hwnd);
            set_text(hwnd, ED_TRIG, "esc");
            set_text(hwnd, ED_ACT, "left");
            assert!(!commit_editor(hwnd));
            assert_eq!(with_ui(|u| u.conflict).flatten(), Some(original));
            command(hwnd, WPARAM(BT_CONFLICT as usize));
            assert_eq!(with_ui(|u| u.editing).flatten(), Some(original));
            assert_eq!(with_ui(|u| u.kind), Some(Kind::Program));
            assert_eq!(text(hwnd, ED_ACT), "powershell.exe");
            assert!(text(hwnd, ED_ARGS).contains("-File"));
            assert!(checked(hwnd, CK_PASS));

            new_map(hwnd);
            set_text(hwnd, ED_TRIG, "ctrl+f10");
            change_kind(hwnd, Kind::Raw);
            set_text(hwnd, ED_ACT, "{keyhelm:grid}");
            assert!(commit_editor(hwnd));
            assert_eq!(with_ui(|u| u.draft.maps[original + 1].1.clone()).unwrap(), "{keyhelm:grid}");
            load_editor(hwnd, Some(original + 1));
            assert_eq!(with_ui(|u| u.kind), Some(Kind::Command));
            assert_eq!(primary_value(hwnd, Kind::Command, false), "{keyhelm:grid}");
            load_editor(hwnd, Some(original));

            select_page(hwnd, GENERAL);
            assert!(!IsWindowVisible(ctl(hwnd, LB_MAPS)).as_bool());
            assert!(IsWindowVisible(ctl(hwnd, ED_TRIGGER)).as_bool());
            let bounds = |id| {
                let mut r = RECT::default();
                GetWindowRect(ctl(hwnd, id), &mut r).unwrap();
                r
            };
            let dimensions = |id| {
                let r = bounds(id);
                (r.right - r.left, r.bottom - r.top)
            };
            let launcher = dimensions(ED_LAUNCHER);
            // 比较实际 HWND 的尺寸，覆盖原生组合框收起后的边框和 DPI 缩放。
            assert_eq!(dimensions(CB_LANG), launcher);
            assert_eq!(dimensions(CB_THEME), launcher);
            assert_eq!(dimensions(ED_SPEED).1, launcher.1);
            for id in [ED_LAUNCHER, ED_SPEED] {
                let control = ctl(hwnd, id);
                let (mut client, mut origin) = (RECT::default(), Default::default());
                GetClientRect(control, &mut client).unwrap();
                assert!(ClientToScreen(control, &mut origin).as_bool());
                let frame = bounds(id);
                let (top, bottom) = (origin.y - frame.top, frame.bottom - origin.y - client.bottom);
                assert!(top > 0 && bottom > 0 && (top - bottom).abs() <= 1);
            }
            send(hwnd, CB_LANG, CB_SETCURSEL, 1, 0);
            command(hwnd, WPARAM((CB_LANG as usize) | ((CBN_SELCHANGE as usize) << 16)));
            assert_eq!(text(hwnd, BT_SAVE), "Save settings");
            assert!(!IsWindowVisible(ctl(hwnd, LB_MAPS)).as_bool());
            send(hwnd, CB_LANG, CB_SETCURSEL, 0, 0);
            command(hwnd, WPARAM((CB_LANG as usize) | ((CBN_SELCHANGE as usize) << 16)));

            // 主题下拉: 切到深色立即写进草稿, 选项文字跟随语言。
            assert_eq!(with_ui(|u| u.draft.theme), Some(Theme::Light));
            assert_eq!(send(hwnd, CB_THEME, CB_GETCURSEL, 0, 0), 0);
            send(hwnd, CB_THEME, CB_SETCURSEL, 1, 0);
            command(hwnd, WPARAM((CB_THEME as usize) | ((CBN_SELCHANGE as usize) << 16)));
            assert_eq!(with_ui(|u| u.draft.theme), Some(Theme::Dark));
            assert_eq!(with_ui(|u| u.draft.to_text().contains("theme = dark")).unwrap_or(false), true);
            send(hwnd, CB_THEME, CB_SETCURSEL, 0, 0);
            command(hwnd, WPARAM((CB_THEME as usize) | ((CBN_SELCHANGE as usize) << 16)));
            assert_eq!(with_ui(|u| u.draft.theme), Some(Theme::Light));

            // 本地视觉校验可将三个页面写到调用者指定的临时目录。
            if let Some(out) = std::env::var_os("KEYHELM_SETTINGS_PREVIEW_DIR") {
                let out = Path::new(&out);
                std::fs::create_dir_all(out).unwrap();
                send(hwnd, CB_LANG, CB_SETCURSEL, 1, 0);
                command(hwnd, WPARAM((CB_LANG as usize) | ((CBN_SELCHANGE as usize) << 16)));
                for (page, name) in [(SHORTCUTS, "shortcuts.png"), (GENERAL, "controls.png"), (APPEARANCE, "appearance.png")] {
                    select_page(hwnd, page);
                    capture_window(hwnd, &out.join(name)).unwrap();
                }
                send(hwnd, CB_THEME, CB_SETCURSEL, 1, 0);
                command(hwnd, WPARAM((CB_THEME as usize) | ((CBN_SELCHANGE as usize) << 16)));
                for (page, name) in [(SHORTCUTS, "shortcuts-dark.png"), (GENERAL, "controls-dark.png"), (APPEARANCE, "appearance-dark.png")] {
                    select_page(hwnd, page);
                    capture_window(hwnd, &out.join(name)).unwrap();
                }
                send(hwnd, CB_THEME, CB_SETCURSEL, 0, 0);
                command(hwnd, WPARAM((CB_THEME as usize) | ((CBN_SELCHANGE as usize) << 16)));
                send(hwnd, CB_LANG, CB_SETCURSEL, 0, 0);
                command(hwnd, WPARAM((CB_LANG as usize) | ((CBN_SELCHANGE as usize) << 16)));
            }
            select_page(hwnd, APPEARANCE);
            assert!(IsWindowVisible(ctl(hwnd, PV_SAMPLE)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, ED_TRIGGER)).as_bool());

            select_page(hwnd, PLUGINS);
            assert!(IsWindowVisible(ctl(hwnd, plugin_page::LIST)).as_bool());
            assert_eq!(send(hwnd, plugin_page::LIST, LB_GETCOUNT, 0, 0), crate::plugins::OFFICIAL.len() as isize);
            assert!(!IsWindowVisible(ctl(hwnd, PV_SAMPLE)).as_bool());

            select_page(hwnd, GENERAL);
            assert_eq!(text(hwnd, ED_LAUNCHER), "alt+ctrl");
            start_rec(hwnd, ED_LAUNCHER, true);
            rec_done(hwnd, WPARAM(0x20), LPARAM(keys::trigger_mod(0xa2) as isize));
            // Space 是现有 Leader，但录制启动器时应当作为普通主键。
            assert_eq!(text(hwnd, ED_LAUNCHER), "lctrl+space");
            assert_eq!(with_ui(|u| u.draft.launcher).flatten(),
                keys::parse_launcher_shortcut("lctrl+space", false).unwrap());
            start_rec(hwnd, ED_MOVE, false);
            rec_done(hwnd, WPARAM(0x5c), LPARAM(0));
            assert_eq!(text(hwnd, ED_MOVE), "rwin");
            set_text(hwnd, ED_TRIGGER, "f20");
            set_text(hwnd, ED_MOVE, "rctrl");
            set_text(hwnd, ED_LEADER, "lwin");
            select_page(hwnd, SHORTCUTS);
            new_map(hwnd);
            start_rec(hwnd, ED_TRIG, true);
            rec_done(hwnd, WPARAM(0x5b), LPARAM(keys::trigger_mod(0xa4) as isize));
            assert_eq!(text(hwnd, ED_TRIG), "lalt+leader");
            set_text(hwnd, ED_ACT, "left");
            // 左 Alt 规则可覆盖通用 Alt 规则，右 Alt 继续使用原绑定。
            assert!(commit_editor(hwnd));

            new_map(hwnd);
            start_rec(hwnd, ED_TRIG, true);
            rec_done(hwnd, WPARAM(0x5c), LPARAM(0));
            assert_eq!(text(hwnd, ED_TRIG), "rwin");
            set_text(hwnd, ED_ACT, "right");
            assert!(commit_editor(hwnd));
            // 序列化后右 Win 不应和配置为 Leader 的左 Win 混淆。
            let ini = with_ui(|u| u.draft.to_text()).unwrap();
            let round_trip = Config::from_text(&ini);
            assert_eq!(round_trip.maps.last().unwrap().0, "rwin");
            assert!(round_trip.table.maps.iter().any(|mapping| !mapping.chord.leader && mapping.chord.exact_key && mapping.chord.key == 0x5c));
            let _ = DestroyWindow(hwnd);
        }
    }
}
