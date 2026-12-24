//! 管理已安装插件的 DLL 身份及进程内生命周期。

use std::{collections::BTreeMap, fs, io::Read, mem, sync::{Mutex, OnceLock}};

use crate::plugin_definition::MANIFEST_FILE;
use keyhelm_plugin_api::{identity, Identity};
use windows::{core::{PCSTR, PCWSTR}, Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{
        GetModuleHandleExW, GetProcAddress, LoadLibraryExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    },
}};

/// 只缓存通过版本握手的模块。原生代码在进程退出时统一解除映射。
static MODULES: OnceLock<Mutex<BTreeMap<String, (String, Module)>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Module(isize);

impl Module {
    /// 调用方必须使用声明该导出函数的 ABI 类型。符号在本进程内始终有效。
    pub unsafe fn symbol<T: Copy>(self, name: &[u8]) -> Option<T> {
        if name.last() != Some(&0) { return None; }
        let symbol = GetProcAddress(HMODULE(self.0 as *mut _), PCSTR(name.as_ptr()))?;
        if mem::size_of::<T>() != mem::size_of_val(&symbol) { return None; }
        Some(mem::transmute_copy(&symbol))
    }
}

/// 取已映射的模块。热路径只查询内存，插件发现始终发生在配置线程。
pub(crate) fn module(id: &str) -> Option<Module> {
    MODULES.get()?.lock().ok()?.get(id).map(|entry| entry.1)
}

/// 同步读取插件时固定其加载状态。回调期间不能重入模块注册表。
pub(crate) fn with_module<R>(id: &str, call: impl FnOnce(Module) -> R) -> Option<R> {
    let modules = MODULES.get()?.lock().ok()?;
    Some(call(modules.get(id)?.1))
}

/// 获取一次独立的 DLL 引用，允许第三方回调与插件注册表操作并行。
pub(crate) fn with_retained_module<R>(id: &str, call: impl FnOnce(Module) -> R) -> Option<R> {
    struct Retained {
        handle: HMODULE,
    }

    impl Drop for Retained {
        fn drop(&mut self) {
            let _ = unsafe { FreeLibrary(self.handle) };
        }
    }

    let retained = {
        let modules = MODULES.get()?.lock().ok()?;
        let module = modules.get(id)?.1;
        let mut handle = HMODULE::default();
        // 模块句柄也是映像基址。引用计数增加前始终持锁，防止并发解除映射。
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                PCWSTR(module.0 as *const u16),
                &mut handle,
            )
            .ok()?;
        }
        Retained { handle }
    };
    Some(call(Module(retained.handle.0 as isize)))
}

/// 释放已停用插件的 DLL。调用方必须先销毁所有保存插件函数表的运行时对象。
pub(crate) fn unload(id: &str) -> bool {
    let Some(modules) = MODULES.get() else { return false };
    let Ok(mut loaded) = modules.lock() else { return false };
    let Some((_, module)) = loaded.remove(id) else { return false };
    unsafe { FreeLibrary(HMODULE(module.0 as *mut _)).is_ok() }
}

/// 安装器原子更新的版本目录指针。
fn installed_slot(id: &str) -> Option<String> {
    if !crate::plugin_definition::valid_id(id) { return None; }
    let dir = crate::plugin_package::root().ok()?.join(id);
    let mut slot = String::new();
    fs::File::open(dir.join("active")).ok()?.take(64).read_to_string(&mut slot).ok()?;
    let slot = slot.trim();
    if crate::plugin_package::slot_version(id, slot).is_none() || !dir.join(slot).join("plugin.dll").is_file() {
        return None;
    }
    Some(slot.to_string())
}

/// 测试安装目录指针指向清单上的公开版本号。
#[cfg(test)]
pub(crate) fn installed(id: &str) -> Option<String> {
    let slot = installed_slot(id)?;
    Some(crate::plugin_package::slot_version(id, &slot)?.to_string())
}

/// 仅读取已登记的清单。停用的模块不会为显示插件目录而加载。
pub(crate) fn definitions() -> Vec<(String, crate::plugin_definition::Definition)> {
    let Ok(root) = crate::plugin_package::root() else { return Vec::new(); };
    let Ok(entries) = fs::read_dir(root) else { return Vec::new(); };
    let mut definitions: Vec<_> = entries.flatten().filter_map(|entry| {
        let id = entry.file_name().into_string().ok()?;
        let slot = installed_slot(&id)?;
        let definition = definition(&id, &slot)?;
        Some((slot, definition))
    }).collect();
    definitions.sort_by(|a, b| a.1.id.cmp(&b.1.id));
    definitions
}

/// 加载旧版 DLL 时，继续使用该版声明直到重启完成更新。
pub(crate) fn definition(id: &str, slot: &str) -> Option<crate::plugin_definition::Definition> {
    let version = crate::plugin_package::slot_version(id, slot)?;
    let directory = crate::plugin_package::root().ok()?.join(id).join(slot);
    crate::plugin_package::read_definition(&directory.join(MANIFEST_FILE))
        .filter(|definition| definition.id == id && definition.version == version)
}

