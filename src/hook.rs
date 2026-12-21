//! 低级键盘钩子 (主线程). 回调里只做查表和状态机; 扫描、绘制、注入都在别的线程上.
//!
//! 触发键 (默认右 Win, 设置里可以换): 单独点一下 (按下再抬起, 中间没按别的键) 进入 / 退出 hints 模式.
//!
//! 移动键 (默认也是右 Win): 按住不放 + 其他键是移动层 (WASD 移动指针, q/e/x 点击, z/c 滚轮, Shift+z/c 横向滚轮,
//! r 拖拽, t 拽窗口); 按住 + 本层不认识的键: 有快捷键映射的走映射 (win+c), 否则还原成普通的"移动键 + 别的键"组合键.
//! 两个键设成同一个键时它两样都做; 分开时, 单点一下移动键还是它原来的功能 (右 Win 是开始菜单).
//!
//! hints 模式里的键 (和 Fluent Search 的屏幕搜索一致): 数字 1-6 先选动作 (左键/双击/选中文本/右键/悬停/中键),
//! 再输标签; 按住 Ctrl 是右键, Shift 是双击; 在标签模式里单点 Alt 切换保持打开，按住 Alt 可临时保持; 方向键挪标签;
//! Tab 在"控件" (读无障碍树) 和"屏幕文字" (屏幕文字识别) 两种检测之间切换, 后一种只补前一种漏掉的.
//! 触发键和移动键分开时, hints 模式里按住移动键也能用移动层.
//!
//! 不在模式里的时候, 每个按键先过一遍快捷键映射 (remap.rs): Leader 键按着再按别的键, 发预设的一串按键.
//!
//! 托盘菜单开着、设置窗口在前台、或者在录制按键: 这时的按键是给它们的, 一律放行.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use windows::Win32::UI::WindowsAndMessaging::*;
use crate::activation_keys::{ActivationKeys, Bindings};
use crate::app::{Shared, View, WM_QUIT_REQ, WM_RENDER, WM_SCAN, WM_SCAN_DONE};
use crate::commands::WindowCommand;
use crate::config::Config;
use crate::input::{self, Action, Cmd, KeyBatch, KeyEvent, MAGIC};
use crate::keys;
use crate::logic::{chip, Mods, Step};
use crate::plugins::remap::{Decision, Remap, Target};
use crate::plugins::screen_search::{self, logic::{Detector, Hint, Picker}, ScanKind, ScanOutcome};
use crate::plugins::grid;
#[cfg(test)]
use crate::plugins::mouse;
use crate::run::Invocation;
use crate::util::{self, Hw, Rect, vk};
use crate::{desktop_ui, tray};

/// 保持打开时, 操作之后隔多久刷新标签 (等界面响应完).
const REFRESH_MS: u32 = 250;
/// 钩子只投递命令，由主线程消息循环执行窗口操作。
const WM_RUN_COMMAND: u32 = WM_APP + 6;
const WM_RELOAD_PLUGINS: u32 = WM_APP + 7;
const WM_RECORD_SETTINGS: u32 = WM_APP + 9;

/// 录制结果由 egui 线程轮询。关闭或离开设置时释放对象即取消。
pub(crate) struct SettingsRecording {
    receiver: Receiver<Option<(u16, u16)>>,
    active: Arc<AtomicBool>,
}

impl SettingsRecording {
    /// 查询一次录制；按下单键录制时用 Esc 取消并返回 None。
    pub(crate) fn try_result(&self) -> Result<Option<(u16, u16)>, TryRecvError> {
        self.receiver.try_recv()
    }
}

impl Drop for SettingsRecording {
    fn drop(&mut self) {
        self.active.store(false, Relaxed);
    }
}

/// 系统窗口消息只负责唤醒钩子线程，跨线程数据保存在进程内。
struct RecordingRequest {
    chord: bool,
    leader: Option<u16>,
    reply: Sender<Option<(u16, u16)>>,
    active: Arc<AtomicBool>,
}

static RECORDING_REQUEST: Mutex<Option<RecordingRequest>> = Mutex::new(None);

#[derive(Default)]
enum LaunchGesture {
    #[default]
    Idle,
    Prefix,
    Tap,
    Main(u16),
    Released,
    Blocked,
}

#[derive(Debug, PartialEq, Eq)]
enum LaunchKey {
    Pass,
    Capture,
    Open,
}

impl LaunchGesture {
    /// 一次组合因其他按键或模式而取消，待修饰键松完再识别下一次。
    fn block(&mut self, mods: u16) {
        *self = if mods == 0 { Self::Idle } else { Self::Blocked };
    }

    /// 纯修饰键组合单独按下并全部松开时触发。中途有其他键就取消。
    fn key(&mut self, chord: keys::Chord, key: u16, mods: u16, up: bool, repeat: bool) -> LaunchKey {
        if up {
            if matches!(self, Self::Main(main) if *main == key) {
                *self = Self::Released;
            }
            if matches!(self, Self::Prefix) && keys::mod_bit(key).is_some() {
                self.block(mods);
            }
            if mods == 0 && !matches!(self, Self::Main(_)) {
                let state = std::mem::take(self);
                if matches!(state, Self::Released | Self::Tap) {
                    return LaunchKey::Open;
                }
            }
            return LaunchKey::Pass;
        }
        if repeat || matches!(self, Self::Blocked) {
            return LaunchKey::Pass;
        }
        let required = keys::launcher_mods(chord);
        let classes = keys::mod_classes(mods);
        let want = keys::mod_classes(required);
        let sided = required & keys::SIDE_MODS;
        let exact = classes == want && mods & sided == sided && mods.count_ones() == required.count_ones();
        let modifier = keys::mod_bit(key).is_some();
        if keys::mod_bit(chord.key).is_none() {
            if matches!(self, Self::Main(_) | Self::Released) {
                self.block(mods);
            } else if keys::norm(key) == chord.key && exact {
                *self = Self::Main(key);
                return LaunchKey::Capture;
            }
        } else if !modifier || classes & !want != 0 || mods.count_ones() > required.count_ones() || matches!(self, Self::Tap) {
            self.block(mods);
        } else if exact {
            // AltGr 在部分布局会表现为左 Ctrl + 右 Alt。显式录制右 Alt 仍可使用。
            let altgr = keys::trigger_mod(vk::LCONTROL as u16) | keys::trigger_mod(vk::RMENU as u16);
            if mods == altgr && required & u16::from(keys::ALT) != 0 {
                self.block(mods);
            } else {
                *self = Self::Tap;
            }
        } else if matches!(self, Self::Idle) {
            *self = Self::Prefix;
        }
        LaunchKey::Pass
    }
}

enum Mode {
    Hints(Picker),
    Grid(grid::Session),
}

/// 扫描期间如何处理覆盖层。
enum ScanDisplay {
    Loading,
    KeepFrame,
    Refresh,
}

/// 录制按键时，接下来的实体按键交给设置会话。
#[derive(Clone, Copy)]
struct Rec {
    /// 真: 支持组合键并允许录制 Esc; 假: 录一个键, Esc 取消.
    chord: bool,
    leader: Option<u16>,
    /// 最后按下的前缀键, 以及它按下时其他已按住的前缀.
    candidate: Option<(usize, u16)>,
}

/// 区分本次录制的按键和上次结束后仍未抬起的按键.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RecKey {
    Free,
    Recording,
    AwaitingRelease,
}

/// 从按下到抬起固定按键的放行策略, 即便期间松了修饰键或更改设置.
struct RunKey {
    code: usize,
    pass: bool,
    on_release: Option<Invocation>,
}

struct HookState {
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    mode: Option<Mode>,
    /// 物理上还按着的键, 用来识别自动重复.
    held: [bool; 256],
    /// 模式里被我们吞掉"按下"的键, 对应的"抬起"也要吞, 否则应用会收到孤立的抬起.
    swallowed: [bool; 256],
    activation: ActivationKeys,
    /// 鼠标层、映射、标签分别跟踪自己已消费的按下，保留原有连发行为。
    layer_owned: [bool; 256],
    remap_owned: [bool; 256],
    hint_owned: [bool; 256],
    /// hints 模式里单点 Alt 开关"保持打开" (按住 Alt + 标签也照常生效).
    alt_down: bool,
    alt_other: bool,
    mods: Mods,
    /// 物理按下的修饰键，区分左右并包含 Win。
    key_mods: u16,
    /// 放行或排队补发的修饰键意图，用于识别需要屏蔽菜单的 Win。
    vis: u16,
    /// 本次按下已用作快捷键的 Win，松开时需要屏蔽开始菜单。
    mask_win_up: u16,
    launch_gesture: LaunchGesture,
    cfg: Arc<Config>,
    remap: Remap,
    launcher_remap: bool,
    editor_table: crate::plugins::remap::Table,
    /// Leader 首次按下的原始键；需要补发时保留其扫描码。
    leader_down: Option<KeyEvent>,
    run_keys: Vec<RunKey>,
    /// hints 模式用哪种检测.
    detector: Detector,
    /// 读无障碍树那一种检测贴出来的标签. 屏幕文字那一种在它们的基础上只补漏掉的.
    base: Arc<Vec<Hint>>,
    /// 钩子线程那个只收消息的窗口, 定时器挂在它上面.
    ctrl: HWND,
    rec: Option<Rec>,
    settings_recording: Option<RecordingRequest>,
    /// 录制时吞掉按下的键, 之后的自动重复和抬起也归这次录制处理.
    rec_held: [RecKey; 256],
}

