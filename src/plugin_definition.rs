//! ABI v1 插件清单。安装、发现和配置共用相同的字段与校验规则。

pub(crate) const IDS: [&str; 6] = [
    "app_search",
    "file_search",
    "screen_search",
    "mouse",
    "remap",
    keyhelm_plugin_api::pinned_apps::ID,
];
pub(crate) const MANIFEST_FILE: &str = "manifest.toml";
pub(crate) const MAX_MANIFEST: usize = 16 * 1024;
pub(crate) const MAX_SETTING_VALUE: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Definition {
    pub id: String,
    pub version: String,
    pub name_zh: String,
    pub name_en: String,
    pub home: bool,
    pub settings: Vec<Setting>,
    pub commands: Vec<Command>,
}

impl Definition {
    /// 安装器和加载器共同检查清单声明的可选入口。每个符号以零结尾。
    pub(crate) fn command_exports(&self) -> impl Iterator<Item = &'static [u8]> {
        use keyhelm_plugin_api::{command, home, main_push, panel};

        let needs_command = !IDS.contains(&self.id.as_str())
            && self
                .commands
                .iter()
                .any(|entry| !entry.main_push && !entry.panel);
        let needs_main_push = self.commands.iter().any(|entry| entry.main_push);
        let needs_panel = self.commands.iter().any(|entry| entry.panel);
        [
            needs_command.then_some(command::SYMBOL),
            needs_main_push.then_some(main_push::SYMBOL),
            needs_panel.then_some(panel::SYMBOL),
            self.home.then_some(home::SYMBOL),
        ]
        .into_iter()
        .flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting {
    pub key: String,
    pub label_zh: String,
    pub label_en: String,
    pub kind: SettingKind,
    pub default: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SettingKind {
    Boolean,
    Integer { min: i32, max: i32 },
    Text,
    Choice(Vec<String>),
}

impl Setting {
    /// 校验默认值和用户配置。文本字段只接受单行值。
    pub(crate) fn accepts(&self, value: &str) -> bool {
        if value.len() > MAX_SETTING_VALUE {
            return false;
        }
        match &self.kind {
            SettingKind::Boolean => matches!(value, "true" | "false"),
            SettingKind::Integer { min, max } => value
                .parse::<i32>()
                .is_ok_and(|value| (*min..=*max).contains(&value)),
            SettingKind::Text => value.chars().all(|ch| !ch.is_control()),
            SettingKind::Choice(options) => options.iter().any(|option| option == value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    pub key: String,
    pub label_zh: String,
    pub label_en: String,
    pub shortcut: Option<String>,
    pub main_push: bool,
    pub panel: bool,
}

/// 插件目录必须是普通 Windows 路径组件，第三方 ID 以点区分命名空间。
pub(crate) fn valid_id(id: &str) -> bool {
    if id.len() > 31 || (!IDS.contains(&id) && !id.contains('.')) {
        return false;
    }
    let mut parts = id.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if matches!(first, "con" | "prn" | "aux" | "nul")
        || first.as_bytes().split_last().is_some_and(|(suffix, stem)| {
            suffix.is_ascii_digit() && matches!(stem, b"com" | b"lpt")
        })
    {
        return false;
    }
    // Windows 会保留设备名带扩展名的拼写，也会折叠路径末尾的点和空格。
    std::iter::once(first).chain(parts).all(|part| {
        !part.is_empty()
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    })
}

/// 版本指针只保存无前缀的三段版本号，读写时可直接用作单个目录名。
pub(crate) fn valid_version(version: &str) -> bool {
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts.next().is_some_and(|part| {
            !part.is_empty()
                && (part.len() == 1 || !part.starts_with('0'))
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && part.parse::<u32>().is_ok()
        })
    }) && parts.next().is_none()
}

/// 命令和设置各用自己的键空间，和插件的路径 ID 分开处理。
pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// TOML 清单只接受声明过的字段，重复键由解析器拒绝。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    version: String,
    abi: u32,
    arch: String,
    name_zh: Option<String>,
    name_en: Option<String>,
    #[serde(default)]
    home: bool,
    #[serde(default)]
    setting: ManifestSections<ManifestSetting>,
    #[serde(default)]
    command: ManifestSections<ManifestCommand>,
}

type ManifestSections<T> = std::collections::BTreeMap<String, toml::Spanned<T>>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestSetting {
    #[serde(rename = "type")]
    kind: ManifestSettingKind,
    label_zh: String,
    label_en: String,
    default: toml::Value,
    min: Option<i32>,
    max: Option<i32>,
    options: Option<Vec<String>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ManifestSettingKind {
    Boolean,
    Integer,
    Text,
    Choice,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestCommand {
    label_zh: String,
    label_en: String,
    shortcut: Option<String>,
    #[serde(default)]
    main_push: bool,
    #[serde(default)]
    panel: bool,
}

/// 拒绝空白与控制字符，供显示标签和推荐快捷键共用。
fn display_text(value: &str) -> Result<(), &'static str> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err("Plugin display text must be nonempty and fit on one line.");
    }
    Ok(())
}

/// 默认值的 TOML 类型必须与设置类型一致，转换为运行时使用的字符串。
fn parse_setting(key: String, data: ManifestSetting) -> Result<Setting, &'static str> {
    let (kind, default) = match (data.kind, data.default, data.min, data.max, data.options) {
        (ManifestSettingKind::Boolean, toml::Value::Boolean(value), None, None, None) => {
            (SettingKind::Boolean, value.to_string())
        }
        (ManifestSettingKind::Integer, toml::Value::Integer(value), Some(min), Some(max), None)
            if min <= max =>
        {
            (SettingKind::Integer { min, max }, value.to_string())
        }
        (ManifestSettingKind::Text, toml::Value::String(value), None, None, None) => {
            (SettingKind::Text, value)
        }
        (ManifestSettingKind::Choice, toml::Value::String(value), None, None, Some(options)) => {
            let mut seen = std::collections::BTreeSet::new();
            for option in &options {
                if option.len() > MAX_SETTING_VALUE
                    || display_text(option).is_err()
                    || !seen.insert(option)
                {
                    return Err("Invalid or duplicate plugin choice option.");
                }
            }
            (SettingKind::Choice(options), value)
        }
        _ => return Err("Plugin setting default or fields do not match its type."),
    };
    display_text(&data.label_zh)?;
    display_text(&data.label_en)?;
    let setting = Setting {
        key,
        kind,
        default,
        label_zh: data.label_zh,
        label_en: data.label_en,
    };
    if !setting.accepts(&setting.default) {
        return Err("Plugin setting default does not match its type or range.");
    }
    Ok(setting)
}

/// 设置界面按源文件的声明顺序显示各项，节名的字典顺序不参与排列。
fn declared_sections<T, U>(
    entries: ManifestSections<T>,
    parse_section: impl Fn(String, T) -> Result<U, &'static str>,
) -> Result<Vec<U>, &'static str> {
    let mut entries: Vec<_> = entries.into_iter().collect();
    entries.sort_by_key(|(_, entry)| entry.span().start);
    entries
        .into_iter()
        .map(|(key, entry)| {
            if !valid_key(&key) {
                return Err("Invalid plugin setting or command key.");
            }
            parse_section(key, entry.into_inner())
        })
        .collect()
}

