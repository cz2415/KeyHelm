//! 设置窗口独占正在录制的手势。低级钩子和原生窗口消息共用一份录制状态。

use std::ffi::c_void;
use std::sync::{
    atomic::{AtomicIsize, Ordering::Relaxed},
    Mutex,
};
use std::time::{Duration, Instant};

use egui::{Context, ViewportId};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::{
    Ime::ImmGetVirtualKey,
    KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VSC_TO_VK_EX, VK_PACKET, VK_PROCESSKEY},
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetMessageExtraInfo, MSG, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::{keys, util::vk};

const TIMEOUT: Duration = Duration::from_secs(15);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static STATE: Mutex<Recorder> = Mutex::new(Recorder::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Pending,
    Captured(u16, u16),
    Cancelled,
    LostFocus,
    TimedOut,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Free,
    Capturing,
    UntilRelease,
}

struct Session {
    id: u64,
    ctx: Context,
    expires: Instant,
    chord: bool,
    leader: Option<u16>,
    candidate: Option<(u16, u16)>,
    outcome: Outcome,
}

struct Recorder {
    hwnd: isize,
    next_id: u64,
    session: Option<Session>,
    held: [Held; 256],
}

impl Recorder {
    const fn new() -> Self {
        Self { hwnd: 0, next_id: 0, session: None, held: [Held::Free; 256] }
    }

    /// 同一个窗口重录时保留已拦截键的抬起归属。
    fn start(&mut self, hwnd: isize, ctx: Context, chord: bool, leader: Option<u16>) -> u64 {
        self.retire_keys();
        if self.hwnd != hwnd {
            self.held.fill(Held::Free);
        }
        self.hwnd = hwnd;
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.session = Some(Session {
            id, ctx, expires: Instant::now() + TIMEOUT, chord, leader,
            candidate: None, outcome: Outcome::Pending,
        });
        id
    }

    fn pending(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.outcome == Outcome::Pending)
    }

    /// 完成后仍吞掉该次已接管按键的重复与抬起，避免孤立事件进入控件。
    fn retire_keys(&mut self) {
        for held in &mut self.held {
            if *held == Held::Capturing {
                *held = Held::UntilRelease;
            }
        }
    }

    fn finish(&mut self, outcome: Outcome) {
        if self.pending() {
            self.session.as_mut().unwrap().outcome = outcome;
            self.retire_keys();
        }
    }

    fn update_deadline(&mut self) {
        if self.session.as_ref().is_some_and(|session| Instant::now() >= session.expires) {
            self.finish(Outcome::TimedOut);
        }
    }

    /// 失焦后，抬起可能发给另一个进程，必须在下次录制前清掉旧归属。
    fn lose_focus(&mut self) {
        self.finish(Outcome::LostFocus);
        self.held.fill(Held::Free);
    }

    /// 后台只读这一份窗口标记。无录制或待收尾按键时，热路径无需加锁。
    fn publish_window(&self) {
        let busy = self.pending() || self.held.iter().any(|held| *held != Held::Free);
        WINDOW.store(if busy { self.hwnd } else { 0 }, Relaxed);
    }

    fn key(&mut self, key: u16, up: bool, repeat: bool) -> Option<bool> {
        let code = usize::from(key);
        if code == 0 || code >= self.held.len() || key == VK_PACKET.0 || key == VK_PROCESSKEY.0 {
            // IME 或文本注入的伪键不可作为物理绑定。
            return self.pending().then_some(true);
        }
        let held = self.held[code];
        if up {
            self.held[code] = Held::Free;
        }
        if held == Held::UntilRelease || (held == Held::Capturing && !up) {
            return Some(true);
        }
        if !self.pending() {
            return None;
        }
        let session = self.session.as_mut().unwrap();
        if up {
            if held == Held::Free {
                return Some(false);
            }
            if let Some((candidate, mods)) = session.candidate {
                if candidate == key && (mods != 0 || session.leader != Some(key)) {
                    self.finish(Outcome::Captured(key, mods));
                }
            }
            return Some(true);
        }
        // 录制开始前已按住的键不属于本次手势。
        if repeat {
            return Some(false);
        }
        let mut mods = 0;
        if session.chord {
            for (pressed, held) in self.held.iter().enumerate() {
                if *held == Held::Capturing {
                    mods |= if session.leader == Some(pressed as u16) {
                        keys::REC_LEADER
                    } else {
                        keys::trigger_mod(pressed as u16)
                    };
                }
            }
        }
        self.held[code] = Held::Capturing;
        let outcome = if session.chord && (session.leader == Some(key) || keys::mod_bit(key).is_some()) {
            session.candidate = Some((key, mods));
            None
        } else if !session.chord && code == vk::ESC {
            Some(Outcome::Cancelled)
        } else {
            Some(Outcome::Captured(key, mods))
        };
        if let Some(outcome) = outcome {
            self.finish(outcome);
        }
        Some(true)
    }
}

