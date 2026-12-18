//! 官方鼠标插件的入口。

use keyhelm_plugin_api::{mouse::MouseApi, Identity};

mod engine;

/// 返回宿主加载 DLL 时校验的插件身份。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> Identity {
    keyhelm_plugin_api::identity("mouse")
}

/// 返回键位、动作和移动计算的函数表。
#[no_mangle]
pub extern "C" fn keyhelm_mouse_v1() -> *const MouseApi {
    &engine::MOUSE_API
}
