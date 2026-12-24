//! 设置文件位于 `%APPDATA%\KeyHelm\KeyHelm.toml`。

use std::{collections::{BTreeMap, BTreeSet}, fs};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use crate::commands::{self, UserCommand};
use crate::keys;
use crate::pinned_apps::{PinnedApp, MAX_PINS};
use crate::plugins::PluginSettings;
use crate::plugins::remap::{ApplicationScope, Table};

#[path = "config/document.rs"]
mod document;

const FILE: &str = "KeyHelm.toml";

/// 首页区块偏好与插件安装状态独立，停用或卸载时保留。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomePreferences {
    order: Vec<String>,
    hidden: BTreeSet<String>,
}

/// 设置及启动器共用的区块顺序和显示状态。
pub(crate) struct HomeSection<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub visible: bool,
}

impl HomePreferences {
    /// 保存过的区块优先，未排序的区块按固定应用、插件 ID 的顺序追加。
    fn sort_sections(&self, sections: &mut [HomeSection<'_>]) {
        use keyhelm_plugin_api::pinned_apps::ID;
        let order: BTreeMap<_, _> = self.order.iter().enumerate()
            .map(|(index, id)| (id.as_str(), index)).collect();
        sections.sort_by_key(|section| (
            order.get(section.id).copied().unwrap_or(usize::MAX), section.id != ID, section.id
        ));
    }
}

/// 设置窗口和启动器的界面主题.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

impl Theme {
    pub fn is_dark(self) -> bool {
        matches!(self, Theme::Dark)
    }

    pub fn name(self) -> &'static str {
        if self.is_dark() { "dark" } else { "light" }
    }

