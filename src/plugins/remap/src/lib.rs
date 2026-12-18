//! 高级重映射插件的 DLL 入口。

mod engine;

use keyhelm_plugin_api::{identity, remap::Api, Identity};

#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> Identity { identity("remap") }

#[no_mangle]
pub extern "C" fn keyhelm_remap_v1() -> Api { engine::API }
