//! 鼠标插件的宿主适配。状态代次和输入注入顺序在宿主中维护。

use std::sync::atomic::{
    AtomicPtr, AtomicU32, AtomicU8,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::mpsc::Sender;
use std::time::Duration;

use keyhelm_plugin_api::{grid::Rect as WireRect, mouse as api};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use crate::input::{self, Cmd};
use crate::util::{cursor_pos, monitor_work, window_rect, Pt, Rect};

#[cfg(any(feature = "diagnostics", test))]
#[path = "src/engine.rs"]
mod engine;

pub(crate) const TICK: Duration = Duration::from_millis(api::TICK_MS);

/// 奇数代次表示启用，失效会话提交的动作不会在重新启用后执行。
pub(crate) struct Control {
    generation: AtomicU32,
    directions: AtomicU8,
    speed: AtomicU32,
    api: AtomicPtr<api::MouseApi>,
}

impl Default for Control {
    fn default() -> Self {
        #[cfg(any(feature = "diagnostics", test))]
        let table = std::ptr::from_ref(&engine::MOUSE_API).cast_mut();
        #[cfg(not(any(feature = "diagnostics", test)))]
        let table = std::ptr::null_mut::<api::MouseApi>();

        Self {
            generation: AtomicU32::new(u32::from(!table.is_null())),
            directions: AtomicU8::new(0),
            speed: AtomicU32::new(100),
            api: AtomicPtr::new(table),
        }
    }
}

/// 传给输入线程的鼠标动作。停用时的 Stop 负责释放鼠标左键。
pub(crate) enum Command {
    Key { generation: u32, code: u8 },
    Jump { generation: u32, col: u8, row: u8 },
    Stop,
}

impl Control {
    /// 配置刷新时取得已装 DLL 的函数表，钩子和输入线程只访问缓存。
    pub fn configure(&self, enabled: bool, speed: u32, tx: &Sender<Cmd>) {
        self.speed.store(speed.clamp(10, 400), Relaxed);
        let table = enabled.then(load_api).flatten();
        if let Some(table) = table {
            self.api.store(std::ptr::from_ref(table).cast_mut(), Release);
        }
        let enabled = table.is_some();
        let generation = self.generation.load(Relaxed);
        if (generation & 1 != 0) == enabled {
            return;
        }
        self.directions.store(0, Relaxed);
        self.generation.store(generation.wrapping_add(1), Release);
        if !enabled {
            let _ = tx.send(Cmd::Mouse(Command::Stop));
        }
    }

    /// 移动键松开时停止各轴，已经开始的拖拽可继续。
    pub fn stop_motion(&self, tx: &Sender<Cmd>) {
        self.directions.store(0, Relaxed);
        let _ = tx.send(Cmd::Sync);
    }

    /// 检查插件是否消费指定键，避免在钩子里访问磁盘或等待输入线程。
    pub fn is_layer_key(&self, code: usize) -> bool {
        self.generation.load(Acquire) & 1 != 0
            && self.classify(code, 0).kind != api::KEY_PASS
    }

    /// 把插件返回的按键判断变成移动状态或队列动作。
    pub fn key(&self, tx: &Sender<Cmd>, code: usize, up: bool, repeat: bool, shift: bool) -> bool {
        let generation = self.generation.load(Acquire);
        if generation & 1 == 0 {
            return false;
        }
        let flags = (u8::from(up) * api::UP)
            | (u8::from(repeat) * api::REPEAT)
            | (u8::from(shift) * api::SHIFT);
        let decision = self.classify(code, flags);
        let command = match decision.kind {
            api::KEY_DIRECTION if decision.a.is_power_of_two() && decision.a <= 8 => {
                self.direction(decision.a, decision.b != 0);
                if decision.b != 0 {
                    let _ = tx.send(Cmd::Sync);
                }
                return true;
            }
            api::KEY_CONSUME => return true,
            api::KEY_JUMP if decision.a <= 2 && decision.b <= 2 => {
                Command::Jump { generation, col: decision.a, row: decision.b }
            }
            api::KEY_ACTION => Command::Key { generation, code: decision.a },
            _ => return false,
        };
        let _ = tx.send(Cmd::Mouse(command));
        true
    }

    fn classify(&self, code: usize, flags: u8) -> api::Key {
        match (self.table(), u16::try_from(code)) {
            (Some(table), Ok(code)) => (table.key)(code, flags),
            _ => api::Key::default(),
        }
    }

    fn direction(&self, bit: u8, on: bool) {
        if on {
            self.directions.fetch_or(bit, Relaxed);
        } else {
            self.directions.fetch_and(!bit, Relaxed);
        }
    }

    /// 桌面诊断直接提交一个移动方向。
    #[cfg(feature = "diagnostics")]
    pub(crate) fn set_move(&self, code: u8, on: bool) {
        let decision = self.classify(usize::from(code), 0);
        if decision.kind == api::KEY_DIRECTION {
            self.direction(decision.a, on);
        }
    }

    /// 已登记的 DLL 保持映射，读取函数表不需要锁。
    fn table(&self) -> Option<&'static api::MouseApi> {
        unsafe { self.api.load(Acquire).as_ref() }
    }

    fn accepts(&self, generation: u32) -> bool {
        generation & 1 != 0 && self.generation.load(Acquire) == generation
    }
}

