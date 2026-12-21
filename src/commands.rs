//! 在宿主中执行窗口命令和搜索结果动作。

use std::{ffi::c_void, mem::size_of};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::core::{w, PCWSTR};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{PTP_CALLBACK_INSTANCE, TrySubmitThreadpoolCallback};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, ShellExecuteW, SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::{config::Config, desktop_ui, keys::{self, Builtin, Run}, tray};

/// 用户命令通过指定的程序运行，程序路径和参数分别传递。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UserCommand {
    /// 可选的界面标题。完整命令名继续负责快捷键绑定。
    pub display_name: String,
    pub run: Arc<Run>,
}

impl UserCommand {
    /// 表单中路径独立填写，参数按旧配置的双引号规则解析。
    pub fn from_fields(primary: &str, args: &str, en: bool) -> Result<Self, String> {
        let primary = primary.trim();
        if primary.is_empty() || primary.contains(['\r', '\n', '\0']) || args.contains(['\r', '\n', '\0']) {
            return Err(keys::tr(en, "请输入单行路径和参数。", "Enter a path and arguments on one line.").into());
        }
        let mut action = String::from("{run:");
        push_argument(&mut action, primary);
        if !args.trim().is_empty() {
            action.push(' ');
            action.push_str(args.trim());
        }
        action.push('}');
        let run = keys::parse_run(&action, en)?.expect("run action has a fixed prefix");
        Ok(Self { display_name: String::new(), run: Arc::new(run) })
    }

    /// 表单显示完整的程序和参数，包括解释器接收的脚本路径。
    pub fn fields(&self) -> (&str, String) {
        (&self.run.program, argument_text(&self.run.args))
    }

    /// INI 保存程序和参数的实际值，原始引号、空参数和反斜杠均可往返。
    pub fn action_text(&self) -> String {
        let mut action = String::from("{run:");
        push_argument(&mut action, &self.run.program);
        for arg in &self.run.args {
            action.push(' ');
            push_argument(&mut action, arg);
        }
        action.push('}');
        action
    }

    /// 本地编辑和手写 INI 共用同一项动作校验。
    pub fn valid(&self) -> bool {
        !self.run.program.trim().is_empty()
            && !self.run.program.contains(['\r', '\n', '\0'])
            && !self.run.args.iter().any(|arg| arg.contains(['\r', '\n', '\0']))
    }
}

/// 与 `parse_run` 配对，保留空参数和有空格、引号、花括号的值。
fn push_argument(output: &mut String, arg: &str) {
    if arg.is_empty() || arg.bytes().any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'}')) {
        output.push('"');
        for ch in arg.chars() {
            if ch == '"' { output.push('"'); }
            output.push(ch);
        }
        output.push('"');
    } else {
        output.push_str(arg);
    }
}

pub(crate) fn argument_text(args: &[String]) -> String {
    let mut output = String::new();
    for arg in args {
        if !output.is_empty() { output.push(' '); }
        push_argument(&mut output, arg);
    }
    output
}

/// 可展示的命令由用户配置和已安装插件清单汇总，停用项仅出现在管理页。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommandRow {
    pub id: String,
    pub label: String,
    pub source: String,
    pub aliases: Vec<String>,
    pub available: bool,
    pub user: Option<UserCommand>,
}

/// 用户命令有固定前缀，与现有的插件 ID / 命令键分隔规则互斥。
pub(crate) fn is_user_id(id: &str) -> bool {
    id.strip_prefix("user.").is_some_and(|name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    })
}

fn plugin_parts(id: &str) -> Option<(&str, &str)> {
    let (plugin, key) = id.split_once('/')?;
    (crate::plugin_definition::valid_id(plugin) && crate::plugin_definition::valid_key(key)).then_some((plugin, key))
}

pub(crate) fn valid_id(id: &str) -> bool {
    is_user_id(id) || plugin_parts(id).is_some()
}

/// 快捷键只存完整 ID。别名检索发生在选择器，解析时不参与。
pub(crate) fn parse_binding(action: &str) -> Option<&str> {
    let id = action.trim().strip_prefix("{command:")?.strip_suffix('}')?;
    valid_id(id).then_some(id)
}

/// 屏幕模式仍在主线程开启，才能沿用触发窗口与按键状态。
pub(crate) fn mode_for_id(id: &str) -> Option<Builtin> {
    match id {
        "screen_search/grid" => Some(Builtin::Grid),
        "screen_search/open" => Some(Builtin::Hints),
        _ => None,
    }
}

