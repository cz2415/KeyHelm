//! 网格与屏幕搜索共用的键盘操作、鼠标动作与提示内容。

use crate::util::{vk, Pt};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// 鼠标动作. button: 0 左键, 1 右键, 2 中键.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Click {
        pt: Pt,
        button: u8,
        count: u8,
    },
    Hover(Pt),
    Drag {
        from: Pt,
        to: Pt,
    },
    /// 左键按下或抬起, 给手动拖拽用.
    Press {
        pt: Pt,
        down: bool,
    },
}

/// 状态机对一个按键的处理结果.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    /// 执行动作, 留在模式里.
    Do(Act),
    /// 执行动作并退出模式.
    Go(Act),
    /// 退出模式, 这个键吞掉.
    Exit,
    /// 退出模式, 这个键放行给应用.
    Pass,
}

/// 虚拟键码转成本状态机用的字符: 字母 (大写)、数字、几个控制键. 用不到的返回 None.
pub fn key_char(vk: u32) -> Option<char> {
    Some(match vk as usize {
        vk::BACK => '\x08',
        vk::RETURN => '\r',
        vk::ESC => '\x1b',
        vk::SPACE => ' ',
        0x30..=0x39 => (vk as u8 - 0x30 + b'0') as char,
        0x41..=0x5A => vk as u8 as char,
        0x60..=0x69 => (vk as u8 - 0x60 + b'0') as char,
        _ => return None,
    })
}

/// 底部提示条里的一格，key 为空时只显示说明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    pub key: String,
    pub text: String,
}

/// 数字键预选的一次点击动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Click,
    Double,
    /// 选中这里的文字: 连点三下.
    Select,
    Right,
    Hover,
    Middle,
}

impl Want {
    pub fn from_key(c: char) -> Option<Want> {
        Some(match c {
            '1' => Want::Click,
            '2' => Want::Double,
            '3' => Want::Select,
            '4' => Want::Right,
            '5' => Want::Hover,
            '6' => Want::Middle,
            _ => return None,
        })
    }

    pub fn name(self, en: bool) -> &'static str {
        let t = |zh, eng| crate::keys::tr(en, zh, eng);
        match self {
            Want::Click => t("左键", "Left click"),
            Want::Double => t("双击", "Double click"),
            Want::Select => t("选中文本", "Select text"),
            Want::Right => t("右键", "Right click"),
            Want::Hover => t("悬停", "Hover"),
            Want::Middle => t("中键", "Middle click"),
        }
    }
}

/// 构造覆盖层提示条的一格。
pub fn chip(key: &str, text: impl Into<String>) -> Chip {
    Chip {
        key: key.to_string(),
        text: text.into(),
    }
}
