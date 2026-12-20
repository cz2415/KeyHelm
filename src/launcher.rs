//! 启动器宿主。窗口与列表在主线程，搜索插件和图标加载各自管理后台工作。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::sync::{mpsc, Arc, Once};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{
    ImageList_DrawEx, SetWindowTheme, CLR_NONE, DRAWITEMSTRUCT, EM_SETCUEBANNER, EM_SETLIMITTEXT,
    HIMAGELIST, ILD_SCALE, ILD_TRANSPARENT, ODS_SELECTED,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, MapVirtualKeyW, SetFocus, MAPVK_VSC_TO_VK_EX, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SHGetFileInfoW, SetWindowSubclass, SHFILEINFOW,
    SHGFI_PIDL, SHGFI_SYSICONINDEX,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::commands::{self, AppTarget, CommandRow, PluginCommand, ResultCommand};
use crate::config::Config;
use crate::keys::{self, tr, Step};
use crate::plugins::remap::{Decision, Remap, Table, Target};
use crate::plugins::PluginSettings;
use crate::search::{command_results, SearchChange, SearchResult, SearchSession};
use crate::hook;
use crate::util::{cursor_pos, monitor_work, vk, Pt};

const CLASS: PCWSTR = w!("KeyHelm_launcher");
const SEARCH_READY: u32 = WM_APP + 1;
const LOST_FOCUS: u32 = WM_APP + 2;
const LAUNCH_DONE: u32 = WM_APP + 3;
const ICON_READY: u32 = WM_APP + 4;
const REFRESH_AFTER_IME: u32 = WM_APP + 5;
const FOCUS_EDITOR: u32 = WM_APP + 6;
const ACTIVATE_RETRY: usize = 1;
const ACTIVATE_RETRY_MS: u32 = 25;
const EDIT_ID: usize = 1;
const LIST_ID: usize = 2;
const MAX_RESULTS: usize = 8;
const SEARCH_HEIGHT: i32 = 58;
const ROW_HEIGHT: i32 = 39;
const ICON_SIZE: i32 = 21;
const STATUS_HEIGHT: i32 = 34;
const PAD: i32 = 9;
const PANEL_CORNER: i32 = 20;
const STATIC_VERTICAL_CENTER: u32 = 0x0200; // SS_CENTERIMAGE

thread_local! {
    static WINDOW: RefCell<Option<Launcher>> = const { RefCell::new(None) };
    static GENERATION: Cell<usize> = const { Cell::new(0) };
    static COMPOSING: Cell<bool> = const { Cell::new(false) };
}

/// 只借用系统图像列表和索引，不持有需要逐个销毁的 HICON。
#[derive(Clone, Copy)]
struct AppIcon {
    list: HIMAGELIST,
    index: i32,
}

struct IconLoader {
    _lifetime: Arc<()>,
    requests: mpsc::Sender<AppTarget>,
    updates: mpsc::Receiver<(AppTarget, Option<AppIcon>)>,
    busy: bool,
    cache: HashMap<AppTarget, Option<AppIcon>>,
}

struct Launcher {
    hwnd: HWND,
    edit: HWND,
    list: HWND,
    status: HWND,
    font: HFONT,
    layout: Layout,
    mappings: EditorMappings,
    colors: Colors,
    /// 原生输入框和列表要求返回真实画刷，随启动器窗口释放。
    surface_brush: HBRUSH,
    field_brush: HBRUSH,
    /// Win11 起由 DWM 直接裁剪圆角，不再每次改尺寸都重建窗口区域。
    dwm_round: bool,
    previous: HWND,
    en: bool,
    generation: usize,
    search_generation: usize,
    sessions: Vec<Box<dyn SearchSession>>,
    commands: Vec<CommandRow>,
    command_only: bool,
    icons: Option<IconLoader>,
    launching: bool,
    results: Vec<SearchResult>,
    displayed_layout: Option<(usize, Option<&'static str>)>,
}

impl Launcher {
    /// 以路径或 Shell 标识区分同名应用，避免查询变化后旧图标落在新结果上。
    fn icon_for(&self, target: &AppTarget) -> Option<AppIcon> {
        *self.icons.as_ref()?.cache.get(target)?
    }

    /// 每次只请求一项，返回后从最新列表继续，快速输入时不会堆积过期任务。
    fn request_next_icon(&mut self) {
        if self.icons.is_none() {
            if !self
                .results
                .iter()
                .any(|result| result.command.icon_target().is_some())
            {
                return;
            }
            self.icons = IconLoader::start(self.hwnd, self.search_generation);
        }
        let Some(icons) = &mut self.icons else { return };
        if icons.busy {
            return;
        }
        let target = self
            .results
            .iter()
            .filter_map(|result| result.command.icon_target())
            .find(|path| !icons.cache.contains_key(*path));
        if let Some(target) = target {
            icons.busy = icons.requests.send(target.clone()).is_ok();
        }
    }
}

/// 每次重新打开搜索会话都换一个代次，使旧后台消息失效。
fn next_generation() -> usize {
    let next = GENERATION.get().wrapping_add(1);
    GENERATION.set(next);
    next
}

/// 搜索插件仅通过回调唤醒主线程，不接触窗口状态。
fn open_search(
    hwnd: HWND,
    generation: usize,
    plugins: &PluginSettings,
    en: bool,
) -> Vec<Box<dyn SearchSession>> {
    let hwnd = hwnd.0 as usize;
    let mut sessions = plugins.open_search(Arc::new(move || unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut c_void)),
            SEARCH_READY,
            WPARAM(generation),
            LPARAM(0),
        )
        .is_ok()
    }));
    let modes: Vec<_> = [keys::Builtin::Grid, keys::Builtin::Hints].into_iter()
        .filter(|&mode| plugins.mode_enabled(mode)).collect();
    let mut entries = Vec::new();
    for mode in modes {
        let (key, zh, english, alias) = match mode {
            keys::Builtin::Grid => ("grid", "九宫格定位", "Grid", "网格"),
            keys::Builtin::Hints => ("open", "屏幕贴标签", "Screen labels", "屏幕搜索 hints"),
        };
        let title = plugins.command("screen_search", key).map(|command| {
            if en { command.label_en.as_str() } else { command.label_zh.as_str() }
        }).unwrap_or(tr(en, zh, english));
        entries.push((
            format!("{zh} {english} {alias} {title}").to_lowercase(),
            SearchResult {
                title: title.into(),
                command: ResultCommand::Registered(Arc::from(format!("screen_search/{key}"))),
            },
        ));
    }
    for (id, command) in plugins.commands() {
        let target = PluginCommand { plugin: id.into(), key: command.key.clone() };
        if target.mode().is_some() { continue; }
        let title = if en { &command.label_en } else { &command.label_zh };
        entries.push((
            format!("{id} {} {} {}", command.key, command.label_zh, command.label_en).to_lowercase(),
            SearchResult {
                title: title.clone(),
                command: ResultCommand::Registered(Arc::from(format!("{id}/{}", command.key))),
            },
        ));
    }
    if !entries.is_empty() { sessions.insert(0, Box::new(PluginCommands { entries })); }
    sessions
}

/// 让已启用的交互插件可从统一入口搜索，结果仍走宿主命令分发。
struct PluginCommands {
    entries: Vec<(String, SearchResult)>,
}

impl SearchSession for PluginCommands {
    fn search(&mut self, query: &str, limit: usize) -> crate::search::SearchResponse {
        let query = query.to_lowercase();
        let results = self.entries.iter().filter(|(name, _)| query.split_whitespace().all(|word| name.contains(word)))
            .take(limit).map(|(_, result)| SearchResult { title: result.title.clone(), command: result.command.clone() }).collect();
        crate::search::SearchResponse { results, loading: false }
    }

    fn poll(&mut self) -> SearchChange { SearchChange::None }
}

/// 重新创建已打开窗口的搜索会话，保留编辑框、当前输入和映射状态。
pub fn apply_plugins(plugins: &PluginSettings) {
    if with_window(|ui| {
        ui.search_generation = next_generation();
        ui.sessions.clear();
        ui.icons = None;
        ui.sessions = open_search(ui.hwnd, ui.search_generation, plugins, ui.en);
        !ui.command_only
    })
    .unwrap_or(false)
    {
        // 操作 Win32 控件前结束对窗口状态的借用，允许同步消息重入。
        unsafe { refresh(None) };
    }
}

/// 命令页保存后更新已打开的启动器，优先保留用户正在选的完整命令名。
pub fn apply_commands(cfg: &Config) {
    let Some(Some(list)) = with_window(|ui| {
        let commands = commands::rows(cfg);
        if commands == ui.commands {
            return None;
        }
        ui.commands = commands;
        ui.command_only.then_some(ui.list)
    }) else {
        return;
    };
    unsafe {
        let selection = usize::try_from(control_message(list, LB_GETCURSEL, 0, 0)).ok();
        let preserve = selection.and_then(|index| {
            with_window(|ui| ui.results.get(index).map(|result| result.command.clone())).flatten()
        });
        refresh(preserve.as_ref());
    }
}

/// 重新加载已打开编辑框的映射，保留它仍需消费的抬起事件。
pub fn apply_mappings(cfg: &Config) {
    with_window(|ui| ui.mappings.reconfigure(cfg));
}

/// 在搜索框中复用普通快捷键映射，暂存 Leader 以便恢复普通输入。
struct EditorMappings {
    table: Table,
    remap: Remap,
    leader: Option<u16>,
    pending_leader: Option<MSG>,
    enabled: bool,
    owned: [bool; 256],
    retired: [bool; 256],
}

enum EditorKey {
    Pass { replay: Option<MSG> },
    Consume { replay: Option<MSG> },
    Apply(Vec<Step>),
}

