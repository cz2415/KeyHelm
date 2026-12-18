//! 线程间的共享状态、界面消息分发和覆盖层绘制。

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::Mutex;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::config::Config;
use crate::gfx::{fill, frame, premul, round_fill, round_frame, Text, FONT_LABEL, FONT_STATUS};
use crate::plugins::grid;
use crate::logic::Chip;
use crate::overlay::Overlay;
use crate::plugins::screen_search::{logic::Hint, ControlsOut, OcrOut, ScanKind, Scanner};
use crate::util::{Hw, Pt, Rect};

pub const WM_RENDER: u32 = WM_APP + 1;
pub const WM_SCAN: u32 = WM_APP + 2;
/// 界面线程 -> 钩子线程: 扫描结束.
pub const WM_SCAN_DONE: u32 = WM_APP + 3;
pub const WM_QUIT_REQ: u32 = WM_APP + 4;
/// 设置变了: 界面线程换字体.
pub const WM_CONFIG: u32 = WM_APP + 5;
/// 屏幕搜索结束，在界面线程释放本次扫描的引擎和 COM。
const WM_SCREEN_CANCEL: u32 = WM_APP + 8;

// 不跟着设置变的配色: 提示条.
const BAR: [u8; 4] = [24, 24, 29, 242];
const BAR_EDGE: [u8; 4] = [72, 72, 82, 255];
const CAP: [u8; 4] = [68, 68, 78, 255];
const BAR_INK: [u8; 4] = [234, 234, 240, 255];
const BAR_TEXT: [u8; 4] = [172, 172, 182, 255];

/// 标签的样子: 设置里能改的那几样, 换算到当前的缩放.
#[derive(Clone, Copy)]
pub struct Style {
    /// 进了模式之后盖在目标窗口上的遮罩, 预乘 BGRA. 0 就是不盖.
    pub mask: u32,
    pub pill: [u8; 4],
    /// 不匹配当前输入的标签: 同样的底色, 更透明.
    pub pill_dim: [u8; 4],
    pub ink: [u8; 4],
    pub ink_dim: [u8; 4],
    /// 文字格标签 (文本区切出来的格子) 的底色, 和它变淡时的一样.
    pub tile: [u8; 4],
    pub tile_dim: [u8; 4],
    /// 醒目标签的 1 像素描边.
    pub edge: [u8; 4],
    /// 标签左右内边距, 物理像素.
    pub kpad: i32,
    /// 标签上下内边距, 物理像素.
    pub vpad: i32,
    /// 标签圆角, 物理像素.
    pub radius: i32,
}

impl Style {
    pub fn new(cfg: &Config, sc: f32) -> Style {
        let kpad = (cfg.pad as f32 * sc).round() as i32;
        let edge = |c: u8| (c as u16 * 3 / 7).max(112) as u8;
        // 变淡的标签: 同样的颜色, 不到一半的透明度
        let dim = |a: u8| (a as u16 * 11 / 25) as u8;
        let tile = [cfg.tile[0], cfg.tile[1], cfg.tile[2], cfg.pill[3]];
        Style {
            mask: premul(cfg.mask),
            pill: cfg.pill,
            pill_dim: [cfg.pill[0], cfg.pill[1], cfg.pill[2], dim(cfg.pill[3])],
            ink: cfg.ink,
            ink_dim: [
                (cfg.ink[0] as u16 * 3 / 4) as u8,
                (cfg.ink[1] as u16 * 3 / 4) as u8,
                (cfg.ink[2] as u16 * 3 / 4) as u8,
                cfg.ink[3],
            ],
            tile,
            tile_dim: [tile[0], tile[1], tile[2], dim(tile[3])],
            edge: [edge(cfg.ink[0]), edge(cfg.ink[1]), edge(cfg.ink[2]), 255],
            kpad,
            vpad: (kpad / 2).max(1),
            radius: (cfg.radius as f32 * sc).round() as i32,
        }
    }
}

