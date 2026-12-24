//! 输入线程. 所有 SendInput 都从这里串行发出, 保证按下 / 移动 / 抬起的先后顺序.

use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering::{Acquire, Relaxed, Release}};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Ime::ImmGetVirtualKey;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetMessageExtraInfo, MSG, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};
use crate::app::Shared;
use crate::keys::{self, Mouse, Step};
use crate::logic::Act;
use crate::plugins::mouse as mouse_plugin;
use crate::run::Invocation;
use crate::util::{cursor_pos, virtual_screen, vk, Hw, Pt};

/// 写进 dwExtraInfo 的KeyHelm 标记. 低级钩子看到它就知道是自己注入的, 原样放行.
pub const MAGIC: usize = 0x4B48_4C4D;

/// 左右物理 Win 在触发修饰键掩码中的位。
pub const WIN_MODS: u16 = (keys::WIN as u16) << 4 | (keys::WIN as u16) << 8;

/// 保留被钩子暂扣的原始键，尤其是小键盘 Enter 和左右修饰键的物理身份。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyEvent {
    pub vk: u16,
    pub scan: u16,
    pub extended: bool,
    pub up: bool,
}

impl KeyEvent {
    /// 从当前消息循环的键盘消息取回物理键，跳过本进程补发的事件。
    pub(crate) fn from_window_message(msg: &MSG) -> Option<(Self, bool)> {
        let up = match msg.message {
            WM_KEYUP | WM_SYSKEYUP => true,
            WM_KEYDOWN | WM_SYSKEYDOWN => false,
            _ => return None,
        };
        if unsafe { GetMessageExtraInfo() }.0 as usize == MAGIC {
            return None;
        }
        let flags = msg.lParam.0 as usize;
        let scan = ((flags >> 16) & 0xff) as u16;
        let extended = flags & (1 << 24) != 0;
        let mut key = msg.wParam.0 as u16;
        if key == VK_PROCESSKEY.0 {
            key = unsafe { ImmGetVirtualKey(msg.hwnd) } as u16;
            if key == 0 || key == VK_PROCESSKEY.0 {
                // 部分输入法会在抬起时丢掉原键，改从扫描码恢复。
                let full_scan = u32::from(scan) | if extended { 0xe000 } else { 0 };
                key = unsafe { MapVirtualKeyW(full_scan, MAPVK_VSC_TO_VK_EX) } as u16;
            }
        }
        if key == 0 || key >= 256 || key == VK_PACKET.0 || key == VK_PROCESSKEY.0 {
            return None;
        }
        let vk = sided_key(key, scan, extended);
        Some((Self { vk, scan, extended, up }, !up && flags & (1 << 30) != 0))
    }

    /// 没有原始扫描码的生成键走虚拟键路径。
    pub fn virtual_key(vk: u16, up: bool) -> Self {
        Self { vk, scan: 0, extended: extended(vk), up }
    }

    /// 需要归还被接管的键时，沿用按下事件的扫描码。
    pub fn released(self) -> Self {
        Self { up: true, ..self }
    }
}

/// 窗口消息会合并修饰键左右侧，按扫描码和扩展标记还原。
pub(crate) fn sided_key(key: u16, scan: u16, extended: bool) -> u16 {
    match usize::from(key) {
        vk::SHIFT if scan == 0x36 => vk::RSHIFT as u16,
        vk::SHIFT => vk::LSHIFT as u16,
        vk::CONTROL if extended => vk::RCONTROL as u16,
        vk::CONTROL => vk::LCONTROL as u16,
        vk::MENU if extended => vk::RMENU as u16,
        vk::MENU => vk::LMENU as u16,
        _ => key,
    }
}

/// 最多三个键的有序转发，钩子无需为事件数组单独分配堆内存。
#[derive(Clone, Copy)]
pub(crate) struct KeyBatch {
    events: [KeyEvent; 3],
    len: u8,
}

impl KeyBatch {
    pub fn new<const N: usize>(events: [KeyEvent; N]) -> Self {
        let mut batch = Self { events: [KeyEvent::default(); 3], len: N as u8 };
        batch.events[..N].copy_from_slice(&events);
        batch
    }

