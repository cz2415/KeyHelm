//! 画布: 32bpp 顶朝下的 DIB, 内容是预乘 BGRA, 直接喂给分层窗口.
//!
//! 绘制全部是纯 CPU 的 "over" 合成. 文字先用 GDI 画到暂存区取出覆盖度, 再手动合成,
//! 绕开 GDI 不写 alpha 通道的问题. 好处是矩形和文字都能有真正的半透明.

use std::ffi::c_void;
#[cfg(any(feature = "diagnostics", test))]
use std::io::Write;
use std::mem::size_of;
#[cfg(any(feature = "diagnostics", test))]
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::*;
use crate::util::{Pt, Rect};

/// 直色 `[r, g, b, a]` 转预乘 BGRA.
#[inline]
pub fn premul(c: [u8; 4]) -> u32 {
    let a = c[3] as u32;
    (a << 24)
        | ((c[0] as u32 * a / 255) << 16)
        | ((c[1] as u32 * a / 255) << 8)
        | (c[2] as u32 * a / 255)
}

/// `s` 以 "over" 方式盖到 `dst` 上, 两者都是预乘 BGRA.
#[inline]
pub fn over(dst: u32, s: u32) -> u32 {
    let a = s >> 24;
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return s;
    }
    let k = 255 - a;
    let keep = |sh: u32| (((dst >> sh) & 0xFF) * k / 255) as u32;
    ((a + keep(24)) << 24)
        | ((((s >> 16) & 0xFF) + keep(16)) << 16)
        | ((((s >> 8) & 0xFF) + keep(8)) << 8)
        | ((s & 0xFF) + keep(0))
}

/// 填充矩形 (带裁剪). `color` 是直色 RGBA.
pub fn fill(buf: &mut [u32], cw: i32, ch: i32, r: Rect, color: [u8; 4]) {
    let (l, t, rr, b) = (r.l.max(0), r.t.max(0), r.r.min(cw), r.b.min(ch));
    if rr <= l || b <= t {
        return;
    }
    let s = premul(color);
    for y in t..b {
        let line = &mut buf[y as usize * cw as usize..][..cw as usize];
        for px in &mut line[l as usize..rr as usize] {
            *px = over(*px, s);
        }
    }
}

/// 空心边框.
pub fn frame(buf: &mut [u32], cw: i32, ch: i32, r: Rect, color: [u8; 4], t: i32) {
    let t = t.max(1);
    fill(buf, cw, ch, Rect::wh(r.l, r.t, r.w(), t), color);
    fill(buf, cw, ch, Rect::wh(r.l, r.b - t, r.w(), t), color);
    fill(buf, cw, ch, Rect::wh(r.l, r.t + t, t, r.h() - t * 2), color);
    fill(buf, cw, ch, Rect::wh(r.r - t, r.t + t, t, r.h() - t * 2), color);
}

/// 像素中心 (px, py) 被圆角矩形盖住的比例, 0 到 1. 四个角是四分之一个圆, 带抗锯齿.
#[inline]
fn round_cov(px: f32, py: f32, r: Rect, rad: f32) -> f32 {
    let (l, t, rr, b) = (r.l as f32, r.t as f32, r.r as f32, r.b as f32);
    if px < l || px >= rr || py < t || py >= b {
        return 0.0;
    }
    // 不在四个角的范围内: 整个盖住
    if (px >= l + rad && px < rr - rad) || (py >= t + rad && py < b - rad) {
        return 1.0;
    }
    // 到"核心矩形"最近点的距离
    let qx = px.clamp(l + rad, rr - rad);
    let qy = py.clamp(t + rad, b - rad);
    (rad - ((px - qx) * (px - qx) + (py - qy) * (py - qy)).sqrt() + 0.5).clamp(0.0, 1.0)
}

/// 把直色 `c` 按覆盖度 `cov` 以 "over" 方式合到 `dst` 上.
#[inline]
fn blend(dst: u32, c: [u8; 4], cov: f32) -> u32 {
    let a = (c[3] as f32 * cov + 0.5) as u32;
    if a == 0 {
        return dst;
    }
    let ch = |v: u8| v as u32 * a / 255;
    over(dst, (a << 24) | (ch(c[0]) << 16) | (ch(c[1]) << 8) | ch(c[2]))
}

