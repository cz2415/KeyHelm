//! 启动器和搜索插件之间的进程内接口。

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;

use keyhelm_plugin_api::search::{Api, Entry, Status, Wake, FILE, SHELL, STATUS_SYMBOL, SYMBOL};

use crate::commands::{self, AppTarget, CommandRow, ResultCommand};
use crate::plugin_host::Module;

/// 一条可由宿主绘制和执行的结果。
#[derive(PartialEq, Eq)]
pub(crate) struct SearchResult {
    pub title: String,
    pub command: ResultCommand,
}

/// 插件返回已排序的结果，同时标记是否仍有后台查询。
pub(crate) struct SearchResponse {
    pub results: Vec<SearchResult>,
    /// 插件还有后台查询没完成。宿主在这期间保留上一轮列表，不把空结果当成“没有匹配”。
    pub loading: bool,
}

/// 命令搜索只返回能执行的注册项。展示来源和完整名，便于区分同别名的命令。
pub(crate) fn command_results(
    rows: &[CommandRow],
    query: &str,
    limit: usize,
) -> Vec<SearchResult> {
    commands::search(rows, query)
        .into_iter()
        .filter(|row| row.available)
        .take(limit)
        .map(|row| {
            let title = if row.label == row.id {
                format!("{} · {}", row.id, row.source)
            } else {
                format!("{} · {} · {}", row.label, row.id, row.source)
            };
            SearchResult {
                title,
                command: ResultCommand::Registered(Arc::from(row.id.as_str())),
            }
        })
        .collect()
}

/// 索引补全时尽量保留用户选中的结果。查询回复可选中优先级最高的结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SearchChange {
    #[default]
    None,
    Query,
    Index,
}

/// 唤醒界面线程。窗口已退出时返回 false。
pub(crate) type SearchWake = Arc<dyn Fn() -> bool + Send + Sync>;

/// 搜索后端可用性，供启动器在依赖缺失时显示可操作提示。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SearchAvailability {
    #[default]
    Ready,
    Unavailable,
}

/// 一个弹窗对应一个会话。方法在界面线程执行，耗时任务由插件排队处理。
/// 停用插件或关闭窗口时，宿主丢弃会话，由会话负责取消后台工作。
pub(crate) trait SearchSession {
    /// 输入清空时收到空串，最多返回 limit 条结果。
    fn search(&mut self, query: &str, limit: usize) -> SearchResponse;
    /// 接收一条后台更新，供宿主决定是否刷新列表。
    fn poll(&mut self) -> SearchChange;

    /// 只有文件搜索插件使用文件范围，应用搜索保持默认的全局范围。
    fn file_scope(&self) -> bool {
        false
    }

    /// 旧版搜索插件没有状态导出时按可用处理，保持 ABI 兼容。
    fn availability(&self) -> SearchAvailability {
        SearchAvailability::Ready
    }
}

struct ExternalSearch {
    api: Api,
    session: NonNull<c_void>,
    status: Option<Status>,
    file_scope: bool,
}

/// 每个启动器窗口向已加载的 DLL 创建独立会话。
pub(crate) fn open_external(
    module: Module,
    wake: SearchWake,
    file_scope: bool,
) -> Option<Box<dyn SearchSession>> {
    let entry: Entry = unsafe { module.symbol(SYMBOL)? };
    let api = *unsafe { entry().as_ref()? };
    let status = unsafe { module.symbol::<Status>(STATUS_SYMBOL) };
    let context = Box::into_raw(Box::new(wake)) as usize;
    // 建立会话后，唤醒句柄随最后一个后台使用者释放，包括建立失败的情况。
    let session = unsafe {
        (api.create)(Wake {
            context,
            notify,
            release,
        })
    };
    let Some(session) = NonNull::new(session) else {
        // 插件创建失败时没有机会触发 Drop，主动释放宿主分配的唤醒句柄。
        unsafe { release(context) };
        return None;
    };
    Some(Box::new(ExternalSearch {
        api,
        session,
        status,
        file_scope,
    }))
}

/// 已关闭的窗口由原 SearchWake 识别，句柄本身由后台会话持有。
unsafe extern "C" fn notify(context: usize) -> u8 {
    u8::from((&*(context as *const SearchWake))())
}

/// 用宿主的分配器销毁宿主创建的唤醒句柄。
unsafe extern "C" fn release(context: usize) {
    drop(Box::from_raw(context as *mut SearchWake));
}

