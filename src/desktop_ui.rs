//! egui 桌面宿主。Windows 钩子保持自己的消息循环，界面请求通过消息唤醒 egui。

use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::{Context, Key, ViewportBuilder, ViewportCommand, ViewportId};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    SendMessageTimeoutW, SetForegroundWindow, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_NULL,
};
use winit::platform::windows::EventLoopBuilderExtWindows;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::app::Shared;
use crate::config::{Config, Theme};
use crate::keys::tr;
use crate::launcher::{Action, Launcher};
use crate::plugin_panel::{Panel, PanelOutcome};
use crate::settings_egui::{app_visuals, SettingsUi};

static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);
static LAUNCHER_OPEN: AtomicBool = AtomicBool::new(false);
static TOOLS_FOCUSED: AtomicBool = AtomicBool::new(false);
static EDITOR_ACTIVE: AtomicBool = AtomicBool::new(false);
static ROOT_HWND: AtomicIsize = AtomicIsize::new(0);
/// 钩子在启动器输入框里匹配到的按键序列，等界面线程下一帧当作按键处理。
static LAUNCHER_KEYS: Mutex<Vec<Vec<crate::keys::Step>>> = Mutex::new(Vec::new());
const FOCUS_RETRY: Duration = Duration::from_millis(25);
/// 根窗口默认宽度（逻辑像素）。高度始终贴合内容，宽度在用户拖过左右边缘后由用户决定。
const ROOT_WIDTH: f32 = 530.0;
const ROOT_MIN: egui::Vec2 = egui::Vec2::new(260.0, 44.0);
/// 宽度上限只防离谱，正常拖不到。
const ROOT_MAX_WIDTH: f32 = 32768.0;
/// 根窗口左右边缘这么宽的一条交给系统缩放：指上去变缩放箭头，按下即可拖。上下边不缩放。
const ROOT_GRIP: f32 = 6.0;
/// 用户拖出来的启动器宽度（逻辑像素）。事件循环在窗口全部关闭后销毁，放静态里才留得到下次唤出。
static LAUNCHER_WIDTH: Mutex<Option<f32>> = Mutex::new(None);
/// 窗口空闲时的停放点，在屏幕外。窗口靠遮蔽保证预热时不露面，停在这里只是再加一道保险。
const PARK: egui::Pos2 = egui::pos2(-32000.0, -32000.0);

enum Request {
    Launcher(Arc<Config>, isize),
    Settings(Arc<Config>, bool),
    Plugin(Arc<Config>, String, isize),
    Config(Arc<Config>),
    Stop,
    /// 真机排除测试：给当前启动器塞几行占位结果。
    #[cfg(test)]
    Rows(usize),
    /// 真机排除测试：收起启动器但保留界面线程。
    #[cfg(test)]
    CloseLauncher,
}

struct Connection {
    send: mpsc::Sender<Request>,
    context: Arc<Mutex<Option<Context>>>,
    thread: JoinHandle<()>,
}

impl Connection {
    /// 在 Win32 消息线程之外建立 egui 事件循环。第一次打开窗口前不建立渲染器。
    fn start(shared: Arc<Shared>) -> std::io::Result<Self> {
        let (send, receive) = mpsc::channel();
        let context = Arc::new(Mutex::new(None));
        let ui_context = context.clone();
        let thread = thread::Builder::new()
            .name("keyhelm-egui".into())
            .spawn(move || {
                let receive = Rc::new(receive);
                // eframe 复用线程上的 winit 事件循环，每次窗口会话结束后销毁 GL、纹理和视图。
                while let Ok(first) = receive.recv() {
                    if matches!(first, Request::Stop) {
                        break;
                    }
                    if matches!(first, Request::Config(_)) {
                        continue;
                    }
                    let cfg = shared.cfg.lock().unwrap().clone();
                    let options = eframe::NativeOptions {
                        viewport: ViewportBuilder::default()
                            .with_title("KeyHelm")
                            .with_inner_size(root_inner_size())
                            // eframe 画完首帧会无条件显示根视口。先停在屏幕外，这次显示用户看不到，
                            // 随后由界面画好再整体移到目标显示器。
                            .with_position(PARK)
                            .with_decorations(false)
                            // 无边框窗口系统不给缩放边。边缘由界面自己命中，拖动过程仍交给系统。
                            .with_resizable(true)
                            .with_min_inner_size(ROOT_MIN)
                            // 不自动激活：设置会话的根视口始终隐藏，启动器画好后再自己取前台。
                            .with_active(false)
                            .with_visible(false)
                            .with_taskbar(false)
                            .with_always_on_top(),
                        event_loop_builder: Some(Box::new(|event_loop| {
                            event_loop.with_any_thread(true);
                        })),
                        renderer: eframe::Renderer::Glow,
                        run_and_return: true,
                        ..Default::default()
                    };
                    let app_shared = shared.clone();
                    let app_context = ui_context.clone();
                    let app_requests = receive.clone();
                    let result = eframe::run_native(
                        "KeyHelm",
                        options,
                        Box::new(move |creation| {
                            let ctx = &creation.egui_ctx;
                            desktop_fonts(ctx);
                            if let Ok(handle) = creation.window_handle() {
                                if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                                    ROOT_HWND.store(handle.hwnd.get(), Relaxed);
                                    // 趁窗口还没显示：关掉系统的打开动画，并遮住它，画好后由界面露出。
                                    let hwnd = HWND(handle.hwnd.get() as *mut _);
                                    dwm_flag(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, true);
                                    dwm_flag(hwnd, DWMWA_CLOAK, true);
                                }
                            }
                            ctx.set_embed_viewports(false);
                            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
                            *app_context.lock().unwrap() = Some(ctx.clone());
                            Ok(Box::new(Desktop::new(
                                cfg,
                                app_shared,
                                app_requests,
                                first,
                            )))
                        }),
                    );
                    LAUNCHER_OPEN.store(false, Relaxed);
                    TOOLS_FOCUSED.store(false, Relaxed);
                    EDITOR_ACTIVE.store(false, Relaxed);
                    ROOT_HWND.store(0, Relaxed);
                    ui_context.lock().unwrap().take();
                    if let Err(error) = result {
                        let message = format!(
                            "{}\n{error}",
                            tr(
                                config_language(),
                                "无法启动 KeyHelm 界面。",
                                "Could not start the KeyHelm interface."
                            )
                        );
                        crate::diag::say(&message);
                        // 常驻时没有控制台，只能靠托盘气泡让用户知道界面没起来。
                        crate::tray::notify(&message, true);
                    }
                }
            })?;
        Ok(Self {
            send,
            context,
            thread,
        })
    }

    /// 事件可以先于 eframe 初始化入队。初始化后的首帧读取这些事件。
    fn send(&self, request: Request) {
        if self.send.send(request).is_ok() {
            if let Some(ctx) = &*self.context.lock().unwrap() {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }
}

fn config_language() -> bool {
    Config::read_existing().is_some_and(|cfg| cfg.is_en())
}

/// 配置更新不会唤起原本未打开的界面线程。
fn post(shared: Option<Arc<Shared>>, request: Request) {
    let stale = CONNECTION
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|active| active.thread.is_finished());
    if stale {
        let old = CONNECTION.lock().unwrap().take();
        if let Some(old) = old {
            let _ = old.thread.join();
        }
    }
    let mut connection = CONNECTION.lock().unwrap();
    if let Some(active) = &*connection {
        if !active.thread.is_finished() {
            active.send(request);
            return;
        }
        let old = connection.take();
        drop(connection);
        if let Some(old) = old {
            let _ = old.thread.join();
        }
        connection = CONNECTION.lock().unwrap();
    }
    if let Some(shared) = shared {
        if let Ok(active) = Connection::start(shared) {
            active.send(request);
            *connection = Some(active);
        }
    }
}