/// 圆角矩形填充 (带裁剪和抗锯齿). `color` 是直色 RGBA.
pub fn round_fill(buf: &mut [u32], cw: i32, ch: i32, r: Rect, radius: i32, color: [u8; 4]) {
    if r.is_empty() {
        return;
    }
    let rad = radius.min(r.w() / 2).min(r.h() / 2).max(0) as f32;
    let (l, t, rr, b) = (r.l.max(0), r.t.max(0), r.r.min(cw), r.b.min(ch));
    for y in t..b {
        let py = y as f32 + 0.5;
        let line = &mut buf[y as usize * cw as usize..][..cw as usize];
        for x in l..rr {
            let cov = round_cov(x as f32 + 0.5, py, r, rad);
            if cov > 0.0 {
                line[x as usize] = blend(line[x as usize], color, cov);
            }
        }
    }
}

/// 圆角边框, 粗 `thickness` 像素.
pub fn round_frame(buf: &mut [u32], cw: i32, ch: i32, r: Rect, radius: i32, color: [u8; 4], thickness: i32) {
    if r.is_empty() {
        return;
    }
    let th = thickness.max(1);
    let rad = radius.min(r.w() / 2).min(r.h() / 2).max(0) as f32;
    let inner = Rect::new(r.l + th, r.t + th, r.r - th, r.b - th);
    let (l, t, rr, b) = (r.l.max(0), r.t.max(0), r.r.min(cw), r.b.min(ch));
    for y in t..b {
        let py = y as f32 + 0.5;
        let line = &mut buf[y as usize * cw as usize..][..cw as usize];
        for x in l..rr {
            let px = x as f32 + 0.5;
            let mut cov = round_cov(px, py, r, rad);
            if !inner.is_empty() {
                cov -= round_cov(px, py, inner, (rad - th as f32).max(0.0));
            }
            if cov > 0.0 {
                line[x as usize] = blend(line[x as usize], color, cov);
            }
        }
    }
}

struct Dib {
    w: i32,
    h: i32,
    hdc: HDC,
    bmp: HBITMAP,
    prev: HGDIOBJ,
    ptr: *mut u32,
}

// DIB 的内存由本进程独占, 句柄只在创建它的线程上用.
unsafe impl Send for Dib {}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Dib> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // 负高度 = 顶朝下, 第 0 行就是最上面一行
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0 as u32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                return None;
            }
            let prev = SelectObject(hdc, HGDIOBJ(bmp.0));
            if prev.is_invalid() {
                let _ = DeleteDC(hdc);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                return None;
            }
            let mut d = Dib { w, h, hdc, bmp, prev, ptr: bits as *mut u32 };
            // 碰一遍所有页, 内存立刻实际提交, 之后不会再有缺页抖动
            d.px().fill(0);
            Some(d)
        }
    }

    fn px(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.w as usize * self.h as usize) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.prev);
            let _ = DeleteDC(self.hdc);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
        }
    }
}

/// 覆盖层的后备缓冲.
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    dib: Dib,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        Some(Canvas { w, h, dib: Dib::new(w, h)? })
    }

    pub fn px(&mut self) -> &mut [u32] {
        self.dib.px()
    }

    pub fn hdc(&self) -> HDC {
        self.dib.hdc
    }

    /// 这块位图的句柄. 只是借出去 (比如做图标), 所有权还在这里.
    pub fn hbitmap(&self) -> HBITMAP {
        self.dib.bmp
    }

    /// 把屏幕上的一块拷进来, alpha 统一置成不透明. 不发任何输入, 也不抢焦点.
    #[allow(dead_code, reason = "截屏供屏幕搜索插件、宿主诊断及覆盖层测试使用")]
    pub fn capture(area: Rect) -> Option<Canvas> {
        let mut cv = Canvas::new(area.w(), area.h())?;
        unsafe {
            let screen = GetDC(None);
            let _ = BitBlt(cv.hdc(), 0, 0, area.w(), area.h(), Some(screen), area.l, area.t, SRCCOPY | CAPTUREBLT);
            ReleaseDC(None, screen);
            flush();
        }
        for p in cv.px().iter_mut() {
            *p |= 0xFF00_0000;
        }
        Some(cv)
    }
}

/// 等 GDI 把排队的绘制做完.
pub fn flush() {
    unsafe {
        let _ = GdiFlush();
    }
}

pub const FONT_LABEL: usize = 0;
pub const FONT_STATUS: usize = 1;

