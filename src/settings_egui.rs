//! KeyHelm 的 egui 设置。普通表单先编辑草稿，插件启停和插件字段独立保存。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{
    ComboBox, DragValue, Frame, Key, Margin, Modifiers, RichText, ScrollArea, TextEdit, Ui,
};
use windows::Win32::Foundation::HWND;

use crate::config::{self, Config, Theme};
use crate::keys::{self, tr};
use crate::plugins::remap;

#[path = "settings_egui/commands.rs"]
mod commands;
#[path = "settings_egui/home.rs"]
mod home;
#[path = "settings_egui/look.rs"]
mod look;
#[path = "settings_egui/pinned_apps.rs"]
mod pinned_apps;
#[path = "settings_egui/plugins.rs"]
mod plugins;
#[path = "settings_egui/preview.rs"]
mod preview;
#[path = "settings_egui/recording.rs"]
pub(crate) mod recording;
#[path = "settings_egui/shortcuts.rs"]
mod shortcuts;

pub(crate) use look::visuals as app_visuals;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Shortcuts,
    General,
    Appearance,
    Plugins,
    Commands,
    PinnedApps,
    Home,
}

const PAGES: [Page; 7] = [
    Page::General,
    Page::Appearance,
    Page::Shortcuts,
    Page::Plugins,
    Page::Commands,
    Page::Home,
    Page::PinnedApps,
];

impl Page {
    /// 侧栏和 Ctrl+Tab 使用同一份启用状态。
    fn available(self, config: &Config) -> bool {
        match self {
            Self::Home => !config.home_sections().is_empty(),
            Self::PinnedApps => config.plugins.pinned_apps_enabled(),
            _ => true,
        }
    }

