//! 目标筛选、标签分配和 hints 选择的状态机. 纯逻辑, 不依赖 Win32.

use std::collections::HashMap;
use std::sync::Arc;
use crate::logic::{chip, key_char, Act, Chip, Mods, Step, Want};
use crate::util::{Pt, Rect};

/// 标签字母表. g 和 i 留给网格和输入框命令.
pub const ALPHABET: &[u8] = b"sdjklfaehrmuowxcynpqtvbz";
pub const MAX_HINTS: usize = ALPHABET.len() * ALPHABET.len();

pub use super::model::{ct, RawCand, TextHit};
#[cfg(test)]
use super::model::join_words;

#[derive(Clone, Debug)]
pub struct Hint {
    pub rect: Rect,
    pub label: String,
    #[cfg(any(feature = "diagnostics", test))]
    pub name: String,
    /// 纯文本区切出来的格子: 选中后还能继续细分.
    pub tile: bool,
    /// OCR 识别出来的文字行，贴标签时优先留出文字。
    pub screen_text: bool,
}

/// 数值越高越是明确的点击目标; None 表示不要.
fn rank(c: &RawCand) -> Option<u8> {
    use ct::*;
    if is_noise(c.ctype) {
        return None;
    }
    Some(match c.ctype {
        HYPERLINK | BUTTON | MENU_ITEM | TAB_ITEM | CHECK_BOX | RADIO_BUTTON | SPLIT_BUTTON | LIST_ITEM
        | TREE_ITEM => 5,
        COMBO_BOX | EDIT | SLIDER | SPINNER | THUMB | DATA_ITEM => 4,
        _ if c.action => 3,
        // 只是能聚焦、没有动作的元素: 最弱的目标, 后面数量有上限
        _ if c.focusable => 1,
        _ => return None,
    })
}

/// 前 n 个标签. 目标不多于字母数时全是单键, 否则全是两键 (同样长度, 不会互相成为前缀).
pub fn labels(n: usize) -> Vec<String> {
    let m = ALPHABET.len();
    let mut v: Vec<String> = Vec::with_capacity(n);
    if n <= m {
        v.extend(ALPHABET[..n].iter().map(|&c| (c as char).to_string()));
    } else {
        'outer: for &a in ALPHABET {
            for &b in ALPHABET {
                if v.len() == n {
                    break 'outer;
                }
                v.push(format!("{}{}", a as char, b as char));
            }
        }
    }
    v
}

/// 把一大块区域切成最多 3×3. 已经很小 (不超过 110×70) 就不用切, 返回 None.
pub fn subdivide(r: Rect) -> Option<Vec<Rect>> {
    let (w, h) = (r.w().max(1), r.h().max(1));
    let cols = ((w + 109) / 110).clamp(1, 3);
    let rows = ((h + 69) / 70).clamp(1, 3);
    if cols * rows <= 1 {
        return None;
    }
    Some(
        (0..rows)
            .flat_map(|row| {
                (0..cols).map(move |col| {
                    Rect::new(
                        r.l + col * w / cols,
                        r.t + row * h / rows,
                        r.l + (col + 1) * w / cols,
                        r.t + (row + 1) * h / rows,
                    )
                })
            })
            .collect(),
    )
}

/// 扫描结果 -> 最终的标签列表. `clip` 是目标窗口在屏幕上的可见范围.
pub fn build_hints(cands: &[RawCand], texts: &[Rect], clip: Rect) -> Vec<Hint> {
    build_hints_from(cands.iter(), texts, clip)
}

/// 先筛输入框，再复用裁剪、去重和标签分配。多行输入框也只贴一个标签。
pub fn build_input_hints(cands: &[RawCand], clip: Rect) -> Vec<Hint> {
    build_hints_from(cands.iter().filter(|c| c.editable), &[], clip)
}

