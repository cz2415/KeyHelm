//! 快捷键编辑器把同一条动作在表单和配置文本之间转换。

use crate::keys::{self, Run, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keys,
    Mouse,
    Program,
    Command,
    Raw,
}

/// 顺序与动作类型下拉框一致。
pub const KINDS: [Kind; 5] = [Kind::Keys, Kind::Mouse, Kind::Program, Kind::Command, Kind::Raw];

const SCRIPT_HOST: &str = "powershell.exe";
const SCRIPT_FLAGS: [&str; 3] = ["-NoProfile", "-NonInteractive", "-File"];

/// 读取表单需要的动作类型、主字段和参数。混合序列保留完整配置文本。
pub fn decode(action: &str, en: bool) -> (Kind, String, String) {
    if let Ok(Some(run)) = keys::parse_run(action, en) {
        return (Kind::Program, run.program, argument_text(&run.args));
    }
    if crate::commands::PluginCommand::parse(action).is_some() {
        return (Kind::Command, action.trim().to_owned(), String::new());
    }
    let kind = keys::parse_action(action, en).map_or(Kind::Raw, |steps| step_kind(&steps));
    (kind, action.to_string(), String::new())
}

/// 用项目现有的解析器校验动作，返回可保存到 KeyHelm.ini 的单行文本。
pub fn encode(kind: Kind, primary: &str, args: &str, en: bool) -> Result<String, String> {
    let run = kind == Kind::Program;
    if primary.contains(['\r', '\n', '\0']) || (run && args.contains(['\r', '\n', '\0'])) {
        return Err(keys::tr(en, "动作只能填写一行", "An action must fit on one line").to_string());
    }
    if primary.trim().is_empty() {
        return Err(match kind {
            Kind::Program => keys::tr(en, "请输入程序名或路径", "Enter a program name or path"),
            _ => keys::tr(en, "动作是空的", "The action is empty"),
        }.to_string());
    }
    let action = if run {
        let mut action = String::from("{run:");
        push_argument(&mut action, primary);
        if !args.trim().is_empty() {
            action.push(' ');
            action.push_str(args.trim());
        }
        action.push('}');
        action
    } else {
        primary.trim().to_string()
    };

    if (run || kind == Kind::Raw) && keys::parse_run(&action, en)?.is_some() {
        return Ok(action);
    }
    if matches!(kind, Kind::Command | Kind::Raw) && crate::commands::PluginCommand::parse(&action).is_some() {
        return Ok(action);
    }
    let steps = keys::parse_action(&action, en)?;
    if steps.is_empty() {
        return Err(keys::tr(en, "动作是空的", "The action is empty").to_string());
    }
    if kind == Kind::Raw || kind == step_kind(&steps) {
        return Ok(action);
    }
    Err(match kind {
        Kind::Keys => keys::tr(en, "这里只能填写按键序列", "Enter a key sequence"),
        Kind::Mouse => keys::tr(en, "这里只能填写鼠标动作", "Enter mouse actions"),
        _ => keys::tr(en, "动作格式不正确", "Invalid action format"),
    }.to_string())
}

/// 列表只显示程序或脚本文件名，完整路径和参数仍在编辑器里。
pub fn summary(action: &str, en: bool) -> String {
    if let Ok(Some(run)) = keys::parse_run(action, en) {
        let path = script_path(&run).unwrap_or(&run.program);
        return file_name(path).to_string();
    }
    match keys::parse_action(action, en) {
        Ok(steps) if !steps.is_empty() => keys::action_label(&steps, en),
        _ => action.to_string(),
    }
}

/// 既有 PowerShell 脚本绑定继续在列表中显示脚本名，表单仍编辑程序和参数。
fn script_path(run: &Run) -> Option<&str> {
    let [profile, interactive, file, path, ..] = run.args.as_slice() else { return None };
    let extension = file_name(path).rsplit_once('.').map(|(_, ext)| ext);
    (run.program == SCRIPT_HOST && [profile.as_str(), interactive.as_str(), file.as_str()] == SCRIPT_FLAGS &&
        extension.is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))).then_some(path)
}

/// 文件名支持 Windows 的两种路径分隔符。
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().filter(|name| !name.is_empty()).unwrap_or(path)
}