/// 捕获启动器打开之前的前台窗口，插件与屏幕命令复用此目标。
pub(crate) fn show_launcher() {
    if let Some(shared) = crate::hook::shared() {
        let cfg = shared.cfg.lock().unwrap().clone();
        let previous = unsafe { GetForegroundWindow() }.0 as isize;
        post(Some(shared), Request::Launcher(cfg, previous));
    }
}

pub(crate) fn show_settings(from_entry: bool) {
    if let Some(shared) = crate::hook::shared() {
        let cfg = shared.cfg.lock().unwrap().clone();
        post(Some(shared), Request::Settings(cfg, from_entry));
    }
}

/// 由钩子线程收到插件快捷键信息后打开窗口。
pub(crate) fn show_plugin(shared: Arc<Shared>, id: String, foreground: isize) {
    let cfg = shared.cfg.lock().unwrap().clone();
    post(Some(shared), Request::Plugin(cfg, id, foreground));
}

/// 钩子在启动器输入框里匹配到快捷键。动作交给界面线程直接当按键处理，不回系统输入队列：
/// 那样会先被输入法拿去选词，还要再看一次前台窗口。
pub(crate) fn launcher_keys(steps: Vec<crate::keys::Step>) {
    LAUNCHER_KEYS.lock().unwrap().push(steps);
    let connection = CONNECTION.lock().unwrap();
    if let Some(ctx) = connection.as_ref().and_then(|active| active.context.lock().unwrap().clone()) {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

fn take_launcher_keys() -> Vec<Vec<crate::keys::Step>> {
    std::mem::take(&mut *LAUNCHER_KEYS.lock().unwrap())
}

/// 虚拟键到 egui 逻辑键。启动器里用得上的只有编辑键、方向键和普通字符。
fn egui_key(vk: u16) -> Option<Key> {
    Some(match vk {
        0x08 => Key::Backspace,
        0x09 => Key::Tab,
        0x0D => Key::Enter,
        0x1B => Key::Escape,
        0x20 => Key::Space,
        0x21 => Key::PageUp,
        0x22 => Key::PageDown,
        0x23 => Key::End,
        0x24 => Key::Home,
        0x25 => Key::ArrowLeft,
        0x26 => Key::ArrowUp,
        0x27 => Key::ArrowRight,
        0x28 => Key::ArrowDown,
        0x2D => Key::Insert,
        0x2E => Key::Delete,
        0x30..=0x39 | 0x41..=0x5A => Key::from_name(&(vk as u8 as char).to_ascii_lowercase().to_string())?,
        _ => return None,
    })
}

/// 把一条映射展开成 egui 的按下、抬起（字符和数字另给一条文字输入），并记下按下的逻辑键。
fn launcher_events(steps: &[crate::keys::Step], events: &mut Vec<egui::Event>, pressed: &mut Vec<Key>) {
    use crate::keys::{ALT, CTRL, SHIFT};
    for step in steps {
        let crate::keys::Step::Key { mods, vk } = *step else { continue };
        let Some(key) = egui_key(vk) else { continue };
        let modifiers = egui::Modifiers {
            alt: mods & ALT != 0,
            ctrl: mods & CTRL != 0,
            shift: mods & SHIFT != 0,
            mac_cmd: false,
            command: mods & CTRL != 0,
        };
        events.push(egui::Event::Key { key, physical_key: None, modifiers, pressed: true, repeat: false });
        let text = match key {
            key if (Key::A..=Key::Z).contains(&key) || (Key::Num0..=Key::Num9).contains(&key) => key.name().chars().next(),
            _ => None,
        };
        if let Some(text) = text.filter(|_| !modifiers.ctrl && !modifiers.alt) {
            // egui 的字母键名是大写，这里按有没有 Shift 还原成要输入的字符。
            let text = if modifiers.shift { text.to_ascii_uppercase() } else { text.to_ascii_lowercase() };
            events.push(egui::Event::Text(text.to_string()));
        }
        events.push(egui::Event::Key { key, physical_key: None, modifiers, pressed: false, repeat: false });
        pressed.push(key);
    }
}

pub(crate) fn apply_config(cfg: Arc<Config>) {
    post(None, Request::Config(cfg));
}

pub(crate) fn launcher_open() -> bool {
    #[cfg(test)]
    if let Some(state) = test_ui() {
        return state.launcher;
    }
    LAUNCHER_OPEN.load(Relaxed) && is_root_foreground()
}

pub(crate) fn foreground() -> bool {
    #[cfg(test)]
    if let Some(state) = test_ui() {
        return state.foreground;
    }
    TOOLS_FOCUSED.load(Relaxed) && is_root_foreground()
}

pub(crate) fn editor_active() -> bool {
    #[cfg(test)]
    if let Some(state) = test_ui() {
        return state.editor;
    }
    EDITOR_ACTIVE.load(Relaxed) && is_root_foreground()
}

fn is_root_foreground() -> bool {
    let hwnd = ROOT_HWND.load(Relaxed);
    hwnd != 0 && unsafe { GetForegroundWindow() }.0 as isize == hwnd
}

/// 测试里假装出的界面状态，只对本线程的钩子状态机生效，不读也不动真实前台窗口。
#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct TestUi {
    pub foreground: bool,
    pub launcher: bool,
    pub editor: bool,
}

#[cfg(test)]
thread_local! {
    static TEST_UI: std::cell::Cell<Option<TestUi>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn test_ui() -> Option<TestUi> {
    TEST_UI.with(|slot| slot.get())
}

#[cfg(test)]
pub(crate) fn set_test_ui(state: Option<TestUi>) {
    TEST_UI.with(|slot| slot.set(state));
}

#[cfg(test)]
static TEST_SELECTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

#[cfg(test)]
static TEST_INPUT: Mutex<String> = Mutex::new(String::new());

#[cfg(test)]
static TEST_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 真机排除测试：界面线程每帧收到的输入法和按键事件，测试读取后清空。
#[cfg(test)]
pub(crate) fn test_events() -> Vec<String> {
    std::mem::take(&mut *TEST_EVENTS.lock().unwrap())
}

/// 真机排除测试：往当前启动器再塞几行占位结果。
#[cfg(test)]
pub(crate) fn test_rows(rows: usize) {
    if let Some(active) = CONNECTION.lock().unwrap().as_ref() {
        active.send(Request::Rows(rows));
    }
}

#[cfg(test)]
pub(crate) fn test_note(event: &str) {
    TEST_EVENTS.lock().unwrap().push(event.to_owned());
}

/// 真机排除测试：界面线程每帧发布的启动器选中项，没有启动器时为 `usize::MAX`。
#[cfg(test)]
pub(crate) fn test_selected() -> usize {
    TEST_SELECTED.load(Relaxed)
}

/// 真机排除测试：启动器输入框当前的文字。
#[cfg(test)]
pub(crate) fn test_input() -> String {
    TEST_INPUT.lock().unwrap().clone()
}

/// 测试里取出钩子排队的启动器按键。
#[cfg(test)]
pub(crate) fn test_take_launcher_keys() -> Vec<Vec<crate::keys::Step>> {
    take_launcher_keys()
}

/// 真机排除测试：用同一条界面线程唤出启动器（winit 每个进程只允许建一次事件循环），由 `test_close_launcher` 收起。
#[cfg(test)]
pub(crate) fn test_live_launcher(shared: Arc<Shared>, rows: usize) -> std::io::Result<()> {
    let mut connection = CONNECTION.lock().unwrap();
    if connection.as_ref().is_none_or(|active| active.thread.is_finished()) {
        *connection = Some(Connection::start(shared.clone())?);
    }
    let active = connection.as_ref().unwrap();
    let cfg = shared.cfg.lock().unwrap().clone();
    active.send(Request::Launcher(cfg, unsafe { GetForegroundWindow() }.0 as isize));
    active.send(Request::Rows(rows));
    Ok(())
}

/// 真机排除测试：收起启动器，界面线程留着等下一次唤出。
#[cfg(test)]
pub(crate) fn test_close_launcher() {
    if let Some(active) = CONNECTION.lock().unwrap().as_ref() {
        active.send(Request::CloseLauncher);
    }
}

/// 退出时等界面事件循环完成，避免 Release EXE 仍占用在磁盘上。
pub(crate) fn shutdown() {
    let connection = CONNECTION.lock().unwrap().take();
    if let Some(connection) = connection {
        connection.send(Request::Stop);
        drop(connection.send);
        let _ = connection.thread.join();
    }
}

struct HostedPanel {
    panel: Panel,
    detached: bool,
    caption_theme: Option<Theme>,
}

/// 子窗口分步出现，中间不露白板：先遮住显示并画好一帧，下一帧开头再露出。
#[derive(Clone, Copy)]
enum Stage {
    /// 尚未创建，或已经收起。
    New,
    /// 已在目标位置显示但被遮住；这一帧画完后，下一帧开头露出。
    Cloaked(HWND),
    /// 上一帧已经画好并交换到屏幕表面，这一帧开头露出。
    Reveal(HWND),
    Placed,
}

struct Desktop {
    cfg: Arc<Config>,
    shared: Arc<Shared>,
    receive: Rc<mpsc::Receiver<Request>>,
    first: Option<Request>,
    launcher: Option<Launcher>,
    panel: Option<HostedPanel>,
    settings: Option<SettingsUi>,
    root_visible: bool,
    stopping: bool,
    root_seen_focus: bool,
    focus_retry: Option<Instant>,
    /// 启动器正在预热：窗口可见但被遮住，等尺寸和画出来的内容一致了再露出。
    launcher_pending: bool,
    pending_frames: u8,
    /// 根窗口当前停在屏幕外。遮蔽万一不生效，预热期间也不会在屏幕上露出白板。
    root_parked: bool,
    /// 根窗口这一帧已经画好，下一帧开头露出（那时这一帧已经交换到屏幕表面）。
    root_reveal: bool,
    /// 根视口的目标位置，开始预热时发出。
    position: Option<egui::Pos2>,
    settings_focused: bool,
    detached_focused: bool,
    settings_stage: Stage,
    panel_stage: Stage,
    /// 根窗口应有的逻辑尺寸：宽度是默认值或用户拖出来的，高度始终贴合内容。
    root_size: egui::Vec2,
    /// 已发出但窗口还没到位的尺寸；到位之前宽度对不上不算用户拖的。
    sizing: Option<egui::Vec2>,
    theme: Option<bool>,
    /// 这一帧由钩子映射送进来的按键，启动器对它们不做输入法让路。
    injected: Vec<Key>,
}

impl Desktop {
    fn new(
        cfg: Arc<Config>,
        shared: Arc<Shared>,
        receive: Rc<mpsc::Receiver<Request>>,
        first: Request,
    ) -> Self {
        Self {
            cfg,
            shared,
            receive,
            first: Some(first),
            launcher: None,
            panel: None,
            settings: None,
            root_visible: false,
            stopping: false,
            root_seen_focus: false,
            focus_retry: None,
            launcher_pending: false,
            pending_frames: 0,
            root_parked: true,
            root_reveal: false,
            position: None,
            settings_focused: false,
            detached_focused: false,
            settings_stage: Stage::New,
            panel_stage: Stage::New,
            root_size: root_inner_size(),
            sizing: None,
            theme: None,
            injected: Vec::new(),
        }
    }

    /// 让根窗口在目标位置可见地绘制，但先被遮住。隐藏或屏幕外的窗口画出的帧不进屏幕表面，
    /// 直接露出会先显示白板；遮住的窗口照常合成，画好后再露出就是完整内容。
    fn show_root_cloaked(&mut self, ctx: &Context) {
        if let Some(target) = self.position.take() {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(target));
            self.root_parked = false;
        }
        if !self.root_visible {
            self.root_visible = true;
            self.root_seen_focus = false;
            LAUNCHER_OPEN.store(true, Relaxed);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
    }

    /// 收起根窗口并同步给键盘钩子。重新遮住并停回屏幕外，下次预热照样不会露出来。
    fn hide_root(&mut self, ctx: &Context) {
        self.focus_retry = None;
        self.root_reveal = false;
        if self.root_visible {
            self.root_visible = false;
            self.root_seen_focus = false;
            LAUNCHER_OPEN.store(false, Relaxed);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        dwm_flag(root_window(), DWMWA_CLOAK, true);
        if !self.root_parked {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(PARK));
            self.root_parked = true;
        }
    }

    /// 未显示时每次按当前显示器重新定位。已分离面板不会被快捷键覆盖。
    /// 窗口不在这里露出：由 `ui` 遮着画好，再露出。
    fn open_launcher(&mut self, ctx: &Context, previous: isize) {
        if self.launcher.is_none() {
            self.launcher = Some(Launcher::new(&self.cfg, previous, ctx));
        }
        if !self.root_visible {
            let holder = HWND(previous as *mut _);
            let mut rect = RECT::default();
            let point = if unsafe { GetWindowRect(holder, &mut rect) }.is_ok() {
                crate::util::Pt::new((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
            } else {
                crate::util::cursor_pos().unwrap_or_default()
            };
            let work = crate::util::monitor_work(point);
            let dpi = if holder.is_invalid() {
                96
            } else {
                unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(holder) }.max(96)
            };
            let scale = dpi as f32 / 96.0;
            let left = (work.l + work.w() / 2) as f32 / scale - self.root_size.x / 2.0;
            let top = (work.t + work.h() / 5) as f32 / scale;
            self.position = Some(egui::pos2(left, top));
        }
        if !self.root_visible && !self.launcher_pending {
            self.launcher_pending = true;
            self.pending_frames = 0;
        }
        self.root_seen_focus = false;
        ctx.request_repaint();
        if let Some(launcher) = &mut self.launcher {
            launcher.focus();
        }
    }

    /// 内嵌视图退出时销毁会话。已经分离的窗口仍由用户单独关闭。
    fn close_launcher(&mut self, ctx: &Context, restore: bool) {
        if self.panel.as_ref().is_some_and(|panel| !panel.detached) {
            self.panel = None;
        }
        self.launcher_pending = false;
        self.position = None;
        let previous = self.launcher.take().map(|launcher| launcher.previous);
        self.hide_root(ctx);
        if restore {
            if let Some(previous) = previous {
                restore_foreground(previous);
            }
        }
    }

    /// 只认宽度上的变化：用户拖左右边缘改出来的宽度留到下次唤出，高度永远由内容决定。
    fn track_root_size(&mut self, drawn: Option<egui::Vec2>) {
        let Some(drawn) = drawn else {
            return;
        };
        if let Some(target) = self.sizing {
            if (drawn - target).length() <= 1.5 {
                self.sizing = None;
            }
        } else if (drawn.x - self.root_size.x).abs() > 1.5 {
            self.root_size.x = drawn.x;
            *LAUNCHER_WIDTH.lock().unwrap() = Some(drawn.x);
        }
    }

    /// 统一执行启动器动作，只有宿主决定切换窗口或进入插件视图。
    fn apply_action(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::Keep => {}
            Action::Dismiss | Action::Escape => {
                crate::hook::send_desktop_action(&self.shared, crate::hook::DesktopAction::Swallow);
                self.close_launcher(ctx, matches!(action, Action::Escape));
            }
            Action::Run(id) => {
                let previous = self
                    .launcher
                    .as_ref()
                    .map_or(0, |launcher| launcher.previous);
                self.close_launcher(ctx, true);
                crate::hook::send_desktop_action(
                    &self.shared,
                    crate::hook::DesktopAction::Run(id, previous),
                );
            }
            Action::Panel(panel) => {
                self.panel = Some(HostedPanel {
                    panel,
                    detached: false,
                    caption_theme: None,
                });
                ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }

    /// 配置更新时重查可用插件。停用插件立即关闭其工作区。
    fn apply_config(&mut self, ctx: &Context, cfg: Arc<Config>) {
        let providers_changed = self.cfg.plugins.search_changed(&cfg.plugins);
        if let Some(panel) = &self.panel {
            if !panel.panel.available(&cfg) {
                self.panel = None;
                self.panel_stage = Stage::New;
            }
        }
        if let Some(launcher) = &mut self.launcher {
            launcher.apply_config(&cfg, providers_changed, ctx);
        }
        if let Some(settings) = &mut self.settings {
            settings.apply_config(&cfg);
        }
        self.cfg = cfg;
    }

    /// 使用同一套密度设置给宿主、官方设置页和第三方控件。
    fn apply_theme(&mut self, ctx: &Context) {
        let dark = self.cfg.theme.is_dark();
        if self.theme == Some(dark) {
            return;
        }
        self.theme = Some(dark);
        desktop_style(ctx, self.cfg.theme);
    }

    fn open_settings(&mut self, ctx: &Context, from_entry: bool) {
        if self.settings.is_none() {
            let mut settings = SettingsUi::new(self.cfg.as_ref().clone());
            if from_entry
                && crate::plugins::OFFICIAL
                    .iter()
                    .all(|plugin| !self.cfg.plugins.active(plugin.id))
            {
                settings.show_plugins();
            }
            self.settings = Some(settings);
            self.settings_stage = Stage::New;
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
        ctx.send_viewport_cmd_to(settings_id(), ViewportCommand::Focus);
    }

    /// 每帧处理控制线程发来的窗口请求。隐藏时 eframe 仍会读取控制消息。
    fn requests(&mut self, ctx: &Context) {
        while let Some(request) = self.first.take().or_else(|| self.receive.try_recv().ok()) {
            match request {
                Request::Launcher(cfg, previous) => {
                    self.apply_config(ctx, cfg);
                    self.open_launcher(ctx, previous);
                }
                Request::Settings(cfg, entry) => {
                    self.apply_config(ctx, cfg);
                    // 要的是设置窗口，启动器就让开。
                    if self.launcher.is_some() || self.launcher_pending {
                        self.close_launcher(ctx, false);
                    }
                    self.open_settings(ctx, entry);
                }
                Request::Plugin(cfg, id, previous) => {
                    self.apply_config(ctx, cfg);
                    self.close_launcher(ctx, false);
                    self.open_launcher(ctx, previous);
                    let action = self
                        .launcher
                        .as_mut()
                        .map(|launcher| launcher.command(&self.cfg, id.into(), ctx));
                    if let Some(action) = action {
                        self.apply_action(ctx, action);
                    }
                }
                Request::Config(cfg) => self.apply_config(ctx, cfg),
                #[cfg(test)]
                Request::Rows(rows) => {
                    if let Some(launcher) = &mut self.launcher {
                        launcher.debug_fill(rows, self.cfg.is_en());
                        ctx.request_repaint();
                    }
                }
                #[cfg(test)]
                Request::CloseLauncher => self.close_launcher(ctx, false),
                Request::Stop => {
                    self.stopping = true;
                    self.launcher = None;
                    self.panel = None;
                    self.settings = None;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
            }
        }
        self.apply_theme(ctx);
    }

    /// 所有视口结束后释放渲染器。等待下一次请求时仅保留休眠的界面线程。
    fn close_when_idle(&mut self, ctx: &Context) {
        if !self.root_visible && !self.launcher_pending && self.settings.is_none() && self.panel.is_none() {
            self.stopping = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            // Close 要到下一帧才生效，隐藏的窗口自己不会再来一帧。
            ctx.request_repaint();
        }
    }

    /// 供真机排除测试读取选中项和输入框文字。
    #[cfg(test)]
    fn test_publish(&self) {
        TEST_SELECTED.store(self.launcher.as_ref().map_or(usize::MAX, Launcher::selected), Relaxed);
        *TEST_INPUT.lock().unwrap() = self.launcher.as_ref().map_or(String::new(), Launcher::text);
    }

    /// 设置是独立的宿主窗口，并与启动器共用同一个 egui 上下文。
    fn settings_viewport(&mut self, ctx: &Context) {
        if let Stage::Reveal(hwnd) = self.settings_stage {
            self.settings_stage = Stage::Placed;
            dwm_flag(hwnd, DWMWA_CLOAK, false);
            ctx.send_viewport_cmd_to(settings_id(), ViewportCommand::Focus);
        }
        let Some(settings) = &mut self.settings else {
            self.settings_focused = false;
            return;
        };
        let title = tr(self.cfg.is_en(), "KeyHelm 设置", "KeyHelm Settings");
        let mut viewport = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([900.0, 620.0])
            .with_min_inner_size([705.0, 480.0]);
        // 先在目标位置隐藏创建：窗口存在后才能遮住它。遮住后再显示、画好，露出时就是完整窗口。
        let mut fresh = matches!(self.settings_stage, Stage::New);
        let mut created = HWND::default();
        if fresh {
            viewport = viewport
                .with_position(centered_position(900.0, 620.0))
                .with_active(false)
                .with_visible(false);
        }
        let mut close = false;
        self.settings_focused = ctx.show_viewport_immediate(
            settings_id(),
            viewport,
            |root, _| {
                // 窗口此刻才创建出来，趁还没显示先关掉打开动画并遮住。
                if fresh {
                    fresh = false;
                    created = child_window(title);
                    dwm_flag(created, DWMWA_TRANSITIONS_FORCEDISABLED, true);
                    dwm_flag(created, DWMWA_CLOAK, true);
                }
                if root.input(|input| input.viewport().close_requested()) {
                    close = true;
                }
                egui::CentralPanel::no_frame().show(root, |ui| {
                    if settings.ui(ui) {
                        crate::hook::request_reload_plugins();
                    }
                });
                close |= settings.take_close_request();
                root.input(|input| input.focused)
            },
        );
        match self.settings_stage {
            Stage::New if !close => {
                self.settings_stage = Stage::Cloaked(created);
                ctx.send_viewport_cmd_to(settings_id(), ViewportCommand::Visible(true));
                ctx.request_repaint();
            }
            Stage::Cloaked(hwnd) if !close => {
                // 这一帧是可见且被遮住时画的，已经进入屏幕表面；下一帧开头露出。
                self.settings_stage = Stage::Reveal(hwnd);
                ctx.request_repaint();
            }
            _ => {}
        }
        if close {
            self.settings = None;
            self.settings_focused = false;
            self.settings_stage = Stage::New;
            ctx.send_viewport_cmd_to(settings_id(), ViewportCommand::Visible(false));
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    /// 分离窗口继续使用同一个面板对象，保留输入、选中项和插件会话。
    fn detached_viewport(&mut self, ctx: &Context) {
        let Some(hosted) = &mut self.panel else {
            self.detached_focused = false;
            return;
        };
        if !hosted.detached {
            self.detached_focused = false;
            return;
        }
        if let Stage::Reveal(hwnd) = self.panel_stage {
            self.panel_stage = Stage::Placed;
            dwm_flag(hwnd, DWMWA_CLOAK, false);
            ctx.send_viewport_cmd_to(panel_id(), ViewportCommand::Focus);
        }
        let mut transition = PanelAction::Keep;
        let theme = self.cfg.theme;
        let title = format!("{} · KeyHelm", hosted.panel.title());
        let mut viewport = ViewportBuilder::default()
            .with_title(title.as_str())
            .with_inner_size([530.0, 405.0])
            .with_min_inner_size([340.0, 230.0]);
        let mut fresh = matches!(self.panel_stage, Stage::New);
        let mut created = HWND::default();
        if fresh {
            viewport = viewport
                .with_position(centered_position(530.0, 405.0))
                .with_active(false)
                .with_visible(false);
        }
        self.detached_focused = ctx.show_viewport_immediate(
            panel_id(),
            viewport,
            |root, _| {
                if fresh {
                    fresh = false;
                    created = child_window(&title);
                    dwm_flag(created, DWMWA_TRANSITIONS_FORCEDISABLED, true);
                    dwm_flag(created, DWMWA_CLOAK, true);
                }
                if hosted.caption_theme != Some(theme) {
                    hosted.caption_theme = Some(theme);
                    root.send_viewport_cmd(ViewportCommand::SetTheme(if theme.is_dark() {
                        egui::SystemTheme::Dark
                    } else {
                        egui::SystemTheme::Light
                    }));
                }
                if root.input(|input| input.viewport().close_requested()) {
                    transition = PanelAction::Close;
                }
                if transition == PanelAction::Keep {
                    egui::CentralPanel::default().show(root, |ui| {
                        transition = draw_panel(ui, &mut hosted.panel, true, self.cfg.is_en());
                    });
                }
                root.input(|input| input.focused)
            },
        );
        match transition {
            PanelAction::Close => {
                self.panel = None;
                self.detached_focused = false;
                self.panel_stage = Stage::New;
                ctx.send_viewport_cmd_to(panel_id(), ViewportCommand::Visible(false));
                ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            PanelAction::Move => {
                hosted.detached = false;
                self.detached_focused = false;
                self.panel_stage = Stage::New;
                ctx.send_viewport_cmd_to(panel_id(), ViewportCommand::Visible(false));
                let previous = self
                    .launcher
                    .as_ref()
                    .map_or(0, |launcher| launcher.previous);
                self.open_launcher(ctx, previous);
            }
            PanelAction::Keep => match self.panel_stage {
                Stage::New => {
                    self.panel_stage = Stage::Cloaked(created);
                    ctx.send_viewport_cmd_to(panel_id(), ViewportCommand::Visible(true));
                    ctx.request_repaint();
                }
                Stage::Cloaked(hwnd) => {
                    self.panel_stage = Stage::Reveal(hwnd);
                    ctx.request_repaint();
                }
                _ => {}
            },
        }
    }
}

/// 初始化一套宿主控件密度，独立窗口沿用根视口的样式。
fn desktop_style(ctx: &Context, theme: Theme) {
    ctx.set_theme(if theme.is_dark() {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    ctx.set_visuals(app_visuals(theme));
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 24.0;
    });
}

/// 优先用 Windows 自带界面字体，保留 egui 和系统字体回退。
fn desktop_fonts(ctx: &Context) {
    let Some(root) = std::env::var_os("WINDIR") else {
        return;
    };
    let path = std::path::PathBuf::from(root)
        .join("Fonts")
        .join("segoeui.ttf");
    let Ok(data) = std::fs::read(path) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    let name = "Segoe UI".to_owned();
    fonts
        .font_data
        .insert(name.clone(), Arc::new(egui::FontData::from_owned(data)));
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, name);
    ctx.set_fonts(fonts);
}

impl eframe::App for Desktop {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.stopping {
            return;
        }
        self.requests(ctx);
        if !self.stopping && ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.close_launcher(ctx, true);
        }
        self.close_when_idle(ctx);
        #[cfg(test)]
        self.test_publish();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.stopping {
            return;
        }
        let ctx = ui.ctx().clone();
        if self.root_reveal {
            // 上一帧是在可见、被遮住的状态下画完并交换到屏幕表面的，现在露出才是完整内容。
            self.root_reveal = false;
            dwm_flag(root_window(), DWMWA_CLOAK, false);
            self.root_seen_focus = false;
            self.focus_retry = Some(Instant::now() + FOCUS_RETRY);
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint_after(FOCUS_RETRY);
        }
        let focused = self.root_visible && ui.input(|input| input.focused);
        if self.root_visible {
            if focused {
                self.root_seen_focus = true;
                self.focus_retry = None;
            } else if let Some(due) = self.focus_retry {
                if let Some(delay) = due.checked_duration_since(Instant::now()) {
                    ctx.request_repaint_after(delay);
                } else {
                    self.focus_retry = None;
                    if let Some(launcher) = &self.launcher {
                        retry_focus(launcher.previous);
                    }
                }
            } else if self.root_seen_focus {
                self.close_launcher(&ctx, false);
            }
        }

        let drawn = ctx.input(|input| input.raw.screen_rect.map(|rect| rect.size()));
        if self.root_visible || self.launcher_pending {
            let mut action = Action::Keep;
            let mut panel_action = PanelAction::Keep;
            // 内嵌面板沿用带内边距的面板底；启动器自己画输入栏和结果区，外面不留边距。
            let hosted = self.panel.as_mut().filter(|hosted| !hosted.detached);
            let response = egui::Frame::NONE.show(ui, |ui| match hosted {
                Some(hosted) => {
                    panel_action = egui::Frame::central_panel(ui.style())
                        .show(ui, |ui| {
                            draw_panel(ui, &mut hosted.panel, false, self.cfg.is_en())
                        })
                        .inner;
                }
                None => {
                    if let Some(launcher) = &mut self.launcher {
                        action = launcher.ui(ui, &self.cfg, &self.injected);
                    }
                }
            });
            let size = egui::vec2(
                self.root_size.x,
                (response.response.rect.height() + 1.0).clamp(ROOT_MIN.y, 485.0),
            );
            if (size - self.root_size).length() > 2.0 {
                self.root_size = size;
                self.sizing = Some(size);
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                // 高度的最小值和最大值都钉在内容高度：上下边和四角怎么拖都拖不动，只能拖左右改宽度。
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(ROOT_MIN.x, size.y)));
                ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(egui::vec2(ROOT_MAX_WIDTH, size.y)));
            }
            self.apply_action(&ctx, action);
            match panel_action {
                PanelAction::Move => {
                    if let Some(hosted) = &mut self.panel {
                        hosted.detached = true;
                        hosted.caption_theme = None;
                    }
                    self.panel_stage = Stage::New;
                    self.launcher_pending = false;
                    self.hide_root(&ctx);
                }
                PanelAction::Close => {
                    self.panel = None;
                    if let Some(launcher) = &mut self.launcher {
                        launcher.focus();
                    }
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
                PanelAction::Keep => {}
            }
            if self.launcher_pending {
                // 先让窗口可见（被遮住）再画。隐藏状态下画的帧不进屏幕表面，直接露出会先显示白板。
                let warm = self.root_visible;
                self.show_root_cloaked(&ctx);
                self.pending_frames += 1;
                // 至少要有一帧是在可见时画的，并且窗口已经是我们定下的尺寸；下一帧开头露出。
                let settled = drawn.is_some_and(|size| (size - self.root_size).length() <= 1.5);
                if (warm && settled) || self.pending_frames >= 6 {
                    self.launcher_pending = false;
                    self.root_reveal = true;
                }
                ctx.request_repaint();
            }
        }

        if self.root_visible && !self.launcher_pending {
            self.track_root_size(drawn);
            if let Some((direction, cursor)) = root_grip(drawn, ui) {
                ctx.output_mut(|output| output.cursor_icon = cursor);
                if ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary)) {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
                }
            }
        }

        self.settings_viewport(&ctx);
        self.detached_viewport(&ctx);
        // eframe 画完首帧会无条件显示根视口。不该显示时在同一帧末尾立刻收回，屏幕上就不会出现空白的根窗口。
        if !self.root_visible {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        if self.launcher_pending {
            ctx.request_repaint();
        }
        TOOLS_FOCUSED.store(
            focused || self.settings_focused || self.detached_focused,
            Relaxed,
        );
        // 输入框是否可用 Leader 只看系统前台和宿主有没有被面板占着；焦点事件可能晚到或漏掉，不以它为准。
        EDITOR_ACTIVE.store(
            self.root_visible
                && self.panel.as_ref().is_none_or(|panel| panel.detached)
                && self.launcher.is_some(),
            Relaxed,
        );
        self.close_when_idle(&ctx);
        #[cfg(test)]
        self.test_publish();
    }

    /// 钩子匹配到的启动器快捷键在这里变成 egui 的按键事件，同一帧就能被启动器消费。
    fn raw_input_hook(&mut self, _ctx: &Context, raw_input: &mut egui::RawInput) {
        self.injected.clear();
        if raw_input.viewport_id != ViewportId::ROOT || self.launcher.is_none() {
            let _ = take_launcher_keys();
            return;
        }
        for steps in take_launcher_keys() {
            launcher_events(&steps, &mut raw_input.events, &mut self.injected);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelAction {
    Keep,
    Move,
    Close,
}

/// 面板外框及关闭/分离行为对所有插件一致。
fn draw_panel(ui: &mut egui::Ui, panel: &mut Panel, detached: bool, en: bool) -> PanelAction {
    let mut action = PanelAction::Keep;
    let outcome = panel.ui(ui, |ui, title| {
        ui.horizontal(|ui| {
            if ui
                .button(tr(
                    en,
                    if detached { "关闭" } else { "返回" },
                    if detached { "Close" } else { "Back" },
                ))
                .clicked()
            {
                action = PanelAction::Close;
            }
            ui.strong(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(tr(
                        en,
                        if detached {
                            "移回启动器"
                        } else {
                            "分离窗口"
                        },
                        if detached {
                            "Return to launcher"
                        } else {
                            "Detach window"
                        },
                    ))
                    .clicked()
                {
                    action = PanelAction::Move;
                }
            });
        });
        ui.separator();
    });
    if matches!(outcome, PanelOutcome::Close)
        || (!panel.ime_busy()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)))
    {
        action = PanelAction::Close;
    }
    action
}

fn settings_id() -> ViewportId {
    ViewportId::from_hash_of("keyhelm-settings")
}

/// 把给定逻辑尺寸的窗口放在当前前台窗口所在显示器的工作区中心，避免 Windows 默认级联偏移。
fn centered_position(width: f32, height: f32) -> egui::Pos2 {
    let foreground = unsafe { GetForegroundWindow() };
    let mut rect = RECT::default();
    let point = if unsafe { GetWindowRect(foreground, &mut rect) }.is_ok() {
        crate::util::Pt::new((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
    } else {
        crate::util::cursor_pos().unwrap_or_default()
    };
    let work = crate::util::monitor_work(point);
    let dpi = if foreground.is_invalid() {
        96
    } else {
        unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(foreground) }.max(96)
    };
    let scale = dpi as f32 / 96.0;
    egui::pos2(
        (work.l as f32 + (work.w() as f32 - width * scale) / 2.0) / scale,
        (work.t as f32 + (work.h() as f32 - height * scale) / 2.0) / scale,
    )
}

/// 根窗口的初始尺寸：宽度用用户拖出来的，没有就用默认值；高度随后由界面按内容收紧。
fn root_inner_size() -> egui::Vec2 {
    let width = LAUNCHER_WIDTH.lock().unwrap().unwrap_or(ROOT_WIDTH);
    egui::vec2(width, 70.0)
}

/// 鼠标停在根窗口左右边缘 `ROOT_GRIP` 逻辑像素以内时给出缩放方向和光标。
/// 上下边不缩放：高度只跟内容走，拉高了只会多出一块空白。
fn root_grip(
    size: Option<egui::Vec2>,
    ui: &egui::Ui,
) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size?);
    grip_direction(rect, ui.input(|input| input.pointer.latest_pos())?)
}

fn grip_direction(
    rect: egui::Rect,
    pointer: egui::Pos2,
) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    if !rect.contains(pointer) {
        return None;
    }
    if pointer.x - rect.left() < ROOT_GRIP {
        Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal))
    } else if rect.right() - pointer.x < ROOT_GRIP {
        Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal))
    } else {
        None
    }
}