    fn label(self, en: bool) -> &'static str {
        match self {
            Self::Shortcuts => tr(en, "快捷键", "Shortcuts"),
            Self::General => tr(en, "常规", "General"),
            Self::Appearance => tr(en, "外观", "Appearance"),
            Self::Plugins => tr(en, "插件", "Plugins"),
            Self::Commands => tr(en, "命令", "Commands"),
            Self::PinnedApps => crate::pinned_apps::label(en),
            Self::Home => tr(en, "启动器首页", "Launcher home"),
        }
    }

    fn icon(self) -> look::Icon {
        match self {
            Self::General => look::Icon::General,
            Self::Appearance => look::Icon::Appearance,
            Self::Shortcuts => look::Icon::Shortcuts,
            Self::Plugins => look::Icon::Plugins,
            Self::Commands => look::Icon::Commands,
            Self::PinnedApps => look::Icon::PinnedApps,
            Self::Home => look::Icon::Home,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordTarget {
    Launcher,
    Trigger,
    Move,
    Leader,
    Shortcut,
}

struct KeyFields {
    launcher: String,
    trigger: String,
    move_key: String,
    leader: String,
}

impl KeyFields {
    /// 允许用户输入尚未填完的组合键，保存时才替换设置中的键码。
    fn new(cfg: &Config) -> Self {
        Self {
            launcher: cfg
                .launcher
                .as_ref()
                .map(keys::chord_text)
                .unwrap_or_default(),
            trigger: keys::key_name(cfg.trigger),
            move_key: keys::key_name(cfg.move_key),
            leader: cfg.leader.map(keys::key_name).unwrap_or_default(),
        }
    }

    /// 复用运行时键名解析并校验互斥的物理键。
    fn apply(&self, cfg: &mut Config) -> Result<(), String> {
        let en = cfg.is_en();
        cfg.launcher = keys::parse_launcher_shortcut(&self.launcher, en)?;
        if cfg.plugins.active("screen_search") {
            cfg.trigger = parse_key(
                &self.trigger,
                tr(en, "标签模式触发键", "Label mode trigger"),
                en,
            )?
            .unwrap_or(cfg.trigger);
        }
        if cfg.plugins.mouse_enabled() {
            cfg.move_key = parse_key(&self.move_key, tr(en, "按住移动键", "Hold to move"), en)?
                .unwrap_or(cfg.move_key);
        }
        if cfg.plugins.remap_enabled() {
            cfg.leader = if self.leader.trim().eq_ignore_ascii_case("none") {
                None
            } else {
                parse_key(&self.leader, "Leader", en)?
            };
            if cfg.plugins.active("screen_search") && cfg.leader == Some(cfg.trigger) {
                return Err(tr(
                    en,
                    "标签模式触发键和 Leader 不能相同。",
                    "The label mode trigger and Leader must differ.",
                )
                .into());
            }
            if cfg.plugins.mouse_enabled() && cfg.leader == Some(cfg.move_key) {
                return Err(tr(
                    en,
                    "移动键和 Leader 不能相同。",
                    "The move key and Leader must differ.",
                )
                .into());
            }
        }
        Ok(())
    }
}

/// 设置窗口会话，可在一个 egui 视口中保持多页草稿。
pub(crate) struct SettingsUi {
    applied: Config,
    draft: Config,
    key_fields: KeyFields,
    page: Page,
    commands: commands::Editor,
    shortcuts: shortcuts::Editor,
    plugins: plugins::Editor,
    pinned_apps: pinned_apps::Editor,
    pins_conflict: bool,
    home_conflict: bool,
    recording: Option<(RecordTarget, recording::Recording)>,
    recording_window: HWND,
    error: String,
    saved_until: Option<Instant>,
    close_requested: bool,
    caption_theme: Option<Theme>,
}

impl SettingsUi {
    /// 创建会话时只复制设置，插件目录留到插件页首次打开时读取。
    pub(crate) fn new(cfg: Config) -> Self {
        Self {
            key_fields: KeyFields::new(&cfg),
            applied: cfg.clone(),
            draft: cfg,
            page: Page::General,
            commands: commands::Editor::default(),
            shortcuts: shortcuts::Editor::default(),
            plugins: plugins::Editor::default(),
            pinned_apps: pinned_apps::Editor::default(),
            pins_conflict: false,
            home_conflict: false,
            recording: None,
            recording_window: HWND::default(),
            error: String::new(),
            saved_until: None,
            close_requested: false,
            caption_theme: None,
        }
    }

    /// 首次从程序入口打开空宿主时，直接显示插件市场。
    pub(crate) fn show_plugins(&mut self) {
        self.page = Page::Plugins;
    }

    /// 从启动器打开固定项目管理页，沿用切页时的草稿提交规则。
    pub(crate) fn show_pinned_apps(&mut self) {
        self.change_page(Page::PinnedApps);
    }

    /// 外部重载与插件即时保存都应保留常规设置和编辑中的命令草稿。
    pub(crate) fn apply_config(&mut self, cfg: &Config) {
        if self.draft.speed == self.applied.speed {
            self.draft.speed = cfg.speed;
        }
        if self.draft.leader_wait == self.applied.leader_wait {
            self.draft.leader_wait = cfg.leader_wait;
        }
        if self.draft.theme == self.applied.theme {
            self.draft.theme = cfg.theme;
        }
        self.sync_launcher_preferences(cfg);
        copy_label_style(&mut self.draft, cfg);
        self.draft.merge_plugin_preferences(cfg.clone());
        self.applied = cfg.clone();
        if !self.page.available(cfg) {
            self.change_page(Page::Plugins);
        }
    }

    /// 收到外部保存时，保留固定项和首页布局页中各自未保存的编辑。
    fn sync_launcher_preferences(&mut self, cfg: &Config) {
        sync_preference(
            &mut self.draft.pinned_apps,
            &mut self.applied.pinned_apps,
            &cfg.pinned_apps,
            &mut self.pins_conflict,
        );
        sync_preference(
            &mut self.draft.home,
            &mut self.applied.home,
            &cfg.home,
            &mut self.home_conflict,
        );
    }

    /// 由视口宿主执行设置页的主动关闭。
    pub(crate) fn take_close_request(&mut self) -> bool {
        std::mem::take(&mut self.close_requested)
    }

    /// 将录制绑定到设置本身的原生窗口。
    pub(crate) fn set_recording_window(&mut self, hwnd: HWND) {
        self.recording_window = hwnd;
    }

    /// 一次刷新中读取录制和插件操作，返回配置是否已写入磁盘。
    pub(crate) fn ui(&mut self, ui: &mut Ui) -> bool {
        self.poll_recording();
        let shortcuts = ui.input_mut(|input| {
            let save = input.consume_key(Modifiers::CTRL, Key::S);
            let new = input.consume_key(Modifiers::CTRL, Key::N);
            let backward = input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
            let forward = !backward && input.consume_key(Modifiers::CTRL, Key::Tab);
            (save, new, backward, forward)
        });
        if shortcuts.2 || shortcuts.3 {
            let pages: Vec<_> = PAGES
                .into_iter()
                .filter(|page| page.available(&self.applied))
                .collect();
            let position = pages
                .iter()
                .position(|&page| page == self.page)
                .unwrap_or(0);
            let step = if shortcuts.2 { pages.len() - 1 } else { 1 };
            self.change_page(pages[(position + step) % pages.len()]);
        }
        if shortcuts.1 {
            match self.page {
                Page::Commands => self.new_command(),
                Page::PinnedApps => {
                    self.pinned_apps.add(&mut self.draft, self.applied.is_en(), pinned_apps::Picker::File);
                }
                _ => {
                    if self.change_page(Page::Shortcuts) {
                        let leader = self.effective_leader();
                        if self.shortcuts.begin_new(&mut self.draft, leader) {
                            self.recording = None;
                        }
                    }
                }
            }
        }
        let changed = ui
            .scope(|ui| {
                *ui.visuals_mut() = app_visuals(self.draft.theme);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                ui.spacing_mut().interact_size.y = 28.0;
                ui.spacing_mut().button_padding = egui::vec2(9.0, 5.0);
                let en = self.draft.is_en();
                self.navigation(ui, en);
                let save = self.footer(ui, en, shortcuts.0);
                let mut changed = false;
                egui::CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(ui.visuals().panel_fill)
                            .inner_margin(Margin::symmetric(22, 19)),
                    )
                    .show(ui, |ui| {
                        ui.label(RichText::new(self.page.label(en)).size(25.0).strong());
                        ui.add_space(8.0);
                        ScrollArea::vertical()
                            .id_salt(("settings-body", self.page.label(false)))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                changed |= self.page_ui(ui, en);
                            });
                    });
                // 内容处理完这一帧的输入以后再保存，Ctrl+S 不会漏掉最后一次编辑。
                if save {
                    changed |= self.save(Config::save);
                    // 底栏已在本帧绘制，从根视口唤醒设置窗口以显示本次结果。
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
                changed
            })
            .inner;
        self.sync_caption(ui.ctx());
        changed
    }

    /// 设置草稿每次改变主题时，同时更新当前视口的 Windows 标题栏。
    fn sync_caption(&mut self, ctx: &egui::Context) {
        let theme = self.draft.theme;
        if self.caption_theme != Some(theme) {
            self.caption_theme = Some(theme);
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if theme.is_dark() {
                egui::SystemTheme::Dark
            } else {
                egui::SystemTheme::Light
            }));
        }
    }

    /// 侧栏保持主功能可见，切页时保留每一页的编辑草稿。
    fn navigation(&mut self, ui: &mut Ui, en: bool) {
        egui::Panel::left("settings-nav")
            .resizable(false)
            .exact_size(156.0)
            .frame(
                Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .inner_margin(Margin::symmetric(12, 18)),
            )
            .show(ui, |ui| {
                ui.label(RichText::new("KeyHelm").size(19.0).strong());
                ui.add_space(13.0);
                for page in PAGES {
                    if !page.available(&self.applied) {
                        continue;
                    }
                    if look::nav_item(ui, page.label(en), page.icon(), self.page == page).clicked()
                    {
                        self.change_page(page);
                    }
                }
            });
    }

    /// 底栏保留保存、关闭和复制配置路径三个可操作入口。
    fn footer(&mut self, ui: &mut Ui, en: bool, save_key: bool) -> bool {
        let mut save = save_key;
        egui::Panel::bottom("settings-footer")
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(ui.visuals().window_fill)
                    .inner_margin(Margin::symmetric(20, 10)),
            )
            .show(ui, |ui| {
                if !self.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.error);
                }
                ui.horizontal(|ui| {
                    let path = config::path_label();
                    if ui
                        .link("KeyHelm.toml")
                        .on_hover_text(format!(
                            "{}\n{path}",
                            tr(en, "点击复制配置路径", "Click to copy configuration path"),
                        ))
                        .clicked()
                    {
                        ui.ctx().copy_text(path.into_owned());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        save |= ui
                            .add(look::primary(tr(en, "保存设置", "Save settings")))
                            .clicked();
                        if ui
                            .add(
                                egui::Button::new(tr(en, "关闭", "Close"))
                                    .min_size(egui::vec2(68.0, 31.0)),
                            )
                            .clicked()
                        {
                            self.recording = None;
                            self.close_requested = true;
                        }
                        if let Some(remaining) = self.saved_until
                            .and_then(|until| until.checked_duration_since(Instant::now()))
                            .filter(|remaining| !remaining.is_zero())
                        {
                            ui.label(tr(en, "已保存", "Settings saved"));
                            ui.ctx().request_repaint_after_for(remaining, egui::ViewportId::ROOT);
                        }
                    });
                });
            });
        save
    }

    /// 为当前页面绘制内容，插件即时保存不会覆盖宿主草稿。
    fn page_ui(&mut self, ui: &mut Ui, en: bool) -> bool {
        match self.page {
            Page::Shortcuts => {
                let leader = self.effective_leader();
                let recording = self
                    .recording
                    .as_ref()
                    .is_some_and(|(target, _)| *target == RecordTarget::Shortcut);
                match self.shortcuts.ui(ui, &mut self.draft, leader, recording) {
                    shortcuts::Recording::Toggle => self.record(
                        RecordTarget::Shortcut, leader, ui.ctx(),
                    ),
                    shortcuts::Recording::Cancel => self.recording = None,
                    shortcuts::Recording::Keep => {}
                }
            }
            Page::General => self.general_ui(ui, en),
            Page::Appearance => look::card(ui, tr(en, "窗口主题", "Window theme"), |ui| {
                ui.weak(tr(
                    en,
                    "应用于启动器、设置和插件窗口。",
                    "Applies to the launcher, settings, and plugin windows.",
                ));
                ui.add_space(6.0);
                look::theme_picker(ui, &mut self.draft.theme, en);
            }),
            Page::Plugins => {
                if let Some(cfg) = self.plugins.ui(ui, &self.applied, en) {
                    self.apply_config(&cfg);
                    return true;
                }
            }
            Page::Commands => self.commands_ui(ui),
            Page::Home => {
                if self.home_conflict {
                    ui.colored_label(ui.visuals().error_fg_color, home::conflict(en));
                    if ui.button(tr(en, "载入保存的布局", "Reload saved layout")).clicked() {
                        self.draft.home.clone_from(&self.applied.home);
                        self.home_conflict = false;
                        self.error.clear();
                    }
                }
                home::editor(ui, &mut self.draft, en);
            }
            Page::PinnedApps => {
                if self.pins_conflict {
                    ui.colored_label(ui.visuals().error_fg_color, pinned_apps::conflict(en));
                    if ui.button(tr(en, "载入已保存的列表", "Reload saved list")).clicked() {
                        self.draft.pinned_apps.clone_from(&self.applied.pinned_apps);
                        self.pins_conflict = false;
                        self.error.clear();
                    }
                }
                self.pinned_apps.ui(ui, &mut self.draft, en);
            }
        }
        false
    }

    /// 离开编辑后提交完整的命令，快捷键草稿留给用户继续编辑。
    fn change_page(&mut self, page: Page) -> bool {
        if !page.available(&self.applied) {
            return false;
        }
        if self.page != page && self.page == Page::Commands && !self.commit_command() {
            return false;
        }
        if self.page == Page::Shortcuts && page == Page::Commands {
            // 命令的删除检查能看到当前可提交的快捷键，未填完的项仍可切页。
            let leader = self.effective_leader();
            let _ = self.shortcuts.commit_with_leader(&mut self.draft, leader);
        }
        if self.page != page {
            self.recording = None;
            if self.page == Page::Plugins {
                self.plugins.leave();
            }
            if self.page == Page::PinnedApps {
                self.pinned_apps.leave();
            }
            self.error.clear();
            self.page = page;
        }
        true
    }

    /// 输入中的 Leader 有效时，快捷键录制和预览应使用它。
    fn effective_leader(&self) -> Option<u16> {
        let leader = self.key_fields.leader.trim();
        if leader.is_empty() || leader.eq_ignore_ascii_case("none") {
            None
        } else {
            keys::parse_key(leader).or(self.draft.leader)
        }
    }

    /// 保存新命令名并同步快捷键页仍在编辑的引用。
    fn commit_command(&mut self) -> bool {
        match self.commands.commit(&mut self.draft) {
            Ok(rename) => {
                if let Some((old, new)) = rename {
                    self.shortcuts.rename_command(&old, &new);
                }
                self.error.clear();
                true
            }
            Err(error) => {
                self.error = error;
                false
            }
        }
    }

    fn new_command(&mut self) {
        if self.commit_command() {
            self.commands.new_command();
        }
    }

    /// 命令选择与保存共用一次校验，不丢弃无效字段。
    fn commands_ui(&mut self, ui: &mut Ui) {
        match self.commands.ui(ui, &self.draft) {
            Some(commands::Action::Select(id)) if self.commit_command() => {
                self.commands.select(Some(&id), &self.draft)
            }
            Some(commands::Action::New) => self.new_command(),
            Some(commands::Action::Delete(id)) => match self.draft.remove_user_command(&id) {
                Ok(()) => {
                    self.commands.select(None, &self.draft);
                    self.error.clear();
                }
                Err(error) => self.error = error,
            },
            _ => {}
        }
        if self.commands.reverted() {
            self.error.clear();
        }
    }

    /// 各页数据完成校验后一次持久化，成功后留在当前页并更新草稿基准。
    fn save(&mut self, persist: impl FnOnce(&Config) -> std::io::Result<PathBuf>) -> bool {
        self.saved_until = None;
        if !self.commit_command() {
            self.page = Page::Commands;
            return false;
        }
        let mut cfg = self.draft.clone();
        if let Err(error) = self.key_fields.apply(&mut cfg) {
            self.page = Page::General;
            self.error = error;
            return false;
        }
        if let Err(error) = self.shortcuts.commit(&mut cfg) {
            self.page = Page::Shortcuts;
            self.error = error;
            return false;
        }
        // 后续校验或磁盘写入失败后仍须保留已提交到草稿的快捷键。
        self.draft.maps.clone_from(&cfg.maps);
        self.draft.scoped_maps.clone_from(&cfg.scoped_maps);
        if cfg.launcher.is_some_and(|launcher| {
            cfg.maps.iter().map(|(trigger, _)| trigger)
                .chain(cfg.scoped_maps.iter().map(|(_, trigger, _)| trigger)).any(|trigger| {
                    keys::parse_chord(remap::split_pass(trigger).0, cfg.leader, cfg.is_en())
                        .is_ok_and(|chord| remap::launcher_conflicts(launcher, chord, cfg.leader))
                })
        }) {
            self.page = Page::General;
            self.error = tr(
                cfg.is_en(),
                "输入框入口与已有快捷键冲突。",
                "The launcher shortcut conflicts with an existing binding.",
            )
            .into();
            return false;
        }
        if let Some(current) = Config::read_existing() {
            self.sync_launcher_preferences(&current);
            cfg.pinned_apps.clone_from(&self.draft.pinned_apps);
            cfg.home.clone_from(&self.draft.home);
            copy_label_style(&mut cfg, &current);
            cfg.merge_plugin_preferences(current);
        }
        let mut cfg = cfg.with_installed_plugins();
        let mut pending_pins = None;
        let mut pending_home = None;
        if self.home_conflict {
            if Page::Home.available(&self.applied) {
                self.change_page(Page::Home);
                return false;
            }
            // 此时页面因所有提供者停用而隐藏，仍可保存其他设置。
            pending_home = Some(std::mem::replace(&mut cfg.home, self.applied.home.clone()));
        }
        if self.pins_conflict {
            if self.applied.plugins.pinned_apps_enabled() {
                self.change_page(Page::PinnedApps);
                return false;
            }
            // 插件停用后仍允许保存其他设置，冲突草稿留到下次启用时处理。
            pending_pins = Some(std::mem::replace(
                &mut cfg.pinned_apps,
                self.applied.pinned_apps.clone(),
            ));
        }
        if let Err(error) = pinned_apps::normalize(&mut cfg) {
            if Page::PinnedApps.available(&self.applied) {
                self.page = Page::PinnedApps;
            }
            self.error = error.into();
            return false;
        }
        match persist(&cfg) {
            Ok(_) => {
                self.recording = None;
                self.draft.clone_from(&cfg);
                if let Some(pending) = pending_pins {
                    self.draft.pinned_apps = pending;
                }
                if let Some(pending) = pending_home {
                    self.draft.home = pending;
                }
                self.applied = cfg;
                self.saved_until = Some(Instant::now() + Duration::from_secs(3));
                true
            }
            Err(error) => {
                self.error = format!(
                    "{} ({error})",
                    tr(cfg.is_en(), "无法保存设置", "Could not save settings")
                );
                false
            }
        }
    }

    /// 常规页分开呈现宿主偏好、启动器入口和已启用的快捷操作。
    fn general_ui(&mut self, ui: &mut Ui, en: bool) {
        look::card(ui, tr(en, "语言", "Language"), |ui| {
            ComboBox::from_id_salt("language")
                .width(148.0)
                .selected_text(if en { "English" } else { "简体中文" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.draft.lang, "zh".into(), "简体中文");
                    ui.selectable_value(&mut self.draft.lang, "en".into(), "English");
                });
        });
        ui.add_space(4.0);
        look::card(ui, tr(en, "启动器", "Launcher"), |ui| {
            egui::Grid::new("settings-launcher-binding")
                .num_columns(2)
                .min_col_width(130.0)
                .spacing([18.0, 9.0])
                .show(ui, |ui| {
                    self.key_row(
                        ui,
                        RecordTarget::Launcher,
                        tr(en, "唤出快捷键", "Open launcher"),
                        en,
                    );
                });
        });
        let labels = self.draft.plugins.active("screen_search");
        let mouse = self.draft.plugins.mouse_enabled();
        let remap = self.draft.plugins.remap_enabled();
        if labels || mouse || remap {
            ui.add_space(4.0);
            look::card(ui, tr(en, "桌面控制", "Desktop controls"), |ui| {
                egui::Grid::new("settings-control-bindings")
                    .num_columns(2)
                    .min_col_width(130.0)
                    .spacing([18.0, 9.0])
                    .show(ui, |ui| {
                        if labels {
                            self.key_row(
                                ui,
                                RecordTarget::Trigger,
                                tr(en, "标签模式触发键", "Label mode trigger"),
                                en,
                            );
                        }
                        if mouse {
                            self.key_row(
                                ui,
                                RecordTarget::Move,
                                tr(en, "按住移动键", "Hold to move"),
                                en,
                            );
                            ui.label(tr(en, "指针移动速度", "Pointer speed"));
                            ui.add(
                                DragValue::new(&mut self.draft.speed)
                                    .range(10..=400)
                                    .suffix(" %"),
                            );
                            ui.end_row();
                        }
                        if remap {
                            self.key_row(
                                ui,
                                RecordTarget::Leader,
                                tr(en, "Leader 键", "Leader key"),
                                en,
                            );
                            ui.label(tr(en, "Leader 按住时长", "Leader delay"));
                            ui.add(
                                DragValue::new(&mut self.draft.leader_wait)
                                    .range(0..=500)
                                    .suffix(" ms"),
                            );
                            ui.end_row();
                        }
                    });
            });
        }
    }

    /// 键名可录制或手填，输入栏与按钮使用同一草稿。
    fn key_row(&mut self, ui: &mut Ui, target: RecordTarget, label: &str, en: bool) {
        ui.label(label);
        let value = match target {
            RecordTarget::Launcher => &mut self.key_fields.launcher,
            RecordTarget::Trigger => &mut self.key_fields.trigger,
            RecordTarget::Move => &mut self.key_fields.move_key,
            RecordTarget::Leader => &mut self.key_fields.leader,
            RecordTarget::Shortcut => return,
        };
        let recording = self
            .recording
            .as_ref()
            .is_some_and(|(pending, _)| *pending == target);
        let mut start = false;
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(value).desired_width(160.0));
            start = ui.button(record_label(recording, en)).clicked();
        });
        if start {
            self.record(target, None, ui.ctx());
        }
        ui.end_row();
    }

    /// 同步开启录制会话，原生消息保留 egui 键盘事件不携带的左右修饰键信息。
    fn record(&mut self, target: RecordTarget, leader: Option<u16>, ctx: &egui::Context) {
        self.error.clear();
        if self
            .recording
            .take()
            .is_some_and(|(pending, _)| pending == target)
        {
            return;
        }
        let chord = matches!(target, RecordTarget::Launcher | RecordTarget::Shortcut);
        if let Some(recording) = recording::Recording::start(self.recording_window, ctx, chord, leader) {
            self.recording = Some((target, recording));
        } else {
            self.error = tr(
                self.draft.is_en(),
                "无法开始按键录制。",
                "Could not start keyboard recording.",
            )
            .into();
        }
    }

    /// 回填当前录制字段，取消或失焦时释放同一窗口的会话。
    fn poll_recording(&mut self) {
        let Some((target, recording)) = &self.recording else {
            return;
        };
        let target = *target;
        let outcome = recording.outcome();
        if outcome == recording::Outcome::Pending {
            return;
        }
        self.recording = None;
        let (key, mods) = match outcome {
            recording::Outcome::Captured(key, mods) => (key, mods),
            recording::Outcome::LostFocus => {
                self.error = tr(self.draft.is_en(), "设置窗口失去焦点，录制已取消。", "Recording cancelled when Settings lost focus.").into();
                return;
            }
            recording::Outcome::TimedOut => {
                self.error = tr(self.draft.is_en(), "录制超时，未收到完整的组合键。", "Recording timed out before a complete shortcut was received.").into();
                return;
            }
            recording::Outcome::Pending | recording::Outcome::Cancelled => return,
        };
        match target {
            RecordTarget::Launcher => self.key_fields.launcher = recorded_chord(key, mods, None),
            RecordTarget::Shortcut => {
                let leader = self.effective_leader();
                self.shortcuts
                    .set_trigger(recorded_chord(key, mods, leader));
            }
            RecordTarget::Trigger => self.key_fields.trigger = keys::key_name(key),
            RecordTarget::Move => self.key_fields.move_key = keys::key_name(key),
            RecordTarget::Leader => self.key_fields.leader = keys::key_name(key),
        }
    }
}

