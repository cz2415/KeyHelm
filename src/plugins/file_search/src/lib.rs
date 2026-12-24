//! 基于 Everything SDK 的文件搜索插件。
//!
//! Everything 的索引和查询状态由 Everything 客户端维护，插件只负责通过 SDK/IPC
//! 提交最新查询，并把复制后的绝对路径交给 KeyHelm 宿主。

use std::{
    ffi::c_void,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex, OnceLock, Weak},
};

use keyhelm_plugin_api::search::{Api, Emit, Wake, FILE};

#[link(name = "everything_sdk", kind = "static")]
extern "system" {
    fn Everything_SetSearchW(search: *const u16);
    fn Everything_SetMatchPath(enable: i32);
    fn Everything_SetMax(max: u32);
    fn Everything_SetOffset(offset: u32);
    fn Everything_SetSort(sort: u32);
    fn Everything_SetRequestFlags(flags: u32);
    fn Everything_QueryW(wait: i32) -> i32;
    fn Everything_GetNumResults() -> u32;
    fn Everything_GetResultFullPathNameW(index: u32, buffer: *mut u16, size: u32) -> u32;
    fn Everything_IsDBLoaded() -> i32;
    fn Everything_Reset();
}

const EVERYTHING_SORT_NAME_ASCENDING: u32 = 1;
const EVERYTHING_REQUEST_FULL_PATH_AND_FILE_NAME: u32 = 0x0000_0004;
const MAX_QUERY_BYTES: usize = 65_536;
const MAX_PATH_UNITS: usize = 32_767;

/// 插件状态供宿主显示可操作的提示。
pub const STATUS_READY: u8 = 0;
pub const STATUS_UNAVAILABLE: u8 = 1;

/// 插件状态查询只执行一次轻量 IPC 检查，不启动 Everything 或 Windows 服务。
#[no_mangle]
pub extern "C" fn keyhelm_search_status_v1() -> u8 {
    everything_status()
}

/// 插件身份由宿主加载后验证。
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity("file_search")
}

/// 返回进程存续期间有效的搜索 API 表。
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
    /// 后台查询完成后唤醒宿主窗口线程。
    fn notify(&self) -> bool {
        unsafe { (self.0.notify)(self.0.context) != 0 }
    }
}

impl Drop for OwnedWake {
    fn drop(&mut self) {
        unsafe { (self.0.release)(self.0.context) };
    }
}

struct FileSearch {
    _lifetime: Arc<()>,
    requests: mpsc::Sender<Request>,
    updates: mpsc::Receiver<Update>,
    query: String,
    results: Vec<PathBuf>,
    sequence: u64,
}

struct Request {
    sequence: u64,
    query: String,
    limit: usize,
}

struct Response {
    sequence: u64,
    results: Vec<PathBuf>,
}

enum Update {
    Response(Response),
}

/// 建立独立查询会话。Everything 不可用时仍保留会话，以便宿主显示状态并允许重试。
fn start(wake: OwnedWake) -> Option<Box<FileSearch>> {
    let lifetime = Arc::new(());
    let cancel = Arc::downgrade(&lifetime);
    let (requests, input) = mpsc::channel::<Request>();
    let (output, updates) = mpsc::channel::<Update>();
    std::thread::Builder::new()
        .name("file-search-everything".into())
        .spawn(move || run_worker(cancel, input, output, wake))
        .ok()?;
    Some(Box::new(FileSearch {
        _lifetime: lifetime,
        requests,
        updates,
        query: String::new(),
        results: Vec::new(),
        sequence: 0,
    }))
}

/// 单个工作线程串行调用 Everything SDK，避免不同查询交错使用 SDK 的全局结果缓存。
fn run_worker(
    cancel: Weak<()>,
    input: mpsc::Receiver<Request>,
    output: mpsc::Sender<Update>,
    wake: OwnedWake,
) {
    while let Ok(first) = input.recv() {
        let request = input.try_iter().last().unwrap_or(first);
        if cancel.strong_count() == 0 {
            break;
        }
        let results = query_everything(&request.query, request.limit);
        if output
            .send(Update::Response(Response {
                sequence: request.sequence,
                results,
            }))
            .is_err()
            || !wake.notify()
        {
            break;
        }
    }
}

