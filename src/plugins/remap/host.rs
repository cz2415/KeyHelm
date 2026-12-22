//! 快捷键映射: leader 键 (默认 Space) 按着时按别的键, 发出一串预设的按键. 语义照 space.ahk:
//!
//! - leader 单独按 (按下到抬起之间没按别的键): 抬起时把它自己发出去
//! - leader 按着 + 有映射的键: 吞掉这个键, 发映射的动作; 按住不放会连发
//! - leader 按着 + 没映射的键: 那个键照常过去, leader 不发
//! - 别的键 + leader (比如 Alt+Space): leader 按下时就触发, leader 自己不再发
//! - 写成 `space+d*2` 的要连按两次 (400 ms 以内) 才触发, 单按一下什么都不发
//!
//! 按键映射的修饰键是包含关系, 要求得多的优先. 外部程序绑定精确匹配修饰键,
//! 只在一次物理按下 (或第二次点击) 时触发. 这个模块只做判断.

use std::{cmp::Reverse, ffi::c_void, path::Path, ptr, sync::Arc};
use keyhelm_plugin_api::remap as wire;

#[cfg(test)]
#[path = "src/engine.rs"]
mod plugin_engine;
use crate::keys::{self, Chord, Run, Step};

/// 前台窗口身份由宿主取得。路径不可读时，仍可单独按窗口类名匹配。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WindowIdentity<'a> {
    pub exe: Option<&'a str>,
    pub class: Option<&'a str>,
}

/// 至少包含一个约束。可用 EXE 文件名、完整路径和窗口类名进行字面匹配。
#[derive(Clone, Debug)]
pub struct ApplicationScope {
    exe: String,
    class: String,
    full_path: bool,
}

impl ApplicationScope {
    /// 校验设置界面和 INI 中的范围，空条件不得把规则升级成全局绑定。
    pub fn new(exe: &str, class: &str, en: bool) -> Result<Self, String> {
        let exe = exe.trim().replace('/', "\\");
        let class = class.trim();
        if exe.is_empty() && class.is_empty() {
            return Err(keys::tr(en, "请填写 EXE 或窗口 Class。", "Enter an EXE or a window class.").into());
        }
        if exe.chars().any(char::is_control) || class.chars().any(char::is_control) {
            return Err(keys::tr(en, "软件范围只能填写一行文字。", "Enter the application scope on one line.").into());
        }
        let full_path = Path::new(&exe).is_absolute();
        let file = executable_name(&exe);
        if exe.strip_prefix(r"\\?\").unwrap_or(&exe).contains(['*', '?', '"', '<', '>', '|'])
            || (!exe.is_empty() && (file.is_empty() || file.contains(':') || (!full_path && exe.contains('\\'))))
        {
            return Err(keys::tr(en, "请输入 EXE 文件名或绝对路径。", "Enter an EXE filename or absolute path.").into());
        }
        Ok(Self { exe, class: class.into(), full_path })
    }

    pub fn exe(&self) -> &str { &self.exe }

    pub fn class(&self) -> &str { &self.class }

    /// 同时指定 EXE 与 Class 最优先，完整路径优先于同名的文件名规则。
    fn priority(&self) -> (u8, bool) {
        let has_exe = !self.exe.is_empty();
        (2 * u8::from(has_exe) + u8::from(!self.class.is_empty()), self.full_path)
    }

    /// 只匹配可核实的条件。单独匹配 Class 不依赖进程查询成功。
    fn matches(&self, window: WindowIdentity<'_>) -> bool {
        (self.exe.is_empty() || window.exe.is_some_and(|exe| {
            if self.full_path {
                same_executable_path(&self.exe, exe)
            } else {
                same_selector(&self.exe, executable_name(exe))
            }
        })) && (self.class.is_empty() || window.class.is_some_and(|class| same_selector(&self.class, class)))
    }
}

impl PartialEq for ApplicationScope {
    fn eq(&self, other: &Self) -> bool {
        self.full_path == other.full_path && same_executable_path(&self.exe, &other.exe)
            && same_selector(&self.class, &other.class)
    }
}

impl Eq for ApplicationScope {}

/// 前台通常提供完整路径，裸文件名条件只比较路径的最后一段。
fn executable_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// 同一个绝对路径可能带 Win32 长路径前缀，匹配时按普通路径等价处理。
fn same_executable_path(left: &str, right: &str) -> bool {
    fn without_prefix(path: &str) -> (bool, &str) {
        let Some(path) = path.strip_prefix(r"\\?\") else {
            return (path.starts_with(r"\\"), path.strip_prefix(r"\\").unwrap_or(path));
        };
        if path.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\")) {
            (true, &path[4..])
        } else {
            (false, path)
        }
    }
    let (left_unc, left) = without_prefix(left);
    let (right_unc, right) = without_prefix(right);
    left_unc == right_unc && same_selector(left, right)
}

