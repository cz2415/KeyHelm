//! 设置文件位于 `%APPDATA%\KeyHelm\KeyHelm.ini`。
//! 格式是最普通的 ini, 手改也行; 改完在托盘菜单里点"重新加载配置".

use std::{collections::BTreeMap, fs};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use crate::keys;
use crate::plugins::{PluginSettings, OFFICIAL};
use crate::plugins::remap::Table;

const FILE: &str = "KeyHelm.ini";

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
    /// 各插件按 ID 隔离，卸载或升级时仍可恢复用户设置。
    plugin_values: BTreeMap<String, BTreeMap<String, String>>,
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
    /// 解析好的映射.
    pub table: Arc<Table>,
    /// 解析不了的映射和原因.
    pub errors: Vec<String>,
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
            plugin_values: BTreeMap::new(),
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
            table: Arc::default(),
            errors: Vec::new(),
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
    }

    /// 把映射解析好, 解析不了的记到 `errors` 里 (原因用界面语言写).
    pub fn finish(mut self) -> Config {
        let (mut table, mut errors) = Table::build(&self.maps, self.leader, self.is_en());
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
        self.errors = errors;
        self
    }

    /// 换映射的"恢复默认"用.
    pub fn default_maps() -> Vec<(String, String)> {
        DEFAULT_MAPS.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    /// 快捷键页与运行时使用相同的资格判断，停用只撤下规则。
    pub(crate) fn mapping_available(&self, mapping: &crate::plugins::remap::Mapping) -> bool {
        mapping.builtin().is_none_or(|mode| self.plugins.mode_enabled(mode))
            && mapping.plugin_command().is_none_or(|command| self.plugins.command(&command.plugin, &command.key).is_some())
            && (self.plugins.remap_enabled() || mapping.is_command_binding())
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

    pub fn from_text(text: &str) -> Config {
        let mut c = Config::default();
        let mut maps: Vec<(usize, (String, String))> = Vec::new();
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            let num = |v: &str, lo: i32, hi: i32| v.parse::<i32>().ok().map(|n| n.clamp(lo, hi));
            match (section.as_str(), k.as_str()) {
                ("plugins", id) => {
                    if v.eq_ignore_ascii_case("true") {
                        c.plugins.set_enabled(id, true);
                    } else if v.eq_ignore_ascii_case("false") {
                        c.plugins.set_enabled(id, false);
                    }
                }
                ("keys", "trigger") => {
                    if let Some(t) = keys::parse_key(v) {
                        c.trigger = t;
                    }
                }
                ("keys", "move") => {
                    if let Some(k) = keys::parse_key(v) {
                        c.move_key = k;
                    }
                }
                ("keys", "launcher") => {
                    if let Ok(chord) = keys::parse_launcher_shortcut(v, c.is_en()) {
                        c.launcher = chord;
                    }
                }
                ("keys", "leader") => {
                    if v.is_empty() || v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("off") {
                        c.leader = None;
                    } else if let Some(k) = keys::parse_key(v) {
                        c.leader = Some(k);
                    }
                }
                ("keys", "leader_wait") => {
                    if let Some(n) = num(v, 0, 500) {
                        c.leader_wait = n as u32;
                    }
                }
                ("mouse", "speed") => {
                    if let Some(s) = num(v, 10, 400) {
                        c.speed = s as u32;
                    }
                }
                ("style", "font") => {
                    if !v.is_empty() {
                        c.font = v.to_string();
                    }
                }
                ("style", "size") => {
                    if let Some(n) = num(v, 6, 48) {
                        c.font_px = n;
                    }
                }
                ("style", "pad") => {
                    if let Some(n) = num(v, 0, 24) {
                        c.pad = n;
                    }
                }
                ("style", "radius") => {
                    if let Some(n) = num(v, 0, 20) {
                        c.radius = n;
                    }
                }
                ("style", "mask") => {
                    if let Some(rgb) = parse_hex(v) {
                        c.mask[..3].copy_from_slice(&rgb);
                    }
                }
                ("style", "mask_alpha") => {
                    if let Some(a) = num(v, 0, 100) {
                        c.mask[3] = from_percent(a);
                    }
                }
                ("style", "label_bg") => {
                    if let Some(rgb) = parse_hex(v) {
                        c.pill[..3].copy_from_slice(&rgb);
                    }
                }
                ("style", "label_alpha") => {
                    if let Some(a) = num(v, 0, 100) {
                        c.pill[3] = from_percent(a);
                    }
                }
                ("style", "label_fg") => {
                    if let Some(rgb) = parse_hex(v) {
                        c.ink[..3].copy_from_slice(&rgb);
                    }
                }
                ("style", "tile") => {
                    if let Some(rgb) = parse_hex(v) {
                        c.tile = rgb;
                    }
                }
                ("ui", "lang") => {
                    if v.eq_ignore_ascii_case("en") {
                        c.lang = "en".to_string();
                    } else if v.eq_ignore_ascii_case("zh") {
                        c.lang = "zh".to_string();
                    }
                }
                ("ui", "theme") => {
                    if let Some(theme) = Theme::parse(v) {
                        c.theme = theme;
                    }
                }
                ("map", n) => {
                    if let (Ok(n), Some((trig, act))) = (n.parse::<usize>(), v.split_once('>')) {
                        maps.push((n, (trig.trim().to_string(), act.trim().to_string())));
                    }
                }
                (section, key) if section.starts_with("plugin.") => {
                    let id = &section[7..];
                    let value = v.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(v);
                    if crate::plugin_definition::valid_id(id) && crate::plugin_definition::valid_key(key)
                        && value.len() <= crate::plugin_definition::MAX_SETTING_VALUE && !value.chars().any(char::is_control) {
                        c.plugin_values.entry(id.into()).or_default().insert(key.into(), value.into());
                    }
                }
                _ => {}
            }
        }
        maps.sort_by_key(|(n, _)| *n);
        c.maps = maps.into_iter().map(|(_, m)| m).collect();
        c.finish()
    }

    pub fn is_en(&self) -> bool {
        self.lang == "en"
    }

    /// 写成设置文件. 注释用界面语言.
    pub fn to_text(&self) -> String {
        let t = |zh: &'static str, en: &'static str| keys::tr(self.is_en(), zh, en);
        let mut s = String::new();
        s.push_str(t(
            "; KeyHelm 的设置. 托盘图标右键 -> \"设置\" 可以用界面改; 手改之后右键 -> \"重新加载配置\".\n\n[ui]\n",
            "; KeyHelm settings. Tray icon, right click -> \"Settings\" edits them in a window; after editing by hand: right click -> \"Reload config\".\n\
             \n[ui]\n",
        ));
        s.push_str(&format!("lang = {}\n", if self.is_en() { "en" } else { "zh" }));
        s.push_str(t("; 界面主题: light (浅色) 或 dark (深色)\n", "; interface theme: light or dark\n"));
        s.push_str(&format!("theme = {}\n\n[keys]\n", self.theme.name()));
        s.push_str(t("; 触发键: 点一下贴标签, 再点一下退出\n", "; trigger key: tap to label the targets, tap again to leave\n"));
        s.push_str(&format!("trigger = {}\n", keys::key_name(self.trigger)));
        s.push_str(t(
            "; 移动键: 按住不放是移动层 (wasd 移动指针, q/e/x 点击, z/c 滚轮). 和触发键设成同一个键就两样都做;\n\
             ; 分开的话, 单点一下移动键还是它原来的功能 (右 Win 是开始菜单)\n",
            "; move key: hold it for the move layer (wasd moves the pointer, q/e/x click, z/c wheel). Same key as the trigger = it does both;\n\
             ; when they differ, a tap on the move key keeps its normal function (right Win opens Start)\n",
        ));
        s.push_str(&format!("move = {}\n", keys::key_name(self.move_key)));
        s.push_str(t("; 程序启动器快捷键，填 none 关闭。纯修饰键组合单独按下并全部松开时触发。\n",
            "; Application launcher shortcut, none to disable. Press and release modifier-only chords on their own.\n"));
        s.push_str(&format!("launcher = {}\n", self.launcher.as_ref().map(keys::chord_text).unwrap_or_else(|| "none".into())));
        s.push_str(t("; Leader 键 (快捷键前缀), 不用就写 none\n", "; leader key (shortcut prefix), none to turn it off\n"));
        s.push_str(&format!("leader = {}\n", self.leader.map(keys::key_name).unwrap_or_else(|| "none".to_string())));
        s.push_str(t(
            "; Leader 按住多少毫秒之后别的键才算快捷键. 打字快的话空格还没松开下一个字母就按下了, 会被当成快捷键,\n\
             ; 调到 40 到 80 就不会 (用快捷键时 leader 要按住这么久). 0 是立刻.\n",
            "; how many ms the leader must be held before other keys count as shortcuts. A fast typist hits the next letter before space\n\
             ; is up and it would count as a shortcut; 40 to 80 avoids that (hold the leader that long to use one). 0 = at once.\n",
        ));
        s.push_str(&format!("leader_wait = {}\n", self.leader_wait));
        s.push_str(t(
            "\n[plugins]\n; 应用于已安装插件，填 false 停用。\n",
            "\n[plugins]\n; Applies to installed plugins. Set false to disable.\n",
        ));
        for plugin in OFFICIAL {
            s.push_str(&format!("{} = {}\n", plugin.id, self.plugins.requested(plugin.id)));
        }
        for id in self.plugins.disabled().filter(|id| !OFFICIAL.iter().any(|plugin| plugin.id == *id)) {
            s.push_str(&format!("{id} = false\n"));
        }
        for (plugin, values) in &self.plugin_values {
            s.push_str(&format!("\n[plugin.{plugin}]\n"));
            for (key, value) in values {
                s.push_str(&format!("{key} = \"{value}\"\n"));
            }
        }
        s.push_str(&format!(
            "\n[mouse]\n{}\nspeed = {}\n\n[style]\n{}\n",
            t("; 按住移动键移动指针的速度, 100 是原速", "; cursor speed of the move layer, 100 = normal"),
            self.speed,
            t("; 遮罩: 进了模式之后盖在目标窗口上的一层半透明色", "; mask: a translucent layer over the target window while a mode is active")
        ));
        s.push_str(&format!("mask = {}\nmask_alpha = {}\n", hex([self.mask[0], self.mask[1], self.mask[2]]), percent(self.mask[3])));
        s.push_str(t("; 标签\n", "; labels\n"));
        s.push_str(&format!(
            "font = {}\nsize = {}\npad = {}\nradius = {}\nlabel_bg = {}\nlabel_alpha = {}\nlabel_fg = {}\n",
            self.font,
            self.font_px,
            self.pad,
            self.radius,
            hex([self.pill[0], self.pill[1], self.pill[2]]),
            percent(self.pill[3]),
            hex([self.ink[0], self.ink[1], self.ink[2]])
        ));
        s.push_str(&format!("{}\ntile = {}\n", t("; 文字格标签的底色 (编辑器、文档这类文本区切出来的格子), 透明度和标签一样", "; color of the text-cell labels (cells cut out of editors, documents, inputs), same opacity as the labels"), hex(self.tile)));
        s.push_str(t(
            "\n[map]\n\
             ; 快捷键: 触发 > 动作. 触发是 leader + 修饰键 + 主键 (leader+shift+o), 或者别的键 + leader (alt+leader),\n\
             ; 也可以不带 leader (ctrl+j); 连按两次写成 leader+d*2.\n\
             ; win/alt/ctrl/shift 匹配任一侧，lwin/rwin、lalt/ralt、lctrl/rctrl、lshift/rshift 指定一侧。\n\
             ; 动作是一串按键: Left / Ctrl+Space / Home Enter Up;\n\
             ; 鼠标: {mouse:left} {mouse:right} {mouse:middle} {mouse:double} {mouse:wheel:2} {mouse:hwheel:-1} {mouse:move:-20,0};\n\
             ; KeyHelm 自己的功能: {keyhelm:hints} 贴标签, {keyhelm:grid} 网格.\n\
             ; 运行外部程序: {run:程序 参数...}. 路径有空格就加双引号. 触发键末尾写 [pass] 可放行原键.\n",
            "\n[map]\n\
             ; shortcuts: trigger > action. A trigger is leader + modifiers + key (leader+shift+o), or other keys + leader (alt+leader),\n\
             ; or no leader at all (ctrl+j); leader+d*2 means two taps.\n\
             ; win/alt/ctrl/shift match either side. Use lwin/rwin, lalt/ralt, lctrl/rctrl, lshift/rshift for one side.\n\
             ; An action is a row of keys: Left / Ctrl+Space / Home Enter Up;\n\
             ; mouse: {mouse:left} {mouse:right} {mouse:middle} {mouse:double} {mouse:wheel:2} {mouse:hwheel:-1} {mouse:move:-20,0};\n\
             ; KeyHelm's own modes: {keyhelm:hints} labels, {keyhelm:grid} grid.\n\
             ; Run an external program with {run:program arguments...}. Quote paths with spaces. Add [pass] to forward the trigger key.\n",
        ));
        for (n, (trig, act)) in self.maps.iter().enumerate() {
            s.push_str(&format!("{} = {} > {}\n", n + 1, trig, act));
        }
        s
    }

    /// 读取已有设置，不创建配置文件。
    pub fn read_existing() -> Option<Config> {
        fs::read_to_string(path()?).ok().map(|text| Config::from_text(&text))
    }

    /// 读取设置；文件不存在时写入默认值，读取失败时保留原文件。
    pub fn load() -> Config {
        let Some(path) = path() else { return Config::default().with_installed_plugins() };
        let config = match fs::read_to_string(path) {
            Ok(text) => Config::from_text(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let c = Config::default();
                // 设置截图也会读取配置；首次写入时只创建空缺的文件。
                let _ = c.write(path, fs::OpenOptions::new().write(true).create_new(true));
                c
            }
            Err(_) => Config::default(),
        };
        config.with_installed_plugins()
    }

    /// 在进入输入回调之前发现本地插件，再按生效能力重建统一绑定表。
    pub(crate) fn with_installed_plugins(mut self) -> Self {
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
    path().map(Path::to_string_lossy).unwrap_or_else(|| r"%APPDATA%\KeyHelm\KeyHelm.ini".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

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
        let revised = Config::from_text("[ui]\ntheme = dark\n").to_text();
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
        let initial = b"[ui]\ntheme = dark\n";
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
        c.maps = vec![
            ("ctrl+j".into(), "{mouse:wheel:2}".into()),
            ("capslock".into(), "esc".into()),
            ("esc*2 [pass]".into(), r#"{run:powershell.exe -File "D:\My Scripts\English.ps1" "value=1>0"}"#.into()),
            ("lwin+c".into(), "alt+f4".into()),
            ("rwin+c".into(), "right".into()),
        ];
        c = c.finish();
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        let d = Config::from_text(&c.to_text());
        assert_eq!(c, d);
    }

    #[test]
    fn theme_defaults_to_light_and_rejects_unknown_values() {
        assert_eq!(Config::default().theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\nlang = en").theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\ntheme = DARK").theme, Theme::Dark);
        assert_eq!(Config::from_text("[ui]\ntheme = light").theme, Theme::Light);
        assert_eq!(Config::from_text("[ui]\ntheme = sepia").theme, Theme::Light);
        assert!(Config::default().to_text().contains("theme = light\n"));
        assert!(Config::from_text("[ui]\ntheme = dark").to_text().contains("theme = dark\n"));
    }

    #[test]
    fn launcher_defaults_for_existing_configs_and_can_be_disabled() {
        assert_eq!(Config::from_text("[keys]\nleader = space").launcher, Config::default().launcher);
        let disabled = Config::from_text("[keys]\nlauncher = none");
        assert!(disabled.launcher.is_none());
        assert!(Config::from_text(&disabled.to_text()).launcher.is_none());
    }

    #[test]
    fn plugins_default_to_enabled_and_round_trip_the_switch() {
        let app_search = OFFICIAL[0].id;
        let old = Config::from_text("[keys]\nlauncher = ctrl+space");
        assert!(old.plugins.requested(app_search));
        let off = Config::from_text("[PLUGINS]\nAPP_SEARCH = False\nother = false\napp_search = invalid");
        assert!(!off.plugins.requested(app_search));
        assert_eq!(Config::from_text(&off.to_text()).plugins, off.plugins);
        let on = Config::from_text("[plugins]\napp_search = false\napp_search = TRUE");
        assert!(on.plugins.requested(app_search));
    }

    #[test]
    fn disabling_screen_labels_preserves_both_mode_bindings() {
        let text = "[map]\n1 = ctrl+g > {keyhelm:grid}\n2 = ctrl+h > {keyhelm:hints}\n3 = leader+j > down\n4 = f8 > {plugin:grid/open}";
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
        let input = "[plugins]\nremap = false\n[map]\n1 = f8 > {keyhelm:grid}\n2 = f9 > left\n";
        let config = Config::from_text(input);
        assert!(!config.plugins.remap_enabled());
        assert_eq!(config.table.maps.len(), 1);
        assert_eq!(config.table.maps[0].builtin(), Some(keys::Builtin::Grid));
    }

    #[test]
    fn bad_values_fall_back_and_bad_maps_are_reported() {
        let c = Config::from_text(
            "[keys]\ntrigger = nope\nmove = nope\nleader = none\nleader_wait = 9999\n[mouse]\nspeed = abc\n[style]\nsize = 9999\nmask = #zz\ntile = #1a2b3c\nlabel_alpha = 300\n\
             [map]\n7 = ctrl+j > left\n2 = space+nope > left\n3 = ctrl+k > nope\n4 = ctrl+m\n",
        );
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