/// 加载时完成版本表查询，诊断和测试可以直接运行同一套逻辑。
fn load_api() -> Option<&'static api::MouseApi> {
    if let Some(module) = crate::plugin_host::module("mouse") {
        let entry: api::Entry = unsafe { module.symbol(api::SYMBOL)? };
        return unsafe { entry().as_ref() };
    }
    #[cfg(any(feature = "diagnostics", test))]
    return Some(&engine::MOUSE_API);
    #[cfg(not(any(feature = "diagnostics", test)))]
    None
}

/// 输入线程独占位移状态与按键状态，保证每次按下和释放经过同一个队列。
#[derive(Default)]
pub(crate) struct Worker {
    state: api::Motion,
    generation: u32,
    holding: bool,
}

impl Worker {
    /// 停用时清空速度与累积位移，输入线程回到阻塞等待。
    pub fn active(&mut self, control: &Control) -> bool {
        let generation = control.generation.load(Acquire);
        if generation != self.generation {
            self.generation = generation;
            self.state = api::Motion::default();
        }
        generation & 1 != 0
            && (control.directions.load(Relaxed) != 0 || self.state.vx != 0.0 || self.state.vy != 0.0)
    }

    /// 根据实际间隔向 DLL 查询增量，按当前鼠标位置发送移动。
    pub fn step(&mut self, control: &Control, dt: Duration) {
        if !self.active(control) {
            return;
        }
        let Some(table) = control.table() else { return };
        let delta = unsafe {
            (table.advance)(
                &mut self.state,
                control.directions.load(Relaxed),
                control.speed.load(Relaxed),
                dt.as_nanos().min(u128::from(u64::MAX)) as u64,
            )
        };
        if (delta.x != 0 || delta.y != 0) && control.accepts(self.generation) {
            // 从实时指针位置出发，物理鼠标中途移动时不会跳回旧位置。
            if let Some(point) = cursor_pos() {
                input::move_abs(Pt::new(point.x + delta.x, point.y + delta.y));
            }
        }
    }

    /// 执行当前代次的动作，丢弃停用前提交的动作。
    pub fn run(&mut self, control: &Control, command: Command) {
        match command {
            Command::Key { generation, code } if control.accepts(generation) => {
                self.layer(control, generation, code)
            }
            Command::Jump { generation, col, row } if control.accepts(generation) => {
                if let (Some(table), Some(point)) = (control.table(), cursor_pos()) {
                    let dest = (table.jump)(wire_rect(monitor_work(point)), col, row);
                    input::move_abs(Pt::new(dest.x, dest.y));
                }
            }
            Command::Stop => self.release(),
            _ => {}
        }
    }