fn root_window() -> HWND {
    HWND(ROOT_HWND.load(Relaxed) as *mut _)
}

#[cfg(test)]
mod tests {
    use super::{ROOT_GRIP, grip_direction, launcher_events};
    use crate::keys;
    use egui::{Event, Key, Modifiers};

    #[test]
    fn mapped_steps_become_egui_keys_and_text() {
        let steps = keys::parse_action("End shift+Home x", false).unwrap();
        let mut events = Vec::new();
        let mut pressed = Vec::new();
        launcher_events(&steps, &mut events, &mut pressed);
        assert_eq!(pressed, [Key::End, Key::Home, Key::X]);
        let downs: Vec<_> = events.iter().filter_map(|event| match event {
            Event::Key { key, modifiers, pressed: true, .. } => Some((*key, *modifiers)),
            _ => None,
        }).collect();
        assert_eq!(downs, [
            (Key::End, Modifiers::NONE),
            (Key::Home, Modifiers::SHIFT),
            (Key::X, Modifiers::NONE),
        ]);
        // 每个按下都有配对的抬起；字符另外给一条文字输入，修饰键按着时不给。
        let ups = events.iter().filter(|event| matches!(event, Event::Key { pressed: false, .. })).count();
        assert_eq!(ups, 3);
        assert_eq!(events.iter().filter(|event| matches!(event, Event::Text(_))).count(), 1);
        assert!(events.contains(&Event::Text("x".into())));
    }

