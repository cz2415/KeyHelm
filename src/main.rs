//! 空宿主常驻主线程。安装并启用交互插件后，按需启动界面和输入服务。

#![windows_subsystem = "windows"]

mod app;
mod activation_keys;
mod commands;
mod config;
mod desktop_ui;
mod diag;
mod foreground;
mod gfx;
mod hook;
mod input;
mod keys;
mod launcher;
mod home_plugins;
mod pinned_apps;
mod logic;
mod main_push;
mod overlay;
mod plugin_catalog;
mod plugin_definition;
mod plugin_host;
mod plugin_package;
mod plugin_panel;
#[path = "plugin_registry.rs"]
mod plugins;
#[cfg(feature = "diagnostics")]
mod preview;
#[cfg(feature = "diagnostics")]
mod probe;
mod run;
mod search;
#[cfg(feature = "diagnostics")]
mod selftest;
mod settings_action;
mod settings_egui;
mod tray;
mod util;

use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use crate::app::Shared;
#[cfg(feature = "diagnostics")]
use crate::util::Hw;

const USAGE: &str = "\
KeyHelm - keyboard-driven desktop controls for Windows

  KeyHelm                start in the tray and show a running notification
                         press and release Alt+Ctrl = open the launcher
                         install optional features in Settings > Plugins (local ZIP or HTTPS URL)
  KeyHelm settings       open the settings window
  KeyHelm --background   start silently in the tray (for startup shortcuts)
  KeyHelm --quit         stop the running instance

options
  --budget MS      max time for one scan (default 500)

settings live in %APPDATA%\\KeyHelm\\KeyHelm.toml.
Edit the keys, mouse speed, label style, language and mappings in the settings window or by hand.

emergency exit from any mode: Esc, or hold Ctrl+Alt (every key is passed through).";

#[cfg(feature = "diagnostics")]
const DIAGNOSTICS_USAGE: &str = r"
  KeyHelm probe          time a UI Automation scan of the foreground window
  KeyHelm selftest       run the self test (opens a test window and injects input for about a minute)
  KeyHelm preview        draw both detections of the foreground window into two PNGs (no input sent)
  KeyHelm settings-shot  draw the settings window into a PNG, off screen (no input sent)
  KeyHelm launcher-shot  draw the launcher into a PNG, off screen (no input sent)

  --hwnd HEX       probe this window instead of the foreground one
  --verbose        probe: also list every candidate's rectangle (never their text)
  --out FILE       where selftest / preview / settings-shot / launcher-shot write their PNGs
  --width N        launcher-shot: window width in logical pixels (height always hugs the content)
  --rows N         launcher-shot: draw N placeholder results";

