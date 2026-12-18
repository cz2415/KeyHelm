//! UI Automation 和屏幕 OCR 的同步扫描接口，在宿主的界面线程执行。

use std::ffi::c_void;

pub const SYMBOL: &[u8] = b"keyhelm_scan_v1\0";
pub const ACTION: u8 = 1;
pub const FOCUSABLE: u8 = 2;
pub const EDITABLE: u8 = 4;

/// 虚拟桌面的物理像素坐标，可包含负值。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

/// 一次扫描状态。valid 为 0 表示失败或取消。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Outcome {
    pub ms: u32,
    pub valid: u8,
    pub truncated: u8,
}

/// 回调在当前 ABI 调用结束前使用，所有指针只在回调期间有效。
pub type Cancel = unsafe extern "C" fn(*const c_void) -> u8;
pub type Control = unsafe extern "C" fn(*mut c_void, Rect, i32, u8, *const u8, usize);
pub type Document = unsafe extern "C" fn(*mut c_void, Rect);
pub type Text = unsafe extern "C" fn(*mut c_void, Rect, *const u8, usize);

/// 创建和销毁须与扫描调用处于同一个 COM 线程。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub create: unsafe extern "C" fn() -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
    pub controls: unsafe extern "C" fn(
        *mut c_void,
        isize,
        u32,
        Cancel,
        *const c_void,
        Control,
        Document,
        *mut c_void,
    ) -> Outcome,
    pub image: unsafe extern "C" fn(
        *mut c_void,
        Rect,
        Cancel,
        *const c_void,
        Text,
        *mut c_void,
    ) -> Outcome,
}

pub type Entry = unsafe extern "C" fn() -> *const Api;