/// 常见的 ASCII 名称走无分配比较，含 Unicode 时沿用大小写折叠。
fn same_selector(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || ((!a.is_ascii() || !b.is_ascii())
        && a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub chord: Chord,
    pub target: Target,
    pub pass: bool,
    pub scope: Option<ApplicationScope>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Steps(Vec<Step>),
    Command(Arc<str>),
    Run(Arc<Run>),
    Plugin(Arc<crate::commands::PluginCommand>),
}

/// 将触发键末尾的放行选项拆开, 供解析和设置窗口共用.
pub fn split_pass(trigger: &str) -> (&str, bool) {
    const SUFFIX: &str = "[pass]";
    let trigger = trigger.trim_end();
    let at = trigger.len().saturating_sub(SUFFIX.len());
    if trigger.get(at..).is_some_and(|end| end.eq_ignore_ascii_case(SUFFIX)) {
        (trigger[..at].trim_end(), true)
    } else {
        (trigger, false)
    }
}

/// 单击和双击占用同一个第一按键。两条完全相同的物理规则由统一设置页拒绝。
pub(crate) fn same_trigger(a: Chord, b: Chord) -> bool {
    Chord { double: false, ..a } == Chord { double: false, ..b }
}

/// 启动器的修饰键手势与顺序无关，末尾的 Leader 需要换回它的实际键位。
pub(crate) fn launcher_conflicts(launcher: Chord, mut binding: Chord, leader: Option<u16>) -> bool {
    if binding.leader {
        if binding.key != 0 { return false; }
        let Some(key) = leader else { return false; };
        binding.leader = false;
        binding.key = key;
    }
    if keys::mod_bit(launcher.key).is_some() && keys::mod_bit(binding.key).is_some() {
        keys::launcher_mods(launcher) == keys::launcher_mods(binding)
    } else {
        same_trigger(launcher, binding)
    }
}

impl Mapping {
    /// 普通命令绑定由宿主执行。Leader、双击和注入动作由重映射插件提供。
    pub fn is_command_binding(&self) -> bool {
        (matches!(&self.target, Target::Steps(steps) if matches!(steps.as_slice(), [Step::Builtin(_)]))
            || matches!(self.target, Target::Command(_) | Target::Plugin(_)))
            && !self.chord.leader && !self.chord.double
    }

    /// 动作里有内置模式时使用第一个模式，沿用快捷键的原有优先级。
    pub fn builtin(&self) -> Option<keys::Builtin> {
        if let Target::Command(id) = &self.target { return crate::commands::mode_for_id(id); }
        if let Target::Plugin(command) = &self.target { return command.mode(); }
        let Target::Steps(steps) = &self.target else { return None };
        steps.iter().find_map(|step| match step {
            Step::Builtin(mode) => Some(*mode),
            _ => None,
        })
    }

    pub fn plugin_command(&self) -> Option<&crate::commands::PluginCommand> {
        match &self.target { Target::Plugin(command) => Some(command), _ => None }
    }

    /// 已迁移的绑定直接引用命令的完整标识。
    pub fn command_id(&self) -> Option<&str> {
        match &self.target { Target::Command(id) => Some(id), _ => None }
    }

    /// 解析一条完整映射. 设置窗口和配置加载走同一套校验.
    pub fn parse(trigger: &str, action: &str, leader: Option<u16>, en: bool) -> Result<Self, String> {
        let (trigger, pass) = split_pass(trigger);
        let chord = keys::parse_chord(trigger, leader, en)?;
        if let Some(id) = crate::commands::parse_binding(action) {
            if pass && !crate::commands::is_user_id(id) {
                return Err(keys::tr(en, "只有用户命令支持放行原键", "Only user commands can pass the original key through").into());
            }
            return Ok(Self { chord, target: Target::Command(Arc::from(id)), pass, scope: None });
        }
        if let Some(command) = crate::commands::PluginCommand::parse(action) {
            if pass { return Err(keys::tr(en, "插件命令不支持 [pass]", "Plugin commands do not support [pass]").into()); }
            return Ok(Self { chord, target: Target::Plugin(Arc::new(command)), pass, scope: None });
        }
        let target = match keys::parse_run(action, en)? {
            Some(run) => Target::Run(Arc::new(run)),
            None if pass => return Err(keys::tr(en, "[pass] 只用于 {run:...}", "[pass] requires a {run:...} action").to_string()),
            None => {
                let steps = keys::parse_action(action, en)?;
                if steps.is_empty() {
                    return Err(keys::tr(en, "动作是空的", "the action is empty").to_string());
                }
                Target::Steps(steps)
            }
        };
        Ok(Self { chord, target, pass, scope: None })
    }
}

/// 解析好的全部映射, 优先匹配修饰键多、限定左右侧更多的组合.
#[derive(Debug, Default, PartialEq)]
pub struct Table {
    pub maps: Vec<Mapping>,
}

impl Table {
    #[cfg(test)]
    pub fn build(maps: &[(String, String)], leader: Option<u16>, en: bool) -> (Table, Vec<String>) {
        Self::build_scoped(maps, &[], leader, en)
    }

    /// 全局和指定软件共用触发语法。历史全局配置中的完全重复项仍以最后一条为准。
    pub(crate) fn build_scoped(
        maps: &[(String, String)],
        scoped_maps: &[(ApplicationScope, String, String)],
        leader: Option<u16>,
        en: bool,
    ) -> (Table, Vec<String>) {
        let mut out: Vec<Mapping> = Vec::new();
        let mut errs = Vec::new();
        for (n, (trig, act)) in maps.iter().enumerate() {
            let built = Mapping::parse(trig, act, leader, en);
            match built {
                Ok(m) => match out.iter().position(|o| o.chord == m.chord) {
                    Some(i) => out[i] = m,
                    None => out.push(m),
                },
                Err(e) => errs.push(if en {
                    format!("entry {} \"{}\": {e}", n + 1, trig)
                } else {
                    format!("第 {} 条 “{}”: {e}", n + 1, trig)
                }),
            }
        }
        for (n, (scope, trig, act)) in scoped_maps.iter().enumerate() {
            match Mapping::parse(trig, act, leader, en) {
                Ok(mut mapping) => {
                    mapping.scope = Some(scope.clone());
                    if out.iter().any(|other| other.scope == mapping.scope && same_trigger(other.chord, mapping.chord)) {
                        let error = keys::tr(en, "此软件范围内的触发组合已绑定。", "This trigger is already bound in this application scope.");
                        errs.push(format!("[map.app.{}] \"{trig}\": {error}", n + 1));
                    } else {
                        out.push(mapping);
                    }
                }
                Err(error) => errs.push(format!("[map.app.{}] \"{trig}\": {error}", n + 1)),
            }
        }
        out.sort_by_key(|m| {
            let sided = (m.chord.mods & keys::SIDE_MODS).count_ones() + u32::from(m.chord.exact_key);
            let scope = m.scope.as_ref().map_or((0, false), ApplicationScope::priority);
            Reverse((scope, m.chord.mods.count_ones(), sided))
        });
        (Table { maps: out }, errs)
    }

    /// 编译时指定软件的规则排在全局规则前。全局规则无需查询前台身份。
    pub(crate) fn uses_window_scope(&self) -> bool {
        self.maps.first().is_some_and(|mapping| mapping.scope.is_some())
    }
}

/// 钩子拿到一个按键之后该怎么做.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// 原样交给应用.
    Pass,
    /// 吞掉, 什么都不发.
    Swallow,
    /// 吞掉, 发第 n 条映射的动作.
    Map(usize),
    /// 双击映射已经接管主键，当前尚未触发动作。
    PendingMap,
    /// 内置模式接管了这次按键，双击的第一下暂不进入模式。
    Mode { mode: keys::Builtin, fire: bool },
    /// 第 n 条外部程序绑定接管了这次按键. `fire` 为假时只处理按键的放行策略 (双击的第一下).
    Run { index: usize, fire: bool },
    /// leader 的抬起: 吞掉, 把 leader 自己发出去.
    Leader,
    /// leader 按下还没到 `wait` 毫秒就按了这个键: 先把 leader 自己发出去, 这个键照常交给应用.
    LeaderThenPass,
}

