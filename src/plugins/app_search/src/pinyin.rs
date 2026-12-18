//! 按需用 Windows 自带的 ICU 生成拼音搜索词。

use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};

use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Open = unsafe extern "C" fn(
    *const u16,
    i32,
    i32,
    *const u16,
    i32,
    *mut c_void,
    *mut i32,
) -> *mut c_void;
type Transliterate =
    unsafe extern "C" fn(*mut c_void, *mut u16, *mut i32, i32, i32, *mut i32, *mut i32);
type Close = unsafe extern "C" fn(*mut c_void);

struct Icu(HMODULE);

impl Drop for Icu {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

pub(super) struct Pinyin {
    handle: NonNull<c_void>,
    transliterate: Transliterate,
    close: Close,
    _icu: Icu,
}

impl Pinyin {
    /// 仅从系统目录加载，缺少 ICU 或转写接口时保留原有应用名搜索。
    pub(super) fn new() -> Option<Self> {
        unsafe {
            let icu = Icu(LoadLibraryExW(w!("icu.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?);
            let open: Open = std::mem::transmute(GetProcAddress(icu.0, s!("utrans_openU"))?);
            let transliterate: Transliterate =
                std::mem::transmute(GetProcAddress(icu.0, s!("utrans_transUChars"))?);
            let close: Close = std::mem::transmute(GetProcAddress(icu.0, s!("utrans_close"))?);
            let rule: Vec<u16> = "Han-Latin; NFD; [:Nonspacing Mark:] Remove; NFC"
                .encode_utf16()
                .collect();
            let mut status = 0;
            // 使用 ICU 的正向规则，先转写汉字，再移除拼音声调。
            let handle = NonNull::new(open(
                rule.as_ptr(),
                rule.len() as i32,
                0,
                null(),
                0,
                null_mut(),
                &mut status,
            ))?;
            let converter = Self {
                handle,
                transliterate,
                close,
                _icu: icu,
            };
            (status <= 0).then_some(converter)
        }
    }

    /// 将 ICU 分隔的音节拼成无空格全拼和首字母，例如 jisuanqi 和 jsq。
    pub(super) fn aliases(&self, name: &str) -> Option<[String; 2]> {
        let mut buffer: Vec<u16> = name.encode_utf16().collect();
        let mut length = i32::try_from(buffer.len()).ok()?;
        let mut limit = length;
        let capacity = length.checked_mul(8)?.checked_add(1)?;
        buffer.resize(capacity as usize, 0);
        let mut status = 0;
        unsafe {
            (self.transliterate)(
                self.handle.as_ptr(),
                buffer.as_mut_ptr(),
                &mut length,
                capacity,
                0,
                &mut limit,
                &mut status,
            );
        }
        if status > 0 {
            return None;
        }
        let text = String::from_utf16(buffer.get(..usize::try_from(length).ok()?)?).ok()?;
        let mut full = String::new();
        let mut initials = String::new();
        for word in text
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
        {
            full.push_str(word);
            initials.push(char::from(word.as_bytes()[0]));
        }
        (!full.is_empty()).then_some([full, initials])
    }
}

impl Drop for Pinyin {
    fn drop(&mut self) {
        // 先关闭转写器，再由 Icu 释放 DLL。
        unsafe { (self.close)(self.handle.as_ptr()) }
    }
}

/// 只有包含汉字的名称才需要初始化 ICU 或生成拼音。
pub(super) fn has_han(name: &str) -> bool {
    name.chars().any(|ch| {
        matches!(ch as u32,
            0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_han_names_to_full_pinyin_and_initials() {
        let pinyin = Pinyin::new().expect("Windows ICU transliterator");
        assert!(has_han("计算器"));
        assert!(!has_han("Calculator"));
        assert_eq!(
            pinyin.aliases("计算器"),
            Some(["jisuanqi".into(), "jsq".into()])
        );
        assert_eq!(
            pinyin.aliases("微信 Web 开发者工具"),
            Some(["weixinWebkaifazhegongju".into(), "wxWkfzgj".into()])
        );
    }
}