/// 文字暂存区: GDI 在这里画白色字, 读出的亮度就是覆盖度.
pub struct Text {
    dib: Dib,
    fonts: [HFONT; 2],
    /// 每种字体参考字的墨迹范围: (墨迹顶离字格顶多远, 墨迹高). 标签牌按它收紧, 不按行高.
    ink: [(i32, i32); 2],
}

impl Text {
    pub fn new(w: i32, h: i32, family: PCWSTR, px: i32) -> Option<Text> {
        let dib = Dib::new(w, h)?;
        unsafe {
            let make = |weight: FONT_WEIGHT| {
                CreateFontW(
                    -px.max(6),
                    0,
                    0,
                    0,
                    weight.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY, // 灰度抗锯齿, 覆盖度才等于亮度
                    0,
                    family,
                )
            };
            let mut t = Text { dib, fonts: [make(FW_SEMIBOLD), make(FW_NORMAL)], ink: [(0, 0); 2] };
            t.ink[FONT_LABEL] = t.measure_ink("H0", FONT_LABEL);
            // 提示条里中英混排, 用最高的那个字量
            t.ink[FONT_STATUS] = t.measure_ink("H国", FONT_STATUS);
            Some(t)
        }
    }

    /// 把 `s` 画到暂存区里, 找出墨迹的上下沿.
    fn measure_ink(&mut self, s: &str, font: usize) -> (i32, i32) {
        unsafe {
            let hdc = self.dib.hdc;
            SelectObject(hdc, HGDIOBJ(self.fonts[font].0));
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00FFFFFF));
            let u = Self::utf16(s);
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &u, &mut sz);
            let (sw, tw, th) = (self.dib.w as usize, sz.cx.min(self.dib.w).max(0) as usize, sz.cy.min(self.dib.h).max(0));
            let row = self.dib.ptr as *mut u32;
            for y in 0..th {
                std::ptr::write_bytes(row.add(y as usize * sw), 0, tw);
            }
            let _ = TextOutW(hdc, 0, 0, &u);
            flush();
            let lines = std::slice::from_raw_parts(row, sw * th as usize);
            let (mut top, mut bottom) = (-1i32, -1i32);
            for y in 0..th {
                if lines[y as usize * sw..][..tw].iter().any(|&p| p & 0xFF != 0) {
                    if top < 0 {
                        top = y;
                    }
                    bottom = y;
                }
            }
            // 没画出来东西 (字体缺字之类): 退回按行高算
            if top < 0 {
                return (0, th);
            }
            (top, bottom - top + 1)
        }
    }

    /// 这种字体的字墨迹有多高.
    pub fn ink_h(&self, font: usize) -> i32 {
        self.ink[font].1
    }

    /// 要把字垂直居中放进高 `h`、顶在 `top` 的框里, 字格的顶该放哪.
    pub fn center_y(&self, top: i32, h: i32, font: usize) -> i32 {
        top + (h - self.ink[font].1) / 2 - self.ink[font].0
    }

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// 文字的宽高.
    pub fn measure(&self, s: &str, font: usize) -> (i32, i32) {
        if s.is_empty() {
            let mut sz = SIZE::default();
            unsafe {
                SelectObject(self.dib.hdc, HGDIOBJ(self.fonts[font].0));
                let _ = GetTextExtentPoint32W(self.dib.hdc, &Self::utf16(" "), &mut sz);
            }
            return (0, sz.cy);
        }
        let u = Self::utf16(s);
        let mut sz = SIZE::default();
        unsafe {
            SelectObject(self.dib.hdc, HGDIOBJ(self.fonts[font].0));
            let _ = GetTextExtentPoint32W(self.dib.hdc, &u, &mut sz);
        }
        (sz.cx, sz.cy)
    }

    /// 在 `at` 处画一行字, 返回文字宽度. 画布范围外自动裁掉.
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        cw: i32,
        ch: i32,
        at: Pt,
        s: &str,
        color: [u8; 4],
        font: usize,
    ) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let u = Self::utf16(s);
        let (sw, sh) = (self.dib.w, self.dib.h);
        unsafe {
            SelectObject(self.dib.hdc, HGDIOBJ(self.fonts[font].0));
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(self.dib.hdc, &u, &mut sz);
            let tw = sz.cx.min(sw);
            let th = sz.cy.min(sh);
            SetBkMode(self.dib.hdc, TRANSPARENT);
            SetTextColor(self.dib.hdc, COLORREF(0x00FFFFFF));
            let row = self.dib.ptr as *mut u32;
            for y in 0..th.max(0) {
                std::ptr::write_bytes(row.add(y as usize * sw as usize), 0, tw.max(0) as usize);
            }
            let _ = TextOutW(self.dib.hdc, 0, 0, &u);
            flush();
            let (r, g, b, a) = (color[0] as u32, color[1] as u32, color[2] as u32, color[3] as u32);
            for y in 0..th.max(0) {
                let py = at.y + y;
                if py < 0 || py >= ch {
                    continue;
                }
                let line = &mut buf[py as usize * cw as usize..][..cw as usize];
                let scratch = std::slice::from_raw_parts(row.add(y as usize * sw as usize), tw.max(0) as usize);
                for (x, &m) in scratch.iter().enumerate() {
                    let cov = (m & 0xFF) as u32;
                    if cov == 0 {
                        continue;
                    }
                    let px = at.x + x as i32;
                    if px < 0 || px >= cw {
                        continue;
                    }
                    let sa = a * cov / 255;
                    let s = (sa << 24)
                        | ((r * sa / 255) << 16)
                        | ((g * sa / 255) << 8)
                        | (b * sa / 255);
                    let d = &mut line[px as usize];
                    *d = over(*d, s);
                }
            }
            tw
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
        }
    }
}

