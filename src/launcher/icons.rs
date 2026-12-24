//! 按需解析 Windows 应用图标，启动器只接收像素并上传 egui 纹理。

use std::{collections::VecDeque, os::windows::ffi::OsStrExt, sync::mpsc};

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions, Vec2};
use windows::{
    core::PCWSTR,
    Win32::{
        System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::{
            Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_PIDL},
            WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON},
        },
    },
};

use crate::{
    commands::AppTarget,
    gfx::{self, Canvas},
    search::SearchResult,
};

const PIXELS: i32 = 32;
const DISPLAY_SIZE: f32 = 18.0;
const MAX_CACHED: usize = 32;

/// 每个启动器会话最多缓存 32 个目标，包括查找失败的目标。
pub(crate) struct IconLoader {
    requests: mpsc::SyncSender<AppTarget>,
    updates: mpsc::Receiver<(AppTarget, Option<ColorImage>)>,
    busy: bool,
    cache: VecDeque<(AppTarget, Option<TextureHandle>)>,
    fallback: TextureHandle,
}

impl IconLoader {
    /// 只有出现应用结果时才启动。每轮只提交一项，随后从当前结果继续。
    pub(super) fn update(slot: &mut Option<Self>, ctx: &Context, results: &[SearchResult]) {
        Self::update_targets(slot, ctx, results.iter().filter_map(|row| row.command.icon_target()));
    }

    /// 首页和设置页也从同一队列按需取得文件图标。
    pub(crate) fn update_targets<'a>(
        slot: &mut Option<Self>,
        ctx: &Context,
        targets: impl Iterator<Item = &'a AppTarget> + Clone,
    ) {
        if slot.is_none() {
            if targets.clone().next().is_none() {
                return;
            }
            *slot = Self::start(ctx);
        }
        let Some(loader) = slot else {
            return;
        };
        match loader.updates.try_recv() {
            Ok((target, image)) => {
                loader.busy = false;
                // 查询可能已经改变。只上传当前结果仍在使用的图标。
                if targets.clone().any(|candidate| candidate == &target) {
                    if loader.cache.len() == MAX_CACHED {
                        loader.cache.pop_front();
                    }
                    let texture = image.map(|image| {
                        ctx.load_texture("windows-app-icon", image, TextureOptions::LINEAR)
                    });
                    loader.cache.push_back((target, texture));
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => return,
        }
        if !loader.busy {
            if let Some(target) =
                targets.clone().find(|target| !loader.cache.iter().any(|(key, _)| key == *target))
            {
                loader.busy = loader.requests.try_send(target.clone()).is_ok();
            }
        }
    }

    /// 已加载图标和通用图标占位尺寸相同，图标到达时文字不会跳动。
    pub(crate) fn image_for(&self, target: &AppTarget) -> egui::Image<'static> {
        let icon = self
            .cache
            .iter()
            .find(|(key, _)| key == target)
            .and_then(|(_, texture)| texture.as_ref())
            .unwrap_or(&self.fallback);
        egui::Image::new((icon.id(), Vec2::splat(DISPLAY_SIZE)))
    }

    /// Shell 可能访问慢速目标。关闭启动器后通道断开，读取线程和纹理随会话释放。
    fn start(ctx: &Context) -> Option<Self> {
        let (requests, paths) = mpsc::sync_channel(1);
        let (send, updates) = mpsc::channel();
        let wake = ctx.clone();
        std::thread::Builder::new()
            .name("launcher-icons".into())
            .spawn(move || unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                for path in paths {
                    let icon = if com { lookup(&path) } else { None };
                    if send.send((path, icon)).is_err() {
                        break;
                    }
                    wake.request_repaint();
                }
                if com {
                    CoUninitialize();
                }
            })
            .ok()?;
        Some(Self {
            requests,
            updates,
            busy: false,
            cache: VecDeque::new(),
            fallback: ctx.load_texture(
                "windows-app-placeholder",
                fallback_image(),
                TextureOptions::LINEAR,
            ),
        })
    }
}