    pub fn events(&self) -> &[KeyEvent] {
        &self.events[..usize::from(self.len)]
    }

    /// 用未分配的 VK_E8 屏蔽 Win 单按菜单，并把三个事件一次交给系统。
    pub fn masked_win(key: KeyEvent) -> Self {
        let mask = KeyEvent::virtual_key(0xe8, false);
        if key.up {
            Self::new([mask, mask.released(), key])
        } else {
            Self::new([key, mask, mask.released()])
        }
    }
}

/// 钩子和输入线程共用的键盘送达状态。排队成功和系统接收是两件事。
#[derive(Default)]
pub(crate) struct Keyboard {
    /// 低 16 位为已送达状态，高 16 位为动作完成后应恢复的已放行状态。
    mods: AtomicU32,
    pending: AtomicU32,
    /// 低级钩子已放行、随后可能被启动器窗口取到的原按键。
    launcher_passed: Mutex<VecDeque<(u32, KeyEvent)>>,
}

impl Keyboard {
    /// 记下钩子确实处理过的事件。吞掉的按键不会到达窗口消息队列。
    pub(crate) fn note_launcher_passed(&self, time: u32, key: KeyEvent) {
        let mut events = self.launcher_passed.lock().unwrap();
        if events.len() == 128 {
            events.pop_front();
        }
        events.push_back((time, key));
    }

    /// 时间、扫描码和方向相同的原键只匹配一次。IME 可能改写虚拟键，保留的扫描码优先。
    pub(crate) fn take_launcher_passed(&self, time: u32, key: KeyEvent) -> bool {
        let mut events = self.launcher_passed.lock().unwrap();
        let Some(index) = events.iter().position(|&(stamp, seen)| {
            stamp == time && seen.up == key.up && seen.extended == key.extended
                && if seen.scan != 0 && key.scan != 0 { seen.scan == key.scan } else { seen.vk == key.vk }
        }) else { return false };
        events.remove(index);
        true
    }

    /// 关闭搜索框时清理窗口可能再也取不到的消息。
    pub(crate) fn clear_launcher_passed(&self) {
        self.launcher_passed.lock().unwrap().clear();
    }

    pub fn pending(&self) -> bool {
        self.pending.load(Acquire) != 0
    }

    /// 正在补发时，后续放行事件也进入同一队列，防止连发或抬起抢在补发之前。
    pub fn queue(&self, tx: &Sender<Cmd>, batch: KeyBatch) -> bool {
        self.queue_replay(tx, batch, None).is_ok()
    }

    /// 等原按键的补发结束再启动程序。队列关闭时交还调用方处理。
    pub fn queue_then_run(&self, tx: &Sender<Cmd>, batch: KeyBatch, invocation: Invocation) -> Option<Invocation> {
        self.queue_replay(tx, batch, Some(invocation)).err().flatten()
    }

    fn queue_replay(&self, tx: &Sender<Cmd>, batch: KeyBatch, after: Option<Invocation>) -> Result<(), Option<Invocation>> {
        self.pending.fetch_add(1, Relaxed);
        match tx.send(Cmd::Replay(batch, after)) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::SendError(Cmd::Replay(_, after))) => {
                self.pending.fetch_sub(1, Release);
                Err(after)
            }
            Err(_) => unreachable!("only replay actions are queued here"),
        }
    }

    /// 只记录已经放行或被 SendInput 接受的修饰键。
    pub fn note_delivered(&self, key: KeyEvent) {
        let bit = u32::from(keys::trigger_mod(key.vk));
        if bit != 0 {
            let mask = bit | (bit << 16);
            if key.up {
                self.mods.fetch_and(!mask, Relaxed);
            } else {
                self.mods.fetch_or(mask, Relaxed);
            }
        }
    }

    /// 动作临时改变实际送达状态，保留物理事件规定的恢复目标。
    fn note_temporary(&self, vk: u16, up: bool, restore: u16) {
        let bit = u32::from(keys::trigger_mod(vk));
        let mut mods = self.mods.load(Relaxed);
        loop {
            // 用户可能在发送期间已改变这个键的状态，以较新的物理事件为准。
            if (mods >> 16) & bit != u32::from(restore) & bit {
                return;
            }
            let next = if up { mods & !bit } else { mods | bit };
            match self.mods.compare_exchange_weak(mods, next, Relaxed, Relaxed) {
                Ok(_) => return,
                Err(current) => mods = current,
            }
        }
    }

    /// 返回已放行修饰键与当前实际送达修饰键，统一展开通用虚拟键。
    fn modifiers(&self) -> (u16, u16) {
        let mods = self.mods.load(Relaxed);
        (sided_modifiers((mods >> 16) as u16), sided_modifiers(mods as u16))
    }

    /// 回调参数允许单测模拟零发送与部分发送，无需注入桌面。
    pub fn deliver(&self, batch: KeyBatch, emit: impl FnMut(&[INPUT]) -> u32) {
        emit_keys(batch, emit, |key| self.note_delivered(key));
        self.pending.fetch_sub(1, Release);
    }
}