/// 裁剪并去重候选，只在诊断构建和测试中复制标签的名称。
fn build_hints_from<'a>(cands: impl IntoIterator<Item = &'a RawCand>, texts: &[Rect], clip: Rect) -> Vec<Hint> {
    let mut keep = Vec::new();
    for c in cands {
        let Some(rk) = rank(c) else { continue };
        let r = c.rect.intersect(clip);
        if r.w() < 6 || r.h() < 6 {
            continue;
        }
        // 只是"能聚焦"而没有动作的元素, 大的多半是面板, 不贴
        if rk == 1 && (r.w() > 260 || r.h() > 260) {
            continue;
        }
        keep.push((rk, r, c));
    }
    // 排序规则不变。同一格内任意两点在两个方向都最多相距 4 像素，因此只需存一个中心。
    keep.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.area().cmp(&b.1.area())));
    const CELL: i32 = 5;
    let mut centers = HashMap::<(i32, i32), Pt>::new();
    keep.retain(|k| {
        let c = k.1.center();
        // 副屏坐标可为负数，需要向下取整才能让跨零点的格子保持等宽。
        let (x, y) = (c.x.div_euclid(CELL), c.y.div_euclid(CELL));
        for nx in x - 1..=x + 1 {
            for ny in y - 1..=y + 1 {
                if centers.get(&(nx, ny)).is_some_and(|p| {
                    p.x.abs_diff(c.x) < CELL as u32 && p.y.abs_diff(c.y) < CELL as u32
                }) {
                    return false;
                }
            }
        }
        centers.insert((x, y), c);
        true
    });
    drop(centers);
    keep.sort_by_key(|k| (k.1.t, k.1.l));

    // 弱目标最多留 60 个, 免得淹没真正的按钮
    let mut weak = 0;
    let mut hints: Vec<Hint> = keep
        .into_iter()
        .filter_map(|(rk, r, _candidate)| {
            if rk == 1 {
                weak += 1;
                if weak > 60 {
                    return None;
                }
            }
            Some(Hint {
                rect: r,
                label: String::new(),
                #[cfg(any(feature = "diagnostics", test))]
                name: _candidate.name.clone(),
                tile: false,
                screen_text: false,
            })
        })
        .collect();

    for tr in texts {
        let r = tr.intersect(clip);
        let Some(parts) = subdivide(r) else { continue };
        // 里面有别的目标就交给它们，否则把文档区域切成格子。
        // 贴着边缘的细长条 (滚动条的箭头和滑块, 记事本这类应用把它们报成 Button) 不算.
        let on_edge = |h: &Hint| {
            (h.rect.w() <= 32 && (h.rect.r >= r.r - 2 || h.rect.l <= r.l + 2))
                || (h.rect.h() <= 32 && (h.rect.b >= r.b - 2 || h.rect.t <= r.t + 2))
        };
        if hints.iter().any(|h| !on_edge(h) && r.contains(h.rect.center()) && h.rect != r) {
            continue;
        }
        hints.retain(|h| h.rect != r);
        hints.extend(parts.into_iter().map(|rect| Hint {
            rect,
            label: String::new(),
            #[cfg(any(feature = "diagnostics", test))]
            name: String::new(),
            tile: true,
            screen_text: false,
        }));
    }

    hints.truncate(MAX_HINTS);
    let labels = labels(hints.len());
    for (h, l) in hints.iter_mut().zip(labels) {
        h.label = l;
    }
    hints
}

/// 给界面线程看的一帧。
pub struct Snap {
    pub hints: Arc<Vec<Hint>>,
    pub active: Vec<bool>,
    /// 所有标签整体挪了多少 (方向键调位置用).
    pub shift: Pt,
    pub chips: Vec<Chip>,
}

/// 检测方式。屏幕文字只补充控件检测遗漏的目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detector {
    Window,
    Image,
}

impl Detector {
    pub fn name(self, en: bool) -> &'static str {
        match (self, en) {
            (Detector::Window, false) => "控件",
            (Detector::Image, false) => "屏幕文字",
            (Detector::Window, true) => "Controls",
            (Detector::Image, true) => "Screen text",
        }
    }

    pub fn next(self) -> Detector {
        match self {
            Detector::Window => Detector::Image,
            Detector::Image => Detector::Window,
        }
    }
}

