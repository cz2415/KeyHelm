//! 为启动器在搜索框为空时提供首页卡片。

use std::ffi::c_void;

use crate::command::Utf8;

pub const SYMBOL: &[u8] = b"keyhelm_home_v1\0";

pub const FAILED: u8 = 0;
pub const DISMISS: u8 = 1;
pub const KEEP: u8 = 2;

pub const MAX_ITEMS: usize = 64;
pub const MAX_ID_BYTES: usize = 256;
pub const MAX_TITLE_BYTES: usize = 1024;
pub const MAX_ICON_BYTES: usize = 32_768;

/// 调用参数在本次查询期间有效。语言目前为 `en` 或 `zh-CN`。
#[repr(C)]
pub struct Query {
    pub language: Utf8,
    pub limit: usize,
}

/// 宿主在用户点击卡片或按下 Enter 后传递条目 ID。
#[repr(C)]
pub struct Select {
    pub id: Utf8,
    pub language: Utf8,
    /// 呼出启动器前的前台窗口。窗口可能已经销毁，使用前须自行检查。
    pub foreground: isize,
}

/// 同步输出卡片，返回 `0` 时停止。标题和 ID 为非空单行 UTF-8 文本，
/// 图标使用可选的绝对 Windows 文件路径。条目 ID 在同一插件内唯一且稳定。
/// 切片只需在这次调用期间存活，回调及上下文不得传给其他线程。
pub type Emit =
    unsafe extern "C" fn(context: *mut c_void, id: Utf8, title: Utf8, icon_path: Utf8) -> u8;

/// 两个入口都在 Windows 线程池执行，插件需支持并发调用。
/// 返回和发出条目都应在回调内完成，panic 不得越过 ABI 边界。
#[repr(C)]
pub struct Api {
    pub query: unsafe extern "C" fn(*const Query, Emit, *mut c_void),
    /// `DISMISS` 关闭启动器，`KEEP` 保留启动器，`FAILED` 显示操作失败。
    pub select: unsafe extern "C" fn(*const Select) -> u8,
}

/// 返回在 DLL 加载期间有效的静态函数表。
pub type Entry = unsafe extern "C" fn() -> *const Api;
