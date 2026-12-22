//! 在独立 DLL 内建立应用索引和搜索会话。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;

use keyhelm_plugin_api::search::{Api, Emit, Wake, FILE, SHELL};

#[path = "engine.rs"]
mod engine;

mod commands {
    use std::path::PathBuf;
    use std::sync::Arc;

    /// 插件内用于索引的启动目标。过 ABI 时由宿主复制。
    #[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
    pub(crate) enum AppTarget {
        File(PathBuf),
        Shell(Arc<[u8]>),
    }

    pub(crate) enum ResultCommand {
        Open(AppTarget),
    }
}

mod search {
    use std::sync::Arc;

    use crate::commands::ResultCommand;

    pub(crate) struct SearchResult {
        pub title: String,
        pub command: ResultCommand,
    }

    pub(crate) struct SearchResponse {
        pub results: Vec<SearchResult>,
        pub loading: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub(crate) enum SearchChange {
        None,
        Query,
        Index,
    }

    pub(crate) type SearchWake = Arc<dyn Fn() -> bool + Send + Sync>;

    pub(crate) trait SearchSession {
        fn search(&mut self, query: &str, limit: usize) -> SearchResponse;
        fn poll(&mut self) -> SearchChange;
    }
}

/// 插件身份由宿主加载后验证。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity("app_search")
}

/// 提供搜索工厂。表在 DLL 生命周期内地址固定。
#[no_mangle]
pub extern "C" fn keyhelm_search_v1() -> *const Api {
    static API: Api = Api {
        create,
        destroy,
        query,
        poll,
    };
    &API
}

struct OwnedWake(Wake);

impl OwnedWake {
    /// 后台线程通过宿主回调投递刷新通知。
    fn notify(&self) -> bool {
        unsafe { (self.0.notify)(self.0.context) != 0 }
    }
}

impl Drop for OwnedWake {
    fn drop(&mut self) {
        unsafe { (self.0.release)(self.0.context) };
    }
}

type Session = Box<dyn search::SearchSession>;

/// 将取消标记和线程唤醒与该会话关联。即使创建失败，宿主句柄也会被释放。
unsafe extern "C" fn create(wake: Wake) -> *mut c_void {
    let wake = OwnedWake(wake);
    engine::start(Arc::new(move || wake.notify())).map_or(std::ptr::null_mut(), |search| {
        Box::into_raw(Box::new(search)).cast()
    })
}

/// 释放会话并通知其索引和 PATH 检查尽早取消。
unsafe extern "C" fn destroy(session: *mut c_void) {
    if !session.is_null() {
        drop(Box::from_raw(session.cast::<Session>()));
    }
}

/// 按原有排序产生结果，并在插件释放缓冲区前同步交付给宿主。
unsafe extern "C" fn query(
    session: *mut c_void,
    query: *const u8,
    len: usize,
    limit: usize,
    emit: Emit,
    context: *mut c_void,
) -> u8 {
    let Some(session) = session.cast::<Session>().as_mut() else {
        return 0;
    };
    let query = if len == 0 {
        ""
    } else if query.is_null() || len > 65_536 {
        return 0;
    } else {
        let Ok(query) = std::str::from_utf8(std::slice::from_raw_parts(query, len)) else {
            return 0;
        };
        query
    };
    let response = session.search(query, limit.min(256));
    for result in response.results {
        let commands::ResultCommand::Open(target) = result.command;
        let title = result.title.as_bytes();
        match target {
            commands::AppTarget::File(path) => {
                let wide: Vec<_> = path.as_os_str().encode_wide().collect();
                emit(
                    context,
                    title.as_ptr(),
                    title.len(),
                    FILE,
                    wide.as_ptr().cast(),
                    wide.len(),
                );
            }
            commands::AppTarget::Shell(pidl) => {
                emit(
                    context,
                    title.as_ptr(),
                    title.len(),
                    SHELL,
                    pidl.as_ptr().cast(),
                    pidl.len(),
                );
            }
        }
    }
    u8::from(response.loading)
}

/// 取一批由后台线程发来的更新。
unsafe extern "C" fn poll(session: *mut c_void) -> u8 {
    let Some(session) = session.cast::<Session>().as_mut() else {
        return 0;
    };
    match session.poll() {
        search::SearchChange::None => 0,
        search::SearchChange::Query => 1,
        search::SearchChange::Index => 2,
    }
}