/// 图像检测的结果: 第二种检测只补第一种漏掉的. `base` 是第一种 (读无障碍树) 贴出来的标签, 这里一个都不重复;
/// 识别出来的词, 要是已经落在其中某个界面元素上 (比如按钮上的字), 第一种已经能点到, 也不再贴.
/// 返回的只有补上的那些, 按位置重排、重新分配标签.
pub fn build_image_hints(base: &[Hint], words: &[TextHit], clip: Rect) -> Vec<Hint> {
    let mut hints: Vec<Hint> = Vec::new();
    for w in words {
        let r = w.rect.intersect(clip);
        if r.w() < 4 || r.h() < 4 {
            continue;
        }
        if base.iter().any(|h| !h.tile && h.rect.contains(r.center())) {
            continue;
        }
        hints.push(Hint {
            rect: r,
            label: String::new(),
            #[cfg(any(feature = "diagnostics", test))]
            name: w.text.clone(),
            tile: false,
            screen_text: true,
        });
    }
    hints.sort_by_key(|h| (h.rect.t, h.rect.l));
    hints.truncate(MAX_HINTS);
    let labels = labels(hints.len());
    for (h, l) in hints.iter_mut().zip(labels) {
        h.label = l;
    }
    hints
}

/// hints 模式: 给界面元素贴标签, 输入标签即操作.
pub struct Picker {
    pub hints: Arc<Vec<Hint>>,
    /// 提示条上的文字用英文 (跟着界面语言).
    pub en: bool,
    /// 输入框标签选中后固定左击并结束模式，让键盘回到目标应用。
    pub inputs_only: bool,
    /// 已经输入的标签前缀.
    typed: String,
    want: Want,
    /// 开着时, 操作之后不退出, 刷新标签后继续.
    keep: bool,
    shift: Pt,
    /// 这次操作之后要重新扫描 (保持打开时).
    refresh: bool,
    info: String,
}

impl Picker {
    pub fn new() -> Picker {
        Picker {
            hints: Arc::default(),
            en: false,
            inputs_only: false,
            typed: String::new(),
            want: Want::Click,
            keep: false,
            shift: Pt::default(),
            refresh: false,
            info: String::new(),
        }
    }

    /// 开关"保持打开" (单点 Alt).
    pub fn toggle_keep(&mut self) {
        self.keep = !self.keep;
    }

    /// 取走"操作之后要重新扫描"的请求.
    pub fn take_refresh(&mut self) -> bool {
        std::mem::take(&mut self.refresh)
    }

    /// 把所有标签整体挪一点 (只影响画的位置, 不影响点的位置).
    pub fn nudge(&mut self, dx: i32, dy: i32) {
        self.shift = Pt::new(self.shift.x + dx, self.shift.y + dy);
    }

    /// 换一批标签. 标签按顺序重新分配, 之前的输入全部作废.
    #[cfg(any(feature = "diagnostics", test))]
    pub fn set(&mut self, hints: Vec<Hint>, info: String) {
        let labels = labels(hints.len());
        let mut hints = hints;
        hints.truncate(labels.len());
        for (hint, label) in hints.iter_mut().zip(labels) {
            hint.label = label;
        }
        self.set_prepared(Arc::new(hints), info);
    }

    /// 使用扫描线程已经分配好标签的结果，重置输入，不复制标签内容。
    pub fn set_prepared(&mut self, hints: Arc<Vec<Hint>>, info: String) {
        self.hints = hints;
        self.info = info;
        self.typed.clear();
        self.want = Want::Click;
    }

    /// 提示条上那段说明 (目标数、耗时).
    pub fn info(&self) -> &str {
        &self.info
    }

    /// 只换提示条上的那段说明 (标签不动).
    pub fn set_info(&mut self, info: String) {
        self.info = info;
    }

    fn act_at(pt: Pt, want: Want, mods: Mods) -> Act {
        match want {
            Want::Double => Act::Click { pt, button: 0, count: 2 },
            Want::Select => Act::Click { pt, button: 0, count: 3 },
            Want::Right => Act::Click { pt, button: 1, count: 1 },
            Want::Middle => Act::Click { pt, button: 2, count: 1 },
            Want::Hover => Act::Hover(pt),
            // 左键: 按住 Ctrl 是右键, 按住 Shift 是双击
            Want::Click => Act::Click {
                pt,
                button: u8::from(mods.ctrl),
                count: if mods.shift && !mods.ctrl { 2 } else { 1 },
            },
        }
    }