/// 会话指针由插件创建和销毁。宿主只保留函数表及 Leader 原始键位。
pub struct Remap {
    leader: Option<u16>,
    runtime: Option<(wire::Api, *mut c_void)>,
}

/// 用实际的左右键匹配限定侧的组合, 用修饰键类别匹配旧的通用写法.
fn find(t: &Table, window: WindowIdentity<'_>, key: u16, mods: u16, leader: bool) -> Option<usize> {
    let generic_key = keys::norm(key);
    let classes = keys::mod_classes(mods);
    // 主键的按下也会出现在物理状态里, 但不能当成已经按住的同侧前缀.
    let sides = mods & keys::SIDE_MODS & !keys::trigger_mod(key);
    t.maps.iter().position(|m| {
        let chord = &m.chord;
        let actual_key = if chord.exact_key { key } else { generic_key };
        let required_sides = chord.mods & keys::SIDE_MODS;
        if chord.leader != leader || chord.key != actual_key || required_sides & !sides != 0 {
            return false;
        }
        if m.scope.as_ref().is_some_and(|scope| !scope.matches(window)) {
            return false;
        }
        match m.target {
            Target::Steps(_) => keys::mod_classes(chord.mods) & !classes == 0,
            // 官方模式命令沿用原 {keyhelm:...} 规则，允许额外按住修饰键。
            Target::Command(_) if m.builtin().is_some() => keys::mod_classes(chord.mods) & !classes == 0,
            Target::Command(_) | Target::Run(_) | Target::Plugin(_) => {
                // 保留通用映射忽略主键所属类别的规则. 指定左右侧时还要排除该类别多余的另一侧.
                let own = keys::mod_bit(key).unwrap_or(0);
                let mut sided_classes = u16::from(keys::mod_classes(required_sides));
                if chord.exact_key {
                    sided_classes |= u16::from(own);
                }
                let exact_sides = (sided_classes << 4) | (sided_classes << 8);
                (keys::mod_classes(chord.mods) ^ classes) & !own == 0 &&
                    sides & exact_sides == required_sides
            }
        }
    })
}

impl Remap {
    #[cfg(test)]
    pub fn new(leader: Option<u16>) -> Self { Self::with_wait(leader, 0) }

    #[cfg(test)]
    pub fn with_wait(leader: Option<u16>, wait: u32) -> Self {
        Self::with_plugin(leader, wait, true)
    }

    /// 仅为已启用的插件创建高级重映射会话。
    pub fn with_plugin(leader: Option<u16>, wait: u32, enabled: bool) -> Self {
        let runtime = enabled.then(|| {
            let api = (|| {
                let module = crate::plugin_host::module("remap")?;
                let entry: unsafe extern "C" fn() -> wire::Api = unsafe { module.symbol(b"keyhelm_remap_v1\0")? };
                Some(unsafe { entry() })
            })();
            #[cfg(test)]
            let api = api.or(Some(plugin_engine::API));
            let api = api?;
            let state = unsafe { (api.new)(leader.unwrap_or(u16::MAX), wait) };
            (!state.is_null()).then_some((api, state))
        }).flatten();
        Self { leader, runtime }
    }

