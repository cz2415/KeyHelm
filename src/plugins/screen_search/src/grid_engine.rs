//! 递归 3×3 网格: 键盘左下三行 `qwe / asd / zxc` 对应九个格子, 每按一下范围缩到三分之一.

use crate::logic::{chip, key_char, Act, Chip, Mods, Step, Want};
use crate::util::{Pt, Rect};

use keyhelm_plugin_api::grid::KEYS;

/// 使用与宿主绘制对应的分格边界。
fn zoom(r: Rect, col: i32, row: i32) -> Rect {
    let cell = keyhelm_plugin_api::grid::Rect::new(r.l, r.t, r.r, r.b).cell(col, row);
    Rect::new(cell.l, cell.t, cell.r, cell.b)
}

/// 从 `start` 出发, 要让格子中心落到 `target` 附近该按的键. 也给自测算期望值用.
#[cfg(any(feature = "diagnostics", test))]
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
pub fn keys_to(start: Rect, target: Pt, depth: usize) -> Vec<u8> {
    let (mut r, mut keys) = (start, Vec::new());
    for _ in 0..depth {
        let (cw, ch) = (r.w() / 3, r.h() / 3);
        if cw == 0 || ch == 0 {
            break;
        }
        let col = ((target.x - r.l) / cw).clamp(0, 2);
        let row = ((target.y - r.t) / ch).clamp(0, 2);
        keys.push(KEYS[row as usize][col as usize]);
        r = zoom(r, col, row);
    }
    keys
}

pub struct Grid {
    pub start: Rect,
    pub rect: Rect,
    stack: Vec<Rect>,
    /// 左键正按着 (按过 f): 下一次空格是"松开".
    pub holding: bool,
    /// 提示条上的文字用英文 (跟着界面语言).
    pub en: bool,
    /// 数字键选好的动作, 用一次就没了.
    want: Option<Want>,
}

/// 给界面线程看的一帧.
pub struct Snap {
    pub rect: Rect,
    pub holding: bool,
    pub chips: Vec<Chip>,
}

/// 一次启用的网格会话，记录用于完整拖拽的起点。
pub(crate) struct Session {
    grid: Grid,
    drag_from: Option<Pt>,
}

impl Session {
    /// 根据进入模式时的显示器工作区和界面语言创建会话。
    pub fn new(area: Rect, en: bool) -> Self {
        let mut grid = Grid::new(area);
        grid.en = en;
        Self { grid, drag_from: None }
    }

    /// 把从格子抓起并放下的动作转换为带中间步骤的拖拽。
    pub fn feed(&mut self, code: u32, mods: Mods) -> Step {
        let step = self.grid.feed(code, mods);
        match step {
            Step::Do(Act::Press { pt, down }) => {
                self.drag_from = down.then_some(pt);
            }
            Step::Go(Act::Press { pt, down: false }) => {
                if let Some(from) = self.drag_from.take() {
                    return Step::Go(Act::Drag { from, to: pt });
                }
            }
            _ => {}
        }
        step
    }

    /// 模式被取消时，通知宿主归还这个会话按住的鼠标按钮。
    pub fn holding(&self) -> bool {
        self.grid.holding
    }

    /// 生成交给宿主覆盖层的当前网格画面。
    pub fn snap(&self) -> Snap {
        self.grid.snap()
    }
}

impl Grid {
    pub fn new(start: Rect) -> Grid {
        Grid { start, rect: start, stack: Vec::new(), holding: false, en: false, want: None }
    }

    pub fn reset(&mut self) {
        self.rect = self.start;
        self.stack.clear();
    }

    pub fn feed(&mut self, vk: u32, mods: Mods) -> Step {
        let Some(c) = key_char(vk) else { return Step::Pass };
        // 和 hints 一样, 先按数字选动作. 2/3/4/5/6 都不是格子键.
        if let Some(w) = Want::from_key(c) {
            self.want = (w != Want::Click).then_some(w);
            return Step::Stay;
        }
        match c {
            '\x1b' => Step::Exit,
            '\x08' => {
                if let Some(r) = self.stack.pop() {
                    self.rect = r;
                }
                Step::Stay
            }
            ' ' => {
                let pt = self.rect.center();
                if self.holding {
                    self.holding = false;
                    Step::Go(Act::Press { pt, down: false })
                } else {
                    let want = self.want.take();
                    if matches!(want, Some(Want::Hover)) {
                        return Step::Go(Act::Hover(pt));
                    }
                    let (button, count) = match want {
                        Some(Want::Double) => (0, 2),
                        Some(Want::Select) => (0, 3),
                        Some(Want::Right) => (1, 1),
                        Some(Want::Middle) => (2, 1),
                        _ => (u8::from(mods.shift || mods.ctrl), 1),
                    };
                    Step::Go(Act::Click { pt, button, count })
                }
            }
            'F' => {
                self.holding = !self.holding;
                Step::Do(Act::Press { pt: self.rect.center(), down: self.holding })
            }
            'M' => Step::Go(Act::Click { pt: self.rect.center(), button: 2, count: 1 }),
            // 拖拽中回车只移动指针，留在网格里等空格放下。
            '\r' if self.holding => Step::Do(Act::Hover(self.rect.center())),
            // 回车和 h 只移动指针，不执行数字键预选的点击动作。
            '\r' | 'H' => Step::Go(Act::Hover(self.rect.center())),
            'R' => {
                self.reset();
                Step::Stay
            }
            'A'..='Z' => {
                for (row, keys) in KEYS.iter().enumerate() {
                    if let Some(col) = keys.iter().position(|&k| k == c as u8) {
                        self.stack.push(self.rect);
                        self.rect = zoom(self.rect, col as i32, row as i32);
                        return Step::Stay;
                    }
                }
                Step::Pass
            }
            _ => Step::Pass,
        }
    }

