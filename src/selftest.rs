//! 自测 (`KeyHelm selftest`).
//!
//! 自己开一个带标准控件的测试窗口, 把整条链路跑一遍: UIA 扫描 -> 标签 -> 状态机 -> 注入输入 -> 低级钩子 -> 覆盖层.
//! 每次注入点击前都先确认落点确实是测试窗口, 不是就跳过, 所以不会点到别的东西.
//! 测试窗口会短暂抢到前台; 结束后恢复原来的前台窗口和鼠标位置.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::gfx::{self, Canvas, Text};
use crate::plugins::grid::{self, Grid};
use crate::overlay::Overlay;
use crate::plugins::screen_search::{logic, uia::Uia};
use crate::util::{self, Pt, Rect, vk};
use crate::{app, diag, hook, input};
use crate::app::{Shared, View};
use crate::config::Config;
use crate::logic::{chip, Act, Mods, Step};
use crate::plugins::screen_search::logic::{Hint, Picker};

const NAMES: [&str; 12] = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliet", "Kilo", "Lima"];
/// 画布里那个可以拖动的方块的大小.
const BOX: (i32, i32) = (90, 56);

#[derive(Clone, Copy, Default)]
struct Counters {
    clicks: [u32; 12],
    right: u32,
    middle: u32,
    dbl: u32,
    /// 顶层窗口收到几次"要右键菜单" (右键点在按钮这类子窗口上时数这个).
    menu: u32,
    wheel: i32,
    /// 最近一次左键按下的位置, 画布客户区坐标.
    last_left: Option<Pt>,
    /// 方块的位置, 画布客户区坐标.
    box_pos: Pt,
    /// 正在拖方块时, 按下点相对方块左上角的偏移.
    grab: Option<Pt>,
}

thread_local! {
    static T: RefCell<Counters> = RefCell::new(Counters { box_pos: Pt::new(60, 60), ..Default::default() });
    static HANDLES: RefCell<(isize, isize, isize)> = const { RefCell::new((0, 0, 0)) };
}

fn counters() -> Counters {
    T.with(|t| *t.borrow())
}

fn ptr_hwnd(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

fn add(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x + b.x, a.y + b.y)
}

fn dist(a: Pt, b: Pt) -> i32 {
    (a.x - b.x).abs().max((a.y - b.y).abs())
}

