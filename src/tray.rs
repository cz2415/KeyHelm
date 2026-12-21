//! 托盘图标 (主线程): 右下角一个键帽图标. 左键开设置, 右键出菜单 (设置 / 重新加载配置 / 退出).

use std::cell::Cell;
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR,
    NIIF_INFO, NIIF_NOSOUND, NIM_ADD, NIM_DELETE, NIM_MODIFY,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::gfx::{round_fill, round_frame, Canvas, Text, FONT_LABEL};
use crate::util::{Pt, Rect};
use crate::hook;

/// 托盘图标给窗口发的消息 (lParam 是鼠标消息).
const CALLBACK: u32 = WM_APP + 10;
const TIP: &str = "KeyHelm";
const ICON_ID: u32 = 1;

/// 记录主线程上的托盘窗口，以及 Explorer 重新创建任务栏时收到的消息。
#[derive(Clone, Copy, Default)]
struct TrayState {
    hwnd: HWND,
    icon: HICON,
    taskbar: u32,
}

thread_local! {
    static KEEP: Cell<TrayState> = Cell::new(TrayState::default());
    static MENU: Cell<bool> = const { Cell::new(false) };
}

/// 菜单正开着. 这时按键是给菜单的, 钩子一律放行.
pub fn paused() -> bool {
    MENU.get()
}

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
}

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == CALLBACK {
        let mouse = lp.0 as u32;
        if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONUP {
            click(hwnd, mouse == WM_LBUTTONUP);
        }
        return LRESULT(0);
    }
    let taskbar = KEEP.get().taskbar;
    if taskbar != 0 && msg == taskbar {
        add(hwnd);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

impl Tray {
    pub fn create() -> Option<Tray> {
        unsafe {
            let inst = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default());
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_proc),
                hInstance: inst,
                lpszClassName: w!("KeyHelm_tray"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            // 一个不显示的顶层窗口: 托盘消息发给它, 弹菜单时靠它拿前台
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("KeyHelm_tray"),
                w!("KeyHelm"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(inst),
                None,
            )
            .ok()?;
            let Some(icon) = icon(GetSystemMetrics(SM_CXSMICON).max(16)) else {
                let _ = DestroyWindow(hwnd);
                return None;
            };
            let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
            KEEP.set(TrayState { hwnd, icon, taskbar });
            add(hwnd);
            Some(Tray { hwnd, icon })
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: ICON_ID, ..Default::default() };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            KEEP.set(TrayState::default());
            let _ = DestroyWindow(self.hwnd);
            let _ = DestroyIcon(self.icon);
        }
    }
}

fn add(hwnd: HWND) {
    unsafe {
        let mut tip = [0u16; 128];
        for (i, u) in TIP.encode_utf16().take(tip.len() - 1).enumerate() {
            tip[i] = u;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: KEEP.get().icon,
            szTip: tip,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

/// 在已有托盘图标上显示一条提示，不发声，不抢前台。
pub(crate) fn notify(body: &str, error: bool) {
    let hwnd = KEEP.get().hwnd;
    if hwnd.is_invalid() { return; }
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_NOSOUND | if error { NIIF_ERROR } else { NIIF_INFO },
        ..Default::default()
    };
    for (dest, text) in [(nid.szInfoTitle.as_mut_slice(), TIP), (nid.szInfo.as_mut_slice(), body)] {
        let limit = dest.len() - 1;
        for (ch, value) in dest.iter_mut().take(limit).zip(text.encode_utf16()) { *ch = value; }
    }
    unsafe { let _ = Shell_NotifyIconW(NIM_MODIFY, &nid); }
}

/// 启动提示：双击 EXE 时由现有实例显示，保留系统通知设置和前台窗口。
pub(crate) fn notify_running(en: bool) {
    notify(
        crate::keys::tr(en, "KeyHelm 已在运行。点击托盘图标打开设置。", "KeyHelm is running. Click the tray icon to open Settings."),
        false,
    );
}

/// 左键: 开设置. 右键: 出菜单.
fn click(hwnd: HWND, left: bool) {
    if left {
        crate::desktop_ui::show_settings(false);
        return;
    }
    MENU.with(|m| m.set(true));
    let picked = unsafe {
        // 不先拿前台的话, 菜单在别处点一下关不掉
        let _ = SetForegroundWindow(hwnd);
        let en = hook::shared().is_some_and(|s| s.cfg.lock().unwrap().is_en());
        let picked = match CreatePopupMenu() {
            Ok(menu) => {
                let _ = AppendMenuW(menu, MF_STRING, 1, if en { w!("Settings…") } else { w!("设置…") });
                let _ = AppendMenuW(menu, MF_STRING, 2, if en { w!("Reload config") } else { w!("重新加载配置") });
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, 3, if en { w!("Quit") } else { w!("退出") });
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let id = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                    pt.x,
                    pt.y,
                    None,
                    hwnd,
                    None,
                );
                let _ = DestroyMenu(menu);
                id.0 as usize
            }
            Err(_) => 0,
        };
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        picked
    };
    MENU.with(|m| m.set(false));
    match picked {
        1 => crate::desktop_ui::show_settings(false),
        2 => hook::reload_config(),
        3 => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

/// 键帽图标: 浅色圆角方块, 深色描边, 中间一个 K.
pub fn icon(px: i32) -> Option<HICON> {
    let mut cv = Canvas::new(px, px)?;
    let radius = px * 7 / 24;
    round_fill(cv.px(), px, px, Rect::wh(0, 0, px, px), radius, [242, 242, 246, 255]);
    round_frame(cv.px(), px, px, Rect::wh(0, 0, px - 1, px - 1), radius, [96, 96, 108, 255], (px / 16).max(1));
    let mut tx = Text::new(64, 64, w!("Microsoft YaHei UI"), px * 21 / 24)?;
    let tw = tx.measure("K", FONT_LABEL).0;
    tx.draw(
        cv.px(),
        px,
        px,
        Pt::new((px - tw) / 2, tx.center_y(0, px, FONT_LABEL)),
        "K",
        [40, 40, 46, 255],
        FONT_LABEL,
    );
    drop(tx);
    unsafe {
        let mask = CreateBitmap(px, px, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: cv.hbitmap() };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}
