//! 把外部命令交给 Windows 线程池执行. 常驻时不用为快捷键额外开线程.

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, PTP_CALLBACK_INSTANCE, TrySubmitThreadpoolCallback};
use crate::keys::Run;

/// 绑定命中时拍下命令和前台窗口. 重新加载设置不会影响已经匹配的按键.
pub struct Invocation {
    pub run: Arc<Run>,
    pub foreground: isize,
}

impl Invocation {
    /// 投递给系统线程池. 回调负责释放命令, 投递失败时仍由当前线程释放.
    pub fn submit(self) {
        let context = Box::into_raw(Box::new(self));
        unsafe {
            if TrySubmitThreadpoolCallback(Some(launch), Some(context.cast()), None).is_err() {
                drop(Box::from_raw(context));
            }
        }
    }

    /// 按独立参数启动程序. 隐藏控制台窗口, GUI 程序仍可正常展示窗口.
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.run.program);
        cmd.args(&self.run.args)
            .env("KEYHELM_ACTION_HWND", self.foreground.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0);
        cmd
    }
}

/// 后台只负责启动, 子进程的运行时长不会占住键盘、鼠标或界面线程.
unsafe extern "system" fn launch(_: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
    let invocation = Box::from_raw(context.cast::<Invocation>());
    if let Err(err) = invocation.command().spawn() {
        // 只保存最近一次启动错误. 参数可能包含凭据, 不写入日志.
        static LOG: Mutex<()> = Mutex::new(());
        let _guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("KeyHelm");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join("run-error.log"), format!("{}: {err}\n", invocation.run.program));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn background_worker_starts_the_child_with_the_trigger_window() {
        use crate::commands::{self, UserCommand};
        use crate::config::Config;

        // 子进程只写一份临时文件, 无需启动界面或注入按键.
        let output = std::env::temp_dir().join(format!("KeyHelm-run-test-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let quoted_path = output.to_string_lossy().replace('\'', "''");
        let run = Run {
            program: "powershell.exe".into(),
            args: vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), format!(
                "[IO.File]::WriteAllText('{quoted_path}', $env:KEYHELM_ACTION_HWND)"
            )],
        };
        // 经过启动器和快捷键共用的完整 ID 分发，再检查线程池收到的参数。
        let mut cfg = Config::default();
        let command = UserCommand { display_name: String::new(), run: Arc::new(run) };
        cfg.save_user_command(None, "user.test-run", command, vec![]).unwrap();
        let shared = crate::app::Shared::new(Duration::from_millis(16));
        shared.set_config(Arc::new(cfg));
        commands::submit(Arc::from("user.test-run"), shared, 1234);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if std::fs::read_to_string(&output).is_ok_and(|value| value == "1234") {
                std::fs::remove_file(output).unwrap();
                break;
            }
            assert!(Instant::now() < deadline, "background process did not write the expected handle");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
