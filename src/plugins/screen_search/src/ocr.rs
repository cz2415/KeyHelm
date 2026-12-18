//! 屏幕文字识别, 用 Windows 自带的 OCR. 只有"图像"检测用得到: 切过去才建, 模式结束就放掉.

use std::time::Instant;
use windows::core::{Interface, Result};
use windows::Storage::Streams::{Buffer, IBuffer};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Gdi::{HALFTONE, SRCCOPY, SetStretchBltMode, StretchBlt};
use windows::Win32::System::WinRT::IBufferByteAccess;
use crate::gfx::{self, Canvas};
use super::model::TextHit;
use crate::util::Rect;


pub struct Ocr {
    engine: OcrEngine,
}

impl Ocr {
    /// 用系统显示语言建识别器. 系统里没装任何 OCR 语言会失败.
    pub fn new() -> Result<Ocr> {
        Ok(Ocr { engine: OcrEngine::TryCreateFromUserProfileLanguages()? })
    }

    /// 返回诊断预览中显示的识别语言。
    #[cfg(feature = "diagnostics")]
    pub fn language(&self) -> String {
        self.engine
            .RecognizerLanguage()
            .and_then(|l| l.LanguageTag())
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    /// 识别 `cv` 里的图. 太大就先缩小. 返回 (词, 耗时毫秒), 词的位置是 `cv` 的像素坐标.
    pub fn read(&self, cv: &mut Canvas) -> Result<(Vec<TextHit>, u32)> {
        let start = Instant::now();
        let max = OcrEngine::MaxImageDimension().map_err(step("max dimension"))? as i32;
        let scale = if cv.w > max || cv.h > max { Some(max as f32 / cv.w.max(cv.h) as f32) } else { None };
        let mut shrunk = None;
        if let Some(k) = scale {
            let (sw, sh) = (((cv.w as f32 * k) as i32).max(1), ((cv.h as f32 * k) as i32).max(1));
            let small = Canvas::new(sw, sh).ok_or_else(|| windows::core::Error::new(E_FAIL, "no memory"))?;
            unsafe {
                let _ = SetStretchBltMode(small.hdc(), HALFTONE);
                let _ = StretchBlt(small.hdc(), 0, 0, sw, sh, Some(cv.hdc()), 0, 0, cv.w, cv.h, SRCCOPY);
                gfx::flush();
            }
            shrunk = Some(small);
        }
        let mut words = match shrunk.as_mut() {
            Some(small) => {
                let (w, h) = (small.w, small.h);
                read_pixels(&self.engine, small.px(), w, h)?
            }
            None => {
                let (w, h) = (cv.w, cv.h);
                read_pixels(&self.engine, cv.px(), w, h).map_err(step("recognize"))?
            }
        };
        // 位置换算回原图
        if let Some(k) = scale {
            for w in &mut words {
                w.rect = Rect::new(
                    (w.rect.l as f32 / k).floor() as i32,
                    (w.rect.t as f32 / k).floor() as i32,
                    (w.rect.r as f32 / k).ceil() as i32,
                    (w.rect.b as f32 / k).ceil() as i32,
                );
            }
        }
        Ok((words, start.elapsed().as_millis() as u32))
    }
}

fn read_pixels(engine: &OcrEngine, px: &[u32], w: i32, h: i32) -> Result<Vec<TextHit>> {
    // 像素直接写进 WinRT 的缓冲区, 再拷成 SoftwareBitmap. 截图的 alpha 在截取时已经统一成不透明.
    let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
    let buffer: IBuffer = Buffer::Create(bytes.len() as u32)?.cast()?;
    {
        let access: IBufferByteAccess = buffer.cast()?;
        let dst = unsafe { access.Buffer()? };
        if dst.is_null() {
            return Err(windows::core::Error::new(E_FAIL, "the buffer has no memory"));
        }
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
    }
    // 新建的 Buffer 只有容量没有长度, 得先告诉它有效数据有多少
    buffer.SetLength(bytes.len() as u32)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w, h).map_err(step("bitmap"))?;
    // 位图有自己的副本, 缓冲区可以先放掉
    drop(buffer);
    let result = engine.RecognizeAsync(&bitmap).map_err(step("start"))?.join().map_err(step("recognize"))?;
    let lines = result.Lines()?;
    let mut out = Vec::new();
    for i in 0..lines.Size()? {
        let words = lines.GetAt(i)?.Words()?;
        let mut line: Vec<(Rect, String)> = Vec::new();
        for j in 0..words.Size()? {
            let word = words.GetAt(j)?;
            let text = word.Text()?.to_string();
            let r = word.BoundingRect()?;
            let rect = Rect::new(
                r.X.round() as i32,
                r.Y.round() as i32,
                (r.X + r.Width).round() as i32,
                (r.Y + r.Height).round() as i32,
            );
            if !text.trim().is_empty() && rect.w() >= 4 && rect.h() >= 4 {
                line.push((rect, text));
            }
        }
        line.sort_by_key(|(r, _)| r.l);
        out.push(line);
    }
    // 一行里挨得近的词并成一段
    Ok(super::model::join_words(&out))
}

/// 给错误加上是哪一步出的.
fn step(name: &'static str) -> impl Fn(windows::core::Error) -> windows::core::Error {
    move |e| windows::core::Error::new(e.code(), format!("{name}: {e}"))
}