/// 设置草稿持有录制令牌。离开页面、关闭窗口或取消时自动收尾。
pub(super) struct Recording(u64);

impl Recording {
    pub(super) fn start(hwnd: HWND, ctx: &Context, chord: bool, leader: Option<u16>) -> Option<Self> {
        if hwnd.is_invalid() || unsafe { GetForegroundWindow() } != hwnd {
            return None;
        }
        let id = {
            let mut state = STATE.lock().unwrap();
            let id = state.start(hwnd.0 as isize, ctx.clone(), chord, leader);
            state.publish_window();
            id
        };
        // 结果到达时将直接唤醒根视口。这一帧定时请求只负责超时。
        ctx.request_repaint_after_for(TIMEOUT, ViewportId::ROOT);
        Some(Self(id))
    }

    pub(super) fn outcome(&self) -> Outcome {
        let (outcome, wake) = {
            let mut state = STATE.lock().unwrap();
            if state.session.as_ref().is_none_or(|session| session.id != self.0) {
                return Outcome::Cancelled;
            }
            if unsafe { GetForegroundWindow() }.0 as isize != state.hwnd {
                state.lose_focus();
            }
            state.update_deadline();
            state.publish_window();
            let session = state.session.as_ref().unwrap();
            let wake = (session.outcome == Outcome::Pending)
                .then(|| (session.ctx.clone(), session.expires));
            (session.outcome, wake)
        };
        if let Some((ctx, expires)) = wake {
            // eframe 可合并同一帧的重绘请求，因此每次回填前重新安排剩余超时。
            ctx.request_repaint_after_for(
                expires.saturating_duration_since(Instant::now()),
                ViewportId::ROOT,
            );
        }
        outcome
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let mut state = STATE.lock().unwrap();
        if state.session.as_ref().is_some_and(|session| session.id == self.0) {
            state.session = None;
            if unsafe { GetForegroundWindow() }.0 as isize == state.hwnd {
                state.retire_keys();
            } else {
                state.held.fill(Held::Free);
            }
            state.publish_window();
        }
    }
}

/// 只有录制窗口在前台时才可接管新键。非活动时为全局钩子保留无锁路径。
pub(crate) fn owns_foreground() -> bool {
    let hwnd = WINDOW.load(Relaxed);
    hwnd != 0 && unsafe { GetForegroundWindow() }.0 as isize == hwnd
}

/// 优先收集低级钩子接到的物理按键，防止窗口处理已录制的组合。
pub(crate) fn hook_key(key: u16, up: bool, repeat: bool) -> Option<bool> {
    let hwnd = WINDOW.load(Relaxed);
    if hwnd == 0 {
        return None;
    }
    if unsafe { GetForegroundWindow() }.0 as isize != hwnd {
        lose_focus(hwnd);
        return None;
    }
    dispatch(hwnd, key, up, repeat)
}