impl EditorMappings {
    /// 使用现有配置中的键盘动作，包含组合键、方向键和多步按键序列。
    fn new(cfg: &Config) -> Self {
        let maps = cfg
            .table
            .maps
            .iter()
            .filter(|mapping| {
                matches!(&mapping.target, Target::Steps(steps)
                if steps.iter().all(|step| matches!(step, Step::Key { .. })))
            })
            .cloned()
            .collect();
        Self {
            table: Table { maps },
            remap: Remap::with_plugin(cfg.leader, cfg.leader_wait, cfg.plugins.remap_enabled()),
            leader: cfg.leader,
            pending_leader: None,
            enabled: cfg.plugins.remap_enabled(),
            owned: [false; 256],
            retired: [false; 256],
        }
    }

    /// 清除旧映射和暂存的 Leader，保留已接管按键的抬起。
    fn reconfigure(&mut self, cfg: &Config) {
        let mut new = Self::new(cfg);
        for code in 0..self.owned.len() {
            new.retired[code] = self.owned[code] || self.retired[code];
        }
        if let Some(leader) = self.remap.owned_leader() {
            new.retired[usize::from(leader)] = true;
        }
        *self = new;
    }

    /// 抬起优先交给接管它的旧配置，失焦后重新按下时清除可能残留的记录。
    fn consume_owned(&mut self, msg: &MSG, code: u16) -> bool {
        let code = usize::from(code);
        if code >= self.owned.len() {
            return false;
        }
        let up = matches!(msg.message, WM_KEYUP | WM_SYSKEYUP);
        if up {
            let owned = std::mem::take(&mut self.owned[code]);
            return std::mem::take(&mut self.retired[code]) || owned;
        }
        if msg.lParam.0 & (1 << 30) == 0 {
            self.retired[code] = false;
            self.owned[code] = false;
        }
        self.retired[code]
    }

    /// 失焦或输入法接管时结束当前组合，避免旧的 Leader 带到下一次编辑。
    fn reset(&mut self) -> Option<MSG> {
        self.remap.reset();
        self.pending_leader.take()
    }