/// 安装和加载共用 TOML 解码及 ABI 字段校验。
pub(crate) fn parse(bytes: &[u8]) -> Result<Definition, &'static str> {
    if bytes.len() > MAX_MANIFEST {
        return Err("Plugin manifest is too large.");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The manifest must be UTF-8.")?;
    let data: Manifest = toml::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))
        .map_err(|_| "Malformed plugin TOML manifest.")?;
    if data.id == "grid" {
        return Err(
            "The standalone grid plugin is retired. Install screen_search to use the grid.",
        );
    }
    if !valid_id(&data.id) || !valid_version(&data.version) {
        return Err("Unsupported plugin ID or version.");
    }
    if data.abi != 1 || data.arch != "x86_64" {
        return Err("Incompatible plugin interface or architecture.");
    }
    for text in [&data.name_zh, &data.name_en].into_iter().flatten() {
        display_text(text)?;
    }
    let name_zh = data
        .name_zh
        .as_ref()
        .or(data.name_en.as_ref())
        .unwrap_or(&data.id)
        .clone();
    let name_en = data
        .name_en
        .as_ref()
        .or(data.name_zh.as_ref())
        .unwrap_or(&data.id)
        .clone();
    let settings = declared_sections(data.setting, parse_setting)?;
    let commands = declared_sections(data.command, |key, data| {
        display_text(&data.label_zh)?;
        display_text(&data.label_en)?;
        if let Some(shortcut) = &data.shortcut {
            display_text(shortcut)?;
        }
        Ok(Command {
            key,
            label_zh: data.label_zh,
            label_en: data.label_en,
            shortcut: data.shortcut,
            main_push: data.main_push,
            panel: data.panel,
        })
    })?;
    Ok(Definition {
        id: data.id,
        version: data.version,
        name_zh,
        name_en,
        home: data.home,
        settings,
        commands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &[u8] = br#"id = "screen_search"
version = "0.1.0"
abi = 1
arch = "x86_64"
"#;
    const EXTENDED: &str = r#"id = "example.note-pad"
version = "2.1.0"
abi = 1
arch = "x86_64"
name_zh = "示例记事本"
name_en = "Sample Notepad"

[setting.visible]
label_zh = "可见"
label_en = "Visible"
type = "boolean"
default = true

[command.show]
label_zh = "显示"
label_en = "Show"
shortcut = "ctrl+alt+n"

[setting.amount]
label_zh = "数量"
label_en = "Amount"
type = "integer"
min = -3
max = 10
default = 5

[setting.note]
label_zh = "内容"
label_en = "Note"
type = "text"
default = ""

[setting.mode]
label_zh = "模式"
label_en = "Mode"
type = "choice"
options = ["fast", "slow"]
default = "fast"

[command.close]
label_zh = "关闭"
label_en = "Close"
"#;

    #[test]
    fn optional_fields_default_without_changing_plugin_identity() {
        let definition = parse(MINIMAL).unwrap();
        assert_eq!(definition.id, "screen_search");
        assert_eq!(definition.version, "0.1.0");
        assert_eq!(definition.name_zh, "screen_search");
        assert_eq!(definition.name_en, "screen_search");
        assert!(definition.settings.is_empty());
        assert!(definition.commands.is_empty());
        assert!(valid_version("0.3.114"));
        for version in ["../0.3.114", "00.3.114", "0.3.114.2", "0.3.4294967296"] {
            assert!(!valid_version(version), "{version}");
        }
    }

    #[test]
    fn retired_grid_names_replacement() {
        let old_grid = String::from_utf8_lossy(MINIMAL).replace("screen_search", "grid");
        assert!(!valid_id("grid"));
        assert_eq!(
            parse(old_grid.as_bytes()).unwrap_err(),
            "The standalone grid plugin is retired. Install screen_search to use the grid."
        );
    }

    #[test]
    fn parses_all_settings_and_commands_in_declaration_order() {
        let with_bom = format!("\u{feff}{}", EXTENDED.replace('\n', "\r\n"));
        let definition = parse(with_bom.as_bytes()).unwrap();
        assert_eq!(definition.id, "example.note-pad");
        assert_eq!(definition.name_zh, "示例记事本");
        assert_eq!(definition.name_en, "Sample Notepad");
        let [visible, amount, note, mode] = definition.settings.as_slice() else {
            panic!("settings")
        };
        assert_eq!(visible.key, "visible");
        assert_eq!(visible.kind, SettingKind::Boolean);
        assert!(visible.accepts("false"));
        assert!(!visible.accepts("yes"));
        assert_eq!(amount.kind, SettingKind::Integer { min: -3, max: 10 });
        assert!(amount.accepts("-3"));
        assert!(!amount.accepts("11"));
        assert_eq!(note.kind, SettingKind::Text);
        assert!(note.accepts("任意内容"));
        assert!(note.accepts(&"x".repeat(MAX_SETTING_VALUE)));
        assert!(!note.accepts(&"x".repeat(MAX_SETTING_VALUE + 1)));
        assert!(!note.accepts("two\nlines"));
        assert_eq!(
            mode.kind,
            SettingKind::Choice(vec!["fast".into(), "slow".into()])
        );
        assert!(mode.accepts("slow"));
        assert!(!mode.accepts("speed"));
        assert_eq!(definition.commands[0].key, "show");
        assert_eq!(
            definition.commands[0].shortcut.as_deref(),
            Some("ctrl+alt+n")
        );
        assert_eq!(definition.commands[1].key, "close");
        assert_eq!(definition.commands[1].shortcut, None);
        assert!(!definition.commands[0].main_push);
        assert!(!definition.commands[0].panel);
    }

    #[test]
    fn command_capabilities_are_opt_in_and_require_boolean_values() {
        let extended = EXTENDED
            .replace(
                "[command.show]\n",
                "[command.show]\nmain_push = true\npanel = false\n",
            )
            .replace("[command.close]\n", "[command.close]\npanel = true\n");
        let definition = parse(extended.as_bytes()).unwrap();
        assert!(definition.commands[0].main_push);
        assert!(!definition.commands[0].panel);
        assert!(definition.commands[1].panel);
        assert!(!definition.commands[1].main_push);
        assert_eq!(
            definition.command_exports().collect::<Vec<_>>(),
            [
                keyhelm_plugin_api::main_push::SYMBOL,
                keyhelm_plugin_api::panel::SYMBOL
            ]
        );
        assert!(parse(
            extended
                .replace("main_push = true", "main_push = 1")
                .as_bytes()
        )
        .is_err());
        assert!(parse(
            extended
                .replace("panel = false", "panel = \"false\"")
                .as_bytes()
        )
        .is_err());
    }

    #[test]
    fn rejects_unsafe_ids_and_malformed_sections() {
        for id in [
            ".vendor",
            "vendor.",
            "vendor..item",
            "../item",
            "vendor.item:alt",
            "a\\b.c",
            "con.item",
            "lpt1.item",
            "A.b",
            "unknown",
        ] {
            assert!(!valid_id(id), "{id}");
        }
        assert!(!valid_id("very_very_long_publisher.plugin.extra"));
        for (field, replacement) in [
            ("abi = 1", "abi = 2"),
            ("abi = 1", "abi = \"1\""),
            ("arch = \"x86_64\"", "arch = \"arm64\""),
            (
                "version = \"2.1.0\"",
                "version = \"0.1.0\"\nversion = \"1.2.3\"",
            ),
            ("[command.close]", "[command.show]"),
            ("[setting.mode]", "[setting.amount]"),
            ("[setting.mode]", "[setting.bad.key]"),
            ("[setting.mode]", "[plugin.mode]"),
            ("default = true", "default = \"true\""),
            ("default = 5", "default = 100"),
            ("default = 5", "default = \"5\""),
            ("default = \"\"", "default = 123"),
            ("min = -3", "min = 11"),
            ("min = -3", "unknown = -3"),
            ("default = \"fast\"", "default = \"missing\""),
            ("\"fast\", \"slow\"", "\"fast\", \"fast\""),
            ("\"fast\", \"slow\"", "\"fast\", \"slow\\n\""),
            ("label_en = \"Show\"", "label_en = \"\""),
            ("label_en = \"Show\"", "label_en = \"Show\\t\""),
        ] {
            assert!(
                parse(EXTENDED.replace(field, replacement).as_bytes()).is_err(),
                "{replacement}"
            );
        }
        assert!(parse(&[0xff]).is_err());
        assert!(parse(&vec![b' '; MAX_MANIFEST + 1]).is_err());
        assert!(parse(b"id=screen_search\nversion=0.1.0\nabi=1\narch=x86_64\n").is_err());
    }
}