    #[test]
    fn ctrl_and_alt_combinations_carry_their_modifiers_without_text() {
        let steps = keys::parse_action("Ctrl+Right Alt+1", false).unwrap();
        let mut events = Vec::new();
        let mut pressed = Vec::new();
        launcher_events(&steps, &mut events, &mut pressed);
        let downs: Vec<_> = events.iter().filter_map(|event| match event {
            Event::Key { key, modifiers, pressed: true, .. } => Some((*key, *modifiers)),
            _ => None,
        }).collect();
        // egui-winit 在 Windows 上把 Ctrl 同时记为 command。
        assert_eq!(downs, [
            (Key::ArrowRight, Modifiers { ctrl: true, command: true, ..Modifiers::NONE }),
            (Key::Num1, Modifiers::ALT),
        ]);
        assert!(!events.iter().any(|event| matches!(event, Event::Text(_))));
    }

    fn rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(530.0, 70.0))
    }

    #[test]
    fn left_and_right_edges_resize_the_width() {
        let rect = rect();
        let west = Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal));
        let east = Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal));
        assert_eq!(grip_direction(rect, egui::pos2(1.0, 35.0)), west);
        assert_eq!(grip_direction(rect, egui::pos2(529.0, 35.0)), east);
        // 四个角落在左右边带上，同样只调宽度。
        assert_eq!(grip_direction(rect, egui::pos2(2.0, 2.0)), west);
        assert_eq!(grip_direction(rect, egui::pos2(4.0, 68.0)), west);
        assert_eq!(grip_direction(rect, egui::pos2(528.0, 2.0)), east);
        assert_eq!(grip_direction(rect, egui::pos2(528.0, 68.0)), east);
    }

    #[test]
    fn height_is_never_resized_by_dragging() {
        let rect = rect();
        // 上边、下边和中间都不给缩放，高度只跟内容走。
        assert_eq!(grip_direction(rect, egui::pos2(200.0, 0.5)), None);
        assert_eq!(grip_direction(rect, egui::pos2(200.0, 69.5)), None);
        assert_eq!(grip_direction(rect, egui::pos2(ROOT_GRIP + 0.5, 35.0)), None);
        assert_eq!(grip_direction(rect, egui::pos2(30.0, 35.0)), None);
        // 窗口外的点不归我们管。
        assert_eq!(grip_direction(rect, egui::pos2(535.0, 35.0)), None);
        assert_eq!(grip_direction(rect, egui::pos2(200.0, -1.0)), None);
    }
}

