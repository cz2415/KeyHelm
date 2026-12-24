//! 在线程池调用第三方首页接口，宿主只接收经过验证的卡片数据。

use std::{
    ffi::c_void,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use keyhelm_plugin_api::{command::Utf8, home as abi};

use crate::{
    commands::AppTarget,
    main_push::{result_text, submit_job, Job},
    plugin_host,
};

/// 首页卡片使用独立 ID。宿主以插件 ID 和卡片 ID 寻址用户选择的条目。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Item {
    pub id: String,
    pub title: String,
    pub icon: Option<AppTarget>,
}

/// 为这次打开的首页收集卡片，结果按插件发出的顺序复制到宿主。
pub(crate) fn load(
    plugin: String,
    en: bool,
    wake: impl FnOnce() + Send + 'static,
) -> Job<Vec<Item>> {
    submit_job(
        move |cancelled| {
            let mut results = Results {
                items: Vec::new(),
                cancelled,
            };
            invoke(&plugin, cancelled, |api| {
                let call = abi::Query {
                    language: language(en),
                    limit: abi::MAX_ITEMS,
                };
                unsafe { (api.query)(&call, emit, (&mut results as *mut Results<'_>).cast()) };
            });
            results.items
        },
        wake,
    )
}

/// 在线程池处理显式点击或回车。宿主只接受接口声明的动作状态。
pub(crate) fn select(
    plugin: String,
    id: String,
    en: bool,
    foreground: isize,
    wake: impl FnOnce() + Send + 'static,
) -> Job<u8> {
    submit_job(
        move |cancelled| {
            invoke(&plugin, cancelled, |api| {
                let call = abi::Select {
                    id: Utf8::new(&id),
                    language: language(en),
                    foreground,
                };
                match unsafe { (api.select)(&call) } {
                    status @ (abi::DISMISS | abi::KEEP) => status,
                    _ => abi::FAILED,
                }
            })
            .unwrap_or(abi::FAILED)
        },
        wake,
    )
}

/// 调用期间额外持有 DLL 引用，锁只用于取得引用。任务失效后跳过回调。
fn invoke<T>(plugin: &str, cancelled: &AtomicBool, call: impl FnOnce(&abi::Api) -> T) -> Option<T> {
    plugin_host::with_retained_module(plugin, |module| {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        // 接口及其函数表属于仍在映射中的同一个模块。
        let entry = unsafe { module.symbol::<abi::Entry>(abi::SYMBOL)? };
        let api = unsafe { entry().as_ref()? };
        Some(call(api))
    })
    .flatten()
}

/// 为 ABI 请求借用宿主约定的语言代码。
fn language(en: bool) -> Utf8 {
    Utf8::new(if en { "en" } else { "zh-CN" })
}

struct Results<'a> {
    items: Vec<Item>,
    cancelled: &'a AtomicBool,
}

/// 仅在查询线程上同步接收卡片。丢弃无效数据，取消或达到上限时停止接收。
unsafe extern "C" fn emit(context: *mut c_void, id: Utf8, title: Utf8, icon_path: Utf8) -> u8 {
    let Some(results) = context.cast::<Results<'_>>().as_mut() else {
        return 0;
    };
    if results.cancelled.load(Ordering::Relaxed) || results.items.len() >= abi::MAX_ITEMS {
        return 0;
    }
    let Some(id) = result_text(&id, abi::MAX_ID_BYTES).filter(|id| !id.trim().is_empty()) else {
        return 1;
    };
    let Some(title) =
        result_text(&title, abi::MAX_TITLE_BYTES).filter(|title| !title.trim().is_empty())
    else {
        return 1;
    };
    let Some(icon_path) = result_text(&icon_path, abi::MAX_ICON_BYTES) else {
        return 1;
    };
    let icon = if icon_path.is_empty() {
        None
    } else {
        let path = PathBuf::from(icon_path);
        if !path.is_absolute() {
            return 1;
        }
        Some(AppTarget::File(path))
    };
    if !results.items.iter().any(|item| item.id == id) {
        results.items.push(Item {
            id: id.to_owned(),
            title: title.to_owned(),
            icon,
        });
    }
    u8::from(results.items.len() < abi::MAX_ITEMS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 直接驱动同步回调，验证插件字段边界和宿主复制的数据。
    #[test]
    fn validates_home_cards_and_keeps_first_item_with_duplicate_id() {
        let cancelled = AtomicBool::new(false);
        let mut results = Results {
            items: Vec::new(),
            cancelled: &cancelled,
        };
        let emit_card = |results: &mut Results<'_>, id, title, icon_path| unsafe {
            emit((results as *mut Results<'_>).cast(), id, title, icon_path)
        };
        let invalid_utf8 = [0xff_u8];
        let oversized = "a".repeat(abi::MAX_TITLE_BYTES + 1);
        let absent = Utf8::new("");
        for (id, title, icon) in [
            (Utf8::new(" "), Utf8::new("empty ID"), absent),
            (Utf8::new("id"), Utf8::new("line\nbreak"), absent),
            (Utf8::new("id"), Utf8::new(&oversized), absent),
            (
                Utf8::new("id"),
                Utf8 {
                    ptr: invalid_utf8.as_ptr(),
                    len: invalid_utf8.len(),
                },
                absent,
            ),
            (
                Utf8::new("id"),
                Utf8::new("Relative"),
                Utf8::new("bin\\demo.exe"),
            ),
        ] {
            assert_eq!(emit_card(&mut results, id, title, icon), 1);
        }
        assert!(results.items.is_empty());
        assert_eq!(
            emit_card(
                &mut results,
                Utf8::new("first"),
                Utf8::new("无图标"),
                absent
            ),
            1
        );
        assert_eq!(
            emit_card(
                &mut results,
                Utf8::new("first"),
                Utf8::new("duplicate"),
                absent
            ),
            1
        );
        let path = r"C:\应用\demo.exe";
        assert_eq!(
            emit_card(
                &mut results,
                Utf8::new("second"),
                Utf8::new("工具"),
                Utf8::new(path)
            ),
            1
        );
        assert_eq!(
            results.items,
            [
                Item {
                    id: "first".into(),
                    title: "无图标".into(),
                    icon: None
                },
                Item {
                    id: "second".into(),
                    title: "工具".into(),
                    icon: Some(AppTarget::File(PathBuf::from(path))),
                },
            ]
        );
    }

    /// 取消立即停止，刚好达到上限的调用也必须告诉插件停止。
    #[test]
    fn home_emit_stops_at_limit_or_cancellation() {
        let cancelled = AtomicBool::new(false);
        let mut results = Results {
            items: Vec::new(),
            cancelled: &cancelled,
        };
        let emit_card = |results: &mut Results<'_>, id, title, icon_path| unsafe {
            emit((results as *mut Results<'_>).cast(), id, title, icon_path)
        };
        let title = Utf8::new("Item");
        let absent = Utf8::new("");
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(
            emit_card(&mut results, Utf8::new("cancelled"), title, absent),
            0
        );
        assert!(results.items.is_empty());
        cancelled.store(false, Ordering::Relaxed);
        for index in 0..abi::MAX_ITEMS + 1 {
            let id = index.to_string();
            let accepted_more = emit_card(&mut results, Utf8::new(&id), title, absent);
            assert_eq!(accepted_more, u8::from(index + 1 < abi::MAX_ITEMS));
        }
        assert_eq!(results.items.len(), abi::MAX_ITEMS);
    }

    /// 验证独立第三方 ZIP 可以安装、握手并完成真实查询和无窗口选择动作。
    #[test]
    #[ignore = "requires the home starter ZIP and an isolated LOCALAPPDATA"]
    fn home_starter_zip_queries_and_selects_cards() {
        use crate::{
            config::Config,
            plugin_package::{self, Source},
        };
        use std::{sync::mpsc, time::Duration};

        let sandbox =
            std::env::var_os("KEYHELM_PACKAGE_TEST_ROOT").expect("isolated profile is required");
        assert_eq!(Some(sandbox), std::env::var_os("LOCALAPPDATA"));
        let bundle =
            std::env::var_os("KEYHELM_HOME_TEST_ZIP").expect("home starter ZIP is required");
        let plugin = "demo.home";
        assert!(plugin_host::installed(plugin).is_none());
        let installed = plugin_package::install(Source::File(PathBuf::from(bundle))).unwrap();
        assert_eq!(installed.id, plugin);
        let cfg = Config::default().with_installed_plugins();
        assert!(cfg.plugins.active(plugin));
        assert!(cfg.plugins.definition(plugin).unwrap().home);

        let query = || {
            let (wake, wait) = mpsc::channel();
            let job = load(plugin.to_owned(), true, move || {
                let _ = wake.send(());
            });
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            job.try_take().unwrap()
        };
        let items = query();
        let card = items
            .iter()
            .find(|item| item.id == "info")
            .expect("info card");
        assert!(items.iter().any(|item| item.id == "notepad"));
        assert!(!items.iter().any(|item| item.id == "control"));

        let (wake, wait) = mpsc::channel();
        let job = select(plugin.to_owned(), card.id.clone(), true, 0, move || {
            let _ = wake.send(());
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(job.try_take(), Some(abi::KEEP));
        assert!(query().iter().any(|item| item.id == "control"));

        assert!(plugin_host::unload(plugin));
        plugin_package::uninstall(plugin).unwrap();
    }
}