pub(crate) fn available(cfg: &Config, id: &str) -> bool {
    if is_user_id(id) { return cfg.user_command(id).is_some(); }
    if let Some(mode) = mode_for_id(id) { return cfg.plugins.mode_enabled(mode); }
    plugin_parts(id).is_some_and(|(plugin, key)| cfg.plugins.command(plugin, key).is_some())
}

/// 构建设置和搜索共用的条目，设置页也能编辑停用插件的别名。
pub(crate) fn rows(cfg: &Config) -> Vec<CommandRow> {
    let en = cfg.is_en();
    let mut rows = Vec::new();
    for (id, user) in cfg.user_commands() {
        let path = &user.run.program;
        let label = if user.display_name.is_empty() {
            path.rsplit(['\\', '/']).next().unwrap_or(path)
        } else {
            &user.display_name
        };
        rows.push(CommandRow {
            id: id.to_owned(), label: label.into(),
            source: keys::tr(en, "用户", "User").into(), aliases: cfg.command_aliases(id).to_vec(),
            available: true, user: Some(user.clone()),
        });
    }
    for plugin in cfg.plugins.definitions() {
        let source = if en { &plugin.name_en } else { &plugin.name_zh };
        for command in &plugin.commands {
            let id = format!("{}/{}", plugin.id, command.key);
            rows.push(CommandRow {
                label: if en { command.label_en.clone() } else { command.label_zh.clone() },
                source: source.clone(), aliases: cfg.command_aliases(&id).to_vec(),
                available: available(cfg, &id), id, user: None,
            });
        }
        // 早期屏幕插件的扫描入口可用，即使其清单未声明 open。
        if plugin.id == "screen_search" && !plugin.commands.iter().any(|command| command.key == "open") {
            let id = "screen_search/open";
            rows.push(CommandRow {
                id: id.into(), label: keys::tr(en, "屏幕贴标签", "Label the screen").into(),
                source: source.clone(), aliases: cfg.command_aliases(id).to_vec(),
                available: available(cfg, id), user: None,
            });
        }
    }
    rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    rows
}

/// 完整 ID 和精确别名优先于前缀、分词匹配。同名别名保留所有命令。
pub(crate) fn search<'a>(rows: &'a [CommandRow], query: &str) -> Vec<&'a CommandRow> {
    let query = query.trim().to_lowercase();
    let mut matches: Vec<_> = rows.iter().filter_map(|row| {
        if query.is_empty() { return Some((0, row)); }
        let label = row.label.to_lowercase();
        let aliases: Vec<_> = row.aliases.iter().map(|alias| alias.to_lowercase()).collect();
        let fields = || [row.id.as_str(), label.as_str()].into_iter().chain(aliases.iter().map(String::as_str));
        let rank = if row.id == query || aliases.iter().any(|alias| alias == &query) { 0 }
            else if label == query { 1 }
            else if fields().any(|field| field.starts_with(&query)) { 2 }
            else if query.split_whitespace().all(|word| fields().any(|field| field.contains(word))) { 3 }
            else { return None };
        Some((rank, row))
    }).collect();
    matches.sort_unstable_by(|(rank_a, a), (rank_b, b)| rank_a.cmp(rank_b).then_with(|| a.id.cmp(&b.id)));
    matches.into_iter().map(|(_, row)| row).collect()
}

/// 用户命令和原生插件交给现有系统线程池，主线程只选择并派发动作。
pub(crate) fn submit(id: Arc<str>, shared: Arc<crate::app::Shared>, foreground: isize) {
    if is_user_id(&id) {
        let run = shared.cfg.lock().unwrap().user_command(&id).map(|user| user.run.clone());
        if let Some(run) = run { crate::run::Invocation { run, foreground }.submit(); }
    } else if mode_for_id(&id).is_none() {
        if let Some((plugin, key)) = plugin_parts(&id) {
            Arc::new(PluginCommand { plugin: plugin.into(), key: key.into() }).submit(shared, foreground);
        }
    }
}

/// 可通过主线程消息队列调用的界面命令。
#[repr(usize)]
#[derive(Clone, Copy)]
pub(crate) enum WindowCommand {
    OpenSettings = 0,
    OpenLauncher = 1,
    NotifyRunning = 2,
    DispatchDesktop = 3,
}

impl WindowCommand {
    /// 只接受已注册的命令。
    pub fn from_message(value: usize) -> Option<Self> {
        match value {
            0 => Some(Self::OpenSettings),
            1 => Some(Self::OpenLauncher),
            2 => Some(Self::NotifyRunning),
            3 => Some(Self::DispatchDesktop),
            _ => None,
        }
    }

