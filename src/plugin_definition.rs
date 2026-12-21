//! ABI v1 插件清单。安装、发现和配置共用相同的字段与校验规则。

pub(crate) const IDS: [&str; 4] = ["app_search", "screen_search", "mouse", "remap"];
pub(crate) const MAX_MANIFEST: usize = 16 * 1024;
pub(crate) const MAX_SETTING_VALUE: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Definition {
    pub id: String,
    pub version: String,
    pub name_zh: String,
    pub name_en: String,
    pub settings: Vec<Setting>,
    pub commands: Vec<Command>,
}

impl Definition {
    /// 安装器和加载器共同检查清单声明的命令入口。每个符号以零结尾。
    pub(crate) fn command_exports(&self) -> impl Iterator<Item = &'static [u8]> {
        use keyhelm_plugin_api::{command, main_push, panel};

        let needs_command = !IDS.contains(&self.id.as_str())
            && self.commands.iter().any(|entry| !entry.main_push && !entry.panel);
        let needs_main_push = self.commands.iter().any(|entry| entry.main_push);
        let needs_panel = self.commands.iter().any(|entry| entry.panel);
        [
            needs_command.then_some(command::SYMBOL),
            needs_main_push.then_some(main_push::SYMBOL),
            needs_panel.then_some(panel::SYMBOL),
        ].into_iter().flatten()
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
    /// 校验默认值和用户配置。文本必须适合保存为 INI 的单行值。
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

/// 收集一个区段的字段，验证无重复与无未知字段。
#[derive(Default)]
struct Fields<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Fields<'a> {
    /// 只记录当前区段接受的字段，并保留空文本默认值。
    fn insert(
        &mut self,
        key: &'a str,
        value: &'a str,
        allowed: &[&str],
    ) -> Result<(), &'static str> {
        if !allowed.contains(&key) {
            return Err("Unknown plugin manifest field.");
        }
        if self.get(key).is_some() {
            return Err("Duplicate plugin manifest field.");
        }
        if value.chars().any(char::is_control) {
            return Err("Plugin manifest values must be single-line text.");
        }
        self.0.push((key, value));
        Ok(())
    }

    /// 返回字段的原始值；存在但为空的字段仍然算已声明。
    fn get(&self, key: &str) -> Option<&'a str> {
        self.0
            .iter()
            .find_map(|(name, value)| (*name == key).then_some(*value))
    }

    /// 读取当前区段必须声明的字段。
    fn required(&self, key: &str) -> Result<&'a str, &'static str> {
        self.get(key).ok_or("Incomplete plugin manifest.")
    }

    /// 显示名称允许省略，给出字段时要求有可显示的字符。
    fn label(&self, key: &str) -> Result<Option<&'a str>, &'static str> {
        match self.get(key) {
            Some("") => Err("Plugin display text cannot be empty."),
            value => Ok(value),
        }
    }

    /// 每个可单独显示的命令与设置都必须提供中英文标签。
    fn required_label(&self, key: &str) -> Result<String, &'static str> {
        self.label(key)?
            .map(str::to_owned)
            .ok_or("Plugin setting or command needs both display labels.")
    }

    /// 读取可选能力。旧版清单省略该字段时继续作为普通命令使用。
    fn capability(&self, key: &str) -> Result<bool, &'static str> {
        match self.get(key) {
            Some("true") => Ok(true),
            None | Some("false") => Ok(false),
            Some(_) => Err("Plugin command capability must be true or false."),
        }
    }
}

const ROOT_FIELDS: &[&str] = &["id", "version", "abi", "arch", "name_zh", "name_en"];
const SETTING_FIELDS: &[&str] = &[
    "type", "label_zh", "label_en", "default", "min", "max", "options",
];
const COMMAND_FIELDS: &[&str] = &["label_zh", "label_en", "shortcut", "main_push", "panel"];

enum Section<'a> {
    Setting(&'a str, Fields<'a>),
    Command(&'a str, Fields<'a>),
}

