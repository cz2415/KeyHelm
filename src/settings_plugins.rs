//! 双栏插件市场与本机插件管理。GitHub 查询和 ZIP 操作都在后台运行。

use super::*;
use crate::{
    plugin_catalog::{newer_version, Catalog, Entry, Release},
    plugin_definition::Definition,
    plugin_host,
    plugin_package::{self, Installed, Source},
};
use std::{
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[path = "settings_plugin_fields.rs"]
mod fields;

pub(super) const POLL_TIMER: usize = 2;
pub(super) const LIST: i32 = 261;
const SEARCH: i32 = 262;
const IMPORT: i32 = 263;
pub(super) const INSTALL: i32 = 264;
const ENABLE: i32 = 265;
const DISABLE: i32 = 266;
const UNINSTALL: i32 = 267;
const STATUS: i32 = 268;
const TITLE: i32 = 269;
pub(super) const MARKETPLACE: i32 = 276;
pub(super) const INSTALLED: i32 = 277;
const REFRESH: i32 = 278;
const INFO: i32 = 279;
const DESCRIPTION: i32 = 291;
const CATALOG_STATUS: i32 = 292;
const URL: i32 = 293;
const DOWNLOAD_URL: i32 = 294;
pub(super) const ROW_H: i32 = 50;
const SIDEBAR_W: i32 = 292;
pub(super) const DIVIDER: i32 = PAD + SIDEBAR_W + 14;
const DETAIL_X: i32 = DIVIDER + 16;
const DETAIL_W: i32 = W - PAD - DETAIL_X;
const MARKET_INFO_H: i32 = 52;
const INSTALLED_INFO_H: i32 = 22;
const REFRESH_INTERVAL: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Marketplace,
    Installed,
}

struct Row {
    id: String,
    name: String,
    status: String,
}

/// 在设置窗口保留目录快照、列表行与后台刷新状态。
struct Panel {
    tab: Tab,
    catalog: Catalog,
    rows: Vec<Row>,
    checked: Option<Instant>,
    fetching: Option<Receiver<Result<Catalog, String>>>,
    cached: bool,
}

enum Completion {
    Installed(Installed),
    Removed,
}