/// 由解析后的步骤判断可用的表单，兼容旧配置里的 AHK 写法。
fn step_kind(steps: &[Step]) -> Kind {
    match steps {
        [Step::Builtin(_)] => Kind::Command,
        [Step::Key { .. }, ..] if steps.iter().all(|step| matches!(step, Step::Key { .. })) => Kind::Keys,
        [Step::Mouse(_), ..] if steps.iter().all(|step| matches!(step, Step::Mouse(_))) => Kind::Mouse,
        _ => Kind::Raw,
    }
}

/// 把已解析的参数还原为可继续编辑的一行，保留空参数。
fn argument_text(args: &[String]) -> String {
    let mut output = String::new();
    for arg in args {
        if !output.is_empty() {
            output.push(' ');
        }
        push_argument(&mut output, arg);
    }
    output
}

/// 按 `{run:...}` 规则处理引号，Windows 路径里的反斜杠按原样保留。
fn push_argument(output: &mut String, arg: &str) {
    if arg.is_empty() || arg.bytes().any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'}')) {
        output.push('"');
        for ch in arg.chars() {
            if ch == '"' {
                output.push('"');
            }
            output.push(ch);
        }
        output.push('"');
    } else {
        output.push_str(arg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_form_round_trips_powershell_scripts_and_parameters() {
        let path = r"D:\自动 操作\say}.PS1";
        let args = format!(r#"-NoProfile -NonInteractive -File "{path}" -Name "中文 名" "" "a""b" "dir with space\""#);
        let action = encode(Kind::Program, SCRIPT_HOST, &args, false).unwrap();
        let parsed = keys::parse_run(&action, false).unwrap().unwrap();
        assert_eq!(parsed.program, SCRIPT_HOST);
        assert_eq!(parsed.args, ["-NoProfile", "-NonInteractive", "-File", path, "-Name", "中文 名", "", "a\"b", "dir with space\\"]);
        let (kind, primary, args) = decode(&action, false);
        assert_eq!(kind, Kind::Program);
        assert_eq!(primary, SCRIPT_HOST);
        assert_eq!(keys::parse_run(&encode(kind, &primary, &args, false).unwrap(), false).unwrap(), Some(parsed));
        assert_eq!(summary(&action, false), "say}.PS1");
    }

    #[test]
    fn existing_custom_programs_keep_their_options_and_hosts() {
        for action in [
            r#"{run:pwsh.exe -NoProfile -NonInteractive -File "D:\scripts\task.ps1" ""}"#,
            r#"{run:powershell.exe -NoProfile -WindowStyle Hidden -File "D:\scripts\task.ps1"}"#,
            r#"{run:"D:/特殊 工具/工具.exe" "}" ""}"#,
        ] {
            let expected = keys::parse_run(action, false).unwrap();
            let (kind, primary, args) = decode(action, false);
            assert_eq!(kind, Kind::Program);
            let encoded = encode(kind, &primary, &args, false).unwrap();
            assert_eq!(keys::parse_run(&encoded, false).unwrap(), expected);
        }
        assert_eq!(summary(r#"{run:"D:\工具 目录\tool.exe" --refresh}"#, true), "tool.exe");
    }

    #[test]
    fn existing_key_mouse_and_mixed_actions_are_kept() {
        for (action, expected) in [
            ("Home Shift+End {Del}", Kind::Keys),
            ("{LButton} {mouse:wheel:-1}", Kind::Mouse),
            ("{keyhelm:grid}", Kind::Command),
            ("^{Space} {mouse:right}", Kind::Raw),
            ("{keyhelm:hints} {keyhelm:grid}", Kind::Raw),
        ] {
            let (kind, primary, args) = decode(action, false);
            assert_eq!(kind, expected);
            assert_eq!(encode(kind, &primary, &args, false).unwrap(), action);
        }
        assert_eq!(summary("{mouse:left}", false), "左键");
        assert_eq!(summary("{mouse:left}", true), "Left click");
        assert_eq!(decode("{run:broken", true).0, Kind::Raw);
    }

    #[test]
    fn invalid_or_multiline_entries_are_rejected() {
        assert!(encode(Kind::Program, "", "", true).is_err());
        assert!(encode(Kind::Program, "test.exe", "\"oops", true).is_err());
        assert!(encode(Kind::Mouse, "Ctrl+W", "", true).is_err());
        assert!(encode(Kind::Keys, "Home\nEnd", "", true).is_err());
        assert!(encode(Kind::Raw, "{Shift Down}", "", true).is_err());
    }
}