/// 使用和配置文件相同的组合键规则，将专用 Leader 录制位还原为文本写法。
fn recorded_chord(key: u16, mods: u16, leader: Option<u16>) -> String {
    let leader_main = leader == Some(key);
    keys::chord_text(&keys::Chord {
        leader: leader_main || mods & keys::REC_LEADER != 0,
        mods: mods & !keys::REC_LEADER,
        key: if leader_main { 0 } else { key },
        exact_key: !leader_main && keys::trigger_mod(key) & keys::SIDE_MODS != 0,
        double: false,
    })
}

fn record_label(recording: bool, en: bool) -> &'static str {
    if recording {
        tr(en, "取消录制", "Cancel recording")
    } else {
        tr(en, "录制", "Record")
    }
}

/// 在筛选框中用方向键浏览结果，保留输入焦点以便继续筛选。
fn filter_direction(response: &egui::Response) -> Option<bool> {
    if !response.has_focus() {
        return None;
    }
    response.ctx.input_mut(|input| {
        [Key::ArrowUp, Key::ArrowDown]
            .into_iter()
            .find(|key| input.consume_key(Modifiers::NONE, *key))
            .map(|key| key == Key::ArrowUp)
    })
}

/// 第一项和最后一项可双向循环。没有当前选择时直接从相应一端开始。
fn adjacent_index(len: usize, current: Option<usize>, backwards: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, backwards) {
        (Some(index), true) => (index + len - 1) % len,
        (Some(index), false) => (index + 1) % len,
        (None, true) => len - 1,
        (None, false) => 0,
    })
}