thread_local! {
    static JOB: RefCell<Option<Receiver<Result<Completion, String>>>> = const { RefCell::new(None) };
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

fn panel<T>(get: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    PANEL.with(|panel| panel.borrow_mut().as_mut().map(get))
}

/// 与其他设置页共享主题、原地语言切换和键盘导航。
pub(super) unsafe fn build(hwnd: HWND, en: bool) {
    PANEL.with(|panel| {
        *panel.borrow_mut() = Some(Panel {
            tab: Tab::Marketplace,
            catalog: Catalog::cached_or_bundled(),
            rows: Vec::new(),
            checked: None,
            fetching: None,
            cached: false,
        })
    });
    soft_button(
        hwnd,
        en,
        MARKETPLACE,
        ("插件市场", "Marketplace"),
        Rect::wh(PAD, 51, 110, 29),
    );
    soft_button(
        hwnd,
        en,
        INSTALLED,
        ("已安装", "Installed"),
        Rect::wh(PAD + 115, 51, 98, 29),
    );
    button_t(
        hwnd,
        en,
        "刷新目录",
        "Refresh catalog",
        REFRESH,
        W - PAD - 124,
        53,
        124,
    );
    button_t(
        hwnd,
        en,
        "导入本地 ZIP…",
        "Import local ZIP…",
        IMPORT,
        W - PAD - 158,
        53,
        158,
    );
    edit(hwnd, SEARCH, PAD, 98, SIDEBAR_W);
    add(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP.0
            | WS_VSCROLL.0
            | WS_BORDER.0
            | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32,
        0,
        LIST,
        PAD,
        134,
        SIDEBAR_W,
        252,
        false,
    );
    edit(hwnd, URL, PAD, 359, 193);
    button_t(
        hwnd,
        en,
        "安装链接",
        "Install URL",
        DOWNLOAD_URL,
        PAD + 201,
        359,
        SIDEBAR_W - 201,
    );
    small_text(hwnd, CATALOG_STATUS, DETAIL_X, 57, 290, 22);
    heading(hwnd, TITLE, "", DETAIL_X, 98, DETAIL_W);
    small_text(hwnd, INFO, DETAIL_X, 129, DETAIL_W, MARKET_INFO_H);
    add(
        hwnd,
        w!("STATIC"),
        "",
        STATIC_LITERAL_TEXT,
        0,
        DESCRIPTION,
        DETAIL_X,
        181,
        DETAIL_W,
        92,
        false,
    );
    button_t(hwnd, en, "安装", "Install", INSTALL, DETAIL_X, 282, 120);
    button_t(hwnd, en, "启用", "Enable", ENABLE, DETAIL_X, 157, 83);
    button_t(hwnd, en, "停用", "Disable", DISABLE, DETAIL_X, 157, 83);
    button_t(
        hwnd,
        en,
        "卸载",
        "Uninstall",
        UNINSTALL,
        DETAIL_X + 94,
        157,
        94,
    );
    small_text(hwnd, STATUS, DETAIL_X, 374, DETAIL_W, 24);
    fields::build(hwnd, en);
}

/// 只在进入插件市场时自动刷新，后台安装与页面切换保持独立。
pub(super) unsafe fn enter(hwnd: HWND) {
    if !cfg!(test)
        && panel(|panel| {
            panel.tab == Tab::Marketplace
                && panel
                    .checked
                    .is_none_or(|checked| checked.elapsed() >= REFRESH_INTERVAL)
        }) == Some(true)
    {
        reload_catalog(hwnd);
    }
    refresh(hwnd);
}

/// 关闭设置窗口后释放行、详情文本与目录快照。
pub(super) fn close() {
    PANEL.with(|panel| panel.borrow_mut().take());
    fields::discard();
}

pub(super) fn tab_selected(id: i32) -> bool {
    panel(|panel| {
        matches!(
            (panel.tab, id),
            (Tab::Marketplace, MARKETPLACE) | (Tab::Installed, INSTALLED)
        )
    }) == Some(true)
}

fn in_progress() -> bool {
    JOB.with(|job| job.borrow().is_some())
}

fn current_config() -> Config {
    hook::shared()
        .and_then(|shared| shared.cfg.lock().ok().map(|config| (**config).clone()))
        .or_else(|| with_ui(|ui| ui.draft.clone()))
        .unwrap_or_else(Config::load)
}

/// 以插件 ID 保持选择，避免安装或卸载改变行号时操作到另一项。
fn selection(hwnd: HWND) -> Option<String> {
    let index = send(hwnd, LIST, LB_GETCURSEL, 0, 0) as usize;
    panel(|panel| panel.rows.get(index).map(|row| row.id.clone())).flatten()
}

/// 查询已安装的清单，包括用户已停用的插件。
fn installed<'a>(cfg: &'a Config, id: &str) -> Option<&'a Definition> {
    cfg.plugins.definition(id)
}

/// 已安装的旧屏幕标签包和新包可能同为 0.1.0，以合并后的命令判定升级资格。
fn can_install(entry: &Entry, cfg: &Config, release: &Release) -> bool {
    let Some(plugin) = installed(cfg, &entry.id) else {
        return true;
    };
    if plugin_host::update_pending(&entry.id) {
        return false;
    }
    newer_version(&release.version, &plugin.version)
        || (entry.id == "screen_search"
            && release.version == plugin.version
            && !plugin.commands.iter().any(|command| command.key == "grid"))
}

fn installed_status(cfg: &Config, plugin: &Definition, en: bool) -> &'static str {
    if !cfg.plugins.requested(&plugin.id) {
        keys::tr(en, "已停用", "Disabled")
    } else if plugin_host::update_pending(&plugin.id) {
        keys::tr(en, "重启后更新", "Update pending restart")
    } else if cfg.plugins.active(&plugin.id) {
        keys::tr(en, "已启用", "Enabled")
    } else {
        keys::tr(en, "未加载", "Could not load")
    }
}

