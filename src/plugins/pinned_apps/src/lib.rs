//! 提供固定区要展示的文件系统项目索引，继承用户保存的顺序。

use keyhelm_plugin_api::{
    identity,
    pinned_apps::{Api, Path, Visit, ID},
    Identity,
};

/// 返回宿主加载 DLL 时校验的插件身份。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> Identity {
    identity(ID)
}

/// 保留旧宿主识别的入口，两种入口共用同一份函数表。
#[no_mangle]
pub extern "C" fn keyhelm_pinned_apps_v1() -> *const Api {
    keyhelm_pinned_paths_v1()
}

/// 返回可处理普通文件、目录及脚本的静态函数表。
#[no_mangle]
pub extern "C" fn keyhelm_pinned_paths_v1() -> *const Api {
    static API: Api = Api { visit };
    &API
}

/// 宿主已校验路径类型，插件只接收有效的 UTF-16 缓冲区并保持顺序。
unsafe extern "C" fn visit(paths: *const Path, len: usize, emit: Visit, context: usize) {
    if len == 0 || paths.is_null() {
        return;
    }
    for (index, path) in std::slice::from_raw_parts(paths, len).iter().enumerate() {
        if !path.units.is_null()
            && path.len > 0
            && path.len <= 32_767
            && !std::slice::from_raw_parts(path.units, path.len).contains(&0)
        {
            emit(context, index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回调记录插件提交的索引，验证过滤和用户排序经过完整 ABI。
    #[test]
    fn shows_file_system_items_in_saved_order() {
        unsafe extern "C" fn collect(context: usize, index: usize) {
            (*(context as *mut Vec<usize>)).push(index);
        }

        let units: Vec<Vec<u16>> = [
            r"C:\软件\工具.EXE",
            r"C:\软件\指南.txt",
            r"C:\软件\工具.Lnk",
            r"C:\软件",
            "",
            "C:\\脚本\0.ps1",
            r"C:\软件\备份.ps1",
        ]
        .iter()
        .map(|path| path.encode_utf16().collect())
        .collect();
        let paths: Vec<_> = units
            .iter()
            .map(|units| Path {
                units: units.as_ptr(),
                len: units.len(),
            })
            .collect();
        let mut result = Vec::new();
        unsafe {
            let api = &*keyhelm_pinned_paths_v1();
            (api.visit)(
                paths.as_ptr(),
                paths.len(),
                collect,
                &mut result as *mut Vec<usize> as usize,
            );
        }
        assert_eq!(result, [0usize, 1, 2, 3, 6]);
    }
}
