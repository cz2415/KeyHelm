//! 调用原生插件的动态搜索接口。界面线程只提交请求和读取快照。

use std::ffi::c_void;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
    Arc,
};

use keyhelm_plugin_api::command::{Invocation, Setting, Utf8};
use keyhelm_plugin_api::main_push as abi;
use windows::Win32::System::Threading::{TrySubmitThreadpoolCallback, PTP_CALLBACK_INSTANCE};

use crate::{
    config::Config,
    plugin_host::{self, Module},
};

/// 宿主身份和设置快照始终保留在进程内，不由插件返回。
#[derive(Clone)]
pub(crate) struct Target {
    pub plugin: String,
    pub command: String,
    pub title: String,
    foreground: isize,
    language: &'static str,
    settings: Arc<[(String, String)]>,
    module: Module,
}

/// 一条由宿主绘制的搜索结果。id 只对产生它的命令有效。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub id: String,
    pub title: String,
    pub subtitle: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Selection {
    #[default]
    Failed,
    Handled,
    OpenPanel,
}

impl Target {
    /// 只有已生效并声明 main_push 的命令能接收查询。
    pub(crate) fn new(
        cfg: &Config,
        plugin: &str,
        command: &str,
        foreground: isize,
    ) -> Option<Self> {
        let entry = cfg.plugins.command(plugin, command)?;
        if !entry.main_push {
            return None;
        }
        let definition = cfg.plugins.definition(plugin)?;
        let module = plugin_host::module(plugin)?;
        let settings = definition
            .settings
            .iter()
            .filter_map(|setting| {
                cfg.plugin_setting(plugin, &setting.key)
                    .map(|value| (setting.key.clone(), value))
            })
            .collect::<Vec<_>>();
        Some(Self {
            plugin: plugin.to_owned(),
            command: command.to_owned(),
            title: if cfg.is_en() {
                entry.label_en.clone()
            } else {
                entry.label_zh.clone()
            },
            foreground,
            language: if cfg.is_en() { "en" } else { "zh-CN" },
            settings: settings.into(),
            module,
        })
    }

    /// 在系统线程池按插件提供的顺序收集动态结果，限制返回数量和长度。
    pub(crate) fn query(
        &self,
        text: &str,
        limit: usize,
        wake: impl FnOnce() + Send + 'static,
    ) -> Job<Vec<Item>> {
        let target = self.clone();
        let text = text.to_owned();
        let limit = limit.min(abi::MAX_RESULTS);
        submit_job(
            move |cancelled| {
                let mut results = Results {
                    items: Vec::new(),
                    limit,
                    cancelled,
                };
                if limit != 0 {
                    target.invoke(|api, invocation| {
                        let call = abi::Query {
                            invocation,
                            text: Utf8::new(&text),
                            limit,
                            language: Utf8::new(target.language),
                        };
                        // 插件只在此调用内使用 context，宿主复制收到的字段。
                        unsafe {
                            (api.query)(&call, emit, (&mut results as *mut Results<'_>).cast())
                        };
                    });
                }
                results.items
            },
            wake,
        )
    }

    /// 让插件处理它自己返回的 ID，或通知宿主打开当前命令的面板。
    pub(crate) fn select(
        &self,
        item: &Item,
        wake: impl FnOnce() + Send + 'static,
    ) -> Job<Selection> {
        let target = self.clone();
        let id = item.id.clone();
        submit_job(
            move |_| {
                target
                    .invoke(|api, invocation| {
                        let call = abi::Select {
                            invocation,
                            id: Utf8::new(&id),
                            language: Utf8::new(target.language),
                        };
                        match unsafe { (api.select)(&call) } {
                            abi::HANDLED => Selection::Handled,
                            abi::OPEN_PANEL => Selection::OpenPanel,
                            _ => Selection::Failed,
                        }
                    })
                    .unwrap_or_default()
            },
            wake,
        )
    }

    /// DLL 在宿主退出前保持映射。借用字段只在本次同步外部调用中有效。
    fn invoke<T>(&self, call: impl FnOnce(&abi::Api, Invocation) -> T) -> Option<T> {
        let entry = unsafe { self.module.symbol::<abi::Entry>(abi::SYMBOL)? };
        let api = unsafe { entry().as_ref()? };
        let settings: Vec<_> = self
            .settings
            .iter()
            .map(|(key, value)| Setting {
                key: Utf8::new(key),
                value: Utf8::new(value),
            })
            .collect();
        Some(call(
            api,
            Invocation {
                command: Utf8::new(&self.command),
                foreground: self.foreground,
                settings: settings.as_ptr(),
                settings_len: settings.len(),
            },
        ))
    }
}

/// 使用完整命令 ID 触发动态搜索，命令后的空白分隔用户输入。
pub(crate) fn match_request<'a>(
    cfg: &Config,
    input: &'a str,
    foreground: isize,
) -> Option<(Target, &'a str)> {
    let (plugin, command, text) = parse_request(input)?;
    Some((Target::new(cfg, plugin, command, foreground)?, text))
}

/// 解析 `@publisher.plugin/command 搜索词`，保留搜索词内的空格和大小写。
fn parse_request(input: &str) -> Option<(&str, &str, &str)> {
    let input = input.strip_prefix('@')?;
    let (qualified, text) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    let (plugin, command) = qualified.split_once('/')?;
    if plugin.is_empty() || command.is_empty() || command.contains('/') {
        return None;
    }
    Some((plugin, command, text.trim_start()))
}

struct Results<'a> {
    items: Vec<Item>,
    limit: usize,
    cancelled: &'a AtomicBool,
}