thread_local! {
    static HK: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let msg = wp.0 as u32;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let is_key = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN || up;
        if is_key && k.dwExtraInfo != MAGIC {
            let swallow = HK.with(|h| match h.borrow_mut().as_mut() {
                Some(s) => s.on_key_event(KeyEvent {
                    vk: k.vkCode as u16,
                    scan: k.scanCode as u16,
                    extended: k.flags.contains(LLKHF_EXTENDED),
                    up,
                }),
                None => false,
            });
            if swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SCAN_DONE => {
            with_state(|s| {
                if !s.shared.screen_scan_cancelled(wp.0) {
                    s.scan_done();
                }
            });
            LRESULT(0)
        }
        WM_TIMER if wp.0 == 999 => {
            LRESULT(0)
        }
        WM_TIMER if wp.0 == 1 => {
            // 保持打开: 操作之后界面已经响应完, 现在刷新标签
            let _ = KillTimer(Some(hwnd), 1);
            post_scan();
            LRESULT(0)
        }
        WM_RUN_COMMAND => {
            if let Some(command) = WindowCommand::from_message(wp.0) {
                if let Some(cfg) = with_state(|s| s.cfg.clone()) {
                    command.execute(&cfg);
                }
            }
            LRESULT(0)
        }
        WM_RELOAD_PLUGINS => {
            reload_config();
            LRESULT(0)
        }
        WM_RECORD_SETTINGS => {
            let request = RECORDING_REQUEST.lock().unwrap().take();
            if let Some(request) = request.filter(|request| request.active.load(Relaxed)) {
                with_state(|state| {
                    state.finish_recording();
                    state.rec = Some(Rec {
                        chord: request.chord,
                        leader: request.leader,
                        candidate: None,
                    });
                    state.settings_recording = Some(request);
                });
            }
            LRESULT(0)
        }
        WM_QUIT_REQ => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn post_scan() {
    with_state(|s| s.post_scan());
}

/// 钩子线程上跑 `f`. 钩子还没装上 (或者已经拆了) 就什么都不做, 返回 None.
fn with_state<T>(f: impl FnOnce(&mut HookState) -> T) -> Option<T> {
    HK.with(|h| match h.borrow_mut().as_mut() {
        Some(s) => Some(f(s)),
        None => None,
    })
}

impl HookState {
    fn new(shared: Arc<Shared>, tx: Sender<Cmd>) -> HookState {
        let cfg = shared.cfg.lock().unwrap().clone();
        let remap = Remap::with_plugin(cfg.leader, cfg.leader_wait, cfg.plugins.remap_enabled());
        shared.mouse.configure(cfg.plugins.mouse_enabled(), cfg.speed, &tx);
        HookState {
            shared,
            tx,
            mode: None,
            held: [false; 256],
            swallowed: [false; 256],
            activation: ActivationKeys::new(&cfg),
            layer_owned: [false; 256],
            remap_owned: [false; 256],
            hint_owned: [false; 256],
            alt_down: false,
            alt_other: false,
            mods: Mods::default(),
            key_mods: 0,
            vis: 0,
            mask_win_up: 0,
            launch_gesture: LaunchGesture::default(),
            editor_table: editor_table(&cfg),
            cfg,
            remap,
            launcher_remap: false,
            leader_down: None,
            run_keys: Vec::new(),
            detector: Detector::Window,
            base: Arc::default(),
            ctrl: HWND::default(),
            rec: None,
            settings_recording: None,
            rec_held: [RecKey::Free; 256],
        }
    }

    /// 换一份设置. leader 没变的话保留映射状态机的状态, 免得正按着的 leader 被打断.
    fn apply(&mut self, cfg: Arc<Config>) {
        let grid_changed = self.grid_enabled() != cfg.plugins.mode_enabled(keys::Builtin::Grid);
        let remap_changed = self.cfg.remap_changed(&cfg);
        self.shared.mouse.configure(cfg.plugins.mouse_enabled(), cfg.speed, &self.tx);
        let bindings = Bindings::from_config(&cfg);
        let binding_changed = self.activation.bindings != bindings;
        if binding_changed {
            self.launch_gesture.block(self.key_mods);
        }
        if self.activation.bindings.mouse != bindings.mouse {
            self.shared.mouse.stop_motion(&self.tx);
            Self::retire_keys(&mut self.layer_owned, &mut self.swallowed);
        }
        for press in self.activation.reconfigure(bindings).into_iter().flatten() {
            self.swallowed[usize::from(press.key.vk)] = true;
            if press.injected {
                self.release_activation(press.key.released());
            }
        }
        if remap_changed {
            self.keep_leader_release();
            Self::retire_keys(&mut self.remap_owned, &mut self.swallowed);
            for key in &mut self.run_keys {
                key.on_release = None;
            }
            self.remap = Remap::with_plugin(cfg.leader, cfg.leader_wait, cfg.plugins.remap_enabled());
            self.editor_table = editor_table(&cfg);
        } else if binding_changed && self.remap.owned_leader().is_some_and(|key| bindings.contains(key)) {
            // 新入口刚好是按住的旧 Leader，等它松开再接管。
            self.keep_leader_release();
            self.remap.reset();
        }
        if cfg.launcher != self.cfg.launcher {
            self.launch_gesture.block(self.key_mods);
        }
        self.cfg = cfg;
        if self.activation.bindings.screen.is_none() && matches!(self.mode, Some(Mode::Hints(_))) {
            self.exit();
        }
        if grid_changed {
            self.remap.cancel_double_tap();
            if !self.grid_enabled() && matches!(self.mode, Some(Mode::Grid(_))) {
                // 已拦截的按键仍由 swallowed 收尾，避免把孤立的抬起交给其他程序。
                self.exit();
            } else if matches!(self.mode, Some(Mode::Hints(_))) && !self.switching_picker() {
                self.render();
            }
        }
    }

    /// 让纯逻辑测试使用没有扫描码的虚拟键。
    #[cfg(test)]
    fn on_key(&mut self, code: usize, up: bool) -> bool {
        self.on_key_event(KeyEvent::virtual_key(code as u16, up))
    }

    /// 返回 true 表示这个原始按键由钩子接管。
    fn on_key_event(&mut self, event: KeyEvent) -> bool {
        let code = usize::from(event.vk);
        let up = event.up;
        if code >= 256 {
            return false;
        }
        // 窗口已关闭、失焦或取消录制时，下一键照常交给前台应用。
        if self.settings_recording.as_ref().is_some_and(|request| !request.active.load(Relaxed)) {
            self.finish_recording();
        }
        let repeat = !up && self.held[code];
        self.held[code] = !up;

        // F24 留作自测的探针键: 记下到达时刻, 不放行.
        #[cfg(any(test, feature = "diagnostics"))]
        if code == vk::F24 && !self.activation.bindings.contains(code as u16) {
            self.launch_gesture.block(self.key_mods);
            if !up {
                self.shared.f24_ns.store(self.shared.now_ns(), Relaxed);
            }
            return true;
        }

        let bit = keys::trigger_mod(code as u16);
        if bit != 0 {
            self.key_mods = if up { self.key_mods & !bit } else { self.key_mods | bit };
            // 移动层等功能仍读通用状态。放开一侧时，另一侧仍可能按着。
            let mods = keys::mod_classes(self.key_mods);
            self.mods.shift = mods & keys::SHIFT != 0;
            self.mods.ctrl = mods & keys::CTRL != 0;
            self.mods.alt = mods & keys::ALT != 0;
        }

        // 触发键 / 移动键按着的时候按了别的键: 这次就不算"点一下"
        if !up {
            self.activation.note_press(code as u16);
            if self.alt_down && !matches!(code, vk::MENU | vk::LMENU | vk::RMENU) {
                self.alt_other = true;
            }
        }

        let swallow = self.launcher_key(code, up, repeat) || self.dispatch_event(event, repeat);
        let mask_win_up = up && self.mask_win_up & bit != 0;
        if up {
            self.mask_win_up &= !bit;
        }
        if swallow {
            return true;
        }
        // 后续放行的按下、连发或抬起不能越过还在等待补发的组合键。
        if (mask_win_up || self.shared.keyboard.pending()) && self.queue_keys(if mask_win_up {
            KeyBatch::masked_win(event)
        } else {
            KeyBatch::new([event])
        }) {
            return true;
        }
        self.note_visible(event);
        self.shared.keyboard.note_delivered(event);
        false
    }

    /// 设置窗口也可唤出启动器，录制按键和模式内的应急退出优先。
    fn launcher_key(&mut self, code: usize, up: bool, repeat: bool) -> bool {
        let Some(chord) = self.cfg.launcher else { return false };
        if self.mode.is_some() || self.activation.any_held() || self.remap.leader_held() ||
            self.rec.is_some() || self.rec_held[code] != RecKey::Free || tray::paused() ||
            desktop_ui::launcher_open()
        {
            self.launch_gesture.block(self.key_mods);
            return false;
        }
        if !up && !repeat && keys::mod_bit(chord.key).is_some() && keys::mod_bit(code as u16).is_some() &&
            self.held.iter().enumerate().any(|(key, &held)| held && keys::mod_bit(key as u16).is_none())
        {
            self.launch_gesture.block(self.key_mods);
            return false;
        }
        match self.launch_gesture.key(chord, code as u16, self.key_mods, up, repeat) {
            LaunchKey::Pass => false,
            LaunchKey::Open => {
                unsafe { let _ = PostMessageW(Some(self.ctrl), WM_RUN_COMMAND, WPARAM(WindowCommand::OpenLauncher as usize), LPARAM(0)); }
                false
            }
            LaunchKey::Capture => {
                self.swallowed[code] = true;
                true
            }
        }
    }

    /// 测试录制状态机时跳过外层的物理键跟踪。
    #[cfg(test)]
    fn dispatch(&mut self, code: usize, up: bool, repeat: bool) -> bool {
        self.dispatch_event(KeyEvent::virtual_key(code as u16, up), repeat)
    }

    fn dispatch_event(&mut self, event: KeyEvent, repeat: bool) -> bool {
        let code = usize::from(event.vk);
        let up = event.up;
        if let Some(i) = self.run_keys.iter().position(|key| key.code == code) {
            if up {
                let key = self.run_keys.swap_remove(i);
                if let Some(invocation) = key.on_release {
                    if self.shared.keyboard.pending() {
                        let batch = KeyBatch::new([event]);
                        if let Some(invocation) = self.shared.keyboard.queue_then_run(&self.tx, batch, invocation) {
                            invocation.submit();
                        } else {
                            self.note_visible(event);
                            return true;
                        }
                    } else {
                        invocation.submit();
                    }
                }
                return !key.pass;
            }
            return !self.run_keys[i].pass;
        }
        if self.rec_held[code] != RecKey::Free {
            if up {
                let _ = self.record_release(code);
            }
            return true;
        }
        // 选中目标后模式可能已经结束，长按和抬起仍属于刚才的命令。
        if self.swallowed[code] {
            if up {
                self.swallowed[code] = false;
            }
            return true;
        }
        if self.activation.owns(code as u16) {
            if up {
                self.finish_activation(event);
            }
            return true;
        }
        if self.layer_owned[code] {
            if up {
                self.layer_owned[code] = false;
            }
            if self.activation.mouse_held()
                && (up || (Self::accepts_shortcuts() && !(self.mods.ctrl && self.mods.alt)))
            {
                self.shared.mouse.key(&self.tx, code, up, repeat, self.mods.shift);
            }
            return true;
        }
        if self.remap_owned[code] && up {
            self.remap_owned[code] = false;
            return true;
        }
        if self.rec.is_some() {
            // 录制开始前已按住的键保持放行, 只录制新的按下事件.
            if up || repeat {
                return false;
            }
            let _ = self.record_press(code);
            return true;
        }
        let launcher_editor = desktop_ui::editor_active() && !tray::paused() && self.mode.is_none();
        if self.launcher_remap != launcher_editor {
            self.launcher_remap = launcher_editor;
            let releasing_leader = up && self.remap.owned_leader() == Some(event.vk);
            self.keep_leader_release();
            Self::retire_keys(&mut self.remap_owned, &mut self.swallowed);
            self.remap.reset();
            self.leader_down = None;
            if releasing_leader || self.swallowed[code] {
                if up { self.swallowed[code] = false; }
                return true;
            }
        }
        if launcher_editor {
            return self.on_editor_key(event, repeat);
        }
        if !Self::accepts_shortcuts() {
            if self.hint_owned[code] {
                if up {
                    self.hint_owned[code] = false;
                    self.alt_down = false;
                }
                return true;
            }
            if self.remap.owned_leader() == Some(code as u16) {
                if up {
                    self.remap.reset();
                }
                return true;
            }
            return self.remap_owned[code];
        }
        let activation = self.activation.bindings.contains(code as u16);
        // 应急通道始终可用，并停止正在持续移动的鼠标。
        if self.mods.ctrl && self.mods.alt {
            let owned = self.hint_owned[code] || self.remap.owned_leader() == Some(code as u16);
            // 若用户把 Ctrl 或 Alt 设为入口键，应急组合仍需收到完整的按下和抬起。
            let key = [self.activation.screen_key(), self.activation.mouse_key()]
                .into_iter().flatten()
                .find(|&key| keys::mod_bit(key).is_some_and(|bit| bit & (keys::CTRL | keys::ALT) != 0));
            let owned = owned || self.remap_owned[code];
            let replayed = key.is_some_and(|vk| self.replay_prefix(vk, (!owned).then_some(event)));
            if self.activation.mouse_held() {
                self.stop_mouse_layer();
            }
            if self.mode.is_some() {
                self.exit();
            }
            if owned && up {
                self.swallowed[code] = false;
                self.remap.reset();
            }
            return owned || replayed;
        }
        if activation && !self.hint_owned[code] {
            if up || repeat {
                return self.remap_owned[code];
            }
            self.activation.begin(event);
            return true;
        }
        if self.mode.is_some() {
            // 独立移动键在标签模式中仍然可以操作鼠标。
            if self.activation.bindings.screen != self.activation.bindings.mouse
                && self.activation.mouse_held() && self.shared.mouse.is_layer_key(code)
            {
                return self.on_layer_key(event, repeat);
            }
            if matches!(self.mode, Some(Mode::Hints(_))) {
                // 单点 Alt 开关"保持打开"; 按住 Alt + 标签也照常生效
                if matches!(code, vk::MENU | vk::LMENU | vk::RMENU) {
                    if (up || repeat) && !self.hint_owned[code] {
                        return false;
                    }
                    self.hint_owned[code] = !up;
                    if !up {
                        if !repeat {
                            self.alt_down = true;
                            // 有组合键按着时，松开 Alt 不算单点。
                            self.alt_other = keys::mod_classes(self.key_mods) & !keys::ALT != 0 || self.activation.any_held();
                        }
                    } else {
                        let tap = self.alt_down && !self.alt_other;
                        self.alt_down = false;
                        if tap && !self.switching_picker() {
                            if let Some(Mode::Hints(p)) = self.mode.as_mut() {
                                if !p.inputs_only {
                                    p.toggle_keep();
                                }
                            }
                            self.render();
                        }
                    }
                    return true;
                }
                // 标签模式里 leader 映射照常有效 (如 Space+hjkl 挪动标签)
                if self.cfg.plugins.remap_enabled()
                    && (Some(code as u16) == self.cfg.leader || self.remap.leader_held())
                {
                    match self.map_decision(code, up, repeat) {
                        Decision::Map(i) => {
                            let arrow = self.cfg.table.maps.get(i).and_then(|m| match &m.target {
                                Target::Steps(steps) => match steps.as_slice() {
                                    [keys::Step::Key { mods: 0 | keys::SHIFT, vk }]
                                    if matches!(*vk as usize, vk::LEFT | vk::RIGHT | vk::UP | vk::DOWN) =>
                                        Some(*vk as usize),
                                    _ => None,
                                },
                                _ => None,
                            });
                            if let Some(dir) = arrow {
                                self.on_view_key(dir, false);
                                return true;
                            }
                            return self.fire_map(i);
                        }
                        Decision::Mode { mode, fire } => return self.mode_key(code, mode, fire),
                        Decision::Swallow | Decision::PendingMap | Decision::Leader => return true,
                        Decision::Pass | Decision::LeaderThenPass | Decision::Run { .. } => {
                            if Some(code as u16) == self.cfg.leader {
                                return true;
                            }
                        }
                    }
                }
            }
            // Tab 和方向键允许按住自动重复
            if self.hint_owned[code] {
                self.hint_owned[code] = !up;
                self.on_view_key(code, up);
                return true;
            }
            if !up && !repeat && self.on_view_key(code, false) {
                self.hint_owned[code] = true;
                return true;
            }
            if repeat {
                return true;
            }
            return self.on_mode_key(code, up);
        }
        if self.activation.mouse_held() {
            // 移动键 (两用时是触发键) 按着时的别的键: 有快捷键映射的先走映射 (比如 win+c).
            // Leader 键不算, 照常过去 (Win+Space 换输入法之类); 其余的键, 是移动层的就用, 不是就还原成组合键.
            if self.cfg.leader != Some(code as u16) {
                match self.map_decision(code, up, repeat) {
                    Decision::Map(i) => return self.fire_map(i),
                    Decision::Mode { mode, fire } => return self.mode_key(code, mode, fire),
                    Decision::Run { index, fire } => return self.run_key(code, index, fire),
                    Decision::PendingMap => return true,
                    _ => {}
                }
            }
            return self.on_layer_key(event, repeat);
        }
        if self.on_map_key(event, repeat) || self.remap_owned[code] {
            return true;
        }
        if !up && !repeat {
            return self.replay_activation_prefix(self.activation.screen_key(), event);
        }
        false
    }

    /// 录制新的按下事件. 普通键立刻完成, 前缀键先等另一个主键或自己的抬起.
    fn record_press(&mut self, code: usize) -> Option<(usize, u16)> {
        let rec = self.rec.as_mut()?;
        let mut mods = 0;
        if rec.chord {
            for (key, held) in self.rec_held.iter().enumerate() {
                if *held == RecKey::Recording {
                    // 已配置的 Leader 用专用位, 即便该键本身也是修饰键.
                    mods |= if Some(key as u16) == rec.leader { keys::REC_LEADER } else { keys::trigger_mod(key as u16) };
                }
            }
        }
        self.rec_held[code] = RecKey::Recording;
        if rec.chord && (Some(code as u16) == rec.leader || keys::mod_bit(code as u16).is_some()) {
            rec.candidate = Some((code, mods));
            return None;
        }
        let key = if !rec.chord && code == vk::ESC { usize::MAX } else { code };
        self.recorded(key, mods)
    }

    /// 候选主键抬起时用它按下时的前缀. 单独按 Leader 仍继续等待下一组按键.
    fn record_release(&mut self, code: usize) -> Option<(usize, u16)> {
        let held = std::mem::replace(&mut self.rec_held[code], RecKey::Free);
        if held != RecKey::Recording {
            return None;
        }
        let rec = self.rec.as_mut()?;
        let (key, mods) = rec.candidate?;
        if key != code {
            return None;
        }
        rec.candidate = None;
        if mods == 0 && Some(key as u16) == rec.leader {
            return None;
        }
        self.recorded(key, mods)
    }

    /// 将 egui 的录制结果交给对应的窗口会话。
    fn recorded(&mut self, key: usize, mods: u16) -> Option<(usize, u16)> {
        if let Some(request) = self.settings_recording.take() {
            let result = u16::try_from(key).ok().map(|key| (key, mods));
            let _ = request.reply.send(result);
        }
        self.finish_recording();
        Some((key, mods))
    }

    /// 完成或取消录制后, 仍持续吞掉已拦截按键的重复和抬起.
    fn finish_recording(&mut self) {
        self.rec = None;
        self.settings_recording = None;
        for held in &mut self.rec_held {
            if *held == RecKey::Recording {
                *held = RecKey::AwaitingRelease;
            }
        }
    }

    /// 快捷键映射 (不在任何模式里的时候).
    fn on_map_key(&mut self, event: KeyEvent, repeat: bool) -> bool {
        let code = usize::from(event.vk);
        let up = event.up;
        let d = self.map_decision(code, up, repeat);
        if !up && !repeat && self.remap.owned_leader() == Some(event.vk) {
            self.leader_down = Some(event);
        }
        match d {
            Decision::Pass => false,
            Decision::Swallow | Decision::PendingMap => true,
            // 普通打字时必须让补发的 Leader 排在紧随其后的主键之前。
            Decision::Leader | Decision::LeaderThenPass => {
                let down = self.leader_down.take().filter(|key| self.cfg.leader == Some(key.vk))
                    .or_else(|| self.cfg.leader.map(|vk| KeyEvent::virtual_key(vk, false)));
                if d == Decision::LeaderThenPass {
                    return down.is_some_and(|down| self.queue_keys(KeyBatch::new([down, down.released(), event])));
                }
                if let Some(down) = down {
                    self.queue_keys(KeyBatch::new([down, event]));
                }
                true
            }
            Decision::Map(i) => self.fire_map(i),
            Decision::Mode { mode, fire } => self.mode_key(code, mode, fire),
            Decision::Run { index, fire } => self.run_key(code, index, fire),
        }
    }

    /// 启动器输入框只应用文字编辑键序列，文件、插件和屏幕动作留给正常快捷键入口。
    fn on_editor_key(&mut self, event: KeyEvent, repeat: bool) -> bool {
        if self.editor_table.maps.is_empty() { return false; }
        let code = usize::from(event.vk);
        let owner = self.remap.owned_leader();
        if repeat && owner != Some(event.vk) && !self.remap_owned[code] { return false; }
        let decision = self.remap.on_editor_event(&self.editor_table, event.vk, event.up,
            self.key_mods, repeat, || self.shared.now_ns() / 1_000_000);
        if !event.up && !repeat && self.remap.owned_leader() == Some(event.vk) {
            self.leader_down = Some(event);
        }
        match decision {
            Decision::Swallow | Decision::PendingMap => {
                if !event.up && self.cfg.leader != Some(event.vk) { self.remap_owned[code] = true; }
                true
            }
            Decision::Leader | Decision::LeaderThenPass => {
                let Some(down) = self.leader_down.take() else { return false; };
                if matches!(decision, Decision::Leader) {
                    self.queue_keys(KeyBatch::new([down, event]))
                } else {
                    self.queue_keys(KeyBatch::new([down, down.released(), event]))
                }
            }
            Decision::Map(index) => {
                let Target::Steps(steps) = &self.editor_table.maps[index].target else { return false; };
                if !event.up && self.cfg.leader != Some(event.vk) { self.remap_owned[code] = true; }
                desktop_ui::launcher_keys(steps.clone());
                true
            }
            _ => false,
        }
    }

    /// 按住只执行一次. 放行时等到释放主键才启动, 让前台应用先收到按下事件.
    fn run_key(&mut self, code: usize, index: usize, fire: bool) -> bool {
        let mapping = &self.cfg.table.maps[index];
        let invocation = fire.then(|| self.submit_binding(mapping)).flatten();
        self.run_keys.push(RunKey { code, pass: mapping.pass, on_release: invocation });
        !mapping.pass
    }

    /// 放行原键时保留匹配时的进程参数，并在按键抬起后按输入队列顺序提交。
    fn submit_binding(&self, mapping: &crate::plugins::remap::Mapping) -> Option<Invocation> {
        let foreground = unsafe { GetForegroundWindow() }.0 as isize;
        let run = match &mapping.target {
            Target::Command(id) if crate::commands::is_user_id(id) => self.cfg.user_command(id)?.run.clone(),
            Target::Command(id) => {
                crate::commands::submit(id.clone(), self.shared.clone(), foreground);
                return None;
            }
            Target::Plugin(command) => {
                command.clone().submit(self.shared.clone(), foreground);
                return None;
            }
            Target::Run(run) => run.clone(),
            Target::Steps(_) => return None,
        };
        let invocation = Invocation { run, foreground };
        if mapping.pass {
            Some(invocation)
        } else {
            invocation.submit();
            None
        }
    }

    /// 问映射状态机: 这个按键对应哪条映射.
    fn map_decision(&mut self, code: usize, up: bool, repeat: bool) -> Decision {
        let owned_leader = self.remap.owned_leader() == Some(code as u16);
        if (self.cfg.table.maps.is_empty() && !self.cfg.plugins.remap_enabled())
            || (repeat && !owned_leader && !self.remap_owned[code]) {
            return Decision::Pass;
        }
        let decision = self.remap.on_event(
            &self.cfg.table, code as u16, up, self.key_mods, repeat,
            || self.shared.now_ns() / 1_000_000,
        );
        if !up && self.remap.owned_leader() != Some(code as u16)
            && matches!(decision, Decision::Map(_) | Decision::PendingMap)
        {
            self.remap_owned[code] = true;
        }
        decision
    }

    /// 发出第 `i` 条映射的动作. 吞掉这个键.
    fn fire_map(&mut self, i: usize) -> bool {
        if let Some(Target::Steps(steps)) = self.cfg.table.maps.get(i).map(|m| &m.target) {
            self.mask_win_up |= self.vis & self.key_mods & input::WIN_MODS;
            let _ = self.tx.send(Cmd::Act(Action::Seq(steps.clone())));
        }
        true
    }

    /// 在模式切换前登记已消费的主键和 Leader，确保按下和抬起成对处理。
    fn mode_key(&mut self, code: usize, mode: keys::Builtin, fire: bool) -> bool {
        self.swallowed[code] = true;
        if fire {
            match mode {
                keys::Builtin::Hints => {
                    self.keep_leader_release();
                    self.enter_hints();
                }
                keys::Builtin::Grid => self.enter_grid(),
            }
        }
        true
    }

    /// 模式切换会重置映射状态，把吞掉的 Leader 抬起交给公共按键跟踪。
    fn keep_leader_release(&mut self) {
        if let Some(leader) = self.remap.owned_leader() {
            let code = usize::from(leader);
            self.swallowed[code] |= self.held[code];
        }
    }

    /// 将旧模式仍按着的键移交给宿主，直到对应的物理抬起。
    fn retire_keys(owned: &mut [bool; 256], swallowed: &mut [bool; 256]) {
        for (was_owned, swallow) in owned.iter_mut().zip(swallowed) {
            *swallow |= std::mem::take(was_owned);
        }
    }

    /// 只动显示、不动状态的键: Tab 换检测方式, 方向键挪标签. 只在 hints 模式有效.
    /// 返回 true 表示这个键是这里的 (按下抬起都吞掉).
    fn on_view_key(&mut self, code: usize, up: bool) -> bool {
        let hints = matches!(&self.mode, Some(Mode::Hints(_)));
        match code {
            vk::TAB => {
                if hints && !up {
                    if matches!(&self.mode, Some(Mode::Hints(p)) if p.inputs_only) {
                        self.start_picker(false, ScanDisplay::KeepFrame);
                    } else {
                        self.detector = self.detector.next();
                        if self.switching_picker() {
                            self.restart(ScanDisplay::KeepFrame);
                        } else {
                            self.restart(ScanDisplay::Refresh);
                        }
                    }
                }
                hints
            }
            vk::LEFT | vk::RIGHT | vk::UP | vk::DOWN => {
                if hints && !up && !self.switching_picker() {
                    let step = if self.mods.shift { 24 } else { 6 };
                    let (dx, dy) = match code {
                        vk::LEFT => (-step, 0),
                        vk::RIGHT => (step, 0),
                        vk::UP => (0, -step),
                        _ => (0, step),
                    };
                    if let Some(Mode::Hints(p)) = self.mode.as_mut() {
                        p.nudge(dx, dy);
                    }
                    self.render();
                }
                hints
            }
            _ => false,
        }
    }

    /// 搜索框、设置或托盘占用键盘时，只结清已有按键。
    fn accepts_shortcuts() -> bool {
        !tray::paused() && !desktop_ui::foreground() && !desktop_ui::launcher_open()
    }

    /// 松开时按下的角色已固定，配置变更不能在半次手势中增加功能。
    fn finish_activation(&mut self, event: KeyEvent) {
        let Some(press) = self.activation.finish(event.vk) else { return };
        if press.roles.mouse {
            self.stop_mouse_layer();
        }
        if press.injected {
            self.release_activation(event);
            return;
        }
        if press.other || !Self::accepts_shortcuts() || self.rec.is_some() {
            return;
        }
        if press.roles.screen {
            if self.mode.is_some() {
                self.exit();
            } else {
                self.enter_hints();
            }
        } else if press.roles.mouse && self.mode.is_none() {
            self.queue_keys(KeyBatch::new([press.key, event]));
        }
    }

    /// 停止连续移动，并将旧层按键限制为只消费重复和抬起。
    fn stop_mouse_layer(&mut self) {
        self.shared.mouse.stop_motion(&self.tx);
        Self::retire_keys(&mut self.layer_owned, &mut self.swallowed);
    }

    /// 释放已补发的入口键，参与过映射的 Win 继续屏蔽开始菜单。
    fn release_activation(&mut self, event: KeyEvent) {
        let mask = self.mask_win_up & keys::trigger_mod(event.vk) != 0;
        self.queue_keys(if mask { KeyBatch::masked_win(event) } else { KeyBatch::new([event]) });
    }

    /// 钩子仅记录转发意图，输入线程按系统实际接收数量更新送达状态。
    fn note_visible(&mut self, event: KeyEvent) {
        let bit = keys::trigger_mod(event.vk);
        self.vis = if event.up { self.vis & !bit } else { self.vis | bit };
    }

    fn queue_keys(&mut self, batch: KeyBatch) -> bool {
        if !self.shared.keyboard.queue(&self.tx, batch) {
            return false;
        }
        for &event in batch.events() {
            self.note_visible(event);
        }
        true
    }

    /// 移动层处理字母键。未匹配的组合交还给系统，并补发被暂扣的移动键。
    fn on_layer_key(&mut self, event: KeyEvent, repeat: bool) -> bool {
        let code = usize::from(event.vk);
        if event.up || repeat {
            return self.remap_owned[code];
        }
        if self.shared.mouse.key(&self.tx, code, false, false, self.mods.shift) {
            self.layer_owned[code] = true;
            return true;
        }
        self.replay_activation_prefix(self.activation.mouse_key(), event)
    }

    /// 恢复原组合键。移动键本身是 Ctrl 或 Alt 时也需要补发。
    fn replay_activation_prefix(&mut self, key: Option<u16>, event: KeyEvent) -> bool {
        let Some(key) = key else { return false };
        let other_mods = keys::mod_classes(self.key_mods & !keys::trigger_mod(key));
        if other_mods & (keys::CTRL | keys::ALT) != 0 {
            return false;
        }
        self.replay_prefix(key, Some(event))
    }

    /// 把暂扣的前缀和触发放行的当前键放入同一批；当前键已由模式消费时只补发前缀。
    fn replay_prefix(&mut self, vk: u16, current: Option<KeyEvent>) -> bool {
        let mut queued = None;
        self.activation.replay(vk, |prefix| {
            let batch = current.map_or_else(|| KeyBatch::new([prefix]), |key| KeyBatch::new([prefix, key]));
            if self.shared.keyboard.queue(&self.tx, batch) {
                queued = Some(batch);
            }
            queued.is_some()
        });
        let Some(batch) = queued else { return false };
        for &key in batch.events() {
            self.note_visible(key);
        }
        true
    }

    fn on_mode_key(&mut self, code: usize, up: bool) -> bool {
        if up {
            return false;
        }
        self.swallowed[code] = true;
        if util::is_modifier(code) {
            return true;
        }
        if let Some(Mode::Hints(p)) = &self.mode {
            match code as u8 {
                b'G' => {
                    if self.grid_enabled() {
                        self.to_grid();
                    }
                    return true;
                }
                b'I' => {
                    if !p.inputs_only {
                        self.start_picker(true, ScanDisplay::KeepFrame);
                    }
                    return true;
                }
                _ => {}
            }
        }
        // 切换期间显示的是上一帧，避免旧标签被当成新模式的选择。
        if code != vk::ESC && self.switching_picker() {
            return true;
        }
        let step = match self.mode.as_mut().expect("mode active") {
            // 只有在本次标签模式里按下的 Alt 才是临时保持手势。
            Mode::Hints(p) => p.feed(code as u32, Mods { alt: self.alt_down, ..self.mods }),
            Mode::Grid(grid) => grid.feed(code as u32, self.mods),
        };
        self.finish(step, code)
    }

    fn finish(&mut self, step: Step, code: usize) -> bool {
        match step {
            Step::Stay => {
                self.render();
                true
            }
            Step::Do(a) => {
                let _ = self.tx.send(Cmd::Act(Action::Act(a)));
                // 保持打开: 过一会儿重新扫描, 标签跟着界面变
                let again = match self.mode.as_mut() {
                    Some(Mode::Hints(p)) => p.take_refresh(),
                    _ => false,
                };
                if again {
                    unsafe {
                        let _ = SetTimer(Some(self.ctrl), 1, REFRESH_MS, None);
                    }
                }
                self.render();
                true
            }
            Step::Go(a) => {
                self.exit();
                let _ = self.tx.send(Cmd::Act(Action::Act(a)));
                true
            }
            Step::Exit => {
                self.exit();
                true
            }
            Step::Pass => {
                self.swallowed[code] = false;
                self.exit();
                false
            }
        }
    }

    fn show(&self, view: View) {
        *self.shared.view.lock().unwrap() = view;
        let ui = self.shared.ui_hwnd.load(Relaxed);
        if ui > 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(ui as *mut c_void)), WM_RENDER, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn exit(&mut self) {
        if let Some(Mode::Grid(grid)) = self.mode.take() {
            if grid.holding() {
                let _ = self.tx.send(Cmd::Act(Action::ReleaseLeftButton));
            }
        }
        Self::retire_keys(&mut self.hint_owned, &mut self.swallowed);
        self.alt_down = false;
        self.alt_other = false;
        self.keep_leader_release();
        self.remap.reset();
        self.cancel_scan();
        self.show(View::Empty);
    }

    /// 释放屏幕扫描的状态，使已排队的回调无法覆盖切换后的画面。
    fn cancel_scan(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.ctrl), 1);
        }
        // 读无障碍树那一次的标签也不留
        self.base = Arc::default();
        // 已排队的扫描不再执行，正在扫描的结果也不再发布。
        self.shared.cancel_screen_scan();
    }

    fn render(&self) {
        let view = match &self.mode {
            None => View::Empty,
            Some(Mode::Hints(p)) => {
                let s = p.snap(self.grid_enabled());
                // 提示条第二格: 现在用的是哪种检测
                let mut chips = s.chips;
                let at = chips.len().min(1);
                let en = self.cfg.is_en();
                let tab = if p.inputs_only {
                    keys::tr(en, "返回控件", "Back to controls").to_string()
                } else {
                    let name = self.detector.name(en);
                    if en { format!("View: {name}") } else { format!("检测: {name}") }
                };
                chips.insert(at, chip("Tab", tab));
                View::Hints {
                    area: if p.inputs_only && s.hints.is_empty() { Rect::default() } else { self.target_area() },
                    shift: s.shift,
                    hints: s.hints,
                    active: Arc::new(s.active),
                    chips: Arc::new(chips),
                }
            }
            Some(Mode::Grid(grid)) => {
                let s = grid.snap();
                View::Grid { rect: s.rect, holding: s.holding, chips: Arc::new(s.chips) }
            }
        };
        self.show(view);
    }

    fn set_anchor(&self) {
        let target = Hw(self.shared.target.load(Relaxed)).get();
        let center = util::window_rect(target)
            .map(|r| r.center())
            .or_else(util::cursor_pos)
            .unwrap_or_default();
        *self.shared.anchor.lock().unwrap() = util::monitor_work(center);
    }

    /// 目标窗口在屏幕上的范围. 取不到或者已经不在屏幕上, 就退回指针所在屏幕的工作区.
    fn target_area(&self) -> Rect {
        screen_search::target_area(Hw(self.shared.target.load(Relaxed)).get())
    }

    fn enter_hints(&mut self) {
        self.enter_hints_at(unsafe { GetForegroundWindow() });
    }

    /// 从启动器调用时使用唤出之前的目标窗口。
    fn enter_hints_at(&mut self, target: HWND) {
        if self.activation.bindings.screen.is_none() {
            return;
        }
        self.keep_leader_release();
        self.remap.reset();
        self.shared.target.store(if target.is_invalid() { 0 } else { target.0 as isize }, Relaxed);
        self.set_anchor();
        self.start_picker(false, ScanDisplay::Loading);
    }

    /// 切换标签类型时沿用前台目标窗口，清除旧标签和已输入的前缀。
    fn start_picker(&mut self, inputs_only: bool, display: ScanDisplay) {
        unsafe {
            let _ = KillTimer(Some(self.ctrl), 1);
        }
        self.alt_down = false;
        self.alt_other = false;
        self.detector = Detector::Window;
        self.base = Arc::default();
        let mut p = Picker::new();
        p.en = self.cfg.is_en();
        p.inputs_only = inputs_only;
        self.mode = Some(Mode::Hints(p));
        self.restart(display);
    }

    /// 当前画面还在显示上一批标签，扫描完成后才能选新标签。
    fn switching_picker(&self) -> bool {
        matches!(*self.shared.view.lock().unwrap(), View::Loading { keep_frame: true, .. })
    }

    /// 直接进网格 (快捷键映射里的 {keyhelm:grid}).
    fn enter_grid(&mut self) {
        self.enter_grid_at(unsafe { GetForegroundWindow() });
    }

    fn enter_grid_at(&mut self, target: HWND) {
        self.shared.target.store(if target.is_invalid() { 0 } else { target.0 as isize }, Relaxed);
        self.set_anchor();
        self.to_grid();
    }

    /// 按当前的检测方式重新扫描目标窗口。
    fn restart(&mut self, display: ScanDisplay) {
        match display {
            ScanDisplay::Loading | ScanDisplay::KeepFrame => self.show(View::Loading {
                text: keys::tr(self.cfg.is_en(), "正在读取界面元素…  (Esc 取消)", "Reading the screen…  (Esc to cancel)").to_string(),
                keep_frame: matches!(display, ScanDisplay::KeepFrame),
            }),
            // 旧标签先留着，只把提示条上的检测方式换掉。
            ScanDisplay::Refresh => self.render(),
        }
        self.post_scan();
    }

    /// 叫界面线程扫描.
    fn post_scan(&self) {
        // KillTimer 不撤回已经入队的 WM_TIMER，退出后不能再刷新。
        let Some(Mode::Hints(picker)) = &self.mode else { return };
        let kind = match self.detector {
            Detector::Window => ScanKind::Controls { inputs_only: picker.inputs_only },
            Detector::Image => ScanKind::Image { base: Arc::clone(&self.base) },
        };
        let scan_id = self.shared.begin_screen_scan(kind);
        let ui = self.shared.ui_hwnd.load(Relaxed);
        if ui > 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(ui as *mut c_void)), WM_SCAN, WPARAM(scan_id), LPARAM(0));
            }
        }
    }

    fn to_grid(&mut self) {
        if !self.grid_enabled() {
            // OCR 也没有找到目标时结束扫描，不停留在加载提示上。
            self.exit();
            return;
        }
        self.keep_leader_release();
        self.remap.reset();
        Self::retire_keys(&mut self.hint_owned, &mut self.swallowed);
        self.alt_down = false;
        self.alt_other = false;
        self.cancel_scan();
        let target = Hw(self.shared.target.load(Relaxed)).get();
        let center = util::window_rect(target)
            .map(|r| r.center())
            .or_else(util::cursor_pos)
            .unwrap_or_default();
        let grid = grid::Session::new(util::monitor_work(center), self.cfg.is_en());
        self.mode = Some(Mode::Grid(grid));
        self.render();
    }

    /// 所有进入网格的路径共享同一个插件开关。
    fn grid_enabled(&self) -> bool {
        self.cfg.plugins.mode_enabled(keys::Builtin::Grid)
    }

    /// 取出当前扫描结果，由屏幕搜索插件更新标签，并处理插件请求的模式切换。
    fn scan_done(&mut self) {
        if self.activation.bindings.screen.is_none() || !matches!(self.mode, Some(Mode::Hints(_))) {
            return;
        }
        let display = if self.switching_picker() { ScanDisplay::KeepFrame } else { ScanDisplay::Loading };
        let Some(Mode::Hints(picker)) = &mut self.mode else { return };
        let outcome = if self.detector == Detector::Image {
            let out = self.shared.ocr.lock().unwrap().take();
            out.map(|out| screen_search::apply_image(picker, &self.base, out))
        } else {
            let out = self.shared.scan.lock().unwrap().take();
            out.map(|out| screen_search::apply_controls(picker, &mut self.base, out))
        };
        match outcome {
            Some(ScanOutcome::Render) => self.render(),
            Some(ScanOutcome::RetryImage) => {
                self.detector = Detector::Image;
                self.restart(display);
            }
            Some(ScanOutcome::RestoreControls) => {
                self.detector = Detector::Window;
                self.render();
            }
            Some(ScanOutcome::Grid) => self.to_grid(),
            None => {}
        }
    }

}