    /// 由共享状态机匹配快捷键，普通文字仍用原始消息交给编辑框。
    fn key(&mut self, msg: &MSG, code: u16, mods: u16) -> EditorKey {
        let up = matches!(msg.message, WM_KEYUP | WM_SYSKEYUP);
        let repeat = !up && msg.lParam.0 & (1 << 30) != 0;
        let owned_leader = self.remap.owned_leader() == Some(code);
        let owned = self.owned.get(usize::from(code)).copied().unwrap_or(false);
        if !self.enabled || (repeat && !owned && !owned_leader) {
            return EditorKey::Pass { replay: None };
        }
        match self
            .remap
            .on_editor_event(&self.table, code, up, mods, repeat, || u64::from(msg.time))
        {
            Decision::Pass | Decision::Run { .. } | Decision::Mode { .. } => {
                EditorKey::Pass { replay: None }
            }
            Decision::Swallow | Decision::PendingMap => {
                if !up && Some(code) != self.leader {
                    if let Some(owned) = self.owned.get_mut(usize::from(code)) {
                        *owned = true;
                    }
                }
                if !up && !repeat && Some(code) == self.leader && self.remap.leader_held() {
                    self.pending_leader = Some(*msg);
                } else if up || Some(code) != self.leader {
                    self.pending_leader = None;
                }
                EditorKey::Consume { replay: None }
            }
            Decision::Leader => EditorKey::Consume {
                replay: self.pending_leader.take(),
            },
            Decision::LeaderThenPass => EditorKey::Pass {
                replay: self.pending_leader.take(),
            },
            Decision::Map(index) => {
                self.pending_leader = None;
                if !up && self.remap.owned_leader() != Some(code) {
                    if let Some(owned) = self.owned.get_mut(usize::from(code)) {
                        *owned = true;
                    }
                }
                match &self.table.maps[index].target {
                    Target::Steps(steps) => EditorKey::Apply(steps.clone()),
                    Target::Run(_) | Target::Plugin(_) | Target::Command(_) => {
                        EditorKey::Pass { replay: None }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    dpi: i32,
    width: i32,
    max_rows: usize,
}

impl Layout {
    /// 将 96 DPI 下的尺寸转换为当前显示器上的像素。
    fn px(self, value: i32) -> i32 {
        (value * self.dpi + 48) / 96
    }
}

#[derive(Clone, Copy)]
struct Colors {
    surface: COLORREF,
    field: COLORREF,
    border: COLORREF,
    ink: COLORREF,
    muted: COLORREF,
    selected: COLORREF,
    selected_text: COLORREF,
    accent: COLORREF,
}

impl Colors {
    /// 浅色沿用暖色面板；深色和设置窗口共用一份调色板。高对比度下直接使用系统颜色。
    unsafe fn for_theme(theme: crate::config::Theme) -> Self {
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
        {
            let ink = COLORREF(GetSysColor(COLOR_WINDOWTEXT));
            let field = COLORREF(GetSysColor(COLOR_WINDOW));
            return Self {
                surface: field,
                field,
                border: ink,
                ink,
                muted: ink,
                selected: COLORREF(GetSysColor(COLOR_HIGHLIGHT)),
                selected_text: COLORREF(GetSysColor(COLOR_HIGHLIGHTTEXT)),
                accent: COLORREF(GetSysColor(COLOR_HIGHLIGHTTEXT)),
            };
        }
        if theme.is_dark() {
            let p = crate::settings_paint::palette(theme);
            return Self {
                surface: p.background,
                field: p.field,
                border: p.border,
                ink: p.ink,
                muted: p.muted,
                selected: p.selected,
                selected_text: p.ink,
                accent: p.accent,
            };
        }
        Self {
            surface: crate::settings_paint::palette(theme).background,
            field: COLORREF(0xffffff),
            border: COLORREF(0xe6dbce),
            ink: COLORREF(0x3b281b),
            muted: COLORREF(0x745b49),
            selected: COLORREF(0xfdf0e7),
            selected_text: COLORREF(0x3b281b),
            accent: COLORREF(0xa95422),
        }
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            let _ = DeleteObject(self.surface_brush.into());
            let _ = DeleteObject(self.field_brush.into());
        }
    }
}

/// 读取当前启动器状态，闭包内只访问 Rust 数据，避免窗口消息重入。
fn with_window<T>(f: impl FnOnce(&mut Launcher) -> T) -> Option<T> {
    WINDOW.with(|cell| cell.borrow_mut().as_mut().map(f))
}

/// 返回启动器是否在前台，钩子据此把输入交给原生编辑框。
pub fn is_active() -> bool {
    with_window(|ui| ui.hwnd).is_some_and(|hwnd| unsafe { GetForegroundWindow() == hwnd })
}

/// 关闭启动器，窗口销毁后也会取消本次目录扫描。
pub fn close() {
    if let Some(hwnd) = with_window(|ui| ui.hwnd) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// 打开当前窗口所在屏幕的程序搜索框。
pub fn open(cfg: &Config) {
    unsafe {
        let hwnd = if let Some(hwnd) = with_window(|ui| ui.hwnd) {
            hwnd
        } else {
            let Some(hwnd) = create(cfg) else { return };
            hwnd
        };
        let previous = GetForegroundWindow();
        if previous != hwnd {
            with_window(|ui| ui.previous = previous);
        }
        if !IsWindowVisible(hwnd).as_bool() {
            // 显式显示并请求激活，避免首次 ShowWindow 沿用进程启动时的隐藏状态。
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
        // 前台窗口和输入焦点分别确认。快捷键抬起时 Windows 可能还在切换输入队列。
        if !activate_editor(hwnd) {
            let _ = SetTimer(Some(hwnd), ACTIVATE_RETRY, ACTIVATE_RETRY_MS, None);
        }
    }
}

/// 将键盘焦点交给当前启动器的输入框。
unsafe fn focus_editor(hwnd: HWND) -> bool {
    let Some(edit) = with_window(|ui| (ui.hwnd == hwnd).then_some(ui.edit)).flatten() else {
        return false;
    };
    if GetFocus() != edit {
        let _ = SetFocus(Some(edit));
    }
    GetFocus() == edit
}

/// 只有窗口成为前台且输入框拿到键盘焦点，才算激活完成。
unsafe fn activate_editor(hwnd: HWND) -> bool {
    if GetForegroundWindow() != hwnd {
        let _ = SetForegroundWindow(hwnd);
    }
    GetForegroundWindow() == hwnd && focus_editor(hwnd)
}

/// 普通激活被拒绝时，在原窗口仍在前台的情况下借用它的输入队列一次。
unsafe fn retry_editor_activation(hwnd: HWND, previous: HWND) {
    let foreground = GetForegroundWindow();
    if foreground != hwnd && foreground != previous && !foreground.is_invalid() {
        return;
    }
    if activate_editor(hwnd) || GetForegroundWindow() != previous || previous.is_invalid() {
        return;
    }
    let current_thread = GetCurrentThreadId();
    let previous_thread = GetWindowThreadProcessId(previous, None);
    if previous_thread == 0 || previous_thread == current_thread {
        return;
    }
    // 只临时附加能及时处理消息的窗口，避免等待卡住的前台应用。
    if SendMessageTimeoutW(
        previous,
        WM_NULL,
        WPARAM(0),
        LPARAM(0),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        ACTIVATE_RETRY_MS,
        None,
    ).0 == 0 || GetForegroundWindow() != previous {
        return;
    }
    // 附加输入队列只用于前台切换，完成后立即解除，避免后续编辑受其他应用影响。
    if AttachThreadInput(current_thread, previous_thread, true).as_bool() {
        if GetForegroundWindow() == previous {
            let _ = SetForegroundWindow(hwnd);
        }
        let _ = AttachThreadInput(current_thread, previous_thread, false);
    }
    if GetForegroundWindow() == hwnd {
        focus_editor(hwnd);
    }
}

/// 创建原生编辑框和列表。显示前完成子窗口及状态初始化。
unsafe fn create(cfg: &Config) -> Option<HWND> {
    let en = cfg.is_en();
    let inst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    });

    let previous = GetForegroundWindow();
    let mut rect = RECT::default();
    let screen_point = if GetWindowRect(previous, &mut rect).is_ok() {
        Pt::new((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
    } else {
        cursor_pos().unwrap_or_default()
    };
    let work = monitor_work(screen_point);
    let title = if en {
        w!("KeyHelm Launcher")
    } else {
        w!("KeyHelm 程序启动器")
    };
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_COMPOSITED,
        CLASS,
        title,
        WS_POPUP | WS_CLIPCHILDREN,
        work.l,
        work.t,
        1,
        1,
        None,
        None,
        Some(inst),
        None,
    )
    .ok()?;
    // 用 DWM 原生圆角取代频繁 SetWindowRgn；旧系统不支持时 update_layout 退回区域裁剪。
    let corner = DWMWCP_ROUND;
    let dwm_round = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const _ as *const c_void,
        size_of::<windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    )
    .is_ok();
    let mut layout = Layout {
        dpi: GetDpiForWindow(hwnd).max(96) as i32,
        width: 0,
        max_rows: 0,
    };
    layout.width = layout.px(504).min(work.w());
    let max_height = work
        .h()
        .saturating_sub(layout.px(SEARCH_HEIGHT + STATUS_HEIGHT + PAD));
    layout.max_rows = (max_height / layout.px(ROW_HEIGHT)).clamp(1, MAX_RESULTS as i32) as usize;
    let px = |value| layout.px(value);
    let pad = px(PAD);
    let colors = Colors::for_theme(cfg.theme);
    let font = CreateFontW(
        -px(16),
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Segoe UI"),
    );
    let add_control =
        |class: PCWSTR, style: WINDOW_STYLE, id: usize, left: i32, top: i32, height: i32| {
            let control = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WS_CHILD | style,
                left,
                top,
                (layout.width - left - if id == EDIT_ID { px(PAD + 9) } else { pad }).max(1),
                height,
                Some(hwnd),
                Some(HMENU(id as *mut c_void)),
                Some(inst),
                None,
            )
            .ok()?;
            if !font.is_invalid() {
                control_message(control, WM_SETFONT, font.0 as usize, 0);
            }
            Some(control)
        };
    let controls = (|| {
        let edit = add_control(
            w!("EDIT"),
            WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            EDIT_ID,
            px(40),
            px(18),
            px(23),
        )?;
        let list = add_control(
            w!("LISTBOX"),
            WINDOW_STYLE(
                (LBS_NOTIFY | LBS_HASSTRINGS | LBS_OWNERDRAWFIXED | LBS_NOINTEGRALHEIGHT) as u32,
            ),
            LIST_ID,
            pad,
            px(SEARCH_HEIGHT),
            1,
        )?;
        control_message(list, LB_SETITEMHEIGHT, 0, px(ROW_HEIGHT) as isize);
        let status = add_control(
            w!("STATIC"),
            WINDOW_STYLE(STATIC_VERTICAL_CENTER),
            0,
            px(22),
            px(SEARCH_HEIGHT),
            px(STATUS_HEIGHT),
        )?;
        let x = work.l + (work.w() - layout.width).max(0) / 2;
        let preferred_y = work.h() / 4;
        let biggest = px(SEARCH_HEIGHT + STATUS_HEIGHT + PAD + ROW_HEIGHT * layout.max_rows as i32);
        let y = work.t + preferred_y.min((work.h() - biggest).max(0));
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        Some((edit, list, status))
    })();
    let Some((edit, list, status)) = controls else {
        let _ = DestroyWindow(hwnd);
        if !font.is_invalid() {
            let _ = DeleteObject(font.into());
        }
        return None;
    };

    set_edit_cue(edit, en, true);
    control_message(edit, EM_SETLIMITTEXT, 128, 0);
    if cfg.theme.is_dark() {
        // 输入框使用 WM_CTLCOLOREDIT 配色，列表滚动条跟随深色主题。
        let dark = w!("DarkMode_Explorer");
        let _ = SetWindowTheme(list, dark, PCWSTR::null());
    }
    let _ = SetWindowSubclass(edit, Some(edit_proc), 0, 0);
    let _ = SetWindowSubclass(list, Some(list_proc), 0, 0);
    COMPOSING.set(false);
    let generation = next_generation();
    let sessions = open_search(hwnd, generation, &cfg.plugins, cfg.is_en());
    WINDOW.with(|cell| {
        *cell.borrow_mut() = Some(Launcher {
            hwnd,
            edit,
            list,
            status,
            font,
            layout,
            mappings: EditorMappings::new(cfg),
            colors,
            surface_brush: CreateSolidBrush(colors.surface),
            field_brush: CreateSolidBrush(colors.field),
            dwm_round,
            previous,
            en,
            generation,
            search_generation: generation,
            sessions,
            commands: commands::rows(cfg),
            command_only: false,
            icons: None,
            launching: false,
            results: Vec::new(),
            displayed_layout: None,
        })
    });
    update_layout(0, None);
    Some(hwnd)
}

/// 按结果数量调整高度，空查询只保留输入框。
/// 保留搜索框所在的上半部分，布局完成后只重绘下方的结果区和边框。
unsafe fn update_layout(rows: usize, note: Option<&'static str>) {
    let Some((hwnd, edit, list, status, layout, dwm_round, previous)) = with_window(|ui| {
        // 同样的行数与提示不需要移动子窗口或重复设置提示文字。
        let displayed = (rows, note);
        if ui.displayed_layout == Some(displayed) {
            return None;
        }
        let previous = ui.displayed_layout.replace(displayed);
        Some((
            ui.hwnd, ui.edit, ui.list, ui.status, ui.layout, ui.dwm_round, previous,
        ))
    })
    .flatten() else {
        return;
    };
    let px = |value| layout.px(value);
    let list_height = rows as i32 * px(ROW_HEIGHT);
    let row_top = px(SEARCH_HEIGHT);
    let note_height = if note.is_some() { px(STATUS_HEIGHT) } else { 0 };
    let height = row_top + list_height + note_height + if rows > 0 { px(PAD) } else { 0 };
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW;
    let hide = flags | SWP_NOMOVE | SWP_NOSIZE | SWP_HIDEWINDOW;
    let mut area = RECT::default();
    let resize = GetClientRect(hwnd, &mut area).is_ok() && area.bottom != height;
    if resize {
        let _ = SetWindowPos(hwnd, None, 0, 0, layout.width, height, flags | SWP_NOMOVE);
        if !dwm_round {
            // 旧系统不支持 DWM 圆角，改用圆角窗口区域。
            let corner = px(PANEL_CORNER);
            let region = CreateRoundRectRgn(0, 0, layout.width, height, corner, corner);
            if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
    let (old_rows, old_note) = previous.unwrap_or_default();
    if rows != old_rows {
        if rows == 0 {
            if GetFocus() == list {
                let _ = SetFocus(Some(edit));
            }
            let _ = SetWindowPos(list, None, 0, 0, 0, 0, hide);
        } else {
            let _ = SetWindowPos(
                list,
                None,
                px(PAD),
                row_top,
                layout.width - px(PAD) * 2,
                list_height,
                flags | SWP_SHOWWINDOW,
            );
        }
    }
    if let Some(note) = note {
        if old_note != Some(note) {
            let label = win_text(note);
            let _ = SetWindowTextW(status, PCWSTR(label.as_ptr()));
        }
        if old_note.is_none() || rows != old_rows {
            let left = px(22);
            let _ = SetWindowPos(
                status,
                None,
                left,
                row_top + list_height,
                layout.width - left - px(PAD),
                note_height,
                flags | SWP_SHOWWINDOW,
            );
        }
    } else if old_note.is_some() {
        let _ = SetWindowPos(status, None, 0, 0, 0, 0, hide);
    }
    // 展开时补画原本位于搜索框下沿的圆角，避开上方的原生 EDIT。
    let repaint = RECT {
        left: 0,
        top: if previous.is_some() {
            row_top - px(PANEL_CORNER) / 2 - 1
        } else {
            0
        },
        right: layout.width,
        bottom: height,
    };
    let _ = RedrawWindow(
        Some(hwnd),
        Some(&repaint),
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

/// 画圆角面板、搜索输入底面和放大镜。
unsafe fn draw_surface(hwnd: HWND, dc: HDC) {
    let Some((layout, colors)) = with_window(|ui| (ui.layout, ui.colors)) else {
        return;
    };
    let px = |value| layout.px(value);
    let mut area = RECT::default();
    let _ = GetClientRect(hwnd, &mut area);
    let saved = SaveDC(dc);
    fill(dc, area, colors.surface);
    round(dc, area, px(PANEL_CORNER), colors.surface, colors.border);
    round(
        dc,
        RECT {
            left: px(9),
            top: px(9),
            right: area.right - px(9),
            bottom: px(49),
        },
        px(13),
        colors.field,
        colors.border,
    );
    let _ = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let _ = SetDCPenColor(dc, colors.muted);
    let _ = Ellipse(dc, px(21), px(22), px(31), px(32));
    let _ = MoveToEx(dc, px(29), px(30), None);
    let _ = LineTo(dc, px(34), px(35));
    let _ = RestoreDC(dc, saved);
}

/// 结果仍由原生列表管理选中状态，绘制时换成浅色圆角背景。
unsafe fn draw_result(item: &DRAWITEMSTRUCT) {
    let Some((layout, colors, font, mut text, has_icon_target, icon)) = with_window(|ui| {
        let label = ui.results.get(item.itemID as usize)?;
        let target = label.command.icon_target();
        let icon = target.and_then(|target| ui.icon_for(target));
        Some((ui.layout, ui.colors, ui.font, win_text(&label.title), target.is_some(), icon))
    })
    .flatten() else {
        return;
    };
    let px = |value| layout.px(value);
    let (dc, row) = (item.hDC, item.rcItem);
    let saved = SaveDC(dc);
    let selected = item.itemState.0 & ODS_SELECTED.0 != 0;
    fill(dc, row, colors.surface);
    if selected {
        round(
            dc,
            RECT {
                top: row.top + px(2),
                bottom: row.bottom - px(2),
                ..row
            },
            px(12),
            colors.selected,
            colors.selected,
        );
        round(
            dc,
            RECT {
                left: row.left + px(5),
                top: row.top + px(11),
                right: row.left + px(8),
                bottom: row.bottom - px(11),
            },
            px(3),
            colors.accent,
            colors.accent,
        );
    }
    let x = row.left + px(15);
    let mut text_left = x;
    if has_icon_target {
        // 仅应用结果为异步加载的图标预留宽度，命令文字直接从行边距开始。
        let size = px(ICON_SIZE);
        let y = row.top + (row.bottom - row.top - size) / 2;
        let drawn = icon.is_some_and(|icon| {
            ImageList_DrawEx(
                icon.list,
                icon.index,
                dc,
                x,
                y,
                size,
                size,
                COLORREF(CLR_NONE as u32),
                COLORREF(CLR_NONE as u32),
                ILD_TRANSPARENT | ILD_SCALE,
            )
            .as_bool()
        });
        if !drawn {
            // LoadIcon 返回系统共享图标，无需销毁。
            if let Ok(default) = LoadIconW(None, IDI_APPLICATION) {
                let _ = DrawIconEx(dc, x, y, default, size, size, 0, None, DI_NORMAL);
            }
        }
        text_left += size + px(10);
    }
    if !font.is_invalid() {
        let _ = SelectObject(dc, font.into());
    }
    let _ = SetTextColor(
        dc,
        if selected {
            colors.selected_text
        } else {
            colors.ink
        },
    );
    let _ = SetBkMode(dc, TRANSPARENT);
    text.pop();
    let mut bounds = RECT {
        left: text_left,
        right: row.right - px(11),
        ..row
    };
    let _ = DrawTextW(
        dc,
        &mut text,
        &mut bounds,
        DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    let _ = RestoreDC(dc, saved);
}

/// 画纯色区域，复用系统的画刷。
unsafe fn fill(dc: HDC, area: RECT, color: COLORREF) {
    let _ = SetDCBrushColor(dc, color);
    let _ = FillRect(dc, &area, HBRUSH(GetStockObject(DC_BRUSH).0));
}

/// 使用设备的内置画笔和画刷绘制圆角矩形。
unsafe fn round(dc: HDC, area: RECT, corner: i32, face: COLORREF, border: COLORREF) {
    let _ = SelectObject(dc, GetStockObject(DC_BRUSH));
    let _ = SelectObject(dc, GetStockObject(DC_PEN));
    let _ = SetDCBrushColor(dc, face);
    let _ = SetDCPenColor(dc, border);
    let _ = RoundRect(
        dc,
        area.left,
        area.top,
        area.right,
        area.bottom,
        corner,
        corner,
    );
}

/// 处理主窗口通知，失去激活后异步收起，以避开激活事件中的重入。
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            draw_surface(hwnd, dc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            draw_surface(hwnd, HDC(wp.0 as *mut c_void));
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            // WM_PAINT 会直接画完整底面，避免系统先呈现只有底色的一帧。
            LRESULT(1)
        }
        WM_DRAWITEM if wp.0 == LIST_ID && lp.0 != 0 => {
            draw_result(&*(lp.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let Some((colors, field_brush, surface_brush)) =
                with_window(|ui| (ui.colors, ui.field_brush, ui.surface_brush))
            else {
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            let dc = HDC(wp.0 as *mut c_void);
            let editing = msg == WM_CTLCOLOREDIT;
            let background = if editing {
                colors.field
            } else {
                colors.surface
            };
            let _ = SetTextColor(dc, if editing { colors.ink } else { colors.muted });
            let _ = SetBkColor(dc, background);
            LRESULT(if editing {
                field_brush.0
            } else {
                surface_brush.0
            } as isize)
        }
        WM_ACTIVATE if wp.0 & 0xffff == WA_INACTIVE as usize => {
            let _ = KillTimer(Some(hwnd), ACTIVATE_RETRY);
            let _ = PostMessageW(Some(hwnd), LOST_FOCUS, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // 跨线程激活可以异步到达，等系统完成窗口切换后再确认编辑框焦点。
            let _ = PostMessageW(Some(hwnd), FOCUS_EDITOR, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_TIMER if wp.0 == ACTIVATE_RETRY => {
            let _ = KillTimer(Some(hwnd), ACTIVATE_RETRY);
            if let Some(previous) =
                with_window(|ui| (ui.hwnd == hwnd).then_some(ui.previous)).flatten()
            {
                retry_editor_activation(hwnd, previous);
            }
            LRESULT(0)
        }
        FOCUS_EDITOR => {
            if GetForegroundWindow() == hwnd && focus_editor(hwnd) {
                let _ = KillTimer(Some(hwnd), ACTIVATE_RETRY);
            }
            LRESULT(0)
        }
        LOST_FOCUS => {
            if GetForegroundWindow() != hwnd {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            focus_editor(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wp.0 & 0xffff;
            let notification = (wp.0 >> 16) as u32;
            match (id, notification) {
                (EDIT_ID, EN_CHANGE) => refresh(None),
                (LIST_ID, LBN_DBLCLK) => launch(),
                _ => {}
            }
            LRESULT(0)
        }
        SEARCH_READY => {
            // 补充系统应用时，已用方向键选中的目标仍保持选中。
            let selected = with_window(|ui| ui.list)
                .map(|list| control_message(list, LB_GETCURSEL, 0, 0))
                .filter(|&row| row > 0);
            let update = with_window(|ui| {
                if wp.0 != ui.search_generation {
                    return None;
                }
                let change = ui.sessions.iter_mut().map(|session| session.poll()).max()?;
                if ui.command_only {
                    return None;
                }
                match change {
                    SearchChange::None => None,
                    SearchChange::Index => Some(selected.and_then(|row| {
                        ui.results
                            .get(row as usize)
                            .map(|result| result.command.clone())
                    })),
                    SearchChange::Query => Some(None),
                }
            })
            .flatten();
            if let Some(preserve) = update {
                refresh(preserve.as_ref());
            }
            LRESULT(0)
        }
        ICON_READY => {
            let changed = with_window(|ui| {
                if wp.0 != ui.search_generation {
                    return None;
                }
                let (target, icon) = ui.icons.as_ref()?.updates.try_recv().ok()?;
                let row = ui
                    .results
                    .iter()
                    .position(|result| result.command.icon_target() == Some(&target));
                let icons = ui.icons.as_mut()?;
                icons.busy = false;
                icons.cache.insert(target, icon);
                ui.request_next_icon();
                Some((ui.edit, ui.list, row?))
            })
            .flatten();
            // 只重绘仍在显示的行，保留用户刚移动到的选中项。
            if let Some((_, list, row)) = changed.filter(|(edit, _, _)| !ime_composing(*edit)) {
                let mut rect = RECT::default();
                if control_message(list, LB_GETITEMRECT, row, &mut rect as *mut RECT as isize) >= 0
                {
                    let _ = InvalidateRect(Some(list), Some(&rect), false);
                }
            }
            LRESULT(0)
        }
        REFRESH_AFTER_IME => {
            if with_window(|ui| ui.generation == wp.0) == Some(true) {
                refresh(None);
            }
            LRESULT(0)
        }
        LAUNCH_DONE => {
            launch_done(wp.0, lp.0 != 0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // 子控件已被销毁，可以安全释放共享字体。
            WINDOW.with(|cell| {
                let mut state = cell.borrow_mut();
                if state.as_ref().is_some_and(|ui| ui.hwnd == hwnd) {
                    state.take();
                }
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 原生 EDIT 处理输入法消息，并记录组合文本的会话状态。
unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_IME_STARTCOMPOSITION => {
            if !COMPOSING.replace(true) {
                if let Some(en) = with_window(|ui| ui.en) {
                    set_edit_cue(hwnd, en, false);
                }
            }
        }
        WM_IME_ENDCOMPOSITION => {
            // 原生 EDIT 可能在处理结束消息时同步发出 EN_CHANGE。
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            COMPOSING.set(false);
            if let Some((parent, en, generation)) =
                with_window(|ui| (ui.hwnd, ui.en, ui.generation))
            {
                set_edit_cue(hwnd, en, true);
                let _ = PostMessageW(
                    Some(parent),
                    REFRESH_AFTER_IME,
                    WPARAM(generation),
                    LPARAM(0),
                );
            }
            return result;
        }
        WM_KILLFOCUS => {
            if COMPOSING.replace(false) {
                if let Some(en) = with_window(|ui| ui.en) {
                    set_edit_cue(hwnd, en, true);
                }
            }
            let _ = with_window(|ui| ui.mappings.reset());
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// 由 EDIT 绘制占位字。组词期间隐藏它，给输入法留出完整的编辑区域。
unsafe fn set_edit_cue(edit: HWND, en: bool, visible: bool) {
    let cue = if !visible {
        w!("")
    } else if en {
        w!("Search · @ for commands")
    } else {
        w!("搜索 · @ 查找命令")
    };
    control_message(edit, EM_SETCUEBANNER, 1, cue.0 as isize);
}

/// 鼠标仍能选中列表项，松开后把普通编辑快捷键和后续输入还给搜索框。
unsafe extern "system" fn list_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(list_proc), id);
    }
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    if msg == WM_LBUTTONUP && GetFocus() == hwnd {
        if let Some(edit) = with_window(|ui| ui.edit) {
            let _ = SetFocus(Some(edit));
        }
    }
    result
}

/// 组合文本编辑时，把回车、取消和方向键留给输入法。
unsafe fn ime_composing(edit: HWND) -> bool {
    if COMPOSING.get() {
        return true;
    }
    let context = ImmGetContext(edit);
    if context.is_invalid() {
        return false;
    }
    let composing = ImmGetCompositionStringW(context, GCS_COMPSTR, None, 0) > 0;
    let _ = ImmReleaseContext(edit, context);
    composing
}

/// 转换原生消息里的通用修饰键 VK，并从当前消息队列读取左右修饰键状态。
unsafe fn editor_key(msg: &MSG) -> (u16, u16) {
    let mut code = msg.wParam.0 as u16;
    if matches!(usize::from(code), vk::CONTROL | vk::MENU | vk::SHIFT) {
        let bits = msg.lParam.0 as u32;
        let scan = ((bits >> 16) & 0xff) | if bits & (1 << 24) != 0 { 0xe000 } else { 0 };
        let physical = MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX);
        if physical != 0 {
            code = physical as u16;
        }
    }
    let mods = [
        vk::LCONTROL,
        vk::RCONTROL,
        vk::LMENU,
        vk::RMENU,
        vk::LSHIFT,
        vk::RSHIFT,
        vk::LWIN,
        vk::RWIN,
    ]
    .into_iter()
    .filter(|&key| GetKeyState(key as i32) < 0)
    .fold(0, |mods, key| mods | keys::trigger_mod(key as u16));
    (code, mods)
}

/// 在 TranslateMessage 前匹配真实按键，已映射的输出直接交给窗口以避免循环。
pub fn translate(msg: &MSG) -> bool {
    translate_with(
        msg,
        || unsafe { GetMessageExtraInfo().0 as usize == crate::input::MAGIC },
        crate::hook::queue_launcher_keys,
    )
}

/// 应用快捷键后仍走原生的编辑和启动器导航流程。
fn translate_with(
    msg: &MSG,
    mapped: impl FnOnce() -> bool,
    queue: impl FnOnce(HWND, Vec<Step>),
) -> bool {
    if !matches!(
        msg.message,
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
    ) {
        return false;
    }
    let Some((hwnd, edit, list, previous, count)) =
        with_window(|ui| (ui.hwnd, ui.edit, ui.list, ui.previous, ui.results.len()))
    else {
        return false;
    };
    if msg.hwnd != hwnd && msg.hwnd != edit && msg.hwnd != list {
        return false;
    }
    unsafe {
        let composing = msg.hwnd == edit && ime_composing(edit);
        if msg.hwnd == edit && !mapped() {
            let (code, mods) = editor_key(msg);
            if with_window(|ui| ui.mappings.consume_owned(msg, code)) == Some(true) {
                return true;
            }
            let action = if composing {
                with_window(|ui| EditorKey::Pass {
                    replay: ui.mappings.reset(),
                })
            } else {
                with_window(|ui| ui.mappings.key(msg, code, mods))
            };
            let (consume, replay) = match action {
                Some(EditorKey::Apply(steps)) => {
                    queue(hwnd, steps);
                    return true;
                }
                Some(EditorKey::Consume { replay }) => (true, replay),
                Some(EditorKey::Pass { replay }) => (false, replay),
                None => (false, None),
            };
            if let Some(first) = replay {
                let _ = TranslateMessage(&first);
                DispatchMessageW(&first);
                // 单点 Leader 的按下是补交给 EDIT 的，抬起也跟原消息一起交给它。
                if consume && matches!(msg.message, WM_KEYUP | WM_SYSKEYUP) {
                    DispatchMessageW(msg);
                }
            }
            if consume {
                return true;
            }
        }
        if msg.message != WM_KEYDOWN
            || !matches!(msg.wParam.0, vk::UP | vk::DOWN | vk::ESC | vk::RETURN)
        {
            return false;
        }
        if GetKeyState(VK_CONTROL.0 as i32) < 0 || GetKeyState(VK_MENU.0 as i32) < 0 {
            return false;
        }
        if composing {
            return false;
        }
        match msg.wParam.0 {
            vk::ESC => {
                crate::hook::swallow_launcher_key_until_up(vk::ESC);
                // 主动取消时把焦点还给原窗口，失去焦点后自动关闭时不抢回焦点。
                let restore = GetForegroundWindow() == hwnd;
                close();
                if restore && IsWindow(Some(previous)).as_bool() {
                    let _ = SetForegroundWindow(previous);
                }
            }
            vk::RETURN => {
                crate::hook::swallow_launcher_key_until_up(vk::RETURN);
                launch();
            }
            key if count > 0 => {
                let delta = if key == vk::UP { -1 } else { 1 };
                move_selection(list, count, delta);
            }
            _ => {}
        }
    }
    true
}

/// 方向键与 Leader 组合共用相同的结果选择逻辑。
unsafe fn move_selection(list: HWND, count: usize, delta: isize) {
    let current = control_message(list, LB_GETCURSEL, 0, 0);
    let selected = (current + delta).clamp(0, count as isize - 1);
    control_message(list, LB_SETCURSEL, selected as usize, 0);
}

/// 发送只作用于当前启动器子控件的同步消息。
unsafe fn control_message(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0
}

/// 输入变化时选中最相关的一项，后台补充结果时保留已有选择。
unsafe fn refresh(preserve: Option<&ResultCommand>) {
    let Some((edit, list, en, launching)) =
        with_window(|ui| (ui.edit, ui.list, ui.en, ui.launching))
    else {
        return;
    };
    // 等输入法提交后再布局，避免输入框下方的候选窗在组词时被反复重绘。
    if ime_composing(edit) {
        return;
    }
    let mut buffer = [0; 129];
    let len = GetWindowTextW(edit, &mut buffer).max(0) as usize;
    let query = String::from_utf16_lossy(&buffer[..len]);
    let query = query.trim();
    let command_query = query.strip_prefix('@');
    let Some((items, count, loading, selected, has_provider)) = with_window(|ui| {
        let mut loading = false;
        let was_command_only = std::mem::replace(&mut ui.command_only, command_query.is_some());
        let results = if let Some(query) = command_query {
            if !was_command_only {
                // 进入命令搜索时取消上一条应用查询，插件仍可完成后台索引。
                for session in &mut ui.sessions {
                    session.search("", 0);
                }
            }
            command_results(&ui.commands, query, ui.layout.max_rows)
        } else {
            let mut results = Vec::new();
            // 输入清空也通知插件，以便丢弃正在执行的查询结果。
            let limit = if query.is_empty() { 0 } else { ui.layout.max_rows };
            for session in &mut ui.sessions {
                let slots = limit - results.len();
                let response = session.search(query, slots);
                results.extend(response.results.into_iter().take(slots));
                loading |= response.loading;
            }
            results
        };
        // 查询改变但结果相同时，保留原生列表和已绘制的结果。
        let items = (results != ui.results).then(|| {
            ui.results = results;
            ui.results
                .iter()
                .map(|result| win_text(&result.title))
                .collect::<Vec<_>>()
        });
        ui.request_next_icon();
        let selected = preserve
            .and_then(|command| {
                ui.results
                    .iter()
                    .position(|result| &result.command == command)
            })
            .unwrap_or(0);
        (
            items,
            ui.results.len(),
            loading,
            selected,
            !ui.sessions.is_empty(),
        )
    }) else {
        return;
    };
    if let Some(items) = items {
        // 一次性提交列表替换。WM_SETREDRAW(TRUE) 会修改 WS_VISIBLE，只对已显示的列表成对调用。
        let visible = GetWindowLongPtrW(list, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
        if visible {
            control_message(list, WM_SETREDRAW, 0, 0);
        }
        control_message(list, LB_RESETCONTENT, 0, 0);
        for item in &items {
            control_message(list, LB_ADDSTRING, 0, item.as_ptr() as isize);
        }
        if count > 0 {
            control_message(list, LB_SETCURSEL, selected, 0);
        }
        if visible {
            control_message(list, WM_SETREDRAW, 1, 0);
            let _ = InvalidateRect(Some(list), None, false);
        }
    } else if count > 0 && control_message(list, LB_GETCURSEL, 0, 0) != selected as isize {
        control_message(list, LB_SETCURSEL, selected, 0);
    }
    let note = if query.is_empty() {
        None
    } else if launching {
        Some(tr(en, "正在启动应用…", "Launching app…"))
    } else if count > 0 {
        None
    } else if command_query.is_some() {
        Some(tr(en, "没有匹配的命令", "No matching commands"))
    } else if !has_provider {
        Some(tr(en, "没有可用的搜索插件", "No search plugins available"))
    } else if loading {
        Some(tr(en, "正在搜索…", "Searching…"))
    } else {
        Some(tr(en, "没有匹配的结果", "No matching results"))
    };
    update_layout(count, note);
}

/// 将选中的目标交给临时后台线程，避免 Shell 扩展阻塞键盘钩子。
unsafe fn launch() {
    let Some((hwnd, edit, list)) = with_window(|ui| (ui.hwnd, ui.edit, ui.list)) else {
        return;
    };
    if ime_composing(edit) {
        return;
    }
    let index = control_message(list, LB_GETCURSEL, 0, 0);
    let Some((command, generation, previous)) = with_window(|ui| {
        if ui.launching {
            return None;
        }
        let command = ui
            .results
            .get(usize::try_from(index).ok()?)?
            .command
            .clone();
        ui.launching = true;
        Some((command, ui.generation, ui.previous))
    })
    .flatten() else {
        return;
    };
    if let ResultCommand::Registered(id) = command {
        close();
        if IsWindow(Some(previous)).as_bool() { let _ = SetForegroundWindow(previous); }
        if let Some(mode) = commands::mode_for_id(&id) {
            hook::launch_mode(mode, previous);
        } else if let Some(shared) = hook::shared() {
            commands::submit(id, shared, previous.0 as isize);
        }
        return;
    }
    let target = hwnd.0 as usize;
    if std::thread::Builder::new()
        .name("launcher-open".into())
        .spawn(move || {
            let success = command.execute();
            let _ = PostMessageW(
                Some(HWND(target as *mut c_void)),
                LAUNCH_DONE,
                WPARAM(generation),
                LPARAM(isize::from(success)),
            );
        })
        .is_err()
    {
        launch_done(generation, false);
    }
}

/// 只处理当前窗口的启动结果，忽略关闭前留下的消息。
unsafe fn launch_done(generation: usize, success: bool) {
    let Some((en, count)) = with_window(|ui| {
        if ui.generation != generation || !ui.launching {
            return None;
        }
        ui.launching = false;
        Some((ui.en, ui.results.len()))
    })
    .flatten() else {
        return;
    };
    if success {
        close();
    } else if count > 0 {
        update_layout(
            count,
            Some(tr(
                en,
                "无法启动所选应用",
                "Could not launch the selected app",
            )),
        );
    }
}

/// 构造供 Win32 使用的 UTF-16 字符串。
fn win_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

impl IconLoader {
    /// 首次出现结果时再启动。Shell 可能访问慢速快捷方式，不能阻塞键盘钩子或 PATH 查询。
    fn start(hwnd: HWND, generation: usize) -> Option<Self> {
        let lifetime = Arc::new(());
        let cancel = Arc::downgrade(&lifetime);
        let (requests, paths) = mpsc::channel::<AppTarget>();
        let (send, updates) = mpsc::channel();
        let window = hwnd.0 as usize;
        std::thread::Builder::new()
            .name("launcher-icons".into())
            .spawn(move || unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                    return;
                }
                // 窗口销毁后发送端随之释放，循环自然结束。
                for path in paths {
                    if cancel.strong_count() == 0 {
                        break;
                    }
                    let icon = Self::lookup(&path);
                    if send.send((path, icon)).is_err()
                        || PostMessageW(
                            Some(HWND(window as *mut c_void)),
                            ICON_READY,
                            WPARAM(generation),
                            LPARAM(0),
                        )
                        .is_err()
                    {
                        break;
                    }
                }
                CoUninitialize();
            })
            .ok()?;
        Some(Self {
            _lifetime: lifetime,
            requests,
            updates,
            busy: false,
            cache: HashMap::new(),
        })
    }

    /// 虚拟应用没有文件路径，SHGFI_PIDL 让 Shell 按绝对标识读取原生图标。
    unsafe fn lookup(target: &AppTarget) -> Option<AppIcon> {
        let wide: Vec<u16>;
        let (source, flags) = match target {
            AppTarget::File(path) => {
                wide = path.as_os_str().encode_wide().chain([0]).collect();
                (PCWSTR(wide.as_ptr()), SHGFI_SYSICONINDEX)
            }
            AppTarget::Shell(id) => (PCWSTR(id.as_ptr().cast()), SHGFI_SYSICONINDEX | SHGFI_PIDL),
        };
        let mut info = SHFILEINFOW::default();
        let list = SHGetFileInfoW(
            source,
            Default::default(),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        (list != 0).then_some(AppIcon {
            list: HIMAGELIST(list as isize),
            index: info.iIcon,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn editor_remap_stops_and_restarts_without_capturing_old_keys() {
        let mut mappings = EditorMappings::new(&Config::default());
        let space = vk::SPACE as u16;
        let press = MSG {
            message: WM_KEYDOWN,
            ..Default::default()
        };
        let repeat = MSG {
            lParam: LPARAM(1 << 30),
            ..press
        };
        let release = MSG {
            message: WM_KEYUP,
            ..press
        };
        assert!(matches!(
            mappings.key(&press, space, 0),
            EditorKey::Consume { .. }
        ));
        assert!(matches!(
            mappings.key(&press, u16::from(b'H'), 0),
            EditorKey::Apply(_)
        ));
        mappings.reconfigure(&Config::from_text("[plugins]\nremap=false"));
        assert!(mappings.consume_owned(&release, u16::from(b'H')));
        assert!(mappings.consume_owned(&release, space));
        assert!(matches!(
            mappings.key(&press, space, 0),
            EditorKey::Pass { .. }
        ));
        mappings.reconfigure(&Config::default());
        assert!(matches!(
            mappings.key(&repeat, space, 0),
            EditorKey::Pass { .. }
        ));
        assert!(matches!(
            mappings.key(&release, space, 0),
            EditorKey::Pass { .. }
        ));
        assert!(matches!(
            mappings.key(&press, space, 0),
            EditorKey::Consume { .. }
        ));
    }

    /// 在隐藏窗口中等待后台结果，测试期间不处理桌面输入。
    unsafe fn wait_for_search(hwnd: HWND, ready: impl Fn(&Launcher) -> bool) {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut msg = MSG::default();
        while !with_window(|ui| ready(ui)).unwrap() {
            assert!(Instant::now() < deadline, "waiting for launcher results");
            if PeekMessageW(&mut msg, Some(hwnd), SEARCH_READY, SEARCH_READY, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    #[ignore = "checks installed AppsFolder entries and icons without activating them"]
    fn native_search_apps_folder() {
        unsafe {
            let hwnd = create(&Config::default()).expect("hidden launcher window");
            let edit = with_window(|ui| ui.edit).unwrap();
            // 可指定本机语言下的应用名称，否则使用系统枚举得到的唯一名称。
            let name = std::env::var("KEYHELM_TEST_SHELL_APP").unwrap_or_else(|_| {
                crate::plugins::test_shell_app_name().expect("an installed Shell app")
            });
            let query = win_text(&name);
            SetWindowTextW(edit, PCWSTR(query.as_ptr())).unwrap();
            wait_for_search(hwnd, |ui| {
                ui.results.first().is_some_and(|result| {
                    result.title == name
                        && matches!(result.command.icon_target(), Some(AppTarget::Shell(_)))
                })
            });
            wait_for_icons(hwnd);
            assert_eq!(
                with_window(|ui| ui.results[0].command.icon_target().and_then(|target| ui.icon_for(target)).is_some()),
                Some(true)
            );
            close();
        }
    }

    #[test]
    #[ignore = "checks the installed Windows Calculator through a hidden launcher window"]
    fn native_search_calculator_aliases_share_app_and_icon() {
        check_native_app_aliases(
            "Calculator",
            "计算器",
            &["jisuanqi", "jsq"],
            &["cal", "calc", "CALC.EXE"],
            true,
        );
    }

    #[test]
    #[ignore = "checks installed WeChat through a hidden launcher window"]
    fn native_search_wechat_aliases_share_app_and_icon() {
        check_native_app_aliases("WeChat", "微信", &["weixin", "wx"], &[], false);
    }

    #[test]
    #[ignore = "checks installed Phone Link and Baidu Netdisk through a hidden launcher window"]
    fn native_search_resolves_other_brand_aliases() {
        check_native_app_aliases(
            "Phone Link",
            "手机连接",
            &["shoujilianjie"],
            &["yourphone"],
            true,
        );
        check_native_app_aliases(
            "Baidu Netdisk",
            "百度网盘",
            &["baiduwangpan"],
            &["百度云", "BaiduYunGuanjia"],
            false,
        );
    }

    #[test]
    #[ignore = "checks installed package metadata and shortcut names through a hidden launcher window"]
    fn native_search_reads_other_app_aliases_from_windows() {
        // 验证英语名称来自实际的软件包或快捷方式，即使应用的显示名是中文。
        check_native_app_aliases("Clock", "时钟", &["shizhong"], &["time.exe"], true);
        check_native_app_aliases(
            "Snipping Tool",
            "截图工具",
            &["jietugongju", "jtgj"],
            &["SnippingTool.exe"],
            true,
        );
        check_native_app_aliases(
            "Task Manager",
            "任务管理器",
            &["renwuguanliqi", "rwglq"],
            &[],
            false,
        );
    }

    /// 对照本机显示名、启动目标和图标缓存，无需打开被测应用。
    fn check_native_app_aliases(
        english: &str,
        chinese: &str,
        pinyin: &[&str],
        aliases: &[&str],
        packaged: bool,
    ) {
        unsafe {
            let hwnd = create(&Config::default()).expect("hidden launcher window");
            let edit = with_window(|ui| ui.edit).unwrap();
            let query = win_text(english);
            SetWindowTextW(edit, PCWSTR(query.as_ptr())).unwrap();
            wait_for_search(hwnd, |ui| {
                ui.results.first().is_some_and(|result| {
                    (result.title == chinese || result.title.eq_ignore_ascii_case(english))
                        && matches!(result.command.icon_target(), Some(AppTarget::Shell(_))) == packaged
                })
            });
            wait_for_icons(hwnd);
            let (title, target) = with_window(|ui| {
                let result = &ui.results[0];
                (result.title.clone(), result.command.icon_target().unwrap().clone())
            })
            .unwrap();

            let queries = if title == chinese { pinyin } else { &[] };
            // 中文是本机显示名时，同时验证中文全名、全拼和首字母。
            for alias in aliases.iter().chain(&[title.as_str()]).chain(queries) {
                let query = win_text(alias);
                SetWindowTextW(edit, PCWSTR(query.as_ptr())).unwrap();
                wait_for_search(hwnd, |ui| !ui.results.is_empty());
                with_window(|ui| {
                    let first = &ui.results[0];
                    assert_eq!(first.title, title, "{alias}");
                    assert_eq!(first.command.icon_target(), Some(&target), "{alias}");
                    assert!(ui.icon_for(&target).is_some(), "{alias}");
                    assert_eq!(
                        ui.results
                            .iter()
                            .filter(|result| result.command.icon_target() == Some(&target))
                            .count(),
                        1
                    );
                })
                .unwrap();
            }
            close();
        }
    }

    #[test]
    fn launcher_uses_custom_key_sequences_and_preserves_unmapped_text() {
        let cfg = Config::from_text(
            "[keys]\nleader = space\nleader_wait = 40\n[map]\n1 = leader+x > home delete end\n2 = ctrl+q > shift+home\n3 = leader+r > {run:example.exe}",
        );
        let mut mappings = EditorMappings::new(&cfg);
        let mut key = |code, time, message, mods| {
            let msg = MSG {
                message,
                wParam: WPARAM(usize::from(code)),
                time,
                ..Default::default()
            };
            mappings.key(&msg, code, mods)
        };
        let space = vk::SPACE as u16;
        assert!(matches!(
            key(space, 100, WM_KEYDOWN, 0),
            EditorKey::Consume { replay: None }
        ));
        assert!(
            matches!(key(b'X'.into(), 120, WM_KEYDOWN, 0), EditorKey::Pass { replay: Some(first) } if first.wParam.0 == vk::SPACE)
        );
        assert!(matches!(
            key(space, 200, WM_KEYDOWN, 0),
            EditorKey::Consume { replay: None }
        ));
        assert!(matches!(
            key(b'X'.into(), 250, WM_KEYDOWN, 0),
            EditorKey::Apply(steps) if steps == keys::parse_action("home delete end", false).unwrap()
        ));
        assert!(matches!(
            key(space, 260, WM_KEYUP, 0),
            EditorKey::Consume { replay: None }
        ));
        assert!(matches!(
            key(b'Q'.into(), 270, WM_KEYDOWN, u16::from(keys::CTRL)),
            EditorKey::Apply(steps) if steps == keys::parse_action("shift+home", false).unwrap()
        ));
        assert!(matches!(
            key(space, 300, WM_KEYDOWN, 0),
            EditorKey::Consume { replay: None }
        ));
        assert!(matches!(
            key(b'R'.into(), 350, WM_KEYDOWN, 0),
            EditorKey::Pass { replay: Some(_) }
        ));
        assert!(matches!(
            key(space, 400, WM_KEYDOWN, 0),
            EditorKey::Consume { replay: None }
        ));
        assert!(matches!(
            key(space, 450, WM_KEYUP, 0),
            EditorKey::Consume { replay: Some(_) }
        ));
    }

    /// 只派发隐藏窗口的图标通知，不激活窗口或注入按键。
    unsafe fn wait_for_icons(hwnd: HWND) {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut msg = MSG::default();
        while with_window(|ui| ui.icons.as_ref().is_some_and(|icons| icons.busy)).unwrap() {
            if PeekMessageW(&mut msg, Some(hwnd), ICON_READY, ICON_READY, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            } else {
                assert!(Instant::now() < deadline, "waiting for launcher icons");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    #[ignore = "checks the current PATH through a hidden launcher window without starting the application"]
    fn native_search_selects_the_exact_path_command() {
        let query = std::env::var("KEYHELM_TEST_PATH_COMMAND").unwrap_or_else(|_| "cmd.exe".into());
        let filename = Path::new(&query).with_extension("exe");
        let expected = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&filename))
            .find(|file| file.is_file())
            .expect("the test command should exist on PATH");
        unsafe {
            let expected = AppTarget::File(expected);
            let hwnd = create(&Config::default()).expect("hidden launcher window");
            let (edit, list) = with_window(|ui| (ui.edit, ui.list)).unwrap();
            let text = win_text(&query);
            SetWindowTextW(edit, PCWSTR(text.as_ptr())).unwrap();
            wait_for_search(hwnd, |ui| {
                ui.results
                    .first()
                    .is_some_and(|result| result.command.icon_target() == Some(&expected))
            });
            wait_for_icons(hwnd);
            assert_eq!(
                with_window(|ui| ui.icon_for(&expected).is_some()),
                Some(true)
            );
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 0);
            close();
        }
    }

    /// 模拟提供前缀为 vsc 的结果，然后异步插入一个更优先的精确结果。
    struct FixtureSearch {
        updated: bool,
    }

    impl SearchSession for FixtureSearch {
        fn search(&mut self, query: &str, limit: usize) -> crate::search::SearchResponse {
            let results = if query.trim() == "vsc" {
                let mut results = Vec::new();
                if self.updated {
                    results.push(fixture_result("VSC", std::env::temp_dir()));
                }
                results.push(fixture_result(
                    "Visual Studio Code",
                    std::env::current_exe().unwrap(),
                ));
                results.push(fixture_result(
                    "Visual Studio Community",
                    std::env::current_dir().unwrap(),
                ));
                results.truncate(limit);
                results
            } else {
                Vec::new()
            };
            crate::search::SearchResponse {
                results,
                loading: false,
            }
        }

        fn poll(&mut self) -> SearchChange {
            self.updated = true;
            SearchChange::Index
        }
    }

    /// 使用系统中存在的路径来覆盖异步图标加载。
    fn fixture_result(title: &str, path: PathBuf) -> SearchResult {
        SearchResult {
            title: title.into(),
            command: ResultCommand::Open(AppTarget::File(path)),
        }
    }

    #[test]
    #[ignore = "checks command search through hidden Win32 controls without running commands"]
    fn native_command_search_works_without_plugins_and_preserves_selection() {
        unsafe {
            let fixture = r#"
[plugins]
app_search = false
screen_search = false

[command.user.open-notes]
kind = program
name = 打开记事本
action = {run:notepad.exe}
aliases = "笔记"

[command.user.open-work-notes]
kind = program
action = {run:notepad.exe}
aliases = "工作笔记"
"#;
            let cfg = Config::from_text(fixture);
            let hwnd = create(&cfg).expect("hidden launcher window");
            let (edit, list) = with_window(|ui| {
                assert!(ui.sessions.is_empty());
                (ui.edit, ui.list)
            })
            .unwrap();
            SetWindowTextW(edit, w!("@")).unwrap();
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 2);
            SetWindowTextW(edit, w!("@记事本")).unwrap();
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 1);
            SetWindowTextW(edit, w!("@笔记")).unwrap();
            with_window(|ui| {
                assert!(ui.icons.is_none());
                assert_eq!(ui.results[0].title, "打开记事本 · user.open-notes · 用户");
                assert_eq!(
                    ui.results[0].command,
                    ResultCommand::Registered(Arc::from("user.open-notes"))
                );
                ui.sessions.push(Box::new(FixtureSearch { updated: false }));
            });

            // 已到达的应用索引通知不应改变命令选择。
            control_message(list, LB_SETCURSEL, 1, 0);
            let generation = with_window(|ui| ui.search_generation).unwrap();
            control_message(hwnd, SEARCH_READY, generation, 0);
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 1);

            // 保存别名后，保持输入不变并按当前目录重新匹配。
            let renamed = Config::from_text(&fixture.replace("工作笔记", "工作日志"));
            apply_commands(&renamed);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 1);
            SetWindowTextW(edit, w!("vsc")).unwrap();
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 3);
            close();
        }
    }

    #[test]
    #[ignore = "paints launcher rows into an offscreen GDI bitmap"]
    fn native_command_rows_skip_the_app_placeholder_icon() {
        unsafe {
            let cfg = Config::from_text("[plugins]\napp_search = false\nscreen_search = false");
            create(&cfg).expect("hidden launcher window");
            let layout = with_window(|ui| ui.layout).unwrap();
            let (width, height) = (layout.px(200), layout.px(ROW_HEIGHT));
            let mut canvas = crate::gfx::Canvas::new(width, height).unwrap();
            let item = DRAWITEMSTRUCT {
                hDC: canvas.hdc(),
                rcItem: RECT { right: width, bottom: height, ..Default::default() },
                ..Default::default()
            };
            // 用空格去掉文字像素，比较同一画布上是否绘制图标。
            with_window(|ui| ui.results.push(SearchResult {
                title: " ".into(),
                command: ResultCommand::Registered(Arc::from("user.example")),
            }));
            draw_result(&item);
            crate::gfx::flush();
            assert!(canvas.px().windows(2).all(|pixels| pixels[0] == pixels[1]));

            with_window(|ui| ui.results[0].command = ResultCommand::Open(AppTarget::File(PathBuf::from("test.exe"))));
            draw_result(&item);
            crate::gfx::flush();
            assert!(canvas.px().windows(2).any(|pixels| pixels[0] != pixels[1]));
            close();
        }
    }

    #[test]
    #[ignore = "checks plugin reload through hidden Win32 controls"]
    fn native_search_reload_retains_input_and_ignores_stale_updates() {
        unsafe {
            // 此测试只验证应用搜索提供方的启停，避免屏幕命令加入会话数量。
            let off = Config::from_text("[plugins]\napp_search = false\nscreen_search = false");
            let on = Config::from_text("[plugins]\nscreen_search = false");
            let hwnd = create(&off).expect("hidden launcher window");
            let (edit, list) = with_window(|ui| {
                assert!(ui.sessions.is_empty());
                (ui.edit, ui.list)
            })
            .unwrap();
            SetWindowTextW(edit, w!("vsc")).unwrap();
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 0);
            apply_plugins(&on.plugins);
            assert_eq!(with_window(|ui| ui.sessions.len()), Some(1));
            let old_generation = with_window(|ui| ui.search_generation).unwrap();
            with_window(|ui| {
                ui.sessions = vec![Box::new(FixtureSearch { updated: true })];
            });
            refresh(None);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 3);
            wait_for_icons(hwnd);

            apply_plugins(&off.plugins);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 0);
            with_window(|ui| assert!(ui.icons.is_none() && ui.sessions.is_empty()));

            apply_plugins(&on.plugins);
            with_window(|ui| {
                ui.sessions = vec![Box::new(FixtureSearch { updated: false })];
            });
            refresh(None);
            control_message(hwnd, SEARCH_READY, old_generation, 0);
            control_message(hwnd, ICON_READY, old_generation, 0);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 2);
            let mut buffer = [0; 8];
            let len = GetWindowTextW(edit, &mut buffer) as usize;
            assert_eq!(String::from_utf16_lossy(&buffer[..len]), "vsc");
            close();
        }
    }

    #[test]
    #[ignore = "exercises IME messages on a hidden edit without injecting desktop input"]
    fn native_search_dark_ime_defers_layout_until_commit() {
        use windows::Win32::UI::Controls::EM_GETCUEBANNER;
        unsafe {
            let cfg = Config::from_text("[ui]\ntheme=dark\nlang=en\n[plugins]\napp_search=false");
            let hwnd = create(&cfg).expect("hidden launcher window");
            let (edit, list) = with_window(|ui| {
                ui.sessions.push(Box::new(FixtureSearch { updated: false }));
                (ui.edit, ui.list)
            })
            .unwrap();
            let cue = || {
                let mut text = [0u16; 32];
                control_message(
                    edit,
                    EM_GETCUEBANNER,
                    text.as_mut_ptr() as usize,
                    text.len() as isize,
                );
                let len = text.iter().position(|&ch| ch == 0).unwrap_or(text.len());
                String::from_utf16_lossy(&text[..len])
            };
            let height = || {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect).unwrap();
                rect.bottom
            };
            let compact = height();
            assert_eq!(cue(), "Search · @ for commands");
            control_message(edit, WM_IME_STARTCOMPOSITION, 0, 0);
            assert!(cue().is_empty());
            // 模拟输入法结束前原生编辑框发出的 EN_CHANGE。
            SetWindowTextW(edit, w!("vsc")).unwrap();
            assert_eq!(height(), compact);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 0);

            control_message(edit, WM_IME_ENDCOMPOSITION, 0, 0);
            assert_eq!(cue(), "Search · @ for commands");
            let mut message = MSG::default();
            assert!(PeekMessageW(
                &mut message,
                Some(hwnd),
                REFRESH_AFTER_IME,
                REFRESH_AFTER_IME,
                PM_REMOVE,
            )
            .as_bool());
            DispatchMessageW(&message);
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 2);
            assert!(height() > compact);
            close();
        }
    }

    #[test]
    #[ignore = "creates hidden Win32 controls, with no focus change or input injection"]
    fn native_search_controls_filter_navigate_and_defer_ime_keys() {
        use windows::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL};
        unsafe {
            let mut cfg = Config::default();
            cfg.plugins.set_enabled("app_search", false);
            // 如果映射输出又被重新映射，后面的 Space+U 就会右移而非跳到开头。
            cfg.maps.push(("home".into(), "right".into()));
            let hwnd = create(&cfg.finish()).expect("hidden launcher window");
            assert!(!is_active());
            let (edit, list, status) = with_window(|ui| {
                ui.sessions.push(Box::new(FixtureSearch { updated: false }));
                (ui.edit, ui.list, ui.status)
            })
            .unwrap();

            let height = || {
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect).unwrap();
                rect.bottom
            };
            let visible =
                |control| GetWindowLongPtrW(control, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
            let compact_height = height();
            assert_eq!(with_window(|ui| ui.icons.is_none()), Some(true));
            assert!(!visible(list) && !visible(status));
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 0);

            // 输入后由原生 EDIT 的 EN_CHANGE 展开列表并默认选中第一项。
            SetWindowTextW(edit, w!("vsc")).unwrap();
            assert!(height() > compact_height && visible(list) && !visible(status));
            assert_eq!(control_message(list, LB_GETCOUNT, 0, 0), 2);
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 0);

            // 等价查询只复位选中项。重建列表会清除原生列表项附带的数据。
            let expanded_height = height();
            control_message(list, LB_SETITEMDATA, 0, 42);
            control_message(list, LB_SETCURSEL, 1, 0);
            SetWindowTextW(edit, w!("vsc ")).unwrap();
            assert_eq!(control_message(list, LB_GETITEMDATA, 0, 0), 42);
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 0);
            assert_eq!(height(), expanded_height);
            SetWindowTextW(edit, w!("vsc")).unwrap();

            let key = |vk| MSG {
                hwnd: edit,
                message: WM_KEYDOWN,
                wParam: WPARAM(vk),
                ..Default::default()
            };
            // 在隐藏窗口接收真实的映射序列，直接分发给 EDIT，无需全局发键。
            let mapped_key = |vk| {
                translate_with(
                    &key(vk),
                    || false,
                    |_, steps| {
                        for step in steps {
                            let Step::Key { mods: 0, vk } = step else {
                                panic!("expected plain keyboard action");
                            };
                            let output = key(usize::from(vk));
                            if !translate_with(
                                &output,
                                || true,
                                |_, _| panic!("mapped output must not loop"),
                            ) {
                                let _ = TranslateMessage(&output);
                                DispatchMessageW(&output);
                            }
                        }
                    },
                )
            };
            let release_space = || {
                translate(&MSG {
                    message: WM_KEYUP,
                    ..key(vk::SPACE)
                })
            };
            assert!(translate(&key(vk::DOWN)));
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 1);
            assert!(mapped_key(vk::SPACE));
            assert!(mapped_key(b'K' as usize));
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 0);
            assert!(mapped_key(b'J' as usize));
            // 图标晚到时不能把选择重置到第一行。
            wait_for_icons(hwnd);
            assert_eq!(
                with_window(|ui| ui.icons.as_ref().unwrap().cache.len()),
                Some(2)
            );
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 1);
            control_message(edit, EM_SETSEL, 2, 2);
            assert!(mapped_key(b'H' as usize));
            assert_eq!(control_message(edit, EM_GETSEL, 0, 0), 0x0001_0001);
            assert!(mapped_key(b'L' as usize));
            assert_eq!(control_message(edit, EM_GETSEL, 0, 0), 0x0002_0002);
            assert!(mapped_key(b'U' as usize));
            assert_eq!(control_message(edit, EM_GETSEL, 0, 0), 0);
            assert!(mapped_key(b'I' as usize));
            assert_eq!(control_message(edit, EM_GETSEL, 0, 0), 0x0003_0003);
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 1);
            assert!(release_space());

            // 第二批应用带来更靠前的精确匹配，原来选中的 Community 应移动到第三行。
            let generation = with_window(|ui| ui.search_generation).unwrap();
            control_message(hwnd, SEARCH_READY, generation, 0);
            assert_eq!(control_message(list, LB_GETCURSEL, 0, 0), 2);

            // 单按 Space 原样交给 EDIT，并走正常的 WM_CHAR 输入路径。
            let space = MSG {
                lParam: LPARAM(0x0039_0001),
                ..key(vk::SPACE)
            };
            assert!(translate(&space));
            assert!(translate(&MSG {
                message: WM_KEYUP,
                ..space
            }));
            let mut typed = MSG::default();
            assert!(PeekMessageW(&mut typed, Some(edit), WM_CHAR, WM_CHAR, PM_REMOVE).as_bool());
            assert_eq!(typed.wParam.0, usize::from(b' '));
            DispatchMessageW(&typed);
            assert_eq!(GetWindowTextLengthW(edit), 4);
            for vk in [
                b'C' as usize,
                b'V' as usize,
                windows::Win32::UI::Input::KeyboardAndMouse::VK_DELETE.0 as usize,
            ] {
                assert!(!translate(&key(vk)));
            }

            SetWindowTextW(edit, w!("no matching test app")).unwrap();
            assert!(height() > compact_height && !visible(list) && visible(status));
            let initial_len = GetWindowTextLengthW(edit);
            control_message(edit, EM_SETSEL, 2, 2);
            assert!(mapped_key(vk::SPACE));
            assert!(mapped_key(b'H' as usize));
            assert_eq!(control_message(edit, EM_GETSEL, 0, 0), 0x0001_0001);
            assert!(mapped_key(0xbe)); // 句点映射为 Delete
            assert_eq!(GetWindowTextLengthW(edit), initial_len - 1);
            assert!(mapped_key(0xbc)); // 逗号映射为 Backspace
            assert!(PeekMessageW(&mut typed, Some(edit), WM_CHAR, WM_CHAR, PM_REMOVE).as_bool());
            assert_eq!(typed.wParam.0, vk::BACK);
            DispatchMessageW(&typed);
            assert_eq!(GetWindowTextLengthW(edit), initial_len - 2);
            assert!(release_space());
            SetWindowTextW(edit, w!("")).unwrap();
            assert!(height() == compact_height && !visible(list) && !visible(status));

            // 组合文本确认、候选项切换和取消留给输入法。
            COMPOSING.set(true);
            for vk in [vk::SPACE, vk::RETURN, vk::UP, vk::ESC] {
                assert!(!translate(&key(vk)));
            }
            COMPOSING.set(false);
            assert!(translate(&key(vk::ESC)));
            assert!(with_window(|ui| ui.hwnd).is_none());
        }
    }
}
