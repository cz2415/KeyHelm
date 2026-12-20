//! 设置窗口的原生绘制。列表、按钮仍由 Win32 负责输入和焦点。
//! 颜色全部来自主题调色板，浅色与深色共用同一套绘制逻辑。

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_HOTLIGHT, ODS_NOFOCUSRECT, ODS_SELECTED};
use crate::config::Theme;
use crate::settings::{COMMANDS, FOOTER_TOP, MAP_DIVIDER, SHORTCUTS, TAB_RULE};

pub const TRIGGER_COLUMN: i32 = 163;
pub(super) const COMMAND_ALIAS_COLUMN: i32 = 225;

/// 界面主题用到的全部颜色。字段含义按用途命名，浅色和深色各一份常量。
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: COLORREF,
    pub field: COLORREF,
    /// 次级按钮的常态底色：浅色是白底，深色略高于窗口底色。
    pub button_face: COLORREF,
    pub ink: COLORREF,
    pub muted: COLORREF,
    pub border: COLORREF,
    pub row_border: COLORREF,
    pub accent: COLORREF,
    pub accent_hover: COLORREF,
    pub accent_pressed: COLORREF,
    pub on_accent: COLORREF,
    pub selected: COLORREF,
    pub key_face: COLORREF,
    pub key_active: COLORREF,
    pub error: COLORREF,
    pub error_face: COLORREF,
    pub error_border: COLORREF,
    pub swatch_border: COLORREF,
}

const LIGHT: Palette = Palette {
    background: rgb(247, 249, 252),
    field: rgb(255, 255, 255),
    button_face: rgb(255, 255, 255),
    ink: rgb(27, 40, 59),
    muted: rgb(73, 91, 116),
    border: rgb(218, 226, 237),
    row_border: rgb(235, 239, 245),
    accent: rgb(34, 84, 169),
    accent_hover: rgb(37, 92, 184),
    accent_pressed: rgb(27, 65, 130),
    on_accent: rgb(255, 255, 255),
    selected: rgb(231, 240, 253),
    key_face: rgb(242, 246, 251),
    key_active: rgb(248, 251, 255),
    error: rgb(159, 40, 32),
    error_face: rgb(255, 243, 240),
    error_border: rgb(240, 200, 193),
    swatch_border: rgb(120, 120, 110),
};

const DARK: Palette = Palette {
    background: rgb(23, 25, 30),
    field: rgb(34, 37, 45),
    button_face: rgb(42, 46, 56),
    ink: rgb(232, 235, 241),
    muted: rgb(154, 163, 178),
    border: rgb(52, 57, 67),
    row_border: rgb(38, 42, 50),
    accent: rgb(62, 124, 232),
    accent_hover: rgb(84, 142, 242),
    accent_pressed: rgb(46, 101, 198),
    on_accent: rgb(255, 255, 255),
    selected: rgb(36, 52, 80),
    key_face: rgb(42, 46, 56),
    key_active: rgb(53, 59, 72),
    error: rgb(255, 138, 128),
    error_face: rgb(58, 35, 37),
    error_border: rgb(110, 58, 58),
    swatch_border: rgb(120, 124, 132),
};

pub fn palette(theme: Theme) -> &'static Palette {
    if theme.is_dark() { &DARK } else { &LIGHT }
}

pub enum Button {
    Tab(bool),
    Primary,
    Secondary,
}

/// Win32 的 COLORREF 按低字节在前存放 RGB。
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// 将逻辑尺寸转成当前窗口的物理像素。
fn px(v: i32, sc: f32) -> i32 {
    (v as f32 * sc).round() as i32
}

/// 画窗口底色和分界线。快捷键与命令页共用列表和编辑器的分隔线。
pub fn background(dc: HDC, area: &RECT, sc: f32, page: usize, p: &Palette) {
    unsafe {
        let saved = SaveDC(dc);
        fill(dc, *area, p.background);
        for y in [TAB_RULE, FOOTER_TOP] {
            let y = px(y, sc);
            fill(dc, RECT { left: 0, top: y, right: area.right, bottom: y + 1 }, p.border);
        }
        if matches!(page, SHORTCUTS | COMMANDS) {
            let x = px(MAP_DIVIDER, sc);
            fill(dc, RECT { left: x, top: px(TAB_RULE + 14, sc), right: x + 1, bottom: px(FOOTER_TOP - 12, sc) }, p.border);
        }
        let _ = RestoreDC(dc, saved);
    }
}

