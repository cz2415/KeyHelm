//! 把真实标签绘制器的离屏样本送进 egui，保持预览与屏幕覆盖层的字体和配色一致。

use std::sync::Arc;

use egui::{Color32, ColorImage, TextureHandle, TextureOptions, Ui};
use windows::core::PCWSTR;

use crate::app::{self, Style, View};
use crate::config::Config;
use crate::gfx::{self, Text};
use crate::keys::tr;
use crate::plugins::screen_search::logic::{self, Hint};
use crate::util::{Pt, Rect};

const WIDTH: i32 = 412;
const HEIGHT: i32 = 196;
const TARGETS: [(i32, i32, i32, i32); 4] = [
    (18, 43, 80, 28),
    (110, 43, 78, 28),
    (18, 86, 170, 52),
    (18, 154, 170, 25),
];

#[derive(Default)]
pub(super) struct Preview {
    texture: Option<TextureHandle>,
    stamp: Option<Stamp>,
}

#[derive(PartialEq)]
struct Stamp {
    font: String,
    size: i32,
    pad: i32,
    radius: i32,
    mask: [u8; 4],
    pill: [u8; 4],
    ink: [u8; 4],
    tile: [u8; 3],
    dpi: f32,
}

impl Preview {
    /// 仅样式或 DPI 变化时重画，离开外观页后一起释放纹理。
    pub(super) fn ui(&mut self, ui: &mut Ui, cfg: &Config) {
        let en = cfg.is_en();
        let dpi = ui.ctx().pixels_per_point().clamp(0.75, 3.0);
        if !self.stamp.as_ref().is_some_and(|key| key.matches(cfg, dpi)) {
            if let Some(image) = draw(cfg, dpi) {
                if let Some(texture) = &mut self.texture {
                    texture.set(image, TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ui.ctx().load_texture(
                        "settings-label-preview",
                        image,
                        TextureOptions::LINEAR,
                    ));
                }
            } else {
                self.texture = None;
            }
            self.stamp = Some(Stamp {
                font: cfg.font.clone(),
                size: cfg.font_px,
                pad: cfg.pad,
                radius: cfg.radius,
                mask: cfg.mask,
                pill: cfg.pill,
                ink: cfg.ink,
                tile: cfg.tile,
                dpi,
            });
        }
        ui.separator();
        ui.label(tr(en, "实时预览", "Live preview"));
        if let Some(texture) = &self.texture {
            let width = (WIDTH as f32).min(ui.available_width());
            let height = width * HEIGHT as f32 / WIDTH as f32;
            ui.image((texture.id(), egui::vec2(width, height)));
        } else {
            ui.small(tr(
                en,
                "无法绘制预览。",
                "The preview could not be rendered.",
            ));
        }
    }
}

impl Stamp {
    /// 只比较影响预览的属性，避免在普通窗口重绘时复制整份配置或字体名。
    fn matches(&self, cfg: &Config, dpi: f32) -> bool {
        self.dpi == dpi
            && self.font == cfg.font
            && self.size == cfg.font_px
            && self.pad == cfg.pad
            && self.radius == cfg.radius
            && self.mask == cfg.mask
            && self.pill == cfg.pill
            && self.ink == cfg.ink
            && self.tile == cfg.tile
    }
}

/// 使用运行中的标签渲染逻辑绘制浅色、深色两份相同内容。
fn draw(cfg: &Config, scale: f32) -> Option<ColorImage> {
    let s = |value: i32| (value as f32 * scale).round() as i32;
    let (w, h) = (s(WIDTH), s(HEIGHT));
    let gap = s(12);
    let half = (w - gap) / 2;
    let right = half + gap;
    let mut base = vec![gfx::premul([247, 249, 252, 255]); (w * h) as usize];
    let mut layer = vec![0; base.len()];
    let family: Vec<u16> = cfg.font.trim().encode_utf16().chain([0]).collect();
    let mut text = Text::new(
        s(256),
        s(72),
        PCWSTR(family.as_ptr()),
        s(cfg.font_px).max(8),
    )?;

    gfx::fill(
        &mut base,
        w,
        h,
        Rect::wh(0, 0, half, h),
        [252, 253, 255, 255],
    );
    gfx::fill(
        &mut base,
        w,
        h,
        Rect::wh(right, 0, w - right, h),
        [32, 39, 51, 255],
    );
    let widgets = [
        (18, 17, 38, 8, false),
        (18, 43, 80, 28, true),
        (110, 43, 78, 28, true),
        (18, 86, 170, 52, true),
        (30, 98, 134, 4, false),
        (30, 108, 116, 4, false),
        (30, 118, 78, 4, false),
        (18, 154, 170, 25, true),
    ];
    let mut hints = Vec::with_capacity(TARGETS.len() * 2);
    let labels = logic::labels(TARGETS.len());
    for (x0, fill, line) in [
        (0, [218, 230, 246, 255], [149, 169, 197, 255]),
        (right, [59, 72, 92, 255], [148, 166, 195, 255]),
    ] {
        for (x, y, width, height, raised) in widgets {
            gfx::fill(
                &mut base,
                w,
                h,
                Rect::wh(x0 + s(x), s(y), s(width), s(height)),
                if raised { fill } else { line },
            );
        }
        for (index, (x, y, width, height)) in TARGETS.into_iter().enumerate() {
            hints.push(Hint {
                rect: Rect::wh(x0 + s(x), s(y), s(width), s(height)),
                label: labels[index].clone(),
                #[cfg(any(feature = "diagnostics", test))]
                name: String::new(),
                tile: index == 2,
                screen_text: false,
            });
        }
    }
    let n = hints.len();
    let view = View::Hints {
        area: Rect::default(),
        shift: Pt::default(),
        hints: Arc::new(hints),
        active: Arc::new(vec![true; n]),
        chips: Arc::new(Vec::new()),
    };
    app::draw_body(
        &mut layer,
        w,
        h,
        &mut text,
        &view,
        Pt::default(),
        scale,
        &Style::new(cfg, scale),
    );
    for (outside, overlay) in base.iter_mut().zip(layer) {
        *outside = gfx::over(*outside, overlay);
    }
    gfx::fill(
        &mut base,
        w,
        h,
        Rect::wh(half, 0, gap, h),
        [247, 249, 252, 255],
    );
    let pixels = base
        .into_iter()
        .map(|color| Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8))
        .collect();
    Some(ColorImage::new([w as usize, h as usize], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_preview_composites_the_current_mask() {
        let mut cfg = Config::default();
        cfg.mask = [19, 36, 52, 255];
        let image = draw(&cfg, 1.0).expect("offscreen label preview");
        assert_eq!(image.resolution(), [412, 196]);
        assert_eq!(image[(2, 2)], Color32::from_rgb(19, 36, 52));
    }
}