impl SearchSession for ExternalSearch {
    /// 回调将结果复制回宿主，插件的内存不离开这次调用。
    fn search(&mut self, query: &str, limit: usize) -> SearchResponse {
        let mut results = Vec::new();
        let loading = unsafe {
            (self.api.query)(
                self.session.as_ptr(),
                query.as_ptr(),
                query.len(),
                limit,
                collect,
                (&mut results as *mut Vec<SearchResult>).cast(),
            )
        } != 0;
        SearchResponse { results, loading }
    }

    /// 把 ABI 更新值映射为启动器已有的刷新动作。
    fn poll(&mut self) -> SearchChange {
        match unsafe { (self.api.poll)(self.session.as_ptr()) } {
            1 => SearchChange::Query,
            2 => SearchChange::Index,
            _ => SearchChange::None,
        }
    }

    fn file_scope(&self) -> bool {
        self.file_scope
    }

    fn availability(&self) -> SearchAvailability {
        match self.status.map(|status| unsafe { status() }) {
            Some(keyhelm_plugin_api::search::STATUS_UNAVAILABLE) => SearchAvailability::Unavailable,
            _ => SearchAvailability::Ready,
        }
    }
}

impl Drop for ExternalSearch {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.session.as_ptr()) };
    }
}

/// 验证基本长度与编码后，用宿主内存保存结果，Shell 目标还需包含完整的 PIDL 项。
unsafe extern "C" fn collect(
    context: *mut c_void,
    title: *const u8,
    title_len: usize,
    kind: u8,
    target: *const c_void,
    target_len: usize,
) {
    if context.is_null()
        || title.is_null()
        || target.is_null()
        || !(1..=65_536).contains(&title_len)
        || !(1..=65_536).contains(&target_len)
    {
        return;
    }
    let Ok(title) = std::str::from_utf8(std::slice::from_raw_parts(title, title_len)) else {
        return;
    };
    let target = match kind {
        FILE if target.cast::<u16>().is_aligned() && target_len <= 32_767 => {
            let wide = std::slice::from_raw_parts(target.cast::<u16>(), target_len);
            if wide.contains(&0) {
                return;
            }
            let path = PathBuf::from(OsString::from_wide(wide));
            if !path.is_absolute() {
                return;
            }
            AppTarget::File(path)
        }
        SHELL => {
            let bytes = std::slice::from_raw_parts(target.cast::<u8>(), target_len);
            if !valid_pidl(bytes) {
                return;
            }
            AppTarget::Shell(Arc::from(bytes))
        }
        _ => return,
    };
    let results = &mut *context.cast::<Vec<SearchResult>>();
    if results.len() < 256 {
        results.push(SearchResult {
            title: title.to_owned(),
            command: ResultCommand::Open(target),
        });
    }
}

/// 避免给 Shell 传递截短、碎片化或含多余尾部的项目 ID 列表。
fn valid_pidl(mut bytes: &[u8]) -> bool {
    while let Some(size) = bytes
        .first_chunk::<2>()
        .map(|len| u16::from_le_bytes(*len) as usize)
    {
        if size == 0 {
            return bytes.len() == 2;
        }
        if size < 2 || size > bytes.len() {
            return false;
        }
        bytes = &bytes[size..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_complete_shell_items_and_one_terminator() {
        assert!(valid_pidl(&[3, 0, 7, 4, 0, 8, 9, 0, 0]));
        assert!(!valid_pidl(&[3, 0, 7, 4, 0, 8]));
        assert!(!valid_pidl(&[1, 0, 0, 0]));
        assert!(!valid_pidl(&[0, 0, 1]));
    }

    #[test]
    fn command_results_use_full_ids_and_exclude_unavailable_commands() {
        let row = |id: &str, alias: &str, available: bool| CommandRow {
            id: id.into(),
            label: id.into(),
            source: "Test commands".into(),
            aliases: vec![alias.into()],
            available,
            user: None,
        };
        let rows = [
            row("addon/disabled", "截图", false),
            row("addon/crop", "区域截图", true),
            row("user.capture", "截图", true),
        ];
        let results = command_results(&rows, "截图", 2);
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0].command,
            ResultCommand::Registered(Arc::from("user.capture"))
        );
        assert_eq!(results[0].title, "user.capture · Test commands");
        assert_eq!(
            results[1].command,
            ResultCommand::Registered(Arc::from("addon/crop"))
        );
    }
}
