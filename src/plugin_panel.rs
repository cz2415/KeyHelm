//! 原生插件只提供内容和动作，宿主负责绘制、焦点和面板会话。

use std::{
    ffi::c_void,
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
};

use keyhelm_plugin_api::{
    command::{self, Utf8},
    panel as abi,
};

use crate::{config::Config, keys::tr, plugin_host};

mod controls;
use controls::{Control, Controls};

/// 插件主动结束会话时，由窗口宿主关闭当前面板。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelOutcome {
    Open,
    Close,
}

enum Update {
    View(Vec<Control>),
    Kept,
    Failed,
    Closed,
}

struct Action {
    key: String,
    fields: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Loading,
    Ready,
    Working,
    Failed,
    Closed,
}

/// 保留同一实例即可在启动器和分离窗口之间共享编辑内容和列表选中项。
pub(crate) struct Panel {
    title: String,
    en: bool,
    plugin: String,
    command: String,
    version: String,
    actions: SyncSender<Action>,
    updates: Receiver<Update>,
    state: State,
    controls: Controls,
    viewport: Arc<Mutex<egui::ViewportId>>,
}

impl Panel {
    /// 在独立线程拥有不透明状态，窗口线程只持有可直接绘制的快照。
    pub(crate) fn open(
        cfg: &Config,
        plugin: &str,
        command: &str,
        value: &str,
        foreground: isize,
        ctx: &egui::Context,
    ) -> Option<Self> {
        let definition = cfg.plugins.definition(plugin)?;
        let declared = cfg.plugins.command(plugin, command)?;
        let module = plugin_host::module(plugin)?;
        let entry = unsafe { module.symbol::<abi::Entry>(abi::SYMBOL) }?;
        let title = if cfg.is_en() {
            &declared.label_en
        } else {
            &declared.label_zh
        }
        .clone();
        let settings = definition
            .settings
            .iter()
            .filter_map(|setting| {
                cfg.plugin_setting(plugin, &setting.key)
                    .map(|value| (setting.key.clone(), value))
            })
            .collect();
        let request = OpenRequest {
            command: command.to_owned(),
            value: value.to_owned(),
            foreground,
            settings,
            en: cfg.is_en(),
        };
        let (actions, requests) = mpsc::sync_channel(1);
        let (output, updates) = mpsc::channel();
        let context = ctx.clone();
        let viewport = Arc::new(Mutex::new(ctx.viewport_id()));
        let current_viewport = Arc::clone(&viewport);
        std::thread::Builder::new()
            .name("plugin-panel".into())
            .spawn(move || {
                run(entry, request, requests, |update| {
                    if output.send(update).is_err() {
                        return false;
                    }
                    let id = current_viewport.lock().ok().map(|id| *id);
                    if let Some(id) = id {
                        context.request_repaint_of(id);
                    }
                    true
                });
            })
            .ok()?;
        Some(Self {
            title,
            en: cfg.is_en(),
            plugin: plugin.to_owned(),
            command: command.to_owned(),
            version: definition.version.clone(),
            actions,
            updates,
            state: State::Loading,
            controls: Controls::default(),
            viewport,
        })
    }

    /// 面板标题由插件清单提供，内嵌栏和独立窗口使用同一标题。
    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    /// 停用插件、撤销入口或切到不同版本后，宿主应关闭旧面板。
    pub(crate) fn available(&self, cfg: &Config) -> bool {
        cfg.plugins.command(&self.plugin, &self.command).is_some()
            && cfg
                .plugins
                .definition(&self.plugin)
                .is_some_and(|definition| definition.version == self.version)
    }

    /// 输入法候选或提交期间，宿主窗口保留 Esc 给输入法处理。
    pub(crate) fn ime_busy(&self) -> bool {
        self.controls.ime_busy()
    }

    /// 将宿主工具栏放在筛选框与控件之间，并异步提交用户动作。
    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        toolbar: impl FnOnce(&mut egui::Ui, &str),
    ) -> PanelOutcome {
        // 面板分离或回附后，后台只需唤醒承载它的视口。
        if let Ok(mut id) = self.viewport.lock() {
            *id = ui.ctx().viewport_id();
        }
        self.receive_updates();
        if self.state == State::Closed {
            return PanelOutcome::Close;
        }
        let title = &self.title;
        let en = self.en;
        let state = self.state;
        let enabled = matches!(state, State::Ready | State::Failed);
        let action = self.controls.ui(ui, en, enabled, |ui| {
            toolbar(ui, title);
            if matches!(state, State::Loading | State::Working) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr(en, "正在处理…", "Working…"));
                });
            }
            if state == State::Failed {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    tr(
                        en,
                        "插件面板操作失败。",
                        "The plugin panel operation failed.",
                    ),
                );
            }
        });
        if let Some(key) = action {
            if let Some(fields) = self.controls.fields() {
                self.state = if self.actions.try_send(Action { key, fields }).is_ok() {
                    State::Working
                } else {
                    State::Failed
                };
            } else {
                self.state = State::Failed;
            }
        }
        PanelOutcome::Open
    }

    /// 处理上一轮后台结果。视图重载时保留搜索条件，更新插件提供的字段值。
    fn receive_updates(&mut self) {
        for update in self.updates.try_iter() {
            self.state = match update {
                Update::View(controls) => {
                    self.controls.replace(controls);
                    State::Ready
                }
                Update::Kept => State::Ready,
                Update::Failed => State::Failed,
                Update::Closed => State::Closed,
            };
        }
    }
}

struct OpenRequest {
    command: String,
    value: String,
    foreground: isize,
    settings: Vec<(String, String)>,
    en: bool,
}

/// 同一线程拥有并关闭插件分配的 ABI 会话。
struct Session {
    api: abi::Api,
    ptr: *mut c_void,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { (self.api.close)(self.ptr) };
    }
}

