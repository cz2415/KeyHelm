//! egui 启动器。宿主持有搜索和面板会话，插件只返回内容和动作。

use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

use egui::{Context, Key, Ui};

use crate::commands::{self, AppTarget, CommandRow, ResultCommand};
use crate::config::Config;
use crate::home_plugins;
use crate::keys::tr;
use crate::main_push::{self, Item, Job, Selection, Target};
use crate::pinned_apps::PinnedApp;
use crate::plugin_panel::Panel;
use crate::search::{
    self, SearchAvailability, SearchChange, SearchResponse, SearchResult, SearchSession,
};

mod home;
pub(crate) mod icons;
use icons::IconLoader;

const LIMIT: usize = 10;
/// 输入栏高度、左右留白和字号（逻辑像素）。窗口再高，栏也只有这么高，其余归结果区。
const INPUT_HEIGHT: f32 = 44.0;
const INPUT_PAD: f32 = 14.0;
const INPUT_FONT: f32 = 15.0;
const SEARCH_INPUT_ID: &str = "keyhelm-search";
const DEBOUNCE: Duration = Duration::from_millis(80);

pub(crate) enum Action {
    Keep,
    Dismiss,
    Escape,
    Run(Arc<str>),
    Panel(Panel),
    SetPinned(PinnedApp, bool),
    ManagePins,
}

enum OpenOutcome {
    Opened,
    Failed,
    Missing(AppTarget),
}

struct PushSearch {
    target: Target,
    text: String,
    due: Instant,
    /// 当前搜索词的结果；查询未完成时是同一命令上一轮的列表，只用来占位。
    items: Vec<Item>,
    query: Option<Job<Vec<Item>>>,
    selection: Option<(String, Job<Selection>)>,
    pending: bool,
}

/// 结果区相对当前输入的状态。插件可以只同步回复一部分，其余在后台查。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ListState {
    /// 列表对应当前输入，可以直接执行；插件若还在补充，到了再更新。
    Current,
    /// 插件还在查，手头没有可显示的行。
    Waiting,
    /// 屏幕上是上一轮输入的列表，只用来占位。
    Previous,
}

/// 每次唤出新建搜索会话。离开启动器时释放后台查询及用户输入。
pub(crate) struct Launcher {
    pub(crate) previous: isize,
    lifetime: Arc<()>,
    sessions: Vec<Box<dyn SearchSession>>,
    rows: Vec<CommandRow>,
    input: String,
    selected: usize,
    results: Vec<SearchResult>,
    list: ListState,
    icons: Option<IconLoader>,
    home: home::Home,
    focus: bool,
    explicit_push: Option<Target>,
    push: Option<PushSearch>,
    opening: Option<mpsc::Receiver<OpenOutcome>>,
    home_selection: Option<(String, Job<u8>)>,
    note: Option<&'static str>,
    composing: bool,
}