    /// 只释放这个移动层按下的左键，保留当前指针位置。
    pub fn release(&mut self) {
        if std::mem::take(&mut self.holding) {
            input::left_button(false);
        }
    }

    /// 决策由插件提供，宿主以原有队列顺序执行。
    fn layer(&mut self, control: &Control, generation: u32, code: u8) {
        let Some(table) = control.table() else { return };
        let action = (table.action)(code, u8::from(self.holding));
        if action.release != 0 {
            self.release();
            input::pause(15);
            if !control.accepts(generation) {
                return;
            }
        }
        match action.kind {
            api::ACT_CLICK if action.button <= 2 && (1..=2).contains(&action.count) => {
                let here = cursor_pos().unwrap_or_default();
                input::click(here, action.button, action.count);
            }
            api::ACT_WHEEL => input::wheel(action.wheel),
            api::ACT_SIDEWAYS => input::wheel_sideways(action.wheel),
            api::ACT_GRAB => {
                self.holding = true;
                input::left_button(true);
            }
            api::ACT_WINDOW => self.yank_window(control, generation, table),
            _ => {}
        }
    }

    /// 获取前台窗口几何，插件选定标题栏位置，由宿主执行拖起操作。
    fn yank_window(&mut self, control: &Control, generation: u32, table: &api::MouseApi) {
        let fg = unsafe { GetForegroundWindow() };
        let Some(rect) = window_rect(fg).filter(|rect| !rect.is_empty()) else { return };
        let point = (table.title)(wire_rect(rect), unsafe { GetDpiForWindow(fg) });
        input::move_abs(Pt::new(point.x, point.y));
        input::pause(15);
        if control.accepts(generation) {
            self.holding = true;
            input::left_button(true);
        }
    }
}

fn wire_rect(rect: Rect) -> WireRect {
    WireRect::new(rect.l, rect.t, rect.r, rect.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_clears_motion_and_invalidates_queued_actions_across_reenable() {
        let control = Control::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut worker = Worker::default();
        assert!(!worker.active(&control));
        assert!(control.is_layer_key(usize::from(b'W')));
        assert!(control.key(&tx, usize::from(b'W'), false, false, false));
        assert!(worker.active(&control));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Sync)));
        // 模拟已经积累速度和亚像素位置，但不向桌面发输入。
        worker.state.vy = -10.0;
        worker.state.cy = -0.5;
        assert!(control.key(&tx, usize::from(b'R'), false, false, false));
        control.configure(false, 100, &tx);
        assert!(!control.is_layer_key(usize::from(b'W')));
        assert!(!control.key(&tx, usize::from(b'R'), false, false, false));
        assert!(!worker.active(&control));
        assert_eq!((worker.state.vy, worker.state.cy), (0.0, 0.0));
        control.configure(true, 100, &tx);
        let Ok(Cmd::Mouse(Command::Key { generation, code: b'R' })) = rx.try_recv()
        else {
            panic!("expected the previously queued mouse action");
        };
        assert!(!control.accepts(generation));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Mouse(Command::Stop))));
        assert!(rx.try_recv().is_err());
        assert!(!worker.active(&control));
    }

    #[test]
    fn movement_layer_keeps_shift_actions_and_repeat_rules() {
        let control = Control::default();
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(!control.key(&tx, usize::from(b'H'), false, false, false));
        assert!(control.key(&tx, usize::from(b'W'), false, false, true));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Mouse(Command::Jump { col: 1, row: 0, .. }))));
        assert!(control.key(&tx, usize::from(b'Z'), false, true, true));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Mouse(Command::Key { code: b'H', .. }))));
        assert!(control.key(&tx, usize::from(b'F'), false, true, false));
        assert!(rx.try_recv().is_err());
        assert!(control.key(&tx, usize::from(b'Q'), false, true, false));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Mouse(Command::Key { code: b'Q', .. }))));
    }
}