/// 已经映射的版本继续运行，安装的新版本在下次启动时生效。
pub(crate) fn refresh(id: &str, slot: &str) -> bool {
    let modules = MODULES.get_or_init(Mutex::default);
    let Ok(mut loaded) = modules.lock() else { return false };
    if loaded.contains_key(id) { return true; }
    let Ok(root) = crate::plugin_package::root() else { return false };
    let directory = root.join(id).join(slot);
    if !crate::plugin_package::trusted_installed(&directory) { return false; }
    let Some(definition) = definition(id, slot) else { return false; };
    let file = directory.join("plugin.dll");
    let file: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(file.as_os_str()).chain([0]).collect();
    unsafe {
        let Ok(handle) = LoadLibraryExW(PCWSTR(file.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return false };
        let module = Module(handle.0 as isize);
        let handshake: Option<unsafe extern "C" fn() -> Identity> = module.symbol(b"keyhelm_plugin_v1\0");
        let has_grid = module.symbol::<keyhelm_plugin_api::grid::Entry>(keyhelm_plugin_api::grid::SYMBOL).is_some();
        // 扩展能力必须有相应入口，普通第三方命令仍使用原有的执行入口。
        let missing_entry = definition.command_exports().any(|name| GetProcAddress(handle, PCSTR(name.as_ptr())).is_none());
        let missing_pins = id == keyhelm_plugin_api::pinned_apps::ID
            && module.symbol::<keyhelm_plugin_api::pinned_apps::Entry>(keyhelm_plugin_api::pinned_apps::SYMBOL).is_none();
        if !handshake.is_some_and(|entry| entry() == identity(id))
            || (id == "screen_search" && has_grid != crate::plugin_package::declares_grid(&definition))
            || missing_entry
            || missing_pins {
            let _ = FreeLibrary(handle);
            return false;
        }
        loaded.insert(id.to_string(), (slot.to_string(), module));
    }
    true
}

/// 当前运行的目录可能与安装器刚发布的目录不同。
pub(crate) fn loaded_slot(id: &str) -> Option<String> {
    MODULES.get()?.lock().ok()?.get(id).map(|entry| entry.0.clone())
}

pub(crate) fn update_pending(id: &str) -> bool {
    installed_slot(id).zip(loaded_slot(id)).is_some_and(|(installed, loaded)| installed != loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, plugin_package::{self, Source}};

    fn test_packages() -> std::path::PathBuf {
        let sandbox = std::env::var_os("KEYHELM_PACKAGE_TEST_ROOT").expect("test profile is required");
        assert_eq!(Some(sandbox), std::env::var_os("LOCALAPPDATA"));
        std::env::var_os("KEYHELM_PACKAGE_TEST_ZIPS").map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/plugins"))
    }

    #[test]
    #[ignore = "requires release ZIPs and an isolated LOCALAPPDATA directory"]
    fn official_release_packages_install_activate_and_uninstall() {
        let source = test_packages();
        let entries = [
            ("app_search", b"keyhelm_search_v1\0".as_slice()),
            ("file_search", b"keyhelm_search_v1\0".as_slice()),
            ("screen_search", b"keyhelm_scan_v1\0".as_slice()),
            ("mouse", b"keyhelm_mouse_v1\0".as_slice()),
            ("remap", b"keyhelm_remap_v1\0".as_slice()),
            (keyhelm_plugin_api::pinned_apps::ID, keyhelm_plugin_api::pinned_apps::SYMBOL),
        ];
        let config = Config::default().with_installed_plugins();
        assert!(entries.iter().all(|(id, _)| !config.plugins.active(id)));
        for (id, _) in entries {
            let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/plugins").join(id).join(MANIFEST_FILE);
            let version = plugin_package::read_definition(&manifest).unwrap().version;
            let bundled = source.join(format!("{id}-{version}-windows-x64.zip"));
            let package = plugin_package::install(Source::File(bundled)).unwrap();
            assert_eq!(package.id, id);
            assert_eq!(installed(id).as_deref(), Some(version.as_str()));
        }
        let config = config.with_installed_plugins();
        let screen = module("screen_search").unwrap();
        assert!(unsafe { screen.symbol::<keyhelm_plugin_api::grid::Entry>(keyhelm_plugin_api::grid::SYMBOL) }.is_some());
        assert!(config.plugins.mode_enabled(crate::keys::Builtin::Grid));
        assert!(config.plugins.mode_enabled(crate::keys::Builtin::Hints));
        assert!(module("grid").is_none());
        for (id, export) in entries {
            assert!(config.plugins.active(id), "{id}");
            type Entry = unsafe extern "C" fn();
            assert!(unsafe { module(id).unwrap().symbol::<Entry>(export) }.is_some(), "{id}");
            plugin_package::uninstall(id).unwrap();
            assert!(installed(id).is_none());
        }
        let config = config.with_installed_plugins();
        assert!(entries.iter().all(|(id, _)| !config.plugins.active(id)));
    }
}