/// 复用主映射的解析结果，将输入框规则限制为纯键盘操作。
fn editor_table(cfg: &Config) -> crate::plugins::remap::Table {
    let maps = cfg.table.maps.iter().filter(|mapping|
        matches!(&mapping.target, Target::Steps(steps) if steps.iter().all(|step|
            matches!(step, keys::Step::Key { .. })))).cloned().collect();
    crate::plugins::remap::Table { maps }
}

pub struct Installed {
    hook: HHOOK,
    ctrl: HWND,
}

/// 装上钩子. 必须在之后会跑消息循环的那个线程上调用.
pub fn install(shared: Arc<Shared>, tx: Sender<Cmd>) -> windows::core::Result<Installed> {
    unsafe {
        let inst = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(ctrl_proc),
            hInstance: inst,
            lpszClassName: w!("KeyHelm_ctrl"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ctrl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("KeyHelm_ctrl"),
            w!("KeyHelm_ctrl"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(inst),
            None,
        )?;
        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), Some(inst), 0) {
            Ok(hook) => hook,
            Err(error) => {
                // 失败时不向线程状态发布输入发送端，退出时输入线程就不会卡在等待消息。
                let _ = DestroyWindow(ctrl);
                return Err(error);
            }
        };
        shared.ctrl_hwnd.store(ctrl.0 as isize, Relaxed);
        HK.with(|h| *h.borrow_mut() = Some(HookState::new(shared, tx)));
        with_state(|s| {
            s.ctrl = ctrl;
            let cfg = s.shared.cfg.lock().unwrap().clone();
            s.apply(cfg);
        });
        Ok(Installed { hook, ctrl })
    }
}

