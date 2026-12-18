//! 覆盖层窗口: 透明、点击穿透、不抢焦点的分层窗口.

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HDC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::gfx::Canvas;
use crate::util::Rect;

const CLASS: PCWSTR = w!("KeyHelm_overlay");

pub struct Overlay {
    hwnd: HWND,
    /// 覆盖层在屏幕上的范围 (物理像素).
    pub area: Rect,
    pub cv: Canvas,
    visible: bool,
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

static REGISTERED: AtomicBool = AtomicBool::new(false);

fn instance() -> HINSTANCE {
    unsafe { HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default()) }
}

impl Overlay {
    /// `area` 为空时返回 None.
    pub fn new(area: Rect) -> Option<Overlay> {
        if area.is_empty() {
            return None;
        }
        let cv = Canvas::new(area.w(), area.h())?;
        let inst = instance();
        unsafe {
            if !REGISTERED.swap(true, Ordering::Relaxed) {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: inst,
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            }
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                CLASS,
                CLASS,
                WS_POPUP,
                area.l,
                area.t,
                area.w(),
                area.h(),
                None,
                None,
                Some(inst),
                None,
            )
            .ok()?;
            Some(Overlay { hwnd, area, cv, visible: false })
        }
    }

    /// 换到新的范围. 大小变了才重新分配位图; 位置和大小由 `present` 一起推上去, 窗口不用重建.
    pub fn fit(&mut self, area: Rect) {
        if area.w() == self.cv.w && area.h() == self.cv.h {
            self.area = area;
        } else if let Some(cv) = Canvas::new(area.w(), area.h()) {
            self.cv = cv;
            self.area = area;
        }
    }

    /// 把画布推上屏幕. 第一次成功后窗口才可见.
    pub fn present(&mut self) -> bool {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let mut dst = POINT { x: self.area.l, y: self.area.t };
        let mut size = SIZE { cx: self.area.w(), cy: self.area.h() };
        let mut src = POINT { x: 0, y: 0 };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &mut dst,
            psize: &mut size,
            hdcSrc: self.cv.hdc(),
            pptSrc: &mut src,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: std::ptr::null(),
        };
        let ok = unsafe { UpdateLayeredWindowIndirect(self.hwnd, &info) }.as_bool();
        if ok && !self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.visible = true;
        }
        ok
    }

    /// 让这块覆盖层不进截屏, 屏幕上照常显示. 截屏前用, 免得把自己的标签认成文字.
    /// 返回系统支不支持 (Windows 10 2004 之前的版本没有这个功能).
    pub fn hide_from_capture(&self, on: bool) -> bool {
        unsafe { SetWindowDisplayAffinity(self.hwnd, if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }).is_ok() }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::virtual_screen;
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Dwm::DwmFlush;

    /// 截屏时覆盖层可以不进画面. 要在桌面上闪一下小方块, 平时不跑 (`cargo test -- --ignored`).
    #[test]
    #[ignore = "shows a small square on the desktop"]
    fn overlay_can_be_left_out_of_a_capture() {
        let vs = virtual_screen();
        let area = Rect::wh(vs.l + 40, vs.t + 40, 96, 96);
        let snap = || crate::gfx::Canvas::capture(area).map(|mut c| c.px().to_vec());
        let Some(before) = snap() else { return };
        let mut msg = MSG::default();
        let mut pump = |ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        };
        let differs = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(x, y)| x != y).count();
        let mut o = Overlay::new(area).expect("overlay");
        o.cv.px().fill(0xFF00_00FF);
        assert!(o.present());
        pump(200);
        let shown = differs(&snap().expect("capture"), &before);
        assert!(o.hide_from_capture(true), "SetWindowDisplayAffinity is not supported here");
        pump(60);
        let _ = unsafe { DwmFlush() };
        let hidden = differs(&snap().expect("capture"), &before);
        o.hide_from_capture(false);
        assert!(shown > 5000, "the overlay was never on screen: {shown} px differ");
        assert!(hidden < shown / 20, "the capture still has the overlay: {hidden} of {shown} px differ");
    }
}