    /// 在主线程执行窗口操作。
    pub fn execute(self, cfg: &Config) {
        match self {
            Self::OpenSettings => desktop_ui::show_settings(true),
            Self::OpenLauncher => desktop_ui::show_launcher(),
            Self::NotifyRunning => tray::notify_running(cfg.is_en()),
            Self::DispatchDesktop => crate::hook::dispatch_desktop_actions(),
        }
    }
}

/// Shell 的绝对 PIDL 是自包含的字节序列，跨线程共享时无需保留 COM 对象。
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub(crate) enum AppTarget {
    File(PathBuf),
    Shell(Arc<[u8]>),
}

/// 结果行附带的命令。宿主在用户确认选择后执行。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ResultCommand {
    Open(AppTarget),
    Registered(Arc<str>),
}

impl ResultCommand {
    /// 供启动器向系统请求此结果的图标。
    pub fn icon_target(&self) -> Option<&AppTarget> {
        match self {
            Self::Open(target) => Some(target),
            Self::Registered(_) => None,
        }
    }

    /// 在后台线程执行，以免阻塞主线程的输入处理。
    pub fn execute(&self) -> bool {
        match self {
            Self::Open(target) => unsafe { open_target(target) },
            Self::Registered(_) => false,
        }
    }
}

/// 用户绑定保存稳定的插件 ID 和命令 ID，不依赖本地化名称或列表下标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginCommand {
    pub plugin: String,
    pub key: String,
}

impl PluginCommand {
    pub fn parse(action: &str) -> Option<Self> {
        let (id, key) = action.trim().strip_prefix("{plugin:")?.strip_suffix('}')?.split_once('/')?;
        // 已保存的独立网格命令继续指向合并后的九宫格入口。
        let (id, key) = if (id, key) == ("grid", "open") { ("screen_search", "grid") } else { (id, key) };
        (crate::plugin_definition::valid_id(id) && crate::plugin_definition::valid_key(key))
            .then(|| Self { plugin: id.into(), key: key.into() })
    }

    pub fn mode(&self) -> Option<crate::keys::Builtin> {
        match (self.plugin.as_str(), self.key.as_str()) {
            ("screen_search", "grid") => Some(crate::keys::Builtin::Grid),
            ("screen_search", "open") => Some(crate::keys::Builtin::Hints),
            _ => None,
        }
    }

    /// 输入回调只提交一条请求。原生插件在系统线程池运行。
    pub fn submit(self: Arc<Self>, shared: Arc<crate::app::Shared>, foreground: isize) {
        // 面板和动态搜索命令由宿主打开；普通插件命令继续走旧 ABI。
        if shared.cfg.lock().unwrap().plugins.command(&self.plugin, &self.key)
            .is_some_and(|command| command.main_push || command.panel) {
            let id = format!("{}/{}", self.plugin, self.key);
            crate::hook::send_desktop_action(&shared, crate::hook::DesktopAction::Plugin(id, foreground));
            return;
        }
        let context = Box::into_raw(Box::new(NativeInvocation { command: self, shared, foreground }));
        unsafe {
            if TrySubmitThreadpoolCallback(Some(invoke_plugin), Some(context.cast()), None).is_err() {
                drop(Box::from_raw(context));
            }
        }
    }

    /// 取当前启用状态和已校验的值。停用后，尚未执行的命令在队列出口被丢弃。
    fn invoke(&self, cfg: &Config, foreground: isize) -> bool {
        use keyhelm_plugin_api::command::{self as abi, Execute, Utf8};
        if cfg.plugins.command(&self.plugin, &self.key).is_none() { return false; }
        let Some(definition) = cfg.plugins.definition(&self.plugin) else { return false; };
        let Some(module) = crate::plugin_host::module(&self.plugin) else { return false; };
        let Some(execute) = (unsafe { module.symbol::<Execute>(abi::SYMBOL) }) else { return false; };
        let values: Vec<_> = definition.settings.iter().filter_map(|setting| {
            cfg.plugin_setting(&self.plugin, &setting.key).map(|value| (setting.key.as_str(), value))
        }).collect();
        let settings: Vec<_> = values.iter().map(|(key, value)| abi::Setting {
            key: Utf8::new(key), value: Utf8::new(value),
        }).collect();
        let invocation = abi::Invocation { command: Utf8::new(&self.key), foreground, settings: settings.as_ptr(), settings_len: settings.len() };
        unsafe { execute(&invocation) == 1 }
    }
}