/// 设置一个 DWM 布尔属性。`DWMWA_CLOAK` 遮住窗口：窗口保持可见并照常合成，只是不显示，
/// 画好后取消遮蔽就直接出现完整内容。`DWMWA_TRANSITIONS_FORCEDISABLED` 关掉系统的打开动画。
fn dwm_flag(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: bool) {
    if hwnd.is_invalid() {
        return;
    }
    let value = BOOL::from(value);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attribute,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

/// 找到本线程刚创建的子视口窗口。egui 不提供子视口的句柄，标题在本机是唯一的。
fn child_window(title: &str) -> HWND {
    let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe { FindWindowW(None, PCWSTR::from_raw(wide.as_ptr())) }.unwrap_or_default()
}

fn panel_id() -> ViewportId {
    ViewportId::from_hash_of("keyhelm-detached-panel")
}

/// 恢复执行命令之前的系统目标窗口。失效的窗口句柄直接丢弃。
fn restore_foreground(previous: isize) {
    let previous = HWND(previous as *mut _);
    unsafe {
        if IsWindow(Some(previous)).as_bool() {
            let _ = SetForegroundWindow(previous);
        }
    }
}

/// 少数窗口在热键抬起时会拒绝正常激活。原应用仍在前台时只借用一次输入队列。
fn retry_focus(previous: isize) {
    let hwnd = HWND(ROOT_HWND.load(Relaxed) as *mut _);
    let previous = HWND(previous as *mut _);
    unsafe {
        if hwnd.is_invalid() || previous.is_invalid() || GetForegroundWindow() != previous {
            return;
        }
        if SetForegroundWindow(hwnd).as_bool() || GetForegroundWindow() != previous {
            return;
        }
        let caller = GetCurrentThreadId();
        let owner = GetWindowThreadProcessId(previous, None);
        if owner == 0 || owner == caller {
            return;
        }
        if SendMessageTimeoutW(
            previous,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            FOCUS_RETRY.as_millis() as u32,
            None,
        )
        .0 == 0
            || GetForegroundWindow() != previous
        {
            return;
        }
        if AttachThreadInput(caller, owner, true).as_bool() {
            if GetForegroundWindow() == previous {
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = AttachThreadInput(caller, owner, false);
        }
    }
}

/// 诊断命令渲染当前的 egui 设置，窗口隐藏且不注入输入。
#[cfg(feature = "diagnostics")]
pub(crate) fn settings_screenshot(path: &std::path::Path) -> Result<String, String> {
    use std::path::PathBuf;

    type ResultSlot = Arc<Mutex<Option<Result<String, String>>>>;

    struct Shot {
        settings: SettingsUi,
        started: Instant,
        path: Option<PathBuf>,
        result: ResultSlot,
    }

    impl eframe::App for Shot {
        fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
            if self.result.lock().unwrap().is_some()
                || self.started.elapsed() >= Duration::from_secs(5)
            {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else if self.path.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                self.settings.ui(ui);
            });
            if let Some(path) = self.path.take() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                capture_png(ui.ctx().clone(), path, self.result.clone());
                ui.ctx().request_repaint_after(Duration::from_secs(5));
            }
        }
    }

    let cfg = Config::load();
    let path = path.to_owned();
    let result = Arc::new(Mutex::new(None));
    let output = result.clone();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([900.0, 620.0])
            .with_active(false)
            .with_visible(false),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "KeyHelm settings preview",
        options,
        Box::new(move |creation| {
            let ctx = &creation.egui_ctx;
            desktop_fonts(ctx);
            desktop_style(ctx, cfg.theme);
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            Ok(Box::new(Shot {
                settings: SettingsUi::new(cfg),
                started: Instant::now(),
                path: Some(path),
                result: output,
            }))
        }),
    )
    .map_err(|error| error.to_string())?;
    let saved = result.lock().unwrap().take();
    saved.unwrap_or_else(|| Err("settings screenshot timed out".into()))
}

