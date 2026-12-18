//! 宿主按一次物理按键记录屏幕搜索和鼠标移动层的归属。

use crate::{config::Config, input::KeyEvent, keys::Builtin};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) struct Roles {
    pub screen: bool,
    pub mouse: bool,
}

/// 只保存配置中已启用的入口。两项允许指向同一个键。
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Bindings {
    pub screen: Option<u16>,
    pub mouse: Option<u16>,
}

impl Bindings {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            screen: cfg
                .plugins
                .mode_enabled(Builtin::Hints)
                .then_some(cfg.trigger),
            mouse: cfg.plugins.mouse_enabled().then_some(cfg.move_key),
        }
    }

    fn roles(self, key: u16) -> Roles {
        Roles {
            screen: self.screen == Some(key),
            mouse: self.mouse == Some(key),
        }
    }

    /// 判断新的按键应该交给哪个插件处理。
    pub fn contains(self, key: u16) -> bool {
        self.roles(key) != Roles::default()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Press {
    pub key: KeyEvent,
    pub roles: Roles,
    pub other: bool,
    /// 为放行组合键，已经将这个键的补发按下加入队列。
    pub injected: bool,
}

/// 最多有两个被宿主接管的入口键，同时按下或共用都走同一套规则。
pub(crate) struct ActivationKeys {
    pub bindings: Bindings,
    presses: [Option<Press>; 2],
}

impl ActivationKeys {
    pub fn new(cfg: &Config) -> Self {
        Self {
            bindings: Bindings::from_config(cfg),
            presses: [None; 2],
        }
    }

    /// 只撤销已失效的角色。已按住的键不会接管新启用的角色。
    pub fn reconfigure(&mut self, next: Bindings) -> [Option<Press>; 2] {
        self.bindings = next;
        let mut retired = [None; 2];
        for (slot, removed) in self.presses.iter_mut().zip(&mut retired) {
            let Some(press) = slot else { continue };
            let next = next.roles(press.key.vk);
            let remaining = Roles {
                screen: press.roles.screen && next.screen,
                mouse: press.roles.mouse && next.mouse,
            };
            if remaining == Roles::default() {
                *removed = slot.take();
            } else if remaining != press.roles {
                press.roles = remaining;
                // 当前手势保持原意，松开不转换成另一个单按动作。
                press.other = true;
            }
        }
        retired
    }

    /// 保留初次按下的原始扫描码，用于恢复系统组合键。
    pub fn begin(&mut self, key: KeyEvent) {
        let roles = self.bindings.roles(key.vk);
        if let Some(slot) = self.presses.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Press {
                key,
                roles,
                other: false,
                injected: false,
            });
        }
    }

    /// 记录入口键按住期间是否还按过别的键。
    pub fn note_press(&mut self, key: u16) {
        for press in self.presses.iter_mut().flatten() {
            press.other |= press.key.vk != key;
        }
    }

    pub fn owns(&self, key: u16) -> bool {
        self.presses.iter().flatten().any(|press| press.key.vk == key)
    }

    pub fn finish(&mut self, key: u16) -> Option<Press> {
        self.presses
            .iter_mut()
            .find(|slot| slot.is_some_and(|press| press.key.vk == key))?
            .take()
    }

    pub fn any_held(&self) -> bool {
        self.presses.iter().any(Option::is_some)
    }

    pub fn mouse_held(&self) -> bool {
        self.presses.iter().flatten().any(|press| press.roles.mouse)
    }

    pub fn mouse_key(&self) -> Option<u16> {
        self.presses
            .iter()
            .flatten()
            .find(|press| press.roles.mouse)
            .map(|press| press.key.vk)
    }

    pub fn screen_key(&self) -> Option<u16> {
        self.presses
            .iter()
            .flatten()
            .find(|press| press.roles.screen)
            .map(|press| press.key.vk)
    }

    /// 只有首次按下需要补发。发送队列拒绝时保留原状态。
    pub fn replay(&mut self, vk: u16, queue: impl FnOnce(KeyEvent) -> bool) -> bool {
        self.presses
            .iter_mut()
            .flatten()
            .find(|press| press.key.vk == vk && !press.injected)
            .is_some_and(|press| {
                press.injected = queue(press.key);
                press.injected
            })
    }
}
