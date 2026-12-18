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

use crate::{config::Config, launcher, settings};

/// 可通过主线程消息队列调用的界面命令。
#[repr(usize)]
#[derive(Clone, Copy)]
pub(crate) enum WindowCommand {
    OpenSettings = 0,
    OpenLauncher = 1,
}

impl WindowCommand {
    /// 只接受已注册的命令。
    pub fn from_message(value: usize) -> Option<Self> {
        match value {
            0 => Some(Self::OpenSettings),
            1 => Some(Self::OpenLauncher),
            _ => None,
        }
    }

    /// 在主线程执行窗口操作。
    pub fn execute(self, cfg: &Config) {
        match self {
            Self::OpenSettings => settings::open_entry(),
            Self::OpenLauncher => launcher::open(cfg),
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
    Mode(crate::keys::Builtin),
    Plugin(Arc<PluginCommand>),
}

impl ResultCommand {
    /// 供启动器向系统请求此结果的图标。
    pub fn icon_target(&self) -> Option<&AppTarget> {
        match self {
            Self::Open(target) => Some(target),
            Self::Mode(_) | Self::Plugin(_) => None,
        }
    }

    /// 在后台线程执行，以免阻塞主线程的输入处理。
    pub fn execute(&self) -> bool {
        match self {
            Self::Open(target) => unsafe { open_target(target) },
            Self::Mode(_) | Self::Plugin(_) => false,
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