/// 此回调只在调用插件查询的线程上同步使用，不锁定任何 UI 状态。
unsafe extern "C" fn emit(context: *mut c_void, id: Utf8, title: Utf8, subtitle: Utf8) -> u8 {
    let Some(results) = context.cast::<Results<'_>>().as_mut() else {
        return 0;
    };
    if results.cancelled.load(Ordering::Relaxed) || results.items.len() >= results.limit {
        return 0;
    }
    let Some(id) = result_text(&id, abi::MAX_ID_BYTES).filter(|id| !id.is_empty()) else {
        return 1;
    };
    let Some(title) =
        result_text(&title, abi::MAX_TEXT_BYTES).filter(|title| !title.trim().is_empty())
    else {
        return 1;
    };
    let Some(subtitle) = result_text(&subtitle, abi::MAX_TEXT_BYTES) else {
        return 1;
    };
    if !results.items.iter().any(|item| item.id == id) {
        results.items.push(Item {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
        });
    }
    u8::from(results.items.len() < results.limit)
}

/// ABI 调用方保证切片寿命。拷贝前校验大小、UTF-8 和单行约束。
pub(crate) unsafe fn result_text(value: &Utf8, max: usize) -> Option<&str> {
    if value.len > max {
        return None;
    }
    value
        .read()
        .filter(|text| !text.chars().any(char::is_control))
}

/// UI 持有最新任务。替换或关闭窗口时释放，过期结果不会覆盖新结果。
pub(crate) struct Job<T> {
    receiver: Receiver<T>,
    cancelled: Arc<AtomicBool>,
}