    pub fn reset(&mut self) {
        if let Some((api, state)) = self.runtime { unsafe { (api.reset)(state) } }
    }

    pub fn cancel_double_tap(&mut self) {
        if let Some((api, state)) = self.runtime { unsafe { (api.cancel_double)(state) } }
    }

    pub fn leader_held(&self) -> bool {
        self.runtime.is_some_and(|(api, state)| unsafe { (api.leader)(state) == 1 })
    }

    pub fn owned_leader(&self) -> Option<u16> {
        self.runtime.filter(|(api, state)| unsafe { (api.leader)(*state) != 0 }).and(self.leader)
    }

    #[cfg(test)]
    fn on_key(&mut self, table: &Table, key: u16, up: bool, mods: u8, repeat: bool, now: u64) -> Decision {
        self.on_event(table, key, up, u16::from(mods), repeat, || now)
    }

    #[cfg(test)]
    pub fn on_event(&mut self, table: &Table, key: u16, up: bool, mods: u16, repeat: bool, clock: impl Fn() -> u64) -> Decision {
        self.on_scoped_event(table, WindowIdentity::default(), key, up, mods, repeat, false, clock)
    }

    #[cfg(test)]
    pub fn on_editor_event(&mut self, table: &Table, key: u16, up: bool, mods: u16, repeat: bool, clock: impl Fn() -> u64) -> Decision {
        self.on_scoped_event(table, WindowIdentity::default(), key, up, mods, repeat, true, clock)
    }

    /// 匹配当前窗口，并将表中同一个索引返回给宿主，用于保持重复和抬起的一致归属。
    pub(crate) fn on_scoped_event(
        &mut self,
        table: &Table,
        window: WindowIdentity<'_>,
        key: u16,
        up: bool,
        mods: u16,
        repeat: bool,
        editor: bool,
        clock: impl Fn() -> u64,
    ) -> Decision {
        self.event(table, window, make_event(key, up, mods, repeat, editor), clock)
    }

    /// 普通命令绑定走宿主规则，高级规则将同一张表借给插件查询。
    fn event<F: Fn() -> u64>(&mut self, table: &Table, window: WindowIdentity<'_>, event: wire::Event, clock: F) -> Decision {
        let Some((api, state)) = self.runtime else {
            if event.up != 0 || event.repeat != 0 { return Decision::Pass; }
            let Some(index) = find(table, window, event.key, event.mods, false) else { return Decision::Pass; };
            let mapping = &table.maps[index];
            if let Some(mode) = mapping.builtin() { return Decision::Mode { mode, fire: true }; }
            return if mapping.is_command_binding() { Decision::Run { index, fire: true } } else { Decision::Pass };
        };
        let context = (table, window, clock);
        let returned = unsafe { (api.event)(state, event, ptr::from_ref(&context).cast(), query::<F>, read_clock::<F>) };
        match returned.kind {
            wire::SWALLOW => Decision::Swallow,
            wire::MAP if returned.index < table.maps.len() => Decision::Map(returned.index),
            wire::PENDING => Decision::PendingMap,
            wire::MODE => table.maps.get(returned.index).and_then(Mapping::builtin)
                .map_or(Decision::Pass, |mode| Decision::Mode { mode, fire: returned.fire != 0 }),
            wire::RUN if returned.index < table.maps.len() => Decision::Run { index: returned.index, fire: returned.fire != 0 },
            wire::LEADER => Decision::Leader,
            wire::LEADER_THEN_PASS => Decision::LeaderThenPass,
            _ => Decision::Pass,
        }
    }
}

impl Drop for Remap {
    fn drop(&mut self) {
        if let Some((api, state)) = self.runtime { unsafe { (api.drop)(state) } }
    }
}

fn make_event(key: u16, up: bool, mods: u16, repeat: bool, editor: bool) -> wire::Event {
    wire::Event { key, mods, own_mod: keys::trigger_mod(key), up: u8::from(up), repeat: u8::from(repeat), editor: u8::from(editor) }
}

