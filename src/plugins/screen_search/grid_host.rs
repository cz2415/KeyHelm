//! 屏幕搜索插件内九宫格的宿主适配。覆盖层和鼠标输入继续由宿主执行。

use core::ffi::c_void;
use std::ptr::NonNull;

use keyhelm_plugin_api::grid as api;

use crate::logic::{chip, Act, Chip, Mods, Step};
use crate::util::{Pt, Rect};

pub use api::KEYS;

#[cfg(any(feature = "diagnostics", test))]
#[path = "src/grid_engine.rs"]
mod engine;

#[cfg(feature = "diagnostics")]
pub use engine::{keys_to, Grid};

/// 使用与插件一致的边界绘制九宫格。
pub fn zoom(rect: Rect, col: i32, row: i32) -> Rect {
    from_rect(to_rect(rect).cell(col, row))
}

fn from_rect(rect: api::Rect) -> Rect {
    Rect::new(rect.l, rect.t, rect.r, rect.b)
}

fn to_rect(rect: Rect) -> api::Rect {
    api::Rect::new(rect.l, rect.t, rect.r, rect.b)
}

fn point(pt: api::Point) -> Pt {
    Pt::new(pt.x, pt.y)
}

/// 宿主拥有的绘制快照。
pub struct Snap {
    pub rect: Rect,
    pub holding: bool,
    pub chips: Vec<Chip>,
}

/// 本地会话只持有 ABI 指针，状态由插件 DLL 创建和释放。
pub(crate) struct Session {
    external: Option<External>,
    #[cfg(any(feature = "diagnostics", test))]
    test: Option<engine::Session>,
}

impl Session {
    /// 在进入模式时创建插件会话。
    pub fn new(area: Rect, en: bool) -> Self {
        let external = External::open(area, en);
        Self {
            #[cfg(any(feature = "diagnostics", test))]
            test: external.is_none().then(|| engine::Session::new(area, en)),
            external,
        }
    }

    /// 将模式内的按键转换成宿主的输入动作。
    pub fn feed(&mut self, code: u32, mods: Mods) -> Step {
        if let Some(external) = &mut self.external {
            let bits = (u8::from(mods.shift) * api::SHIFT) | (u8::from(mods.ctrl) * api::CTRL);
            let result = unsafe { (external.api.feed)(external.state.as_ptr(), code, bits) };
            return from_step(result);
        }
        #[cfg(any(feature = "diagnostics", test))]
        if let Some(test) = &mut self.test {
            return test.feed(code, mods);
        }
        Step::Pass
    }

    /// 退出模式前报告这个会话挂起的左键。
    pub fn holding(&self) -> bool {
        if let Some(external) = &self.external {
            return unsafe { (external.api.holding)(external.state.as_ptr()) != 0 };
        }
        #[cfg(any(feature = "diagnostics", test))]
        if let Some(test) = &self.test {
            return test.holding();
        }
        false
    }

    /// 复制插件快照，使界面线程独立于 DLL 会话。
    pub fn snap(&self) -> Snap {
        if let Some(external) = &self.external {
            let mut chips = Vec::new();
            let frame = unsafe {
                (external.api.snap)(
                    external.state.as_ptr(),
                    copy_chip,
                    (&mut chips as *mut Vec<Chip>).cast(),
                )
            };
            return Snap { rect: from_rect(frame.rect), holding: frame.holding != 0, chips };
        }
        #[cfg(any(feature = "diagnostics", test))]
        if let Some(test) = &self.test {
            let frame = test.snap();
            return Snap { rect: frame.rect, holding: frame.holding, chips: frame.chips };
        }
        Snap { rect: Rect::default(), holding: false, chips: Vec::new() }
    }
}

struct External {
    api: &'static api::GridApi,
    state: NonNull<c_void>,
}

impl External {
    /// 已登记的 DLL 保持映射至进程退出，因此函数表比网格会话活得更久。
    fn open(area: Rect, en: bool) -> Option<Self> {
        let module = crate::plugin_host::module("screen_search")?;
        let entry: api::Entry = unsafe { module.symbol(api::SYMBOL)? };
        let api = unsafe { entry().as_ref()? };
        let state = NonNull::new(unsafe { (api.create)(to_rect(area), u8::from(en)) })?;
        Some(Self { api, state })
    }
}

impl Drop for External {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.state.as_ptr()) };
    }
}

/// 忽略 ABI 未定义的鼠标动作和参数。
fn from_step(step: api::Step) -> Step {
    let mode = match step.mode {
        api::STAY => return Step::Stay,
        api::EXIT => return Step::Exit,
        api::DO | api::GO => step.mode,
        _ => return Step::Pass,
    };
    let pt = point(step.first);
    let action = match step.action {
        api::CLICK if step.button <= 2 && (1..=3).contains(&step.count) => {
            Act::Click { pt, button: step.button, count: step.count }
        }
        api::HOVER => Act::Hover(pt),
        api::DRAG => Act::Drag { from: pt, to: point(step.second) },
        api::PRESS if step.count <= 1 => Act::Press { pt, down: step.count != 0 },
        _ => return Step::Exit,
    };
    if mode == api::DO { Step::Do(action) } else { Step::Go(action) }
}

/// DLL 的借用文本在回调返回前转换成宿主拥有的字符串。
unsafe extern "C" fn copy_chip(
    context: *mut c_void,
    key: *const u8,
    key_len: usize,
    text: *const u8,
    text_len: usize,
) {
    if key.is_null() || text.is_null() || key_len > 1024 || text_len > 1024 {
        return;
    }
    let chips = unsafe { &mut *context.cast::<Vec<Chip>>() };
    if chips.len() >= 64 {
        return;
    }
    let key = unsafe { core::slice::from_raw_parts(key, key_len) };
    let text = unsafe { core::slice::from_raw_parts(text, text_len) };
    if let (Ok(key), Ok(text)) = (core::str::from_utf8(key), core::str::from_utf8(text)) {
        chips.push(chip(key, text));
    }
}