fn parse_key(text: &str, label: &str, en: bool) -> Result<Option<u16>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    keys::parse_key(text)
        .map(Some)
        .ok_or_else(|| format!("{label}: {} {text}", tr(en, "不认识", "unknown key")))
}

/// 宿主保存只合并插件已持久化的标签设置，不覆盖插件页的独立修改。
fn copy_label_style(target: &mut Config, source: &Config) {
    target.mask = source.mask;
    target.pill = source.pill;
    target.ink = source.ink;
    target.tile = source.tile;
    target.font.clone_from(&source.font);
    target.font_px = source.font_px;
    target.radius = source.radius;
    target.pad = source.pad;
}

/// 当前草稿未改或内容一致时接收最新值，其他并发编辑交给设置页处理。
fn sync_preference<T: PartialEq + Clone>(draft: &mut T, applied: &mut T, current: &T, conflict: &mut bool) {
    if *draft == *applied || *draft == *current {
        draft.clone_from(current);
        *conflict = false;
    } else if *applied != *current {
        *conflict = true;
    }
    applied.clone_from(current);
}

/// 借用 Windows 的标准文件选择器，应用设置控件本身由 egui 绘制。
fn choose_file(filter: &str, title: &str) -> Option<PathBuf> {
    choose_file_dialog(filter, title, false)
}