/// 回调仅在本次按键处理期间借用宿主规则，插件不会持有指针。
unsafe extern "C" fn query<F>(context: *const c_void, key: u16, mods: u16, leader: u8) -> wire::Rule {
    let (table, window, _) = &*context.cast::<(&Table, WindowIdentity<'_>, F)>();
    let Some(index) = find(table, *window, key, mods, leader != 0) else {
        return wire::Rule { kind: wire::PASS, double: 0, index: 0 };
    };
    let mapping = &table.maps[index];
    let kind = if mapping.builtin().is_some() {
        wire::MODE
    } else if matches!(mapping.target, Target::Command(_) | Target::Run(_) | Target::Plugin(_)) {
        wire::RUN
    } else {
        wire::MAP
    };
    wire::Rule { kind, double: u8::from(mapping.chord.double), index }
}

unsafe extern "C" fn read_clock<F: Fn() -> u64>(context: *const c_void) -> u64 {
    ((*context.cast::<(&Table, WindowIdentity<'_>, F)>()).2)()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{ALT, CTRL, SHIFT};

    #[test]
    fn scoped_matches_choose_most_specific_then_global() {
        let rules = [
            ("", "editor", "up"),
            ("notepad.exe", "", "down"),
            ("notepad.exe", "Editor", "right"),
            (r"C:\tools\Notepad.exe", "Editor", "home"),
        ].map(|(exe, class, action)| (ApplicationScope::new(exe, class, true).unwrap(), "ctrl+j".into(), action.into()));
        let (table, errors) = Table::build_scoped(&[("ctrl+j".into(), "left".into())], &rules, None, true);
        assert!(errors.is_empty());
        assert!(table.uses_window_scope());
        let mut remap = Remap::new(None);
        for (exe, class, action) in [
            (Some(r"C:\TOOLS\NOTEPAD.EXE"), Some("editor"), "home"),
            (Some(r"\\?\C:\TOOLS\NOTEPAD.EXE"), Some("editor"), "home"),
            (Some(r"D:\Notepad.exe"), Some("EDITOR"), "right"),
            (Some(r"D:\Notepad.exe"), Some("Other"), "down"),
            (None, Some("editor"), "up"),
            (Some(r"D:\Other.exe"), None, "left"),
            (None, None, "left"),
        ] {
            let window = WindowIdentity { exe, class };
            let Decision::Map(index) = remap.on_scoped_event(&table, window, b'J'.into(), false, CTRL.into(), false, false, || 0) else {
                panic!("no mapping for {window:?}");
            };
            assert_eq!(table.maps[index].target, Target::Steps(parse_action(action).unwrap()));
        }
    }

    #[test]
    fn scoped_rejects_duplicate_trigger_only_within_the_same_scope() {
        let rules = [
            ("Reader.exe", "", "ctrl+j", "up"),
            ("reader.EXE", "", "ctrl+j*2", "down"),
            ("Reader.exe", "Document", "ctrl+j", "right"),
        ].map(|(exe, class, trigger, action)| (ApplicationScope::new(exe, class, true).unwrap(), trigger.into(), action.into()));
        let (table, errors) = Table::build_scoped(&[("ctrl+j".into(), "left".into())], &rules, None, true);
        assert_eq!(table.maps.len(), 3);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("[map.app.2]"));
    }

    // 测试里的用例都是中文的报错
    fn parse_action(s: &str) -> Result<Vec<Step>, String> {
        crate::keys::parse_action(s, false)
    }

    fn table(maps: &[(&str, &str)]) -> Table {
        let v: Vec<(String, String)> = maps.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let (t, errs) = Table::build(&v, Some(0x20), false);
        assert!(errs.is_empty(), "{errs:?}");
        t
    }

    const T: u64 = 1000;

    #[test]
    fn leader_alone_types_the_leader_on_release() {
        let t = table(&[("space+h", "left")]);
        let mut r = Remap::new(Some(0x20));
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, T), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, T + 80), Decision::Leader);
        // 第二次还是一样
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, T + 500), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, T + 560), Decision::Leader);
    }

    #[test]
    fn reports_owned_leader_for_pending_prefix_and_leader_as_main() {
        let t = table(&[("alt+space", "space"), ("space+h", "left")]);
        let mut r = Remap::new(Some(0x20));
        assert_eq!(r.owned_leader(), None);
        // 启用前按下的 Leader 发来的重复事件不得被接管。
        assert_eq!(r.on_key(&t, 0x20, false, ALT, true, T), Decision::Pass);
        assert_eq!(r.owned_leader(), None);
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, T + 10), Decision::Swallow);
        assert_eq!(r.owned_leader(), Some(0x20));
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, T + 50), Decision::Leader);
        assert_eq!(r.owned_leader(), None);
        assert_eq!(r.on_key(&t, 0x20, false, ALT, false, T + 100), Decision::Map(0));
        assert_eq!(r.owned_leader(), Some(0x20));
        assert_eq!(r.on_key(&t, 0x20, false, ALT, true, T + 650), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, true, ALT, false, T + 700), Decision::Swallow);
        assert_eq!(r.owned_leader(), None);
    }

    #[test]
    fn leader_plus_key_fires_the_map_and_eats_both() {
        let t = table(&[("space+h", "left"), ("space+shift+o", "home enter up")]);
        let mut r = Remap::new(Some(0x20));
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 0), Decision::Swallow);
        // 表里修饰键多的排前面, 所以 shift+o 是第 0 条
        assert_eq!(r.on_key(&t, 0x48, false, 0, false, 30), Decision::Map(1));
        // 这个键的抬起和 leader 的抬起都不发东西
        assert_eq!(r.on_key(&t, 0x48, true, 0, false, 60), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 90), Decision::Swallow);
        // leader 还按着可以连着用
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 200), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x4F, false, SHIFT, false, 230), Decision::Map(0));
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 300), Decision::Swallow);
    }

    #[test]
    fn holding_the_key_repeats_the_action() {
        let t = table(&[("space+j", "down")]);
        let mut r = Remap::new(Some(0x20));
        r.on_key(&t, 0x20, false, 0, false, 0);
        assert_eq!(r.on_key(&t, 0x4A, false, 0, false, 10), Decision::Map(0));
        assert_eq!(r.on_key(&t, 0x4A, false, 0, true, 500), Decision::Map(0), "auto repeat fires again");
    }

    #[test]
    fn unmapped_key_with_leader_passes_and_the_leader_is_dropped() {
        let t = table(&[("space+h", "left")]);
        let mut r = Remap::new(Some(0x20));
        r.on_key(&t, 0x20, false, 0, false, 0);
        assert_eq!(r.on_key(&t, 0x5A, false, 0, false, 30), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x5A, true, 0, false, 60), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 90), Decision::Swallow, "no stray space");
    }

    #[test]
    fn editor_keeps_ordinary_space_and_ends_unmatched_leader() {
        let t = table(&[("space+u", "home")]);
        let mut r = Remap::with_wait(Some(0x20), 40);
        let mut key = |vk, up, repeat, now| r.on_editor_event(&t, vk, up, 0, repeat, || now);
        assert_eq!(key(0x20, false, false, T), Decision::Swallow);
        assert_eq!(key(u16::from(b'Z'), false, false, T + 80), Decision::LeaderThenPass);
        assert_eq!(key(u16::from(b'U'), false, false, T + 90), Decision::Pass);
        assert_eq!(key(0x20, true, false, T + 100), Decision::Pass);

        assert_eq!(key(0x20, false, false, T + 200), Decision::Swallow);
        assert_eq!(key(u16::from(b'U'), false, false, T + 210), Decision::LeaderThenPass);
        assert_eq!(key(0x20, true, false, T + 220), Decision::Pass);

        assert_eq!(key(0x20, false, false, T + 300), Decision::Swallow);
        assert_eq!(key(0x20, true, false, T + 320), Decision::Leader);
        assert_eq!(key(0x20, false, false, T + 400), Decision::Swallow);
        assert_eq!(key(0x20, false, true, T + 800), Decision::LeaderThenPass);
        assert_eq!(key(0x20, false, true, T + 900), Decision::Pass);
        assert_eq!(key(0x20, true, false, T + 950), Decision::Pass);
    }

    #[test]
    fn editor_keeps_modifier_prefixes_and_passes_unbound_ctrl_space() {
        let t = table(&[("space+lshift+x", "shift+home")]);
        let mut r = Remap::new(Some(0x20));
        let left_shift = keys::trigger_mod(0xA0);
        let left_ctrl = keys::trigger_mod(0xA2);
        let mut key = |vk, up, mods| r.on_editor_event(&t, vk, up, mods, false, || T);
        assert_eq!(key(0x20, false, left_ctrl), Decision::Pass);
        assert_eq!(key(0x20, true, left_ctrl), Decision::Pass);

        assert_eq!(key(0x20, false, 0), Decision::Swallow);
        assert_eq!(key(0xA0, false, left_shift), Decision::Pass);
        assert_eq!(key(u16::from(b'X'), false, left_shift), Decision::Map(0));
        assert_eq!(key(0xA0, true, 0), Decision::Pass);
        assert_eq!(key(0x20, true, 0), Decision::Swallow);
    }

    #[test]
    fn editor_double_tap_consumes_leader_on_both_presses() {
        let t = table(&[("space+d*2", "home delete")]);
        let mut r = Remap::new(Some(0x20));
        let mut key = |vk, up, now| r.on_editor_event(&t, vk, up, 0, false, || now);
        assert_eq!(key(0x20, false, T), Decision::Swallow);
        assert_eq!(key(u16::from(b'D'), false, T + 10), Decision::PendingMap);
        assert_eq!(key(0x20, true, T + 20), Decision::Swallow);
        assert_eq!(key(0x20, false, T + 100), Decision::Swallow);
        assert_eq!(key(u16::from(b'D'), false, T + 110), Decision::Map(0));
        assert_eq!(key(0x20, true, T + 120), Decision::Swallow);
    }

    #[test]
    fn key_plus_leader_fires_on_the_leader_down() {
        let t = table(&[("alt+space", "alt+space"), ("space+ctrl", "ctrl+space")]);
        let mut r = Remap::new(Some(0x20));
        // Alt 按住再按 Space
        assert_eq!(r.on_key(&t, 0x20, false, ALT, false, 0), Decision::Map(0));
        // 之后 leader 的自动重复和抬起都只吞不发
        assert_eq!(r.on_key(&t, 0x20, false, ALT, true, 400), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, true, ALT, false, 500), Decision::Swallow);
        // Space 按住再按 Ctrl: 主键是 Ctrl 自己
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 600), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0xA3, false, 0, false, 650), Decision::Map(1));
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 700), Decision::Swallow);
        // 没按 leader 的时候 Space 自己过去
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 800), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 900), Decision::Leader);
    }

    #[test]
    fn the_most_specific_mapping_wins() {
        let t = table(&[("space+l", "right"), ("space+shift+l", "shift+right")]);
        let mut r = Remap::new(Some(0x20));
        r.on_key(&t, 0x20, false, 0, false, 0);
        let plain = r.on_key(&t, 0x4C, false, 0, false, 10);
        let shifted = r.on_key(&t, 0x4C, false, SHIFT, false, 20);
        let actions = |d: Decision| match d {
            Decision::Map(i) => match &t.maps[i].target {
                Target::Steps(steps) => steps.clone(),
                _ => panic!("expected a key action"),
            },
            other => panic!("{other:?}"),
        };
        assert_eq!(actions(plain), parse_action("right").unwrap());
        assert_eq!(actions(shifted), parse_action("shift+right").unwrap());
    }

    #[test]
    fn double_tap_fires_once_then_starts_over() {
        let t = table(&[("space+d*2", "home del")]);
        let mut r = Remap::new(Some(0x20));
        r.on_key(&t, 0x20, false, 0, false, 0);
        assert_eq!(r.on_key(&t, 0x44, false, 0, false, 10), Decision::PendingMap, "first tap does nothing");
        r.on_key(&t, 0x44, true, 0, false, 40);
        assert_eq!(r.on_key(&t, 0x44, false, 0, false, 250), Decision::Map(0));
        r.on_key(&t, 0x44, true, 0, false, 280);
        // 第三下重新数
        assert_eq!(r.on_key(&t, 0x44, false, 0, false, 350), Decision::PendingMap);
        // 隔太久了不算连按
        r.on_key(&t, 0x44, true, 0, false, 380);
        assert_eq!(r.on_key(&t, 0x44, false, 0, false, 5000), Decision::PendingMap);
        r.on_key(&t, 0x44, true, 0, false, 5030);
        assert_eq!(r.on_key(&t, 0x44, false, 0, false, 5300), Decision::Map(0));
        // 自动重复不算
        assert_eq!(r.on_key(&t, 0x44, false, 0, true, 5400), Decision::PendingMap);
    }

    #[test]
    fn maps_without_a_leader_work_any_time() {
        let t = table(&[("ctrl+j", "left"), ("capslock", "esc")]);
        let mut r = Remap::new(Some(0x20));
        assert_eq!(r.on_key(&t, 0x4A, false, CTRL, false, 0), Decision::Map(0));
        // 多按着别的修饰键也算 (包含关系)
        assert_eq!(r.on_key(&t, 0x4A, false, CTRL | SHIFT, false, 10), Decision::Map(0));
        assert_eq!(r.on_key(&t, 0x4A, false, 0, false, 20), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x14, false, 0, false, 30), Decision::Map(1));
        // 没有 leader 的映射, leader 按着的时候不触发
        let mut none = Remap::new(None);
        assert_eq!(none.on_key(&t, 0x20, false, 0, false, 0), Decision::Pass, "space is just a key now");
        assert_eq!(none.on_key(&t, 0x4A, false, CTRL, false, 10), Decision::Map(0));
    }

    #[test]
    fn reset_forgets_a_pending_leader() {
        let t = table(&[("space+h", "left")]);
        let mut r = Remap::new(Some(0x20));
        r.on_key(&t, 0x20, false, 0, false, 0);
        r.reset();
        // 抬起事件被别的模式吃掉了: 之后按 h 不该再当成 leader 映射
        assert_eq!(r.on_key(&t, 0x48, false, 0, false, 10), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 20), Decision::Pass);
    }

    #[test]
    fn a_young_leader_is_just_typing() {
        let t = table(&[("space+h", "left"), ("space+shift+j", "shift+down")]);
        let mut r = Remap::with_wait(Some(0x20), 60);
        // 打字快: 空格按下 20 ms 后 h 就按下了. 先发空格, h 照常过去
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 1000), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x48, false, 0, false, 1020), Decision::LeaderThenPass);
        assert_eq!(r.on_key(&t, 0x48, true, 0, false, 1050), Decision::Pass);
        assert_eq!(r.on_key(&t, 0x20, true, 0, false, 1070), Decision::Swallow, "the space was already sent");
        // 按住够了 60 ms 才是快捷键
        assert_eq!(r.on_key(&t, 0x20, false, SHIFT, false, 2000), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x4A, false, SHIFT, false, 2059), Decision::LeaderThenPass);
        assert_eq!(r.on_key(&t, 0x20, true, SHIFT, false, 2080), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x20, false, 0, false, 3000), Decision::Swallow);
        assert_eq!(r.on_key(&t, 0x48, false, 0, false, 3060), Decision::Map(1));
        // 不设等待就是立刻
        let mut nowait = Remap::new(Some(0x20));
        nowait.on_key(&t, 0x20, false, 0, false, 0);
        assert_eq!(nowait.on_key(&t, 0x48, false, 0, false, 1), Decision::Map(1));
    }

    #[test]
    fn bad_entries_are_reported_and_duplicates_keep_the_last() {
        let v: Vec<(String, String)> = vec![
            ("space+h".into(), "left".into()),
            ("space+h".into(), "right".into()),
            ("space+".into(), "left".into()),
            ("space+x".into(), "nope".into()),
        ];
        let (t, errs) = Table::build(&v, Some(0x20), false);
        assert_eq!(t.maps.len(), 1);
        assert_eq!(t.maps[0].target, Target::Steps(parse_action("right").unwrap()));
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(errs[0].contains("第 3 条"), "{errs:?}");
        // 英文的报错
        let (_, errs) = Table::build(&v[..3], Some(0x20), true);
        assert_eq!(errs[0], "entry 3 \"space+\": empty part around + in \"space+\"");
    }

    #[test]
    fn run_requires_exact_modifiers_and_a_physical_press() {
        let values = [("ctrl+del".into(), "{run:tool.exe}".into()), ("esc [pass]".into(), "{run:tool.exe}".into())];
        let (table, errors) = Table::build(&values, None, true);
        assert!(errors.is_empty());
        let mut state = Remap::new(None);
        assert_eq!(state.on_key(&table, 0x2e, false, CTRL | SHIFT, false, 100), Decision::Pass);
        assert_eq!(state.on_key(&table, 0x2e, false, CTRL, true, 200), Decision::Pass);
        assert_eq!(state.on_key(&table, 0x2e, false, CTRL, false, 300), Decision::Run { index: 0, fire: true });
        assert_eq!(state.on_key(&table, 0x1b, false, SHIFT, false, 400), Decision::Pass);
        assert_eq!(state.on_key(&table, 0x1b, false, 0, false, 500), Decision::Run { index: 1, fire: true });
    }

    #[test]
    fn run_double_tap_reads_the_clock_on_the_first_press() {
        let values = [("esc*2 [pass]".into(), "{run:tool.exe}".into())];
        let (table, errors) = Table::build(&values, None, true);
        assert!(errors.is_empty());
        let mut state = Remap::new(None);
        let first = Decision::Run { index: 0, fire: false };
        let second = Decision::Run { index: 0, fire: true };
        assert_eq!(state.on_event(&table, 0x1b, false, 0, false, || 10_000), first);
        assert_eq!(state.on_event(&table, 0x1b, false, 0, true, || panic!("repeat does not count")), Decision::Pass);
        assert_eq!(state.on_event(&table, 0x1b, false, 0, false, || 10_410), first);
        assert_eq!(state.on_event(&table, 0x1b, false, 0, false, || 10_700), second);
    }

    #[test]
    fn sided_modifier_overrides_generic_without_masking_other_side() {
        let t = table(&[("win+c", "left"), ("lwin+c", "right")]);
        let mut r = Remap::new(None);
        let press = |r: &mut Remap, vk| r.on_event(&t, b'C'.into(), false, keys::trigger_mod(vk), false, || 0);
        assert_eq!(press(&mut r, 0x5b), Decision::Map(0));
        assert_eq!(press(&mut r, 0x5c), Decision::Map(1));
    }

    #[test]
    fn two_sides_can_be_required_and_more_modifiers_still_win() {
        let t = table(&[("lctrl+j", "left"), ("lctrl+rctrl+j", "right"), ("ctrl+shift+j", "up")]);
        let mut r = Remap::new(None);
        let left = keys::trigger_mod(0xa2);
        let right = keys::trigger_mod(0xa3);
        let shift = keys::trigger_mod(0xa1);
        let press = |r: &mut Remap, mods| r.on_event(&t, b'J'.into(), false, mods, false, || 0);
        assert_eq!(press(&mut r, left), Decision::Map(2));
        assert_eq!(press(&mut r, right), Decision::Pass);
        assert_eq!(press(&mut r, left | right), Decision::Map(0));
        assert_eq!(press(&mut r, left | shift), Decision::Map(1));
    }

    #[test]
    fn sided_main_key_overrides_generic_without_losing_physical_identity() {
        let t = table(&[("win", "left"), ("lwin", "right")]);
        let mut r = Remap::new(None);
        let press = |r: &mut Remap, vk| r.on_event(&t, vk, false, keys::trigger_mod(vk), false, || 0);
        assert_eq!(press(&mut r, 0x5b), Decision::Map(0));
        assert_eq!(press(&mut r, 0x5c), Decision::Map(1));
    }

    #[test]
    fn run_rejects_an_extra_side_except_when_it_is_the_main_key() {
        let t = table(&[("lctrl+j", "{run:tool.exe}"), ("rctrl+lctrl", "{run:tool.exe}"), ("ctrl+k", "{run:tool.exe}")]);
        let mut r = Remap::new(None);
        let left = keys::trigger_mod(0xa2);
        let right = keys::trigger_mod(0xa3);
        let press = |r: &mut Remap, vk, mods| r.on_event(&t, vk, false, mods, false, || 0);
        let run = |index| Decision::Run { index, fire: true };
        assert_eq!(press(&mut r, b'J'.into(), left), run(1));
        assert_eq!(press(&mut r, b'J'.into(), right), Decision::Pass);
        assert_eq!(press(&mut r, b'J'.into(), left | right), Decision::Pass);
        assert_eq!(press(&mut r, 0xa2, left | right), run(0));
        assert_eq!(press(&mut r, 0xa2, left), Decision::Pass);
        assert_eq!(press(&mut r, b'K'.into(), left | right), run(2));
    }

    #[test]
    fn a_sided_leader_as_main_does_not_count_as_its_own_prefix() {
        let values = [("rctrl+leader".into(), "{run:tool.exe}".into())];
        let (t, errors) = Table::build(&values, Some(0xa2), true);
        assert!(errors.is_empty());
        let mut r = Remap::new(Some(0xa2));
        let left = keys::trigger_mod(0xa2);
        let right = keys::trigger_mod(0xa3);
        assert_eq!(r.on_event(&t, 0xa2, false, left, false, || 100), Decision::Swallow);
        assert_eq!(r.on_event(&t, 0xa2, true, 0, false, || 150), Decision::Leader);
        assert_eq!(r.on_event(&t, 0xa2, false, left | right, false, || 200), Decision::Run { index: 0, fire: true });
    }

    #[test]
    fn two_taps_must_match_the_same_side_specific_binding() {
        let t = table(&[("lshift*2", "left"), ("rshift*2", "right")]);
        let mut r = Remap::new(None);
        let press = |r: &mut Remap, vk, now| r.on_event(&t, vk, false, keys::trigger_mod(vk), false, || now);
        assert_eq!(press(&mut r, 0xa0, 100), Decision::PendingMap);
        assert_eq!(press(&mut r, 0xa1, 160), Decision::PendingMap);
        assert_eq!(press(&mut r, 0xa1, 220), Decision::Map(1));
    }
}