fn market_rows(entries: &[Entry], cfg: &Config, filter: &str, en: bool) -> Vec<Row> {
    entries
        .iter()
        .filter(|entry| entry.matches(filter))
        .map(|entry| {
            let existing = installed(cfg, &entry.id);
            let status = match (existing, entry.compatible_release()) {
                (Some(plugin), _) if plugin_host::update_pending(&plugin.id) => {
                    keys::tr(en, "重启后更新", "Update pending restart")
                }
                (Some(_), Some(release)) if can_install(entry, cfg, release) => {
                    keys::tr(en, "有更新", "Update available")
                }
                (Some(_), _) => keys::tr(en, "已安装", "Installed"),
                (None, Some(_)) => keys::tr(en, "可安装", "Available"),
                (None, None) => keys::tr(en, "需要更新 KeyHelm", "Requires a newer KeyHelm"),
            };
            Row {
                id: entry.id.clone(),
                name: if en {
                    entry.name_en.clone()
                } else {
                    entry.name_zh.clone()
                },
                status: status.into(),
            }
        })
        .collect()
}

fn installed_rows(cfg: &Config, filter: &str, en: bool) -> Vec<Row> {
    let filter = filter.trim().to_lowercase();
    cfg.plugins
        .definitions()
        .iter()
        .filter(|plugin| {
            [&plugin.id, &plugin.name_zh, &plugin.name_en]
                .iter()
                .any(|value| value.to_lowercase().contains(&filter))
        })
        .map(|plugin| Row {
            id: plugin.id.clone(),
            name: if en {
                plugin.name_en.clone()
            } else {
                plugin.name_zh.clone()
            },
            status: installed_status(cfg, plugin, en).into(),
        })
        .collect()
}

/// 锁定重绘后更新列表与详情，按插件 ID 保留键盘和鼠标选中的条目。
pub(super) unsafe fn refresh(hwnd: HWND) {
    let Some((PLUGINS, en)) = with_ui(|ui| (ui.page, ui.draft.is_en())) else {
        return;
    };
    let current = selection(hwnd);
    let cfg = current_config();
    let filter = text(hwnd, SEARCH);
    let Some(rows) = panel(|panel| match panel.tab {
        Tab::Marketplace => market_rows(&panel.catalog.0, &cfg, &filter, en),
        Tab::Installed => installed_rows(&cfg, &filter, en),
    }) else {
        return;
    };
    let list = ctl(hwnd, LIST);
    send(hwnd, LIST, WM_SETREDRAW, 0, 0);
    send(hwnd, LIST, LB_RESETCONTENT, 0, 0);
    let accepted: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            // LBS_HASSTRINGS 为键盘首字匹配和辅助功能保留原生标签。
            let label = wide(&row.name);
            send(hwnd, LIST, LB_ADDSTRING, 0, label.as_ptr() as isize) >= 0
        })
        .collect();
    let at = current
        .and_then(|id| accepted.iter().position(|row| row.id == id))
        .unwrap_or(0);
    panel(|panel| panel.rows = accepted);
    send(hwnd, LIST, LB_SETCURSEL, at, 0);
    send(hwnd, LIST, WM_SETREDRAW, 1, 0);
    let _ = RedrawWindow(
        Some(list),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_FRAME,
    );
    show_details(hwnd, &cfg, en);
    if in_progress() || panel(|panel| panel.fetching.is_some()) == Some(true) {
        let _ = SetTimer(Some(hwnd), POLL_TIMER, 100, None);
    }
}

fn entry(id: &str) -> Option<Entry> {
    panel(|panel| panel.catalog.0.iter().find(|entry| entry.id == id).cloned()).flatten()
}

