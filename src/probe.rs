//! `KeyHelm probe`: 对一个窗口做 UIA 扫描并计时, 顺便报告内存.
//! 只输出数量和类型分布, 不输出界面上的文字.

use std::sync::atomic::AtomicBool;
use std::time::Duration;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use crate::diag;
use crate::plugins::screen_search::{logic::{build_hints, ct}, uia::Uia};
use crate::util::{virtual_screen, window_rect, Hw};

pub fn run(target: Option<Hw>, budget: Duration, verbose: bool) {
    let lines = std::thread::spawn(move || measure(target, budget, verbose))
        .join()
        .unwrap_or_else(|_| vec!["probe thread failed".to_string()]);
    for l in lines {
        diag::say(l);
    }
}

fn mb(n: usize) -> f64 {
    n as f64 / 1048576.0
}

fn process_name(hwnd: HWND) -> String {
    unsafe {
        let pid = GetWindowThreadProcessId(hwnd, None);
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "unknown".into();
        };
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return "unknown (access denied)".into();
        }
        let path: String = String::from_utf16_lossy(&buf[..n as usize])
            .chars()
            .filter(|c| c.is_ascii())
            .collect();
        std::path::Path::new(&path)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or(path)
    }
}

fn measure(target: Option<Hw>, budget: Duration, verbose: bool) -> Vec<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut out = Vec::new();
    let (before, before_ws, _) = crate::util::mem_info();
    let hwnd = match target {
        Some(h) => h.get(),
        None => unsafe { GetForegroundWindow() },
    };
    if hwnd.is_invalid() {
        out.push("no target window".to_string());
        return out;
    }
    out.push(format!(
        "target: process {}, window {:?}",
        process_name(hwnd),
        window_rect(hwnd).unwrap_or_default()
    ));
    let uia = match Uia::new() {
        Ok(u) => u,
        Err(e) => {
            out.push(format!("UI Automation init failed: {e}"));
            return out;
        }
    };
    let (after_init, _, _) = crate::util::mem_info();
    out.push(format!(
        "memory: before UIA {:.2} MB private / {:.2} MB working set; after loading UIA {:.2} MB private",
        mb(before),
        mb(before_ws),
        mb(after_init)
    ));

    let cancel = AtomicBool::new(false);
    let clip = window_rect(hwnd).map(|r| r.intersect(virtual_screen())).unwrap_or_default();
    // 逐个走: 冷连接
    match uia.walk(hwnd, budget, &cancel) {
        Ok(s) => {
            let hints = build_hints(&s.cands, &s.texts, clip);
            out.push(format!(
                "walk, one call per node: {} nodes in {} ms{}, {} hints (cold: first scan of this window)",
                s.visited,
                s.ms,
                if s.truncated { " (stopped at budget)" } else { "" },
                hints.len()
            ));
            let types: Vec<String> = s
                .type_top()
                .iter()
                .map(|(t, n)| format!("{} {}", n, ct::name(*t)))
                .collect();
            out.push(format!("control types: {}", types.join(", ")));
            if verbose {
                // 只列矩形和类型, 不列界面上的文字
                for c in s.cands.iter().take(300) {
                    out.push(format!(
                        "  cand {:?} {} action {} focusable {}",
                        c.rect,
                        ct::name(c.ctype),
                        c.action,
                        c.focusable
                    ));
                }
                for t in s.texts.iter().take(100) {
                    out.push(format!("  text {:?}", t));
                }
                for h in hints.iter().take(300) {
                    out.push(format!("  hint {:?} tile {}", h.rect, h.tile));
                }
            }
        }
        Err(e) => out.push(format!("walk failed: {e}")),
    }

    // 一次调用取回整棵子树 (常驻模式平时走的就是这条)
    match uia.bulk(hwnd, budget) {
        Some(s) => out.push(format!(
            "FindAll with cache, one call for the whole subtree: {} nodes in {} ms, {} hints",
            s.visited,
            s.ms,
            build_hints(&s.cands, &s.texts, clip).len()
        )),
        None => out.push("FindAll failed or did not return within the budget".to_string()),
    }

    match uia.naive(hwnd, budget.mul_f32(4.0)) {
        Ok((n, ms, truncated)) => out.push(format!(
            "walk without cache, 4 property calls per node (comparison): {} nodes in {} ms{}",
            n,
            ms,
            if truncated { " (stopped at budget)" } else { "" }
        )),
        Err(e) => out.push(format!("naive walk failed: {e}")),
    }

    if let Some(s) = uia.bulk(hwnd, budget) {
        out.push(format!("FindAll again, connection warm: {} nodes in {} ms", s.visited, s.ms));
    }

    // 逐个走: 连接已经热了
    match uia.walk(hwnd, budget, &cancel) {
        Ok(s) => out.push(format!("walk, one call per node: {} nodes in {} ms (warm)", s.visited, s.ms)),
        Err(e) => out.push(format!("warm walk failed: {e}")),
    }

    let (end, end_ws, peak) = crate::util::mem_info();
    out.push(format!(
        "memory at end: {:.2} MB private / {:.2} MB working set (peak working set {:.2} MB)",
        mb(end),
        mb(end_ws),
        mb(peak)
    ));
    out
}
