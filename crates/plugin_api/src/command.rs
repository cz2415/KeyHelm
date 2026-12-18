//! 接受普通命令的插件可导出 `keyhelm_command_v1`。

pub const SYMBOL: &[u8] = b"keyhelm_command_v1\0";

/// UTF-8 借用切片，仅在回调期间有效，空字符串允许长度为零。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Utf8 {
    pub ptr: *const u8,
    pub len: usize,
}

impl Utf8 {
    pub fn new(value: &str) -> Self { Self { ptr: value.as_ptr(), len: value.len() } }

    /// 调用方须保证指针和长度来自仍有效的主程序调用。
    pub unsafe fn read(&self) -> Option<&str> {
        if self.len == 0 { return Some(""); }
        if self.ptr.is_null() || self.len > isize::MAX as usize { return None; }
        core::str::from_utf8(core::slice::from_raw_parts(self.ptr, self.len)).ok()
    }
}

#[repr(C)]
pub struct Setting {
    pub key: Utf8,
    pub value: Utf8,
}

/// 单次命令的稳定快照。前台 HWND 可能已经销毁，插件使用前须自己检查。
#[repr(C)]
pub struct Invocation {
    pub command: Utf8,
    pub foreground: isize,
    pub settings: *const Setting,
    pub settings_len: usize,
}

/// 返回 1 表示已处理，0 表示失败。由线程池调用，插件须允许跨线程和并行调用。
pub type Execute = unsafe extern "C" fn(*const Invocation) -> u8;