/// 在外部窗口收到键时立即结束失焦录制，唤醒设置把状态清掉。
fn lose_focus(hwnd: isize) {
    let wake = {
        let mut state = STATE.lock().unwrap();
        if state.hwnd != hwnd || unsafe { GetForegroundWindow() }.0 as isize == hwnd {
            return;
        }
        let wake = state.session.as_ref()
            .filter(|session| session.outcome == Outcome::Pending)
            .map(|session| session.ctx.clone());
        state.lose_focus();
        state.publish_window();
        wake
    };
    if let Some(ctx) = wake {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

/// 两条输入路径共用一次状态转换，处理完成后在锁外唤醒界面。
fn dispatch(hwnd: isize, key: u16, up: bool, repeat: bool) -> Option<bool> {
    let (handled, wake) = {
        let mut state = STATE.lock().unwrap();
        if state.hwnd != hwnd {
            return None;
        }
        let pending = state.pending();
        state.update_deadline();
        let handled = state.key(key, up, repeat);
        let wake = if pending && !state.pending() {
            state.session.as_ref().map(|session| session.ctx.clone())
        } else {
            None
        };
        state.publish_window();
        (handled, wake)
    };
    if let Some(ctx) = wake {
        // 设置独立视口由根视口绘制，直接唤醒根视口读取结果。
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    handled
}

/// Win32 的消息键码会合并修饰键左右侧，按扫描码和扩展标志还原。
fn sided_key(key: u16, flags: usize) -> u16 {
    let extended = flags & (1 << 24) != 0;
    match usize::from(key) {
        vk::SHIFT if (flags >> 16) & 0xff == 0x36 => vk::RSHIFT as u16,
        vk::SHIFT => vk::LSHIFT as u16,
        vk::CONTROL if extended => vk::RCONTROL as u16,
        vk::CONTROL => vk::LCONTROL as u16,
        vk::MENU if extended => vk::RMENU as u16,
        vk::MENU => vk::LMENU as u16,
        _ => key,
    }
}

/// 全局钩子未收到输入时，窗口消息仍可录制。返回 true 阻止生成 WM_CHAR 和控件快捷键。
///
/// Safety: winit 必须传入当前回调期间有效的 Win32 MSG。
pub(crate) unsafe fn window_message(message: *const c_void) -> bool {
    let hwnd = WINDOW.load(Relaxed);
    if hwnd == 0 || message.is_null() {
        return false;
    }
    // winit 在回调期间传入活着的 Win32 MSG。
    let msg = unsafe { &*message.cast::<MSG>() };
    if unsafe { GetForegroundWindow() }.0 as isize != hwnd {
        lose_focus(hwnd);
        return false;
    }
    if hwnd != msg.hwnd.0 as isize {
        return false;
    }
    let up = match msg.message {
        WM_KEYUP | WM_SYSKEYUP => true,
        WM_KEYDOWN | WM_SYSKEYDOWN => false,
        _ => return false,
    };
    if unsafe { GetMessageExtraInfo() }.0 as usize == crate::input::MAGIC {
        return false;
    }
    let flags = msg.lParam.0 as usize;
    let mut key = msg.wParam.0 as u16;
    if key == VK_PROCESSKEY.0 {
        key = unsafe { ImmGetVirtualKey(msg.hwnd) } as u16;
        if key == VK_PROCESSKEY.0 {
            // 某些输入法不会在抬起时保留虚拟键，按消息中的扫描码查回原键。
            let scan = (flags >> 16) & 0xff;
            let extended = if flags & (1 << 24) != 0 { 0xe000 } else { 0 };
            key = unsafe { MapVirtualKeyW((scan | extended) as u32, MAPVK_VSC_TO_VK_EX) } as u16;
        }
    }
    dispatch(hwnd, sided_key(key, flags), up, flags & (1 << 30) != 0).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder(chord: bool, leader: Option<u16>) -> Recorder {
        let mut state = Recorder::new();
        state.start(1, Context::default(), chord, leader);
        state
    }

    fn outcome(state: &Recorder) -> Outcome {
        state.session.as_ref().unwrap().outcome
    }

    #[test]
    fn shortcut_recording_preserves_leader_and_native_modifier_sides() {
        let mut state = recorder(true, Some(vk::SPACE as u16));
        let ctrl = sided_key(vk::CONTROL as u16, 1 << 24);
        assert_eq!(ctrl, vk::RCONTROL as u16);
        assert_eq!(sided_key(vk::MENU as u16, 0), vk::LMENU as u16);
        assert_eq!(sided_key(vk::SHIFT as u16, 0x36 << 16), vk::RSHIFT as u16);
        assert_eq!(state.key(vk::SPACE as u16, false, false), Some(true));
        assert_eq!(state.key(ctrl, false, false), Some(true));
        assert_eq!(state.key(b'J' as u16, false, false), Some(true));
        assert_eq!(outcome(&state), Outcome::Captured(b'J' as u16, keys::REC_LEADER | keys::trigger_mod(ctrl)));
        assert_eq!(state.key(b'J' as u16, false, true), Some(true));
        assert_eq!(state.key(b'J' as u16, true, true), Some(true));
        assert_eq!(state.key(ctrl, true, true), Some(true));
        assert_eq!(state.key(vk::SPACE as u16, true, true), Some(true));
        assert_eq!(state.key(b'K' as u16, false, false), None);
    }

    #[test]
    fn shortcut_recording_waits_for_modifier_release_and_ignores_solo_leader() {
        let mut state = recorder(true, Some(vk::SPACE as u16));
        state.key(vk::SPACE as u16, false, false);
        state.key(vk::SPACE as u16, true, true);
        assert_eq!(outcome(&state), Outcome::Pending);
        state.key(vk::RMENU as u16, false, false);
        assert_eq!(outcome(&state), Outcome::Pending);
        state.key(vk::RMENU as u16, true, true);
        assert_eq!(outcome(&state), Outcome::Captured(vk::RMENU as u16, 0));
    }

    #[test]
    fn single_key_recording_cancels_on_escape_and_passes_existing_repeat() {
        let mut state = recorder(false, None);
        assert_eq!(state.key(b'A' as u16, false, true), Some(false));
        assert_eq!(state.key(b'A' as u16, true, true), Some(false));
        assert_eq!(state.key(vk::ESC as u16, false, false), Some(true));
        assert_eq!(outcome(&state), Outcome::Cancelled);
    }

    #[test]
    fn recording_restarts_without_reassigning_a_previous_pressed_key() {
        let mut state = recorder(true, None);
        state.key(vk::LCONTROL as u16, false, false);
        state.start(1, Context::default(), true, None);
        assert_eq!(state.key(vk::LCONTROL as u16, true, true), Some(true));
        state.key(b'K' as u16, false, false);
        assert_eq!(outcome(&state), Outcome::Captured(b'K' as u16, 0));
    }

    #[test]
    fn recording_timeout_cannot_consume_the_next_new_press() {
        let mut state = recorder(true, None);
        state.session.as_mut().unwrap().expires = Instant::now();
        state.update_deadline();
        assert_eq!(outcome(&state), Outcome::TimedOut);
        assert_eq!(state.key(b'K' as u16, false, false), None);
    }

    #[test]
    fn recording_focus_loss_does_not_hold_keys_in_the_next_session() {
        let mut state = recorder(true, None);
        state.key(vk::LSHIFT as u16, false, false);
        state.lose_focus();
        assert_eq!(outcome(&state), Outcome::LostFocus);
        state.start(1, Context::default(), true, None);
        assert_eq!(state.key(vk::LSHIFT as u16, false, false), Some(true));
        assert_eq!(state.key(b'H' as u16, false, false), Some(true));
        assert_eq!(outcome(&state), Outcome::Captured(b'H' as u16, keys::trigger_mod(vk::LSHIFT as u16)));
    }

    #[test]
    fn shortcut_recording_accepts_escape_without_cancelling() {
        let mut state = recorder(true, None);
        state.key(vk::RCONTROL as u16, false, false);
        state.key(vk::ESC as u16, false, false);
        assert_eq!(outcome(&state), Outcome::Captured(vk::ESC as u16, keys::trigger_mod(vk::RCONTROL as u16)));
    }

    #[test]
    fn shortcut_recording_captures_leader_as_main_key_with_released_prefix() {
        let mut state = recorder(true, Some(vk::SPACE as u16));
        state.key(vk::LMENU as u16, false, false);
        state.key(vk::SPACE as u16, false, false);
        state.key(vk::LMENU as u16, true, true);
        assert_eq!(outcome(&state), Outcome::Pending);
        state.key(vk::SPACE as u16, true, true);
        assert_eq!(outcome(&state), Outcome::Captured(vk::SPACE as u16, keys::trigger_mod(vk::LMENU as u16)));
    }
}
