//! 官方固定项目插件的有序启动项 ABI。

pub const ID: &str = "pinned_apps";
pub const SYMBOL: &[u8] = b"keyhelm_pinned_apps_v1\0";
/// 接受任意文件系统路径的入口。函数表与旧入口相同。
pub const PATHS_SYMBOL: &[u8] = b"keyhelm_pinned_paths_v1\0";

/// 宿主借出的 UTF-16 路径，长度以代码单元计，不含结尾零。
#[repr(C)]
pub struct Path {
    pub units: *const u16,
    pub len: usize,
}

/// 在本次同步调用内报告一个要显示的输入索引。
pub type Visit = unsafe extern "C" fn(context: usize, index: usize);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    /// 选择要显示的路径和顺序。数组、路径和回调都只在此次调用内有效。
    pub visit: unsafe extern "C" fn(paths: *const Path, len: usize, visit: Visit, context: usize),
}

pub type Entry = unsafe extern "C" fn() -> *const Api;