/// Shell 应用使用绝对 PIDL，普通应用使用 UTF-16 文件路径。
unsafe fn lookup(target: &AppTarget) -> Option<ColorImage> {
    let wide: Vec<u16>;
    let (source, flags) = match target {
        AppTarget::File(path) => {
            wide = path.as_os_str().encode_wide().chain([0]).collect();
            (PCWSTR(wide.as_ptr()), SHGFI_ICON)
        }
        AppTarget::Shell(id) => (PCWSTR(id.as_ptr().cast()), SHGFI_ICON | SHGFI_PIDL),
    };
    let mut info = SHFILEINFOW::default();
    let found = SHGetFileInfoW(
        source,
        Default::default(),
        Some(&mut info),
        size_of::<SHFILEINFOW>() as u32,
        flags,
    );
    if info.hIcon.is_invalid() {
        return None;
    }
    let image = if found != 0 {
        rasterize(info.hIcon)
    } else {
        None
    };
    let _ = DestroyIcon(info.hIcon);
    image
}

/// 在黑白底上各画一次。从差值恢复覆盖度，兼容有 alpha 的图标及旧版透明蒙版。
fn rasterize(icon: HICON) -> Option<ColorImage> {
    let size = PIXELS as usize;
    let mut canvas = Canvas::new(PIXELS, PIXELS * 2)?;
    canvas.px()[..size * size].fill(0xff00_0000);
    canvas.px()[size * size..].fill(0xffff_ffff);
    unsafe {
        for y in [0, PIXELS] {
            DrawIconEx(canvas.hdc(), 0, y, icon, PIXELS, PIXELS, 0, None, DI_NORMAL).ok()?;
        }
    }
    gfx::flush();
    let (black, white) = canvas.px().split_at(size * size);
    let pixels: Vec<_> = black
        .iter()
        .zip(white)
        .map(|(&black, &white)| icon_pixel(black, white))
        .collect();
    pixels
        .iter()
        .any(|color| color.a() != 0)
        .then(|| ColorImage::new([size, size], pixels))
}

/// 32 位 DIB 的低字节是蓝色。黑底渲染已经给出预乘 RGB。
fn icon_pixel(black: u32, white: u32) -> Color32 {
    let [b, g, r, _] = black.to_le_bytes();
    let [wb, wg, wr, _] = white.to_le_bytes();
    let transparent = wb
        .saturating_sub(b)
        .max(wg.saturating_sub(g))
        .max(wr.saturating_sub(r));
    let alpha = 255 - transparent;
    Color32::from_rgba_premultiplied(r.min(alpha), g.min(alpha), b.min(alpha), alpha)
}

/// 用小尺寸窗口轮廓保留无图标时的应用行标识。
fn fallback_image() -> ColorImage {
    const SIZE: usize = 16;
    let mut pixels = vec![Color32::TRANSPARENT; SIZE * SIZE];
    let color = Color32::from_rgb(126, 139, 155);
    for y in 3..13 {
        for x in 2..14 {
            if y <= 5 || y == 12 || x == 2 || x == 13 {
                pixels[y * SIZE + x] = color;
            }
        }
    }
    ColorImage::new([SIZE, SIZE], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_transparency_and_preserves_rgb_channels() {
        assert_eq!(icon_pixel(0, 0x00ff_ffff), Color32::TRANSPARENT);
        assert_eq!(icon_pixel(0x00ff_0000, 0x00ff_0000), Color32::RED);
        assert_eq!(
            icon_pixel(0x0040_0080, 0x00bf_7fff),
            Color32::from_rgba_premultiplied(64, 0, 128, 128)
        );
    }

    #[test]
    #[ignore = "uses the native Shell and installed Windows Notepad, without opening a window"]
    fn resolves_and_uploads_native_application_icon() {
        let windows = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap());
        let target = AppTarget::File(windows.join("System32").join("notepad.exe"));
        let result = SearchResult {
            title: String::from("Notepad"),
            command: crate::commands::ResultCommand::Open(target.clone()),
        };
        let context = Context::default();
        let mut loader = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            IconLoader::update(&mut loader, &context, std::slice::from_ref(&result));
            if let Some(loader) = &loader {
                if let Some((cached, texture)) = loader.cache.front() {
                    assert_eq!(*cached, target);
                    assert_ne!(texture.as_ref().unwrap().id(), loader.fallback.id());
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "waiting for Notepad icon"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