pub enum Action {
    Act(Act),
    /// 归还网格模式按住的左键，保持指针位置。
    ReleaseLeftButton,
    /// 快捷键映射的动作.
    Seq(Vec<Step>),
}

pub enum Cmd {
    Act(Action),
    /// 应用专用映射只可发给触发时的前台窗，出队时再核对一次。
    WindowSeq(Hw, Vec<Step>),
    /// 补发原键。放行型外部命令在抬起事件提交后启动。
    Replay(KeyBatch, Option<Invocation>),
    /// 键盘鼠标插件提交给输入线程的动作。
    Mouse(mouse_plugin::Command),
    /// 叫醒输入线程, 重新判断要不要进移动循环.
    Sync,
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: MAGIC },
        },
    }
}

/// 把原始扫描码、扩展标志或 Unicode 输入转换为 Windows 注入包。
fn keyboard(key: KeyEvent, extra: usize) -> INPUT {
    let mut flags = if key.extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let (vk, scan) = if key.vk == VK_PACKET.0 {
        flags = KEYEVENTF_UNICODE;
        (0, key.scan)
    } else if key.scan != 0 && key.vk != VK_PAUSE.0 {
        flags |= KEYEVENTF_SCANCODE;
        (0, key.scan)
    } else {
        // Pause 的 E1 序列留给虚拟键路径。普通生成键没有原始扫描码。
        let scan = if key.scan != 0 { key.scan } else { unsafe { MapVirtualKeyW(u32::from(key.vk), MAPVK_VK_TO_VSC) as u16 } };
        (key.vk, scan)
    };
    if key.up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra,
            },
        },
    }
}

fn send(v: &[INPUT]) -> u32 {
    unsafe { SendInput(v, size_of::<INPUT>() as i32) }
}

pub fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 把指针移到屏幕上的某个点 (物理像素). 用绝对坐标, 不受系统"指针速度"设置影响.
pub fn move_abs(p: Pt) {
    let vs = virtual_screen();
    let (w, h) = (vs.w().clamp(1, 32767), vs.h().clamp(1, 32767));
    // 归一化到 0..65536, 向上取整; 系统按 nx * 宽 / 65536 向下取整, 正好落回目标像素.
    let nx = ((p.x - vs.l).clamp(0, w - 1) * 65536 + w - 1) / w;
    let ny = ((p.y - vs.t).clamp(0, h - 1) * 65536 + h - 1) / h;
    send(&[mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        nx,
        ny,
        0,
    )]);
}

