//! 网格模式的 C 接口。状态由 DLL 分配和销毁，宿主只读取值或复制回调数据。

use core::ffi::c_void;

pub const SYMBOL: &[u8] = b"keyhelm_grid_v1\0";
pub const KEYS: [&[u8; 3]; 3] = [b"QWE", b"ASD", b"ZXC"];

pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;
pub const PASS: u8 = 0;
pub const STAY: u8 = 1;
pub const EXIT: u8 = 2;
pub const DO: u8 = 3;
pub const GO: u8 = 4;
pub const CLICK: u8 = 1;
pub const HOVER: u8 = 2;
pub const DRAG: u8 = 3;
pub const PRESS: u8 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

    pub fn center(self) -> Point {
        Point::new((self.l + self.r) / 2, (self.t + self.b) / 2)
    }

    /// 宿主绘制与插件选择使用同一分格边界，余数放在最右或最下的格子。
    pub fn cell(self, col: i32, row: i32) -> Self {
        let (w, h) = (self.w() / 3, self.h() / 3);
        Self::new(
            self.l + col * w,
            self.t + row * h,
            if col == 2 { self.r } else { self.l + (col + 1) * w },
            if row == 2 { self.b } else { self.t + (row + 1) * h },
        )
    }
}

/// 状态转移及其鼠标动作，所有标签值都由宿主验证。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Step {
    pub mode: u8,
    pub action: u8,
    pub button: u8,
    pub count: u8,
    pub first: Point,
    pub second: Point,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Frame {
    pub rect: Rect,
    pub holding: u8,
}

/// 提示条的两个 UTF-8 字段只在回调期间有效，宿主需要复制。
pub type ChipSink = unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize);

#[repr(C)]
pub struct GridApi {
    pub create: unsafe extern "C" fn(Rect, u8) -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
    pub feed: unsafe extern "C" fn(*mut c_void, u32, u8) -> Step,
    pub holding: unsafe extern "C" fn(*const c_void) -> u8,
    pub snap: unsafe extern "C" fn(*const c_void, ChipSink, *mut c_void) -> Frame,
}

pub type Entry = unsafe extern "C" fn() -> *const GridApi;