/// 把下一帧读成 PNG 写到磁盘。隐藏的窗口照样能读帧缓冲。
#[cfg(feature = "diagnostics")]
fn capture_png(
    ctx: Context,
    path: std::path::PathBuf,
    result: Arc<Mutex<Option<Result<String, String>>>>,
) {
    let wake = ctx.clone();
    ctx.request_screenshot(move |image| {
        let pixels: Vec<u32> = image
            .pixels()
            .iter()
            .map(|color| u32::from_be_bytes([color.a(), color.r(), color.g(), color.b()]))
            .collect();
        let [width, height] = image.resolution();
        let save = crate::gfx::write_png(&path, width as i32, height as i32, &pixels)
            .map(|()| path.display().to_string())
            .map_err(|error| error.to_string());
        *result.lock().unwrap() = Some(save);
        wake.request_repaint();
    });
}

/// 诊断命令：按给定宽度渲染启动器，高度照常贴合内容；窗口隐藏且不注入输入。
#[cfg(feature = "diagnostics")]
pub(crate) fn launcher_screenshot(
    path: &std::path::Path,
    width: Option<f32>,
    rows: usize,
) -> Result<String, String> {
    use std::path::PathBuf;

    struct Shot {
        cfg: Config,
        launcher: Launcher,
        width: f32,
        started: Instant,
        path: Option<PathBuf>,
        result: Arc<Mutex<Option<Result<String, String>>>>,
    }

    impl eframe::App for Shot {
        fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
            if self.result.lock().unwrap().is_some()
                || self.started.elapsed() >= Duration::from_secs(5)
            {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else if self.path.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let response = egui::Frame::NONE.show(ui, |ui| {
                let _ = self.launcher.ui(ui, &self.cfg, &[]);
            });
            let drawn = ui.input(|input| input.raw.screen_rect.map(|rect| rect.size()));
            // 和常驻时一样先按内容收紧窗口，窗口到位后再截。
            let want = egui::vec2(
                self.width,
                (response.response.rect.height() + 1.0).clamp(ROOT_MIN.y, 485.0),
            );
            let ready = drawn.is_some_and(|size| (size - want).length() <= 1.0);
            if !ready {
                ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(want));
            }
            if ready {
                if let Some(path) = self.path.take() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                    capture_png(ui.ctx().clone(), path, self.result.clone());
                }
                ui.ctx().request_repaint_after(Duration::from_secs(5));
            }
        }
    }

    let mut cfg = Config::default();
    if let Some(user) = Config::read_existing() {
        cfg.theme = user.theme;
        cfg.lang = user.lang.clone();
    }
    let path = path.to_owned();
    let result = Arc::new(Mutex::new(None));
    let output = result.clone();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([width.unwrap_or(ROOT_WIDTH), ROOT_MIN.y])
            .with_active(false)
            .with_visible(false),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "KeyHelm launcher preview",
        options,
        Box::new(move |creation| {
            let ctx = &creation.egui_ctx;
            desktop_fonts(ctx);
            desktop_style(ctx, cfg.theme);
            let mut launcher = Launcher::new(&cfg, 0, ctx);
            launcher.debug_fill(rows, cfg.is_en());
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            Ok(Box::new(Shot {
                cfg,
                launcher,
                width: width.unwrap_or(ROOT_WIDTH),
                started: Instant::now(),
                path: Some(path),
                result: output,
            }))
        }),
    )
    .map_err(|error| error.to_string())?;
    let saved = result.lock().unwrap().take();
    saved.unwrap_or_else(|| Err("launcher screenshot timed out".into()))
}
