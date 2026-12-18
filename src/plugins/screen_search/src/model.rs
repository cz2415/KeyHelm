//! UIA 候选和 OCR 文字段的共享数据模型。

use crate::util::Rect;

/// UIA 控件类型 id.
pub mod ct {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const LIST_ITEM: i32 = 50007;
    pub const LIST: i32 = 50008;
    pub const MENU: i32 = 50009;
    pub const MENU_BAR: i32 = 50010;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SCROLL_BAR: i32 = 50014;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const STATUS_BAR: i32 = 50017;
    pub const TAB_ITEM: i32 = 50019;
    pub const TOOL_BAR: i32 = 50021;
    pub const TREE: i32 = 50023;
    pub const TREE_ITEM: i32 = 50024;
    pub const THUMB: i32 = 50027;
    pub const DATA_GRID: i32 = 50028;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    #[cfg(any(feature = "diagnostics", test))]
    pub const CUSTOM: i32 = 50025;
    pub const WINDOW: i32 = 50032;
    pub const PANE: i32 = 50033;
    pub const HEADER: i32 = 50034;
    pub const TABLE: i32 = 50036;
    pub const TITLE_BAR: i32 = 50037;
    pub const SEPARATOR: i32 = 50038;

    /// 容器类: 自己一般不是点击目标.
    pub fn is_noise(t: i32) -> bool {
        matches!(
            t,
            LIST
                | TREE
                | DATA_GRID
                | TABLE
                | WINDOW
                | TOOL_BAR
                | MENU
                | MENU_BAR
                | STATUS_BAR
                | TITLE_BAR
                | DOCUMENT
                | SEPARATOR
                | SCROLL_BAR
                | HEADER
                | PANE
                | GROUP
        )
    }

    const GROUP: i32 = 50026;

    /// 纯文本区域: 文档和输入框.
    pub fn is_text(t: i32) -> bool {
        matches!(t, EDIT | DOCUMENT)
    }

