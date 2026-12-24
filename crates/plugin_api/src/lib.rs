//! KM 宿主与原生插件之间的版本化接口。

pub const ABI_VERSION: u32 = 1;

/// 插件握手。身份是以零填充的 ASCII ID，不能在模块之间共享 Rust 分配的对象。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub abi: u32,
    pub id: [u8; 32],
}

/// 为 `keyhelm_plugin_v1` 生成固定大小的身份数据。
pub const fn identity(id: &str) -> Identity {
    let id = id.as_bytes();
    assert!(id.len() < 32 && !id.is_empty());
    let mut result = Identity { abi: ABI_VERSION, id: [0; 32] };
    let mut index = 0;
    while index < id.len() {
        assert!(id[index].is_ascii_lowercase() || id[index].is_ascii_digit() || matches!(id[index], b'_' | b'.' | b'-'));
        result.id[index] = id[index];
        index += 1;
    }
    result
}

pub mod grid;
pub mod command;
pub mod home;
pub mod main_push;
pub mod mouse;
pub mod panel;
pub mod pinned_apps;
pub mod search;
pub mod scan;
pub mod remap;
