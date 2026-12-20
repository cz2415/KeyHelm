//! 快捷键表单只保存按键序列或完整命令标识。

use crate::commands::{self, PluginCommand};
use crate::keys::{self, Builtin, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keys,
    Command,
}

pub const KINDS: [Kind; 2] = [Kind::Keys, Kind::Command];

/// 表单只展示标识。旧插件与内置模式的标识也统一成命令格式。
pub fn decode(action: &str, en: bool) -> (Kind, String) {
    if let Some(id) = commands::parse_binding(action) {
        return (Kind::Command, id.to_owned());
    }
    if let Some(command) = PluginCommand::parse(action) {
        return (Kind::Command, format!("{}/{}", command.plugin, command.key));
    }
    if let Ok(steps) = keys::parse_action(action, en) {
        let id = match steps.as_slice() {
            [Step::Builtin(Builtin::Grid)] => Some("screen_search/grid"),
            [Step::Builtin(Builtin::Hints)] => Some("screen_search/open"),
            _ => None,
        };
        if let Some(id) = id {
            return (Kind::Command, id.to_owned());
        }
    }
    (Kind::Keys, action.to_owned())
}

/// 新绑定要求输入完整命令标识，或选择由搜索结果填入的标识。
pub fn encode(kind: Kind, primary: &str, en: bool) -> Result<String, String> {
    let primary = primary.trim_matches([' ', '\t']);
    if primary.contains(['\r', '\n', '\0']) {
        return Err(keys::tr(en, "动作只能填写一行", "An action must fit on one line").into());
    }
    if primary.is_empty() {
        return Err(keys::tr(en, "动作是空的", "The action is empty").into());
    }
    if kind == Kind::Command {
        let action = format!("{{command:{primary}}}");
        return if commands::parse_binding(&action) == Some(primary) {
            Ok(action)
        } else {
            Err(keys::tr(en, "请输入完整命令名，或从搜索结果选择命令", "Enter a full command ID or select a search result").into())
        };
    }
    let steps = keys::parse_action(primary, en)?;
    if steps.is_empty() {
        return Err(keys::tr(en, "动作是空的", "The action is empty").into());
    }
    if matches!(steps.as_slice(), [Step::Builtin(_)]) {
        return Err(keys::tr(en, "请用「执行命令」绑定此动作", "Choose Run command to bind this action").into());
    }
    // 按键动作沿用现有语法，混合了鼠标动作的已有序列也可以继续编辑。
    Ok(primary.to_owned())
}

/// 列表用可读按键名或完整命令标识显示动作。
pub fn summary(action: &str, en: bool) -> String {
    match decode(action, en) {
        (Kind::Command, id) => id,
        (Kind::Keys, _) => match keys::parse_action(action, en) {
            Ok(steps) if !steps.is_empty() => keys::action_label(&steps, en),
            _ => action.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_ids_can_use_the_command_action() {
        for id in ["user.open-notes", "demo.echo/show"] {
            let action = encode(Kind::Command, id, false).unwrap();
            assert_eq!(decode(&action, false), (Kind::Command, id.to_owned()));
            assert_eq!(summary(&action, false), id);
        }
        assert!(encode(Kind::Command, "notes", true).is_err());
        assert!(encode(Kind::Command, "打开笔记", true).is_err());
        assert!(encode(Kind::Keys, "{command:user.open-notes}", true).is_err());
        assert!(encode(Kind::Keys, "{run:example.exe}", true).is_err());
    }

    #[test]
    fn existing_key_mouse_and_mixed_actions_are_kept() {
        for action in [
            "Home Shift+End {Del}",
            "{LButton} {mouse:wheel:-1}",
            "^{Space} {mouse:right}",
            "{keyhelm:hints} {keyhelm:grid}",
        ] {
            let (kind, primary) = decode(action, false);
            assert_eq!(kind, Kind::Keys);
            assert_eq!(encode(kind, &primary, false).unwrap(), action);
        }
        assert_eq!(decode("{keyhelm:grid}", false), (Kind::Command, "screen_search/grid".into()));
        assert_eq!(summary("{mouse:left}", false), "左键");
        assert_eq!(summary("{mouse:left}", true), "Left click");
        assert!(encode(Kind::Keys, "Home\nEnd", true).is_err());
    }
}
