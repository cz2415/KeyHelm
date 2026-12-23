//! egui 启动器。宿主持有搜索和面板会话，插件只返回内容和动作。

use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

use egui::{Context, Key, Ui};

use crate::commands::{self, CommandRow, ResultCommand};
use crate::config::Config;
use crate::keys::tr;
use crate::main_push::{self, Item, Job, Selection, Target};
use crate::plugin_panel::Panel;
use crate::search::{self, SearchChange, SearchResponse, SearchResult, SearchSession};

mod icons;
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
    focus: bool,
    explicit_push: Option<Target>,
    push: Option<PushSearch>,
    opening: Option<mpsc::Receiver<bool>>,
    note: Option<&'static str>,
    composing: bool,
    pending_space: bool,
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
        Self {
            previous,
            lifetime,
            sessions,
            rows: commands::rows(cfg),
            input: String::new(),
            selected: 0,
            results: Vec::new(),
            list: ListState::Current,
            icons: None,
            focus: true,
            explicit_push: None,
            push: None,
            opening: None,
            note: None,
            composing: false,
            pending_space: false,
        }
    }

    /// Remap 的 Leader 空格可能仍以原生事件到达搜索框。把它的文字留到抬起再提交。
    pub(crate) fn filter_space_input(
        &mut self,
        ctx: &Context,
        input: &mut egui::RawInput,
        enabled: bool,
    ) {
        use egui::Event;

        let editing =
            self.focus || ctx.memory(|memory| memory.has_focus(egui::Id::unique(SEARCH_INPUT_ID)));
        if !enabled || !input.focused || !editing {
            self.pending_space = false;
            return;
        }

        let mut from_space_press = false;
        input.events.retain_mut(|event| {
            // egui-winit 在同一批事件里先发送按键，再发送对应文字。
            let follows_space = std::mem::take(&mut from_space_press);
            match event {
                Event::Key {
                    key: Key::Space, pressed: true, modifiers, ..
                } if !modifiers.alt && !modifiers.ctrl && !modifiers.command && !modifiers.mac_cmd => {
                    from_space_press = true;
                    false
                }
                Event::Text(text) if follows_space && text.as_str() == " " => {
                    self.pending_space = true;
                    false
                }
                Event::Key { key: Key::Space, pressed: false, .. }
                    if std::mem::take(&mut self.pending_space) =>
                {
                    *event = Event::Text(" ".to_owned());
                    true
                }
                Event::WindowFocused(false) => {
                    self.pending_space = false;
                    true
                }
                _ => true,
            }
        });
    }

    /// 重开当前搜索提供者，停用或刷新插件时让旧任务失效。
    pub(crate) fn apply_config(&mut self, cfg: &Config, providers_changed: bool, ctx: &Context) {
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
        } else if self.opening.is_some() {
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
        if let Some(opening) = &self.opening {
            match opening.try_recv() {
                Ok(true) => return Action::Dismiss,
                Ok(false) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.opening = None;
                    self.note = Some(tr(
                        cfg.is_en(),
                        "无法启动所选应用",
                        "Could not launch the selected app",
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
        if let ResultCommand::Registered(id) = command {
            return self.command(cfg, id, ctx);
        }
        if self.opening.is_none() {
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            if std::thread::Builder::new()
                .name("launcher-open".into())
                .spawn(move || {
                    let _ = tx.send(command.execute());
                    wake.request_repaint();
                })
                .is_ok()
            {
                self.opening = Some(rx);
            } else {
                self.note = Some(tr(
                    cfg.is_en(),
                    "无法启动所选应用",
                    "Could not launch the selected app",
                ));
            }
        }
        Action::Keep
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
                #[cfg(test)]
                if let egui::Event::Key { key, pressed, modifiers, .. } = event {
                    crate::desktop_ui::test_note(&format!("key {key:?} pressed={pressed} {modifiers:?}"));
                }
                if let egui::Event::Ime(ime) = event {
                    #[cfg(test)]
                    crate::desktop_ui::test_note(&format!("ime {ime:?}"));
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
        let navigate = !(composing || self.composing);
        let take = |input: &mut egui::InputState, key: Key| {
            (navigate || injected.contains(&key)) && input.consume_key(egui::Modifiers::NONE, key)
        };
        let (escape, up, down, enter) = ui.input_mut(|input| {
            (
                take(input, Key::Escape),
                take(input, Key::ArrowUp),
                take(input, Key::ArrowDown),
                take(input, Key::Enter),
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
                                "搜索应用，或输入 @ 搜索命令",
                                "Search apps, or type @ for commands",
                            )),
                    )
                },
            )
            .inner;
        if std::mem::take(&mut self.focus) {
            edit.request_focus();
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
                                            let button = match icon {
                                                Some(image) => egui::Button::new((image, label)),
                                                None => egui::Button::new(label),
                                            };
                                            let row = ui.add_sized(
                                                [ui.available_width(), 26.0],
                                                button.selected(self.selected == index),
                                            );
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
    }

    impl SearchSession for SlowSearch {
        fn search(&mut self, _query: &str, _limit: usize) -> SearchResponse {
            let slow = self.0.borrow();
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

    /// 用原生按键和文字事件模拟跨帧长按，检查搜索框收到的实际文字。
    #[test]
    fn search_inserts_only_one_space_when_leader_is_released() {
        let cfg = Config::from_text("[plugins]\napp_search=false\n");
        let ctx = Context::default();
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        let mut render = |events| {
            let mut input = egui::RawInput { events, focused: true, ..Default::default() };
            launcher.filter_space_input(&ctx, &mut input, true);
            frame(&mut launcher, &cfg, &ctx, input.events, &[]);
            launcher.text()
        };
        let press = || [key(Key::Space, true), egui::Event::Text(" ".to_owned())];
        render(Vec::new());
        assert_eq!(render(vec![egui::Event::Text("ab".to_owned())]), "ab");
        assert_eq!(render(vec![key(Key::ArrowLeft, true), key(Key::ArrowLeft, false)]), "ab");
        assert_eq!(render(press().to_vec()), "ab");
        assert_eq!(render(press().into_iter().chain(press()).collect()), "ab");
        assert_eq!(render(vec![key(Key::Space, false)]), "a b");
        // 快速点按时，按下、文字、抬起可出现在同一帧。
        assert_eq!(render(press().into_iter().chain([key(Key::Space, false)]).collect()), "a  b");
    }

    /// 窗口失焦会清除暂存空格，输入法提交和非按键产生的文字照常通过。
    #[test]
    fn search_space_filter_clears_on_focus_loss_and_preserves_ime_text() {
        let cfg = Config::from_text("[plugins]\napp_search=false\n");
        let ctx = Context::default();
        let mut launcher = Launcher::new(&cfg, 0, &ctx);
        let space = egui::Event::Text(" ".to_owned());
        let down = key(Key::Space, true);
        let up = key(Key::Space, false);
        let mut input = egui::RawInput { focused: true, ..Default::default() };

        input.events = vec![down.clone(), space.clone()];
        launcher.filter_space_input(&ctx, &mut input, false);
        assert_eq!(input.events, [down.clone(), space.clone()]);

        let commit = egui::Event::Ime(egui::ImeEvent::Commit("候选".to_owned()));
        input.events.extend([commit.clone(), egui::Event::WindowFocused(false), up.clone(), space.clone()]);
        launcher.filter_space_input(&ctx, &mut input, true);
        assert_eq!(input.events, [commit, egui::Event::WindowFocused(false), up, space]);
    }

    #[test]
    fn mapped_keys_navigate_while_the_ime_is_composing() {
        let cfg = Config::from_text("[plugins]\napp_search=false\nscreen_search=false\n");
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
        let cfg = Config::from_text(concat!(
            "[plugins]\napp_search=false\nscreen_search=false\n",
            "[command.user.wx1]\nname = wx1\naction = {run:a.exe}\n",
            "[command.user.wx2]\nname = wx2\naction = {run:b.exe}\n",
        ));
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

    #[test]
    fn keeps_the_previous_list_until_the_plugin_answers() {
        let cfg = Config::from_text("[plugins]\napp_search=false\nscreen_search=false\n");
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
        let cfg = Config::from_text("[plugins]\napp_search=false\nscreen_search=false\n");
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