    /// 返回诊断扫描报告中的控件类型名称。
    #[cfg(feature = "diagnostics")]
    pub fn name(t: i32) -> &'static str {
        match t {
            BUTTON => "Button",
            CHECK_BOX => "CheckBox",
            COMBO_BOX => "ComboBox",
            EDIT => "Edit",
            HYPERLINK => "Hyperlink",
            LIST_ITEM => "ListItem",
            LIST => "List",
            MENU => "Menu",
            MENU_BAR => "MenuBar",
            MENU_ITEM => "MenuItem",
            RADIO_BUTTON => "RadioButton",
            SCROLL_BAR => "ScrollBar",
            SLIDER => "Slider",
            SPINNER => "Spinner",
            STATUS_BAR => "StatusBar",
            TAB_ITEM => "TabItem",
            TOOL_BAR => "ToolBar",
            TREE => "Tree",
            TREE_ITEM => "TreeItem",
            THUMB => "Thumb",
            DATA_GRID => "DataGrid",
            DATA_ITEM => "DataItem",
            DOCUMENT => "Document",
            SPLIT_BUTTON => "SplitButton",
            WINDOW => "Window",
            PANE => "Pane",
            HEADER => "Header",
            TABLE => "Table",
            TITLE_BAR => "TitleBar",
            SEPARATOR => "Separator",
            50001 => "Calendar",
            50006 => "Image",
            50020 => "Text",
            50022 => "ToolTip",
            CUSTOM => "Custom",
            50026 => "Group",
            _ => "Other",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RawCand {
    pub rect: Rect,
    /// 自测按控件名称定位候选。
    #[cfg(any(feature = "diagnostics", test))]
    pub name: String,
    pub ctype: i32,
    pub action: bool,
    pub focusable: bool,
    /// UIA 确认可以接收输入的编辑控件.
    pub editable: bool,
}

/// 屏幕文字识别出的一个词, 屏幕坐标.
pub struct TextHit {
    pub rect: Rect,
    pub text: String,
}

/// 把每一行里挨得近的词并成一段: 一句话一个目标, 不是每个词一个.
/// `lines` 的每一项是一行里的词 (位置, 文字), 从左到右.
pub fn join_words(lines: &[Vec<(Rect, String)>]) -> Vec<TextHit> {
    join_rows(join_lines(lines))
}

fn join_lines(lines: &[Vec<(Rect, String)>]) -> Vec<TextHit> {
    let mut out = Vec::new();
    for line in lines {
        // 这一行最高的词, 当作字高
        let em = line.iter().map(|(r, _)| r.h()).max().unwrap_or(0);
        let mut run: Option<TextHit> = None;
        for (r, text) in line {
            let joined = match run.as_mut() {
                Some(run) if adjacent(run.rect, *r, em, wide_punct(&run.text) || wide_punct(text)) => {
                    glue(&mut run.text, text);
                    run.rect = run.rect.union(*r);
                    true
                }
                _ => false,
            };
            if !joined {
                out.extend(run.take());
                run = Some(TextHit { rect: *r, text: text.clone() });
            }
        }
        out.extend(run);
    }
    out
}

/// 识别引擎有时把一排字拆成两条"行" (比如括号前后). 同一排、挨得近、字一样大的段再并一次.
fn join_rows(mut runs: Vec<TextHit>) -> Vec<TextHit> {
    runs.sort_by_key(|h| (h.rect.t, h.rect.l));
    let n = runs.len();
    let mut gone = vec![false; n];
    for i in 0..n {
        if gone[i] {
            continue;
        }
        loop {
            let (a, text) = (runs[i].rect, runs[i].text.clone());
            let mut hit = None;
            for j in i + 1..n {
                if gone[j] {
                    continue;
                }
                let b = runs[j].rect;
                if b.t >= a.b {
                    break;
                }
                // 字号差得多的 (标题旁边的小图标) 不并
                if a.h() * 2 > b.h() * 3 || b.h() * 2 > a.h() * 3 {
                    continue;
                }
                let punct = wide_punct(&text) || wide_punct(&runs[j].text);
                if adjacent(a, b, 0, punct) {
                    hit = Some((j, false));
                    break;
                }
                if adjacent(b, a, 0, punct) {
                    hit = Some((j, true));
                    break;
                }
            }
            let Some((j, left)) = hit else { break };
            gone[j] = true;
            let other = std::mem::take(&mut runs[j].text);
            if left {
                let mut text = other;
                glue(&mut text, &runs[i].text);
                runs[i].text = text;
            } else {
                glue(&mut runs[i].text, &other);
            }
            runs[i].rect = a.union(runs[j].rect);
        }
    }
    runs.into_iter().zip(gone).filter(|(_, g)| !g).map(|(h, _)| h).collect()
}

/// 把后面一段接上. 英文词之间留一个空格, 中文不用.
fn glue(run: &mut String, next: &str) {
    if run.chars().last().is_some_and(|a| a.is_ascii_alphanumeric())
        && next.chars().next().is_some_and(|b| b.is_ascii_alphanumeric())
    {
        run.push(' ');
    }
    run.push_str(next);
}

/// 两个词算不算挨着: 上下基本对齐, 中间的空隙不超过字高的七成 (一个英文空格那么宽以内).
/// `punct`: 接缝处有中文标点, 它字身占一格、墨只占半格, 空隙放宽到 1.3 倍字高.
fn adjacent(a: Rect, b: Rect, em: i32, punct: bool) -> bool {
    let h = em.max(a.h()).max(b.h());
    let overlap = a.b.min(b.b) - a.t.max(b.t);
    let room = if punct { h * 13 / 10 } else { h * 7 / 10 };
    h > 0 && b.l >= a.r - h / 4 && b.l - a.r <= room && overlap * 2 >= a.h().min(b.h())
}

/// 一段文字的开头或结尾是不是中文标点.
fn wide_punct(s: &str) -> bool {
    let edge = |c: Option<char>| c.is_some_and(|c| matches!(c as u32, 0x2010..=0x2027 | 0x3000..=0x303F | 0xFF00..=0xFFEF));
    edge(s.chars().next()) || edge(s.chars().last())
}

#[cfg_attr(not(feature = "diagnostics"), derive(Default))]
pub struct ScanOut {
    /// 可能值得贴标签的元素 (包含纯文本容器自己).
    pub cands: Vec<RawCand>,
    /// 普通模式可以切成文字格的文档区域。
    pub texts: Vec<Rect>,
    pub visited: usize,
    pub truncated: bool,
    pub ms: u32,
    /// 按控件类型计数, 下标 = 类型 id - 50000.
    #[cfg(feature = "diagnostics")]
    pub types: [usize; 41],
}

#[cfg(feature = "diagnostics")]
impl Default for ScanOut {
    fn default() -> Self {
        ScanOut {
            cands: Vec::new(),
            texts: Vec::new(),
            visited: 0,
            truncated: false,
            ms: 0,
            types: [0; 41],
        }
    }
}

#[cfg(feature = "diagnostics")]
impl ScanOut {
    /// 为诊断报告累加该元素的类型计数。
    pub(super) fn count_type(&mut self, t: i32) {
        if let Ok(i) = usize::try_from(t - 50_000) {
            if i < self.types.len() {
                self.types[i] += 1;
            }
        }
    }

    /// 返回计数最高的控件类型。
    pub fn type_top(&self) -> Vec<(i32, usize)> {
        let mut v: Vec<(i32, usize)> = self
            .types
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(i, n)| (50_000 + i as i32, *n))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(8);
        v
    }
}