/// 调用 Everything SDK 查询并复制路径，SDK 的内部结果缓存不会跨越本次调用。
fn query_everything(query: &str, limit: usize) -> Vec<PathBuf> {
    if everything_status() != STATUS_READY || limit == 0 {
        return Vec::new();
    }
    // Everything SDK 的搜索结果缓存在进程级状态里，多个启动器会话必须串行完成
    // “提交查询、读取数量、复制路径”这一整个过程。
    static SDK_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = SDK_LOCK.get_or_init(Mutex::default).lock().ok();
    if _guard.is_none() {
        return Vec::new();
    }
    let wide: Vec<u16> = std::ffi::OsStr::new(query)
        .encode_wide()
        .chain([0])
        .collect();
    unsafe {
        Everything_Reset();
        Everything_SetSearchW(wide.as_ptr());
        Everything_SetMatchPath(1);
        Everything_SetMax(limit.min(u32::MAX as usize) as u32);
        Everything_SetOffset(0);
        Everything_SetSort(EVERYTHING_SORT_NAME_ASCENDING);
        Everything_SetRequestFlags(EVERYTHING_REQUEST_FULL_PATH_AND_FILE_NAME);
        if Everything_QueryW(1) == 0 {
            return Vec::new();
        }
        let count = Everything_GetNumResults().min(limit as u32) as usize;
        (0..count)
            .filter_map(|index| result_path(index as u32))
            .collect()
    }
}

/// 读取一个完整路径，必要时扩大缓冲区并拒绝超长结果。
unsafe fn result_path(index: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        let required = Everything_GetResultFullPathNameW(
            index,
            buffer.as_mut_ptr(),
            buffer.len().min(u32::MAX as usize) as u32,
        ) as usize;
        if required == 0 || required > MAX_PATH_UNITS {
            return None;
        }
        if required < buffer.len() {
            buffer.truncate(required);
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buffer)));
        }
        buffer.resize((required + 1).min(MAX_PATH_UNITS + 1), 0);
    }
}

/// Everything SDK 的 IPC 错误表示客户端不可用，数据库未加载也暂时不可查询。
fn everything_status() -> u8 {
    unsafe {
        if Everything_IsDBLoaded() != 0 {
            STATUS_READY
        } else {
            STATUS_UNAVAILABLE
        }
    }
}

// `create` 转移的是 `Box<FileSearch>` 指向的对象地址，ABI 会话类型不能再包一层 Box。
type Session = FileSearch;

unsafe extern "C" fn create(wake: Wake) -> *mut c_void {
    let wake = OwnedWake(wake);
    start(wake).map_or(std::ptr::null_mut(), |session| {
        Box::into_raw(session).cast()
    })
}

unsafe extern "C" fn destroy(session: *mut c_void) {
    if !session.is_null() {
        drop(Box::from_raw(session.cast::<Session>()));
    }
}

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
    } else if query.is_null() || len > MAX_QUERY_BYTES {
        return 0;
    } else {
        let Ok(query) = std::str::from_utf8(std::slice::from_raw_parts(query, len)) else {
            return 0;
        };
        query
    };
    if session.query != query {
        session.query = query.to_owned();
        session.sequence = session.sequence.wrapping_add(1);
        let _ = session.requests.send(Request {
            sequence: session.sequence,
            query: session.query.clone(),
            limit: limit.min(256),
        });
        session.results.clear();
    }
    for path in &session.results {
        let title = path.to_string_lossy();
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        emit(
            context,
            title.as_bytes().as_ptr(),
            title.len(),
            FILE,
            wide.as_ptr().cast(),
            wide.len(),
        );
    }
    u8::from(!session.query.is_empty() && session.results.is_empty())
}

unsafe extern "C" fn poll(session: *mut c_void) -> u8 {
    let Some(session) = session.cast::<Session>().as_mut() else {
        return 0;
    };
    let mut changed = false;
    while let Ok(Update::Response(response)) = session.updates.try_recv() {
        if response.sequence == session.sequence {
            session.results = response.results;
            changed = true;
        }
    }
    u8::from(changed)
}