/// 固定项目需要保留 .lnk 本身，打开时才能沿用它的参数和工作目录。
fn choose_file_dialog(filter: &str, title: &str, keep_shortcuts: bool) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    let filter: Vec<u16> = filter.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let mut path = vec![0u16; 32768];
    let mut flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if keep_shortcuts {
        flags |= OFN_NODEREFERENCELINKS;
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: unsafe { GetForegroundWindow() },
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: flags,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        let end = path.iter().position(|&unit| unit == 0)?;
        Some(PathBuf::from(std::ffi::OsString::from_wide(&path[..end])))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pinned_apps::PinnedApp;

    #[test]
    fn saving_settings_keeps_the_current_page_open_for_more_edits() {
        let mut settings = SettingsUi::new(Config::default());
        settings.page = Page::Appearance;
        settings.draft.theme = Theme::Dark;

        // 检查交给保存入口的设置，不写入用户实际的 TOML 文件。
        assert!(settings.save(|cfg| {
            assert_eq!(cfg.theme, Theme::Dark);
            Ok(PathBuf::new())
        }));
        assert!(settings.page == Page::Appearance);
        assert!(!settings.take_close_request());
        assert_eq!(settings.applied.theme, Theme::Dark);
        assert!(settings.saved_until.is_some_and(|until| until > Instant::now()));

        settings.draft.theme = Theme::Light;
        assert!(settings.save(|cfg| {
            assert_eq!(cfg.theme, Theme::Light);
            Ok(PathBuf::new())
        }));
        assert!(settings.page == Page::Appearance);
        assert!(!settings.take_close_request());

        // 后一次保存失败时，底栏不能继续显示前一次的成功提示。
        assert!(!settings.save(|_| Err(std::io::Error::other("write failed"))));
        assert!(settings.saved_until.is_none());
        assert!(settings.error.contains("write failed"));
    }

    /// 启用插件后才允许进入固定应用页，停用时回到插件管理。
    #[test]
    fn home_page_remains_available_when_its_only_section_is_hidden() {
        let mut cfg = Config::default();
        let mut settings = SettingsUi::new(cfg.clone());
        assert!(settings.change_page(Page::Home));
        cfg.set_home_section_visible("pinned_apps", false);
        settings.apply_config(&cfg);
        assert!(settings.page == Page::Home);
        assert!(!settings.draft.home_sections()[0].visible);

        cfg.plugins.set_enabled("pinned_apps", false);
        settings.apply_config(&cfg);
        assert!(settings.page == Page::Plugins);
        assert!(!Page::Home.available(&cfg));
    }

    #[test]
    fn home_preferences_keep_draft_when_an_external_edit_conflicts() {
        let mut cfg = Config::default();
        let mut settings = SettingsUi::new(cfg.clone());
        settings.draft.set_home_section_visible("pinned_apps", false);
        cfg.set_home_section_visible("fixture.recent", false);
        settings.apply_config(&cfg);
        assert!(settings.home_conflict);
        assert_eq!(settings.applied.home, cfg.home);
        assert!(!settings.draft.home_sections()[0].visible);
    }

    #[test]
    fn pinned_apps_page_follows_the_plugins_activation() {
        let mut cfg = Config::default();
        let mut settings = SettingsUi::new(cfg.clone());
        settings.show_pinned_apps();
        assert!(settings.page == Page::PinnedApps);

        cfg.plugins.set_enabled("pinned_apps", false);
        settings.apply_config(&cfg);
        assert!(settings.page == Page::Plugins);
        assert!(!settings.change_page(Page::PinnedApps));
    }

    /// 启动器追加条目后同步未修改的设置草稿，冲突时保留双方数据。
    #[test]
    fn external_pin_changes_preserve_the_draft() {
        let mut cfg = Config::default();
        let first = PinnedApp::new("One", PathBuf::from(r"C:\Programs\one.exe")).unwrap();
        let second = PinnedApp::new("Two", PathBuf::from(r"C:\Programs\two.exe")).unwrap();
        assert!(cfg.add_pinned_app(first.clone()));
        let mut settings = SettingsUi::new(cfg.clone());

        assert!(cfg.add_pinned_app(second.clone()));
        settings.apply_config(&cfg);
        assert_eq!(settings.draft.pinned_apps, [first.clone(), second]);
        assert!(!settings.pins_conflict);

        settings.draft.pinned_apps[0].name = "Edited here".into();
        cfg.pinned_apps.pop();
        settings.apply_config(&cfg);
        assert_eq!(settings.applied.pinned_apps, [first]);
        assert_eq!(settings.draft.pinned_apps[0].name, "Edited here");
        assert_eq!(settings.draft.pinned_apps.len(), 2);
        assert!(settings.pins_conflict);
    }

    #[test]
    fn recorded_shortcut_preserves_leader_and_sided_modifier() {
        let leader = Some(0x20);
        let text = recorded_chord(0xA3, keys::REC_LEADER, leader);
        let chord = keys::parse_chord(&text, leader, false).unwrap();
        assert!(chord.leader && chord.exact_key);
        assert_eq!(chord.key, 0xA3);
    }

    #[test]
    fn general_fields_reject_a_shared_mouse_and_leader_key() {
        let mut cfg = Config::default();
        let mut fields = KeyFields::new(&cfg);
        fields.leader = "lwin".into();
        fields.move_key = "lwin".into();
        assert!(fields.apply(&mut cfg).is_err());
    }
}