/// 处理命令行参数，默认启动常驻实例。
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned());
    let budget = Duration::from_millis(value("--budget").and_then(|v| v.parse().ok()).unwrap_or(500));
    #[cfg(feature = "diagnostics")]
    let default_png = |name: &str| value("--out").unwrap_or_else(|| std::env::temp_dir().join(name).to_string_lossy().into_owned());

    if !args.is_empty() {
        diag::init_console();
    }
    unsafe {
        // 物理像素坐标, 每个显示器各自缩放
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    match args.first().map(String::as_str) {
        #[cfg(feature = "diagnostics")]
        Some("probe") => probe::run(
            value("--hwnd")
                .and_then(|h| i64::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                .map(|v| Hw(v as isize)),
            budget,
            args.iter().any(|a| a == "--verbose"),
        ),
        #[cfg(feature = "diagnostics")]
        Some("selftest") => {
            let png = default_png("KeyHelm_selftest.png");
            let fails = selftest::run(std::path::Path::new(&png), budget);
            std::process::exit(fails.min(1));
        }
        #[cfg(feature = "diagnostics")]
        Some("preview") => {
            let png = default_png("KeyHelm_preview.png");
            preview::run(std::path::Path::new(&png), budget);
        }
        #[cfg(feature = "diagnostics")]
        Some("settings-shot") => {
            let png = default_png("KeyHelm_settings.png");
            match desktop_ui::settings_screenshot(std::path::Path::new(&png)) {
                Ok(path) => diag::say(path),
                Err(error) => diag::say(format!("settings-shot failed: {error}")),
            }
        }
        #[cfg(feature = "diagnostics")]
        Some("launcher-shot") => {
            let png = default_png("KeyHelm_launcher.png");
            let width = value("--width").and_then(|v| v.parse().ok());
            let rows = value("--rows").and_then(|v| v.parse().ok()).unwrap_or(0);
            match desktop_ui::launcher_screenshot(std::path::Path::new(&png), width, rows) {
                Ok(path) => diag::say(path),
                Err(error) => diag::say(format!("launcher-shot failed: {error}")),
            }
        }
        #[cfg(not(feature = "diagnostics"))]
        Some("probe" | "selftest" | "preview" | "settings-shot" | "launcher-shot") => {
            // 明确拒绝诊断命令，避免落入常驻入口。
            let en = config::Config::read_existing().is_some_and(|cfg| cfg.is_en());
            diag::say(keys::tr(
                en,
                "此命令需要启用 diagnostics 功能的 KeyHelm。",
                "This command requires KeyHelm built with the diagnostics feature.",
            ));
            std::process::exit(2);
        }
        Some("--help" | "-h" | "help") => {
            diag::say(USAGE);
            #[cfg(feature = "diagnostics")]
            diag::say(DIAGNOSTICS_USAGE);
        }
        _ => resident(budget, LaunchAction::from_args(&args)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchAction {
    NotifyRunning,
    ShowSettings,
    Background,
    Quit,
}

impl LaunchAction {
    /// 文件管理器双击进入托盘，设置窗口只响应显式入口。
    fn from_args(args: &[String]) -> Self {
        if args.iter().any(|arg| arg == "--quit") { Self::Quit }
        else if args.iter().any(|arg| arg == "--background") { Self::Background }
        else if args.iter().any(|arg| matches!(arg.as_str(), "settings" | "--settings")) { Self::ShowSettings }
        else { Self::NotifyRunning }
    }
}

/// 互斥量仅用于判断是否已有进程，退出当前入口时关闭句柄。
struct InstanceLock(HANDLE);

impl Drop for InstanceLock {
    fn drop(&mut self) { let _ = unsafe { CloseHandle(self.0) }; }
}

fn resident(budget: Duration, action: LaunchAction) {
    let (lock, already_running) = unsafe {
        let lock = CreateMutexW(None, false, w!("Local\\KeyHelm"));
        (lock, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    let _lock = match lock {
        Ok(handle) => InstanceLock(handle),
        Err(error) => {
            report_start_error(action, "无法检查 KeyHelm 是否已在运行。", "Could not check whether KeyHelm is running.", Some(&error.to_string()));
            return;
        }
    };
    if already_running {
        let request = match action {
            LaunchAction::NotifyRunning => hook::request_running_notice,
            LaunchAction::ShowSettings => hook::request_settings,
            LaunchAction::Quit => hook::request_quit,
            LaunchAction::Background => return,
        };
        // 互斥量可能早于消息窗口创建，连续双击也能等到首个实例就绪。
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match request() {
                Ok(true) => return,
                Ok(false) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(40)),
                result => {
                    report_start_error(action,
                        "KeyHelm 已在运行，但无法联系现有实例。可从托盘打开设置。",
                        "KeyHelm is already running, but could not be reached. Open Settings from the tray.",
                        result.err().map(|error| error.to_string()).as_deref());
                    return;
                }
            }
        }
    }
    if action == LaunchAction::Quit {
        diag::say("KeyHelm is not running");
        return;
    }

    let shared = Shared::new(budget);
    // 加载当前用户的设置，缺少文件时生成默认值。
    let cfg = std::sync::Arc::new(config::Config::load());
    for e in &cfg.errors {
        diag::say(format!("KeyHelm.toml: {e}"));
    }
    shared.set_config(cfg.clone());
    let tx = shared.resident_queue();
    shared.prepare_services(&cfg);
    let startup = match action {
        LaunchAction::NotifyRunning => Some(commands::WindowCommand::NotifyRunning),
        LaunchAction::ShowSettings => Some(commands::WindowCommand::OpenSettings),
        LaunchAction::Background | LaunchAction::Quit => None,
    };
    if let Err(error) = hook::run(shared.clone(), tx, startup) {
        report_start_error(action, "KeyHelm 无法启动键盘服务。", "KeyHelm could not start its keyboard service.", Some(&error.to_string()));
    }
    shared.finish_resident();
}

/// 由文件管理器启动时用窗口反馈错误，便于区分无响应和启动失败。
fn report_start_error(action: LaunchAction, zh: &'static str, en: &'static str, details: Option<&str>) {
    let english = config::Config::read_existing().is_some_and(|cfg| cfg.is_en());
    let message = keys::tr(english, zh, en);
    let message = details.map_or_else(|| message.to_owned(), |details| format!("{message}\n\n{details}"));
    if matches!(action, LaunchAction::NotifyRunning | LaunchAction::ShowSettings) { startup_message(&message); }
    else { diag::say(message); }
}

/// 桌面界面未就绪时由系统报告关键启动错误。
fn startup_message(message: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("KeyHelm"), MB_ICONERROR | MB_OK); }
}

#[cfg(test)]
mod launch_tests {
    use super::LaunchAction;

    #[test]
    fn double_click_shows_a_tray_notice_and_settings_are_explicit() {
        let action = |args: &[&str]| LaunchAction::from_args(&args.iter().map(|arg| (*arg).to_string()).collect::<Vec<_>>());
        assert_eq!(action(&[]), LaunchAction::NotifyRunning);
        assert_eq!(action(&["--budget", "600"]), LaunchAction::NotifyRunning);
        assert_eq!(action(&["settings"]), LaunchAction::ShowSettings);
        assert_eq!(action(&["--settings"]), LaunchAction::ShowSettings);
        assert_eq!(action(&["settings", "--background"]), LaunchAction::Background);
        assert_eq!(action(&["settings", "--background", "--quit"]), LaunchAction::Quit);
    }
}
