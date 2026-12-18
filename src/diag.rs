//! 诊断命令的控制台输出.
//!
//! 本程序是 GUI 子系统, 平时没有控制台. 跑 `preview` / `selftest` 时附着到父进程的控制台,
//! 再把标准输出指过去. 控制台用宽字符写, 重定向到文件时写 UTF-8, 所以中文都能正常显示.

use std::io::Write;
use windows::core::w;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR,
    FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    AttachConsole, ATTACH_PARENT_PROCESS, GetStdHandle, SetStdHandle, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE, WriteConsoleW,
};

pub fn init_console() {
    unsafe {
        // 标准输出已经重定向到文件或管道 (`KeyHelm probe > out.txt`): 保持原样
        if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
            if !h.is_invalid() && matches!(GetFileType(h).0, t if t == FILE_TYPE_DISK.0 || t == FILE_TYPE_PIPE.0) {
                return;
            }
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            if let Ok(h) = CreateFileW(
                w!("CONOUT$"),
                GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
                let _ = SetStdHandle(STD_ERROR_HANDLE, h);
            }
        }
    }
}

/// 输出一行. 没有控制台 (比如双击启动) 时静默丢弃.
pub fn say(line: impl AsRef<str>) {
    let line = line.as_ref();
    unsafe {
        if let Ok(h) = GetStdHandle(STD_OUTPUT_HANDLE) {
            if !h.is_invalid() && GetFileType(h).0 == FILE_TYPE_CHAR.0 {
                // 控制台: 宽字符输出, 不受代码页影响
                let wide: Vec<u16> = line.encode_utf16().chain([b'\n' as u16]).collect();
                let _ = WriteConsoleW(h, &wide, None, None);
                return;
            }
        }
    }
    // 重定向到文件或管道: UTF-8
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}
