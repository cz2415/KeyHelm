//! 异步搜索会话 ABI。所有文本或目标指针都只在一次同步回调中有效。

use std::ffi::c_void;

pub const SYMBOL: &[u8] = b"keyhelm_search_v1\0";
/// 可选的搜索后端状态入口，旧版插件没有该符号时按可用处理。
pub const STATUS_SYMBOL: &[u8] = b"keyhelm_search_status_v1\0";
pub const FILE: u8 = 1;
pub const SHELL: u8 = 2;

pub const STATUS_READY: u8 = 0;
pub const STATUS_UNAVAILABLE: u8 = 1;

/// 返回搜索后端当前是否可用。该函数必须快速返回，不能在 UI 线程执行长时间扫描。
pub type Status = unsafe extern "C" fn() -> u8;

/// 创建会话时转移唤醒句柄的所有权。最后一个使用者调用 release，回调可能在后台线程执行。
#[repr(C)]
pub struct Wake {
    pub context: usize,
    pub notify: unsafe extern "C" fn(usize) -> u8,
    pub release: unsafe extern "C" fn(usize),
}

/// 结果标题以 UTF-8 传递。文件目标是 UTF-16 代码单元，Shell 目标是以零项结尾的 PIDL 字节。
pub type Emit = unsafe extern "C" fn(
    context: *mut c_void,
    title: *const u8,
    title_len: usize,
    target_kind: u8,
    target: *const c_void,
    target_len: usize,
);

/// 返回不透明会话。创建和查询由窗口线程调用，关闭会话请求后台任务取消。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub create: unsafe extern "C" fn(Wake) -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
    pub query: unsafe extern "C" fn(*mut c_void, *const u8, usize, usize, Emit, *mut c_void) -> u8,
    /// 0 表示无变化，1 表示查询回复，2 表示索引更新。
    pub poll: unsafe extern "C" fn(*mut c_void) -> u8,
}

pub type Entry = unsafe extern "C" fn() -> *const Api;