pub fn uninstall(inst: Installed) {
    with_state(|s| {
        if s.mode.is_some() {
            s.exit();
        }
        for press in s.activation.reconfigure(Bindings { screen: None, mouse: None }).into_iter().flatten() {
            if press.injected {
                s.release_activation(press.key.released());
            }
        }
    });
    HK.with(|h| *h.borrow_mut() = None);
    unsafe {
        let _ = UnhookWindowsHookEx(inst.hook);
        let _ = DestroyWindow(inst.ctrl);
    }
}

/// 命令结果和快捷键复用同一个会话入口。
pub(crate) fn launch_mode(mode: keys::Builtin, target: HWND) {
    with_state(|state| {
        if !state.cfg.plugins.mode_enabled(mode) { return; }
        if state.mode.is_some() { state.exit(); }
        let target = if unsafe { IsWindow(Some(target)) }.as_bool() { target } else { HWND::default() };
        match mode {
            keys::Builtin::Grid => state.enter_grid_at(target),
            keys::Builtin::Hints => state.enter_hints_at(target),
        }
    });
}

/// 启动器消费回车或 Esc 后，拦住仍按着的同一个键，避免关闭后重复键落到别的应用。
pub fn swallow_launcher_key_until_up(code: usize) {
    with_state(|s| {
        if s.held.get(code).copied().unwrap_or(false) {
            s.swallowed[code] = true;
        }
    });
}

