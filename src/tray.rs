//! 托盘图标 (主线程): 右下角一个键帽图标. 左键开设置, 右键出菜单 (设置 / 重新加载配置 / 退出).

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::gfx::{round_fill, round_frame, Canvas, Text, FONT_LABEL};
use crate::util::{Pt, Rect};
use crate::{hook, settings};

/// 托盘图标给窗口发的消息 (lParam 是鼠标消息).
const CALLBACK: u32 = WM_APP + 10;
const TIP: &str = "KeyHelm";
// 任务栏重新建好时系统会广播一个消息: 资源管理器重启之后要把图标重新加上. 它的消息号记在这里.
thread_local! {
    static KEEP: RefCell<(isize, u32)> = RefCell::new((0, 0));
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
    let taskbar = KEEP.with(|k| k.borrow().1);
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
            let icon = icon(GetSystemMetrics(SM_CXSMICON).max(16))?;
            let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
            KEEP.with(|k| *k.borrow_mut() = (icon.0 as isize, taskbar));
            add(hwnd);
            Some(Tray { hwnd, icon })
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            KEEP.with(|k| *k.borrow_mut() = (0, 0));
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
        let (icon, _) = KEEP.with(|k| *k.borrow());
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: HICON(icon as *mut _),
            szTip: tip,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

/// 左键: 开设置. 右键: 出菜单.
fn click(hwnd: HWND, left: bool) {
    if left {
        settings::open(false);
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
        1 => settings::open(false),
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