struct NativeInvocation {
    command: Arc<PluginCommand>,
    shared: Arc<crate::app::Shared>,
    foreground: isize,
}

unsafe extern "system" fn invoke_plugin(_: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
    let invocation = Box::from_raw(context.cast::<NativeInvocation>());
    let cfg = invocation.shared.cfg.lock().unwrap().clone();
    invocation.command.invoke(&cfg, invocation.foreground);
}

#[cfg(test)]
mod plugin_tests {
    use super::*;
    use crate::plugin_package::{self, Source};
    use crate::plugins::remap::{Decision, Remap};

    #[test]
    #[ignore = "requires a separately built demo.echo ZIP and an isolated LOCALAPPDATA"]
    fn external_plugin_round_trips_settings_and_runs_bound_command() {
        let sandbox = std::env::var_os("KEYHELM_PACKAGE_TEST_ROOT").expect("isolated profile is required");
        assert_eq!(Some(sandbox.clone()), std::env::var_os("LOCALAPPDATA"));
        let package = std::env::var_os("KEYHELM_THIRD_PARTY_PACKAGE").expect("demo.echo ZIP is required");
        assert_eq!(plugin_package::install(Source::File(package.into())).unwrap().id, "demo.echo");
        let mut cfg = Config::default().with_installed_plugins();
        assert_eq!(cfg.plugin_setting("demo.echo", "message").as_deref(), Some("hello"));
        let output = PathBuf::from(sandbox).join("plugin-result.txt");
        let action = "{plugin:demo.echo/show}";
        cfg.set_plugin_setting("demo.echo", "message", " 你好，KM！ ").unwrap();
        cfg.set_plugin_setting("demo.echo", "output", output.to_str().unwrap()).unwrap();
        cfg.maps.push(("f8".into(), action.into()));
        let mut cfg = Config::from_text(&cfg.to_text()).with_installed_plugins();
        assert_eq!(cfg.plugin_setting("demo.echo", "message").as_deref(), Some(" 你好，KM！ "));
        let mut matcher = Remap::with_plugin(None, 0, false);
        assert!(matches!(matcher.on_event(&cfg.table, 0x77, false, 0, false, || 0), Decision::Run { fire: true, .. }));
        let command = PluginCommand::parse(action).unwrap();
        assert!(command.invoke(&cfg, 0));
        assert_eq!(std::fs::read_to_string(&output).unwrap(), " 你好，KM！ ");
        cfg.plugins.set_enabled("demo.echo", false);
        cfg = cfg.finish();
        assert!(cfg.plugins.commands().all(|(id, _)| id != "demo.echo"));
        assert_eq!(matcher.on_event(&cfg.table, 0x77, false, 0, false, || 0), Decision::Pass);
        assert!(!command.invoke(&cfg, 0));
        cfg.plugins.set_enabled("demo.echo", true);
        let cfg = cfg.with_installed_plugins();
        assert_eq!(cfg.plugin_setting("demo.echo", "message").as_deref(), Some(" 你好，KM！ "));
        assert!(command.invoke(&cfg, 0));
        plugin_package::uninstall("demo.echo").unwrap();
    }
}

/// 由系统执行 AppsFolder 项的默认动作，线程退出前等待 Shell 完成派发。
unsafe fn open_target(target: &AppTarget) -> bool {
    let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
    let success = match target {
        AppTarget::File(path) => open_file(path),
        AppTarget::Shell(id) => {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_IDLIST | SEE_MASK_NOASYNC,
                lpIDList: id.as_ptr().cast_mut().cast(),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            ShellExecuteExW(&mut info).is_ok()
        }
    };
    if com {
        CoUninitialize();
    }
    success
}

/// 打开快捷方式时保留它的参数和工作目录，直接运行 EXE 时使用其所在目录。
unsafe fn open_file(target: &Path) -> bool {
    let path: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
    let directory: Option<Vec<u16>> = target
        .extension()
        .filter(|ext| ext.eq_ignore_ascii_case("exe"))
        .and_then(|_| target.parent())
        .map(|dir| dir.as_os_str().encode_wide().chain([0]).collect());
    let result = ShellExecuteW(
        None,
        w!("open"),
        PCWSTR(path.as_ptr()),
        PCWSTR::null(),
        PCWSTR(
            directory
                .as_ref()
                .map_or(std::ptr::null(), |dir| dir.as_ptr()),
        ),
        SW_SHOWNORMAL,
    );
    result.0 as isize > 32
}