    pub fn snap(&self) -> Snap {
        let t = |zh: &'static str, eng: &'static str| crate::keys::tr(self.en, zh, eng);
        let first = if self.holding {
            chip(t("拖拽", "Drag"), t("选落点, 空格 = 放下", "pick the drop spot, Space = drop"))
        } else {
            chip("", t("网格", "Grid"))
        };
        let chips = vec![
            first,
            chip("qwe/asd/zxc", t("选格子", "Pick a cell")),
            chip(t("退格", "Backspace"), t("上一级", "Up one level")),
            chip("r", t("复位", "Reset")),
            chip(t("空格", "Space"), t("左键", "Left click")),
            chip(t("回车", "Enter"), t("只移动", "Move only")),
            chip("Ctrl", t("右键", "Right click")),
            chip("2", t("双击", "Double click")),
            chip("3", t("选中", "Select text")),
            chip("5", t("悬停", "Hover")),
            chip("6", t("中键", "Middle click")),
            chip("f", t("抓起", "Grab")),
            chip("Esc", t("退出", "Exit")),
        ];
        Snap { rect: self.rect, holding: self.holding, chips }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::vk;

    #[test]
    fn cells_tile_the_parent_without_gaps() {
        let r = Rect::wh(10, 20, 1000, 701);
        for row in 0..3 {
            for col in 0..3 {
                let c = zoom(r, col, row);
                assert!(c.l >= r.l && c.r <= r.r && c.t >= r.t && c.b <= r.b);
            }
        }
        assert_eq!(zoom(r, 2, 0).r, r.r);
        assert_eq!(zoom(r, 0, 2).b, r.b);
        assert_eq!(zoom(r, 2, 0).l, zoom(r, 1, 0).r);
    }

    #[test]
    fn seven_keys_reach_any_pixel() {
        let screen = Rect::wh(0, 0, 1920, 1080);
        for (x, y) in [(0, 0), (1919, 1079), (640, 360), (777, 333), (1, 1078), (1500, 100)] {
            let keys = keys_to(screen, Pt::new(x, y), 7);
            assert!(keys.len() == 6 || keys.len() == 7, "{:?}", keys);
            let mut g = Grid::new(screen);
            for k in keys {
                assert_eq!(g.feed(k as u32, Mods::default()), Step::Stay);
            }
            let c = g.rect.center();
            assert!((c.x - x).abs() <= 2 && (c.y - y).abs() <= 2, "want {x},{y} got {:?}", c);
        }
    }

    #[test]
    fn zooming_narrows_by_three_each_time() {
        let mut g = Grid::new(Rect::wh(0, 0, 2700, 1800));
        assert_eq!(g.feed(b'S' as u32, Mods::default()), Step::Stay);
        assert_eq!(g.rect, Rect::wh(900, 600, 900, 600));
        assert_eq!(g.feed(vk::BACK as u32, Mods::default()), Step::Stay);
        assert_eq!(g.rect, Rect::wh(0, 0, 2700, 1800));
    }

    #[test]
    fn space_clicks_center_with_variants() {
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        assert_eq!(g.feed(vk::SPACE as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(150, 150), button: 0, count: 1 }));
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        assert_eq!(g.feed(vk::SPACE as u32, Mods { shift: true, ..Default::default() }), Step::Go(Act::Click { pt: Pt::new(150, 150), button: 1, count: 1 }));
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        g.feed(b'6' as u32, Mods::default());
        assert_eq!(g.feed(vk::SPACE as u32, Mods::default()), Step::Go(Act::Click { pt: Pt::new(150, 150), button: 2, count: 1 }));
    }

    #[test]
    fn enter_moves_to_selected_cell_without_clicking() {
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        assert_eq!(g.feed(b'Q' as u32, Mods::default()), Step::Stay);
        assert_eq!(g.feed(b'6' as u32, Mods::default()), Step::Stay);
        assert_eq!(
            g.feed(vk::RETURN as u32, Mods { shift: true, ..Default::default() }),
            Step::Go(Act::Hover(Pt::new(50, 50))),
        );
    }

    #[test]
    fn enter_can_move_during_drag_before_space_releases() {
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        assert_eq!(g.feed(b'F' as u32, Mods::default()), Step::Do(Act::Press { pt: Pt::new(150, 150), down: true }));
        assert_eq!(g.feed(b'Q' as u32, Mods::default()), Step::Stay);
        assert_eq!(g.feed(vk::RETURN as u32, Mods::default()), Step::Do(Act::Hover(Pt::new(50, 50))));
        assert!(g.holding);
        assert_eq!(g.feed(vk::SPACE as u32, Mods::default()), Step::Go(Act::Press { pt: Pt::new(50, 50), down: false }));
        assert!(!g.holding);
    }

    #[test]
    fn unmapped_key_leaves() {
        let mut g = Grid::new(Rect::wh(0, 0, 300, 300));
        assert_eq!(g.feed(vk::TAB as u32, Mods::default()), Step::Pass);
        assert_eq!(g.feed(vk::ESC as u32, Mods::default()), Step::Exit);
    }
}