/// 覆盖层此刻该显示的内容. 只装 Arc 和矩形, 克隆很便宜.
#[derive(Clone)]
pub enum View {
    Empty,
    /// 正在扫描。切换标签模式时沿用上一帧，等扫描结束后一次换上新标签。
    Loading {
        text: String,
        keep_frame: bool,
    },
    Hints {
        /// 目标窗口在屏幕上的范围; 标签只会在它里面, 覆盖层也只铺这么大.
        area: Rect,
        /// 所有标签整体挪了多少.
        shift: Pt,
        hints: Arc<Vec<Hint>>,
        /// 和已输入前缀匹配的标签保持醒目, 其余变淡.
        active: Arc<Vec<bool>>,
        chips: Arc<Vec<Chip>>,
    },
    /// 网格铺满目标所在屏幕的工作区.
    Grid {
        rect: Rect,
        holding: bool,
        chips: Arc<Vec<Chip>>,
    },
}

impl View {
    /// 主体覆盖层 (标签 / 网格) 要铺的范围, 屏幕坐标. 空表示不用铺.
    fn body(&self) -> Rect {
        match self {
            View::Empty | View::Loading { .. } => Rect::default(),
            View::Hints { area, .. } => *area,
            View::Grid { rect, .. } => *rect,
        }
    }

    /// 底部提示条的内容.
    pub fn chips(&self) -> std::borrow::Cow<'_, [Chip]> {
        match self {
            View::Empty => std::borrow::Cow::Borrowed(&[]),
            View::Loading { text, .. } => {
                std::borrow::Cow::Owned(vec![Chip { key: String::new(), text: text.clone() }])
            }
            View::Hints { chips, .. } | View::Grid { chips, .. } => std::borrow::Cow::Borrowed(chips),
        }
    }
}

pub struct Shared {
    pub view: Mutex<View>,
    /// 目标窗口所在显示器的工作区, 提示条贴在它的底部.
    pub anchor: Mutex<Rect>,
    /// 现在生效的设置. 改设置时整个换掉, 再给界面线程发 WM_CONFIG.
    pub cfg: Mutex<Arc<Config>>,
    pub scan: Mutex<Option<Result<ControlsOut, String>>>,
    /// 文字识别的结果 (图像检测).
    pub ocr: Mutex<Option<Result<OcrOut, String>>>,
    /// 新请求替换旧请求。异步扫描只发布当前请求的结果。
    scan_id: AtomicUsize,
    /// 置位后正在进行的扫描尽快收手.
    pub cancel: AtomicBool,
    /// 尚未被界面线程取走的请求，包括本次扫描所需的标签状态。
    scan_kind: Mutex<Option<ScanKind>>,
    pub target: AtomicIsize,
    pub ui_hwnd: AtomicIsize,
    pub ctrl_hwnd: AtomicIsize,
    /// 自测用: 探针键 F24 到达钩子的时刻 (纳秒, 相对 epoch).
    #[cfg(any(test, feature = "diagnostics"))]
    pub f24_ns: AtomicU64,
    /// 自测用: 最近一帧 (绘制 + 推上屏幕) 花的时间, 微秒.
    pub frame_us: AtomicU64,
    pub epoch: Instant,
    pub budget: Duration,
    /// 键盘鼠标插件在钩子和输入线程间共用的移动状态。
    pub(crate) mouse: crate::plugins::mouse::Control,
    /// 钩子和输入线程共享的合成键状态。
    pub(crate) keyboard: crate::input::Keyboard,
    /// 常驻宿主为空时只保存接收端；首个输入插件启用才启动输入线程。
    resident_input: Mutex<Option<Receiver<crate::input::Cmd>>>,
    input_thread: Mutex<Option<JoinHandle<()>>>,
}

impl Shared {
    pub fn new(budget: Duration) -> Arc<Shared> {
        Arc::new(Shared {
            view: Mutex::new(View::Empty),
            anchor: Mutex::new(Rect::default()),
            cfg: Mutex::new(Arc::new(Config::default())),
            scan: Mutex::new(None),
            ocr: Mutex::new(None),
            scan_id: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
            scan_kind: Mutex::new(None),
            target: AtomicIsize::new(0),
            ui_hwnd: AtomicIsize::new(0),
            ctrl_hwnd: AtomicIsize::new(0),
            #[cfg(any(test, feature = "diagnostics"))]
            f24_ns: AtomicU64::new(0),
            frame_us: AtomicU64::new(0),
            epoch: Instant::now(),
            budget,
            mouse: Default::default(),
            keyboard: Default::default(),
            resident_input: Mutex::new(None),
            input_thread: Mutex::new(None),
        })
    }

