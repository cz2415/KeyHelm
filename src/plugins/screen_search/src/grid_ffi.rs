//! 屏幕搜索 DLL 的九宫格模式接口，宿主负责覆盖层和输入队列。

use core::ffi::c_void;
use keyhelm_plugin_api::grid as api;

use crate::grid_engine as engine;
use crate::util::{Pt, Rect};

static GRID_API: api::GridApi = api::GridApi { create, destroy, feed, holding, snap };

/// 返回与插件生命周期相同的函数表。
#[no_mangle]
pub extern "C" fn keyhelm_grid_v1() -> *const api::GridApi {
    &GRID_API
}

/// 在 DLL 端分配网格会话。
unsafe extern "C" fn create(area: api::Rect, en: u8) -> *mut c_void {
    let area = Rect::new(area.l, area.t, area.r, area.b);
    Box::into_raw(Box::new(engine::Session::new(area, en != 0))).cast()
}

/// 网格会话始终由同一 DLL 回收。
unsafe extern "C" fn destroy(session: *mut c_void) {
    drop(unsafe { Box::from_raw(session.cast::<engine::Session>()) });
}

/// 把网格状态机结果转成不带所有权的 ABI 数据。
unsafe extern "C" fn feed(session: *mut c_void, code: u32, bits: u8) -> api::Step {
    use crate::logic::{Act, Mods, Step};

    let session = unsafe { &mut *session.cast::<engine::Session>() };
    let mods = Mods { shift: bits & api::SHIFT != 0, ctrl: bits & api::CTRL != 0, alt: false };
    let (mode, action) = match session.feed(code, mods) {
        Step::Pass => (api::PASS, None),
        Step::Stay => (api::STAY, None),
        Step::Exit => (api::EXIT, None),
        Step::Do(action) => (api::DO, Some(action)),
        Step::Go(action) => (api::GO, Some(action)),
    };
    match action {
        Some(Act::Click { pt, button, count }) => {
            api::Step { mode, action: api::CLICK, first: point(pt), button, count, ..Default::default() }
        }
        Some(Act::Hover(pt)) => {
            api::Step { mode, action: api::HOVER, first: point(pt), ..Default::default() }
        }
        Some(Act::Drag { from, to }) => {
            api::Step { mode, action: api::DRAG, first: point(from), second: point(to), ..Default::default() }
        }
        Some(Act::Press { pt, down }) => {
            api::Step { mode, action: api::PRESS, first: point(pt), count: u8::from(down), ..Default::default() }
        }
        None => api::Step { mode, ..Default::default() },
    }
}

/// 读出挂起的拖拽状态，以便宿主退出时释放鼠标按键。
unsafe extern "C" fn holding(session: *const c_void) -> u8 {
    u8::from(unsafe { &*session.cast::<engine::Session>() }.holding())
}

/// 提示内容由宿主在回调中复制，跨 DLL 仅返回矩形和标志。
unsafe extern "C" fn snap(
    session: *const c_void,
    sink: api::ChipSink,
    context: *mut c_void,
) -> api::Frame {
    let frame = unsafe { &*session.cast::<engine::Session>() }.snap();
    for chip in frame.chips {
        unsafe { sink(context, chip.key.as_ptr(), chip.key.len(), chip.text.as_ptr(), chip.text.len()) };
    }
    let Rect { l, t, r, b } = frame.rect;
    api::Frame { rect: api::Rect::new(l, t, r, b), holding: u8::from(frame.holding) }
}

/// 保证 ABI 只传递固定宽度的坐标。
fn point(pt: Pt) -> api::Point {
    api::Point::new(pt.x, pt.y)
}
