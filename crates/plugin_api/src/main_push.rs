//! 在宿主搜索框下方提供动态结果的可选接口。

use std::ffi::c_void;

use crate::command::{Invocation, Utf8};

pub const SYMBOL: &[u8] = b"keyhelm_main_push_v1\0";

pub const FAILED: u8 = 0;
pub const HANDLED: u8 = 1;
pub const OPEN_PANEL: u8 = 2;

/// 条目 ID 在同一个命令内唯一。标题和副标题为单行 UTF-8 文本。
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_RESULTS: usize = 64;

/// 查询文本仅包含触发命令后的输入，limit 是宿主能够接受的最大结果数。
#[repr(C)]
pub struct Query {
    pub invocation: Invocation,
    pub text: Utf8,
    pub limit: usize,
    /// 宿主界面语言，当前为 en 或 zh-CN。
    pub language: Utf8,
}

/// 用户选择结果时，用其稳定 ID 调用插件。
#[repr(C)]
pub struct Select {
    pub invocation: Invocation,
    pub id: Utf8,
    pub language: Utf8,
}

/// query 运行期间才能在当前线程发出结果，所有切片只需在这次 emit 调用中存活。
/// 返回 0 时应停止发送，1 时可继续。ID 和标题不能为空，副标题可以为空。
pub type Emit =
    unsafe extern "C" fn(context: *mut c_void, id: Utf8, title: Utf8, subtitle: Utf8) -> u8;

/// 查询与选择均在线程池调用，插件必须支持并发，且不得跨 ABI 展开 panic。
#[repr(C)]
pub struct Api {
    pub query: unsafe extern "C" fn(*const Query, Emit, *mut c_void),
    /// HANDLED 时由插件完成动作。OPEN_PANEL 时由宿主打开当前命令的面板。
    pub select: unsafe extern "C" fn(*const Select) -> u8,
}

/// 插件返回进程存续期间有效的 API 表地址。
pub type Entry = unsafe extern "C" fn() -> *const Api;