    /// 接收端交由常驻宿主管理。诊断入口继续使用自己的独立队列。
    pub(crate) fn resident_queue(&self) -> Sender<crate::input::Cmd> {
        let (sender, receiver) = mpsc::channel();
        *self.resident_input.lock().unwrap() = Some(receiver);
        sender
    }

    /// 在应用配置时启动所需服务。钩子回调只提交消息，不创建或等待线程。
    pub(crate) fn prepare_services(self: &Arc<Self>, cfg: &Config) {
        let overlay = cfg.plugins.mode_enabled(crate::keys::Builtin::Grid)
            || cfg.plugins.mode_enabled(crate::keys::Builtin::Hints);
        if overlay || cfg.plugins.mouse_enabled() || cfg.plugins.remap_enabled() {
            if let Some(receiver) = self.resident_input.lock().unwrap().take() {
                let thread = crate::input::spawn_loop(receiver, self.clone());
                *self.input_thread.lock().unwrap() = Some(thread);
            }
        }
        if overlay && self.ui_hwnd.compare_exchange(0, -2, AcqRel, Acquire).is_ok() {
            let ui = self.clone();
            if std::thread::Builder::new().name("overlay".into()).stack_size(512 * 1024)
                .spawn(move || ui_loop(ui)).is_err()
            {
                self.ui_hwnd.store(0, Release);
                return;
            }
            let start = Instant::now();
            while self.ui_hwnd.load(Acquire) == -2 && start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// 等输入队列结束，让仍按住的按钮有机会释放。
    pub(crate) fn finish_resident(&self) {
        if let Some(thread) = self.input_thread.lock().unwrap().take() {
            let _ = thread.join();
        }
        quit_ui(self);
    }

    pub fn now_ns(&self) -> u64 {
        self.epoch.elapsed().as_nanos() as u64
    }

    /// 换一份设置: 各线程下次用的时候自然读到新的, 界面线程另外要换字体.
    pub fn set_config(&self, cfg: Arc<Config>) {
        *self.cfg.lock().unwrap() = cfg;
        let ui = self.ui_hwnd.load(Relaxed);
        if ui > 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(ui as *mut c_void)), WM_CONFIG, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// 开始新检测，作废上一次的结果及未处理的完成通知。
    pub(crate) fn begin_screen_scan(&self, kind: ScanKind) -> usize {
        let mut request = self.scan_kind.lock().unwrap();
        let id = self.scan_id.fetch_add(1, AcqRel).wrapping_add(1);
        self.clear_screen_results();
        *request = Some(kind);
        self.cancel.store(false, Release);
        id
    }

    /// 取消当前检测，清除结果并通知界面线程释放扫描引擎。
    pub fn cancel_screen_scan(&self) {
        self.cancel.store(true, Release);
        self.scan_id.fetch_add(1, AcqRel);
        *self.scan_kind.lock().unwrap() = None;
        self.clear_screen_results();
        let ui = self.ui_hwnd.load(Relaxed);
        if ui > 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(ui as *mut c_void)), WM_SCREEN_CANCEL, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// 在作废请求后丢弃结果。界面线程在持有同一把锁时复查请求编号。
    fn clear_screen_results(&self) {
        *self.scan.lock().unwrap() = None;
        *self.ocr.lock().unwrap() = None;
    }

    /// 旧消息不能取走新请求。持有请求锁时复核编号，随后转移请求所有权。
    fn take_screen_request(&self, scan_id: usize) -> Option<ScanKind> {
        let mut request = self.scan_kind.lock().unwrap();
        if self.screen_scan_cancelled(scan_id) {
            return None;
        }
        request.take()
    }

    /// 识别仍属于当前请求时才继续处理或发布结果。
    pub(crate) fn screen_scan_cancelled(&self, scan_id: usize) -> bool {
        self.cancel.load(Acquire) || scan_id != self.scan_id.load(Acquire)
    }

    /// 让钩子单测记录请求代次，验证模式切换会使旧请求失效。
    #[cfg(test)]
    pub(crate) fn screen_scan_id(&self) -> usize {
        self.scan_id.load(Relaxed)
    }
}

/// 在宿主或诊断入口关闭时停止界面线程。
pub fn quit_ui(shared: &Shared) {
    let ui = shared.ui_hwnd.load(Relaxed);
    if ui > 0 {
        unsafe {
            let tid = GetWindowThreadProcessId(HWND(ui as *mut c_void), None);
            if tid != 0 {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// 设置里的字体名, 转成以 0 结尾的 UTF-16.
fn font_family(shared: &Shared) -> Vec<u16> {
    let mut v: Vec<u16> = shared.cfg.lock().unwrap().font.encode_utf16().collect();
    v.push(0);
    v
}

/// 标签字号, 换算到物理像素.
fn font_px(shared: &Shared, sc: f32) -> i32 {
    let px = shared.cfg.lock().unwrap().font_px;
    ((px as f32 * sc).round() as i32).max(8)
}

unsafe extern "system" fn quiet_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 界面线程处理覆盖层和扫描。屏幕搜索按需创建界面线程所属的扫描引擎。
pub fn ui_loop(shared: Arc<Shared>) {
    unsafe {
        let inst = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or_default());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(quiet_proc),
            hInstance: inst,
            lpszClassName: w!("KeyHelm_ui"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("KeyHelm_ui"),
            w!("KeyHelm_ui"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(inst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                shared.ui_hwnd.store(-1, Relaxed);
                return;
            }
        };
        shared.ui_hwnd.store(hwnd.0 as isize, Relaxed);

        let dpi = GetDpiForSystem();
        let sc = dpi as f32 / 96.0;
        let mut scanner = None;
        // 两块覆盖层: 主体 (标签或网格) 只铺目标窗口那么大, 提示条是另一个小窗口.
        // 模式结束后都释放, 空闲时不占内存.
        let mut body: Option<Overlay> = None;
        let mut bar: Option<Overlay> = None;
        // 字体跟着设置走. 设置一变 (WM_CONFIG) 或模式结束, 暂存区就扔了, 下一帧重建.
        let mut text: Option<Text> = None;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_QUIT {
                break;
            }
            match msg.message {
                WM_CONFIG => text = None,
                WM_SCREEN_CANCEL => scanner = None,
                WM_RENDER => {
                    let view = shared.view.lock().unwrap().clone();
                    if matches!(view, View::Loading { keep_frame: true, .. }) {
                        continue;
                    }
                    if matches!(view, View::Empty) {
                        body = None;
                        bar = None;
                        text = None;
                        scanner = None;
                    } else {
                        if text.is_none() {
                            // CreateFontW 会把字体名拷走, 这块 UTF-16 用完就能放
                            let family = font_family(&shared);
                            text = Text::new(2048, 64, PCWSTR(family.as_ptr()), font_px(&shared, sc));
                        }
                        let st = Style::new(&shared.cfg.lock().unwrap(), sc);
                        let t0 = Instant::now();
                        let area = view.body();
                        if area.is_empty() {
                            body = None;
                        } else {
                            if body.is_none() {
                                body = Overlay::new(area);
                            }
                            if let (Some(o), Some(t)) = (body.as_mut(), text.as_mut()) {
                                o.fit(area);
                                let (w, h) = (o.cv.w, o.cv.h);
                                draw_body(o.cv.px(), w, h, t, &view, o.area.top_left(), sc, &st);
                                o.present();
                            }
                        }
                        let work = *shared.anchor.lock().unwrap();
                        if let Some(t) = text.as_mut() {
                            let b = bar_layout(t, &view.chips(), (1500.0 * sc) as i32, sc);
                            let at = place_bar(work, b.w, b.h, sc);
                            if bar.is_none() {
                                bar = Overlay::new(at);
                            }
                            if let Some(o) = bar.as_mut() {
                                o.fit(at);
                                let (w, h) = (o.cv.w, o.cv.h);
                                draw_bar(o.cv.px(), w, h, t, &b, sc);
                                o.present();
                            }
                        }
                        shared.frame_us.store(t0.elapsed().as_micros() as u64, Relaxed);
                    }
                }
                WM_SCAN => {
                    let scan_id = msg.wParam.0;
                    let cancelled = || shared.screen_scan_cancelled(scan_id);
                    let Some(kind) = shared.take_screen_request(scan_id) else { continue };
                    let scanner = scanner.get_or_insert_with(Scanner::new);
                    let target = Hw(shared.target.load(Relaxed)).get();
                    match kind {
                        ScanKind::Image { base } => {
                            // 截屏排除覆盖层，旧标签照常显示，等新结果就绪再替换。
                            // 系统不支持排除时，先撤掉覆盖层，避免把标签认成文字。
                            let mut hidden = true;
                            for o in [body.as_ref(), bar.as_ref()].into_iter().flatten() {
                                hidden &= o.hide_from_capture(true);
                            }
                            if !hidden {
                                body = None;
                                bar = None;
                            }
                            let _ = DwmFlush();
                            let res = scanner.read_image(target, &base, cancelled);
                            for o in [body.as_ref(), bar.as_ref()].into_iter().flatten() {
                                o.hide_from_capture(false);
                            }
                            let mut out = shared.ocr.lock().unwrap();
                            if cancelled() {
                                continue;
                            }
                            *out = Some(res);
                        }
                        ScanKind::Controls { inputs_only } => {
                            let res = scanner.read_controls(target, shared.budget, inputs_only, cancelled);
                            let mut out = shared.scan.lock().unwrap();
                            if cancelled() {
                                continue;
                            }
                            *out = Some(res);
                        }
                    }
                    let ctrl = shared.ctrl_hwnd.load(Relaxed);
                    if ctrl != 0 {
                        let _ = PostMessageW(
                            Some(HWND(ctrl as *mut c_void)),
                            WM_SCAN_DONE,
                            WPARAM(scan_id),
                            LPARAM(0),
                        );
                    }
                }
                WM_QUIT_REQ => break,
                _ => {}
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(body);
        drop(bar);
        drop(text);
        drop(scanner);
        let _ = DestroyWindow(hwnd);
    }
}

/// 提示条的内容: 每一格 (按键和说明) 和它在条里的位置, 以及条的尺寸.
pub struct Bar {
    pub items: Vec<(Rect, Chip)>,
    pub w: i32,
    pub h: i32,
}

fn bar_metrics(tx: &Text, sc: f32) -> (i32, i32, i32, i32, i32, i32) {
    // 字的墨迹高, 条内边距, 键帽在字上下加的高度 (合计), 帽和说明的间距, 格和格的间距, 行距
    (tx.ink_h(FONT_STATUS), (6.0 * sc) as i32, (7.0 * sc) as i32, (5.0 * sc) as i32, (14.0 * sc) as i32, (4.0 * sc) as i32)
}

/// 提示条排成一行, 放不下就折行, 每一行居中. `max_w` 是最宽到多少.
pub fn bar_layout(tx: &Text, chips: &[Chip], max_w: i32, sc: f32) -> Bar {
    let (th, pad, kpad, gap, space, leading) = bar_metrics(tx, sc);
    let cap_h = th + kpad;
    let inner = (max_w - pad * 2).max(60);
    let mut rows: Vec<Vec<(usize, i32)>> = vec![Vec::new()];
    let mut widths = Vec::with_capacity(chips.len());
    let mut x = 0i32;
    for (i, c) in chips.iter().enumerate() {
        let tw = tx.measure(&c.text, FONT_STATUS).0;
        let w = if c.key.is_empty() {
            tw
        } else {
            tx.measure(&c.key, FONT_STATUS).0 + kpad * 2 + gap + tw
        };
        if x > 0 && x + space + w > inner {
            rows.push(Vec::new());
            x = 0;
        } else if x > 0 {
            x += space;
        }
        rows.last_mut().expect("a row").push((i, x));
        widths.push(w);
        x += w;
    }
    let row_w = |row: &Vec<(usize, i32)>| row.last().map(|&(i, x)| x + widths[i]).unwrap_or(0);
    let widest = rows.iter().map(row_w).max().unwrap_or(0);
    let mut items = Vec::with_capacity(chips.len());
    for (n, row) in rows.iter().enumerate() {
        let x0 = (widest - row_w(row)) / 2;
        let y = pad + n as i32 * (cap_h + leading);
        items.extend(row.iter().map(|&(i, x)| (Rect::wh(pad + x0 + x, y, widths[i], cap_h), chips[i].clone())));
    }
    Bar { items, w: widest + pad * 2, h: rows.len() as i32 * cap_h + (rows.len() as i32 - 1) * leading + pad * 2 }
}

/// 提示条放哪 (屏幕坐标): 工作区底部居中.
pub fn place_bar(work: Rect, w: i32, h: i32, sc: f32) -> Rect {
    let gap = (10.0 * sc) as i32;
    let x = (work.center().x - w / 2).clamp(work.l, (work.r - w).max(work.l));
    Rect::wh(x, (work.b - h - gap).max(work.t), w, h)
}

/// 画提示条. 画布正好是它的大小.
pub fn draw_bar(buf: &mut [u32], w: i32, h: i32, tx: &mut Text, bar: &Bar, sc: f32) {
    let (_, _, kpad, gap, _, _) = bar_metrics(tx, sc);
    let all = Rect::wh(0, 0, w, h);
    round_fill(buf, w, h, all, (8.0 * sc) as i32, BAR);
    round_frame(buf, w, h, Rect::wh(0, 0, w - 1, h - 1), (8.0 * sc) as i32, BAR_EDGE, 1);
    for (r, c) in &bar.items {
        let y = tx.center_y(r.t, r.h(), FONT_STATUS);
        if c.key.is_empty() {
            tx.draw(buf, w, h, Pt::new(r.l, y), &c.text, BAR_TEXT, FONT_STATUS);
            continue;
        }
        let kw = tx.measure(&c.key, FONT_STATUS).0 + kpad * 2;
        round_fill(buf, w, h, Rect::wh(r.l, r.t, kw, r.h()), (4.0 * sc) as i32, CAP);
        tx.draw(buf, w, h, Pt::new(r.l + kpad, y), &c.key, BAR_INK, FONT_STATUS);
        tx.draw(buf, w, h, Pt::new(r.l + kw + gap, y), &c.text, BAR_TEXT, FONT_STATUS);
    }
}

/// 控件优先对齐点击点。屏幕文字优先放到行首左侧，重叠时改用空余位置。
fn place_label(
    targets: &[Rect],
    index: usize,
    center: Option<Pt>,
    (bw, bh): (i32, i32),
    (w, h): (i32, i32),
    placed: &[Rect],
) -> Rect {
    let r = targets[index];
    let (l, t, rr, b) = (r.l.max(0), r.t.max(0), r.r.min(w), r.b.min(h));
    let put = |x: i32, y: i32| Rect::wh(x.clamp(0, (w - bw).max(0)), y.clamp(0, (h - bh).max(0)), bw, bh);
    let mut spots = [
        put(l, t),
        put(rr - bw, t),
        put(l, b - bh),
        put(rr - bw, b - bh),
        put(l, t - bh - 2),
        put(l, b + 2),
        put(rr - bw, t - bh - 2),
        put(rr - bw, b + 2),
        put(l, t - bh * 2 - 2),
        put(l, b + bh + 2),
        put(l - bw - 2, t),
        put(l - bw * 2 - 4, t),
    ];
    if center.is_none() && r.w() > bh * 6 {
        // 行首左侧被上一段文字占用时，改试更靠左的位置。
        let clear = |c: Rect| !targets.iter().enumerate().any(|(i, other)| i != index && !other.intersect(c).is_empty());
        match [clear(spots[10]), clear(spots[11])] {
            [true, _] => spots.rotate_right(2),
            [false, true] => {
                spots.swap(10, 11);
                spots.rotate_right(2);
            }
            _ => {}
        }
    }
    let preferred = center.map(|p| put(p.x - bw / 2, p.y - bh / 2));
    let candidates = preferred.into_iter().chain(spots);
    candidates
        .clone()
        .find(|c| placed.iter().all(|p| p.intersect(*c).is_empty()))
        // 所有位置都有重叠时，选重叠面积最小的。
        .unwrap_or_else(|| {
            let covered = |c: &Rect| placed.iter().map(|p| p.intersect(*c).area()).sum::<i64>();
            candidates.min_by_key(covered).expect("at least one label position")
        })
}

/// 把主体画到画布上: 标签或者网格. `origin` 是画布左上角的屏幕坐标, `sc` 是缩放比例, `st` 是标签的样子.
pub fn draw_body(buf: &mut [u32], w: i32, h: i32, tx: &mut Text, view: &View, origin: Pt, sc: f32, st: &Style) {
    // 底色就是遮罩: 盖在目标窗口上, 让标签更醒目
    buf.fill(st.mask);
    match view {
        View::Empty | View::Loading { .. } => {}
        View::Hints { hints, active, shift, .. } => {
            // 牌的高度贴着字的墨迹走, 不按字体的行高 (雅黑的行高比字高出一大截)
            let bh = tx.ink_h(FONT_LABEL) + st.vpad * 2;
            let radius = st.radius;
            // 匹配的标签先占位, 保证它们不被变淡的标签挤开
            let mut order: Vec<usize> = (0..hints.len()).collect();
            order.sort_by_key(|&i| !active.get(i).copied().unwrap_or(false));
            let mut placed: Vec<Rect> = Vec::with_capacity(hints.len());
            let mut boxes: Vec<Rect> = vec![Rect::default(); hints.len()];
            let mut names: Vec<String> = vec![String::new(); hints.len()];
            let (dx, dy) = (-origin.x + shift.x, -origin.y + shift.y);
            let rects: Vec<Rect> = hints.iter().map(|h| h.rect.moved(dx, dy)).collect();
            for &i in &order {
                let hint = &hints[i];
                let name = hint.label.to_uppercase();
                let bw = (tx.measure(&name, FONT_LABEL).0 + st.kpad * 2).max(bh);
                names[i] = name;
                // 从屏幕坐标取中心再平移，与负坐标显示器上的点击点也一致。
                let center = (!hint.screen_text).then(|| {
                    let pt = hint.rect.center();
                    Pt::new(pt.x + dx, pt.y + dy)
                });
                let chosen = place_label(&rects, i, center, (bw, bh), (w, h), &placed);
                placed.push(chosen);
                boxes[i] = chosen;
            }
            // 变淡的先画, 匹配的后画 (盖在上面)
            for pass in 0..2 {
                for (i, hnt) in hints.iter().enumerate() {
                    let on = active.get(i).copied().unwrap_or(false);
                    if u8::from(on) != pass {
                        continue;
                    }
                    let b = boxes[i];
                    let (bg, ink) = if hnt.tile {
                        (if on { st.tile } else { st.tile_dim }, if on { st.ink } else { st.ink_dim })
                    } else if on {
                        (st.pill, st.ink)
                    } else {
                        (st.pill_dim, st.ink_dim)
                    };
                    round_fill(buf, w, h, b, radius, bg);
                    if on {
                        round_frame(buf, w, h, b, radius, st.edge, 1);
                    }
                    let tw = tx.measure(&names[i], FONT_LABEL).0;
                    tx.draw(buf, w, h, Pt::new(b.l + (b.w() - tw) / 2, tx.center_y(b.t, b.h(), FONT_LABEL)), &names[i], ink, FONT_LABEL);
                }
            }
        }
        View::Grid { rect, holding, .. } => {
            let dim = [0, 0, 0, 120];
            let r = rect.moved(-origin.x, -origin.y);
            let (t, b, l, rr) = (r.t.max(0), r.b.max(0), r.l.max(0), r.r.max(0));
            fill(buf, w, h, Rect::wh(0, 0, w, t), dim);
            fill(buf, w, h, Rect::wh(0, b, w, h), dim);
            fill(buf, w, h, Rect::wh(0, t, l, b), dim);
            fill(buf, w, h, Rect::wh(rr, t, w, b), dim);
            let r = r.intersect(Rect::wh(0, 0, w, h));
            if r.is_empty() {
                return;
            }
            let accent = if *holding { [110, 220, 140, 255] } else { [255, 255, 255, 150] };
            frame(buf, w, h, r, accent, (2.0 * sc).round() as i32);
            let ink = tx.ink_h(FONT_LABEL);
            let (kw, kh) = (ink + (16.0 * sc) as i32, ink + (10.0 * sc) as i32);
            for row in 0..3usize {
                for col in 0..3usize {
                    let c = grid::zoom(*rect, col as i32, row as i32).moved(-origin.x, -origin.y);
                    if col > 0 {
                        fill(buf, w, h, Rect::wh(c.l, r.t + 2, 1, r.h() - 4), [255, 255, 255, 120]);
                    }
                    if row > 0 {
                        fill(buf, w, h, Rect::wh(r.l + 2, c.t, r.w() - 4, 1), [255, 255, 255, 120]);
                    }
                    let k = Rect::wh(c.center().x - kw / 2, c.center().y - kh / 2, kw, kh);
                    round_fill(buf, w, h, k, (5.0 * sc) as i32, CAP);
                    let name = ((grid::KEYS[row][col] | 0x20) as char).to_string().to_uppercase();
                    let tw = tx.measure(&name, FONT_LABEL).0;
                    tx.draw(
                        buf,
                        w,
                        h,
                        Pt::new(k.center().x - tw / 2, tx.center_y(k.t, kh, FONT_LABEL)),
                        &name,
                        BAR_INK,
                        FONT_LABEL,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_screen_scan_invalidates_callbacks_even_after_reopening() {
        let shared = Shared::new(Duration::from_millis(500));
        let stale = shared.begin_screen_scan(ScanKind::Image { base: Arc::default() });
        *shared.ocr.lock().unwrap() = Some(Err("test".into()));
        assert!(!shared.screen_scan_cancelled(stale));
        shared.cancel_screen_scan();
        assert!(shared.screen_scan_cancelled(stale));
        assert!(shared.ocr.lock().unwrap().is_none());

        let current = shared.begin_screen_scan(ScanKind::Controls { inputs_only: true });
        assert!(!shared.screen_scan_cancelled(current));
        assert!(shared.screen_scan_cancelled(stale));
        assert!(shared.take_screen_request(stale).is_none());
        assert!(matches!(shared.take_screen_request(current), Some(ScanKind::Controls { inputs_only: true })));
        assert!(shared.take_screen_request(current).is_none());
    }

    #[test]
    fn control_label_is_centered_and_moves_aside_when_occupied() {
        let targets = [Rect::wh(100, 50, 240, 60)];
        let center = Some(targets[0].center());
        let centered = Rect::wh(200, 70, 40, 20);
        assert_eq!(place_label(&targets, 0, center, (40, 20), (500, 200), &[]), centered);
        assert_eq!(
            place_label(&targets, 0, center, (40, 20), (500, 200), &[centered]),
            Rect::wh(100, 50, 40, 20),
        );
    }

    #[test]
    fn centered_label_stays_inside_the_overlay_at_the_edge() {
        let targets = [Rect::wh(0, 0, 10, 10)];
        let center = Some(targets[0].center());
        assert_eq!(
            place_label(&targets, 0, center, (40, 20), (500, 200), &[]),
            Rect::wh(0, 0, 40, 20),
        );
    }

    #[test]
    fn screen_text_label_stays_to_the_left_of_the_line() {
        let targets = [Rect::wh(100, 50, 240, 20)];
        assert_eq!(
            place_label(&targets, 0, None, (40, 20), (500, 200), &[]),
            Rect::wh(58, 50, 40, 20),
        );
    }
}