fn client_point(lp: LPARAM) -> Pt {
    Pt::new((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn box_rect(p: Pt) -> Rect {
    Rect::wh(p.x, p.y, BOX.0, BOX.1)
}

unsafe fn paint(hwnd: HWND, dc: HDC) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
    let gray = CreateSolidBrush(COLORREF(0x00C8_C8C8));
    let dark = CreateSolidBrush(COLORREF(0x0040_4040));
    FillRect(dc, &rc, white);
    let b = box_rect(T.with(|t| t.borrow().box_pos));
    let bx = RECT { left: b.l, top: b.t, right: b.r, bottom: b.b };
    FillRect(dc, &bx, gray);
    FrameRect(dc, &bx, dark);
    let _ = DeleteObject(HGDIOBJ(white.0));
    let _ = DeleteObject(HGDIOBJ(gray.0));
    let _ = DeleteObject(HGDIOBJ(dark.0));
}

unsafe extern "system" fn canvas_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = client_point(lp);
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            paint(hwnd, dc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            T.with(|t| {
                let mut t = t.borrow_mut();
                t.last_left = Some(p);
                if msg == WM_LBUTTONDBLCLK {
                    t.dbl += 1;
                }
                if box_rect(t.box_pos).contains(p) {
                    t.grab = Some(Pt::new(p.x - t.box_pos.x, p.y - t.box_pos.y));
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // 看 grab 而不是 wparam 里的按键状态: 取消息时左键可能已经抬起了
            let moved = T.with(|t| {
                let mut t = t.borrow_mut();
                match t.grab {
                    Some(o) => {
                        t.box_pos = Pt::new(p.x - o.x, p.y - o.y);
                        true
                    }
                    None => false,
                }
            });
            if moved {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            T.with(|t| t.borrow_mut().grab = None);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            T.with(|t| t.borrow_mut().right += 1);
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            T.with(|t| t.borrow_mut().middle += 1);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            T.with(|t| t.borrow_mut().wheel += (wp.0 >> 16) as i16 as i32);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn parent_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as usize;
            if (100..112).contains(&id) {
                T.with(|t| t.borrow_mut().clicks[id - 100] += 1);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            // 底下留一行不是控件的字: 读无障碍树那一种检测漏掉它, 屏幕文字检测能读到
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
            FillRect(dc, &rc, white);
            let _ = DeleteObject(HGDIOBJ(white.0));
            let mut tr = RECT { left: 20, top: 612, right: 460, bottom: 652 };
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x20_2020));
            let font = CreateFontW(-30, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Microsoft YaHei UI"));
            let old = SelectObject(dc, HGDIOBJ(font.0));
            let mut s: Vec<u16> = "Canvas text 4815\0".encode_utf16().collect();
            let _ = DrawTextW(dc, &mut s, &mut tr, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            T.with(|t| t.borrow_mut().menu += 1);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 建测试窗口: 12 个按钮、1 个输入框、1 块能拖方块的画布. 返回顶层窗口.
unsafe fn make_window() -> Option<HWND> {
    let inst = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default());
    let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
    let classes: [(PCWSTR, WNDPROC, WNDCLASS_STYLES); 2] = [
        (w!("KeyHelm_test"), Some(parent_proc), WNDCLASS_STYLES(0)),
        (w!("KeyHelm_test_canvas"), Some(canvas_proc), CS_DBLCLKS),
    ];
    for (name, proc, style) in classes {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: cursor,
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }

    let work = util::monitor_work(util::cursor_pos().unwrap_or_default());
    // 最底下一行 (y 612 起) 留给一行不是控件的字
    let (ww, wh) = (800, 710);
    let root = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        w!("KeyHelm_test"),
        w!("KeyHelm selftest"),
        WS_OVERLAPPEDWINDOW & !WS_THICKFRAME & !WS_MAXIMIZEBOX & !WS_MINIMIZEBOX,
        work.center().x - ww / 2,
        work.center().y - wh / 2,
        ww,
        wh,
        None,
        None,
        Some(inst),
        None,
    )
    .ok()?;
    let _ = ShowWindow(root, SW_SHOWNOACTIVATE);

    let canvas;
    let edit;
    for i in 0..12 {
        let (col, row) = (i % 4, i / 4);
        let wide: Vec<u16> = format!("{}\0", NAMES[i]).encode_utf16().collect();
        let _ = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(wide.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            20 + col as i32 * 190,
            16 + row as i32 * 50,
            170,
            38,
            Some(root),
            Some(HMENU((100 + i) as isize as *mut c_void)),
            Some(inst),
            None,
        );
    }
    edit = CreateWindowExW(
        WINDOW_EX_STYLE(WS_EX_CLIENTEDGE.0),
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE((ES_LEFT | ES_AUTOHSCROLL) as u32),
        20,
        176,
        420,
        26,
        Some(root),
        Some(HMENU(200isize as *mut c_void)),
        Some(inst),
        None,
    )
    .map(|h| h.0 as isize)
    .unwrap_or(0);
    canvas = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("KeyHelm_test_canvas"),
        w!(""),
        WS_CHILD | WS_VISIBLE,
        20,
        216,
        752,
        384,
        Some(root),
        Some(HMENU(300isize as *mut c_void)),
        Some(inst),
        None,
    )
    .map(|h| h.0 as isize)
    .unwrap_or(0);
    HANDLES.with(|h| *h.borrow_mut() = (root.0 as isize, canvas, edit));
    Some(root)
}

fn handles() -> (HWND, HWND, HWND) {
    HANDLES.with(|h| {
        let (r, c, e) = *h.borrow();
        (ptr_hwnd(r), ptr_hwnd(c), ptr_hwnd(e))
    })
}

/// 落点处是不是测试窗口 (或它的子窗口).
fn at_point(p: Pt) -> bool {
    let (root, _, _) = handles();
    let h = unsafe { WindowFromPoint(POINT { x: p.x, y: p.y }) };
    !h.is_invalid() && !root.is_invalid() && unsafe { GetAncestor(h, GA_ROOT) } == root
}

/// 只在落点确实是测试窗口时才执行 `f`.
fn guarded(p: Pt, what: &str, f: impl FnOnce()) -> bool {
    if at_point(p) {
        f();
        true
    } else {
        diag::say(format!("skip {what}: the test window is not at {:?}", p));
        false
    }
}

fn pump(ms: u32) {
    let end = Instant::now() + Duration::from_millis(ms as u64);
    loop {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait(ms: u32, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms as u64);
    loop {
        pump(4);
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return done();
        }
    }
}

fn edit_text(edit: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(edit, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

/// 像真键盘那样敲一个键 (外部注入, 钩子看得到).
fn tap_key(key: u16, extended: bool) {
    input::inject_external(key, false, extended);
    pump(30);
    input::inject_external(key, true, extended);
    pump(40);
}

/// 点一下右 Win.
fn tap_rwin() {
    input::inject_external(vk::RWIN as u16, false, true);
    pump(40);
    input::inject_external(vk::RWIN as u16, true, true);
    pump(60);
}

/// 模式已经起来并且扫描结束了 (既不是空的, 也不是加载中).
fn mode_up(shared: &Shared) -> bool {
    !matches!(*shared.view.lock().unwrap(), View::Empty | View::Loading { .. })
}

/// 覆盖层窗口现在是否存在.
fn overlay_alive() -> bool {
    unsafe { FindWindowExW(None, None, w!("KeyHelm_overlay"), PCWSTR::null()).is_ok() }
}

/// 让界面线程退出.
unsafe fn stop_ui(shared: &Shared) {
    let ui = ptr_hwnd(shared.ui_hwnd.load(Relaxed));
    if ui.0 as isize > 0 {
        let tid = GetWindowThreadProcessId(ui, None);
        if tid != 0 {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// 把按键字符喂给 hints 状态机, 返回最后一个非 Stay 的结果.
fn feed(p: &mut Picker, keys: &str, mods: Mods) -> Step {
    let mut last = Step::Stay;
    for c in keys.chars() {
        last = p.feed(c.to_ascii_uppercase() as u32, mods);
        if !matches!(last, Step::Stay) {
            break;
        }
    }
    last
}

fn feed_grid(g: &mut Grid, keys: &[u8]) -> Step {
    let mut last = Step::Stay;
    for &k in keys {
        last = g.feed(k as u32, Mods::default());
    }
    last
}

fn go(step: Step) -> Option<Act> {
    match step {
        Step::Go(a) | Step::Do(a) => Some(a),
        _ => None,
    }
}

fn do_act(pt: Pt, what: &str, step: Step) -> bool {
    let Some(a) = go(step) else {
        diag::say(format!("FAIL {what}: state machine did not produce an action ({step:?})"));
        return false;
    };
    let ok = guarded(pt, what, || input::actuate(a));
    pump(140);
    ok
}

fn hint_label(view: &View, name: &str) -> Option<String> {
    if let View::Hints { hints, .. } = view {
        hints.iter().find(|h| h.name == name).map(|h| h.label.clone())
    } else {
        None
    }
}

/// 把屏幕上的一块区域拷进一张画布 (不透明).
unsafe fn capture(area: Rect) -> Option<Canvas> {
    let mut cv = Canvas::new(area.w(), area.h())?;
    let screen = GetDC(None);
    let _ = BitBlt(cv.hdc(), 0, 0, area.w(), area.h(), Some(screen), area.l, area.t, SRCCOPY | CAPTUREBLT);
    ReleaseDC(None, screen);
    let _ = GdiFlush();
    for p in cv.px().iter_mut() {
        *p |= 0xFF00_0000;
    }
    Some(cv)
}

/// 收尾: 关测试窗口, 恢复前台窗口和鼠标位置.
struct Guard {
    root: HWND,
    prev_cursor: Option<Pt>,
    prev_fg: HWND,
}

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            if !self.root.is_invalid() {
                let _ = DestroyWindow(self.root);
            }
            if let Some(p) = self.prev_cursor {
                let _ = SetCursorPos(p.x, p.y);
            }
            if !self.prev_fg.is_invalid() {
                let _ = SetForegroundWindow(self.prev_fg);
            }
        }
    }
}

pub fn run(png: &Path, budget: Duration) -> i32 {
    let mut fails = 0usize;
    macro_rules! check {
        ($name:literal, $cond:expr, $($arg:tt)*) => {{
            let ok = $cond;
            diag::say(format!("{} {:<20} {}", if ok { "ok  " } else { "FAIL" }, $name, format!($($arg)*)));
            if !ok { fails += 1; }
        }};
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let (m_start, w_start, _) = util::mem_info();
    let mut guard = Guard {
        root: HWND::default(),
        prev_cursor: util::cursor_pos(),
        prev_fg: unsafe { GetForegroundWindow() },
    };
    let root = match unsafe { make_window() } {
        Some(r) => r,
        None => {
            diag::say("FAIL create            the test window could not be created");
            return 1;
        }
    };
    guard.root = root;
    pump(150);

    let vs = util::virtual_screen();
    let dpi = unsafe { GetDpiForSystem() };
    let sc = dpi as f32 / 96.0;
    // 标签按默认设置画 (这份自测不改设置)
    let cfg = Config::default();
    let root_rect = util::window_rect(root).unwrap_or_default();
    let area = root_rect.intersect(vs);
    check!("screen", !area.is_empty(), "virtual screen {:?}, dpi {}", vs, dpi);

    let (_, canvas, edit) = handles();
    let canvas_rect = util::window_rect(canvas).unwrap_or_default();
    let edit_rect = util::window_rect(edit).unwrap_or_default();
    let origin = canvas_rect.top_left();

    // 1. 点一下输入框: 测试窗口成为前台, 键盘焦点落在输入框里.
    //    之后凡是本该被钩子吞掉的按键, 漏过去就会出现在这个输入框里.
    if guarded(edit_rect.center(), "activate", || input::click(edit_rect.center(), 0, 1)) {
        pump(150);
    } else {
        fails += 1;
    }
    let fg_is_test = unsafe { GetForegroundWindow() } == root;
    check!("foreground", fg_is_test, "the test window took the foreground");

    // 2. UIA 扫描
    let cancel = AtomicBool::new(false);
    let uia = Uia::new();
    let mut scan = None;
    match &uia {
        Ok(u) => match u.scan(root, budget, &cancel) {
            Ok(s) => {
                diag::say(format!("     uia.scan         {} nodes in {} ms (cold: first scan of this window)", s.visited, s.ms));
                scan = Some(s);
            }
            Err(e) => {
                diag::say(format!("FAIL uia.scan         {e}"));
                fails += 1;
            }
        },
        Err(e) => {
            diag::say(format!("FAIL uia.init         {e}"));
            fails += 1;
        }
    }
    if let Ok(u) = &uia {
        if let Ok((n, ms, truncated)) = u.naive(root, budget.mul_f32(4.0)) {
            diag::say(format!(
                "     uia.naive        {} nodes in {} ms{} (comparison: no cache, 4 property calls per node)",
                n,
                ms,
                if truncated { ", stopped at budget" } else { "" }
            ));
        }
        // 第一次扫描要跨进程建连, 偏慢; 连接热了以后再量一次, 才能和 naive 公平比较
        if let Ok(s) = u.scan(root, budget, &cancel) {
            diag::say(format!("     uia.scan         {} nodes in {} ms (warm)", s.visited, s.ms));
        }
    }

    // 3. 标签
    let mut hints: Vec<Hint> = Vec::new();
    if let Some(s) = scan.as_ref() {
        hints = logic::build_hints(&s.cands, &s.texts, area);
        let input = edit_rect.intersect(area);
        check!(
            "uia.edit.hint",
            hints.iter().any(|h| !h.tile && h.rect.intersect(input).area() > input.area() / 2)
                && hints.iter().all(|h| !h.tile || !input.contains(h.rect.center())),
            "the edit control has a regular label without text tiles"
        );
        let missing: Vec<&str> = NAMES
            .iter()
            .copied()
            .filter(|n| !hints.iter().any(|h| h.name == *n))
            .collect();
        check!(
            "uia.hints",
            missing.is_empty(),
            "{} targets, {} text tiles; buttons not found: {:?}",
            hints.len(),
            hints.iter().filter(|h| h.tile).count(),
            missing
        );
    }

    // 4. hints 状态机 -> 真实点击
    if let Some(h) = hints.iter().find(|h| h.name == "Alpha").cloned() {
        T.with(|t| t.borrow_mut().clicks = [0; 12]);
        let mut p = Picker::new();
        p.set(hints.clone(), String::new());
        let step = feed(&mut p, &h.label, Mods::default());
        let done = do_act(h.rect.center(), "pick.click", step);
        let clicks = counters().clicks[0];
        check!("pick.click", done && clicks == 1, "label \"{}\" clicked Alpha {} time(s)", h.label, clicks);
    }

    // 5. 点击变体: 用一个盖住整块画布的合成标签
    let center = canvas_rect.center();
    let canvas_hint = || Hint { rect: canvas_rect, label: "s".into(), name: "canvas".into(), tile: false, screen_text: false };
    let mut p = Picker::new();
    p.set(vec![canvas_hint()], String::new());
    let before = counters();
    let done = do_act(center, "pick.right", feed(&mut p, "4S", Mods::default()));
    let after = counters();
    check!("pick.right", done && after.right == before.right + 1, "4 + label = right click");

    let mut p = Picker::new();
    p.set(vec![canvas_hint()], String::new());
    let before = counters();
    let done = do_act(center, "pick.double", feed(&mut p, "2S", Mods::default()));
    let after = counters();
    check!("pick.double", done && after.dbl == before.dbl + 1, "2 + label = double click");

    let mut p = Picker::new();
    p.set(vec![canvas_hint()], String::new());
    let before = counters();
    let done = do_act(center, "pick.select", feed(&mut p, "3S", Mods::default()));
    check!("pick.select", done && counters().dbl == before.dbl + 1, "3 + label = triple click (select the text there)");

    let mut p = Picker::new();
    p.set(vec![canvas_hint()], String::new());
    let before = counters();
    let done = do_act(center, "pick.middle", feed(&mut p, "6S", Mods::default()));
    let after = counters();
    check!("pick.middle", done && after.middle == before.middle + 1, "6 + label = middle click");

    let mut p = Picker::new();
    p.set(vec![canvas_hint()], String::new());
    let before = counters();
    let done = do_act(center, "pick.hover", feed(&mut p, "5S", Mods::default()));
    let there = wait(300, || util::cursor_pos() == Some(center));
    let after = counters();
    check!(
        "pick.hover",
        done && there && after.right == before.right && after.dbl == before.dbl && after.middle == before.middle,
        "Alt + label only moves the pointer (cursor {:?})",
        util::cursor_pos()
    );

    let mut p = Picker::new();
    p.set(vec![hint_at(origin, Pt::new(20, 20), "s"), hint_at(origin, Pt::new(600, 300), "f")], String::new());
        let step = feed(&mut p, "FSD", Mods::default());
        check!(
            "pick.drag",
            matches!(step, Step::Go(Act::Drag { from, to }) if from == add(origin, Pt::new(25, 25)) && to == add(origin, Pt::new(605, 305))),
            "f + two labels = drag from the first to the second ({step:?})"
        );

    // 6. 网格
    let want = add(origin, Pt::new(300, 260));
    let keys = grid::keys_to(canvas_rect, want, 7);
    let mut g = Grid::new(canvas_rect);
    let stayed = keys.iter().all(|&k| g.feed(k as u32, Mods::default()) == Step::Stay);
    check!(
        "grid.zoom",
        stayed && dist(g.rect.center(), want) <= 2,
        "7 keys reach {:?} from {:?}",
        want,
        g.rect.center()
    );
    let pt = g.rect.center();
    let done = do_act(pt, "grid.click", g.feed(vk::SPACE as u32, Mods::default()));
    let got = counters().last_left;
    check!(
        "grid.click",
        done && got.is_some_and(|c| dist(add(origin, c), want) <= 2),
        "Space = left click at {:?} (canvas saw {:?})",
        want,
        got
    );

    let mut g = Grid::new(canvas_rect);
    feed_grid(&mut g, &grid::keys_to(canvas_rect, add(origin, Pt::new(520, 300)), 7));
    let before = counters();
    let done = do_act(g.rect.center(), "grid.right", g.feed(vk::SPACE as u32, Mods { shift: true, ..Default::default() }));
    check!("grid.right", done && counters().right == before.right + 1, "Shift + Space = right click");

    let mut g = Grid::new(canvas_rect);
    feed_grid(&mut g, &grid::keys_to(canvas_rect, add(origin, Pt::new(620, 90)), 7));
    let before = counters();
    let done = do_act(g.rect.center(), "grid.double", feed_grid(&mut g, &[b'2', vk::SPACE as u8]));
    check!("grid.double", done && counters().dbl == before.dbl + 1, "2 then Space = double click");

    let mut g = Grid::new(canvas_rect);
    feed_grid(&mut g, &grid::keys_to(canvas_rect, add(origin, Pt::new(620, 150)), 7));
    let before = counters();
    let done = do_act(g.rect.center(), "grid.middle", feed_grid(&mut g, &[b'6', vk::SPACE as u8]));
    check!("grid.middle", done && counters().middle == before.middle + 1, "6 then Space = middle click");

    // 拖拽: 抓起方块, 回到整块画布, 再走到落点, 空格放下
    let box0 = counters().box_pos;
    let from = add(add(origin, box0), Pt::new(BOX.0 / 2, BOX.1 / 2));
    let to = add(origin, Pt::new(460, 230));
    let mut g = Grid::new(canvas_rect);
    feed_grid(&mut g, &grid::keys_to(canvas_rect, from, 7));
    let grab = go(g.feed(b'F' as u32, Mods::default()));
    let mut dragged = matches!(grab, Some(Act::Press { down: true, .. }));
    if dragged {
        dragged = do_act(from, "grid.drag", Step::Do(grab.unwrap()));
        g.reset();
        feed_grid(&mut g, &grid::keys_to(canvas_rect, to, 7));
        let drop = g.feed(vk::SPACE as u32, Mods::default());
        dragged &= matches!(drop, Step::Go(Act::Press { down: false, .. }));
        dragged &= do_act(to, "grid.drag", drop);
    }
    let moved = counters().box_pos;
    let expect = Pt::new(to.x - origin.x - BOX.0 / 2, to.y - origin.y - BOX.1 / 2);
    check!(
        "grid.drag",
        dragged && dist(moved, expect) <= 3,
        "the box moved from {:?} to {:?} (expected {:?})",
        box0,
        moved,
        expect
    );

    // 7. 滚轮
    if guarded(center, "wheel", || input::move_abs(center)) {
        wait(300, || util::cursor_pos() == Some(center));
        let before = counters().wheel;
        input::wheel(240);
        input::pause(40);
        input::wheel(-120);
        pump(80);
        check!("input.wheel", counters().wheel == before + 120, "wheel total {}", counters().wheel);
    } else {
        fails += 1;
    }

    // 8. 绝对坐标是否落点精确
    let mut exact = true;
    for p in [add(origin, Pt::new(3, 5)), add(origin, Pt::new(700, 340)), center] {
        input::move_abs(p);
        if !wait(300, || util::cursor_pos() == Some(p)) {
            exact = false;
            diag::say(format!("     move_abs         wanted {:?}, cursor at {:?}", p, util::cursor_pos()));
        }
    }
    check!("input.exact", exact, "absolute moves land on the exact pixel");

    // 9. 连续移动
    let start = util::cursor_pos().unwrap_or_default();
    let mouse = crate::plugins::mouse::Control::default();
    let mut worker = crate::plugins::mouse::Worker::default();
    mouse.set_move(b'W', true);
    for _ in 0..25 {
        worker.step(&mouse, Duration::from_millis(8));
        std::thread::sleep(Duration::from_millis(8));
    }
    mouse.set_move(b'W', false);
    worker.step(&mouse, Duration::from_millis(8));
    pump(80);
    let end = util::cursor_pos().unwrap_or_default();
    check!(
        "input.move",
        end.y < start.y && start.y - end.y < 900 && (end.x - start.x).abs() <= 1,
        "W for 200 ms moved the cursor up {} px",
        start.y - end.y
    );

    // 10. 整条链路: 真钩子 + 真界面线程 + 输入线程, 全靠"外部"注入的按键驱动.
    //     界面线程自己扫描、自己画覆盖层, 和常驻模式完全一样.
    let shared = Shared::new(budget);
    let (tx, rx) = mpsc::channel();
    let input_thread = input::spawn_loop(rx, shared.clone());
    let ui_shared = shared.clone();
    let ui_thread = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || app::ui_loop(ui_shared))
        .expect("spawn ui thread");
    let ui_up = wait(3000, || shared.ui_hwnd.load(Relaxed) != 0) && shared.ui_hwnd.load(Relaxed) > 0;
    let inst = if ui_up { hook::install(shared.clone(), tx.clone()).ok() } else { None };
    let Some(inst) = inst else {
        diag::say("FAIL hook.setup        the ui thread or the keyboard hook did not start");
        drop(tx);
        let _ = input_thread.join();
        unsafe { stop_ui(&shared) };
        let _ = ui_thread.join();
        drop(guard);
        return fails as i32 + 1;
    };
    pump(60);

    let mut best = u64::MAX;
    let mut seen = 0;
    for _ in 0..5 {
        shared.f24_ns.store(0, Relaxed);
        let t = shared.now_ns();
        input::inject_external(vk::F24 as u16, false, false);
        input::inject_external(vk::F24 as u16, true, false);
        if wait(400, || shared.f24_ns.load(Relaxed) != 0) {
            seen += 1;
            best = best.min(shared.f24_ns.load(Relaxed) - t);
        }
        pump(20);
    }
    check!(
        "hook.latency",
        seen == 5 && best < 2_000_000,
        "{}/5 injected keys reached the hook, best {} us",
        seen,
        if best == u64::MAX { 0 } else { best / 1000 }
    );

    // 点按 RWin -> 钩子 -> 界面线程扫描、画覆盖层
    let plain = unsafe { capture(area) }.map(|mut c| c.px().to_vec());
    tap_rwin();
    let up = wait(3000, || mode_up(&shared));
    let tapped_test = shared.target.load(Relaxed) == root.0 as isize;
    check!("hook.tap", up, "an RWin tap starts hint mode (target was the test window: {tapped_test})");
    let view = shared.view.lock().unwrap().clone();
    let label = hint_label(&view, "Alpha");
    check!("hook.scan", label.is_some(), "the ui thread scanned the window and is showing targets");
    if let View::Hints { hints, .. } = &view {
        let shown: Vec<String> = hints
            .iter()
            .take(40)
            .map(|h| format!("{}={}", h.label, h.name.chars().take(14).collect::<String>()))
            .collect();
        diag::say(format!("     targets          {}", shown.join("  ")));
    }
    let mut changed = 0usize;
    // 覆盖层是界面线程画完再推上屏幕的, 比状态切换晚一点
    if let Some(raw) = &plain {
        wait(1500, || {
            changed = unsafe { capture(area) }
                .map_or(0, |mut c| c.px().iter().zip(raw.iter()).filter(|(a, b)| a != b).count());
            changed > 10_000
        });
    }
    check!("ui.overlay", overlay_alive() && changed > 10_000, "{changed} screen pixels changed under the overlay");
    let frame = shared.frame_us.load(Relaxed);
    diag::say(format!(
        "     frame            body {}x{} + status bar: draw + present {:.2} ms",
        area.w(),
        area.h(),
        frame as f64 / 1000.0
    ));

    if let Some(label) = label.as_deref() {
        T.with(|t| t.borrow_mut().clicks = [0; 12]);
        let before = counters();
        for c in label.chars() {
            tap_key(c.to_ascii_uppercase() as u16, false);
        }
        let clicked = wait(800, || counters().clicks[0] == 1);
        pump(60);
        let after = counters();
        check!(
            "hook.click",
            clicked && after.right == before.right && after.dbl == before.dbl,
            "typing \"{}\" through the real hook clicked Alpha", label
        );
        if fg_is_test {
            let text = edit_text(edit);
            check!("hook.swallow", text.is_empty(), "no typed key reached the app (edit control holds \"{text}\")");
        }
        check!("hook.exit", matches!(*shared.view.lock().unwrap(), View::Empty), "the mode ended after the click");
        // 模式结束后界面线程撤掉覆盖层、释放位图
        check!("ui.cleanup", wait(1500, || !overlay_alive()), "the overlay window is gone after the mode ends");
    }

    // Tab: 控件 / 屏幕文字 两种检测来回切, 后一种只补前一种漏掉的. 提示条上写现在用的是哪种.
    let detector_chip = || {
        shared
            .view
            .lock()
            .unwrap()
            .chips()
            .iter()
            .find(|c| c.key == "Tab")
            .map(|c| c.text.clone())
            .unwrap_or_default()
    };
    tap_rwin();
    let entered = wait(3000, || mode_up(&shared));
    let first = detector_chip();
    tap_key(vk::TAB as u16, false);
    let image = wait(4000, || mode_up(&shared) && detector_chip().contains("屏幕文字"));
    // 屏幕文字要等识别做完. 没装识别语言的机器上等不到, 标签保持原来的.
    wait(3000, || shared.view.lock().unwrap().chips().iter().any(|c| c.key.is_empty() && c.text.contains("文字识别")));
    let second = detector_chip();
    let scanned = shared.view.lock().unwrap().clone();
    let info = scanned.chips().iter().find(|c| c.key.is_empty()).map(|c| c.text.clone()).unwrap_or_default();
    diag::say(format!("     screen text       {info}"));
    // 第二种里只有第一种漏掉的: 测试窗口最底下那行字在, 按钮不在
    let added = match &scanned {
        View::Hints { hints, .. } => hints.iter().filter(|h| h.name.contains("Canvas")).count(),
        _ => 0,
    };
    let repeated = hint_label(&scanned, "Alpha").is_some();
    tap_key(vk::TAB as u16, false);
    // 换回来之后要等界面线程重新扫完, 旧标签才会换成新的
    let back = wait(3000, || mode_up(&shared) && detector_chip().contains("控件")) && {
        pump(500);
        mode_up(&shared)
    };
    let third = detector_chip();
    check!(
        "hook.tab",
        entered && image && back && first.contains("控件") && second.contains("屏幕文字") && third.contains("控件"),
        "Tab switches the view: \"{first}\" -> \"{second}\" -> \"{third}\""
    );
    check!(
        "hook.tab.extra",
        !repeated && (added > 0 || !info.contains("文字识别")),
        "the second view only adds what the first missed ({added} canvas text target(s), a control repeated: {repeated})"
    );
    tap_key(vk::ESC as u16, false);
    pump(80);

    // 单点 Alt 保持打开: 点完不退出, 隔一会儿刷新标签接着用; Esc 才退出.
    tap_rwin();
    wait(3000, || mode_up(&shared));
    tap_key(vk::LMENU as u16, false);
    let keep = shared.view.lock().unwrap().chips().iter().any(|c| c.key == "Alt" && c.text.ends_with("开"));
    if let Some(label) = &label {
        T.with(|t| t.borrow_mut().clicks = [0; 12]);
        for c in label.chars() {
            tap_key(c.to_ascii_uppercase() as u16, false);
        }
        let clicked = wait(800, || counters().clicks[0] == 1);
        let alive = !matches!(*shared.view.lock().unwrap(), View::Empty);
        let again = wait(3000, || hint_label(&shared.view.lock().unwrap().clone(), "Alpha").is_some());
        check!("hook.keep", keep && clicked && alive && again, "Alt keeps the mode open after a click, then the targets come back");
    } else {
        fails += 1;
    }
    tap_key(vk::ESC as u16, false);
    pump(80);

    // 4 + 标签 = 右键; 方向键把所有标签整体挪开
    tap_rwin();
    wait(3000, || mode_up(&shared));
    let (clicks0, menu0) = (counters().clicks[0], counters().menu);
    let mut armed = false;
    if let Some(label) = &label {
        tap_key(b'4' as u16, false);
        // 按过 4 之后提示条上会写出接下来的动作
        armed = shared.view.lock().unwrap().chips().iter().any(|c| c.key == "动作" && c.text == "右键");
        for c in label.chars() {
            tap_key(c.to_ascii_uppercase() as u16, false);
        }
    }
    // 右键落在按钮上: 按钮不处理, 系统会让顶层窗口出右键菜单, 数这个
    let right = wait(800, || counters().menu == menu0 + 1);
    pump(80);
    check!(
        "hook.right",
        armed && right && counters().clicks[0] == clicks0,
        "4 + \"{}\" is a right click through the real hook (the bar showed the action: {armed})",
        label.clone().unwrap_or_default()
    );
    if mode_up(&shared) {
        tap_key(vk::ESC as u16, false);
        pump(80);
    }
    tap_rwin();
    wait(3000, || mode_up(&shared));
    tap_key(vk::RIGHT as u16, false);
    let shift = match &*shared.view.lock().unwrap() {
        View::Hints { shift, .. } => Some(*shift),
        _ => None,
    };
    check!("hook.nudge", shift == Some(Pt::new(6, 0)), "Right moves every label 6 px (shift {:?})", shift);
    tap_key(vk::ESC as u16, false);
    pump(80);

    // Esc
    tap_rwin();
    let entered = wait(3000, || mode_up(&shared));
    tap_key(vk::ESC as u16, false);
    pump(80);
    check!("hook.esc", entered && !mode_up(&shared), "Esc leaves hint mode");

    // g: hints -> 网格; Esc 退出
    tap_rwin();
    wait(3000, || mode_up(&shared));
    tap_key(b'G' as u16, false);
    let grid_up = wait(1000, || matches!(*shared.view.lock().unwrap(), View::Grid { .. }));
    check!("hook.grid", grid_up, "g switches from hints to the grid");
    tap_key(vk::ESC as u16, false);
    pump(80);
    check!("hook.grid.exit", !mode_up(&shared), "Esc leaves the grid");

    // 移动层: 按住 RWin + W 移动, RWin + q 在指针处左键
    let c = canvas_rect.center();
    if guarded(c, "layer", || input::move_abs(c)) {
        wait(300, || util::cursor_pos() == Some(c));
        input::inject_external(vk::RWIN as u16, false, true);
        pump(30);
        input::inject_external(b'W' as u16, false, false);
        let t = Instant::now();
        wait(300, || util::cursor_pos().is_some_and(|p| p.y <= c.y - 40));
        input::inject_external(b'W' as u16, true, false);
        input::inject_external(vk::RWIN as u16, true, true);
        pump(60);
        let end = util::cursor_pos().unwrap_or_default();
        check!(
            "hook.move",
            end.y < c.y && (end.x - c.x).abs() <= 1,
            "RWin + W moved the pointer up {} px in {} ms",
            c.y - end.y,
            t.elapsed().as_millis()
        );

        T.with(|t| t.borrow_mut().last_left = None);
        input::move_abs(c);
        wait(300, || util::cursor_pos() == Some(c));
        input::inject_external(vk::RWIN as u16, false, true);
        pump(30);
        tap_key(b'Q' as u16, false);
        input::inject_external(vk::RWIN as u16, true, true);
        let want = Pt::new(canvas_rect.w() / 2, canvas_rect.h() / 2);
        let clicked = wait(800, || counters().last_left.is_some());
        pump(60);
        check!(
            "hook.layer.click",
            clicked && counters().last_left == Some(want),
            "RWin + q clicks at the pointer (canvas saw {:?})",
            counters().last_left
        );
    } else {
        fails += 1;
    }

    // 触发键和移动键分开 (触发键 F21, 移动键右 Alt): 点 F21 贴标签; 单点右 Alt 不是触发键, 不进模式;
    // 按住右 Alt 加 W 移动指针, 加 c 走快捷键映射; 贴着标签的时候按住右 Alt 照样能移动.
    let mut split = Config::default();
    split.trigger = 0x84;
    split.move_key = vk::RMENU as u16;
    split.leader = None;
    split.maps = vec![("alt+c".into(), "{mouse:wheel:2}".into())];
    hook::apply_config(Arc::new(split.finish()));
    tap_key(0x84, false);
    let split_tap = wait(3000, || mode_up(&shared));
    let split_label = hint_label(&shared.view.lock().unwrap().clone(), "Alpha").is_some();
    if mode_up(&shared) {
        tap_key(vk::ESC as u16, false);
        pump(80);
    }
    tap_key(vk::RMENU as u16, false);
    let alt_started = mode_up(&shared);
    let (mut moved, mut wheeled, mut hinted, mut moved_in) = (false, false, false, false);
    let c = canvas_rect.center();
    if guarded(c, "split", || input::move_abs(c)) {
        wait(300, || util::cursor_pos() == Some(c));
        input::inject_external(vk::RMENU as u16, false, false);
        pump(30);
        input::inject_external(b'W' as u16, false, false);
        moved = wait(300, || util::cursor_pos().is_some_and(|p| p.y <= c.y - 40));
        input::inject_external(b'W' as u16, true, false);
        pump(40);
        // 指针停回画布中间, 还按着右 Alt 时点 c: 走映射, 滚轮落在指针下面
        input::move_abs(c);
        wait(300, || util::cursor_pos() == Some(c));
        T.with(|t| t.borrow_mut().wheel = 0);
        tap_key(b'C' as u16, false);
        wheeled = wait(800, || counters().wheel >= 240);
        input::inject_external(vk::RMENU as u16, true, false);
        pump(60);
        // 贴着标签的时候按住右 Alt 加 W
        tap_key(0x84, false);
        hinted = wait(3000, || mode_up(&shared));
        input::move_abs(c);
        wait(300, || util::cursor_pos() == Some(c));
        input::inject_external(vk::RMENU as u16, false, false);
        pump(30);
        input::inject_external(b'W' as u16, false, false);
        moved_in = wait(300, || util::cursor_pos().is_some_and(|p| p.y <= c.y - 40));
        input::inject_external(b'W' as u16, true, false);
        input::inject_external(vk::RMENU as u16, true, false);
        pump(60);
        if mode_up(&shared) {
            tap_key(vk::ESC as u16, false);
            pump(80);
        }
    } else {
        fails += 1;
    }
    check!(
        "hook.split",
        split_tap && split_label && !alt_started && moved && wheeled && hinted && moved_in,
        "split keys: the trigger labels ({split_tap}, target found {split_label}), an Alt tap starts nothing ({alt_started}), \
         hold Alt + W moves ({moved}), hold Alt + C runs the mapping ({wheeled}), the move layer works while labeling ({moved_in})"
    );
    hook::apply_config(Arc::new(Config::default()));

    hook::uninstall(inst);
    drop(tx);
    let _ = input_thread.join();
    unsafe { stop_ui(&shared) };
    let _ = ui_thread.join();

    // 11. 覆盖层照常驻模式的方式画一帧: 主体只铺目标窗口, 状态栏是另一个小窗口. 推上屏幕, 截图.
    let mut p = Picker::new();
    p.set(hints.clone(), format!("{} 个目标 · {} ms", hints.len(), scan.as_ref().map(|s| s.ms).unwrap_or(0)));
    let s = p.snap(true);
    // 和常驻模式一样, 提示条第二格写现在用的是哪种检测
    let mut chips = s.chips;
    let at = chips.len().min(1);
    chips.insert(at, chip("Tab", "检测: 控件"));
    let view = View::Hints {
        area,
        shift: s.shift,
        hints: s.hints,
        active: Arc::new(s.active),
        chips: Arc::new(chips),
    };
    let mut presented = false;
    let mut changed = 0usize;
    let mut hidden = usize::MAX;
    let mut excludable = false;
    let mut png_ok = false;
    let family: Vec<u16> = cfg.font.encode_utf16().chain([0]).collect();
    let font_px = ((cfg.font_px as f32 * sc).round() as i32).max(8);
    let st = app::Style::new(&cfg, sc);
    if let Some(mut tx) = Text::new(2048, 64, PCWSTR(family.as_ptr()), font_px) {
        let bar = app::bar_layout(&tx, &view.chips(), (1500.0 * sc) as i32, sc);
        let work = util::monitor_work(area.center());
        let at = app::place_bar(work, bar.w, bar.h, sc);
        let all = area.union(at);
        let plain = unsafe { capture(all) }.map(|mut c| c.px().to_vec());
        if let (Some(mut body), Some(mut bar_win)) = (Overlay::new(area), Overlay::new(at)) {
            let (w, h) = (body.cv.w, body.cv.h);
            app::draw_body(body.cv.px(), w, h, &mut tx, &view, area.top_left(), sc, &st);
            presented = body.present();
            let (bw, bh) = (bar_win.cv.w, bar_win.cv.h);
            app::draw_bar(bar_win.cv.px(), bw, bh, &mut tx, &bar, sc);
            presented &= bar_win.present();
            pump(200);
            if let (Some(raw), Some(mut during)) = (plain.as_ref(), unsafe { capture(all) }) {
                changed = during.px().iter().zip(raw.iter()).filter(|(a, b)| a != b).count();
            }
            // 截屏时让两块覆盖层不进截屏 (屏幕上照常显示): 截下来的应该和没盖覆盖层时一样.
            // 常驻模式切到屏幕文字检测靠它, 不用先把标签撤掉.
            excludable = body.hide_from_capture(true) && bar_win.hide_from_capture(true);
            let _ = unsafe { DwmFlush() };
            if let (Some(raw), Some(mut off)) = (plain.as_ref(), unsafe { capture(all) }) {
                hidden = off.px().iter().zip(raw.iter()).filter(|(a, b)| a != b).count();
            }
            body.hide_from_capture(false);
            bar_win.hide_from_capture(false);
            // 截图 = 屏幕底图和两块覆盖层合成
            let mut layer = vec![0u32; (all.w() * all.h()) as usize];
            for (ov, at) in [(&mut body, area), (&mut bar_win, at)] {
                let (x0, y0) = (at.l - all.l, at.t - all.t);
                let (cw, ch) = (ov.cv.w as usize, ov.cv.h as usize);
                let px = ov.cv.px();
                for y in 0..ch {
                    let src = &px[y * cw..(y + 1) * cw];
                    layer[((y as i32 + y0) * all.w() + x0) as usize..][..src.len()].copy_from_slice(src);
                }
            }
            drop(body);
            drop(bar_win);
            if let Some(raw) = plain {
                let composed: Vec<u32> = raw.iter().zip(layer.iter()).map(|(b, s)| gfx::over(*b, *s)).collect();
                png_ok = gfx::write_png(png, all.w(), all.h(), &composed).is_ok();
            }
        }
    }
    check!("overlay.present", presented, "UpdateLayeredWindowIndirect succeeded");
    check!("overlay.visible", changed > 10_000, "{changed} screen pixels changed while the overlay was shown");
    check!(
        "overlay.capture",
        excludable && hidden < changed / 50,
        "overlays can be left out of a screen capture (supported {excludable}, {hidden} of the {changed} covered pixels still differ)"
    );
    check!("overlay.png", png_ok, "screenshot with labels: {}", png.display());

    let (m_end, w_end, peak) = util::mem_info();
    diag::say(format!(
        "     memory           private {:.2} -> {:.2} MB, working set {:.2} -> {:.2} MB, peak working set {:.2} MB",
        m_start as f64 / 1048576.0,
        m_end as f64 / 1048576.0,
        w_start as f64 / 1048576.0,
        w_end as f64 / 1048576.0,
        peak as f64 / 1048576.0
    ));
    drop(guard);
    diag::say(if fails == 0 { "PASS".to_string() } else { format!("FAILED: {fails} check(s)") });
    fails as i32
}

fn hint_at(origin: Pt, p: Pt, name: &str) -> Hint {
    Hint { rect: Rect::wh(origin.x + p.x, origin.y + p.y, 10, 10), label: String::new(), name: name.to_string(), tile: false, screen_text: false }
}