/// 用同一组详情控件显示目录信息或本机插件操作；市场详情不显示用户设置。
unsafe fn show_details(hwnd: HWND, cfg: &Config, en: bool) {
    let Some((tab, fetching, cached)) =
        panel(|panel| (panel.tab, panel.fetching.is_some(), panel.cached))
    else {
        return;
    };
    let selected = selection(hwnd);
    let current = selected.as_deref().and_then(|id| installed(cfg, id));
    let market = tab == Tab::Marketplace;
    let busy = in_progress();
    let cue = wide(if market {
        keys::tr(en, "搜索插件", "Search plugins")
    } else {
        keys::tr(en, "搜索已安装插件", "Search installed plugins")
    });
    send(hwnd, SEARCH, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
    for (id, visible) in [
        (REFRESH, market),
        (CATALOG_STATUS, market),
        (IMPORT, !market),
        (DESCRIPTION, market),
        (URL, !market),
        (DOWNLOAD_URL, !market),
        (
            ENABLE,
            !market && current.is_some_and(|plugin| !cfg.plugins.requested(&plugin.id)),
        ),
        (
            DISABLE,
            !market && current.is_some_and(|plugin| cfg.plugins.requested(&plugin.id)),
        ),
        (UNINSTALL, !market && current.is_some()),
    ] {
        show(hwnd, id, visible);
    }
    for id in [IMPORT, ENABLE, DISABLE, UNINSTALL, DOWNLOAD_URL] {
        let _ = EnableWindow(ctl(hwnd, id), !busy);
    }
    let url_cue = wide(keys::tr(
        en,
        "插件 ZIP 的 HTTPS 链接",
        "Plugin ZIP HTTPS URL",
    ));
    send(hwnd, URL, EM_SETCUEBANNER, 1, url_cue.as_ptr() as isize);
    let _ = EnableWindow(ctl(hwnd, REFRESH), !fetching);
    set_text(
        hwnd,
        CATALOG_STATUS,
        if fetching {
            keys::tr(en, "正在检查插件目录…", "Checking for plugins…")
        } else if cached {
            keys::tr(en, "使用本地插件目录", "Using local plugin catalog")
        } else {
            ""
        },
    );
    show(hwnd, INSTALL, false);
    set_text(hwnd, INFO, "");
    set_text(hwnd, DESCRIPTION, "");
    if market {
        fields::close(hwnd);
        if let Some(entry) = selected.as_deref().and_then(entry) {
            set_text(
                hwnd,
                TITLE,
                if en { &entry.name_en } else { &entry.name_zh },
            );
            set_text(
                hwnd,
                DESCRIPTION,
                if en {
                    &entry.description_en
                } else {
                    &entry.description_zh
                },
            );
            if let Some(release) = entry.compatible_release() {
                let host_range = release.max_host.as_deref().map_or_else(
                    || format!("{}+", release.min_host),
                    |max| format!("{}–{max}", release.min_host),
                );
                let requires = keys::tr(en, "需要 KeyHelm", "Requires KeyHelm");
                let detail = format!(
                    "{} · {}\n{requires} {host_range}",
                    entry.publisher, release.version
                );
                set_text(hwnd, INFO, &detail);
                if can_install(&entry, cfg, release) {
                    let label = if current.is_some() {
                        keys::tr(en, "更新", "Update")
                    } else {
                        keys::tr(en, "安装", "Install")
                    };
                    set_text(hwnd, INSTALL, label);
                    let _ = EnableWindow(ctl(hwnd, INSTALL), !busy);
                    show(hwnd, INSTALL, true);
                }
            } else {
                set_text(
                    hwnd,
                    INFO,
                    keys::tr(
                        en,
                        "需要更新 KeyHelm 才能安装",
                        "Update KeyHelm to install this plugin",
                    ),
                );
            }
        } else {
            set_text(
                hwnd,
                TITLE,
                keys::tr(en, "没有匹配的插件", "No matching plugins"),
            );
        }
    } else if let Some(plugin) = current {
        set_text(
            hwnd,
            TITLE,
            if en { &plugin.name_en } else { &plugin.name_zh },
        );
        let version = plugin_host::installed(&plugin.id).unwrap_or_else(|| plugin.version.clone());
        set_text(
            hwnd,
            INFO,
            &format!("{version} · {}", installed_status(cfg, plugin, en)),
        );
        fields::sync(hwnd, cfg, plugin, en);
    } else {
        let label = if cfg.plugins.definitions().is_empty() {
            keys::tr(en, "尚未安装插件", "No plugins installed")
        } else {
            keys::tr(en, "没有匹配的插件", "No matching plugins")
        };
        set_text(hwnd, TITLE, label);
        fields::close(hwnd);
    }
}

unsafe fn show(hwnd: HWND, id: i32, visible: bool) {
    let _ = ShowWindow(ctl(hwnd, id), if visible { SW_SHOWNA } else { SW_HIDE });
}

/// 用主题绘制双行列表项，仍由原生列表处理选择和焦点。
pub(super) fn draw_row(d: &DRAWITEMSTRUCT, font: HFONT, sc: f32, palette: &paint::Palette) {
    panel(|panel| {
        if let Some(row) = panel.rows.get(d.itemID as usize) {
            paint::plugin_row(d, &row.name, &row.status, font, sc, palette);
        }
    });
}

/// 选择单个 ZIP，保留 Windows 路径的原始 UTF-16。
unsafe fn choose_file(hwnd: HWND, en: bool) -> Option<PathBuf> {
    let filter = wide(keys::tr(
        en,
        "ZIP 插件 (*.zip)\0*.zip\0",
        "ZIP plugins (*.zip)\0*.zip\0",
    ));
    let mut path = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !GetOpenFileNameW(&mut dialog).as_bool() {
        return None;
    }
    let end = path.iter().position(|&ch| ch == 0)?;
    Some(PathBuf::from(std::ffi::OsString::from_wide(&path[..end])))
}

/// 未配置发行公钥的开发构建由用户确认包来源。
unsafe fn trusted_source(hwnd: HWND, en: bool) -> bool {
    if option_env!("KEYHELM_PLUGIN_PUBLIC_KEY").is_some() {
        return true;
    }
    let prompt = wide(keys::tr(
        en,
        "插件会在 KeyHelm 进程中运行。请只安装来自可信来源的 ZIP。继续安装？",
        "Plugins run inside KeyHelm. Install only ZIP files from sources you trust. Continue?",
    ));
    MessageBoxW(
        Some(hwnd),
        PCWSTR(prompt.as_ptr()),
        w!("KeyHelm"),
        MB_ICONQUESTION | MB_YESNO | MB_DEFBUTTON2,
    ) == IDYES
}

/// 后台刷新目录，网络失败时保留现有快照并显示离线状态。
unsafe fn reload_catalog(hwnd: HWND) {
    if panel(|panel| panel.fetching.is_some()) != Some(false) {
        return;
    }
    let (sender, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("plugin-catalog".into())
        .spawn(move || {
            let _ = sender.send(Catalog::refresh());
        });
    panel(|panel| {
        panel.checked = Some(Instant::now());
        if spawned.is_ok() {
            panel.fetching = Some(receiver);
        } else {
            panel.cached = true;
        }
    });
    if spawned.is_ok() {
        let _ = SetTimer(Some(hwnd), POLL_TIMER, 100, None);
    }
}

/// 包操作在后台运行，提交完成后请求宿主刷新已安装的定义。
unsafe fn start(
    hwnd: HWND,
    operation: impl FnOnce() -> Result<Completion, String> + Send + 'static,
) {
    let (sender, receiver) = mpsc::channel();
    let en = with_ui(|ui| ui.draft.is_en()).unwrap_or(false);
    let thread = std::thread::Builder::new()
        .name("plugin-install".into())
        .spawn(move || {
            let result = operation();
            if result.is_ok() {
                hook::request_reload_plugins();
            }
            let _ = sender.send(result);
        });
    if let Err(error) = thread {
        report(hwnd, en, Err(error.to_string()));
        return;
    }
    JOB.with(|job| *job.borrow_mut() = Some(receiver));
    set_text(
        hwnd,
        STATUS,
        keys::tr(en, "正在处理插件…", "Working on the plugin…"),
    );
    show_details(hwnd, &current_config(), en);
    let _ = SetTimer(Some(hwnd), POLL_TIMER, 100, None);
}

unsafe fn report(hwnd: HWND, en: bool, result: Result<(), String>) {
    match result {
        Ok(()) => set_text(hwnd, STATUS, keys::tr(en, "已完成", "Done")),
        Err(error) => {
            let title = keys::tr(en, "插件操作失败", "Plugin operation failed");
            set_text(hwnd, STATUS, title);
            let title = wide(title);
            let text = wide(&error);
            MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

pub(super) unsafe fn poll(hwnd: HWND) {
    let en = with_ui(|ui| ui.draft.is_en()).unwrap_or(false);
    let catalog_changed = panel(|panel| {
        let Some(receiver) = &panel.fetching else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(catalog)) => {
                panel.catalog = catalog;
                panel.cached = false;
            }
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => panel.cached = true,
            Err(TryRecvError::Empty) => return false,
        }
        panel.fetching = None;
        true
    })
    .unwrap_or(false);
    let result = JOB.with(|job| {
        let result = job.borrow().as_ref()?.try_recv();
        let result = match result {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                Err(keys::tr(en, "插件处理已停止。", "Plugin worker stopped.").into())
            }
        };
        job.borrow_mut().take();
        Some(result)
    });
    if catalog_changed || result.is_some() {
        refresh(hwnd);
    }
    if !in_progress() && panel(|panel| panel.fetching.is_some()) != Some(true) {
        let _ = KillTimer(Some(hwnd), POLL_TIMER);
    }
    match result {
        Some(Ok(Completion::Installed(plugin))) => {
            let installed = keys::tr(en, "已安装", "Installed");
            set_text(
                hwnd,
                STATUS,
                &format!("{installed} {} {}", plugin.id, plugin.version),
            );
        }
        Some(Ok(Completion::Removed)) => {
            set_text(hwnd, STATUS, keys::tr(en, "已卸载", "Uninstalled"))
        }
        Some(Err(error)) => report(hwnd, en, Err(error)),
        None => {}
    }
}

fn toggle(id: &str, enabled: bool) -> Result<(), String> {
    let mut cfg = current_config();
    cfg.plugins.set_enabled(id, enabled);
    let cfg = cfg.with_installed_plugins();
    if enabled && !cfg.plugins.active(id) {
        return Err(keys::tr(
            cfg.is_en(),
            "无法加载插件，请重新安装。",
            "Could not load the plugin. Reinstall it and try again.",
        )
        .into());
    }
    cfg.save().map_err(|error| error.to_string())?;
    hook::apply_config(Arc::new(cfg));
    Ok(())
}

/// 标签切换时重置搜索条件，并为本机插件的手动链接输入留出空间。
unsafe fn switch_tab(hwnd: HWND, tab: Tab) {
    let previous = panel(|panel| std::mem::replace(&mut panel.tab, tab));
    if previous == Some(tab) {
        return;
    }
    fields::close(hwnd);
    send(hwnd, LIST, LB_SETCURSEL, usize::MAX, 0);
    let sc = with_ui(|ui| ui.sc).unwrap_or(1.0);
    let px = |value: i32| (value as f32 * sc).round() as i32;
    // 市场信息需要多行；已安装页只显示版本和状态，为下方操作按钮留出空间。
    let (list_h, info_h) = match tab {
        Tab::Marketplace => (252, MARKET_INFO_H),
        Tab::Installed => (214, INSTALLED_INFO_H),
    };
    for (id, width, height) in [(LIST, SIDEBAR_W, list_h), (INFO, DETAIL_W, info_h)] {
        let _ = SetWindowPos(
            ctl(hwnd, id), None, 0, 0, px(width), px(height),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    for id in [MARKETPLACE, INSTALLED] {
        let _ = InvalidateRect(Some(ctl(hwnd, id)), None, false);
    }
    set_text(hwnd, SEARCH, "");
    set_text(hwnd, STATUS, "");
    enter(hwnd);
}

/// 搜索框内的上下方向键可以直接进入当前结果列表。
pub(super) unsafe fn translate(hwnd: HWND, msg: &MSG) -> bool {
    if msg.hwnd != ctl(hwnd, SEARCH)
        || msg.message != WM_KEYDOWN
        || !matches!(msg.wParam.0, 0x26 | 0x28)
    {
        return false;
    }
    let _ = SetFocus(Some(ctl(hwnd, LIST)));
    true
}

pub(super) unsafe fn command(hwnd: HWND, id: i32, note: u32) -> bool {
    if id == SEARCH && note == EN_CHANGE {
        refresh(hwnd);
        return true;
    }
    if id == LIST && note == LBN_SELCHANGE {
        let en = with_ui(|ui| ui.draft.is_en()).unwrap_or(false);
        show_details(hwnd, &current_config(), en);
        return true;
    }
    if fields::owns(id) {
        if !in_progress() {
            fields::command(hwnd, id, note);
        }
        return true;
    }
    if !matches!(
        id,
        MARKETPLACE
            | INSTALLED
            | REFRESH
            | IMPORT
            | INSTALL
            | ENABLE
            | DISABLE
            | UNINSTALL
            | DOWNLOAD_URL
    ) {
        return false;
    }
    if note != BN_CLICKED {
        return true;
    }
    match id {
        MARKETPLACE => switch_tab(hwnd, Tab::Marketplace),
        INSTALLED => switch_tab(hwnd, Tab::Installed),
        REFRESH => {
            reload_catalog(hwnd);
            refresh(hwnd);
        }
        _ => {}
    }
    if in_progress() {
        return true;
    }
    let en = with_ui(|ui| ui.draft.is_en()).unwrap_or(false);
    match id {
        IMPORT => {
            if let Some(file) = choose_file(hwnd, en) {
                if trusted_source(hwnd, en) {
                    start(hwnd, move || install(Source::File(file)));
                }
            }
        }
        INSTALL => {
            if let Some(plugin) = selection(hwnd).as_deref().and_then(entry) {
                if let Some(release) = plugin
                    .compatible_release()
                    .filter(|release| can_install(&plugin, &current_config(), release))
                {
                    let source = Source::Official {
                        url: release.url.clone(),
                        id: plugin.id.clone(),
                        version: release.version.clone(),
                    };
                    if trusted_source(hwnd, en) {
                        start(hwnd, move || install(source));
                    }
                }
            }
        }
        DOWNLOAD_URL => {
            let url = text(hwnd, URL).trim().to_string();
            if url.is_empty() {
                set_text(
                    hwnd,
                    STATUS,
                    keys::tr(en, "请输入 HTTPS 下载地址", "Enter an HTTPS download URL"),
                );
            } else if trusted_source(hwnd, en) {
                start(hwnd, move || install(Source::Url(url)));
            }
        }
        UNINSTALL => {
            if let Some(id) = selection(hwnd) {
                start(hwnd, move || {
                    plugin_package::uninstall(&id).map(|()| Completion::Removed)
                });
            }
        }
        ENABLE | DISABLE => {
            if let Some(plugin) = selection(hwnd) {
                report(hwnd, en, toggle(&plugin, id == ENABLE));
            }
        }
        _ => {}
    }
    true
}

/// 由安装器返回提交的插件身份；宿主随后按保存的启用偏好刷新。
fn install(source: Source) -> Result<Completion, String> {
    plugin_package::install(source).map(Completion::Installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::POINT;

    #[test]
    #[ignore = "opens the settings controls off screen without injecting input"]
    fn marketplace_filters_and_switches_to_installed_details() {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let mut cfg = Config::default();
            cfg.lang = "en".into();
            cfg.theme = Theme::Dark;
            let hwnd = create(cfg, true).expect("offscreen settings window");
            select_page(hwnd, PLUGINS);
            let capture = |name| {
                if let Some(out) = std::env::var_os("KEYHELM_SETTINGS_PREVIEW_DIR") {
                    let out = Path::new(&out);
                    std::fs::create_dir_all(out).unwrap();
                    capture_window(hwnd, &out.join(name)).unwrap();
                }
            };
            capture("plugin-marketplace-dark.png");

            set_text(hwnd, SEARCH, "九宫格");
            assert_eq!(send(hwnd, LIST, LB_GETCOUNT, 0, 0), 1);
            assert_eq!(selection(hwnd).as_deref(), Some("screen_search"));
            assert_eq!(text(hwnd, TITLE), "Screen Labels");
            assert!(text(hwnd, DESCRIPTION).contains("grid"));
            assert!(IsWindowVisible(ctl(hwnd, DESCRIPTION)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, IMPORT)).as_bool());

            assert!(command(hwnd, INSTALLED, BN_CLICKED));
            set_text(hwnd, SEARCH, "mouse");
            assert_eq!(send(hwnd, LIST, LB_GETCOUNT, 0, 0), 1);
            assert_eq!(selection(hwnd).as_deref(), Some("mouse"));
            assert!(IsWindowVisible(ctl(hwnd, IMPORT)).as_bool());
            assert!(IsWindowVisible(ctl(hwnd, URL)).as_bool());
            assert!(IsWindowVisible(ctl(hwnd, DISABLE)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, DESCRIPTION)).as_bool());
            capture("plugin-installed-dark.png");

            // Win32 仍将被兄弟控件盖住的按钮报告为可见，额外检查真实窗口边界。
            let bounds = |id| {
                let mut rect = RECT::default();
                GetWindowRect(ctl(hwnd, id), &mut rect).unwrap();
                rect
            };
            set_text(hwnd, SEARCH, "");
            for id in ["app_search", "mouse", "remap", "mouse", "screen_search"] {
                let index = panel(|panel| panel.rows.iter().position(|row| row.id == id)).flatten().unwrap();
                send(hwnd, LIST, LB_SETCURSEL, index, 0);
                assert!(command(hwnd, LIST, LBN_SELCHANGE));
                assert_eq!(selection(hwnd).as_deref(), Some(id));
                for button in [DISABLE, UNINSTALL] {
                    assert!(IsWindowVisible(ctl(hwnd, button)).as_bool());
                    assert!(bounds(INFO).bottom <= bounds(button).top, "plugin {id} covers button {button}");
                }
            }
            assert!(command(hwnd, MARKETPLACE, BN_CLICKED));
            let info = bounds(INFO);
            let sc = with_ui(|ui| ui.sc).unwrap();
            assert_eq!(info.bottom - info.top, (MARKET_INFO_H as f32 * sc).round() as i32);
            assert!(command(hwnd, INSTALLED, BN_CLICKED));
            assert!(bounds(INFO).bottom <= bounds(UNINSTALL).top);

            set_text(hwnd, SEARCH, "mouse");
            let check_actions = |enabled| {
                let (visible, hidden) = if enabled { (DISABLE, ENABLE) } else { (ENABLE, DISABLE) };
                assert!(!IsWindowVisible(ctl(hwnd, hidden)).as_bool());
                for id in [visible, UNINSTALL] {
                    let button = ctl(hwnd, id);
                    assert!(IsWindowVisible(button).as_bool());
                    let rect = bounds(id);
                    let mut center = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
                    assert!(ScreenToClient(hwnd, &mut center).as_bool());
                    assert_eq!(ChildWindowFromPointEx(hwnd, center, CWP_SKIPINVISIBLE), button);
                }
            };
            for enabled in [false, true] {
                // 只更新离屏窗口的插件状态，验证切页后恢复到正确而且可点击的操作按钮。
                let mut updated = current_config();
                updated.plugins.set_enabled("mouse", enabled);
                apply_plugins(&updated);
                check_actions(enabled);
                select_page(hwnd, GENERAL);
                assert!(!IsWindowVisible(ctl(hwnd, LIST)).as_bool());
                assert!(!IsWindowVisible(ctl(hwnd, UNINSTALL)).as_bool());
                select_page(hwnd, PLUGINS);
                assert_eq!(selection(hwnd).as_deref(), Some("mouse"));
                check_actions(enabled);
            }
            let _ = DestroyWindow(hwnd);
        }
    }
}