    fn resolve(&mut self, i: usize, mods: Mods) -> Step {
        let h = &self.hints[i];
        if self.inputs_only {
            return Step::Go(Act::Click { pt: h.rect.center(), button: 0, count: 1 });
        }
        if h.tile {
            // 大格子继续细分, 小格子直接点中心
            if let Some(parts) = subdivide(h.rect) {
                let labels = labels(parts.len());
                self.hints = Arc::new(
                    parts
                        .into_iter()
                        .zip(labels)
                        .map(|(rect, label)| Hint {
                            rect,
                            label,
                            #[cfg(any(feature = "diagnostics", test))]
                            name: String::new(),
                            tile: true,
                            screen_text: false,
                        })
                        .collect(),
                );
                self.typed.clear();
                return Step::Stay;
            }
        }
        let pt = h.rect.center();
        self.fire_at(pt, mods)
    }

    /// 按选好的动作在 `pt` 处操作. 保持打开时做完留在模式里, 并要求刷新标签.
    fn fire_at(&mut self, pt: Pt, mods: Mods) -> Step {
        let act = Self::act_at(pt, self.want, mods);
        self.want = Want::Click;
        if self.keep || mods.alt {
            self.refresh = true;
            Step::Do(act)
        } else {
            Step::Go(act)
        }
    }

