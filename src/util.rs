//! 基础几何类型和少量 Win32 取值封装.

use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITOR_DEFAULTTONEAREST, MONITORINFO,
};
#[cfg(feature = "diagnostics")]
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
#[cfg(feature = "diagnostics")]
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowRect, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// 虚拟键码, 只列用到的.
#[allow(dead_code)]
pub mod vk {
    pub const BACK: usize = 0x08;
    pub const TAB: usize = 0x09;
    pub const RETURN: usize = 0x0D;
    pub const SHIFT: usize = 0x10;
    pub const CONTROL: usize = 0x11;
    pub const MENU: usize = 0x12; // Alt
    pub const CAPITAL: usize = 0x14;
    pub const ESC: usize = 0x1B;
    pub const SPACE: usize = 0x20;
    pub const LEFT: usize = 0x25;
    pub const UP: usize = 0x26;
    pub const RIGHT: usize = 0x27;
    pub const DOWN: usize = 0x28;
    pub const LWIN: usize = 0x5B;
    pub const RWIN: usize = 0x5C;
    pub const F24: usize = 0x87;
    pub const LSHIFT: usize = 0xA0;
    pub const RSHIFT: usize = 0xA1;
    pub const LCONTROL: usize = 0xA2;
    pub const RCONTROL: usize = 0xA3;
    pub const LMENU: usize = 0xA4;
    pub const RMENU: usize = 0xA5;
    pub const OEM_2: usize = 0xBF; // 美式布局主键盘区的 /
}

pub fn is_modifier(vk: usize) -> bool {
    matches!(
        vk,
        vk::SHIFT
            | vk::LSHIFT
            | vk::RSHIFT
            | vk::CONTROL
            | vk::LCONTROL
            | vk::RCONTROL
            | vk::MENU
            | vk::LMENU
            | vk::RMENU
            | vk::CAPITAL
    )
}

/// 屏幕坐标点, 物理像素.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

impl Pt {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// 屏幕坐标矩形, 左闭右开: `[l, r) × [t, b)`. 宽或高不为正即为空.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl Rect {
    pub const fn new(l: i32, t: i32, r: i32, b: i32) -> Self {
        Self { l, t, r, b }
    }

    pub fn wh(l: i32, t: i32, w: i32, h: i32) -> Self {
        Self::new(l, t, l + w, t + h)
    }

    pub fn w(self) -> i32 {
        self.r - self.l
    }

    pub fn h(self) -> i32 {
        self.b - self.t
    }

    pub fn is_empty(self) -> bool {
        self.w() <= 0 || self.h() <= 0
    }

    pub fn top_left(self) -> Pt {
        Pt::new(self.l, self.t)
    }

    pub fn center(self) -> Pt {
        Pt::new((self.l + self.r) / 2, (self.t + self.b) / 2)
    }

    pub fn contains(self, p: Pt) -> bool {
        p.x >= self.l && p.x < self.r && p.y >= self.t && p.y < self.b
    }

    pub fn area(self) -> i64 {
        self.w() as i64 * self.h() as i64
    }

    /// 交集; 不相交时返回空矩形.
    pub fn intersect(self, o: Rect) -> Rect {
        let r = Rect::new(
            self.l.max(o.l),
            self.t.max(o.t),
            self.r.min(o.r),
            self.b.min(o.b),
        );
        if r.is_empty() {
            Rect::default()
        } else {
            r
        }
    }

    /// 并集. 两者都是空矩形时返回空.
    pub fn union(self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        Rect::new(self.l.min(o.l), self.t.min(o.t), self.r.max(o.r), self.b.max(o.b))
    }

    pub fn moved(self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.l + dx, self.t + dy, self.r + dx, self.b + dy)
    }
}

/// 可以跨线程传递的窗口句柄 (HWND 里是裸指针, 本身不能跨线程).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hw(pub isize);

impl Hw {
    pub fn get(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }
}

pub fn win_rect(r: &RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

pub fn window_rect(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        Some(win_rect(&r))
    }
}

pub fn cursor_pos() -> Option<Pt> {
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok()?;
        Some(Pt::new(p.x, p.y))
    }
}

/// 所有显示器合起来的范围, 可能含负坐标.
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// 点所在显示器的工作区 (不含任务栏). 取不到时退回整个虚拟屏幕.
pub fn monitor_work(p: Pt) -> Rect {
    unsafe {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(
            MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST),
            &mut mi,
        )
        .as_bool()
            && !win_rect(&mi.rcWork).is_empty()
        {
            return win_rect(&mi.rcWork);
        }
        virtual_screen()
    }
}

/// 进程内存: (私有提交, 工作集, 峰值工作集).
#[cfg(feature = "diagnostics")]
pub fn mem_info() -> (usize, usize, usize) {
    unsafe {
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok();
        if ok {
            (m.PrivateUsage, m.WorkingSetSize, m.PeakWorkingSetSize)
        } else {
            (0, 0, 0)
        }
    }
}