/// 计算 PNG 数据块的 CRC。
#[cfg(any(feature = "diagnostics", test))]
fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// 计算 PNG 中 zlib 数据的校验值。
#[cfg(any(feature = "diagnostics", test))]
fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// 把像素写成 PNG. `px` 是预乘 BGRA; 只给诊断截图用, 用不压缩的 deflate 存储块, 不引入依赖.
#[cfg(any(feature = "diagnostics", test))]
pub fn write_png(path: &Path, w: i32, h: i32, px: &[u32]) -> std::io::Result<()> {
    let (w, h) = (w as usize, h as usize);
    let stride = 1 + w * 4;
    let mut raw = Vec::with_capacity(stride * h);
    for row in px.chunks_exact(w).take(h) {
        raw.push(0);
        for p in row {
            raw.extend_from_slice(&[
                ((p >> 16) & 0xFF) as u8,
                ((p >> 8) & 0xFF) as u8,
                (p & 0xFF) as u8,
                (p >> 24) as u8,
            ]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let n = raw.len();
    for (i, chunk) in raw.chunks(0xFFFF).enumerate() {
        z.push(u8::from((i + 1) * 0xFFFF >= n));
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut f = std::fs::File::create(path)?;
    f.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8 位 RGBA
    png_chunk(&mut f, b"IHDR", &ihdr)?;
    png_chunk(&mut f, b"IDAT", &z)?;
    png_chunk(&mut f, b"IEND", &[])?;
    Ok(())
}

/// 写入一个带校验值的 PNG 数据块。
#[cfg(any(feature = "diagnostics", test))]
fn png_chunk(f: &mut std::fs::File, kind: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    f.write_all(&(data.len() as u32).to_be_bytes())?;
    f.write_all(kind)?;
    f.write_all(data)?;
    let mut c = Vec::with_capacity(4 + data.len());
    c.extend_from_slice(kind);
    c.extend_from_slice(data);
    f.write_all(&crc32(&c).to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_is_identity_on_opaque() {
        let s = premul([200, 100, 50, 255]);
        assert_eq!(over(0x1234_5678, s), s);
    }

    #[test]
    fn over_transparent_keeps_dst() {
        assert_eq!(over(0x1122_3344, premul([255, 0, 0, 0])), 0x1122_3344);
    }

    #[test]
    fn over_half_black_dims() {
        // 一半透明的黑盖在白色上, 得到中灰
        let out = over(premul([255, 255, 255, 255]), premul([0, 0, 0, 128]));
        let v = (out & 0xFF) as u32;
        assert!((126..=128).contains(&v), "got {out:#x}");
    }

    #[test]
    fn fill_clips_and_blends() {
        let mut buf = vec![0u32; 16];
        fill(&mut buf, 4, 4, Rect::wh(-5, -5, 8, 8), [255, 0, 0, 255]);
        assert_eq!(buf[0], premul([255, 0, 0, 255]));
        assert_eq!(buf[15], 0);
    }
}