/// 画带原生焦点状态的按钮。填写完整矩形，避免重画时留下选中痕迹。
pub fn button(d: &DRAWITEMSTRUCT, label: &str, font: HFONT, sc: f32, style: Button, p: &Palette) {
    let (dc, r) = (d.hDC, d.rcItem);
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    let hot = d.itemState.0 & ODS_HOTLIGHT.0 != 0;
    let disabled = d.itemState.0 & ODS_DISABLED.0 != 0;
    unsafe {
        let saved = SaveDC(dc);
        fill(dc, r, p.background);
        let color = match style {
            Button::Tab(active) => {
                if active {
                    let inset = px(12, sc);
                    let line = RECT { left: r.left + inset, top: r.bottom - px(3, sc), right: r.right - inset, bottom: r.bottom };
                    fill(dc, line, p.accent);
                    p.accent
                } else {
                    if selected || hot {
                        fill(dc, r, p.key_face);
                    }
                    p.muted
                }
            }
            Button::Primary => {
                let face = if disabled { p.key_face } else if selected { p.accent_pressed } else if hot { p.accent_hover } else { p.accent };
                round(dc, r, px(7, sc), face, face);
                if disabled { p.muted } else { p.on_accent }
            }
            Button::Secondary => {
                let face = if selected { p.selected } else if hot || disabled { p.key_face } else { p.button_face };
                round(dc, r, px(7, sc), face, p.border);
                if disabled { p.muted } else { p.ink }
            }
        };
        let _ = SelectObject(dc, HGDIOBJ(font.0));
        draw_text(dc, r, label, color, DT_CENTER | DT_END_ELLIPSIS);
        focus(d, inset(r, px(4, sc), px(4, sc)));
        let _ = RestoreDC(dc, saved);
    }
}

/// 画一行快捷键。长键名和动作根据列宽省略，放行行带回转箭头。
pub fn row(d: &DRAWITEMSTRUCT, trigger: &str, action: &str, font: HFONT, sc: f32, pass: bool, invalid: bool, p: &Palette) {
    let (dc, r) = (d.hDC, d.rcItem);
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    unsafe {
        let saved = SaveDC(dc);
        fill(dc, r, if selected { p.selected } else { p.field });
        fill(dc, RECT { top: r.bottom - 1, ..r }, p.row_border);
        if selected {
            fill(dc, RECT { right: r.left + px(3, sc), bottom: r.bottom - 1, ..r }, p.accent);
        }
        let _ = SelectObject(dc, HGDIOBJ(font.0));
        let column = r.left + px(TRIGGER_COLUMN, sc);
        let available = r.right.min(column) - px(if pass { 28 } else { 10 }, sc);
        let left = r.left + px(10, sc);
        let mut measured = SIZE::default();
        let key: Vec<u16> = trigger.encode_utf16().collect();
        let _ = GetTextExtentPoint32W(dc, &key, &mut measured);
        let right = (left + measured.cx + px(16, sc)).min(available);
        if right > left {
            let h = px(22, sc).min(r.bottom - r.top);
            let top = (r.top + r.bottom - h) / 2;
            let badge = RECT { left, top, right, bottom: top + h };
            let face = if invalid { p.error_face } else if selected { p.key_active } else { p.key_face };
            round(dc, badge, px(6, sc), face, if invalid { p.error_border } else { p.border });
            draw_text(dc, inset(badge, px(6, sc), 0), trigger, if invalid { p.error } else { p.ink }, DT_CENTER | DT_END_ELLIPSIS);
            if pass {
                let marker = RECT { left: right + px(2, sc), right: (right + px(22, sc)).min(column), ..r };
                draw_text(dc, marker, "↪", p.accent, DT_CENTER);
            }
        }
        let description = RECT { left: column, right: r.right - px(10, sc), ..r };
        draw_text(dc, description, action, if invalid { p.error } else { p.ink }, DT_LEFT | DT_END_ELLIPSIS);
        focus(d, inset(r, px(3, sc), px(1, sc)));
        let _ = RestoreDC(dc, saved);
    }
}