impl<'a> Section<'a> {
    /// 判断命令和设置区段的类别及标识。
    fn read(line: &'a str) -> Result<Self, &'static str> {
        let name = line
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'));
        let (kind, key) = name
            .and_then(|name| name.split_once('.'))
            .ok_or("Invalid plugin manifest section.")?;
        if !valid_key(key) {
            return Err("Invalid plugin setting or command key.");
        }
        match kind {
            "setting" => Ok(Self::Setting(key, Fields::default())),
            "command" => Ok(Self::Command(key, Fields::default())),
            _ => Err("Unknown plugin manifest section."),
        }
    }

    /// 依声明顺序追加定义，避免重复键在配置或命令路由时产生歧义。
    fn complete(
        self,
        settings: &mut Vec<Setting>,
        commands: &mut Vec<Command>,
    ) -> Result<(), &'static str> {
        match self {
            Self::Setting(key, fields) => {
                if settings.iter().any(|setting| setting.key == key) {
                    return Err("Duplicate plugin setting key.");
                }
                settings.push(parse_setting(key, &fields)?);
            }
            Self::Command(key, fields) => {
                if commands.iter().any(|command| command.key == key) {
                    return Err("Duplicate plugin command key.");
                }
                commands.push(Command {
                    key: key.to_owned(),
                    label_zh: fields.required_label("label_zh")?,
                    label_en: fields.required_label("label_en")?,
                    shortcut: fields.label("shortcut")?.map(str::to_owned),
                    main_push: fields.capability("main_push")?,
                    panel: fields.capability("panel")?,
                });
            }
        }
        Ok(())
    }
}