    pub fn parse(value: &str) -> Option<Theme> {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// 界面语言: "zh" 或 "en".
    pub lang: String,
    /// 界面主题: 浅色或深色.
    pub theme: Theme,
    /// 触发键: 点一下贴标签, 再点一下退出.
    pub trigger: u16,
    /// 移动键: 按住不放是移动层 (wasd 移动指针, q/e/x 点击, z/c 滚轮), 单点一下还是它原来的功能.
    /// 和触发键设成同一个键时, 那个键两样都做 (点一下贴标签, 按住是移动层).
    pub move_key: u16,
    /// 程序启动器的独立快捷键，None 表示关闭。
    pub launcher: Option<keys::Chord>,
    /// 已安装插件和用户启用偏好。
    pub plugins: PluginSettings,
    /// 固定项按用户指定的顺序保存，插件停用或卸载后仍可恢复。
    pub(crate) pinned_apps: Vec<PinnedApp>,
    pub(crate) home: HomePreferences,
    /// 各插件按 ID 隔离，卸载或升级时仍可恢复用户设置。
    plugin_values: BTreeMap<String, BTreeMap<String, String>>,
    /// 本机命令和按完整 ID 保存的别名。插件卸载时保留其别名。
    user_commands: BTreeMap<String, UserCommand>,
    command_aliases: BTreeMap<String, Vec<String>>,
    /// Leader 键 (快捷键前缀). None 表示没有 leader.
    pub leader: Option<u16>,
    /// Leader 按住多少毫秒之后, 别的键才算快捷键. 打字快的时候空格还没松开下一个字母就按下去了,
    /// 会被当成快捷键; 调到 40 到 80 就不会, 代价是用快捷键时 leader 要按住那么久. 0 是立刻.
    pub leader_wait: u32,
    /// 移动层的速度, 100 是原速.
    pub speed: u32,
    /// 进了模式之后盖在目标窗口上的遮罩, RGBA. alpha 为 0 就是不盖.
    pub mask: [u8; 4],
    pub font: String,
    /// 标签字号, 96 dpi 下的像素高.
    pub font_px: i32,
    /// 标签左右内边距, 96 dpi 像素.
    pub pad: i32,
    /// 标签圆角, 96 dpi 像素.
    pub radius: i32,
    /// 标签底色 / 文字色, RGBA.
    pub pill: [u8; 4],
    pub ink: [u8; 4],
    /// 文字格标签的底色 (编辑器、文档这类文本区切出来的格子), RGB. 透明度和标签底色一样.
    pub tile: [u8; 3],
    /// 快捷键映射的原文: (触发, 动作).
    pub maps: Vec<(String, String)>,
    /// 只适用于匹配窗口的映射原文：（软件范围、触发、动作）。
    pub scoped_maps: Vec<(ApplicationScope, String, String)>,
    /// 解析好的映射.
    pub table: Arc<Table>,
    /// 解析不了的映射和原因.
    pub errors: Vec<String>,
    /// 读取设置时发现的问题，在根据插件状态重建映射表后也要显示。
    load_errors: Vec<String>,
}

/// 默认的快捷键映射, 照 space.ahk. `leader` 就是 [keys] 里设的那个键 (默认 Space).
const DEFAULT_MAPS: &[(&str, &str)] = &[
    ("leader+ctrl", "ctrl+space"),
    ("alt+leader", "alt+space"),
    ("leader+1", "f1"),
    ("leader+2", "f2"),
    ("leader+3", "f3"),
    ("leader+4", "f4"),
    ("leader+5", "f5"),
    ("leader+6", "f6"),
    ("leader+7", "f7"),
    ("leader+8", "f8"),
    ("leader+9", "f9"),
    ("leader+0", "f10"),
    ("leader+-", "f11"),
    ("leader+=", "f12"),
    ("leader+o", "end enter"),
    ("leader+j", "down"),
    ("leader+h", "left"),
    ("leader+k", "up"),
    ("leader+l", "right"),
    ("leader+shift+o", "home enter up"),
    ("leader+shift+j", "shift+down"),
    ("leader+shift+h", "shift+left"),
    ("leader+shift+k", "shift+up"),
    ("leader+shift+l", "shift+right"),
    ("leader+u", "home"),
    ("leader+i", "end"),
    ("leader+comma", "backspace"),
    ("leader+period", "delete"),
    ("leader+b", "ctrl+left"),
    ("leader+e", "ctrl+right"),
    ("leader+d*2", "home shift+end shift+right delete"),
    ("leader+y*2", "home shift+end ctrl+c"),
];

impl Default for Config {
    fn default() -> Config {
        Config {
            lang: "zh".to_string(),
            theme: Theme::Light,
            trigger: 0x5C,
            move_key: 0x5C,
            launcher: Some(keys::Chord { mods: u16::from(keys::ALT), key: 0x11, ..Default::default() }),
            plugins: PluginSettings::default(),
            pinned_apps: Vec::new(),
            home: HomePreferences::default(),
            plugin_values: BTreeMap::new(),
            user_commands: BTreeMap::new(),
            command_aliases: BTreeMap::new(),
            leader: Some(0x20),
            leader_wait: 0,
            speed: 100,
            mask: [0, 0, 0, 64],
            font: "Microsoft YaHei UI".to_string(),
            font_px: 11,
            pad: 4,
            radius: 4,
            pill: [40, 40, 46, 237],
            ink: [242, 242, 246, 255],
            tile: [46, 92, 190],
            maps: Config::default_maps(),
            scoped_maps: Vec::new(),
            table: Arc::default(),
            errors: Vec::new(),
            load_errors: Vec::new(),
        }
        .finish()
    }
}

fn parse_hex(v: &str) -> Option<[u8; 3]> {
    let v = v.trim().trim_start_matches('#');
    if v.len() != 6 || !v.is_ascii() {
        return None;
    }
    let n = u32::from_str_radix(v, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

pub fn percent(a: u8) -> u8 {
    ((a as u16 * 100 + 127) / 255) as u8
}

pub fn from_percent(p: i32) -> u8 {
    ((p * 255 + 50) / 100) as u8
}

impl Config {
    /// 判断两份配置是否需要重新建立键盘映射状态。
    pub fn remap_changed(&self, next: &Config) -> bool {
        self.plugins.remap_enabled() != next.plugins.remap_enabled()
            || self.table != next.table
            || self.leader != next.leader
            || self.leader_wait != next.leader_wait
            || self.maps != next.maps
            || self.scoped_maps != next.scoped_maps
    }

    /// 把映射解析好, 解析不了的记到 `errors` 里 (原因用界面语言写).
    pub fn finish(mut self) -> Config {
        let (mut table, mut errors) = Table::build_scoped(&self.maps, &self.scoped_maps, self.leader, self.is_en());
        // 停用的模式绑定留在配置中，在键盘匹配开始前从运行表移除。
        table.maps.retain(|map| self.mapping_available(map));
        if let Some(launcher) = self.launcher {
            let en = self.is_en();
            table.maps.retain(|map| {
                if !crate::plugins::remap::launcher_conflicts(launcher, map.chord, self.leader) { return true; }
                errors.push(format!("{}: {}", keys::tr(en, "快捷键与输入框入口冲突", "Shortcut conflicts with the launcher"), keys::chord_text(&map.chord)));
                false
            });
        }
        self.table = Arc::new(table);
        self.errors = self.load_errors.iter().cloned().chain(errors).collect();
        self
    }

    pub(crate) fn user_commands(&self) -> impl Iterator<Item = (&str, &UserCommand)> {
        self.user_commands.iter().map(|(id, command)| (id.as_str(), command))
    }

    pub(crate) fn user_command(&self, id: &str) -> Option<&UserCommand> {
        self.user_commands.get(id)
    }

    pub(crate) fn command_aliases(&self, id: &str) -> &[String] {
        self.command_aliases.get(id).map_or(&[], Vec::as_slice)
    }

    /// 校验通过后更新草稿。改名时同时迁移命令、别名和引用其完整名称的快捷键。
    pub(crate) fn save_user_command(&mut self, previous: Option<&str>, id: &str, mut command: UserCommand, aliases: Vec<String>) -> Result<(), String> {
        let en = self.is_en();
        if !commands::is_user_id(id) {
            return Err(keys::tr(en, "完整命令名以 user. 开头，后接小写字母、数字、点、下划线或连字符。",
                "Start the command ID with user. and use lowercase letters, digits, dots, underscores or hyphens.").into());
        }
        if !command.valid() {
            return Err(keys::tr(en, "命令动作无效。", "The command action is invalid.").into());
        }
        let name = command.display_name.trim();
        if name.chars().any(char::is_control) {
            return Err(keys::tr(en, "显示名称只能填写一行文字。", "Enter a display name on one line.").into());
        }
        if name != command.display_name { command.display_name = name.into(); }
        if previous.is_some_and(|previous| !self.user_commands.contains_key(previous)) {
            return Err(keys::tr(en, "用户命令不存在。", "The user command does not exist.").into());
        }
        if previous != Some(id) && self.user_commands.contains_key(id) {
            return Err(keys::tr(en, "此命令名已存在。", "This command ID already exists.").into());
        }
        self.set_command_aliases(id, aliases)?;
        if let Some(previous) = previous.filter(|previous| *previous != id) {
            self.user_commands.remove(previous);
            self.command_aliases.remove(previous);
            let binding = format!("{{command:{id}}}");
            let actions = self.maps.iter_mut().map(|(_, action)| action)
                .chain(self.scoped_maps.iter_mut().map(|(_, _, action)| action));
            for action in actions {
                if commands::parse_binding(action) == Some(previous) {
                    action.clone_from(&binding);
                }
            }
        }
        self.user_commands.insert(id.to_owned(), command);
        Ok(())
    }

    /// 别名只作搜索用途，同一命令的大小写重复项保留第一条。
    pub(crate) fn set_command_aliases(&mut self, id: &str, aliases: Vec<String>) -> Result<(), String> {
        let en = self.is_en();
        if !commands::valid_id(id) {
            return Err(keys::tr(en, "完整命令名无效。", "The full command ID is invalid.").into());
        }
        let mut seen = BTreeSet::new();
        let mut cleaned = Vec::new();
        for alias in &aliases {
            let alias = alias.trim();
            if alias.contains([',', '，']) || alias.chars().any(char::is_control) {
                return Err(keys::tr(en, "单个别名不能含逗号或控制字符。", "An alias cannot contain commas or control characters.").into());
            }
            if !alias.is_empty() && seen.insert(alias.to_lowercase()) { cleaned.push(alias.to_owned()); }
        }
        if cleaned.is_empty() { self.command_aliases.remove(id); }
        else { self.command_aliases.insert(id.to_owned(), cleaned); }
        Ok(())
    }

    /// 有快捷键引用时要求先解除绑定，避免删除后留下悬空动作。
    pub(crate) fn remove_user_command(&mut self, id: &str) -> Result<(), String> {
        if !self.user_commands.contains_key(id) {
            return Err(keys::tr(self.is_en(), "用户命令不存在。", "The user command does not exist.").into());
        }
        if self.maps.iter().map(|(_, action)| action)
            .chain(self.scoped_maps.iter().map(|(_, _, action)| action))
            .any(|action| commands::parse_binding(action) == Some(id)) {
            return Err(keys::tr(self.is_en(), "此命令仍被快捷键使用，请先移除对应绑定。",
                "This command is bound to a shortcut. Remove the shortcut binding first.").into());
        }
        self.user_commands.remove(id);
        self.command_aliases.remove(id);
        Ok(())
    }

    /// 换映射的"恢复默认"用.
    pub fn default_maps() -> Vec<(String, String)> {
        DEFAULT_MAPS.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    /// 快捷键页与运行时使用相同的资格判断，停用只撤下规则。
    pub(crate) fn mapping_available(&self, mapping: &crate::plugins::remap::Mapping) -> bool {
        mapping.builtin().is_none_or(|mode| self.plugins.mode_enabled(mode))
            && mapping.command_id().is_none_or(|id| crate::commands::available(self, id))
            && (self.plugins.remap_enabled() || mapping.is_command_binding())
    }

    /// 追加固定项。同一 Windows 路径保留原有位置与名称。
    pub(crate) fn add_pinned_app(&mut self, app: PinnedApp) -> bool {
        if self.pinned_apps.len() >= MAX_PINS
            || self.pinned_apps.iter().any(|item| item.path_eq(&app.path))
        {
            return false;
        }
        self.pinned_apps.push(app);
        true
    }

    /// 按启动路径移除固定项，保留其他条目的相对顺序。
    pub(crate) fn remove_pinned_app(&mut self, path: &Path) -> bool {
        let Some(index) = self.pinned_apps.iter().position(|item| item.path_eq(path)) else {
            return false;
        };
        self.pinned_apps.remove(index);
        true
    }

    /// 返回生效的区块，包括被用户隐藏的区块，方便在设置中重新显示。
    pub(crate) fn home_sections(&self) -> Vec<HomeSection<'_>> {
        use keyhelm_plugin_api::pinned_apps::ID;
        let mut sections: Vec<_> = self.plugins.definitions().iter()
            .filter(|entry| (entry.home || entry.id == ID) && self.plugins.active(&entry.id))
            .map(|entry| HomeSection {
                id: &entry.id,
                title: if entry.id == ID {
                    crate::pinned_apps::label(self.is_en())
                } else if self.is_en() {
                    &entry.name_en
                } else {
                    &entry.name_zh
                },
                visible: !self.home.hidden.contains(&entry.id),
            }).collect();
        self.home.sort_sections(&mut sections);
        sections
    }

    /// 设置区块是否显示。启用状态仍由插件页单独管理。
    pub(crate) fn set_home_section_visible(&mut self, id: &str, visible: bool) {
        if visible {
            self.home.hidden.remove(id);
        } else if crate::plugin_definition::valid_id(id) {
            self.home.hidden.insert(id.to_owned());
        }
    }

    /// 交换两个现有区块，也保留当前未安装区块的位置偏好。
    pub(crate) fn move_home_section(&mut self, from: usize, to: usize) {
        let sections = self.home_sections();
        if from == to || from >= sections.len() || to >= sections.len() {
            return;
        }
        let from_id = sections[from].id.to_owned();
        let to_id = sections[to].id.to_owned();
        let mut order = self.home.order.clone();
        for section in sections {
            if !order.iter().any(|id| id == section.id) {
                order.push(section.id.to_owned());
            }
        }
        let from = order.iter().position(|id| id == &from_id).expect("section in order");
        let to = order.iter().position(|id| id == &to_id).expect("section in order");
        order.swap(from, to);
        self.home.order = order;
    }

    /// 当前定义负责校验。旧版本留下的不兼容值仍可在原版恢复。
    pub(crate) fn plugin_setting(&self, id: &str, key: &str) -> Option<String> {
        let setting = self.plugins.definition(id)?.settings.iter().find(|setting| setting.key == key)?;
        let value = match (id, key) {
            ("mouse", "speed") => Some(self.speed.to_string()),
            ("remap", "leader_wait") => Some(self.leader_wait.to_string()),
            _ => self.plugin_values.get(id).and_then(|values| values.get(key)).cloned(),
        };
        Some(value.filter(|value| setting.accepts(value)).unwrap_or_else(|| setting.default.clone()))
    }

    pub(crate) fn set_plugin_setting(&mut self, id: &str, key: &str, value: &str) -> Result<(), String> {
        let valid = self.plugins.active(id) && self.plugins.definition(id).is_some_and(|definition| {
            definition.settings.iter().any(|setting| setting.key == key && setting.accepts(value))
        });
        if !valid {
            return Err(keys::tr(self.is_en(), "插件已停用，或设置值无效。", "The plugin is disabled or the setting value is invalid.").into());
        }
        match (id, key) {
            ("mouse", "speed") => self.speed = value.parse().unwrap_or(self.speed),
            ("remap", "leader_wait") => self.leader_wait = value.parse().unwrap_or(self.leader_wait),
            _ => { self.plugin_values.entry(id.into()).or_default().insert(key.into(), value.into()); }
        }
        Ok(())
    }

    /// 通用插件设置是单独提交的，保存基本设置时更新到最近一版。
    pub(crate) fn merge_plugin_preferences(&mut self, current: Self) {
        self.plugins = current.plugins;
        self.plugin_values = current.plugin_values;
    }

    /// 从完整 TOML 读取设置。若语法错误，返回默认值并保留错误详情。
    pub fn from_text(text: &str) -> Config {
        match toml::from_str::<document::Document>(text) {
            Ok(data) => data.into_config(),
            Err(error) => {
                let mut config = Config::default();
                config.load_errors.push(error.to_string());
                config.finish()
            }
        }
    }

    pub fn is_en(&self) -> bool {
        self.lang == "en"
    }

    /// 按 TOML 序列化持久字段。快捷键数组中的字符串和 Windows 路径交给库转义。
    pub fn to_text(&self) -> String {
        let comment = keys::tr(
            self.is_en(),
            "# KeyHelm 设置。手动编辑后，在托盘菜单中选择「重新加载配置」。\n\n",
            "# KeyHelm settings. After editing, choose Reload config from the tray menu.\n\n",
        );
        let data = toml::to_string_pretty(&document::Document::from(self))
            .expect("configuration contains only TOML scalars, arrays, and maps");
        format!("{comment}{data}")
    }

    /// 读取已有设置供合并，损坏或不存在时无可合并的数据。
    pub fn read_existing() -> Option<Config> {
        Self::read_at(path()?).ok()
    }

    /// 切换固定项前读盘，以便保留其他设置。文件无法读取时由调用方显示错误。
    pub(crate) fn read_for_pin_change(&self) -> io::Result<Self> {
        let path = path().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA"))?;
        self.read_for_pin_change_at(path)
    }

    /// 只有尚未创建配置文件时，才使用当前内存中的设置。
    fn read_for_pin_change_at(&self, path: &Path) -> io::Result<Self> {
        match Self::read_at(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(self.clone()),
            result => result,
        }
    }

    /// 从磁盘读取一份可用于合并的配置，保留语法和访问错误。
    fn read_at(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        toml::from_str::<document::Document>(&text)
            .map(document::Document::into_config)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// 读取 TOML 设置，首次使用时创建默认配置。
    pub fn load() -> Config {
        path().map_or_else(Config::default, Self::load_at).with_installed_plugins()
    }

    /// 仅在文件不存在时写入默认值。语法错误或其他读取失败时保留原文件。
    fn load_at(path: &Path) -> Config {
        match fs::read_to_string(path) {
            Ok(text) => Config::from_text(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let config = Config::default();
                let _ = config.write(path, fs::OpenOptions::new().write(true).create_new(true));
                config
            }
            Err(_) => Config::default(),
        }
    }

    /// 在进入输入回调之前发现本地插件，再按生效能力重建统一绑定表。
    pub(crate) fn with_installed_plugins(mut self) -> Self {
        crate::plugin_package::cleanup_pending();
        self.plugins.refresh();
        self.finish()
    }

    /// 写完新配置后原子替换旧文件，保存失败时保留原配置。
    pub fn save(&self) -> io::Result<PathBuf> {
        let path = path().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA"))?;
        replace_config(path, self.to_text().as_bytes())?;
        Ok(path.to_path_buf())
    }

    /// 在写入设置前确保其目录已存在。
    fn write(&self, path: &Path, options: &fs::OpenOptions) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        options.open(path)?.write_all(self.to_text().as_bytes())
    }
}

/// 在目标目录内写入临时文件，再用同卷重命名原子发布配置。
fn replace_config(path: &Path, data: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;

    // 进程号和序号区分并发保存。独占创建也能避开上次异常退出遗留的文件。
    let (temp, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("{FILE}.{}.{id}.tmp", std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };

    // 同步完成后先关闭句柄，再替换。任何失败分支只尝试清理自己的临时文件。
    let written = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// 当前用户的配置路径。APPDATA 不可用时，调用方可在内存中使用默认设置。
fn path() -> Option<&'static Path> {
    static P: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = P.get() {
        return Some(path.as_path());
    }
    let app_data = std::env::var_os("APPDATA").filter(|value| !value.is_empty())?;
    Some(P.get_or_init(|| PathBuf::from(app_data).join("KeyHelm").join(FILE)).as_path())
}

/// 给设置窗口显示展开后的路径，必要时显示配置文件的标准位置。
pub fn path_label() -> std::borrow::Cow<'static, str> {
    path().map(Path::to_string_lossy).unwrap_or_else(|| r"%APPDATA%\KeyHelm\KeyHelm.toml".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    #[test]
    fn scoped_maps_round_trip_without_changing_global_maps() {
        let cfg = Config::from_text(r#"
[[map]]
trigger = "ctrl+j"
action = "left"

[[map]]
class = "CabinetWClass"
trigger = "ctrl+j"
action = "down"

[[map]]
action = "right"
exe = "C:/Tools/My Editor.exe"
class = "Editor Widget [文档]"
trigger = "ctrl+j"
"#);
        assert!(cfg.errors.is_empty(), "{:?}", cfg.errors);
        assert_eq!(cfg.maps, [("ctrl+j".into(), "left".into())]);
        assert_eq!(cfg.scoped_maps.len(), 2);
        assert_eq!(cfg.scoped_maps[0].0.class(), "CabinetWClass");
        assert_eq!(cfg.scoped_maps[1].0.exe(), r"C:\Tools\My Editor.exe");
        let reloaded = Config::from_text(&cfg.to_text());
        assert_eq!(reloaded.maps, cfg.maps);
        assert_eq!(reloaded.scoped_maps, cfg.scoped_maps);
        assert_eq!(reloaded.table, cfg.table);
    }

    #[test]
    fn scoped_maps_without_an_application_or_class_never_become_global() {
        let cfg = Config::from_text("[[map]]\nexe = \"\"\ntrigger = \"ctrl+j\"\naction = \"right\"");
        assert!(cfg.maps.is_empty());
        assert!(cfg.scoped_maps.is_empty());
        assert!(cfg.table.maps.is_empty());
        assert_eq!(cfg.errors.len(), 1);
        assert!(cfg.errors[0].contains("[[map]] 1"));
    }

    #[test]
    fn scoped_command_references_follow_renames_and_block_removal() {
        let mut cfg = Config::from_text(r#"
[command."user.notes"]
program = "notepad.exe"

[[map]]
exe = "Explorer.exe"
trigger = "ctrl+j"
action = "{command:user.notes}"
"#);
        assert!(cfg.remove_user_command("user.notes").is_err());
        let notes = cfg.user_command("user.notes").unwrap().clone();
        cfg.save_user_command(Some("user.notes"), "user.editor", notes, Vec::new()).unwrap();
        assert_eq!(cfg.scoped_maps[0].2, "{command:user.editor}");
        let saved = Config::from_text(&cfg.to_text());
        assert_eq!(saved.scoped_maps[0].2, "{command:user.editor}");
    }

    /// 在临时目录验证配置写入，测试结束后清理文件。
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("keyhelm-config-{}-{stamp}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn save_creates_then_replaces_config_without_leaving_temps() {
        let dir = TestDir::new();
        let path = dir.0.join("private").join(FILE);
        let initial = Config::default().to_text();
        let revised = Config::from_text("[ui]\ntheme = \"dark\"\n").to_text();
        replace_config(&path, initial.as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);
        replace_config(&path, revised.as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), revised);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn save_failure_preserves_the_old_config_and_cleans_its_temp() {
        let dir = TestDir::new();
        let path = dir.0.join(FILE);
        let initial = b"[ui]\ntheme = \"dark\"\n";
        fs::write(&path, initial).unwrap();
        // 模拟另一个程序持有配置，允许读取和写入，但拒绝删除或重命名。
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&path)
            .unwrap();
        assert!(replace_config(&path, b"new config").is_err());
        assert_eq!(fs::read(&path).unwrap(), initial);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        drop(lock);
        replace_config(&path, b"new config").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new config");
    }

    fn parse_action(s: &str) -> Result<Vec<crate::keys::Step>, String> {
        keys::parse_action(s, false)
    }

    #[test]
    fn alpha_percent_survive_the_round_trip() {
        for p in [0, 1, 25, 50, 93, 99, 100] {
            assert_eq!(percent(from_percent(p)) as i32, p, "{p}%");
        }
    }

    #[test]
    fn default_maps_are_all_valid() {
        let c = Config::default();
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert_eq!(c.maps.len(), DEFAULT_MAPS.len());
        assert_eq!(c.table.maps.len(), DEFAULT_MAPS.len());
        // space.ahk 里的几条
        let find = |trig: &str| {
            let chord = keys::parse_chord(trig, c.leader, false).unwrap();
            c.table.maps.iter().find_map(|m| match &m.target {
                crate::plugins::remap::Target::Steps(steps) if m.chord == chord => Some(steps.clone()),
                _ => None,
            })
        };
        assert_eq!(find("space+h").unwrap(), parse_action("left").unwrap());
        assert_eq!(find("space+shift+o").unwrap(), parse_action("home enter up").unwrap());
        assert_eq!(find("space+d*2").unwrap(), parse_action("home shift+end shift+right delete").unwrap());
        assert_eq!(find("space+ctrl").unwrap(), parse_action("ctrl+space").unwrap());
        assert_eq!(find("alt+space").unwrap(), parse_action("alt+space").unwrap());
    }

    #[test]
    fn text_round_trips() {
        let a = Config::default();
        let b = Config::from_text(&a.to_text());
        assert_eq!(a, b);
        let mut c = a.clone();
        c.lang = "en".to_string();
        c.theme = Theme::Dark;
        c.trigger = 0x87;
        c.move_key = 0xA5;
        c.launcher = keys::parse_launcher_shortcut("rctrl+space", true).unwrap();
        c.leader = None;
        c.leader_wait = 60;
        c.speed = 150;
        c.mask = [20, 30, 40, 128];
        c.font = "Consolas".to_string();
        c.font_px = 14;
        c.pad = 7;
        c.radius = 0;
        c.pill = [200, 10, 10, 255];
        c.ink = [1, 2, 3, 255];
        c.tile = [9, 8, 7];
        let command = UserCommand::from_fields(
            "powershell.exe", r#"-File "D:\My Scripts\English.ps1" "value=1>0""#, true,
        ).unwrap();
        c.save_user_command(None, "user.script", command, Vec::new()).unwrap();
        c.maps = vec![
            ("ctrl+j".into(), "{mouse:wheel:2}".into()),
            ("capslock".into(), "esc".into()),
            ("esc*2 [pass]".into(), "{command:user.script}".into()),
            ("lwin+c".into(), "alt+f4".into()),
            ("rwin+c".into(), "right".into()),
        ];
        c = c.finish();
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        let d = Config::from_text(&c.to_text());
        assert_eq!(c, d);
    }

    #[test]
    fn user_commands_and_plugin_aliases_round_trip() {
        let args = r#"-NoProfile -NonInteractive -File "D:\自动 操作\say}.PS1" -Name "中文 名" "" "a""b""#;
        let mut cmd = UserCommand::from_fields("powershell.exe", args, true).unwrap();
        cmd.display_name = "执行任务".into();
        assert_eq!(cmd.fields(), ("powershell.exe", args.into()));
        let mut cfg = Config::from_text(r#"
map = []

[plugins]
screen_search = false

[command."user.say"]
name = "执行任务"
program = "powershell.exe"
args = ["-NoProfile", "-NonInteractive", "-File", 'D:\自动 操作\say}.PS1', "-Name", "中文 名", "", 'a"b']
"#);
        assert_eq!(cfg.user_command("user.say"), Some(&cmd));
        cfg.save_user_command(Some("user.say"), "user.say", cmd.clone(), vec!["任务 脚本".into(), "Say".into(), "say".into()]).unwrap();
        cfg.set_command_aliases("screen_search/grid", vec!["九宫格".into()]).unwrap();
        cfg.maps.push(("ctrl+j".into(), "{command:user.say}".into()));
        let mut cfg = cfg.finish();
        assert_eq!(cfg.command_aliases("user.say"), ["任务 脚本", "Say"]);
        assert!(cfg.to_text().contains("name = \"执行任务\"\n"));
        assert!(cfg.remove_user_command("user.say").is_err());
        assert_eq!(Config::from_text(&cfg.to_text()), cfg);
        assert_eq!(cfg.user_command("user.say"), Some(&cmd));
        assert!(cfg.table.maps.iter().any(|mapping| mapping.command_id() == Some("user.say")));
        assert!(cfg.remove_user_command("screen_search/grid").is_err());
        cfg.maps.clear();
        cfg.remove_user_command("user.say").unwrap();
        assert!(cfg.user_command("user.say").is_none());
        assert!(cfg.command_aliases("user.say").is_empty());
    }

    #[test]
    fn renaming_a_user_command_rewrites_exact_shortcut_references() {
        let mut cfg = Config::from_text(r#"
[command."user.old"]
program = "notepad.exe"
aliases = ["笔记"]

[command."user.other"]
program = "calc.exe"

[[map]]
trigger = "f7"
action = "{command:user.old}"

[[map]]
trigger = "leader+j*2 [pass]"
action = "{command:user.old}"

[[map]]
trigger = "f8"
action = "{command:user.other}"
"#);
        let command = cfg.user_command("user.old").unwrap().clone();
        let before = cfg.clone();
        assert!(cfg.save_user_command(Some("user.old"), "user.other", command.clone(), vec![]).is_err());
        assert!(cfg.save_user_command(Some("user.old"), "user.notes", command.clone(), vec!["a,b".into()]).is_err());
        assert_eq!(cfg, before);

        cfg.save_user_command(Some("user.old"), "user.notes", command.clone(), vec!["笔记".into()]).unwrap();
        let cfg = cfg.finish();
        assert_eq!(cfg.maps, [
            ("f7".into(), "{command:user.notes}".into()),
            ("leader+j*2 [pass]".into(), "{command:user.notes}".into()),
            ("f8".into(), "{command:user.other}".into()),
        ]);
        assert_eq!(cfg.table.maps.iter().filter(|mapping| mapping.command_id() == Some("user.notes")).count(), 2);
        assert!(cfg.user_command("user.old").is_none());
        assert!(cfg.command_aliases("user.old").is_empty());
        assert_eq!(cfg.user_command("user.notes"), Some(&command));
        assert_eq!(cfg.command_aliases("user.notes"), ["笔记"]);
        assert_eq!(cfg, Config::from_text(&cfg.to_text()));
    }

    #[test]
    fn malformed_toml_is_reported_and_never_rewritten_by_loading() {
        let dir = TestDir::new();
        let path = dir.0.join(FILE);
        let malformed = "[ui]\ntheme = \"dark\n";
        fs::write(&path, malformed).unwrap();

        let config = Config::load_at(&path).with_installed_plugins();
        assert_eq!(config.theme, Theme::Light);
        assert_eq!(config.errors.len(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
    }

    #[test]
    fn omitted_shortcuts_keep_defaults_and_explicit_empty_shortcuts_round_trip() {
        assert_eq!(Config::from_text("").maps, Config::default_maps());
        let config = Config::from_text("map = []");
        assert!(config.maps.is_empty());
        assert_eq!(Config::from_text(&config.to_text()), config);
    }

    #[test]
    fn plugin_settings_round_trip_with_literal_ids_and_unicode() {
        let config = Config::from_text(r#"
[plugins]
"example.demo" = false

[plugin."example.demo"]
name = "  文档 \"标题\"  "
enabled = true
limit = 42
"#);
        assert!(config.errors.is_empty());
        assert!(!config.plugins.requested("example.demo"));
        let values = &config.plugin_values["example.demo"];
        assert_eq!(values["name"], "  文档 \"标题\"  ");
        assert_eq!(values["enabled"], "true");
        assert_eq!(values["limit"], "42");
        assert_eq!(Config::from_text(&config.to_text()), config);
    }

    /// 固定清单独立于插件状态，序列化保留顺序和 Unicode 路径。
    #[test]
    fn home_preferences_round_trip_even_when_a_provider_is_disabled_or_absent() {
        let config = Config::from_text(r#"
[plugins]
pinned_apps = false
[launcher_home]
order = ["fixture.recent", "pinned_apps", "fixture.recent", "invalid"]
hidden = ["pinned_apps", 3, "fixture.bookmarks"]
"#);
        assert_eq!(config.home.order, ["fixture.recent", "pinned_apps"]);
        assert_eq!(config.home.hidden.into_iter().collect::<Vec<_>>(), ["fixture.bookmarks", "pinned_apps"]);
        let original = Config::from_text(r#"
[plugins]
pinned_apps = false
[launcher_home]
order = ["fixture.recent", "pinned_apps"]
hidden = ["pinned_apps", "fixture.bookmarks"]
"#);
        let mut loaded = Config::from_text(&original.to_text());
        assert_eq!(loaded.home, original.home);
        assert!(loaded.home_sections().is_empty());
        loaded.plugins.set_enabled("pinned_apps", true);
        let section = &loaded.home_sections()[0];
        assert_eq!(section.id, "pinned_apps");
        assert!(!section.visible);
        loaded.set_home_section_visible("pinned_apps", true);
        assert!(loaded.home_sections()[0].visible);
    }

    #[test]
    fn home_sections_use_pins_then_ids_as_the_default_order() {
        let mut sections = ["fixture.z", "pinned_apps", "fixture.a"].map(|id| HomeSection {
            id, title: "", visible: true,
        });
        let mut prefs = HomePreferences::default();
        prefs.sort_sections(&mut sections);
        assert_eq!(sections.each_ref().map(|section| section.id), ["pinned_apps", "fixture.a", "fixture.z"]);
        prefs.order = vec!["fixture.z".into(), "fixture.missing".into()];
        prefs.sort_sections(&mut sections);
        assert_eq!(sections.each_ref().map(|section| section.id), ["fixture.z", "pinned_apps", "fixture.a"]);
    }

    #[test]
    fn pinned_apps_round_trip_while_disabled() {
        let config = Config::from_text(r#"
[plugins]
pinned_apps = false

[[pinned_apps]]
path = 'C:\工具\编辑器.EXE'

[[pinned_apps]]
name = '便携终端'
path = 'D:\Tools\Windows Terminal.lnk'

[[pinned_apps]]
path = 'D:\工作\资料'

[[pinned_apps]]
path = 'D:\工作\会议.md'

[[pinned_apps]]
path = 'D:\Tools\backup.ps1'
"#);
        assert!(config.errors.is_empty());
        assert!(!config.plugins.requested("pinned_apps"));
        assert_eq!(config.pinned_apps[0].name, "编辑器");
        assert_eq!(config.pinned_apps[1].name, "便携终端");
        assert_eq!(config.pinned_apps[2].name, "资料");
        assert_eq!(config.pinned_apps[3].name, "会议.md");
        assert_eq!(config.pinned_apps[4].name, "backup.ps1");
        assert_eq!(Config::from_text(&config.to_text()), config);
    }

    /// 单个无效条目和等价路径不会丢掉其他固定项或常规设置。
    #[test]
    fn pinned_apps_skip_invalid_and_duplicate_entries() {
        let config = Config::from_text(r#"
pinned_apps = [
    { name = 'Notes', path = 'C:\Apps\Notes.exe' },
    42,
    { name = 7, path = 'C:\Apps\Calc.exe' },
    { path = 'relative.exe' },
    { path = 'c:/apps/notes.EXE' },
    { path = 'D:\Apps\Editor.exe' },
]
[ui]
theme = 'dark'
"#);
        assert_eq!(config.theme, Theme::Dark);
        assert_eq!(config.pinned_apps.iter().map(|app| app.name.as_str()).collect::<Vec<_>>(), ["Notes", "Editor"]);
        let config = Config::from_text("pinned_apps = 42\n[ui]\ntheme = 'dark'");
        assert!(config.pinned_apps.is_empty());
        assert_eq!(config.theme, Theme::Dark);
    }

    /// 清单达到上限时仍可取消固定，随后可以追加另一项。
    #[test]
    fn pinned_apps_limit_allows_removing_existing_entries() {
        let mut config = Config::default();
        for index in 0..MAX_PINS {
            let app = PinnedApp::new("", format!(r"C:\Tools\app{index}.exe").into()).unwrap();
            assert!(config.add_pinned_app(app));
        }
        let extra = PinnedApp::new("", PathBuf::from(r"C:\Tools\extra.exe")).unwrap();
        assert!(!config.add_pinned_app(extra.clone()));
        let first = Path::new(r"c:\tools\app0.EXE");
        assert!(config.remove_pinned_app(first));
        assert!(!config.remove_pinned_app(first));
        assert!(config.add_pinned_app(extra));
        assert_eq!(config.pinned_apps[0].name, "app1");
        assert_eq!(config.pinned_apps.last().unwrap().name, "extra");
    }

    /// 切换固定项时使用磁盘上的其他设置，语法错误时保留原文并报错。
    #[test]
    fn pinned_apps_changes_refuse_malformed_config() {
        let dir = TestDir::new();
        let path = dir.0.join(FILE);
        let config = Config::default();
        assert_eq!(config.read_for_pin_change_at(&path).unwrap(), config);
        fs::write(&path, "[ui]\ntheme = 'dark'").unwrap();
        assert_eq!(config.read_for_pin_change_at(&path).unwrap().theme, Theme::Dark);
        let malformed = "[ui]\ntheme = 'dark";
        fs::write(&path, malformed).unwrap();
        let error = config.read_for_pin_change_at(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
    }

    #[test]
    fn theme_defaults_to_light_and_rejects_unknown_values() {
        assert_eq!(Config::default().theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\nlang = \"en\"").theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\ntheme = \"DARK\"").theme, Theme::Dark);
        assert_eq!(Config::from_text("[ui]\ntheme = \"light\"").theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\ntheme = \"sepia\"").theme, Theme::Light);
        assert!(Config::default().to_text().contains("theme = \"light\"\n"));
        assert!(Config::from_text("[ui]\ntheme = \"dark\"").to_text().contains("theme = \"dark\"\n"));
    }

    #[test]
    fn launcher_defaults_when_missing_and_can_be_disabled() {
        assert_eq!(Config::from_text("[keys]\nleader = \"space\"").launcher, Config::default().launcher);
        let disabled = Config::from_text("[keys]\nlauncher = \"none\"");
        assert!(disabled.launcher.is_none());
        assert!(Config::from_text(&disabled.to_text()).launcher.is_none());
    }

    #[test]
    fn plugins_default_to_enabled_and_round_trip_the_switch() {
        let app_search = "app_search";
        let old = Config::from_text("[keys]\nlauncher = \"ctrl+space\"");
        assert!(old.plugins.requested(app_search));
        let off = Config::from_text("[plugins]\napp_search = false\nother = false");
        assert!(!off.plugins.requested(app_search));
        assert_eq!(Config::from_text(&off.to_text()).plugins, off.plugins);
        let on = Config::from_text("[plugins]\napp_search = true");
        assert!(on.plugins.requested(app_search));
    }

    #[test]
    fn disabling_screen_labels_preserves_both_mode_bindings() {
        let text = r#"
[[map]]
trigger = "ctrl+g"
action = "{command:screen_search/grid}"
[[map]]
trigger = "ctrl+h"
action = "{command:screen_search/open}"
[[map]]
trigger = "leader+j"
action = "down"
[[map]]
trigger = "f8"
action = "{command:screen_search/grid}"
"#;
        let default = Config::from_text(text);
        assert!(default.plugins.mode_enabled(keys::Builtin::Grid));
        assert_eq!(default.table.maps.len(), 4);
        let disabled = Config::from_text(&format!("[plugins]\nscreen_search = false\n{text}"));
        assert!(!disabled.plugins.mode_enabled(keys::Builtin::Grid));
        assert_eq!(disabled.maps, default.maps);
        assert_eq!(disabled.table.maps.len(), 1);
        assert!(disabled.table.maps.iter().all(|map| map.builtin().is_none()));
        let saved = Config::from_text(&disabled.to_text());
        assert_eq!(saved.plugins, disabled.plugins);
        assert_eq!(saved.maps, default.maps);
        // 九宫格命令随插件停用，从已经打开的统一入口移除。
        assert!(default.plugins.search_changed(&saved.plugins));
    }

    #[test]
    fn ordinary_command_binding_works_without_advanced_remapping() {
        let input = r#"
[plugins]
remap = false
[[map]]
trigger = "f8"
action = "{command:screen_search/grid}"
[[map]]
trigger = "f9"
action = "left"
"#;
        let config = Config::from_text(input);
        assert!(!config.plugins.remap_enabled());
        assert_eq!(config.table.maps.len(), 1);
        assert_eq!(config.table.maps[0].builtin(), Some(keys::Builtin::Grid));
    }

    #[test]
    fn bad_values_fall_back_and_bad_maps_are_reported() {
        let c = Config::from_text(r##"
[keys]
trigger = "nope"
move = "nope"
leader = "none"
leader_wait = 9999

[mouse]
speed = 100

[style]
size = 9999
mask = "#zz"
tile = "#1a2b3c"
label_alpha = 300

[[map]]
trigger = "space+nope"
action = "left"
[[map]]
trigger = "ctrl+k"
action = "nope"
[[map]]
trigger = "ctrl+j"
action = "left"
"##);
        assert_eq!(c.trigger, 0x5C);
        assert_eq!(c.move_key, 0x5C);
        assert_eq!(c.tile, [0x1A, 0x2B, 0x3C]);
        assert_eq!(c.leader, None);
        assert_eq!(c.leader_wait, 500);
        assert_eq!(c.speed, 100);
        assert_eq!(c.font_px, 48);
        assert_eq!(c.mask, [0, 0, 0, 64]);
        assert_eq!(c.pill[3], 255);
        // 没有 leader 了, space 只当普通键: space+nope 的键名不认识, 照样报错. 原文三条都留着
        assert_eq!(c.maps.len(), 3);
        assert_eq!(c.table.maps.len(), 1, "{:?}", c.table.maps);
        assert_eq!(c.table.maps[0].chord, keys::parse_chord("ctrl+j", None, false).unwrap());
        assert_eq!(c.errors.len(), 2, "{:?}", c.errors);
        assert!(c.errors.iter().all(|e| e.contains("nope")), "{:?}", c.errors);
    }
}