fn button_flags(button: u8, down: bool) -> MOUSE_EVENT_FLAGS {
    match (button, down) {
        (0, true) => MOUSEEVENTF_LEFTDOWN,
        (0, false) => MOUSEEVENTF_LEFTUP,
        (1, true) => MOUSEEVENTF_RIGHTDOWN,
        (1, false) => MOUSEEVENTF_RIGHTUP,
        (_, true) => MOUSEEVENTF_MIDDLEDOWN,
        (_, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

pub fn click(pt: Pt, button: u8, count: u8) {
    move_abs(pt);
    pause(15);
    for _ in 0..count.max(1) {
        send(&[mouse(button_flags(button, true), 0, 0, 0)]);
        pause(14);
        send(&[mouse(button_flags(button, false), 0, 0, 0)]);
        pause(30);
    }
}

pub fn press(pt: Pt, down: bool) {
    move_abs(pt);
    pause(15);
    send(&[mouse(button_flags(0, down), 0, 0, 0)]);
}

pub fn drag(from: Pt, to: Pt) {
    move_abs(from);
    pause(40);
    send(&[mouse(MOUSEEVENTF_LEFTDOWN, 0, 0, 0)]);
    pause(60);
    // 分几步走: 很多程序要看到"按着左键移动"才进入拖拽状态
    for i in 1..=6 {
        let t = Pt::new(from.x + (to.x - from.x) * i / 6, from.y + (to.y - from.y) * i / 6);
        move_abs(t);
        pause(25);
    }
    pause(60);
    send(&[mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0)]);
}

pub fn wheel(delta: i32) {
    send(&[mouse(MOUSEEVENTF_WHEEL, 0, 0, delta as u32)]);
}

/// 横向滚动, 正数向右.
pub(crate) fn wheel_sideways(delta: i32) {
    send(&[mouse(MOUSEEVENTF_HWHEEL, 0, 0, delta as u32)]);
}

/// 在当前指针位置按下或松开鼠标左键。
pub(crate) fn left_button(down: bool) {
    send(&[mouse(button_flags(0, down), 0, 0, 0)]);
}

/// 这些键的扫描码和数字键盘上的重样, 要带"扩展键"标记才发得对.
fn extended(vk: u16) -> bool {
    matches!(
        vk,
        0x21 | 0x22 | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x28 | 0x2C | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x90 | 0x6F | 0xA3 | 0xA5
    )
}

/// 动作要求的是修饰键类别。保留同类已按住的物理键，缺少该类时用原先的默认左键。
fn step_modifiers(want: u8, visible: u16) -> u16 {
    let mut selected = 0;
    for family in keys::MOD_BITS.into_iter().filter(|bit| want & bit != 0) {
        let left_vk = keys::mod_vk(family);
        let left = keys::trigger_mod(left_vk);
        let right = keys::trigger_mod(left_vk + 1);
        let held = visible & (left | right);
        selected |= if held == 0 { left } else { held };
    }
    selected
}

/// 原生事件通常带物理侧；只有通用 VK 时仍按默认左键对齐。
fn sided_modifiers(visible: u16) -> u16 {
    let generic = keys::mod_classes(visible & !keys::SIDE_MODS);
    let sided = visible & keys::SIDE_MODS;
    sided | step_modifiers(generic, sided)
}

/// 沿用原有的修饰键顺序，每一类里用准确的 VK 松开或补按所需的一侧。
fn modifier_events(down: u16, want: u16) -> impl Iterator<Item = (u16, bool, bool)> {
    keys::MOD_BITS.into_iter().flat_map(move |family| {
        let left = keys::mod_vk(family);
        [(down & !want, true), (want & !down, false)].into_iter().flat_map(move |(changed, up)| {
            [left, left + 1].into_iter().filter_map(move |vk| {
                (changed & keys::trigger_mod(vk) != 0).then_some((vk, up, extended(vk)))
            })
        })
    })
}

/// 只确认系统接收的事件。部分提交时只尝试结清抬起，不重放被拒绝的按下。
fn emit_keys(batch: KeyBatch, mut emit: impl FnMut(&[INPUT]) -> u32, mut delivered: impl FnMut(KeyEvent)) -> bool {
    let events = batch.events();
    let mut packets = [INPUT::default(); 3];
    for (packet, event) in packets.iter_mut().zip(events) {
        *packet = keyboard(*event, MAGIC);
    }
    let packets = &packets[..events.len()];
    let mut accepted = (emit(packets) as usize).min(events.len());
    // 屏蔽 Win 菜单的抬起完全没送达时，重试的抬起仍需带屏蔽键。
    let masked_release = matches!(events, [mask, _, win] if mask.vk == 0xe8 && win.up && keys::trigger_mod(win.vk) & WIN_MODS != 0);
    if accepted == 0 && masked_release {
        accepted = (emit(packets) as usize).min(events.len());
        if accepted == 0 {
            return false;
        }
    }
    events[..accepted].iter().copied().for_each(&mut delivered);
    let mut complete = true;
    for (index, key) in events.iter().enumerate().skip(accepted) {
        // 若同一批里配对的按下也失败了，跳过这个孤立的抬起。
        let can_release = key.up && !events[accepted..index].iter().any(|press| press.released() == *key && !press.up);
        if can_release && emit(&packets[index..=index]) == 1 {
            delivered(*key);
        } else {
            complete = false;
        }
    }
    complete
}

/// 快捷键映射的动作: 按顺序发一串按键和鼠标动作.
///
/// 按着的修饰键会碍事: 比如 Alt 按着的时候发 `Left`, 应用会当成 Alt+Left. 所以每个组合发送前
/// 先把用不到的修饰键松开、把要用的按下. 全部发完再对齐一次物理状态: 用户还按着的重新按下, 已经松开的抬起.
fn sequence(steps: &[Step], state: &Keyboard) {
    let align = |target: Option<u8>| {
        let (restore, down) = state.modifiers();
        let want = target.map_or(restore, |mods| step_modifiers(mods, restore));
        let mut complete = true;
        for (vk, up, extended) in modifier_events(down, want) {
            let key = KeyEvent { vk, scan: 0, up, extended };
            let bit = keys::trigger_mod(vk);
            let batch = if bit & WIN_MODS != 0 {
                KeyBatch::masked_win(key)
            } else {
                KeyBatch::new([key])
            };
            complete &= emit_keys(batch, send, |event| {
                if event.vk == vk {
                    state.note_temporary(vk, up, restore);
                }
            });
        }
        complete
    };
    for step in steps {
        match *step {
            Step::Key { mods, vk } => {
                if !align(Some(mods)) {
                    break;
                }
                let key = KeyEvent::virtual_key(vk, false);
                if !emit_keys(KeyBatch::new([key, key.released()]), send, |_| {}) {
                    break;
                }
            }
            Step::Mouse(m) => mouse_step(m),
            // KeyHelm 自己的功能由钩子线程直接做, 不经过这里
            Step::Builtin(_) => {}
        }
    }
    // 期间用户可能松开了某个修饰键: 对齐成现在的物理状态, 不是开始时的
    align(None);
}

fn mouse_step(m: Mouse) {
    let here = cursor_pos().unwrap_or_default();
    match m {
        Mouse::Click(b) => click(here, b, 1),
        Mouse::Double => click(here, 0, 2),
        Mouse::Move(dx, dy) => move_abs(Pt::new(here.x + dx, here.y + dy)),
        Mouse::Wheel(n) => wheel(n.clamp(-20, 20) * 120),
        Mouse::HWheel(n) => wheel_sideways(n.clamp(-20, 20) * 120),
    }
}

/// 执行来自标签或网格的指针动作。
pub fn actuate(action: Act) {
    match action {
        Act::Click { pt, button, count } => click(pt, button, count),
        Act::Hover(pt) => move_abs(pt),
        Act::Drag { from, to } => drag(from, to),
        Act::Press { pt, down } => press(pt, down),
    }
}

fn run(a: Action, state: &Keyboard) {
    match a {
        Action::Act(action) => actuate(action),
        Action::ReleaseLeftButton => left_button(false),
        Action::Seq(steps) => sequence(&steps, state),
    }
}

/// 给自测用: 模拟"别的程序"注入的按键 (不带本程序的标记), 钩子会把它当成真实按键.
#[cfg(any(feature = "diagnostics", test))]
pub fn inject_external(vk: u16, up: bool, extended: bool) {
    send(&[keyboard(KeyEvent { vk, scan: 0, up, extended }, 0)]);
}

/// 启动输入执行服务。鼠标插件在活动时增加 8 毫秒移动时钟，其他时间阻塞等动作。
pub fn spawn_loop(rx: Receiver<Cmd>, shared: Arc<Shared>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut mouse = mouse_plugin::Worker::default();
            loop {
                let command = if mouse.active(&shared.mouse) {
                    let time = Instant::now();
                    match rx.recv_timeout(mouse_plugin::TICK) {
                        Ok(command) => command,
                        Err(RecvTimeoutError::Timeout) => {
                            mouse.step(&shared.mouse, time.elapsed());
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    let Ok(command) = rx.recv() else { break };
                    command
                };
                match command {
                    Cmd::Act(action) => run(action, &shared.keyboard),
                    Cmd::WindowSeq(window, steps) => {
                        if unsafe { GetForegroundWindow() } == window.get() {
                            run(Action::Seq(steps), &shared.keyboard);
                        }
                    }
                    Cmd::Replay(batch, after) => {
                        shared.keyboard.deliver(batch, send);
                        if let Some(invocation) = after {
                            invocation.submit();
                        }
                    }
                    Cmd::Mouse(command) => mouse.run(&shared.mouse, command),
                    Cmd::Sync => {}
                }
            }
            mouse.release();
        })
        .expect("spawn input thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 窗口交来的 IME 虚拟键可以不同，只有原事件的物理身份和方向相符才去重。
    #[test]
    fn launcher_passed_keys_are_matched_once_by_physical_identity() {
        let keyboard = Keyboard::default();
        let enter = KeyEvent { vk: VK_RETURN.0, scan: 0x1c, up: false, extended: false };
        let process = KeyEvent { vk: VK_PROCESSKEY.0, ..enter };

        keyboard.note_launcher_passed(10, enter);
        assert!(!keyboard.take_launcher_passed(11, process));
        assert!(!keyboard.take_launcher_passed(10, process.released()));
        assert!(!keyboard.take_launcher_passed(10, KeyEvent { extended: true, ..process }));
        assert!(keyboard.take_launcher_passed(10, process));
        assert!(!keyboard.take_launcher_passed(10, enter));

        keyboard.note_launcher_passed(20, enter);
        keyboard.clear_launcher_passed();
        assert!(!keyboard.take_launcher_passed(20, enter));
    }

    #[test]
    fn absolute_coordinates_map_back_to_the_same_pixel() {
        // 归一化用向上取整, 系统按向下取整还原
        for w in [1920, 2560, 3840] {
            for x in [0, 1, 959, 1919, w - 1] {
                let nx = (x * 65536 + w - 1) / w;
                assert_eq!(nx * w / 65536, x, "w={w} x={x}");
            }
        }
    }

    #[test]
    fn extended_keys_are_the_ones_that_share_a_scan_code() {
        assert!(extended(0x25) && extended(0x23) && extended(0xA3), "arrows, End, right Ctrl");
        assert!(!extended(0x41) && !extended(0xA2) && !extended(0x20), "letters, left Ctrl, Space");
    }

    #[test]
    fn plain_action_releases_and_restores_the_actual_right_modifiers() {
        let physical = keys::trigger_mod(0xA3) | keys::trigger_mod(0xA5) | keys::trigger_mod(0x5C);
        let plain = step_modifiers(0, physical);
        assert_eq!(modifier_events(physical, plain).collect::<Vec<_>>(), [(0xA3, true, true), (0xA5, true, true), (0x5C, true, true)]);
        assert_eq!(modifier_events(plain, physical).collect::<Vec<_>>(), [(0xA3, false, true), (0xA5, false, true), (0x5C, false, true)]);
    }

    #[test]
    fn action_keeps_held_sides_and_uses_left_only_for_a_missing_family() {
        let both_shifts = keys::trigger_mod(0xA0) | keys::trigger_mod(0xA1);
        let visible = both_shifts | keys::trigger_mod(0xA3);
        let wanted = step_modifiers(keys::SHIFT | keys::ALT, visible);
        assert_eq!(wanted, both_shifts | keys::trigger_mod(0xA4));
        assert_eq!(modifier_events(visible, wanted).collect::<Vec<_>>(), [(0xA3, true, true), (0xA4, false, false)]);
        assert_eq!(step_modifiers(keys::CTRL, visible), keys::trigger_mod(0xA3));
    }

    #[test]
    fn replacing_win_with_alt_keeps_the_existing_family_order() {
        let win = keys::trigger_mod(0x5b);
        let alt = step_modifiers(keys::ALT, win);
        assert_eq!(modifier_events(win, alt).collect::<Vec<_>>(), [(0xA4, false, false), (0x5B, true, true)]);
    }

    #[test]
    fn menu_mask_is_between_synthetic_win_press_and_release() {
        // 检查同一批注入事件的顺序和标志，不向桌面发送按键。
        for vk in [0x5B, 0x5C] {
            for up in [false, true] {
                let batch = KeyBatch::masked_win(KeyEvent::virtual_key(vk, up));
                let events = batch.events().iter().map(|input| {
                    let key = unsafe { keyboard(*input, MAGIC).Anonymous.ki };
                    assert_eq!(key.dwExtraInfo, MAGIC);
                    (key.wVk.0, key.dwFlags.contains(KEYEVENTF_KEYUP), key.dwFlags.contains(KEYEVENTF_EXTENDEDKEY))
                }).collect::<Vec<_>>();
                let win = (vk, up, true);
                let mask = [(0xe8, false, false), (0xe8, true, false)];
                assert_eq!(events, if up { [mask[0], mask[1], win] } else { [win, mask[0], mask[1]] });
            }
        }
    }

    #[test]
    fn physical_replay_preserves_the_extended_scan_code_on_press_and_release() {
        let numpad_enter = KeyEvent { vk: VK_RETURN.0, scan: 0x1c, extended: true, up: false };
        for event in [numpad_enter, numpad_enter.released()] {
            let key = unsafe { keyboard(event, MAGIC).Anonymous.ki };
            assert_eq!(key.wScan, 0x1c);
            assert!(key.dwFlags.contains(KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY));
            assert_eq!(key.dwFlags.contains(KEYEVENTF_KEYUP), event.up);
        }
    }

    #[test]
    fn win_visibility_changes_only_after_the_win_event_is_accepted() {
        let state = Keyboard::default();
        let win = KeyEvent::virtual_key(VK_RWIN.0, false);
        let bit = keys::trigger_mod(win.vk);
        let (tx, rx) = std::sync::mpsc::channel();
        let deliver = |batch, mut counts: &[u32]| {
            assert!(state.queue(&tx, batch));
            let Cmd::Replay(batch, None) = rx.recv().unwrap() else { panic!("expected key batch") };
            state.deliver(batch, |_| {
                let (count, rest) = counts.split_first().expect("unexpected SendInput attempt");
                counts = rest;
                *count
            });
            assert!(counts.is_empty());
            assert!(!state.pending());
        };
        deliver(KeyBatch::masked_win(win), &[0]);
        assert_eq!(state.modifiers(), (0, 0));
        // Win 按下成功，菜单屏蔽键失败。
        deliver(KeyBatch::masked_win(win), &[1]);
        assert_eq!(state.modifiers(), (bit, bit));
        // 首次发送只接收了菜单屏蔽键。补发 Win 抬起也被拒绝。
        let release = KeyBatch::masked_win(win.released());
        deliver(release, &[2, 0]);
        assert_eq!(state.modifiers(), (bit, bit));
        deliver(release, &[2, 1]);
        assert_eq!(state.modifiers(), (0, 0));
    }

    #[test]
    fn temporary_modifier_keeps_the_restore_target_and_respects_new_physical_input() {
        let state = Keyboard::default();
        let win = KeyEvent::virtual_key(VK_RWIN.0, false);
        let bit = keys::trigger_mod(win.vk);
        state.note_delivered(win);
        state.note_temporary(win.vk, true, bit);
        assert_eq!(state.modifiers(), (bit, 0));
        state.note_delivered(win.released());
        state.note_temporary(win.vk, false, bit);
        assert_eq!(state.modifiers(), (0, 0));
    }

    #[test]
    fn partial_tap_recovers_its_release_without_resending_the_following_key() {
        let a = KeyEvent::virtual_key(b'A'.into(), false);
        let b = KeyEvent::virtual_key(b'B'.into(), false);
        let mut calls = Vec::new();
        let mut delivered = Vec::new();
        let complete = emit_keys(KeyBatch::new([a, a.released(), b]), |events| {
            calls.push(events.iter().map(|event| unsafe { event.Anonymous.ki.wVk.0 }).collect::<Vec<_>>());
            1
        }, |key| delivered.push(key));
        assert!(!complete);
        assert_eq!(calls, [vec![a.vk, a.vk, b.vk], vec![a.vk]]);
        assert_eq!(delivered, [a, a.released()]);
    }
}
