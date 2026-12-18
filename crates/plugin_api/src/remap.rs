//! 快捷键状态机借用宿主编译好的匹配规则，接口不携带 Rust 结构体所有权。

use core::ffi::c_void;

pub const PASS: u8 = 0;
pub const SWALLOW: u8 = 1;
pub const MAP: u8 = 2;
pub const PENDING: u8 = 3;
pub const MODE: u8 = 4;
pub const RUN: u8 = 5;
pub const LEADER: u8 = 6;
pub const LEADER_THEN_PASS: u8 = 7;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Decision {
    pub kind: u8,
    pub fire: u8,
    pub index: usize,
}

impl Decision {
    /// 创建按键状态机返回的动作编号。
    pub const fn new(kind: u8, index: usize, fire: bool) -> Self {
        Self { kind, fire: fire as u8, index }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rule {
    /// 规则类型可以是 MAP、MODE、RUN 或 PASS（没有匹配）。
    pub kind: u8,
    pub double: u8,
    pub index: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    pub key: u16,
    pub mods: u16,
    pub own_mod: u16,
    pub up: u8,
    pub repeat: u8,
    pub editor: u8,
}

pub type Find = unsafe extern "C" fn(*const c_void, u16, u16, u8) -> Rule;
pub type Clock = unsafe extern "C" fn(*const c_void) -> u64;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub new: unsafe extern "C" fn(u16, u32) -> *mut c_void,
    pub drop: unsafe extern "C" fn(*mut c_void),
    pub reset: unsafe extern "C" fn(*mut c_void),
    pub cancel_double: unsafe extern "C" fn(*mut c_void),
    /// 0 表示松开，1 表示当前仍是待匹配 Leader，2 表示已消费且等待抬起。
    pub leader: unsafe extern "C" fn(*const c_void) -> u8,
    pub event: unsafe extern "C" fn(*mut c_void, Event, *const c_void, Find, Clock) -> Decision,
}
