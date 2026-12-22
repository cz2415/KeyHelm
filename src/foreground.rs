//! 读取前台窗的进程映像及窗口类，供快捷键匹配和设置窗口选取共用。

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
};

use crate::plugins::remap::WindowIdentity;
use crate::util::Hw;

#[derive(Default)]
pub(crate) struct WindowInfo {
    pub exe: Option<String>,
    pub class: Option<String>,
}

impl WindowInfo {
    /// 两种条件独立读取。进程拒绝查询时，只有窗口类的规则仍可匹配。
    pub fn read(hwnd: HWND) -> Self {
        if hwnd.is_invalid() {
            return Self::default();
        }
        let mut class = [0; 256];
        let length = unsafe { GetClassNameW(hwnd, &mut class) };
        Self {
            exe: executable(hwnd),
            class: (length > 0).then(|| String::from_utf16_lossy(&class[..length as usize])),
        }
    }

    /// 快捷键引擎只在本次匹配期间借用窗口信息。
    pub fn identity(&self) -> WindowIdentity<'_> {
        WindowIdentity { exe: self.exe.as_deref(), class: self.class.as_deref() }
    }
}

/// 优先使用栈缓冲区。长路径按需分配，不访问映像文件。
fn executable(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let read = |buf: &mut [u16]| {
            let mut len = buf.len() as u32;
            QueryFullProcessImageNameW(process, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len)
                .map(|()| String::from_utf16_lossy(&buf[..len as usize]))
        };
        let result = read(&mut [0; 1024]).or_else(|err| {
            if err.code() == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.to_hresult() {
                read(&mut vec![0; 32_768])
            } else {
                Err(err)
            }
        });
        let _ = CloseHandle(process);
        result.ok()
    }
}

/// 只在前台窗口变更时读取进程和类。完全没有指定窗口规则时不做这项查询。
pub(crate) struct Foreground {
    window: Hw,
    info: WindowInfo,
}

impl Default for Foreground {
    fn default() -> Self {
        Self { window: Hw(0), info: WindowInfo::default() }
    }
}

impl Foreground {
    /// 返回属于当前物理按键的前台窗。句柄改变时替换上一份缓存。
    pub fn update(&mut self, use_identity: bool) -> (Hw, bool) {
        let hwnd = unsafe { GetForegroundWindow() };
        let window = Hw(hwnd.0 as isize);
        let changed = self.window != window;
        if changed {
            self.window = window;
            if use_identity {
                self.info = WindowInfo::read(hwnd);
            }
        }
        (window, changed)
    }

    pub fn identity(&self) -> WindowIdentity<'_> {
        self.info.identity()
    }
}