impl Session {
    /// 传递仅在本次调用中有效的宿主字符串和设置。
    fn open(entry: abi::Entry, request: OpenRequest) -> Option<Self> {
        let table = unsafe { entry() };
        if table.is_null() || !table.is_aligned() {
            return None;
        }
        let api = unsafe { table.read() };
        let settings = borrow_fields(&request.settings);
        let call = abi::Open {
            invocation: command::Invocation {
                command: Utf8::new(&request.command),
                foreground: request.foreground,
                settings: settings.as_ptr(),
                settings_len: settings.len(),
            },
            value: Utf8::new(&request.value),
            language: Utf8::new(if request.en { "en" } else { "zh-CN" }),
        };
        let ptr = unsafe { (api.open)(&call) };
        (!ptr.is_null()).then(|| Self { api, ptr })
    }

    /// 同步复制控件快照，插件无需在调用返回后留存控件数据。
    fn view(&mut self) -> Update {
        controls::collect(self.ptr, self.api.view).map_or(Update::Failed, Update::View)
    }

    /// 收集当前表单快照后处理动作，并按插件返回码决定是否重载。
    fn execute(&mut self, action: Action) -> Update {
        let fields = borrow_fields(&action.fields);
        let call = abi::Action {
            key: Utf8::new(&action.key),
            fields: fields.as_ptr(),
            fields_len: fields.len(),
        };
        match unsafe { (self.api.action)(self.ptr, &call) } {
            abi::KEEP => Update::Kept,
            abi::REFRESH => self.view(),
            abi::CLOSE => Update::Closed,
            _ => Update::Failed,
        }
    }
}

/// 从宿主有所有权的数据构建临时 ABI 切片，调用完成后立即回收。
fn borrow_fields(fields: &[(String, String)]) -> Vec<command::Setting> {
    fields
        .iter()
        .map(|(key, value)| command::Setting {
            key: Utf8::new(key),
            value: Utf8::new(value),
        })
        .collect()
}

/// 串行调用面板插件。发送方在窗口关闭时销毁，线程退出时回收会话。
fn run(
    entry: abi::Entry,
    request: OpenRequest,
    requests: Receiver<Action>,
    mut send: impl FnMut(Update) -> bool,
) {
    let Some(mut session) = Session::open(entry, request) else {
        send(Update::Failed);
        return;
    };
    let first = session.view();
    let ready = matches!(first, Update::View(_));
    if !send(first) || !ready {
        return;
    }
    for request in requests {
        let update = session.execute(request);
        let ended = matches!(update, Update::Closed);
        if !send(update) || ended {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static CLOSE_COUNT: AtomicUsize = AtomicUsize::new(0);

    /// 模拟 DLL 验证借用输入，并将有所有权的会话交回 ABI。
    unsafe extern "C" fn open(call: *const abi::Open) -> *mut c_void {
        let call = &*call;
        assert_eq!(call.invocation.command.read(), Some("browse"));
        assert_eq!(call.invocation.foreground, 11);
        assert_eq!(call.value.read(), Some("selected"));
        assert_eq!(call.language.read(), Some("zh-CN"));
        let settings =
            std::slice::from_raw_parts(call.invocation.settings, call.invocation.settings_len);
        assert_eq!(
            (settings[0].key.read(), settings[0].value.read()),
            (Some("option"), Some("old"))
        );
        Box::into_raw(Box::new(0_u8)).cast()
    }

    /// 将一项模拟视图直接发给宿主回调。
    unsafe extern "C" fn view(_: *mut c_void, emit: abi::Emit, ctx: *mut c_void) -> u8 {
        emit(ctx, &abi::Element::button("done", "Done"))
    }

    /// 验证动作接收宿主复制的表单输入，并主动关掉面板。
    unsafe extern "C" fn action(ptr: *mut c_void, call: *const abi::Action) -> u8 {
        let call = &*call;
        assert_eq!(call.key.read(), Some("done"));
        let fields = std::slice::from_raw_parts(call.fields, call.fields_len);
        assert_eq!(
            (fields[0].key.read(), fields[0].value.read()),
            (Some("option"), Some("new"))
        );
        *ptr.cast::<u8>() = 1;
        abi::CLOSE
    }

    /// 模拟插件释放自己的状态。
    unsafe extern "C" fn close(ptr: *mut c_void) {
        drop(Box::from_raw(ptr.cast::<u8>()));
        CLOSE_COUNT.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "C" fn entry() -> *const abi::Api {
        static API: abi::Api = abi::Api {
            open,
            view,
            action,
            close,
        };
        &API
    }

    #[test]
    fn active_and_passive_close_release_plugin_state_once() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .send(Action {
                key: "done".into(),
                fields: vec![("option".into(), "new".into())],
            })
            .unwrap();
        let request = || OpenRequest {
            command: "browse".into(),
            value: "selected".into(),
            foreground: 11,
            settings: vec![("option".into(), "old".into())],
            en: false,
        };
        let mut updates = Vec::new();
        run(entry, request(), receiver, |update| {
            updates.push(update);
            true
        });
        assert!(
            matches!(updates.as_slice(), [Update::View(view), Update::Closed] if view.len() == 1)
        );
        assert_eq!(CLOSE_COUNT.load(Ordering::Relaxed), 1);

        // 丢掉宿主面板等价于销毁动作发送端，仍须释放 DLL 状态。
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(sender);
        updates.clear();
        run(entry, request(), receiver, |update| {
            updates.push(update);
            true
        });
        assert!(matches!(updates.as_slice(), [Update::View(view)] if view.len() == 1));
        assert_eq!(CLOSE_COUNT.load(Ordering::Relaxed), 2);
    }
}
