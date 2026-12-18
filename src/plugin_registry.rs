//! 找出官方插件的能力，并将已安装状态与用户偏好分开。

#[cfg(test)]
#[path = "plugins/app_search/src/engine.rs"]
mod app_search;
#[path = "plugins/screen_search/grid_host.rs"]
pub(crate) mod grid;
#[path = "plugins/mouse/host.rs"]
pub(crate) mod mouse;
#[path = "plugins/remap/host.rs"]
pub(crate) mod remap;
#[path = "plugins/screen_search/host.rs"]
pub(crate) mod screen_search;

#[cfg(test)]
pub(crate) use app_search::test_shell_app_name;

use crate::keys::Builtin;
use crate::plugin_definition::{Command, Definition};
use crate::search::{self, SearchSession, SearchWake};

pub(crate) struct OfficialPlugin {
    pub id: &'static str,
}

pub(crate) const OFFICIAL: &[OfficialPlugin] = &[
    OfficialPlugin { id: "app_search" },
    OfficialPlugin { id: "screen_search" },
    OfficialPlugin { id: "mouse" },
    OfficialPlugin { id: "remap" },
];

/// 0.1.0 版 ZIP 只有身份字段，保留其加载与已有配置的匹配。
fn official_definition(id: &str) -> Option<Definition> {
    let bytes = match id {
        "app_search" => include_bytes!("plugins/app_search/manifest.ini").as_slice(),
        "screen_search" => include_bytes!("plugins/screen_search/manifest.ini").as_slice(),
        "mouse" => include_bytes!("plugins/mouse/manifest.ini").as_slice(),
        "remap" => include_bytes!("plugins/remap/manifest.ini").as_slice(),
        _ => return None,
    };
    crate::plugin_definition::parse(bytes).ok()
}

fn supplement_legacy_definition(definition: &mut Definition) {
    if definition.version != "0.1.0" || !definition.settings.is_empty() || !definition.commands.is_empty() { return; }
    let Some(official) = official_definition(&definition.id) else { return; };
    definition.settings = official.settings;
    // 旧屏幕标签 DLL 只有扫描入口，不能根据当前清单替它注册网格。
    definition.commands = official.commands.into_iter().filter(|command| definition.id != "screen_search" || command.key != "grid").collect();
    definition.name_zh = official.name_zh;
    definition.name_en = official.name_en;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginSettings {
    disabled: Vec<String>,
    active: Vec<String>,
    definitions: Vec<Definition>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            disabled: Vec::new(),
            // 纯逻辑回归测试模拟官方插件已安装，真实宿主必须发现外置包。
            active: if cfg!(test) { OFFICIAL.iter().map(|plugin| plugin.id.to_string()).collect() } else { Vec::new() },
            definitions: if cfg!(test) { OFFICIAL.iter().filter_map(|plugin| official_definition(plugin.id)).collect() } else { Vec::new() },
        }
    }
}

impl PluginSettings {
    /// 从用户目录发现已启用的插件，并在重建按键规则前完成 DLL 握手。
    pub fn refresh(&mut self) {
        let mut definitions = Vec::new();
        let mut active = Vec::new();
        for (slot, mut definition) in crate::plugin_host::definitions() {
            if self.requested(&definition.id) && crate::plugin_host::refresh(&definition.id, &slot) {
                let running = crate::plugin_host::loaded_slot(&definition.id).filter(|value| value != &slot);
                if let Some(running) = running {
                    if let Some(loaded) = crate::plugin_host::definition(&definition.id, &running) {
                        definition = loaded;
                        active.push(definition.id.clone());
                    }
                } else {
                    active.push(definition.id.clone());
                }
            }
            supplement_legacy_definition(&mut definition);
            definitions.push(definition);
        }
        self.definitions = definitions;
        self.active = active;
    }

    /// 更新用户偏好。未安装的插件也可保留原配置，实际生效由 `refresh` 决定。
    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        if !crate::plugin_definition::valid_id(id) { return; }
        match (self.disabled.binary_search_by(|key| key.as_str().cmp(id)), enabled) {
            (Ok(index), true) => { self.disabled.remove(index); }
            (Err(index), false) => self.disabled.insert(index, id.to_owned()),
            _ => {}
        }
    }

    pub fn requested(&self, id: &str) -> bool {
        self.disabled.binary_search_by(|key| key.as_str().cmp(id)).is_err()
    }

    pub fn active(&self, id: &str) -> bool {
        self.requested(id) && self.active.iter().any(|key| key == id)
    }

    pub fn disabled(&self) -> impl Iterator<Item = &str> { self.disabled.iter().map(String::as_str) }

    pub fn definitions(&self) -> &[Definition] { &self.definitions }

    pub fn definition(&self, id: &str) -> Option<&Definition> {
        self.definitions.iter().find(|definition| definition.id == id)
    }

    /// 菜单与搜索只枚举当前真正生效的命令。
    pub fn commands(&self) -> impl Iterator<Item = (&str, &Command)> {
        self.definitions.iter().filter(|definition| self.active(&definition.id)).flat_map(|definition| {
            definition.commands.iter().map(|command| (definition.id.as_str(), command))
        })
    }

    pub fn command(&self, id: &str, key: &str) -> Option<&Command> {
        if !self.active(id) { return None; }
        self.definition(id)?.commands.iter().find(|command| command.key == key)
    }

    pub fn mode_enabled(&self, mode: Builtin) -> bool {
        match mode {
            Builtin::Grid => self.command("screen_search", "grid").is_some(),
            Builtin::Hints => self.active("screen_search"),
        }
    }

    #[cfg(test)]
    pub(crate) fn use_legacy_screen_search(&mut self) {
        if let Some(definition) = self.definitions.iter_mut().find(|definition| definition.id == "screen_search") {
            definition.commands.retain(|command| command.key != "grid");
        }
    }

    pub fn mouse_enabled(&self) -> bool { self.active("mouse") }

    pub fn remap_enabled(&self) -> bool { self.active("remap") }

    pub fn search_changed(&self, next: &Self) -> bool {
        ["app_search", "screen_search"].iter().any(|id| self.active(id) != next.active(id))
            || !self.commands().eq(next.commands())
    }

    /// 窗口只为当前启用的搜索插件创建一次会话。
    pub fn open_search(&self, wake: SearchWake) -> Vec<Box<dyn SearchSession>> {
        if !self.active("app_search") { return Vec::new(); }
        let session = crate::plugin_host::module("app_search").and_then(|module| search::open_external(module, wake.clone()));
        #[cfg(test)]
        let session = session.or_else(|| app_search::start(wake));
        session.into_iter().collect()
    }
}