impl<T> Job<T> {
    /// 只读取已完成的结果，未完成时立即返回。
    pub(crate) fn try_take(&self) -> Option<T> {
        self.receiver.try_recv().ok()
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Work<T, F, W> {
    sender: Sender<T>,
    cancelled: Arc<AtomicBool>,
    run: F,
    wake: W,
}

/// 复用 Windows 线程池，不为每个插件或窗口保留额外常驻线程。
pub(crate) fn submit_job<T, F, W>(run: F, wake: W) -> Job<T>
where
    T: Default + Send + 'static,
    F: FnOnce(&AtomicBool) -> T + Send + 'static,
    W: FnOnce() + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let work = Box::into_raw(Box::new(Work {
        sender,
        cancelled: cancelled.clone(),
        run,
        wake,
    }));
    unsafe {
        if TrySubmitThreadpoolCallback(Some(run_job::<T, F, W>), Some(work.cast()), None).is_err() {
            let Work { sender, wake, .. } = *Box::from_raw(work);
            let _ = sender.send(T::default());
            wake();
        }
    }
    Job {
        receiver,
        cancelled,
    }
}

/// 排队期间失效的任务不进入插件，执行后只唤醒仍然存活的窗口。
unsafe extern "system" fn run_job<T, F, W>(_: PTP_CALLBACK_INSTANCE, context: *mut c_void)
where
    T: Send,
    F: FnOnce(&AtomicBool) -> T,
    W: FnOnce(),
{
    let Work {
        sender,
        cancelled,
        run,
        wake,
    } = *Box::from_raw(context.cast::<Work<T, F, W>>());
    if !cancelled.load(Ordering::Relaxed) {
        let result = run(&cancelled);
        if !cancelled.load(Ordering::Relaxed) && sender.send(result).is_ok() {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_complete_ids_and_preserves_query_text() {
        assert_eq!(
            parse_request("@demo.find/open  你好 A B "),
            Some(("demo.find", "open", "你好 A B "))
        );
        assert_eq!(
            parse_request("@demo.find/open"),
            Some(("demo.find", "open", ""))
        );
        assert_eq!(parse_request("@demo.find"), None);
        assert_eq!(parse_request("@demo.find/"), None);
        assert_eq!(parse_request("@demo.find/open/extra"), None);
        assert_eq!(parse_request("demo.find/open"), None);
    }

    #[test]
    fn accepts_valid_unique_results_in_plugin_order_with_a_hard_limit() {
        let cancelled = AtomicBool::new(false);
        let mut results = Results {
            items: Vec::new(),
            limit: 2,
            cancelled: &cancelled,
        };
        let context = (&mut results as *mut Results<'_>).cast();
        let emit_row =
            |id, title| unsafe { emit(context, Utf8::new(id), Utf8::new(title), Utf8::new("")) };
        assert_eq!(emit_row("b", "第二项"), 1);
        assert_eq!(emit_row("b", "重复"), 1);
        assert_eq!(emit_row("a", "多行\n不允许"), 1);
        assert_eq!(emit_row("a", "第一项"), 0);
        assert_eq!(emit_row("c", "超过限制"), 0);
        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            ["第二项", "第一项"]
        );
    }

    #[test]
    fn cancelled_requests_stop_receiving_results() {
        let cancelled = AtomicBool::new(true);
        let mut results = Results {
            items: Vec::new(),
            limit: 8,
            cancelled: &cancelled,
        };
        let context = (&mut results as *mut Results<'_>).cast();
        let field = Utf8::new("item");
        assert_eq!(unsafe { emit(context, field, field, field) }, 0);
        assert!(results.items.is_empty());
    }

    #[test]
    fn query_jobs_publish_results_before_waking_the_window_thread() {
        let thread = std::thread::current().id();
        let (sender, receiver) = mpsc::channel();
        let job = submit_job(
            move |_| std::thread::current().id() != thread,
            move || {
                let _ = sender.send(());
            },
        );
        receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(job.try_take(), Some(true));
    }

    #[test]
    #[ignore = "requires the plugin starter ZIP and an isolated LOCALAPPDATA"]
    fn plugin_starter_zip_runs_dynamic_search_and_requests_a_host_panel() {
        use crate::plugin_package::{self, Source};
        use crate::plugin_panel::Panel;
        use std::{path::PathBuf, time::Duration};

        let profile =
            std::env::var_os("KEYHELM_PACKAGE_TEST_ROOT").expect("isolated profile is required");
        assert_eq!(Some(profile), std::env::var_os("LOCALAPPDATA"));
        let bundle =
            std::env::var_os("KEYHELM_MAIN_PUSH_TEST_ZIP").expect("plugin starter ZIP is required");
        assert!(plugin_host::installed("demo.snippets").is_none());
        let installed = plugin_package::install(Source::File(PathBuf::from(bundle))).unwrap();
        assert_eq!(installed.id, "demo.snippets");
        let mut cfg = Config::default().with_installed_plugins();
        cfg.lang = "en".into();
        let (target, query) = match_request(&cfg, "@demo.snippets/search meeting", 0).unwrap();
        assert_eq!(query, "meeting");

        let (wake, wait) = mpsc::channel();
        let lookup = target.query(query, 8, move || {
            let _ = wake.send(());
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let results = lookup.try_take().unwrap();
        assert_eq!(
            results
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["meeting"]
        );
        assert_eq!(results[0].title, "Meeting notes");

        let (wake, wait) = mpsc::channel();
        let selected = target.select(&results[0], move || {
            let _ = wake.send(());
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(selected.try_take(), Some(Selection::OpenPanel));

        let ctx = egui::Context::default();
        assert!(Panel::open(
            &cfg,
            &target.plugin,
            &target.command,
            &results[0].id,
            0,
            &ctx
        )
        .is_some());
        cfg.plugins.set_enabled(&installed.id, false);
        assert!(match_request(&cfg, "@demo.snippets/search meeting", 0).is_none());
        plugin_package::uninstall(&installed.id).unwrap();
    }
}
