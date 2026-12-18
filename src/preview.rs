//! `KeyHelm preview`: 对前台窗口各做一次窗口内检测和图像检测, 把标签和提示条画到截图上存成图,
//! 再走一遍常驻模式的识别路径, 报告识别引擎的内存占用.
//! 只读屏幕, 不显示任何窗口, 不发送任何输入. 用来看外观、识别结果和内存.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, PostMessageW};
use crate::app::{self, View};
use crate::config::Config;
use crate::diag;
use crate::gfx::{self, Canvas, Text};
use crate::logic::chip;
use crate::plugins::screen_search::{
    logic::{build_hints, build_image_hints, Detector, Hint, Picker, TextHit},
    ocr::Ocr,
    uia::Uia,
    ScanKind,
};
use crate::util::{monitor_work, virtual_screen, window_rect, Pt, Rect};

pub fn run(png: &Path, budget: Duration) {
    let png = png.to_path_buf();
    let lines = std::thread::spawn(move || measure(&png, budget))
        .join()
        .unwrap_or_else(|_| vec!["preview thread failed".to_string()]);
    for l in lines {
        diag::say(l);
    }
}

/// `a.png` 加上后缀变成 `a.window.png`.
fn tagged(png: &Path, tag: &str) -> PathBuf {
    let mut s = png.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    s.truncate(s.rfind('.').unwrap_or(s.len()));
    s.push('.');
    s.push_str(tag);
    s.push_str(".png");
    png.with_file_name(s)
}

fn measure(png: &Path, budget: Duration) -> Vec<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut out = Vec::new();
    let hwnd = unsafe { GetForegroundWindow() };
    let area = match window_rect(hwnd).map(|r| r.intersect(virtual_screen())).filter(|r| !r.is_empty()) {
        Some(r) => r,
        None => {
            out.push("no foreground window on screen".to_string());
            return out;
        }
    };
    // 标签的样子、提示条的文字按设置文件里画的来
    let cfg = Config::load();
    let en = cfg.is_en();
    let work = monitor_work(area.center());
    // 截图只取一次, 两种检测都画在它上面
    let shot: Vec<u32> = match Canvas::capture(area) {
        Some(mut c) => c.px().to_vec(),
        None => {
            out.push("screen capture failed".to_string());
            return out;
        }
    };

    let base: Vec<Hint> = match Uia::new().and_then(|u| u.scan(hwnd, budget, &AtomicBool::new(false))) {
        Ok(s) => {
            let hints = build_hints(&s.cands, &s.texts, area);
            out.push(format!(
                "in-window: {} nodes in {} ms{}, {} targets -> {}",
                s.visited,
                s.ms,
                if s.truncated { " (stopped at budget)" } else { "" },
                hints.len(),
                tagged(png, "window").display()
            ));
            let info = if en {
                format!("{} targets · {} ms{}", hints.len(), s.ms, if s.truncated { " (cut off: over the time budget)" } else { "" })
            } else {
                format!("{} 个目标 · {} ms{}", hints.len(), s.ms, if s.truncated { " (超出时间预算, 已截断)" } else { "" })
            };
            draw(&shot, area, work, Detector::Window, hints.clone(), info, &cfg, &tagged(png, "window"));
            hints
        }
        Err(e) => {
            out.push(format!("in-window failed: {e}"));
            Vec::new()
        }
    };

    // 识别引擎: 建一次要多久, 识别过之后占多少, 放掉以后还剩多少
    let mb = |n: usize| n as f64 / 1048576.0;
    let private = || crate::util::mem_info().0;
    let m0 = private();
    let t0 = Instant::now();
    drop(Ocr::new());
    let init = t0.elapsed().as_millis();
    let engine = match Ocr::new() {
        Ok(engine) => engine,
        Err(e) => {
            out.push(format!("OCR is not available: {e}"));
            return out;
        }
    };
    let read = {
        let mut cv = match Canvas::new(area.w(), area.h()) {
            Some(c) => c,
            None => return out,
        };
        cv.px().copy_from_slice(&shot);
        engine.read(&mut cv)
    };
    let m1 = private();
    let language = engine.language();
    drop(engine);
    let m2 = private();
    out.push(format!(
        "ocr init {init} ms; after one recognition: +{:.2} MB private, +{:.2} MB left after the engine is dropped",
        mb(m1.saturating_sub(m0)),
        mb(m2.saturating_sub(m0))
    ));
    match read {
        Ok((hits, ms)) => {
            let words: Vec<TextHit> = hits
                .into_iter()
                .map(|h| TextHit { rect: h.rect.moved(area.l, area.t), text: h.text })
                .collect();
            let n = words.len();
            let hints = build_image_hints(&base, &words, area);
            out.push(format!(
                "image ({language}): {n} text runs in {ms} ms, {} targets -> {}",
                hints.len(),
                tagged(png, "image").display()
            ));
            let info = if en {
                format!("{} targets · {n} text runs · {ms} ms", hints.len())
            } else {
                format!("{} 个目标 · 文字识别 {n} 段 · {ms} ms", hints.len())
            };
            draw(&shot, area, work, Detector::Image, hints, info, &cfg, &tagged(png, "image"));
        }
        Err(e) => out.push(format!("OCR failed: {e}")),
    }
    out.push(resident_path(hwnd, budget));
    out
}

