//! 宿主设置的 TOML 数据结构。运行时的插件和键盘状态不写入文件。

use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{from_percent, hex, parse_hex, percent, Config, HomePreferences, Theme};
use crate::commands::UserCommand;
use crate::pinned_apps::PinnedApp;
use crate::plugins::{remap::ApplicationScope, OFFICIAL};
use crate::{keys, plugin_definition};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Document {
    ui: Ui,
    keys: Keys,
    mouse: Mouse,
    style: Style,
    plugins: BTreeMap<String, bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    plugin: BTreeMap<String, BTreeMap<String, toml::Value>>,
    // 手改配置里的单个固定项可能无效，其余设置和固定项仍正常读取。
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_apps: Option<toml::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    launcher_home: Option<toml::Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    command: BTreeMap<String, Command>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    command_aliases: BTreeMap<String, Vec<String>>,
    // 缺省时使用默认映射，显式空数组表示用户清空了全部映射。
    map: Option<Vec<Shortcut>>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Ui {
    lang: Option<String>,
    theme: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Keys {
    trigger: Option<String>,
    #[serde(rename = "move")]
    move_key: Option<String>,
    launcher: Option<String>,
    leader: Option<String>,
    leader_wait: Option<i64>,
}

#[derive(Default, Deserialize, Serialize)]
struct Mouse {
    speed: Option<i64>,
}

#[derive(Default, Deserialize, Serialize)]
struct Style {
    mask: Option<String>,
    mask_alpha: Option<i64>,
    font: Option<String>,
    size: Option<i64>,
    pad: Option<i64>,
    radius: Option<i64>,
    label_bg: Option<String>,
    label_alpha: Option<i64>,
    label_fg: Option<String>,
    tile: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Command {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    program: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    aliases: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Shortcut {
    trigger: String,
    action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    exe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    class: Option<String>,
}

impl Document {
    /// 基于宿主默认值应用已声明的字段，再执行现有键位和命令校验。
    pub(super) fn into_config(self) -> Config {
        let mut config = Config::default();
        if self
            .ui
            .lang
            .as_deref()
            .is_some_and(|lang| lang.eq_ignore_ascii_case("en"))
        {
            config.lang = "en".into();
        }
        if let Some(theme) = self.ui.theme.as_deref().and_then(Theme::parse) {
            config.theme = theme;
        }
        if let Some(key) = self.keys.trigger.as_deref().and_then(keys::parse_key) {
            config.trigger = key;
        }
        if let Some(key) = self.keys.move_key.as_deref().and_then(keys::parse_key) {
            config.move_key = key;
        }
        if let Some(chord) = self
            .keys
            .launcher
            .as_deref()
            .and_then(|launcher| keys::parse_launcher_shortcut(launcher, config.is_en()).ok())
        {
            config.launcher = chord;
        }
        if let Some(leader) = self.keys.leader.as_deref() {
            if leader.eq_ignore_ascii_case("none") {
                config.leader = None;
            } else if let Some(key) = keys::parse_key(leader) {
                config.leader = Some(key);
            }
        }
        if let Some(wait) = self.keys.leader_wait {
            config.leader_wait = wait.clamp(0, 500) as u32;
        }
        if let Some(speed) = self.mouse.speed {
            config.speed = speed.clamp(10, 400) as u32;
        }
        self.style.apply(&mut config);

        for (id, enabled) in self.plugins {
            config.plugins.set_enabled(&id, enabled);
        }
        for (id, values) in self.plugin {
            if plugin_definition::valid_id(&id) {
                let parsed: BTreeMap<_, _> = values
                    .into_iter()
                    .filter_map(|(key, value)| {
                        if !plugin_definition::valid_key(&key) {
                            return None;
                        }
                        plugin_value(value).map(|value| (key, value))
                    })
                    .collect();
                if !parsed.is_empty() {
                    config.plugin_values.insert(id, parsed);
                }
            }
        }
        if let Some(items) = self.pinned_apps.as_ref().and_then(toml::Value::as_array) {
            for app in items.iter().filter_map(pinned_app) {
                config.add_pinned_app(app);
            }
        }
        if let Some(home) = self.launcher_home.as_ref().and_then(toml::Value::as_table) {
            let mut seen = BTreeSet::new();
            config.home.order = home_plugin_ids(home.get("order"))
                .filter(|id| seen.insert(*id)).map(str::to_owned).collect();
            config.home.hidden = home_plugin_ids(home.get("hidden")).map(str::to_owned).collect();
        }

        for (id, aliases) in self.command_aliases {
            if let Err(error) = config.set_command_aliases(&id, aliases) {
                config
                    .load_errors
                    .push(format!("[command_aliases] {id}: {error}"));
            }
        }
        for (id, command) in self.command {
            let user = UserCommand {
                display_name: command.name,
                run: Arc::new(keys::Run {
                    program: command.program,
                    args: command.args,
                }),
            };
            if let Err(error) = config.save_user_command(None, &id, user, command.aliases) {
                config.load_errors.push(format!("[command.{id}] {error}"));
            }
        }
        if let Some(shortcuts) = self.map {
            config.maps.clear();
            for (index, shortcut) in shortcuts.into_iter().enumerate() {
                if shortcut.exe.is_none() && shortcut.class.is_none() {
                    config.maps.push((shortcut.trigger, shortcut.action));
                    continue;
                }
                let scope = ApplicationScope::new(
                    shortcut.exe.as_deref().unwrap_or_default(),
                    shortcut.class.as_deref().unwrap_or_default(),
                    config.is_en(),
                );
                match scope {
                    Ok(scope) => {
                        config
                            .scoped_maps
                            .push((scope, shortcut.trigger, shortcut.action))
                    }
                    Err(error) => config
                        .load_errors
                        .push(format!("[[map]] {}: {error}", index + 1)),
                }
            }
        }
        config.finish()
    }
}

impl From<&Config> for Document {
    /// 只转换持久字段，由 TOML 库处理引号、反斜杠和数组。
    fn from(config: &Config) -> Self {
        let plugins = OFFICIAL
            .iter()
            .map(|plugin| (plugin.id.to_owned(), config.plugins.requested(plugin.id)))
            .chain(config.plugins.disabled().map(|id| (id.to_owned(), false)))
            .collect();
        let plugin = config
            .plugin_values
            .iter()
            .map(|(id, values)| {
                let values = values
                    .iter()
                    .map(|(key, value)| (key.clone(), toml::Value::String(value.clone())))
                    .collect();
                (id.clone(), values)
            })
            .collect();
        let command = config
            .user_commands
            .iter()
            .map(|(id, command)| {
                (
                    id.clone(),
                    Command {
                        name: command.display_name.clone(),
                        program: command.run.program.clone(),
                        args: command.run.args.clone(),
                        aliases: config.command_aliases(id).to_vec(),
                    },
                )
            })
            .collect();
        let command_aliases = config
            .command_aliases
            .iter()
            .filter(|(id, _)| !config.user_commands.contains_key(*id))
            .map(|(id, aliases)| (id.clone(), aliases.clone()))
            .collect();
        let pinned_apps = (!config.pinned_apps.is_empty()).then(|| {
            toml::Value::Array(
                config
                    .pinned_apps
                    .iter()
                    .map(|app| {
                        let name = toml::Value::String(app.name.clone());
                        let path = toml::Value::String(app.path.to_string_lossy().into_owned());
                        toml::Value::Table([("name".to_owned(), name), ("path".to_owned(), path)].into_iter().collect())
                    })
                    .collect(),
            )
        });
        let map = config
            .maps
            .iter()
            .map(|(trigger, action)| Shortcut {
                trigger: trigger.clone(),
                action: action.clone(),
                exe: None,
                class: None,
            })
            .chain(
                config
                    .scoped_maps
                    .iter()
                    .map(|(scope, trigger, action)| Shortcut {
                        trigger: trigger.clone(),
                        action: action.clone(),
                        exe: (!scope.exe().is_empty()).then(|| scope.exe().to_owned()),
                        class: (!scope.class().is_empty()).then(|| scope.class().to_owned()),
                    }),
            )
            .collect();

        Self {
            ui: Ui {
                lang: Some(config.lang.clone()),
                theme: Some(config.theme.name().into()),
            },
            keys: Keys {
                trigger: Some(keys::key_name(config.trigger)),
                move_key: Some(keys::key_name(config.move_key)),
                launcher: Some(
                    config
                        .launcher
                        .as_ref()
                        .map(keys::chord_text)
                        .unwrap_or_else(|| "none".into()),
                ),
                leader: Some(
                    config
                        .leader
                        .map(keys::key_name)
                        .unwrap_or_else(|| "none".into()),
                ),
                leader_wait: Some(i64::from(config.leader_wait)),
            },
            mouse: Mouse {
                speed: Some(i64::from(config.speed)),
            },
            style: Style::from(config),
            plugins,
            plugin,
            pinned_apps,
            launcher_home: home_document(&config.home),
            command,
            command_aliases,
            map: Some(map),
        }
    }
}

/// 仅忽略手工配置中的无效 ID 和非字符串条目，保留其余设置。
fn home_plugin_ids(value: Option<&toml::Value>) -> impl Iterator<Item = &str> {
    value.and_then(toml::Value::as_array).into_iter().flatten()
        .filter_map(toml::Value::as_str)
        .filter(|id| plugin_definition::valid_id(id))
}

/// 默认偏好不产生额外的配置段。
fn home_document(home: &HomePreferences) -> Option<toml::Value> {
    let order = home.order.iter().cloned().map(toml::Value::String).collect::<Vec<_>>();
    let hidden = home.hidden.iter().cloned().map(toml::Value::String).collect::<Vec<_>>();
    let fields = [("order", order), ("hidden", hidden)]
        .into_iter().filter(|(_, items)| !items.is_empty())
        .map(|(key, items)| (key.to_owned(), toml::Value::Array(items)))
        .collect::<toml::Table>();
    (!fields.is_empty()).then_some(toml::Value::Table(fields))
}

/// 单个条目的字段类型或路径无效时，跳过该条而保留其他设置。
fn pinned_app(item: &toml::Value) -> Option<PinnedApp> {
    let path = item.get("path")?.as_str()?;
    let name = match item.get("name") {
        Some(name) => name.as_str()?,
        None => "",
    };
    PinnedApp::new(name, path.into())
}

impl Style {
    /// 沿用设置页的范围和百分比含义。
    fn apply(self, config: &mut Config) {
        if let Some(font) = self.font.filter(|font| !font.trim().is_empty()) {
            config.font = font;
        }
        if let Some(size) = self.size {
            config.font_px = size.clamp(6, 48) as i32;
        }
        if let Some(pad) = self.pad {
            config.pad = pad.clamp(0, 24) as i32;
        }
        if let Some(radius) = self.radius {
            config.radius = radius.clamp(0, 20) as i32;
        }
        if let Some(rgb) = self.mask.as_deref().and_then(parse_hex) {
            config.mask[..3].copy_from_slice(&rgb);
        }
        if let Some(alpha) = self.mask_alpha {
            config.mask[3] = from_percent(alpha.clamp(0, 100) as i32);
        }
        if let Some(rgb) = self.label_bg.as_deref().and_then(parse_hex) {
            config.pill[..3].copy_from_slice(&rgb);
        }
        if let Some(alpha) = self.label_alpha {
            config.pill[3] = from_percent(alpha.clamp(0, 100) as i32);
        }
        if let Some(rgb) = self.label_fg.as_deref().and_then(parse_hex) {
            config.ink[..3].copy_from_slice(&rgb);
        }
        if let Some(rgb) = self.tile.as_deref().and_then(parse_hex) {
            config.tile = rgb;
        }
    }
}

impl From<&Config> for Style {
    fn from(config: &Config) -> Self {
        let [mask_r, mask_g, mask_b, mask_alpha] = config.mask;
        let [pill_r, pill_g, pill_b, pill_alpha] = config.pill;
        let [ink_r, ink_g, ink_b, _] = config.ink;
        Self {
            mask: Some(hex([mask_r, mask_g, mask_b])),
            mask_alpha: Some(i64::from(percent(mask_alpha))),
            font: Some(config.font.clone()),
            size: Some(i64::from(config.font_px)),
            pad: Some(i64::from(config.pad)),
            radius: Some(i64::from(config.radius)),
            label_bg: Some(hex([pill_r, pill_g, pill_b])),
            label_alpha: Some(i64::from(percent(pill_alpha))),
            label_fg: Some(hex([ink_r, ink_g, ink_b])),
            tile: Some(hex(config.tile)),
        }
    }
}

/// 插件接口使用字符串设置。TOML 的布尔和整数可直接用于相应字段。
fn plugin_value(value: toml::Value) -> Option<String> {
    let value = match value {
        toml::Value::String(value) => value,
        toml::Value::Boolean(value) => value.to_string(),
        toml::Value::Integer(value) => value.to_string(),
        _ => return None,
    };
    (value.len() <= plugin_definition::MAX_SETTING_VALUE && !value.chars().any(char::is_control))
        .then_some(value)
}