/// 常驻模式: 装钩子和托盘, 跑消息循环, 直到托盘菜单里点了"退出"、收到 `--quit` 或窗口被关.
pub fn run(shared: Arc<Shared>, tx: Sender<Cmd>, startup: Option<WindowCommand>) -> windows::core::Result<()> {
    let inst = install(shared, tx)?;
    let tray = tray::Tray::create();
    // 启动提示和随后收到的双击请求共用窗口命令，在托盘创建后执行。
    if let Some(command) = startup {
        unsafe { let _ = PostMessageW(Some(inst.ctrl), WM_RUN_COMMAND, WPARAM(command as usize), LPARAM(0)); }
    }
    let mut msg = MSG::default();
    let result = unsafe {
        loop {
            let status = GetMessageW(&mut msg, None, 0, 0).0;
            if status == -1 { break Err(windows::core::Error::from_thread()); }
            if status == 0 {
                break Ok(());
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    };
    desktop_ui::shutdown();
    drop(tray);
    uninstall(inst);
    result
}

/// 让正在运行的实例退出. 返回是否找到了它.
pub fn request_quit() -> windows::core::Result<bool> {
    message(WM_QUIT_REQ, WPARAM(0))
}

/// 让正在运行的实例打开设置窗口. 返回是否找到了它.
pub fn request_settings() -> windows::core::Result<bool> {
    message(WM_RUN_COMMAND, WPARAM(WindowCommand::OpenSettings as usize))
}

/// 双击 EXE 时由现有实例显示通知，不抢前台焦点。
pub fn request_running_notice() -> windows::core::Result<bool> {
    message(WM_RUN_COMMAND, WPARAM(WindowCommand::NotifyRunning as usize))
}

/// 安装后台线程通知主线程刷新，设置窗口即使已经关闭也能生效。
pub(crate) fn request_reload_plugins() {
    let _ = message(WM_RELOAD_PLUGINS, WPARAM(0));
}

fn message(msg: u32, param: WPARAM) -> windows::core::Result<bool> {
    unsafe {
        match FindWindowExW(Some(HWND_MESSAGE), None, w!("KeyHelm_ctrl"), PCWSTR::null()) {
            Ok(h) => {
                if msg == WM_RUN_COMMAND && param.0 == WindowCommand::OpenSettings as usize {
                    // 显式打开设置的进程把前台窗口资格交给旧实例。
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, Some(&mut pid));
                    if pid != 0 { let _ = AllowSetForegroundWindow(pid); }
                }
                PostMessageW(Some(h), msg, param, LPARAM(0))?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }
}

// ---- 给托盘和设置窗口用的 ----

/// 共享状态. 钩子还没装上时是 None.
pub fn shared() -> Option<Arc<Shared>> {
    with_state(|s| s.shared.clone())
}

/// 换一份设置, 立刻生效.
pub fn apply_config(cfg: Arc<Config>) {
    if let Some(shared) = shared() { shared.prepare_services(&cfg); }
    with_state(|s| {
        s.shared.set_config(cfg.clone());
        s.apply(cfg.clone());
    });
    desktop_ui::apply_config(cfg);
}

/// egui 与钩子之间只传宿主动作，原生模式继续在键盘线程进入。
pub(crate) enum DesktopAction {
    Run(Arc<str>, isize),
    Plugin(String, isize),
    Swallow,
}

static DESKTOP_ACTIONS: Mutex<Vec<DesktopAction>> = Mutex::new(Vec::new());

/// 从界面线程或快捷键投递宿主动作。消息和动作入队使用同一把锁，避免处理空队列。
pub(crate) fn send_desktop_action(shared: &Shared, action: DesktopAction) {
    let hwnd = HWND(shared.ctrl_hwnd.load(Relaxed) as *mut _);
    if hwnd.is_invalid() { return; }
    let mut actions = DESKTOP_ACTIONS.lock().unwrap();
    if unsafe { PostMessageW(Some(hwnd), WM_RUN_COMMAND, WPARAM(WindowCommand::DispatchDesktop as usize), LPARAM(0)) }.is_ok() {
        actions.push(action);
    }
}

/// 主线程执行模式切换和插件入口。按住 Enter 或 Esc 时，关闭后不会连发到其他应用。
pub(crate) fn dispatch_desktop_actions() {
    let actions = std::mem::take(&mut *DESKTOP_ACTIONS.lock().unwrap());
    let Some(shared) = shared() else { return; };
    for action in actions {
        match action {
            DesktopAction::Run(id, previous) => {
                swallow_launcher_key_until_up(vk::RETURN);
                if let Some(mode) = crate::commands::mode_for_id(&id) {
                    launch_mode(mode, HWND(previous as *mut _));
                } else {
                    crate::commands::submit(id, shared.clone(), previous);
                }
            }
            DesktopAction::Plugin(id, previous) => desktop_ui::show_plugin(shared.clone(), id, previous),
            DesktopAction::Swallow => {
                swallow_launcher_key_until_up(vk::RETURN);
                swallow_launcher_key_until_up(vk::ESC);
            }
        }
    }
}

/// 重新读设置文件.
pub fn reload_config() {
    apply_config(Arc::new(Config::load()));
}

/// 从 egui 窗口线程开始物理键录制，由钩子线程采集按键和左右修饰键。
pub(crate) fn request_settings_recording(chord: bool, leader: Option<u16>) -> Option<SettingsRecording> {
    let (reply, receiver) = mpsc::channel();
    let active = Arc::new(AtomicBool::new(true));
    let mut pending = RECORDING_REQUEST.lock().unwrap();
    *pending = Some(RecordingRequest { reply, chord, leader, active: active.clone() });
    if !matches!(message(WM_RECORD_SETTINGS, WPARAM(0)), Ok(true)) {
        pending.take();
        return None;
    }
    Some(SettingsRecording { receiver, active })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::Act;
    use crate::util::Pt;

    #[test]
    fn egui_editor_keeps_key_sequences_without_host_actions() {
        let cfg = Config::from_text(concat!(
            "[command.user.demo]\naction = {run:notepad.exe}\n",
            "[map]\n1 = leader+h > left\n2 = ctrl+q > {command:user.demo}\n",
        ));
        let table = editor_table(&cfg);
        assert!(!table.maps.is_empty());
        assert!(table.maps.iter().all(|mapping| matches!(&mapping.target,
            Target::Steps(steps) if steps.iter().all(|step| matches!(step, keys::Step::Key { .. })) )));
    }

    /// 启动器在前台时的界面状态，只对本线程的钩子状态机生效。
    fn launcher_ui(editor: bool) -> desktop_ui::TestUi {
        desktop_ui::TestUi { foreground: false, launcher: true, editor }
    }

    #[test]
    fn launcher_editor_hands_leader_chords_to_the_ui_thread() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text(
            "[map]\n1 = leader+j > down\n2 = leader+o > end enter\n",
        )));
        desktop_ui::set_test_ui(Some(launcher_ui(true)));
        // Leader 按着再按映射键: 两个键都吞掉, 动作排队交给界面线程, 不经过系统输入队列。
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.on_key(b'J'.into(), false));
        assert!(hook.on_key(b'J'.into(), true));
        assert!(hook.on_key(b'O'.into(), false));
        assert!(hook.on_key(b'O'.into(), true));
        assert!(hook.on_key(vk::SPACE, true));
        let sent: Vec<Vec<u16>> = desktop_ui::test_take_launcher_keys().iter().map(|steps| {
            steps.iter().map(|step| match step {
                keys::Step::Key { vk, .. } => *vk,
                step => panic!("{step:?}"),
            }).collect()
        }).collect();
        assert_eq!(sent, [vec![vk::DOWN as u16], vec![0x23, vk::RETURN as u16]]);
        assert!(rx.try_recv().is_err(), "nothing may reach the input thread");
    }

    #[test]
    fn launcher_without_editor_mode_passes_every_key_through() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text("[map]\n1 = leader+j > down\n")));
        // 启动器在前台但输入框不让 Leader 用 (面板占着宿主): 原键照常放行,
        // 也不走普通的 Leader 映射, 否则面板里的空格会被吞掉。
        desktop_ui::set_test_ui(Some(launcher_ui(false)));
        assert!(!hook.on_key(vk::SPACE, false));
        assert!(!hook.on_key(b'J'.into(), false));
        assert!(rx.try_recv().is_err());
        assert!(!hook.on_key(b'J'.into(), true));
        assert!(!hook.on_key(vk::SPACE, true));

        // 输入框接管后 Leader 生效; 中途面板打开时剩下的按键还给面板, 按着的 Leader 由钩子收尾。
        desktop_ui::set_test_ui(Some(launcher_ui(true)));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.launcher_remap);
        desktop_ui::set_test_ui(Some(launcher_ui(false)));
        assert!(!hook.on_key(b'J'.into(), false));
        assert!(desktop_ui::test_take_launcher_keys().is_empty());
        assert!(hook.on_key(vk::SPACE, true));
        desktop_ui::set_test_ui(None);
    }

    #[derive(Clone, Copy)]
    enum After {
        Nothing,
        /// 单点 Space：Leader 原样补发，输入法照常选词。
        SpaceTap,
        /// 回车提交输入法组合。
        Commit,
    }

    /// 真机：弹出真实启动器并抢一次前台，注入按键。只在用户空闲时手动运行。
    /// 像平时那样先打字再用 Leader 快捷键：输入法组词期间、提交之后、重新唤出之后，`Space+J` 都要移动选中项。
    #[test]
    #[ignore]
    fn live_launcher_leader_keys_work_while_typing_and_after_reopen() {
        let pause = std::thread::sleep;
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let cfg = Arc::new(Config::from_text(
            "[plugins]\napp_search=false\nscreen_search=false\nmouse=false\n[map]\n1 = leader+j > down\n",
        ));
        *shared.cfg.lock().unwrap() = cfg.clone();
        let (tx, rx) = mpsc::channel();
        input::spawn_loop(rx, shared.clone());
        // 钩子状态机跨多次唤出保留，和常驻时一致。
        let mut hook = HookState::new(shared.clone(), tx);
        hook.apply(cfg);
        desktop_ui::set_test_ui(None);
        for (name, typed, after) in [
            ("composing", "asdf", After::Nothing),
            ("space tap", "asdf", After::SpaceTap),
            ("commit", "asdf", After::Commit),
            ("reopen", "", After::Nothing),
        ] {
            desktop_ui::test_live_launcher(shared.clone(), 3).unwrap();
            let started = std::time::Instant::now();
            let wait = |what: &str, ready: &mut dyn FnMut() -> bool| {
                while !ready() && started.elapsed() < std::time::Duration::from_secs(8) {
                    pause(std::time::Duration::from_millis(20));
                }
                assert!(ready(), "{name}: {what}: input={:?} editor={}", desktop_ui::test_input(), desktop_ui::editor_active());
            };
            // 窗口拿到焦点、钩子收到标记之后才打字，字符不会漏到别的窗口。
            let mut editing = || desktop_ui::editor_active();
            wait("launcher did not publish the editor flag", &mut editing);
            let tap = |vk: u16| {
                input::inject_external(vk, false, false);
                input::inject_external(vk, true, false);
                pause(std::time::Duration::from_millis(150));
            };
            for key in typed.bytes() {
                tap(u16::from(key.to_ascii_uppercase()));
            }
            pause(std::time::Duration::from_millis(300));
            // 打字会按新关键词重新搜索并清掉占位结果，这里再塞几行回来。
            desktop_ui::test_rows(3);
            pause(std::time::Duration::from_millis(200));
            eprintln!("{name}: typed {typed:?} -> input={:?} selected={}\n  {}",
                desktop_ui::test_input(), desktop_ui::test_selected(), desktop_ui::test_events().join("\n  "));
            let mut leader_j = |from: usize| {
                assert!(hook.on_key(vk::SPACE, false), "{name}: leader was not taken");
                assert!(hook.on_key(b'J'.into(), false), "{name}: mapped key was not taken");
                assert!(hook.on_key(b'J'.into(), true));
                assert!(hook.on_key(vk::SPACE, true));
                let mut moved = || desktop_ui::test_selected() == from + 1;
                wait("Space+J did not move the selection", &mut moved);
            };
            leader_j(0);
            eprintln!("{name}: after Space+J -> input={:?} selected={}\n  {}",
                desktop_ui::test_input(), desktop_ui::test_selected(), desktop_ui::test_events().join("\n  "));
            match after {
                After::Nothing => {}
                After::SpaceTap => {
                    // 组词中单点 Space：抬起时 Leader 原样补发给输入法，照常选词或打出空格。
                    let before = desktop_ui::test_input();
                    assert!(hook.on_key(vk::SPACE, false), "{name}: leader tap was not taken");
                    assert!(hook.on_key(vk::SPACE, true));
                    let mut changed = || desktop_ui::test_input() != before;
                    wait("tapping Space did not reach the input method", &mut changed);
                    eprintln!("{name}: after Space tap -> input={:?}\n  {}",
                        desktop_ui::test_input(), desktop_ui::test_events().join("\n  "));
                }
                After::Commit => {
                    if desktop_ui::test_input() != typed {
                        // 输入法还在组词：回车提交后再用一次。
                        tap(vk::RETURN as u16);
                        pause(std::time::Duration::from_millis(300));
                        desktop_ui::test_rows(3);
                        pause(std::time::Duration::from_millis(200));
                        let _ = desktop_ui::test_events();
                        // 提交会重新搜索并把选中项放回第一行。
                        leader_j(0);
                        eprintln!("{name}: after Enter -> input={:?} selected={}\n  {}",
                            desktop_ui::test_input(), desktop_ui::test_selected(), desktop_ui::test_events().join("\n  "));
                    }
                }
            }
            desktop_ui::test_close_launcher();
            let mut closed = || desktop_ui::test_selected() == usize::MAX;
            wait("launcher did not close", &mut closed);
            pause(std::time::Duration::from_millis(300));
        }
        drop(hook);
        desktop_ui::shutdown();
    }
    #[test]
    fn launcher_tap_waits_for_both_modifiers_in_either_order() {
        let chord = Config::default().launcher.unwrap();
        let ctrl = keys::trigger_mod(vk::LCONTROL as u16);
        let alt = keys::trigger_mod(vk::LMENU as u16);
        for (first, first_bit, second, second_bit) in [(vk::LCONTROL, ctrl, vk::LMENU, alt), (vk::LMENU, alt, vk::LCONTROL, ctrl)] {
            let mut gesture = LaunchGesture::default();
            assert_eq!(gesture.key(chord, first as u16, first_bit, false, false), LaunchKey::Pass);
            assert_eq!(gesture.key(chord, second as u16, ctrl | alt, false, false), LaunchKey::Pass);
            assert_eq!(gesture.key(chord, first as u16, second_bit, true, false), LaunchKey::Pass);
            assert_eq!(gesture.key(chord, second as u16, 0, true, false), LaunchKey::Open);
        }
    }

    #[test]
    fn launcher_tap_does_not_fire_after_another_key_or_an_emergency_exit() {
        let chord = Config::default().launcher.unwrap();
        let ctrl = keys::trigger_mod(vk::LCONTROL as u16);
        let alt = keys::trigger_mod(vk::LMENU as u16);
        for extra_key in [true, false] {
            let mut gesture = LaunchGesture::default();
            gesture.key(chord, vk::LCONTROL as u16, ctrl, false, false);
            gesture.key(chord, vk::LMENU as u16, ctrl | alt, false, false);
            if extra_key {
                gesture.key(chord, b'X'.into(), ctrl | alt, false, false);
            } else {
                gesture.block(ctrl | alt);
            }
            gesture.key(chord, vk::LMENU as u16, ctrl, true, false);
            assert_eq!(gesture.key(chord, vk::LCONTROL as u16, 0, true, false), LaunchKey::Pass);
        }
    }

    #[test]
    fn launcher_ctrl_space_captures_the_main_key_until_it_can_open() {
        let chord = keys::parse_launcher_shortcut("lctrl+space", false).unwrap().unwrap();
        let ctrl = keys::trigger_mod(vk::LCONTROL as u16);
        let right_ctrl = keys::trigger_mod(vk::RCONTROL as u16);
        let mut gesture = LaunchGesture::default();
        assert_eq!(gesture.key(chord, vk::SPACE as u16, right_ctrl, false, false), LaunchKey::Pass);
        assert_eq!(gesture.key(chord, vk::SPACE as u16, ctrl, false, false), LaunchKey::Capture);
        assert_eq!(gesture.key(chord, vk::SPACE as u16, ctrl, false, true), LaunchKey::Pass);
        assert_eq!(gesture.key(chord, vk::SPACE as u16, ctrl, true, false), LaunchKey::Pass);
        assert_eq!(gesture.key(chord, vk::LCONTROL as u16, 0, true, false), LaunchKey::Open);
    }

    #[test]
    fn launcher_ignores_altgr_and_recovers_after_release() {
        let chord = Config::default().launcher.unwrap();
        let ctrl = keys::trigger_mod(vk::LCONTROL as u16);
        let right_alt = keys::trigger_mod(vk::RMENU as u16);
        let left_alt = keys::trigger_mod(vk::LMENU as u16);
        let mut gesture = LaunchGesture::default();
        gesture.key(chord, vk::LCONTROL as u16, ctrl, false, false);
        gesture.key(chord, vk::RMENU as u16, ctrl | right_alt, false, false);
        gesture.key(chord, vk::RMENU as u16, ctrl, true, false);
        assert_eq!(gesture.key(chord, vk::LCONTROL as u16, 0, true, false), LaunchKey::Pass);

        gesture.key(chord, vk::LCONTROL as u16, ctrl, false, false);
        gesture.key(chord, vk::LMENU as u16, ctrl | left_alt, false, false);
        gesture.key(chord, vk::LCONTROL as u16, left_alt, true, false);
        assert_eq!(gesture.key(chord, vk::LMENU as u16, 0, true, false), LaunchKey::Open);
    }

    #[test]
    fn explicit_left_ctrl_alt_ignores_repeats_and_the_wrong_side() {
        let chord = keys::parse_launcher_shortcut("lalt+lctrl", false).unwrap().unwrap();
        let alt = keys::trigger_mod(vk::LMENU as u16);
        for (key, expected) in [(vk::LCONTROL, LaunchKey::Open), (vk::RCONTROL, LaunchKey::Pass)] {
            let mut gesture = LaunchGesture::default();
            let ctrl = keys::trigger_mod(key as u16);
            gesture.key(chord, key as u16, ctrl, false, false);
            gesture.key(chord, vk::LMENU as u16, ctrl | alt, false, false);
            assert_eq!(gesture.key(chord, key as u16, ctrl | alt, false, true), LaunchKey::Pass);
            assert_eq!(gesture.key(chord, key as u16, alt, true, false), LaunchKey::Pass);
            assert_eq!(gesture.key(chord, vk::LMENU as u16, 0, true, false), expected);
        }
    }

    #[test]
    fn applying_a_renamed_command_keeps_the_launcher_shortcut() {
        let mut cfg = Config::from_text(concat!(
            "[keys]\nlauncher = lalt+lctrl\n",
            "[command.user.old]\naction = {run:powershell.exe}\n",
            "[map]\n1 = ctrl+delete > {command:user.old}\n",
        ));
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut state = HookState::new(shared, tx);
        state.apply(Arc::new(cfg.clone()));
        let command = cfg.user_command("user.old").unwrap().clone();
        cfg.save_user_command(Some("user.old"), "user.renamed", command, vec![]).unwrap();
        state.apply(Arc::new(Config::from_text(&cfg.to_text())));

        // 直接给钩子状态机输入键事件，在消息窗口取出打开指令，避免动用户的前台。
        unsafe {
            let ctrl = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_CHILD,
                0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap();
            state.ctrl = ctrl;
            for (key, up) in [(vk::LCONTROL, false), (vk::LMENU, false), (vk::LCONTROL, true), (vk::LMENU, true)] {
                state.on_key(key, up);
            }
            let mut msg = MSG::default();
            let queued = PeekMessageW(&mut msg, Some(ctrl), WM_RUN_COMMAND, WM_RUN_COMMAND, PM_REMOVE).as_bool();
            DestroyWindow(ctrl).unwrap();
            assert!(queued);
            assert_eq!(msg.wParam.0, WindowCommand::OpenLauncher as usize);
        }
    }

    /// 建一个只有一个按钮的标签页，测试钩子状态机时不发真实鼠标事件。
    fn button_picker(rect: Rect) -> Picker {
        let mut picker = Picker::new();
        picker.set(vec![Hint {
            rect,
            label: String::new(),
            name: "Button".to_string(),
            tile: false,
            screen_text: false,
        }], String::new());
        picker
    }

    /// 构建带录制草稿的钩子状态, 测试时不装全局钩子也不发送真实输入.
    fn recorder(chord: bool, leader: Option<u16>) -> HookState {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.rec = Some(Rec { chord, leader, candidate: None });
        hook
    }

    #[test]
    fn egui_recording_delivers_physical_shortcut_and_owns_its_release() {
        let mut hook = recorder(true, None);
        let (reply, receiver) = mpsc::channel();
        hook.settings_recording = Some(RecordingRequest {
            chord: true,
            leader: None,
            reply,
            active: Arc::new(AtomicBool::new(true)),
        });
        assert!(hook.on_key(vk::RCONTROL, false));
        assert!(hook.on_key(b'B' as usize, false));
        assert_eq!(receiver.try_recv().unwrap(), Some((b'B' as u16, keys::trigger_mod(vk::RCONTROL as u16))));
        assert!(hook.on_key(b'B' as usize, true));
        assert!(hook.on_key(vk::RCONTROL, true));
        assert!(hook.rec.is_none());
    }

    #[test]
    fn dropping_egui_recording_releases_the_next_unowned_key() {
        let mut hook = recorder(true, None);
        let (reply, receiver) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(true));
        hook.settings_recording = Some(RecordingRequest { chord: true, leader: None, reply, active: active.clone() });
        assert!(hook.on_key(vk::RCONTROL, false));
        drop(SettingsRecording { receiver, active });
        assert!(!hook.on_key(b'B' as usize, false));
        assert!(hook.on_key(vk::RCONTROL, true));
        assert!(hook.rec.is_none());
    }

    #[test]
    fn shortcut_recording_captures_escape_with_its_held_modifier() {
        let mut hook = recorder(true, Some(vk::SPACE as u16));
        assert!(hook.dispatch(vk::LCONTROL, false, false));
        assert!(hook.dispatch(vk::LCONTROL, false, true));
        assert_eq!(hook.record_press(vk::ESC), Some((vk::ESC, keys::trigger_mod(vk::LCONTROL as u16))));
        assert!(hook.rec.is_none());
        for code in [vk::ESC, vk::LCONTROL] {
            assert!(hook.dispatch(code, false, true));
            assert!(hook.dispatch(code, true, false));
            assert!(hook.rec_held[code] == RecKey::Free);
        }
    }

    #[test]
    fn cancelled_recording_keeps_owned_keys_until_they_are_released() {
        let mut hook = recorder(true, Some(vk::SPACE as u16));
        let rec = hook.rec;
        assert!(hook.dispatch(vk::LCONTROL, false, false));
        hook.finish_recording();

        hook.rec = rec;
        assert!(hook.dispatch(vk::LCONTROL, false, true));
        assert_eq!(hook.record_press(vk::ESC), Some((vk::ESC, 0)));
        assert!(hook.dispatch(vk::LCONTROL, true, false));
        assert!(hook.rec_held[vk::LCONTROL] == RecKey::Free);
    }

    #[test]
    fn escape_still_cancels_single_key_recording() {
        let mut hook = recorder(false, Some(vk::SPACE as u16));
        assert_eq!(hook.record_press(vk::ESC), Some((usize::MAX, 0)));
        assert!(hook.rec.is_none());
        assert!(hook.dispatch(vk::ESC, false, true));
        assert!(hook.dispatch(vk::ESC, true, false));
        assert!(hook.rec_held[vk::ESC] == RecKey::Free);
    }

    #[test]
    fn recording_leader_as_main_key_preserves_a_released_prefix() {
        let mut hook = recorder(true, Some(vk::SPACE as u16));
        assert_eq!(hook.record_press(vk::LMENU), None);
        assert_eq!(hook.record_press(vk::SPACE), None);
        assert_eq!(hook.record_release(vk::LMENU), None);
        assert_eq!(hook.record_release(vk::SPACE), Some((vk::SPACE, keys::trigger_mod(vk::LMENU as u16))));
        assert!(hook.rec.is_none());
    }

    #[test]
    fn recording_a_modifier_as_main_key_keeps_the_held_leader() {
        let mut hook = recorder(true, Some(vk::SPACE as u16));
        assert_eq!(hook.record_press(vk::SPACE), None);
        assert_eq!(hook.record_press(vk::LCONTROL), None);
        assert_eq!(hook.record_release(vk::LCONTROL), Some((vk::LCONTROL, keys::REC_LEADER)));
        assert!(hook.dispatch(vk::SPACE, true, false));
        assert!(hook.rec_held[vk::SPACE] == RecKey::Free);
    }

    #[test]
    fn recording_uses_draft_leader_and_ignores_its_solo_tap() {
        let mut hook = recorder(true, Some(vk::LSHIFT as u16));
        assert_eq!(hook.record_press(vk::LSHIFT), None);
        assert_eq!(hook.record_release(vk::LSHIFT), None);
        assert!(hook.rec.is_some());
        assert_eq!(hook.record_press(vk::LSHIFT), None);
        assert_eq!(hook.record_press(vk::ESC), Some((vk::ESC, keys::REC_LEADER)));

        let mut disabled = recorder(true, None);
        assert_eq!(disabled.record_press(vk::SPACE), Some((vk::SPACE, 0)));
    }

    #[test]
    fn recording_treats_escape_as_a_prefix_when_it_is_the_draft_leader() {
        let mut hook = recorder(true, Some(vk::ESC as u16));
        assert_eq!(hook.record_press(vk::ESC), None);
        assert_eq!(hook.record_release(vk::ESC), None);
        assert_eq!(hook.record_press(vk::ESC), None);
        assert_eq!(hook.record_press('A' as usize), Some(('A' as usize, keys::REC_LEADER)));
    }

    #[test]
    fn recording_accepts_a_standalone_modifier_shortcut() {
        let mut hook = recorder(true, Some(vk::SPACE as u16));
        assert_eq!(hook.record_press(vk::LCONTROL), None);
        assert_eq!(hook.record_release(vk::LCONTROL), Some((vk::LCONTROL, 0)));
    }

    #[test]
    fn recording_a_regular_main_key_uses_only_prefixes_still_held() {
        let mut hook = recorder(true, None);
        assert_eq!(hook.record_press(vk::LMENU), None);
        assert_eq!(hook.record_press(vk::LSHIFT), None);
        assert_eq!(hook.record_release(vk::LMENU), None);
        assert_eq!(hook.record_press(vk::ESC), Some((vk::ESC, keys::trigger_mod(vk::LSHIFT as u16))));
        assert!(hook.dispatch(vk::LSHIFT, true, false));
        assert!(hook.rec.is_none());
    }


    #[test]
    fn shortcuts_route_left_win_and_the_right_win_move_key_separately() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text("[keys]\ntrigger = f20\nmove = rwin\n[map]\n1 = lwin+c > left\n2 = rwin+c > right\n")));
        for (win, expected) in [(0x5b, vk::LEFT), (0x5c, vk::RIGHT)] {
            hook.on_key(win, false);
            assert!(hook.on_key(b'C' as usize, false));
            assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::Seq(steps)))
                if matches!(steps.as_slice(), [keys::Step::Key { mods: 0, vk }] if *vk as usize == expected)));
            hook.on_key(b'C' as usize, true);
            assert!(hook.on_key(win, true));
            if win == 0x5b {
                // 输入线程还没处理屏蔽的松开时，快速单按 Win 也要按同一顺序通过队列。
                assert!(hook.on_key(win, false));
                assert!(hook.on_key(win, true));
                for (expected_up, expected_mask) in [(true, true), (false, false), (true, false)] {
                    let Ok(Cmd::Replay(batch, None)) = rx.try_recv() else {
                        panic!("expected queued Win event after mapped action");
                    };
                    assert_eq!(batch.events().last(), Some(&KeyEvent::virtual_key(win as u16, expected_up)));
                    assert_eq!(batch.events().len(), if expected_mask { 3 } else { 1 });
                    hook.shared.keyboard.deliver(batch, |events| events.len() as u32);
                }
            }
        }
    }

    #[test]
    fn movement_prefix_and_passthrough_keys_keep_physical_order() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let win = KeyEvent { vk: 0x5c, scan: 0x5c, extended: true, up: false };
        let space = KeyEvent { vk: vk::SPACE as u16, scan: 0x39, extended: false, up: false };
        assert!(hook.on_key_event(win));
        assert!(hook.on_key_event(space));
        // 模拟输入线程尚在执行鼠标动作。连发和抬起也必须待前面的组合送出。
        assert!(hook.on_key_event(space));
        assert!(hook.on_key_event(win.released()));
        assert!(hook.on_key_event(space.released()));
        let batches = rx.try_iter().filter_map(|cmd| match cmd {
            Cmd::Replay(batch, None) => Some(batch.events().to_vec()),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(batches, [vec![win, space], vec![space], vec![win.released()], vec![space.released()]]);
    }

    #[test]
    fn young_leader_and_following_key_are_replayed_in_the_same_batch() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text("[keys]\nleader=space\nleader_wait=500\n")));
        let leader = KeyEvent { vk: vk::SPACE as u16, scan: 0x39, extended: false, up: false };
        let letter = KeyEvent { vk: u16::from(b'A'), scan: 0x1e, extended: false, up: false };
        assert!(hook.on_key_event(leader));
        assert!(hook.on_key_event(letter));
        assert!(hook.on_key_event(letter.released()));
        assert!(hook.on_key_event(leader.released()));
        let batches = rx.try_iter().filter_map(|cmd| match cmd {
            Cmd::Replay(batch, None) => Some(batch.events().to_vec()),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(batches, [vec![leader, leader.released(), letter], vec![letter.released()]]);
    }

    #[test]
    fn releasing_left_ctrl_keeps_right_ctrl_for_matching_and_output() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text("[map]\n1 = lctrl+j > left\n2 = rctrl+j > right\n")));
        hook.on_key(vk::LCONTROL, false);
        hook.on_key(vk::RCONTROL, false);
        hook.on_key(vk::LCONTROL, true);
        assert!(hook.mods.ctrl);
        assert_eq!(hook.vis, keys::trigger_mod(vk::RCONTROL as u16));
        assert!(hook.on_key(b'J' as usize, false));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::Seq(steps)))
            if matches!(steps.as_slice(), [keys::Step::Key { mods: 0, vk }] if *vk as usize == crate::util::vk::RIGHT)));
        hook.on_key(vk::RCONTROL, true);
        assert!(!hook.mods.ctrl);
        assert_eq!(hook.vis, 0);
    }


    #[test]
    fn run_passes_esc_and_defers_launch_until_release() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let cfg = Arc::new(Config::from_text("[plugins]\nremap=false\n[map]\n1 = esc [pass] > {run:example.exe}\n"));
        hook.apply(cfg);
        assert!(!hook.on_key(vk::ESC, false));
        assert!(!hook.on_key(vk::ESC, false));
        assert_eq!(hook.run_keys.len(), 1);
        // 取出任务, 单测只检查钩子安排的时机, 不启动实际命令.
        let invocation = hook.run_keys[0].on_release.take().unwrap();
        assert_eq!(invocation.run.program, "example.exe");
        assert!(!hook.on_key(vk::ESC, true));
        assert!(hook.run_keys.is_empty());

        hook.mode = Some(Mode::Grid(grid::Session::new(Rect::wh(0, 0, 100, 100), false)));
        assert!(hook.on_key(vk::ESC, false));
        assert!(hook.mode.is_none());
        assert!(hook.run_keys.is_empty());
    }

    #[test]
    fn passthrough_run_stays_behind_queued_press_and_release() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        hook.apply(Arc::new(Config::from_text("[map]\n1 = esc [pass] > {run:example.exe}\n")));
        let prefix = KeyEvent::virtual_key(vk::SPACE as u16, false);
        assert!(hook.queue_keys(KeyBatch::new([prefix, prefix.released()])));
        assert!(hook.on_key(vk::ESC, false));
        assert!(hook.on_key(vk::ESC, true));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Replay(_, None))));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Replay(batch, None))
            if batch.events() == [KeyEvent::virtual_key(vk::ESC as u16, false)]));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Replay(batch, Some(invocation)))
            if batch.events() == [KeyEvent::virtual_key(vk::ESC as u16, true)]
                && invocation.run.program == "example.exe"));
    }

    #[test]
    fn swallowed_run_press_also_swallows_repeat_and_release() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let cfg = Arc::new(Config::from_text("[map]\n1 = ctrl+del*2 > {run:example.exe}\n"));
        hook.apply(cfg);
        let del = keys::parse_key("del").unwrap() as usize;
        assert!(!hook.on_key(vk::LCONTROL, false));
        assert!(hook.on_key(del, false));
        assert!(hook.run_keys[0].on_release.is_none());
        assert!(!hook.on_key(vk::LCONTROL, true));
        assert!(hook.on_key(del, false));
        assert!(hook.on_key(del, true));
        assert!(hook.run_keys.is_empty());
    }

    #[test]
    fn grid_mapping_passes_when_disabled_and_waits_for_a_new_press_after_enabling() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let config = |enabled| Arc::new(Config::from_text(&format!(
            "[plugins]\nscreen_search = {enabled}\n[map]\n1 = ctrl+g > {{keyhelm:grid}}"
        )));
        let g = usize::from(b'G');
        hook.apply(config(false));
        assert!(!hook.on_key(vk::LCONTROL, false));
        assert!(!hook.on_key(g, false));
        assert!(hook.mode.is_none());
        hook.apply(config(true));
        assert!(!hook.on_key(g, false), "a passed key cannot open the grid on repeat");
        assert!(!hook.on_key(g, true));
        assert!(hook.on_key(g, false));
        assert!(matches!(hook.mode, Some(Mode::Grid(_))));
        hook.apply(config(false));
        assert!(hook.mode.is_none());
        assert!(hook.on_key(g, false));
        assert!(hook.on_key(g, true));
        assert!(!hook.on_key(vk::LCONTROL, true), "the forwarded modifier must be released");
    }

    #[test]
    fn disabling_grid_closes_the_view_and_releases_drag_and_owned_keys() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        hook.apply(Arc::new(Config::from_text("[map]\n1 = leader+g > {keyhelm:grid}")));
        let (g, f) = (usize::from(b'G'), usize::from(b'F'));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.on_key(g, false));
        assert!(hook.on_key(f, false));
        assert!(matches!(*shared.view.lock().unwrap(), View::Grid { holding: true, .. }));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::Act(Act::Press { down: true, .. })))));

        let mut disabled = (*hook.cfg).clone();
        disabled.plugins.set_enabled("screen_search", false);
        hook.apply(Arc::new(disabled.finish()));
        assert!(hook.mode.is_none());
        assert!(matches!(*shared.view.lock().unwrap(), View::Empty));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::ReleaseLeftButton))));
        assert!(rx.try_recv().is_err());
        for code in [f, g, vk::SPACE] {
            assert!(hook.on_key(code, false), "owned repeats are swallowed");
            assert!(hook.on_key(code, true), "owned releases are swallowed");
        }
        assert!(!hook.on_key(f, false));
        assert!(!hook.on_key(f, true));
    }

    #[test]
    fn grid_double_tap_does_not_carry_over_when_reenabled() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let config = |enabled| Arc::new(Config::from_text(&format!(
            "[plugins]\nscreen_search = {enabled}\n[map]\n1 = alt+leader*2 > {{keyhelm:grid}}"
        )));
        hook.apply(config(true));
        assert!(!hook.on_key(vk::LMENU, false));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.mode.is_none());
        hook.apply(config(false));
        assert!(hook.on_key(vk::SPACE, true));
        hook.apply(config(true));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.mode.is_none());
        assert!(hook.on_key(vk::SPACE, true));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(matches!(hook.mode, Some(Mode::Grid(_))));
        assert!(hook.on_key(vk::SPACE, true));
        assert!(!hook.on_key(vk::LMENU, true));
    }

    #[test]
    fn legacy_screen_labels_cannot_open_unavailable_grid() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        hook.mode = Some(Mode::Hints(Picker::new()));
        let mut legacy = Config::default();
        legacy.plugins.use_legacy_screen_search();
        hook.apply(Arc::new(legacy.finish()));
        let view = shared.view.lock().unwrap().clone();
        let View::Hints { chips, .. } = view else { panic!("expected hints") };
        assert!(chips.iter().all(|chip| chip.key != "g"));
        let g = usize::from(b'G');
        assert!(hook.on_key(g, false));
        assert!(hook.on_key(g, true));
        assert!(matches!(hook.mode, Some(Mode::Hints(_))));
        hook.detector = Detector::Image;
        *shared.ocr.lock().unwrap() = Some(Err("test OCR unavailable".to_string()));
        hook.scan_done();
        assert!(hook.mode.is_none());
        assert!(matches!(*shared.view.lock().unwrap(), View::Empty));
    }

    #[test]
    fn screen_label_mode_opens_its_grid_by_g_or_ocr_fallback() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        hook.mode = Some(Mode::Hints(Picker::new()));
        let g = usize::from(b'G');
        assert!(hook.on_key(g, false));
        assert!(hook.on_key(g, true));
        assert!(matches!(hook.mode, Some(Mode::Grid(_))));

        hook.mode = Some(Mode::Hints(Picker::new()));
        hook.detector = Detector::Image;
        *shared.ocr.lock().unwrap() = Some(Err("test OCR unavailable".to_string()));
        hook.scan_done();
        assert!(matches!(hook.mode, Some(Mode::Grid(_))));
    }

    /// 用同一个可配置的普通键覆盖屏幕搜索和移动层的四种组合。
    #[test]
    fn shared_f20_taps_and_holds_use_only_enabled_plugins() {
        let f20 = keys::parse_key("f20").unwrap();
        let movement = usize::from(b'Q');
        for (screen, mouse) in [(true, true), (true, false), (false, true), (false, false)] {
            let shared = Shared::new(std::time::Duration::from_millis(500));
            let (tx, rx) = std::sync::mpsc::channel();
            let mut hook = HookState::new(shared, tx);
            hook.apply(Arc::new(Config::from_text(&format!(
                "[keys]\ntrigger=f20\nmove=f20\n[plugins]\nscreen_search={screen}\nmouse={mouse}\nremap=false"
            ))));
            rx.try_iter().for_each(drop);
            assert_eq!(hook.on_key(f20.into(), false), screen || mouse);
            assert_eq!(hook.on_key(f20.into(), true), screen || mouse);
            assert_eq!(matches!(hook.mode, Some(Mode::Hints(_))), screen);
            let replayed = rx.try_iter().filter_map(|cmd| match cmd {
                Cmd::Replay(batch, None) => {
                    hook.shared.keyboard.deliver(batch, |events| events.len() as u32);
                    Some(batch.events().iter().filter(|key| key.vk == f20).count())
                }
                _ => None,
            }).sum::<usize>();
            assert_eq!(replayed, if mouse && !screen { 2 } else { 0 });
            if screen {
                hook.exit();
            }
            assert_eq!(hook.on_key(f20.into(), false), screen || mouse);
            // 只启用屏幕搜索时，Q 随暂扣的 F20 成组交还给前台程序。
            assert_eq!(hook.on_key(movement, false), screen || mouse);
            assert_eq!(hook.on_key(movement, true), screen || mouse);
            assert_eq!(hook.on_key(f20.into(), true), screen || mouse);
            assert!(hook.mode.is_none());
            assert_eq!(rx.try_iter().any(|cmd| matches!(cmd, Cmd::Mouse(mouse::Command::Key { code: b'Q', .. }))), mouse);
        }
    }

    #[test]
    fn distinct_keys_and_reload_release_a_replayed_modifier_once() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let config = |mouse| Arc::new(Config::from_text(&format!(
            "[keys]\ntrigger=f20\nmove=rctrl\n[plugins]\nscreen_search=false\nmouse={mouse}\nremap=false"
        )));
        hook.apply(config(true));
        let f20 = keys::parse_key("f20").unwrap();
        assert!(!hook.on_key(f20.into(), false));
        assert!(!hook.on_key(f20.into(), true));
        assert!(hook.on_key(vk::RCONTROL, false));
        assert!(hook.on_key(b'V'.into(), false));
        assert!(hook.on_key(b'V'.into(), true));
        hook.apply(config(false));
        hook.apply(config(true));
        assert!(hook.on_key(vk::RCONTROL, false));
        assert!(hook.on_key(vk::RCONTROL, true));
        let packets = rx.try_iter().filter_map(|cmd| match cmd {
            Cmd::Replay(batch, None) => Some(batch.events().to_vec()),
            _ => None,
        }).flatten().map(|key| (key.vk, key.up)).collect::<Vec<_>>();
        assert_eq!(packets, [(vk::RCONTROL as u16, false), (b'V'.into(), false), (b'V'.into(), true), (vk::RCONTROL as u16, true)]);
        assert_eq!(hook.vis & keys::trigger_mod(vk::RCONTROL as u16), 0);
        assert!(hook.mode.is_none());
    }

    #[test]
    fn disabling_screen_search_closes_scan_but_keeps_shared_mouse_key_active() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        let config = |screen| Arc::new(Config::from_text(&format!(
            "[keys]\ntrigger=f20\nmove=f20\n[plugins]\nscreen_search={screen}"
        )));
        let f20 = usize::from(keys::parse_key("f20").unwrap());
        hook.apply(config(true));
        assert!(hook.on_key(f20, false));
        assert!(hook.on_key(f20, true));
        let scan = shared.screen_scan_id();
        assert!(matches!(hook.mode, Some(Mode::Hints(_))));
        assert!(hook.on_key(vk::TAB, false));
        assert!(hook.on_key(f20, false));
        hook.apply(config(false));
        assert!(matches!(*shared.view.lock().unwrap(), View::Empty));
        assert!(shared.screen_scan_cancelled(scan));
        assert!(hook.on_key(vk::TAB, true));
        assert!(hook.on_key(b'Q'.into(), false));
        assert!(hook.on_key(f20, true));
        assert!(hook.on_key(b'Q'.into(), true));
        assert!(rx.try_iter().any(|cmd| matches!(cmd, Cmd::Mouse(mouse::Command::Key { code: b'Q', .. }))));
        assert!(hook.mode.is_none());
    }

    #[test]
    fn remap_reload_releases_owned_keys_and_discards_deferred_programs() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let config = |remap| Arc::new(Config::from_text(&format!(
            "[plugins]\nremap={remap}\n[map]\n1 = leader+x*2 > end\n2 = ctrl+j [pass] > {{run:example.exe}}\n3 = g > left"
        )));
        hook.apply(config(true));
        assert!(hook.on_key(vk::SPACE, false));
        assert!(hook.on_key(b'X'.into(), false));
        hook.apply(config(false));
        assert!(hook.on_key(b'X'.into(), true));
        assert!(hook.on_key(vk::SPACE, true));
        assert!(!hook.on_key(b'G'.into(), false));
        hook.apply(config(true));
        assert!(!hook.on_key(b'G'.into(), false), "passed press must not match its repeats");
        assert!(!hook.on_key(b'G'.into(), true));
        assert!(hook.on_key(b'G'.into(), false));
        assert!(hook.on_key(b'G'.into(), true));
        assert!(!hook.on_key(vk::LCONTROL, false));
        assert!(!hook.on_key(b'J'.into(), false));
        assert!(hook.run_keys[0].on_release.is_some());
        hook.apply(config(false));
        assert!(hook.run_keys[0].on_release.is_none());
        assert!(!hook.on_key(b'J'.into(), true));
        assert!(!hook.on_key(vk::LCONTROL, true));
    }

    #[test]
    fn enabling_an_entry_key_does_not_interrupt_a_held_leader() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared, tx);
        let config = |screen| Arc::new(Config::from_text(&format!(
            "[keys]\ntrigger=f20\nleader=f20\n[plugins]\nscreen_search={screen}\nmouse=false"
        )));
        let f20 = usize::from(keys::parse_key("f20").unwrap());
        hook.apply(config(false));
        assert!(hook.on_key(f20, false));
        assert!(hook.remap.leader_held());
        hook.apply(config(true));
        assert!(!hook.remap.leader_held());
        assert!(hook.on_key(f20, true));
        assert!(hook.mode.is_none());
        assert!(hook.on_key(f20, false));
        assert!(hook.on_key(f20, true));
        assert!(matches!(hook.mode, Some(Mode::Hints(_))));
    }

    #[test]
    fn label_click_exits_despite_alt_state_from_before_the_mode() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        let rect = Rect::wh(100, 100, 80, 24);
        hook.mods.alt = true;
        hook.mode = Some(Mode::Hints(button_picker(rect)));
        hook.render();
        let scan_id = shared.screen_scan_id();

        assert!(hook.on_mode_key(b'S' as usize, false));
        assert!(hook.mode.is_none());
        assert!(matches!(*shared.view.lock().unwrap(), View::Empty));
        assert!(shared.cancel.load(Relaxed));
        assert_ne!(shared.screen_scan_id(), scan_id);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::Act(Act::Click { pt, button: 0, count: 1 })))
            if pt == rect.center()));
    }

    #[test]
    fn alt_keeps_labels_only_as_an_intentional_gesture() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        let rect = Rect::wh(100, 100, 80, 24);
        hook.mode = Some(Mode::Hints(button_picker(rect)));

        // Shift 先按下再按 Alt，组合键松开不应开启保持打开。
        hook.on_key(vk::LSHIFT, false);
        hook.on_key(vk::LMENU, false);
        hook.on_key(vk::LMENU, true);
        hook.on_key(vk::LSHIFT, true);
        hook.on_key(b'S' as usize, false);
        hook.on_key(b'S' as usize, true);
        assert!(hook.mode.is_none());
        assert!(rx.try_recv().is_ok());

        // 在标签模式里按住 Alt 再选标签，仍可继续操作。
        hook.mode = Some(Mode::Hints(button_picker(rect)));
        hook.on_key(vk::LMENU, false);
        hook.on_key(b'S' as usize, false);
        assert!(matches!(hook.mode, Some(Mode::Hints(_))));
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn pressing_i_labels_a_single_input_without_clicking_it() {
        let shared = Shared::new(std::time::Duration::from_millis(500));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hook = HookState::new(shared.clone(), tx);
        hook.mode = Some(Mode::Hints(button_picker(Rect::wh(100, 100, 80, 24))));
        hook.render();
        assert!(hook.on_mode_key(b'I' as usize, false));
        assert!(hook.on_mode_key(b'S' as usize, false));
        assert!(hook.on_key(b'S' as usize, true));
        assert!(hook.on_view_key(vk::LEFT, false));
        // 保留旧画面，但旧标签和方向键不会打断切换。
        assert!(matches!(*shared.view.lock().unwrap(), View::Loading { keep_frame: true, .. }));
        assert!(rx.try_recv().is_err());

        let rect = Rect::wh(10, 20, 100, 24);
        let out = screen_search::uia::ScanOut {
            cands: vec![screen_search::logic::RawCand {
                rect,
                name: "Input".to_string(),
                ctype: screen_search::logic::ct::EDIT,
                action: false,
                focusable: true,
                editable: true,
            }],
            ..Default::default()
        };
        let Some(Mode::Hints(picker)) = &mut hook.mode else { panic!("expected hints") };
        let prepared = screen_search::prepare_controls(out, true, Rect::wh(0, 0, 800, 600));
        screen_search::apply_controls(picker, &mut hook.base, Ok(prepared));
        hook.render();
        assert!(matches!(&*shared.view.lock().unwrap(), View::Hints { hints, .. }
            if hints.len() == 1 && hints[0].label == "s"));
        assert!(rx.try_recv().is_err());

        // 用户按下标签后才点击，并且退出模式以便继续输入。
        assert!(hook.on_mode_key(b'S' as usize, false));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Act(Action::Act(Act::Click { pt, button: 0, count: 1 })))
            if pt == rect.center()));
        assert!(hook.mode.is_none());
    }

    /// 真钩子上走一遍按键的去向, 不开窗口 (没有界面线程, 什么都不画): 触发键 / 移动键的按和点,
    /// 移动键按着时快捷键映射优先, 贴着标签时按住移动键也能移动. 只有指针会在原地附近动几下, 动完放回.
    /// 平时不跑 (`cargo test -- --ignored`).
    #[test]
    #[ignore = "moves the pointer a little"]
    fn keys_find_their_way_through_the_real_hook() {
        use crate::input;
        use std::sync::mpsc;
        fn pump(ms: u64) {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            loop {
                unsafe {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&m);
                        let _ = DispatchMessageW(&m);
                    }
                }
                if std::time::Instant::now() >= end {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        fn key(vk: u16, up: bool, ext: bool) {
            input::inject_external(vk, up, ext);
        }
        fn tap(vk: u16) {
            key(vk, false, false);
            pump(30);
            key(vk, true, false);
            pump(50);
        }
        fn cursor() -> Pt {
            util::cursor_pos().unwrap_or_default()
        }
        /// 指针有没有在半秒内往上走够 30 像素.
        fn rises(from: Pt) -> bool {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
            loop {
                pump(10);
                if cursor().y <= from.y - 30 {
                    return true;
                }
                if std::time::Instant::now() >= end {
                    return false;
                }
            }
        }

        let shared = Shared::new(std::time::Duration::from_millis(300));
        let (tx, rx) = mpsc::channel();
        let input_thread = input::spawn_loop(rx, shared.clone());
        let inst = install(shared.clone(), tx.clone()).expect("hook");
        // 在指针原来的位置往下一点做测试 (上面要留出往上走的地方), 结束放回
        let home = cursor();
        let spot = Pt::new(home.x, (home.y + 150).min(util::monitor_work(home).b - 80));
        struct Back(Pt);
        impl Drop for Back {
            fn drop(&mut self) {
                input::move_abs(self.0);
            }
        }
        let _back = Back(home);
        input::move_abs(spot);
        pump(80);
        let idle = || matches!(*shared.view.lock().unwrap(), View::Empty);

        // 钩子是活的: 探针键 F24 到了钩子
        shared.f24_ns.store(0, Relaxed);
        tap(0x87);
        assert!(shared.f24_ns.load(Relaxed) != 0, "the hook did not see the injected key");

        // 默认设置: 触发键和移动键都是右 Win
        let mut cfg = Config::default();
        cfg.maps.push(("win+d".into(), "{mouse:move:0,-60}".into()));
        apply_config(Arc::new(cfg.finish()));
        key(0x5C, false, true);
        pump(30);
        key(b'W' as u16, false, false);
        let moved = rises(spot);
        key(b'W' as u16, true, false);
        key(0x5C, true, true);
        pump(60);
        assert!(moved && idle(), "RWin + W moves the pointer ({moved}) and letting RWin go starts nothing (idle {})", idle());
        // 按着右 Win 点 d: d 本来是移动层的"向左", 有映射就走映射 (往上 60 像素, 不是向左)
        input::move_abs(spot);
        pump(80);
        key(0x5C, false, true);
        pump(30);
        tap(b'D' as u16);
        let after = cursor();
        key(0x5C, true, true);
        pump(60);
        let (dx, dy) = (after.x - spot.x, after.y - spot.y);
        assert!(dx.abs() <= 1 && (-70..-50).contains(&dy) && idle(), "RWin + D runs the mapping: the pointer moved ({dx}, {dy})");
        // 点一下进 hints: 单点左 Alt 开关保持打开, Space+L 挪动标签, Esc 退出
        tap(0x5C);
        let entered = !idle();
        tap(0xA4);
        let kept = shared.view.lock().unwrap().chips().iter().any(|c| c.key == "Alt" && c.text.ends_with("开"));
        key(0x20, false, false);
        pump(30);
        tap(b'L' as u16);
        key(0x20, true, false);
        pump(40);
        let shifted = match &*shared.view.lock().unwrap() {
            View::Hints { shift, .. } => *shift == Pt::new(6, 0),
            _ => false,
        };
        tap(0x1B);
        assert!(entered && kept && shifted && idle(), "RWin tap labels ({entered}), Alt tap toggles keep ({kept}), Space+L nudges labels ({shifted}), Esc ends it");

        // 触发键和移动键分开: 触发键 F21, 移动键右 Alt
        let mut cfg = Config::default();
        cfg.trigger = 0x84;
        cfg.move_key = 0xA5;
        cfg.leader = None;
        cfg.maps = vec![("alt+d".into(), "{mouse:move:0,-60}".into())];
        apply_config(Arc::new(cfg.finish()));
        key(0xA5, false, false);
        pump(30);
        key(b'W' as u16, false, false);
        let moved = rises(spot);
        key(b'W' as u16, true, false);
        key(0xA5, true, false);
        pump(60);
        assert!(moved && idle(), "with split keys, Alt + W moves the pointer ({moved}) and nothing else starts");
        input::move_abs(spot);
        pump(80);
        key(0xA5, false, false);
        pump(30);
        tap(b'D' as u16);
        let after = cursor();
        key(0xA5, true, false);
        pump(60);
        let (dx, dy) = (after.x - spot.x, after.y - spot.y);
        assert!(dx.abs() <= 1 && (-70..-50).contains(&dy), "with split keys, Alt + D runs the mapping: the pointer moved ({dx}, {dy})");
        // 贴着标签的时候按住右 Alt 加 W 照样移动, 松开不退出
        tap(0x84);
        let entered = !idle();
        input::move_abs(spot);
        pump(80);
        key(0xA5, false, false);
        pump(30);
        key(b'W' as u16, false, false);
        let moved_in = rises(spot);
        key(b'W' as u16, true, false);
        key(0xA5, true, false);
        pump(60);
        let alive = !idle();
        tap(0x1B);
        assert!(entered && moved_in && alive && idle(), "F21 tap labels ({entered}), Alt + W moves under the labels ({moved_in}), the mode stays ({alive}) and Esc ends it");

        apply_config(Arc::new(Config::default()));
        uninstall(inst);
        drop(tx);
        let _ = input_thread.join();
    }

}
