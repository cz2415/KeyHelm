//! 键盘鼠标的 C 接口。宿主执行输入，插件返回动作和位移。

use super::grid::{Point, Rect};

pub const SYMBOL: &[u8] = b"keyhelm_mouse_v1\0";
pub const TICK_MS: u64 = 8;

pub const UP: u8 = 1;
pub const REPEAT: u8 = 2;
pub const SHIFT: u8 = 4;

pub const KEY_PASS: u8 = 0;
pub const KEY_CONSUME: u8 = 1;
pub const KEY_DIRECTION: u8 = 2;
pub const KEY_JUMP: u8 = 3;
pub const KEY_ACTION: u8 = 4;

pub const ACT_NONE: u8 = 0;
pub const ACT_CLICK: u8 = 1;
pub const ACT_WHEEL: u8 = 2;
pub const ACT_SIDEWAYS: u8 = 3;
pub const ACT_GRAB: u8 = 4;
pub const ACT_WINDOW: u8 = 5;

/// 键的判断结果。a/b 随 kind 表示方向位、列/行，或要执行的键码。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Key {
    pub kind: u8,
    pub a: u8,
    pub b: u8,
}

/// 一次鼠标动作。松开原拖拽后，宿主应再检查当前插件代次。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Action {
    pub kind: u8,
    pub button: u8,
    pub count: u8,
    pub release: u8,
    pub wheel: i32,
}

/// 宿主输入线程独占的速度和亚像素累积量。停用时可直接重置为零。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Motion {
    pub vx: f32,
    pub vy: f32,
    pub cx: f32,
    pub cy: f32,
}

#[repr(C)]
pub struct MouseApi {
    pub key: extern "C" fn(u16, u8) -> Key,
    pub action: extern "C" fn(u8, u8) -> Action,
    pub advance: unsafe extern "C" fn(*mut Motion, u8, u32, u64) -> Point,
    pub jump: extern "C" fn(Rect, u8, u8) -> Point,
    pub title: extern "C" fn(Rect, u32) -> Point,
}

pub type Entry = unsafe extern "C" fn() -> *const MouseApi;