/// 标记与当前启动器绑定的后台会话。关闭窗口后唤醒回调通知插件取消。
fn search_wake(ctx: &Context, lifetime: Weak<()>) -> search::SearchWake {
    let ctx = ctx.clone();
    Arc::new(move || {
        if lifetime.strong_count() == 0 {
            return false;
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        true
    })
}

impl Launcher {
    /// 建立应用搜索和宿主命令入口。
    pub(crate) fn new(cfg: &Config, previous: isize, ctx: &Context) -> Self {
        let lifetime = Arc::new(());
        let sessions = cfg
            .plugins
            .open_search(search_wake(ctx, Arc::downgrade(&lifetime)));
        let mut launcher = Self {
            previous,
            lifetime,
            sessions,
            rows: commands::rows(cfg),
            input: String::new(),
            selected: 0,
            results: Vec::new(),
            list: ListState::Current,
            icons: None,
            home: home::Home::default(),
            focus: true,
            explicit_push: None,
            push: None,
            opening: None,
            home_selection: None,
            note: None,
            composing: false,
        };
        launcher.home.sync(cfg);
        launcher
    }

    /// 重开当前搜索提供者，停用或刷新插件时让旧任务失效。
    pub(crate) fn apply_config(&mut self, cfg: &Config, providers_changed: bool, ctx: &Context) {
        self.home.sync(cfg);
        if self.home_selection.as_ref().is_some_and(|(id, _)| !self.home.contains(id)) {
            self.home_selection = None;
        }
        if providers_changed {
            self.lifetime = Arc::new(());
            self.sessions = cfg
                .plugins
                .open_search(search_wake(ctx, Arc::downgrade(&self.lifetime)));
        }
        self.explicit_push = self
            .explicit_push
            .take()
            .and_then(|target| Target::new(cfg, &target.plugin, &target.command, self.previous));
        self.push = None;
        self.rows = commands::rows(cfg);
        self.refresh(cfg, ctx, true);
    }

    /// 固定操作只刷新首页和反馈，搜索词、结果和当前选择继续使用原状态。
    pub(crate) fn apply_pins(&mut self, cfg: &Config, note: &'static str) {
        self.home.sync(cfg);
        self.note = Some(note);
        self.focus = true;
    }

    /// 从命令或快捷键进入此插件的动态搜索。
    pub(crate) fn open_push(&mut self, target: Target, cfg: &Config, ctx: &Context) {
        self.explicit_push = Some(target);
        self.input.clear();
        self.focus = true;
        self.refresh(cfg, ctx, false);
    }

    /// 返回面板之前的输入和列表，重新把焦点交给搜索框。
    pub(crate) fn focus(&mut self) {
        self.focus = true;
    }

    /// 诊断截图和真机排除测试用：塞几行占位结果，不经过插件。
    #[cfg(any(feature = "diagnostics", test))]
    pub(crate) fn debug_fill(&mut self, rows: usize, en: bool) {
        self.results = (0..rows)
            .map(|index| SearchResult {
                title: if en {
                    format!("Sample app {}", index + 1)
                } else {
                    format!("示例应用 {}", index + 1)
                },
                command: ResultCommand::Registered(Arc::from(
                    format!("user.sample{index}").as_str(),
                )),
            })
            .collect();
    }

    #[cfg(test)]
    pub(crate) fn selected(&self) -> usize {
        self.selected
    }

    #[cfg(test)]
    pub(crate) fn text(&self) -> String {
        self.input.clone()
    }

    /// 单元测试用：换入一个可控的搜索会话。
    #[cfg(test)]
    pub(crate) fn test_session(&mut self, session: Box<dyn SearchSession>) {
        self.sessions = vec![session];
    }

    /// 模拟同一条注册命令，无论来自列表、快捷键还是别名。
    pub(crate) fn command(&mut self, cfg: &Config, id: Arc<str>, ctx: &Context) -> Action {
        if let Some((plugin, key)) = id.split_once('/') {
            if let Some(target) = Target::new(cfg, plugin, key, self.previous) {
                self.open_push(target, cfg, ctx);
                return Action::Keep;
            }
            if cfg
                .plugins
                .command(plugin, key)
                .is_some_and(|command| command.panel)
            {
                return match Panel::open(cfg, plugin, key, "", self.previous, ctx) {
                    Some(panel) => Action::Panel(panel),
                    None => {
                        self.note = Some(tr(
                            cfg.is_en(),
                            "无法打开插件面板",
                            "Could not open the plugin panel",
                        ));
                        Action::Keep
                    }
                };
            }
        }
        Action::Run(id)
    }

    /// 在文本变化时重新查询。只有匹配清单的命令能获得用户输入。
    fn refresh(&mut self, cfg: &Config, ctx: &Context, preserve: bool) {
        self.note = None;
        let request = self
            .explicit_push
            .clone()
            .map(|target| (target, self.input.as_str()))
            .or_else(|| main_push::match_request(cfg, &self.input, self.previous));
        if let Some((target, text)) = request {
            if self.push.as_ref().is_some_and(|old| {
                old.target.plugin == target.plugin
                    && old.target.command == target.command
                    && old.text == text
            }) {
                return;
            }
            for session in &mut self.sessions {
                session.search("", 0);
            }
            // 同一条命令改了搜索词：上一轮结果先留着占位，新结果到了再换。
            let items = self
                .push
                .take()
                .filter(|old| old.target.plugin == target.plugin && old.target.command == target.command)
                .map(|old| old.items)
                .unwrap_or_default();
            self.push = Some(PushSearch {
                target,
                text: text.into(),
                due: Instant::now() + DEBOUNCE,
                items,
                query: None,
                selection: None,
                pending: true,
            });
            self.selected = 0;
            ctx.request_repaint_after(DEBOUNCE);
            return;
        }
        self.push = None;

        let selection = preserve
            .then(|| {
                self.results
                    .get(self.selected)
                    .map(|row| row.command.clone())
            })
            .flatten();
        let query = self.input.trim();
        let mut loading = false;
        let fresh = if let Some(command) = query.strip_prefix('@') {
            for session in &mut self.sessions {
                session.search("", 0);
            }
            search::command_results(&self.rows, command, LIMIT)
        } else if let Some(query) = query.strip_prefix('/') {
            // 进入文件搜索时才读取插件缓存的 Everything 状态。
            self.note = self.file_search_note(cfg.is_en());
            // 去掉启动器的文件范围前缀，保留 Everything 查询本身的语法。
            let query = query.trim_start();
            let mut files = Vec::new();
            for session in &mut self.sessions {
                if !session.file_scope() {
                    continue;
                }
                let SearchResponse { results, loading: pending } =
                    session.search(query, LIMIT - files.len());
                loading |= pending;
                files.extend(results.into_iter().take(LIMIT - files.len()));
                if files.len() == LIMIT {
                    break;
                }
            }
            files
        } else if query.is_empty() {
            for session in &mut self.sessions {
                session.search("", 0);
            }
            Vec::new()
        } else {
            let mut results = search::command_results(&self.rows, query, LIMIT);
            // 应用结果优先，命令始终可通过 @ 检索。
            let mut apps = Vec::new();
            for session in &mut self.sessions {
                if session.file_scope() {
                    continue;
                }
                let SearchResponse { results, loading: pending } =
                    session.search(query, LIMIT - apps.len());
                loading |= pending;
                apps.extend(results.into_iter().take(LIMIT - apps.len()));
                if apps.len() == LIMIT {
                    break;
                }
            }
            apps.extend(results.drain(..).take(LIMIT - apps.len()));
            apps
        };
        // 插件还在查而这一轮没有新结果：上一轮列表继续顶着。空列表一旦画成“没有匹配的结果”，
        // 结果一到窗口又撑开，每敲一键都会闪一下。
        self.list = if loading && fresh.is_empty() {
            if self.results.is_empty() {
                ListState::Waiting
            } else {
                ListState::Previous
            }
        } else {
            self.results = fresh;
            ListState::Current
        };
        self.selected = selection
            .and_then(|command| self.results.iter().position(|row| row.command == command))
            .unwrap_or(0);
    }

    /// 依赖缺失时给出一次稳定提示，文件范围查询仍可在 Everything 启动后重试。
    fn file_search_note(&self, en: bool) -> Option<&'static str> {
        self.sessions
            .iter()
            .find(|session| {
                session.file_scope() && session.availability() == SearchAvailability::Unavailable
            })
            .map(|_| {
                tr(
                    en,
                    "文件搜索需要安装并运行 Everything。",
                    "File search requires Everything to be installed and running.",
                )
            })
    }

    /// 屏幕上的行数。
    fn count(&self) -> usize {
        self.push
            .as_ref()
            .map_or(self.results.len(), |push| push.items.len())
    }

    /// 屏幕上的列表是不是当前输入的答案。插件还在查询时不是，此刻的空列表不能当成“没有匹配”。
    fn settled(&self) -> bool {
        match &self.push {
            Some(push) => !push.pending,
            None => self.list == ListState::Current,
        }
    }

    /// 屏幕上留着的是上一轮输入的列表，只是占位，不能执行。
    fn previous(&self) -> bool {
        match &self.push {
            Some(push) => push.pending && !push.items.is_empty(),
            None => self.list == ListState::Previous,
        }
    }

    /// 结果区底部的提示。
    fn status(&self, en: bool) -> Option<&'static str> {
        if let Some(note) = self.note {
            Some(note)
        } else if self.opening.is_some() || self.home_selection.is_some() {
            Some(tr(en, "正在打开…", "Opening…"))
        } else if self.count() == 0
            && self.settled()
            && (!self.input.trim().is_empty() || self.explicit_push.is_some())
        {
            Some(tr(en, "没有匹配的结果", "No matching results"))
        } else {
            None
        }
    }

    /// 消费完成的后台请求。过期任务与已关闭面板无法更新当前视图。
    fn poll(&mut self, cfg: &Config, ctx: &Context) -> Action {
        if let Some(result) = self.home_selection.as_ref().and_then(|(_, job)| job.try_take()) {
            let (plugin, _) = self.home_selection.take().unwrap();
            match result {
                keyhelm_plugin_api::home::DISMISS => return Action::Dismiss,
                keyhelm_plugin_api::home::KEEP => {
                    self.home.reload(&plugin);
                    self.focus = true;
                }
                _ => {
                    self.note = Some(tr(cfg.is_en(), "无法执行首页项目", "Could not open the home item"));
                    self.focus = true;
                }
            }
        }
        if let Some(opening) = &self.opening {
            match opening.try_recv() {
                Ok(OpenOutcome::Opened) => return Action::Dismiss,
                Ok(OpenOutcome::Missing(target)) => {
                    self.opening = None;
                    self.home.mark_missing(target);
                    self.note = Some(tr(
                        cfg.is_en(),
                        "路径已失效，可在「固定项目」中重新定位。",
                        "Path unavailable. Locate it again in Pinned items.",
                    ));
                }
                Ok(OpenOutcome::Failed) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.opening = None;
                    self.note = Some(tr(
                        cfg.is_en(),
                        "无法打开所选项目",
                        "Could not open the selected item",
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(push) = &mut self.push {
            if push.pending && push.query.is_none() {
                let now = Instant::now();
                if now < push.due {
                    ctx.request_repaint_after(push.due - now);
                } else {
                    let wake = ctx.clone();
                    push.query = Some(
                        push.target
                            .query(&push.text, LIMIT, move || wake.request_repaint()),
                    );
                }
            }
            if let Some(items) = push.query.as_ref().and_then(Job::try_take) {
                push.query = None;
                push.pending = false;
                push.items = items;
            }
            if let Some((id, result)) = push
                .selection
                .as_ref()
                .and_then(|(id, job)| job.try_take().map(|result| (id.clone(), result)))
            {
                push.selection = None;
                match result {
                    Selection::Handled => return Action::Dismiss,
                    Selection::OpenPanel => {
                        if let Some(panel) = Panel::open(
                            cfg,
                            &push.target.plugin,
                            &push.target.command,
                            &id,
                            self.previous,
                            ctx,
                        ) {
                            return Action::Panel(panel);
                        }
                        self.note = Some(tr(
                            cfg.is_en(),
                            "此插件没有可用面板",
                            "This plugin has no available panel",
                        ));
                    }
                    Selection::Failed => {
                        self.note = Some(tr(
                            cfg.is_en(),
                            "插件未能处理所选结果",
                            "The plugin could not handle the result",
                        ));
                    }
                }
            }
        } else if self
            .sessions
            .iter_mut()
            .map(|session| session.poll())
            .fold(SearchChange::None, std::cmp::max)
            != SearchChange::None
            && !self.input.trim().is_empty()
            && !self.input.starts_with('@')
        {
            self.refresh(cfg, ctx, true);
        }
        Action::Keep
    }

    /// 启动外部程序的 Shell 调用在后台执行。
    fn choose(&mut self, cfg: &Config, index: usize, ctx: &Context) -> Action {
        if let Some(push) = &mut self.push {
            if push.selection.is_none() {
                if let Some(item) = push.items.get(index) {
                    let wake = ctx.clone();
                    self.note = None;
                    push.selection = Some((
                        item.id.clone(),
                        push.target.select(item, move || wake.request_repaint()),
                    ));
                }
            }
            return Action::Keep;
        }
        let Some(command) = self.results.get(index).map(|row| row.command.clone()) else {
            return Action::Keep;
        };
        match command {
            ResultCommand::Registered(id) => self.command(cfg, id, ctx),
            ResultCommand::Open(target) => {
                self.open(cfg, target, false, ctx);
                Action::Keep
            }
        }
    }

    /// 文件存在性检查和 Shell 启动都交给后台，避免移动盘或网络路径阻塞输入。
    fn open(&mut self, cfg: &Config, target: AppTarget, pinned: bool, ctx: &Context) {
        if self.opening.is_none() && self.home_selection.is_none() {
            self.note = None;
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            if std::thread::Builder::new()
                .name("launcher-open".into())
                .spawn(move || {
                    let missing = pinned && matches!(
                        &target,
                        AppTarget::File(path) if std::fs::metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    );
                    let outcome = if missing {
                        OpenOutcome::Missing(target)
                    } else if ResultCommand::Open(target).execute() {
                        OpenOutcome::Opened
                    } else {
                        OpenOutcome::Failed
                    };
                    let _ = tx.send(outcome);
                    wake.request_repaint();
                })
                .is_ok()
            {
                self.opening = Some(rx);
            } else {
                self.note = Some(tr(
                    cfg.is_en(),
                    "无法打开所选项目",
                    "Could not open the selected item",
                ));
            }
        }
    }

    /// 是否有尚未提交的输入法组词，供宿主决定 Space 的优先级。
    pub(crate) fn composing(&self) -> bool {
        self.composing
    }

    /// 绘制统一搜索区。IME 未提交期间原生的 Enter 和方向键保留给输入法；
    /// `injected` 是钩子按 Leader 映射送进来的按键，不经系统队列，照常生效。
    pub(crate) fn ui(&mut self, ui: &mut Ui, cfg: &Config, injected: &[Key]) -> Action {
        let ctx = ui.ctx().clone();
        let en = cfg.is_en();
        let action = self.poll(cfg, &ctx);
        if !matches!(action, Action::Keep) {
            return action;
        }

        // 窗口底色。启动器只画两块：上面一条输入栏，下面（有内容或被拉高时）一块结果区。
        ui.painter()
            .rect_filled(ui.max_rect(), 0.0, ui.visuals().panel_fill);
        if let Some(target) = &self.explicit_push {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(INPUT_PAD);
                ui.label(&target.title);
            });
        }
        let mut composing = self.composing;
        ui.input(|input| {
            for event in &input.events {
                if let egui::Event::Ime(ime) = event {
                    match ime {
                        egui::ImeEvent::Preedit { text, .. } => {
                            self.composing = !text.is_empty();
                            composing |= self.composing;
                        }
                        egui::ImeEvent::Commit(_) => self.composing = false,
                        _ => {}
                    }
                }
            }
        });
        // 先消费导航键，搜索输入框仍获得所有编辑键。
        let popup_open = egui::Popup::is_any_open(&ctx);
        let navigate = !(composing || self.composing);
        let home_focused = self.input.is_empty() && self.home.focused();
        let can_pin = cfg.plugins.pinned_apps_enabled();
        let take = |input: &mut egui::InputState, key: Key| {
            !popup_open && (navigate || injected.contains(&key))
                && input.consume_key(egui::Modifiers::NONE, key)
        };
        let (escape, up, down, enter, left, right, pin) = ui.input_mut(|input| {
            // 忽略 Ctrl+D 的自动连发，长按一次只执行一次固定或取消固定。
            let pin = can_pin && navigate && !popup_open && input.events.iter().any(|event| matches!(
                event,
                egui::Event::Key { key: Key::D, pressed: true, repeat: false, modifiers, .. }
                    if modifiers.matches_exact(egui::Modifiers::CTRL)
            )) && input.consume_key(egui::Modifiers::CTRL, Key::D);
            (
                take(input, Key::Escape),
                take(input, Key::ArrowUp),
                take(input, Key::ArrowDown),
                take(input, Key::Enter),
                home_focused && take(input, Key::ArrowLeft),
                home_focused && take(input, Key::ArrowRight),
                pin,
            )
        });

        // 输入栏固定高度，文字垂直居中。
        let edit = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), INPUT_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add_space(INPUT_PAD);
                    // 不画输入框自己的边框和底色，窗口只剩系统那一层外框。
                    ui.add(
                        egui::TextEdit::singleline(&mut self.input)
                            .frame(egui::Frame::NONE)
                            // 外层居中只定位控件，内层须覆盖主题默认的靠上对齐。
                            .align(egui::Align2::LEFT_CENTER)
                            .font(egui::FontId::proportional(INPUT_FONT))
                            .id(egui::Id::unique(SEARCH_INPUT_ID))
                            .desired_width(ui.available_width().max(0.0))
                            .char_limit(384)
                            .hint_text(tr(
                                en,
                                "搜索应用，输入 / 搜索文件，或输入 @ 搜索命令",
                                "Search apps, type / for files, or @ for commands",
                            )),
                    )
                },
            )
            .inner;
        if std::mem::take(&mut self.focus) {
            edit.request_focus();
        }
        if edit.clicked() || edit.changed() {
            self.home.clear_selection();
        }
        if edit.changed() && !self.composing {
            self.refresh(cfg, &ctx, false);
        }

        if escape {
            if self.explicit_push.take().is_some() {
                self.input.clear();
                self.refresh(cfg, &ctx, false);
                self.focus = true;
                return Action::Keep;
            }
            return Action::Escape;
        }
        let count = self.count();
        let on_home = count == 0 && self.input.is_empty() && self.explicit_push.is_none();
        self.home.poll(&ctx, on_home);
        if on_home && self.home.available() {
            let keys = home::Keys { up, down, left, right, enter };
            match self.home.show(ui, &mut self.icons, keys, en) {
                Some(home::Interaction::Open(target)) => self.open(cfg, target, true, &ctx),
                Some(home::Interaction::Unpin(app)) => return Action::SetPinned(app, false),
                Some(home::Interaction::Manage) => return Action::ManagePins,
                Some(home::Interaction::Select { plugin, item }) => {
                    if self.opening.is_none() && self.home_selection.is_none() {
                        self.note = None;
                        let wake = ctx.clone();
                        let job = home_plugins::select(plugin.clone(), item, en, self.previous, move || wake.request_repaint());
                        self.home_selection = Some((plugin, job));
                    }
                }
                Some(home::Interaction::PageChanged) => edit.request_focus(),
                None => {}
            }
        }
        if up {
            self.selected = self.selected.saturating_sub(1);
        }
        if down {
            self.selected = (self.selected + 1).min(count.saturating_sub(1));
        }

        // 占位的旧列表只看不执行：它是上一个输入的结果。
        let previous = self.previous();
        let status = self.status(en);
        let mut clicked = None;
        let mut pin_change = None;
        if count > 0 || status.is_some() {
            if self.push.is_none() && count > 0 {
                IconLoader::update(&mut self.icons, &ctx, &self.results);
            }
            // 结果区用面板底色，顶上一条分隔线，四周留 6 逻辑像素。
            let body = egui::Frame::new()
                .fill(ui.visuals().window_fill)
                .inner_margin(egui::Margin::symmetric(6, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if count > 0 {
                        // ScrollArea 长不过所在空间的可用高度，而窗口高度又要靠它撑开，
                        // 所以先划一块够高的空间给它，它才会按内容收缩；超过就在里面滚动。
                        let room = 355.0;
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), room),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(room)
                                    .show(ui, |ui| {
                                        for index in 0..count {
                                            let (title, subtitle) = if let Some(push) = &self.push {
                                                let item = &push.items[index];
                                                (item.title.as_str(), item.subtitle.as_str())
                                            } else {
                                                (self.results[index].title.as_str(), "")
                                            };
                                            let label = if subtitle.is_empty() {
                                                title.into()
                                            } else {
                                                format!("{title}\n{subtitle}")
                                            };
                                            let icon = if self.push.is_none() {
                                                self.results[index]
                                                    .command
                                                    .icon_target()
                                                    .and_then(|target| {
                                                        self.icons
                                                            .as_ref()
                                                            .map(|icons| icons.image_for(target))
                                                    })
                                            } else {
                                                None
                                            };
                                            // 用右侧弹性空白让内容靠左，整行仍可点击。
                                            let mut button = match icon {
                                                Some(image) => {
                                                    egui::Button::new((image, label, egui::Atom::grow()))
                                                }
                                                None => egui::Button::new((label, egui::Atom::grow())),
                                            };
                                            let path = if can_pin && !previous && self.push.is_none() {
                                                self.results[index].command.icon_target().and_then(|target| match target {
                                                    AppTarget::File(path) if PinnedApp::eligible_path(path) => Some(path),
                                                    _ => None,
                                                })
                                            } else {
                                                None
                                            };
                                            let pinned = path.is_some_and(|path| {
                                                cfg.pinned_apps.iter().any(|app| app.path_eq(path))
                                            });
                                            if pinned {
                                                button = button.right_text(tr(en, "已固定", "Pinned"));
                                            }
                                            let row = ui.add_sized(
                                                [ui.available_width(), 26.0],
                                                button.selected(self.selected == index),
                                            );
                                            if let Some(path) = path {
                                                let mut change = pin && self.selected == index;
                                                row.context_menu(|ui| {
                                                    let label = if pinned {
                                                        tr(en, "取消固定 · Ctrl+D", "Unpin · Ctrl+D")
                                                    } else {
                                                        tr(en, "固定到启动器 · Ctrl+D", "Pin to launcher · Ctrl+D")
                                                    };
                                                    if ui.button(label).clicked() {
                                                        change = true;
                                                        ui.close();
                                                    }
                                                });
                                                if change {
                                                    // 文件搜索的标题是完整路径，固定后默认用文件名。
                                                    let name = if path.to_str() == Some(title) { "" } else { title };
                                                    if let Some(app) = PinnedApp::new(name, path.clone()) {
                                                        pin_change = Some(Action::SetPinned(app, !pinned));
                                                    }
                                                }
                                            }
                                            if row.clicked() && !previous {
                                                clicked = Some(index);
                                            }
                                            if (up || down) && self.selected == index {
                                                row.scroll_to_me(None);
                                            }
                                        }
                                    });
                            },
                        );
                    }
                    if let Some(status) = status {
                        ui.add_space(2.0);
                        ui.label(status);
                    }
                })
                .response
                .rect;
            if body.height() >= 1.0 {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(body.min, egui::vec2(body.width(), 1.0)),
                    0.0,
                    ui.visuals().window_stroke.color,
                );
            }
        }

        if let Some(action) = pin_change {
            return action;
        }
        if (enter && count > 0 && !previous) || clicked.is_some() {
            return self.choose(cfg, clicked.unwrap_or(self.selected), &ctx);
        }
        Action::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn key(key: Key, pressed: bool) -> egui::Event {
        egui::Event::Key { key, physical_key: None, modifiers: egui::Modifiers::NONE, pressed, repeat: false }
    }

    /// 可控的搜索会话：先报“还在查”，测试放行后才给结果。
    struct SlowSearch(Rc<RefCell<Slow>>);

    #[derive(Default)]
    struct Slow {
        ids: Vec<&'static str>,
        loading: bool,
        change: SearchChange,
        file_scope: bool,
        availability: SearchAvailability,
        last_query: String,
    }

    impl SearchSession for SlowSearch {
        fn search(&mut self, query: &str, _limit: usize) -> SearchResponse {
            let mut slow = self.0.borrow_mut();
            slow.last_query = query.to_owned();
            SearchResponse {
                results: slow
                    .ids
                    .iter()
                    .map(|id| SearchResult {
                        title: (*id).into(),
                        command: ResultCommand::Registered(Arc::from(*id)),
                    })
                    .collect(),
                loading: slow.loading,
            }
        }

        fn poll(&mut self) -> SearchChange {
            std::mem::take(&mut self.0.borrow_mut().change)
        }

        fn file_scope(&self) -> bool {
            self.0.borrow().file_scope
        }

        fn availability(&self) -> SearchAvailability {
            self.0.borrow().availability
        }
    }

    /// 用同一个 egui 上下文跑一帧启动器，返回这一帧的动作。
    fn frame(launcher: &mut Launcher, cfg: &Config, ctx: &Context, events: Vec<egui::Event>, injected: &[Key]) -> Action {
        let mut action = Action::Keep;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))),
                focused: true,
                ..Default::default()
            },
            |ui| action = launcher.ui(ui, cfg, injected),
        );
        // 没有渲染器来上传字体纹理，直接丢掉。
        output.textures_delta.clear();
        action
    }

    /// 搜索框按 Windows 输入法的事件顺序接收候选词，替换组词文本。
    #[test]
    fn search_replaces_preedit_with_the_committed_candidate() {
        let cfg = Config::from_text("[plugins]\napp_search = false\nfile_search = false\n");
        let ctx = Context::default();
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);

        let preedit = |text: &str| egui::Event::Ime(egui::ImeEvent::Preedit {
            text: text.to_owned(),
            active_range_chars: None,
        });
        frame(&mut launcher, &cfg, &ctx, vec![preedit("ni")], &[]);
        assert_eq!(launcher.text(), "ni");
        frame(&mut launcher, &cfg, &ctx, vec![
            preedit(""),
            egui::Event::Ime(egui::ImeEvent::Commit("你".to_owned())),
        ], &[]);
        assert_eq!(launcher.text(), "你");
        assert!(!launcher.composing);
    }

    #[test]
    fn mapped_keys_navigate_while_the_ime_is_composing() {
        let cfg = Config::from_text("[plugins]\napp_search = false\nscreen_search = false\n");
        let ctx = Context::default();
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.debug_fill(3, false);
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        // 输入法组词中：原生的方向键留给输入法，选中项不动。
        frame(&mut launcher, &cfg, &ctx, vec![
            egui::Event::Ime(egui::ImeEvent::Preedit { text: "w".into(), active_range_chars: None }),
            key(Key::ArrowDown, true),
            key(Key::ArrowDown, false),
        ], &[]);
        assert_eq!(launcher.selected(), 0);
        // 钩子按 Leader 映射送进来的方向键不经系统队列，照常生效。
        frame(&mut launcher, &cfg, &ctx, vec![key(Key::ArrowDown, true), key(Key::ArrowDown, false)], &[Key::ArrowDown]);
        assert_eq!(launcher.selected(), 1);
        // 没有标成映射的方向键仍然让给输入法。
        frame(&mut launcher, &cfg, &ctx, vec![key(Key::ArrowDown, true), key(Key::ArrowDown, false)], &[Key::Escape]);
        assert_eq!(launcher.selected(), 1);
    }

    #[test]
    fn native_keys_navigate_once_the_ime_has_committed() {
        // 两条名称含 wx 的命令，提交 wx 后列表里有两行可选。
        let cfg = Config::from_text(r#"
[plugins]
app_search = false
screen_search = false

[command."user.wx1"]
name = "wx1"
program = "a.exe"

[command."user.wx2"]
name = "wx2"
program = "b.exe"
"#);
        let ctx = Context::default();
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        frame(&mut launcher, &cfg, &ctx, vec![
            egui::Event::Ime(egui::ImeEvent::Preedit { text: "wx".into(), active_range_chars: None }),
        ], &[]);
        assert!(launcher.composing);
        // 提交那一帧仍算组词，方向键留给输入法。
        let action = frame(&mut launcher, &cfg, &ctx, vec![
            egui::Event::Ime(egui::ImeEvent::Commit("wx".into())),
            key(Key::ArrowDown, true),
            key(Key::ArrowDown, false),
        ], &[]);
        assert!(matches!(action, Action::Keep));
        assert_eq!(launcher.selected(), 0);
        // 提交之后原生方向键恢复作用。
        frame(&mut launcher, &cfg, &ctx, vec![key(Key::ArrowDown, true), key(Key::ArrowDown, false)], &[]);
        assert_eq!(launcher.selected(), 1);
    }

    /// 文件搜索保留查询正文，只调用文件范围内的会话。
    #[test]
    fn slash_routes_only_to_file_search() {
        let cfg = Config::from_text("[plugins]\napp_search = false\nfile_search = false\nscreen_search = false\n");
        let ctx = Context::default();
        let apps = Rc::new(RefCell::new(Slow { ids: vec!["app"], ..Slow::default() }));
        let files = Rc::new(RefCell::new(Slow {
            ids: vec!["file"],
            file_scope: true,
            ..Slow::default()
        }));
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.sessions = vec![Box::new(SlowSearch(apps.clone())), Box::new(SlowSearch(files.clone()))];
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);

        // 粘贴带空格和斜杠的 Everything 查询时，只移除开头的范围前缀。
        frame(&mut launcher, &cfg, &ctx, vec![egui::Event::Text("/  docs/read me".into())], &[]);
        assert_eq!(files.borrow().last_query, "docs/read me");
        assert!(apps.borrow().last_query.is_empty());
        assert_eq!(launcher.count(), 1);
        assert_eq!(launcher.results[0].title, "file");
    }

    /// Everything 不可用时，仅在 `/` 搜索范围内显示依赖提示。
    #[test]
    fn everything_notice_only_appears_in_file_search() {
        let cfg = Config::from_text("[ui]\nlang = \"en\"\n[plugins]\napp_search = false\nfile_search = false\n");
        let ctx = Context::default();
        let files = Rc::new(RefCell::new(Slow {
            file_scope: true,
            availability: SearchAvailability::Unavailable,
            ..Slow::default()
        }));
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.test_session(Box::new(SlowSearch(files.clone())));
        let notice = Some("File search requires Everything to be installed and running.");

        for (input, expected) in [
            ("", false),
            ("/", true),
            ("/demo", true),
            ("demo", false),
            ("@demo", false),
            ("", false),
        ] {
            launcher.input = input.into();
            launcher.refresh(&cfg, &ctx, false);
            assert_eq!(launcher.status(true) == notice, expected, "input: {input:?}");
        }

        // Everything 恢复后，文件搜索也应清除依赖提示。
        launcher.input = "/demo".into();
        launcher.refresh(&cfg, &ctx, false);
        assert_eq!(launcher.status(true), notice);
        files.borrow_mut().availability = SearchAvailability::Ready;
        launcher.refresh(&cfg, &ctx, false);
        assert_ne!(launcher.status(true), notice);
    }

    #[test]
    fn pins_file_rows_by_keyboard_only_while_the_plugin_is_enabled() {
        let mut cfg = Config::from_text("[plugins]\napp_search = false\nfile_search = false\n");
        let ctx = Context::default();
        let path = std::path::PathBuf::from(r"C:\Documents\demo.txt");
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.input = "/demo".into();
        launcher.results = vec![SearchResult {
            title: path.to_string_lossy().into_owned(),
            command: ResultCommand::Open(AppTarget::File(path.clone())),
        }];
        let pin_keys = || {
            [true, false].into_iter().map(|pressed| egui::Event::Key {
                key: Key::D,
                physical_key: None,
                modifiers: egui::Modifiers::CTRL,
                pressed,
                repeat: false,
            }).collect()
        };
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        let action = frame(&mut launcher, &cfg, &ctx, pin_keys(), &[]);
        let Action::SetPinned(app, true) = action else { panic!("expected pin action") };
        assert_eq!(app.path, path);
        assert_eq!(app.name, "demo.txt");
        assert!(cfg.add_pinned_app(app));
        let action = frame(&mut launcher, &cfg, &ctx, pin_keys(), &[]);
        assert!(matches!(action, Action::SetPinned(_, false)));
        cfg.plugins.set_enabled(keyhelm_plugin_api::pinned_apps::ID, false);
        assert!(matches!(frame(&mut launcher, &cfg, &ctx, pin_keys(), &[]), Action::Keep));
        assert_eq!(cfg.pinned_apps.len(), 1);
    }

    #[test]
    fn keeps_the_previous_list_until_the_plugin_answers() {
        let cfg = Config::from_text("[plugins]\napp_search = false\nscreen_search = false\n");
        let ctx = Context::default();
        let slow = Rc::new(RefCell::new(Slow { loading: true, ..Slow::default() }));
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.test_session(Box::new(SlowSearch(slow.clone())));
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        // 第一个字母：插件还在查，手头没有行，不能提示“没有匹配的结果”。
        frame(&mut launcher, &cfg, &ctx, vec![egui::Event::Text("g".into())], &[]);
        assert_eq!(launcher.text(), "g");
        assert_eq!(launcher.count(), 0);
        assert_eq!(launcher.status(false), None);
        // 插件回复两行。
        slow.borrow_mut().loading = false;
        slow.borrow_mut().ids = vec!["a", "b"];
        slow.borrow_mut().change = SearchChange::Query;
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        assert_eq!(launcher.count(), 2);
        assert_eq!(launcher.status(false), None);
        // 再敲一个字母，插件又要查：上一轮的两行留在屏幕上，仍然不提示。
        slow.borrow_mut().loading = true;
        slow.borrow_mut().ids = Vec::new();
        frame(&mut launcher, &cfg, &ctx, vec![egui::Event::Text("i".into())], &[]);
        assert_eq!(launcher.text(), "gi");
        assert_eq!(launcher.count(), 2);
        assert_eq!(launcher.status(false), None);
        // 占位的旧列表是上一个输入的结果，不能执行。
        assert!(matches!(
            frame(&mut launcher, &cfg, &ctx, vec![key(Key::Enter, true), key(Key::Enter, false)], &[]),
            Action::Keep
        ));
        // 插件答完确实是空的，这时才提示。
        slow.borrow_mut().loading = false;
        slow.borrow_mut().change = SearchChange::Query;
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        assert_eq!(launcher.count(), 0);
        assert_eq!(launcher.status(false), Some("没有匹配的结果"));
        // 有最终结果时回车照常执行。
        slow.borrow_mut().ids = vec!["a"];
        slow.borrow_mut().change = SearchChange::Query;
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        assert!(matches!(
            frame(&mut launcher, &cfg, &ctx, vec![key(Key::Enter, true), key(Key::Enter, false)], &[]),
            Action::Run(id) if &*id == "a"
        ));
    }

    #[test]
    fn fresh_rows_are_runnable_while_the_plugin_adds_more() {
        let cfg = Config::from_text("[plugins]\napp_search = false\nscreen_search = false\n");
        let ctx = Context::default();
        let slow = Rc::new(RefCell::new(Slow {
            ids: vec!["a"],
            loading: true,
            ..Slow::default()
        }));
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        launcher.test_session(Box::new(SlowSearch(slow)));
        frame(&mut launcher, &cfg, &ctx, Vec::new(), &[]);
        frame(&mut launcher, &cfg, &ctx, vec![egui::Event::Text("a".into())], &[]);
        // 插件同步给了行、只是后台还在补充：这是当前输入的结果，可以直接执行。
        assert_eq!(launcher.count(), 1);
        assert!(matches!(
            frame(&mut launcher, &cfg, &ctx, vec![key(Key::Enter, true), key(Key::Enter, false)], &[]),
            Action::Run(id) if &*id == "a"
        ));
    }
}