/// 命令 ID 和别名分别省略，完整文字可在右侧表单中查看。
pub(super) fn command_row(d: &DRAWITEMSTRUCT, id: &str, aliases: &str, font: HFONT, sc: f32, p: &Palette) {
    let (dc, r) = (d.hDC, d.rcItem);
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    unsafe {
        let saved = SaveDC(dc);
        fill(dc, r, if selected { p.selected } else { p.field });
        fill(dc, RECT { top: r.bottom - 1, ..r }, p.row_border);
        if selected {
            fill(dc, RECT { right: r.left + px(3, sc), bottom: r.bottom - 1, ..r }, p.accent);
        }
        let _ = SelectObject(dc, HGDIOBJ(font.0));
        let left = r.left + px(10, sc);
        let split = r.left + px(COMMAND_ALIAS_COLUMN, sc);
        let flags = DT_LEFT | DT_END_ELLIPSIS;
        draw_text(dc, RECT { left, right: split - px(8, sc), ..r }, id, p.ink, flags);
        draw_text(dc, RECT { left: split, right: r.right - px(8, sc), ..r }, aliases, p.muted, flags);
        focus(d, inset(r, px(3, sc), px(1, sc)));
        let _ = RestoreDC(dc, saved);
    }
}

/// 插件行分两行显示名称和状态，保持原生列表的键盘焦点反馈。
pub fn plugin_row(d: &DRAWITEMSTRUCT, name: &str, status: &str, font: HFONT, sc: f32, p: &Palette) {
    let (dc, r) = (d.hDC, d.rcItem);
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    unsafe {
        let saved = SaveDC(dc);
        fill(dc, r, if selected { p.selected } else { p.field });
        fill(dc, RECT { top: r.bottom - 1, ..r }, p.row_border);
        if selected { fill(dc, RECT { right: r.left + px(3, sc), bottom: r.bottom - 1, ..r }, p.accent); }
        let _ = SelectObject(dc, HGDIOBJ(font.0));
        let text = inset(r, px(11, sc), px(4, sc));
        let split = (text.top + text.bottom) / 2;
        draw_text(dc, RECT { bottom: split, ..text }, name, p.ink, DT_LEFT | DT_END_ELLIPSIS);
        draw_text(dc, RECT { top: split, ..text }, status, p.muted, DT_LEFT | DT_END_ELLIPSIS);
        focus(d, inset(r, px(3, sc), px(1, sc)));
        let _ = RestoreDC(dc, saved);
    }
}

/// 用设备上下文的系统画刷填色，避免每行创建和释放 GDI 对象。
unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    let _ = SetDCBrushColor(dc, color);
    let _ = FillRect(dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
}

/// 用系统画笔和画刷画圆角底面。
unsafe fn round(dc: HDC, r: RECT, radius: i32, face: COLORREF, stroke: COLORREF) {
    let _ = SelectObject(dc, GetStockObject(DC_BRUSH));
    let _ = SelectObject(dc, GetStockObject(DC_PEN));
    let _ = SetDCBrushColor(dc, face);
    let _ = SetDCPenColor(dc, stroke);
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
}

/// 单行文本垂直居中，按列宽裁切，保留文字中的 &。
pub(crate) unsafe fn draw_text(dc: HDC, mut r: RECT, label: &str, color: COLORREF, align: DRAW_TEXT_FORMAT) {
    // 空文字无需绘制，也避免向 Win32 传递空切片的悬空指针。
    if label.is_empty() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut label: Vec<u16> = label.encode_utf16().collect();
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, color);
    let _ = DrawTextW(dc, &mut label, &mut r, align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
}

/// 为键盘操作保留系统焦点框。
unsafe fn focus(d: &DRAWITEMSTRUCT, r: RECT) {
    if d.itemState.0 & (ODS_FOCUS.0 | ODS_NOFOCUSRECT.0) == ODS_FOCUS.0 {
        let _ = DrawFocusRect(d.hDC, &r);
    }
}

/// 矩形各边等距内缩，供文本边距和焦点框使用。
fn inset(r: RECT, x: i32, y: i32) -> RECT {
    RECT { left: r.left + x, top: r.top + y, right: r.right - x, bottom: r.bottom - y }
}