/// 按设置类型解读元数据，默认值必须满足同样的配置校验。
fn parse_setting(key: &str, fields: &Fields<'_>) -> Result<Setting, &'static str> {
    let range = fields.get("min").is_some() || fields.get("max").is_some();
    let options = fields.get("options");
    let kind = match fields.required("type")? {
        "boolean" if !range && options.is_none() => SettingKind::Boolean,
        "text" if !range && options.is_none() => SettingKind::Text,
        "integer" if options.is_none() => {
            let min = fields
                .required("min")?
                .parse::<i32>()
                .map_err(|_| "Invalid integer setting range.")?;
            let max = fields
                .required("max")?
                .parse::<i32>()
                .map_err(|_| "Invalid integer setting range.")?;
            if min > max {
                return Err("Invalid integer setting range.");
            }
            SettingKind::Integer { min, max }
        }
        "choice" if !range => {
            let mut choices = Vec::new();
            for choice in fields.required("options")?.split('|').map(str::trim) {
                if choice.is_empty()
                    || choice.len() > MAX_SETTING_VALUE
                    || choices.iter().any(|value| value == choice)
                {
                    return Err("Invalid or duplicate plugin choice option.");
                }
                choices.push(choice.to_owned());
            }
            SettingKind::Choice(choices)
        }
        _ => return Err("Invalid plugin setting type or fields."),
    };
    let setting = Setting {
        key: key.to_owned(),
        label_zh: fields.required_label("label_zh")?,
        label_en: fields.required_label("label_en")?,
        kind,
        default: fields.required("default")?.to_owned(),
    };
    if !setting.accepts(&setting.default) {
        return Err("Plugin setting default does not match its type or range.");
    }
    Ok(setting)
}

/// 解析 UTF-8 清单。兼容没有名称、设置或命令区段的原版官方包。
pub(crate) fn parse(bytes: &[u8]) -> Result<Definition, &'static str> {
    if bytes.len() > MAX_MANIFEST {
        return Err("Plugin manifest is too large.");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "The manifest must be UTF-8.")?;
    let mut root = Fields::default();
    let mut section = None::<Section<'_>>;
    let mut settings = Vec::new();
    let mut commands = Vec::new();
    for line in text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .map(str::trim)
    {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') {
            if let Some(previous) = section.take() {
                previous.complete(&mut settings, &mut commands)?;
            }
            section = Some(Section::read(line)?);
            continue;
        }
        let (key, value) = line.split_once('=').ok_or("Malformed plugin manifest.")?;
        let (fields, allowed) = match section.as_mut() {
            None => (&mut root, ROOT_FIELDS),
            Some(Section::Setting(_, fields)) => (fields, SETTING_FIELDS),
            Some(Section::Command(_, fields)) => (fields, COMMAND_FIELDS),
        };
        fields.insert(key.trim(), value.trim(), allowed)?;
    }
    if let Some(last) = section {
        last.complete(&mut settings, &mut commands)?;
    }
    let id = root.required("id")?;
    if id == "grid" {
        return Err(
            "The standalone grid plugin is retired. Install screen_search to use the grid.",
        );
    }
    let version = root.required("version")?;
    if !valid_id(id) || !valid_version(version) {
        return Err("Unsupported plugin ID or version.");
    }
    if root.required("abi")? != "1" || root.required("arch")? != "x86_64" {
        return Err("Incompatible plugin interface or architecture.");
    }
    let name_zh = root.label("name_zh")?;
    let name_en = root.label("name_en")?;
    Ok(Definition {
        id: id.to_owned(),
        version: version.to_owned(),
        name_zh: name_zh.or(name_en).unwrap_or(id).to_owned(),
        name_en: name_en.or(name_zh).unwrap_or(id).to_owned(),
        settings,
        commands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &[u8] = b"id=screen_search\nversion=0.1.0\nabi=1\narch=x86_64\n";
    const EXTENDED: &str = "\u{feff}id=example.note-pad\r\nversion = 2.1.0\nabi = 1\narch = x86_64\n\
        name_zh=示例记事本\nname_en=Sample Notepad\n\
        [setting.visible]\nlabel_zh=可见\nlabel_en=Visible\ntype=boolean\ndefault=true\n\
        [command.show]\nlabel_zh=显示\nlabel_en=Show\nshortcut=ctrl+alt+n\n\
        [setting.amount]\nlabel_zh=数量\nlabel_en=Amount\ntype=integer\nmin=-3\nmax=10\ndefault=5\n\
        [setting.note]\nlabel_zh=内容\nlabel_en=Note\ntype=text\ndefault=\n\
        [setting.mode]\nlabel_zh=模式\nlabel_en=Mode\ntype=choice\noptions=fast | slow\ndefault=fast\n\
        [command.close]\nlabel_zh=关闭\nlabel_en=Close\n";

    #[test]
    fn keeps_legacy_ids_and_configuration_compatible() {
        let definition = parse(OLD).unwrap();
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
        let old_grid = b"id=grid\nversion=0.1.0\nabi=1\narch=x86_64\n";
        assert!(!valid_id("grid"));
        assert_eq!(
            parse(old_grid).unwrap_err(),
            "The standalone grid plugin is retired. Install screen_search to use the grid."
        );
    }

    #[test]
    fn parses_all_settings_and_commands_in_declaration_order() {
        let definition = parse(EXTENDED.as_bytes()).unwrap();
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
        let extended = EXTENDED.replace("label_en=Show\n", "label_en=Show\nmain_push=true\npanel=false\n")
            .replace("label_en=Close\n", "label_en=Close\npanel=true\n");
        let definition = parse(extended.as_bytes()).unwrap();
        assert!(definition.commands[0].main_push);
        assert!(!definition.commands[0].panel);
        assert!(definition.commands[1].panel);
        assert!(!definition.commands[1].main_push);
        assert_eq!(
            definition.command_exports().collect::<Vec<_>>(),
            [keyhelm_plugin_api::main_push::SYMBOL, keyhelm_plugin_api::panel::SYMBOL]
        );
        assert!(parse(extended.replace("main_push=true", "main_push=1").as_bytes()).is_err());
        assert!(parse(extended.replace("panel=false", "panel=").as_bytes()).is_err());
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
            ("arch = x86_64", "arch = arm64"),
            ("version = 2.1.0", "version=0.1.0\nversion=1.2.3"),
            ("[command.close]", "[command.show]"),
            ("[setting.mode]", "[setting.amount]"),
            ("[setting.mode]", "[setting.bad.key]"),
            ("[setting.mode]", "[plugin.mode]"),
            ("default=true", "default=maybe"),
            ("default=5", "default=100"),
            ("min=-3", "min=11"),
            ("min=-3", "unknown=-3"),
            ("default=fast", "default=missing"),
            ("fast | slow", "fast | fast"),
            ("label_en=Show", "label_en="),
        ] {
            assert!(
                parse(EXTENDED.replace(field, replacement).as_bytes()).is_err(),
                "{replacement}"
            );
        }
        assert!(parse(&[0xff]).is_err());
        assert!(parse(&vec![b' '; MAX_MANIFEST + 1]).is_err());
    }
}