    pub fn feed(&mut self, vk: u32, mods: Mods) -> Step {
        let Some(c) = key_char(vk) else { return Step::Pass };
        // 普通标签还没输入前缀时，数字键 1-6 选动作。
        if !self.inputs_only && self.typed.is_empty() {
            if c == '\x1b' {
                return Step::Exit;
            }
            if let Some(w) = Want::from_key(c) {
                self.want = w;
                return Step::Stay;
            }
        }
        match c {
            '\x1b' => Step::Exit,
            '\x08' => {
                self.typed.pop();
                self.want = Want::Click;
                Step::Stay
            }
            'A'..='Z' => {
                self.typed.push(c.to_ascii_lowercase());
                let hits: Vec<usize> = self
                    .hints
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.label.starts_with(&self.typed))
                    .map(|(i, _)| i)
                    .collect();
                match hits.len() {
                    0 => Step::Exit,
                    1 => self.resolve(hits[0], mods),
                    _ => Step::Stay,
                }
            }
            _ => Step::Pass,
        }
    }

    /// 生成当前标签画面，并按网格插件的启用状态显示入口提示。
    pub fn snap(&self, grid_enabled: bool) -> Snap {
        let en = self.en;
        let t = |zh: &'static str, eng: &'static str| crate::keys::tr(en, zh, eng);
        let active: Vec<bool> = self.hints.iter().map(|h| h.label.starts_with(&self.typed)).collect();
        let left = active.iter().filter(|a| **a).count();
        let mut chips = vec![chip("Esc", t("关闭", "Close"))];
        chips.push(chip("", self.info.clone()));
        if !self.inputs_only {
            if self.want != Want::Click {
                chips.push(chip(t("动作", "Action"), self.want.name(en)));
            }
            chips.extend([
                chip("Ctrl", t("右键", "Right click")),
                chip("Shift", t("双击", "Double click")),
                chip("1-6", t("动作", "Action")),
                chip(
                    "Alt",
                    if en {
                        format!("Keep: {}", if self.keep { "on" } else { "off" })
                    } else {
                        format!("保持: {}", if self.keep { "开" } else { "关" })
                    },
                ),
                chip("i", t("输入框", "Input fields")),
            ]);
        }
        chips.push(chip("←↑↓→", t("移动标签", "Move labels")));
        if grid_enabled {
            chips.push(chip("g", t("网格", "Grid")));
        }
        if !self.typed.is_empty() {
            chips.push(chip("", if en { format!("Typed \"{}\", {} left", self.typed, left) } else { format!("已输入 \"{}\", 剩余 {}", self.typed, left) }));
        }
        Snap { hints: self.hints.clone(), active, shift: self.shift, chips }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::vk;

    fn cand(l: i32, t: i32, w: i32, h: i32, ctype: i32, name: &str) -> RawCand {
        RawCand {
            rect: Rect::wh(l, t, w, h),
            name: name.to_string(),
            ctype,
            action: true,
            focusable: true,
            editable: ctype == ct::EDIT,
        }
    }

    fn hint(l: i32, t: i32, w: i32, h: i32, label: &str) -> Hint {
        Hint {
            rect: Rect::wh(l, t, w, h),
            label: label.to_string(),
            name: label.to_string(),
            tile: false,
            screen_text: false,
        }
    }

    /// 依次输入按键, 返回最后一个结果; 中途退出模式就停.
    fn type_keys(p: &mut Picker, keys: &str) -> Step {
        let mut last = Step::Stay;
        for c in keys.chars() {
            last = p.feed(c as u32, Mods::default());
            if !matches!(last, Step::Stay) {
                break;
            }
        }
        last
    }

    #[test]
    fn labels_are_prefix_free() {
        let l = labels(300);
        assert_eq!(l.len(), 300);
        assert!(l.iter().all(|x| x.len() == 2));
        for a in &l {
            assert!(l.iter().filter(|b| *b == a).count() == 1, "duplicate {a}");
        }
        assert_eq!(labels(5), ["s", "d", "j", "k", "l"]);
        for c in labels(MAX_HINTS) {
            assert!(!c.contains(['i', 'g']), "{c}");
        }
        let all: Vec<u8> = labels(ALPHABET.len())
            .iter()
            .flat_map(|s| s.bytes().collect::<Vec<u8>>())
            .collect();
        assert_eq!(all, ALPHABET.to_vec());
    }

    #[test]
    fn input_hints_only_label_visible_editable_fields_once() {
        let editor = cand(10, 20, 500, 300, ct::EDIT, "Editor");
        let mut read_only = cand(10, 350, 150, 30, ct::EDIT, "Read only");
        read_only.editable = false;
        let cands = [
            editor.clone(),
            editor.clone(),
            read_only,
            cand(20, 400, 30, 20, ct::BUTTON, "Save"),
            cand(20, 450, 150, 30, ct::EDIT, "Search"),
            cand(20, 900, 150, 30, ct::EDIT, "Offscreen"),
        ];

        let hints = build_input_hints(&cands, Rect::wh(0, 0, 800, 600));
        assert_eq!(hints.len(), 2);
        assert_eq!((hints[0].name.as_str(), hints[0].rect), ("Editor", editor.rect));
        assert_eq!(hints[1].name, "Search");
        assert!(hints.iter().all(|h| !h.tile));
    }

    #[test]
    fn build_drops_containers_and_duplicates() {
        let big = Rect::wh(0, 0, 2000, 2000);
        let mut big_focusable = cand(500, 500, 500, 500, ct::CUSTOM, "big");
        big_focusable.action = false; // 只是能聚焦 -> 丢
        let cands = vec![
            cand(10, 10, 100, 30, ct::BUTTON, "A"),
            cand(11, 11, 98, 28, ct::CUSTOM, "A inner"), // 同位置, 等级低 -> 丢
            cand(0, 0, 800, 600, ct::PANE, "pane"),     // 容器 -> 丢
            big_focusable,
            cand(200, 10, 100, 30, ct::BUTTON, "B"),
        ];
        let hints = build_hints(&cands, &[], big);
        let names: Vec<&str> = hints.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(hints[0].label, "s");
    }

    #[test]
    fn nearby_centers_are_deduplicated_across_negative_cell_boundaries() {
        let refs = [
            cand(-9, -9, 6, 6, ct::BUTTON, "first"),
            cand(-9, -9, 6, 6, ct::BUTTON, "same rank and position"),
            cand(-5, -5, 6, 6, ct::BUTTON, "four pixels away"),
            cand(-4, -4, 6, 6, ct::BUTTON, "second"),
            cand(0, 0, 6, 6, ct::BUTTON, "across zero"),
            cand(1, 1, 6, 6, ct::BUTTON, "third"),
        ];
        let built = build_hints(&refs, &[], Rect::wh(-20, -20, 40, 40));
        let labeled: Vec<_> = built.iter().map(|h| (h.name.as_str(), h.label.as_str())).collect();
        assert_eq!(labeled, [("first", "s"), ("second", "d"), ("third", "j")]);
    }

    #[test]
    fn plain_text_area_becomes_tiles() {
        let big = Rect::wh(0, 0, 2000, 2000);
        let editor = Rect::wh(300, 100, 900, 600);
        let cands = vec![
            cand(300, 100, 900, 600, ct::DOCUMENT, "doc"), // 纯文本区自己不再是目标
            cand(10, 10, 80, 30, ct::BUTTON, "A"),
            cand(1300, 10, 600, 220, ct::EDIT, "input"), // 大输入框也只贴一个普通标签
        ];
        let hints = build_hints(&cands, &[editor], big);
        let (tiles, normal): (Vec<&Hint>, Vec<&Hint>) = hints.iter().partition(|h| h.tile);
        assert_eq!(normal.len(), 2);
        assert!(normal.iter().any(|h| h.name == "input" && h.rect == cands[2].rect));
        assert_eq!(tiles.len(), 9);
        assert!(tiles.iter().all(|t| editor.contains(t.rect.center())));
        assert!(hints.iter().all(|h| !h.tile || editor.contains(h.rect.center())));
    }

    #[test]
    fn text_area_with_buttons_inside_is_not_tiled() {
        let big = Rect::wh(0, 0, 2000, 2000);
        let page = Rect::wh(0, 0, 1200, 800);
        let cands = vec![
            cand(0, 0, 1200, 800, ct::DOCUMENT, "page"),
            cand(100, 100, 80, 30, ct::HYPERLINK, "link"),
        ];
        let hints = build_hints(&cands, &[page], big);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].name, "link");
    }

    #[test]
    fn scrollbar_parts_do_not_block_tiling() {
        // 记事本: 正文是 Document, 右边缘的滚动条箭头和滑块是落在里面的 Button
        let big = Rect::wh(0, 0, 2000, 2000);
        let doc = Rect::wh(0, 0, 1902, 974);
        let cands = vec![
            cand(0, 0, 1902, 974, ct::DOCUMENT, "doc"),
            cand(1876, 0, 26, 26, ct::BUTTON, "up"),
            cand(1876, 401, 26, 547, ct::BUTTON, "thumb"),
            cand(1876, 948, 26, 26, ct::BUTTON, "down"),
        ];
        let hints = build_hints(&cands, &[doc], big);
        let tiles: Vec<&Hint> = hints.iter().filter(|h| h.tile).collect();
        assert_eq!(tiles.len(), 9, "the document is tiled");
        assert_eq!(hints.len(), 12, "the scrollbar parts stay clickable too");
    }

    #[test]
    fn single_key_label_clicks_center() {
        let mut p = Picker::new();
        p.set(vec![hint(100, 100, 60, 20, "s"), hint(300, 100, 60, 20, "f")], String::new());
        assert_eq!(
            type_keys(&mut p, "S"),
            Step::Go(Act::Click { pt: Pt::new(130, 110), button: 0, count: 1 })
        );
    }

    #[test]
    fn two_key_labels_need_both_keys() {
        let n = 30;
        let hints: Vec<Hint> = (0..n).map(|i| hint(i * 50, 10, 40, 20, "")).collect();
        let mut p = Picker::new();
        p.set(hints, String::new());
        let last = p.hints[29].label.clone();
        let mut keys = last.chars();
        let first = keys.next().unwrap().to_ascii_uppercase() as u32;
        // 第一个键之后还有多个候选, 留在模式里
        let stay = p.hints.iter().filter(|h| h.label.starts_with((first as u8 | 0x20) as char)).count();
        assert!(stay >= 2);
        assert_eq!(p.feed(first, Mods::default()), Step::Stay);
        assert_eq!(
            p.feed(keys.next().unwrap().to_ascii_uppercase() as u32, Mods::default()),
            Step::Go(Act::Click { pt: Pt::new(29 * 50 + 20, 20), button: 0, count: 1 })
        );
    }

    /// 建一个只有一个标签 "s" 的选择器, 标签在 (0,0)-(10,10).
    fn one() -> Picker {
        let mut p = Picker::new();
        p.set(vec![hint(0, 0, 10, 10, "s")], String::new());
        p
    }

    #[test]
    fn modifiers_pick_click_variants() {
        // Ctrl 按住是右键 (和 Fluent Search 一致), Shift 是双击
        let step = one().feed(b'S' as u32, Mods { ctrl: true, ..Default::default() });
        assert_eq!(step, Step::Go(Act::Click { pt: Pt::new(5, 5), button: 1, count: 1 }));
        let step = one().feed(b'S' as u32, Mods { shift: true, ..Default::default() });
        assert_eq!(step, Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 2 }));
        let step = one().feed(b'S' as u32, Mods::default());
        assert_eq!(step, Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 1 }));
    }

    #[test]
    fn digits_choose_the_action_for_the_next_label() {
        // 先按数字再输标签: 2 双击, 3 连点三下选中文本, 4 右键, 5 悬停, 6 中键
        let mut p = one();
        assert_eq!(p.feed(b'2' as u32, Mods::default()), Step::Stay);
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 2 }));
        let mut p = one();
        p.feed(b'3' as u32, Mods::default());
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 3 }));
        let mut p = one();
        p.feed(b'4' as u32, Mods::default());
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 1, count: 1 }));
        let mut p = one();
        p.feed(b'5' as u32, Mods::default());
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Hover(Pt::new(5, 5))));
        let mut p = one();
        p.feed(b'6' as u32, Mods::default());
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 2, count: 1 }));
    }

    #[test]
    fn chosen_action_is_used_once() {
        // 用一次就恢复成左键; 退格也会取消
        let mut p = one();
        p.feed(b'4' as u32, Mods::default());
        assert_eq!(p.want, Want::Right);
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 1, count: 1 }));
        assert_eq!(p.want, Want::Click);
        let mut p = one();
        p.feed(b'4' as u32, Mods::default());
        p.feed(vk::BACK as u32, Mods::default());
        assert_eq!(p.want, Want::Click);
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 1 }));
    }

    #[test]
    fn keep_open_stays_in_the_mode_and_asks_for_a_refresh() {
        // Alt 按住: 做完留在模式里
        let mut p = one();
        assert_eq!(p.feed(b'S' as u32, Mods { alt: true, ..Default::default() }), Step::Do(Act::Click { pt: Pt::new(5, 5), button: 0, count: 1 }));
        assert!(p.take_refresh(), "labels must be refreshed after the click");
        assert!(!p.take_refresh(), "only once");
        // 单点 Alt 切换"保持打开"
        let mut p = one();
        p.toggle_keep();
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Do(Act::Click { pt: Pt::new(5, 5), button: 0, count: 1 }));
        assert!(p.take_refresh());
        p.set(vec![hint(0, 0, 10, 10, "s")], String::new());
        // 再点一次关掉
        p.toggle_keep();
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(5, 5), button: 0, count: 1 }));
        assert!(!p.take_refresh());
    }

    #[test]
    fn image_hints_only_add_what_the_controls_missed() {
        let big = Rect::wh(0, 0, 2000, 2000);
        let mut save = hint(100, 10, 80, 30, "s");
        save.name = "Save".into();
        let base = vec![
            save, // 按钮 "Save"
            Hint { rect: Rect::wh(500, 500, 300, 200), label: "d".into(), name: String::new(), tile: true, screen_text: false },
        ];
        let words = |r: Rect, t: &str| TextHit { rect: r, text: t.to_string() };
        let hints = build_image_hints(
            &base,
            &[
                words(Rect::wh(105, 15, 70, 20), "Save"),   // 落在按钮里面: 第一种已经能点到, 不重复贴
                words(Rect::wh(300, 400, 60, 24), "设置"),  // 第一种漏掉的字
                words(Rect::wh(1990, 600, 40, 20), "edge"), // 超出范围: 裁到 10 像素宽, 仍然可用
                words(Rect::wh(2050, 600, 40, 20), "gone"), // 完全在范围外: 丢
            ],
            big,
        );
        // 第一种已经贴过的 (按钮和文字格) 一个都不重复
        let names: Vec<&str> = hints.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["设置", "edge"]);
        assert!(hints.iter().all(|h| !h.tile && h.screen_text), "OCR words replace the document tiles");
        // 标签从头分配
        assert_eq!((hints[0].label.as_str(), hints[1].label.as_str()), ("s", "d"));
        assert_eq!(hints[1].rect, Rect::wh(1990, 600, 10, 20));
        // 没有漏掉的就是空的
        assert!(build_image_hints(&base, &[words(Rect::wh(105, 15, 70, 20), "Save")], big).is_empty());
    }

    #[test]
    fn chips_follow_the_language() {
        let mut p = Picker::new();
        p.set(vec![hint(0, 0, 50, 20, "s")], "3 个目标 · 20 ms".into());
        let zh = |p: &Picker| p.snap(true).chips.iter().map(|c| format!("{}={}", c.key, c.text)).collect::<Vec<_>>();
        assert_eq!(
            zh(&p)[..4],
            ["Esc=关闭", "=3 个目标 · 20 ms", "Ctrl=右键", "Shift=双击"]
        );
        assert!(zh(&p).contains(&"Alt=保持: 关".to_string()));
        p.en = true;
        let en = zh(&p);
        assert_eq!(en[..4], ["Esc=Close", "=3 个目标 · 20 ms", "Ctrl=Right click", "Shift=Double click"]);
        assert!(en.contains(&"Alt=Keep: off".to_string()) && en.contains(&"g=Grid".to_string()));
        assert_eq!((Detector::Window.name(false), Detector::Image.name(false)), ("控件", "屏幕文字"));
        assert_eq!((Detector::Window.name(true), Detector::Image.name(true)), ("Controls", "Screen text"));
        assert_eq!((Want::Right.name(false), Want::Right.name(true)), ("右键", "Right click"));
    }

    #[test]
    fn words_on_a_line_join_into_one_target() {
        let w = |y: i32, l: i32, r: i32, t: &str| (Rect::new(l, y, r, y + 16), t.to_string());
        let hits = join_words(&[
            // 一句中英混排: 挨着的词并成一段, 英文词之间补空格
            vec![w(100, 0, 16, "收到"), w(100, 16, 32, "那就"), w(100, 36, 106, "zcode"), w(100, 110, 126, "测试"), w(100, 220, 250, "OK")],
            // 隔得远的是另外的目标; 空格的宽度以内算挨着
            vec![w(200, 0, 10, "a"), w(200, 13, 23, "b"), w(200, 60, 70, "c")],
            // 上下对不上的不算一行里的邻居
            vec![(Rect::new(0, 300, 10, 310), "x".to_string()), (Rect::new(12, 318, 22, 328), "y".to_string())],
            // 标点后面的空隙比半个字还宽, 也算同一句
            vec![w(400, 0, 16, "用"), w(400, 21, 26, "："), w(400, 41, 90, "zcode"), w(400, 118, 150, "再宽")],
            // 引擎把一排字拆成两条"行": 挨着的照样并回一句
            vec![w(500, 40, 56, "一句")],
            vec![w(500, 0, 16, "把"), w(500, 56, 88, "话一个")],
            // 右边那段顶得高一点、排在前面: 顺序还是从左到右
            vec![w(600, 32, 64, "右边")],
            vec![(Rect::new(0, 601, 32, 617), "左边".to_string())],
        ]);
        let names: Vec<&str> = hits.iter().map(|h| h.text.as_str()).collect();
        assert_eq!(names, ["收到那就zcode测试", "OK", "a b", "c", "x", "y", "用：zcode", "再宽", "把", "一句话一个", "左边右边"]);
        assert_eq!(hits[0].rect, Rect::new(0, 100, 126, 116));
    }

    #[test]
    fn unknown_prefix_exits() {
        let mut p = Picker::new();
        p.set(vec![hint(0, 0, 10, 10, "s")], String::new());
        assert_eq!(p.feed(b'Z' as u32, Mods::default()), Step::Exit);
        assert_eq!(p.feed(vk::ESC as u32, Mods::default()), Step::Exit);
        assert_eq!(p.feed(vk::TAB as u32, Mods::default()), Step::Pass);
    }

    #[test]
    fn big_tile_subdivides_until_small() {
        let mut p = Picker::new();
        p.set(
            vec![Hint { rect: Rect::wh(0, 0, 900, 600), label: "s".into(), name: String::new(), tile: true, screen_text: false }],
            String::new(),
        );
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Stay);
        assert_eq!(p.hints.len(), 9);
        assert_eq!(p.feed(b'S' as u32, Mods::default()), Step::Stay);
        assert!(p.hints[0].rect.w() <= 110 && p.hints[0].rect.h() <= 70);
        match p.feed(b'S' as u32, Mods::default()) {
            Step::Go(Act::Click { pt, .. }) => assert!(Rect::wh(0, 0, 900, 600).contains(pt)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn backspace_edits_the_prefix() {
        let mut p = Picker::new();
        let hints: Vec<Hint> = (0..30).map(|i| hint(i * 50, 10, 40, 20, "")).collect();
        p.set(hints, String::new());
        let c = p.hints[29].label.chars().next().unwrap().to_ascii_uppercase() as u32;
        assert_eq!(p.feed(c, Mods::default()), Step::Stay);
        assert_eq!(p.feed(vk::BACK as u32, Mods::default()), Step::Stay);
        assert!(p.typed.is_empty());
    }
}
