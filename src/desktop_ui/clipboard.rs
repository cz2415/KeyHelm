//! 读取映射粘贴动作所需的系统剪贴板文本。

use windows::Win32::{
    Foundation::HGLOBAL,
    System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

struct Clipboard;

impl Drop for Clipboard {
    fn drop(&mut self) {
        // 每次 OpenClipboard 成功都必须关闭，包含取数据失败的路径。
        let _ = unsafe { CloseClipboard() };
    }
}

struct LockedText(HGLOBAL);

impl Drop for LockedText {
    fn drop(&mut self) {
        // 剪贴板仍拥有 HGLOBAL，这里只解锁。
        let _ = unsafe { GlobalUnlock(self.0) };
    }
}

/// 在 UI 线程读取当前 Unicode 文本，按 egui 原生粘贴规则统一换行。
pub(super) fn paste_text() -> Option<String> {
    unsafe { OpenClipboard(None) }.ok()?;
    let _clipboard = Clipboard;
    let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT.0)) }.ok()?;
    let memory = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(memory) };
    if !(size_of::<u16>()..=isize::MAX as usize).contains(&size) {
        return None;
    }
    let ptr = unsafe { GlobalLock(memory) }.cast::<u16>();
    if ptr.is_null() {
        return None;
    }
    let _lock = LockedText(memory);
    if !ptr.is_aligned() {
        return None;
    }
    // 只在已锁定且由剪贴板持有的全局块内寻找 UTF-16 结束符。
    let units = unsafe { std::slice::from_raw_parts(ptr, size / size_of::<u16>()) };
    decode_text(units)
}

/// 缺少结束符或包含非法 UTF-16 时忽略该剪贴板数据。
fn decode_text(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&unit| unit == 0)?;
    if end == 0 {
        return None;
    }
    Some(String::from_utf16(&units[..end]).ok()?.replace("\r\n", "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_text_decodes_unicode_and_ignores_data_after_terminator() {
        let data: Vec<_> = "键盘😀\r\n动作\0多余数据".encode_utf16().collect();
        assert_eq!(decode_text(&data).as_deref(), Some("键盘😀\n动作"));
    }

    #[test]
    fn clipboard_text_rejects_empty_unterminated_and_invalid_data() {
        assert_eq!(decode_text(&[]), None);
        assert_eq!(decode_text(&[0, b'x' as u16]), None);
        assert_eq!(decode_text(&[b'x' as u16]), None);
        assert_eq!(decode_text(&[0xd800, 0]), None);
    }
}
