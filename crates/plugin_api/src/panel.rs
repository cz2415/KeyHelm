//! 由 KeyHelm 渲染控件的插件面板 ABI。

use core::ffi::c_void;

use crate::command::{Invocation, Setting, Utf8};

pub const SYMBOL: &[u8] = b"keyhelm_panel_v1\0";

// 控件类型为整数，宿主可忽略未来扩展的值。
pub const HEADING: u8 = 1;
pub const TEXT: u8 = 2;
pub const ROW: u8 = 3;
pub const BUTTON: u8 = 4;
pub const TEXT_FIELD: u8 = 5;
pub const TOGGLE: u8 = 6;
pub const CHOICE: u8 = 7;
pub const INTEGER: u8 = 8;

// 动作回调结果。只有 REFRESH 会重新调用 view 并替换当前面板。
pub const FAILED: u8 = 0;
pub const KEEP: u8 = 1;
pub const REFRESH: u8 = 2;
pub const CLOSE: u8 = 3;

/// 打开面板的命令快照。`value` 是所选动态搜索结果 ID，直接打开时为空。
#[repr(C)]
pub struct Open {
    pub invocation: Invocation,
    pub value: Utf8,
    /// 当前界面语言是 `zh-CN` 或 `en`。
    pub language: Utf8,
}

/// 一次控件操作。`fields` 按面板声明顺序提供全部输入字段的当前值。
/// 开关使用 `true` / `false`，数字使用十进制，下拉框使用选项 `value`。
#[repr(C)]
pub struct Action {
    pub key: Utf8,
    pub fields: *const Setting,
    pub fields_len: usize,
}

/// 下拉选项的稳定值与用户可见标签。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Choice {
    pub value: Utf8,
    pub label: Utf8,
}

impl Choice {
    /// 借用值与标签，它们须在同步 `Emit` 调用期间有效。
    pub fn new(value: &str, label: &str) -> Self {
        Self {
            value: Utf8::new(value),
            label: Utf8::new(label),
        }
    }
}

/// 由宿主绘制的一项内容。所有借用只需保持到同步 `Emit` 返回。
/// 按钮、列表项和表单字段的 `key` 在同一面板中必须唯一。
#[repr(C)]
pub struct Element {
    pub kind: u8,
    pub key: Utf8,
    pub label: Utf8,
    pub detail: Utf8,
    pub value: Utf8,
    pub choices: *const Choice,
    pub choices_len: usize,
    pub number: i64,
    pub min: i64,
    pub max: i64,
}

impl Element {
    /// 填好控件共用的默认字段。
    fn new(kind: u8, key: &str, label: &str) -> Self {
        Self {
            kind,
            key: Utf8::new(key),
            label: Utf8::new(label),
            detail: Utf8::new(""),
            value: Utf8::new(""),
            choices: core::ptr::null(),
            choices_len: 0,
            number: 0,
            min: 0,
            max: 0,
        }
    }

    /// 显示分组标题。
    pub fn heading(label: &str) -> Self {
        Self::new(HEADING, "", label)
    }

    /// 显示说明或详情。
    pub fn text(label: &str) -> Self {
        Self::new(TEXT, "", label)
    }

    /// 显示可搜索并可触发的列表项，`detail` 可为空。
    pub fn row(key: &str, label: &str, detail: &str) -> Self {
        Self {
            detail: Utf8::new(detail),
            ..Self::new(ROW, key, label)
        }
    }

    /// 显示按钮，触发时回传 `key` 和当前表单值。
    pub fn button(key: &str, label: &str) -> Self {
        Self::new(BUTTON, key, label)
    }

    /// 显示带初始值的单行输入框。
    pub fn text_field(key: &str, label: &str, value: &str) -> Self {
        Self {
            value: Utf8::new(value),
            ..Self::new(TEXT_FIELD, key, label)
        }
    }

    /// 显示布尔开关。
    pub fn toggle(key: &str, label: &str, value: bool) -> Self {
        Self {
            number: i64::from(value),
            ..Self::new(TOGGLE, key, label)
        }
    }

    /// 显示下拉选项。`value` 须与一个选项匹配，选项数组不得为空。
    pub fn choice(key: &str, label: &str, value: &str, choices: &[Choice]) -> Self {
        Self {
            value: Utf8::new(value),
            choices: choices.as_ptr(),
            choices_len: choices.len(),
            ..Self::new(CHOICE, key, label)
        }
    }

    /// 显示带上下限的整数输入，`value` 应在范围内。
    pub fn integer(key: &str, label: &str, value: i64, min: i64, max: i64) -> Self {
        Self {
            number: value,
            min,
            max,
            ..Self::new(INTEGER, key, label)
        }
    }
}

/// 在 `view` 中同步传递一项，返回 1 表示宿主接收成功。不可缓存回调或上下文。
pub type Emit = unsafe extern "C" fn(*mut c_void, *const Element) -> u8;

/// 插件实现面板会话。同一会话的回调在一个工作线程上串行调用。
/// 其他面板或插件能力可以同时运行。所有 Rust 分配须由原分配方释放。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    /// 返回插件拥有的会话指针，空指针表示无法打开。
    pub open: unsafe extern "C" fn(*const Open) -> *mut c_void,
    /// 通过借用回调输出控件，返回 1 表示成功。
    pub view: unsafe extern "C" fn(*mut c_void, Emit, *mut c_void) -> u8,
    /// 处理按钮或列表项动作，返回 `KEEP`、`REFRESH`、`CLOSE` 或 `FAILED`。
    pub action: unsafe extern "C" fn(*mut c_void, *const Action) -> u8,
    /// 本次打开成功后恰好调用一次，释放会话。
    pub close: unsafe extern "C" fn(*mut c_void),
}

/// `keyhelm_panel_v1` 的导出类型。返回面板 API 表的进程内静态地址。
pub type Entry = unsafe extern "C" fn() -> *const Api;