/// 走常驻模式的那条路再识别一次: 起一个真的界面线程, 让它自己截屏、识别, 再结束"模式",
/// 看识别引擎占多少内存、结束后放没放. 全程不显示窗口.
fn resident_path(hwnd: HWND, budget: Duration) -> String {
    let shared = app::Shared::new(budget);
    let ui = shared.clone();
    if std::thread::Builder::new().stack_size(512 * 1024).spawn(move || app::ui_loop(ui)).is_err() {
        return "resident path: could not start the ui thread".to_string();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while shared.ui_hwnd.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let ui_hwnd = shared.ui_hwnd.load(Relaxed);
    if ui_hwnd <= 0 {
        return "resident path: the ui thread did not start".to_string();
    }
    let post = |msg: u32, id: usize| unsafe {
        let _ = PostMessageW(Some(HWND(ui_hwnd as *mut c_void)), msg, WPARAM(id), LPARAM(0));
    };
    shared.target.store(hwnd.0 as isize, Relaxed);
    let scan_id = shared.begin_screen_scan(ScanKind::Image { base: Arc::default() });
    let m0 = crate::util::mem_info().0;
    post(app::WM_SCAN, scan_id);
    let deadline = Instant::now() + Duration::from_secs(8);
    let res = loop {
        if let Some(r) = shared.ocr.lock().unwrap().take() {
            break Some(r);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let m1 = crate::util::mem_info().0;
    // 走常驻路径释放扫描引擎与覆盖层。
    shared.cancel_screen_scan();
    post(app::WM_RENDER, 0);
    std::thread::sleep(Duration::from_millis(400));
    let m2 = crate::util::mem_info().0;
    post(app::WM_QUIT_REQ, 0);
    let mb = |n: usize| n as f64 / 1048576.0;
    match res {
        Some(Ok(o)) => format!(
            "resident path: the ui thread recognized {} text runs in {} ms; +{:.2} MB private with the engine alive, +{:.2} MB after the mode ended",
            o.text_runs,
            o.ms,
            mb(m1.saturating_sub(m0)),
            mb(m2.saturating_sub(m0))
        ),
        Some(Err(e)) => format!("resident path: the ui thread's image scan failed: {e}"),
        None => "resident path: the ui thread did not finish the image scan".to_string(),
    }
}

/// 把一帧标签和提示条画到截图的副本上, 存成图.
fn draw(
    shot: &[u32],
    area: Rect,
    work: Rect,
    detector: Detector,
    hints: Vec<Hint>,
    info: String,
    cfg: &Config,
    png: &Path,
) {
    let (w, h) = (area.w(), area.h());
    let sc = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let family: Vec<u16> = cfg.font.encode_utf16().chain([0]).collect();
    let font_px = ((cfg.font_px as f32 * sc).round() as i32).max(8);
    let st = app::Style::new(cfg, sc);
    let mut p = Picker::new();
    p.en = cfg.is_en();
    p.set(hints, info);
    let s = p.snap(true);
    // 和常驻模式一样, 提示条第二格写现在用的是哪种检测
    let mut chips = s.chips;
    let at = chips.len().min(1);
    let name = detector.name(p.en);
    chips.insert(at, chip("Tab", if p.en { format!("View: {name}") } else { format!("检测: {name}") }));
    let view = View::Hints {
        area,
        shift: s.shift,
        hints: s.hints,
        active: Arc::new(s.active),
        chips: Arc::new(chips),
    };
    let (Some(mut layer), Some(mut tx)) = (Canvas::new(w, h), Text::new(2048, 64, PCWSTR(family.as_ptr()), font_px)) else {
        return;
    };
    {
        let lp = layer.px();
        app::draw_body(lp, w, h, &mut tx, &view, Pt::new(area.l, area.t), sc, &st);
    }
    let bar = app::bar_layout(&tx, &view.chips(), (1500.0 * sc) as i32, sc);
    let at = app::place_bar(work, bar.w, bar.h, sc);
    if let Some(mut bcv) = Canvas::new(bar.w, bar.h) {
        app::draw_bar(bcv.px(), bar.w, bar.h, &mut tx, &bar, sc);
        blit(&mut layer, &mut bcv, at.l - area.l, at.t - area.t);
    }
    let Some(mut cv) = Canvas::new(w, h) else { return };
    cv.px().copy_from_slice(shot);
    {
        let lp = layer.px();
        for (d, s) in cv.px().iter_mut().zip(lp.iter()) {
            *d = gfx::over(*d, *s);
        }
    }
    match gfx::write_png(png, w, h, cv.px()) {
        Ok(()) => {}
        Err(e) => diag::say(format!("could not write {}: {e}", png.display())),
    }
}

/// 把 `src` 整块拷进 `dst` 的 (x0, y0) 处, 超出 `dst` 的部分裁掉.
fn blit(dst: &mut Canvas, src: &mut Canvas, x0: i32, y0: i32) {
    let (sw, sh) = (src.w as usize, src.h as usize);
    let (dw, dh) = (dst.w, dst.h);
    let s = src.px();
    let d = dst.px();
    for y in 0..sh {
        let dy = y0 + y as i32;
        if dy < 0 || dy >= dh {
            continue;
        }
        let lx = x0.max(0);
        let rx = (x0 + sw as i32).min(dw);
        if rx <= lx {
            continue;
        }
        let to = (dy * dw + lx) as usize;
        let from = y * sw + (lx - x0) as usize;
        d[to..to + (rx - lx) as usize].copy_from_slice(&s[from..from + (rx - lx) as usize]);
    }
}
