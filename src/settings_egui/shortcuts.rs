//! 原生快捷键配置的 egui 表单，动作解析和冲突规则与钩子共用。

use egui::{ComboBox, RichText, ScrollArea, TextEdit, Ui};

use crate::commands;
use crate::config::Config;
use crate::keys::{self, tr};
use crate::plugins::remap::{self, ApplicationScope, Mapping};
use crate::settings_action::{self as action, Kind};

use super::commands::list_style;

#[path = "shortcuts/window_picker.rs"]
mod window_picker;

#[derive(Default)]
pub(super) struct Editor {
    filter: String,
    form: Option<Form>,
    error: String,
}

struct Form {
    index: Option<BindingIndex>,
    trigger: String,
    target: String,
    scope: ScopeForm,
    kind: Kind,
    double: bool,
    pass: bool,
    dirty: bool,
    focus_trigger: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum BindingIndex {
    Global(usize),
    Application(usize),
}

impl BindingIndex {
    /// 用原始配置加载绑定，避免丢失未编辑的旧格式。
    fn get(self, cfg: &Config) -> (Option<&ApplicationScope>, &str, &str) {
        match self {
            Self::Global(index) => {
                let (trigger, action) = &cfg.maps[index];
                (None, trigger, action)
            }
            Self::Application(index) => {
                let (scope, trigger, action) = &cfg.scoped_maps[index];
                (Some(scope), trigger, action)
            }
        }
    }

    /// 删除一条旧绑定。作用范围变更时也用这个操作移除旧条目。
    fn remove(self, cfg: &mut Config) {
        match self {
            Self::Global(index) => {
                cfg.maps.remove(index);
            }
            Self::Application(index) => {
                cfg.scoped_maps.remove(index);
            }
        }
    }

    /// 改变一条绑定的范围时，修正同一旧列表里后续条目的位置。
    fn after_move(self, from: Option<Self>, to: Option<Self>) -> Self {
        match (self, from, to) {
            (Self::Global(index), Some(Self::Global(old)), Some(Self::Application(_)))
                if index > old =>
            {
                Self::Global(index - 1)
            }
            (Self::Application(index), Some(Self::Application(old)), Some(Self::Global(_)))
                if index > old =>
            {
                Self::Application(index - 1)
            }
            _ => self,
        }
    }
}

#[derive(Default)]
struct ScopeForm {
    application: bool,
    exe: String,
    class: String,
    picker: window_picker::Picker,
}

impl ScopeForm {
    /// 读出必要字段供用户编辑。全局模式不保存应用字段。
    fn from_scope(scope: Option<&ApplicationScope>) -> Self {
        scope.map_or_else(Self::default, |scope| Self {
            application: true,
            exe: scope.exe().to_owned(),
            class: scope.class().to_owned(),
            picker: window_picker::Picker::default(),
        })
    }

    /// 与 INI 使用同一个校验规则，确保 UI 保存的范围能在重启后读回。
    fn parse(&self, en: bool) -> Result<Option<ApplicationScope>, String> {
        if self.application {
            ApplicationScope::new(&self.exe, &self.class, en).map(Some)
        } else {
            Ok(None)
        }
    }

    /// 绘制范围和窗口识别字段，返回本帧是否有改动。
    fn ui(&mut self, ui: &mut Ui, en: bool) -> bool {
        ui.label(RichText::new(tr(en, "生效范围", "Scope")).strong())
            .on_hover_text(tr(
                en,
                "同一个组合键，匹配的指定软件规则优先于全局规则。",
                "For the same shortcut, a matching app rule takes precedence over the global rule.",
            ));
        let previous = self.application;
        let scope_label = |application| {
            if application {
                tr(en, "指定软件", "Specific app")
            } else {
                tr(en, "全局", "Global")
            }
        };
        ComboBox::from_id_salt("shortcut-scope")
            .selected_text(scope_label(self.application))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.application, false, scope_label(false));
                ui.selectable_value(&mut self.application, true, scope_label(true));
            });
        let mut changed = previous != self.application;
        if self.application {
            if let Some((exe, class)) = self.picker.ui(ui, en) {
                self.exe = exe;
                self.class = class;
                changed = true;
            }
            ui.label(tr(
                en,
                "软件 EXE（名称或完整路径）",
                "Executable (name or full path)",
            ));
            changed |= ui
                .add(TextEdit::singleline(&mut self.exe).desired_width(f32::INFINITY))
                .changed();
            ui.label(tr(en, "窗口类（Class）", "Window class"));
            changed |= ui
                .add(TextEdit::singleline(&mut self.class).desired_width(f32::INFINITY))
                .changed();
            ui.label(tr(
                en,
                "至少填写一项。两项都填时必须同时匹配。",
                "Fill in at least one field. When both are set, both must match.",
            ));
        } else if changed {
            self.picker = window_picker::Picker::default();
        }
        changed
    }
}

pub(super) enum Recording {
    Keep,
    Toggle,
    Cancel,
}

impl Editor {
    /// 根据原始配置载入现有项。未改动时保留旧写法。
    fn select(&mut self, cfg: &Config, index: BindingIndex) {
        let (scope, trigger, raw) = index.get(cfg);
        let (trigger, pass) = remap::split_pass(trigger);
        let double = trigger.strip_suffix("*2");
        let (kind, target) = action::decode(raw, cfg.is_en());
        self.form = Some(Form {
            index: Some(index),
            trigger: double.unwrap_or(trigger).to_owned(),
            target,
            scope: ScopeForm::from_scope(scope),
            kind,
            double: double.is_some(),
            pass,
            dirty: false,
            focus_trigger: false,
        });
        self.error.clear();
    }

    /// 新增项按已启用能力选择初始动作类型。
    fn new_binding(&mut self, cfg: &Config) {
        self.filter.clear();
        self.error.clear();
        self.form = Some(Form {
            index: None,
            trigger: String::new(),
            target: String::new(),
            scope: ScopeForm::default(),
            kind: if cfg.plugins.remap_enabled() {
                Kind::Keys
            } else {
                Kind::Command
            },
            double: false,
            pass: false,
            dirty: false,
            focus_trigger: true,
        });
    }

    /// 鼠标与 Ctrl+N 都在打开新草稿前验证现有编辑。
    pub(super) fn begin_new(&mut self, cfg: &mut Config, leader: Option<u16>) -> bool {
        match self.commit_with_leader(cfg, leader) {
            Ok(()) => {
                self.new_binding(cfg);
                true
            }
            Err(error) => {
                self.error = error;
                false
            }
        }
    }

    /// 录制结果与手工录入共用草稿。
    pub(super) fn set_trigger(&mut self, trigger: String) {
        if let Some(form) = &mut self.form {
            form.trigger = trigger;
            form.dirty = true;
            self.error.clear();
        }
    }

    /// 命令重命名时也刷新正在编辑、尚未提交的命令 ID。
    pub(super) fn rename_command(&mut self, previous: &str, id: &str) {
        if let Some(form) = &mut self.form {
            if form.kind == Kind::Command && form.target.trim() == previous {
                form.target = id.to_owned();
            }
        }
    }

    /// 解析、检查冲突，确认后才修改映射列表。
    pub(super) fn commit(&mut self, cfg: &mut Config) -> Result<(), String> {
        let leader = cfg.leader;
        self.commit_with_leader(cfg, leader)
    }

    pub(super) fn commit_with_leader(
        &mut self,
        cfg: &mut Config,
        leader: Option<u16>,
    ) -> Result<(), String> {
        let Some(form) = self.form.as_mut().filter(|form| form.dirty) else {
            return Ok(());
        };
        let en = cfg.is_en();
        let scope = form.scope.parse(en)?;
        let (typed, inline_pass) = remap::split_pass(form.trigger.trim());
        let suffix = typed.strip_suffix("*2");
        let double = suffix.is_some() || form.double;
        let pass = inline_pass
            || (form.pass
                && form.kind == Kind::Command
                && commands::is_user_id(form.target.trim()));
        let trigger = format!(
            "{}{}{}",
            suffix.unwrap_or(typed),
            if double { "*2" } else { "" },
            if pass { " [pass]" } else { "" }
        );
        let action = action::encode(form.kind, &form.target, en)?;
        let mapping = Mapping::parse(&trigger, &action, leader, en)?;
        if let Some(id) = mapping.command_id() {
            if !commands::available(cfg, id) {
                return Err(tr(
                    en,
                    "请输入已启用命令的完整名称。",
                    "Enter the full ID of an enabled command.",
                )
                .into());
            }
        }
        if !cfg.mapping_available(&mapping) {
            return Err(tr(
                en,
                "此组合需要高级快捷键映射插件。",
                "This shortcut requires the advanced remapping plugin.",
            )
            .into());
        }
        if conflict(cfg, mapping.chord, leader, scope.as_ref(), form.index).is_some() {
            return Err(tr(
                en,
                "此组合已在同一范围内绑定。",
                "This shortcut is already bound in this scope.",
            )
            .into());
        }
        let canonical = keys::chord_text(&mapping.chord);
        let mut trigger = if keys::parse_chord(&canonical, leader, en).ok() == Some(mapping.chord) {
            canonical
        } else {
            // 当 Leader 占用了一个物理侧修饰键时，保留可往返的原写法。
            remap::split_pass(&trigger).0.to_owned()
        };
        if mapping.pass {
            trigger.push_str(" [pass]");
        }
        form.index = Some(match (form.index, scope) {
            (Some(index @ BindingIndex::Global(row)), None) => {
                cfg.maps[row] = (trigger, action);
                index
            }
            (Some(index @ BindingIndex::Application(row)), Some(scope)) => {
                cfg.scoped_maps[row] = (scope, trigger, action);
                index
            }
            (old, None) => {
                if let Some(old) = old {
                    old.remove(cfg);
                }
                let index = BindingIndex::Global(cfg.maps.len());
                cfg.maps.push((trigger, action));
                index
            }
            (old, Some(scope)) => {
                if let Some(old) = old {
                    old.remove(cfg);
                }
                let index = BindingIndex::Application(cfg.scoped_maps.len());
                cfg.scoped_maps.push((scope, trigger, action));
                index
            }
        });
        form.dirty = false;
        self.error.clear();
        Ok(())
    }

    /// 渲染快捷键。切换编辑项时取消原先与它绑定的录制。
    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        cfg: &mut Config,
        leader: Option<u16>,
        recording: bool,
    ) -> Recording {
        let en = cfg.is_en();
        let mut next = None;
        let mut new = false;
        let mut restore = false;
        let mut record = false;
        let mut delete = false;
        let mut revert = false;
        let mut jump = None;
        ui.columns(2, |columns| {
            list_style::card(&mut columns[0], |ui| {
                let direction = ui
                    .horizontal_wrapped(|ui| {
                        let filter = ui.add(
                            TextEdit::singleline(&mut self.filter)
                                .desired_width((ui.available_width() - 124.0).max(60.0))
                                .hint_text(tr(en, "查找快捷键", "Search shortcuts")),
                        );
                        new = ui.button(tr(en, "新增", "New")).clicked();
                        ui.menu_button(tr(en, "更多", "More"), |ui| {
                            if ui
                                .button(tr(
                                    en,
                                    "恢复默认全局快捷键",
                                    "Restore default global shortcuts",
                                ))
                                .clicked()
                            {
                                restore = true;
                                ui.close();
                            }
                        });
                        super::filter_direction(&filter)
                    })
                    .inner;
                ui.add_space(6.0);
                let rows = matching_rows(cfg, leader, &self.filter);
                if self.form.is_none() && self.filter.is_empty() {
                    if let Some((index, _, _)) = rows.first() {
                        self.select(cfg, *index);
                    }
                }
                let current = self.form.as_ref().and_then(|form| form.index);
                let keyboard_row = direction.and_then(|backwards| {
                    let current_row = rows
                        .iter()
                        .position(|(index, _, _)| Some(*index) == current);
                    super::adjacent_index(rows.len(), current_row, backwards)
                });
                if rows.is_empty() {
                    list_style::empty(
                        ui,
                        if self.filter.trim().is_empty() {
                            tr(en, "还没有可用的快捷键。", "No active shortcuts yet.")
                        } else {
                            tr(en, "没有匹配的快捷键。", "No matching shortcuts.")
                        },
                    );
                }
                ScrollArea::vertical()
                    .id_salt("shortcut-list")
                    .max_height(350.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (row, (index, trigger, detail)) in rows.into_iter().enumerate() {
                            let item = ui
                                .push_id(index, |ui| {
                                    list_style::row(ui, current == Some(index), &trigger, &detail)
                                })
                                .inner
                                .on_hover_text(format!("{trigger}\n{detail}"));
                            if keyboard_row == Some(row) {
                                item.scroll_to_me(Some(egui::Align::Center));
                            }
                            if current != Some(index)
                                && (item.clicked() || keyboard_row == Some(row))
                            {
                                next = Some(index);
                            }
                        }
                    });
            });
            list_style::card(&mut columns[1], |ui| {
                let Some(form) = &mut self.form else {
                    list_style::empty(
                        ui,
                        tr(en, "选择或新增快捷键。", "Select or add a shortcut."),
                    );
                    return;
                };
                ui.heading(if form.index.is_some() {
                    tr(en, "快捷键详情", "Shortcut details")
                } else {
                    tr(en, "新增快捷键", "New shortcut")
                });
                ui.add_space(6.0);
                ui.label(RichText::new(tr(en, "触发组合", "Shortcut")).strong());
                ui.horizontal_wrapped(|ui| {
                    let reserve = if recording { 138.0 } else { 72.0 };
                    let key_width = (ui.available_width() - reserve).max(48.0);
                    let trigger =
                        ui.add(TextEdit::singleline(&mut form.trigger).desired_width(key_width));
                    if std::mem::take(&mut form.focus_trigger) {
                        trigger.request_focus();
                    }
                    form.dirty |= trigger.changed();
                    record = ui.button(super::record_label(recording, en)).clicked();
                });
                if cfg.plugins.remap_enabled() {
                    form.dirty |= ui
                        .checkbox(
                            &mut form.double,
                            tr(en, "双击触发", "Trigger on double tap"),
                        )
                        .changed();
                }
                ui.add_space(5.0);
                form.dirty |= form.scope.ui(ui, en);
                let old = form.kind;
                let label = |kind| match kind {
                    Kind::Keys => tr(en, "发送按键", "Send keys"),
                    Kind::Command => tr(en, "执行命令", "Run command"),
                };
                ui.add_space(5.0);
                ui.label(RichText::new(tr(en, "执行动作", "Action")).strong());
                ComboBox::from_id_salt("shortcut-action")
                    .selected_text(label(form.kind))
                    .show_ui(ui, |ui| {
                        if cfg.plugins.remap_enabled() {
                            ui.selectable_value(&mut form.kind, Kind::Keys, label(Kind::Keys));
                        }
                        ui.selectable_value(&mut form.kind, Kind::Command, label(Kind::Command));
                    });
                if old != form.kind {
                    form.target.clear();
                    form.pass = false;
                    form.dirty = true;
                }
                form.dirty |= ui
                    .add(
                        TextEdit::singleline(&mut form.target)
                            .desired_width(f32::INFINITY)
                            .hint_text(if form.kind == Kind::Command {
                                "user.command"
                            } else {
                                "ctrl+c"
                            }),
                    )
                    .changed();
                if form.kind == Kind::Command {
                    ComboBox::from_id_salt("shortcut-command")
                        .selected_text(tr(en, "选择命令", "Choose command"))
                        .show_ui(ui, |ui| {
                            let rows = commands::rows(cfg);
                            // 写到动作框里的总是长期稳定的完整命令 ID。
                            for row in commands::search(&rows, &form.target) {
                                if row.available
                                    && ui
                                        .selectable_label(form.target == row.id, &row.label)
                                        .on_hover_text(&row.id)
                                        .clicked()
                                {
                                    form.target = row.id.clone();
                                    form.dirty = true;
                                }
                            }
                        });
                    if commands::is_user_id(form.target.trim()) {
                        form.dirty |= ui
                            .checkbox(
                                &mut form.pass,
                                tr(en, "同时放行原键", "Pass original key through"),
                            )
                            .changed();
                    }
                }
                if let Some(index) = form
                    .dirty
                    .then(|| {
                        keys::parse_chord(remap::split_pass(form.trigger.trim()).0, leader, en).ok()
                    })
                    .flatten()
                    .and_then(|chord| {
                        let scope = form.scope.parse(en).ok()?;
                        conflict(cfg, chord, leader, scope.as_ref(), form.index)
                    })
                {
                    let (_, trigger, target) = index.get(cfg);
                    let available = Mapping::parse(trigger, target, leader, en)
                        .is_ok_and(|mapping| cfg.mapping_available(&mapping));
                    if available {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr(
                                en,
                                "此组合已在同一范围内绑定。",
                                "This shortcut is already bound in this scope.",
                            ),
                        );
                        if ui
                            .button(tr(en, "查看冲突项", "Open conflicting shortcut"))
                            .clicked()
                        {
                            jump = Some(index);
                        }
                    } else {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr(
                                en,
                                "同一范围内的停用规则已占用此组合。",
                                "A disabled rule reserves this shortcut in this scope.",
                            ),
                        );
                    }
                }
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    revert = ui
                        .add_enabled(
                            form.dirty,
                            egui::Button::new(tr(en, "撤销修改", "Revert changes")),
                        )
                        .clicked();
                    delete = ui
                        .add_enabled(
                            form.index.is_some(),
                            egui::Button::new(
                                RichText::new(tr(en, "删除", "Delete"))
                                    .color(ui.visuals().error_fg_color),
                            ),
                        )
                        .clicked();
                });
            });
        });
        let mut cancel = restore || delete || revert || jump.is_some();
        if restore {
            cfg.maps = Config::default_maps();
            self.form = None;
            self.error.clear();
        } else if delete {
            if let Some(index) = self.form.as_ref().and_then(|form| form.index) {
                index.remove(cfg);
            }
            self.form = None;
            self.error.clear();
        } else if revert {
            if let Some(index) = self.form.as_ref().and_then(|form| form.index) {
                self.select(cfg, index);
            } else {
                self.new_binding(cfg);
            }
        } else if let Some(index) = jump {
            self.filter.clear();
            self.select(cfg, index);
        } else if new {
            cancel = self.begin_new(cfg, leader);
        } else if let Some(index) = next {
            let before = self.form.as_ref().and_then(|form| form.index);
            match self.commit_with_leader(cfg, leader) {
                Ok(()) => {
                    let after = self.form.as_ref().and_then(|form| form.index);
                    self.select(cfg, index.after_move(before, after));
                    cancel = true;
                }
                Err(error) => self.error = error,
            }
        }
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        if cancel {
            Recording::Cancel
        } else if record {
            Recording::Toggle
        } else {
            Recording::Keep
        }
    }
}

/// 两种范围有独立的存储，统一为可反向遍历的界面行。
fn bindings(
    cfg: &Config,
) -> impl DoubleEndedIterator<Item = (BindingIndex, Option<&ApplicationScope>, &str, &str)> {
    cfg.maps
        .iter()
        .enumerate()
        .map(|(index, (trigger, action))| {
            (
                BindingIndex::Global(index),
                None,
                trigger.as_str(),
                action.as_str(),
            )
        })
        .chain(
            cfg.scoped_maps
                .iter()
                .enumerate()
                .map(|(index, (scope, trigger, action))| {
                    (
                        BindingIndex::Application(index),
                        Some(scope),
                        trigger.as_str(),
                        action.as_str(),
                    )
                }),
        )
}

/// 与常驻映射共用物理键比较。同一范围的重复键按最后应用的规则定位。
fn conflict(
    cfg: &Config,
    chord: keys::Chord,
    leader: Option<u16>,
    scope: Option<&ApplicationScope>,
    except: Option<BindingIndex>,
) -> Option<BindingIndex> {
    bindings(cfg)
        .rev()
        .find_map(|(index, other_scope, trigger, _)| {
            (Some(index) != except
                && scope == other_scope
                && keys::parse_chord(remap::split_pass(trigger).0, leader, cfg.is_en())
                    .is_ok_and(|other| remap::same_trigger(chord, other)))
            .then_some(index)
        })
}

/// 在列表中标出指定软件绑定用的 EXE 或 Class，字段也能直接搜索。
fn application_label(scope: &ApplicationScope) -> String {
    match (scope.exe(), scope.class()) {
        ("", class) => format!("Class {class}"),
        (exe, "") => exe.to_owned(),
        (exe, class) => format!("{exe} · Class {class}"),
    }
}

/// 按照宿主当前启用的插件和搜索条件列出快捷键。
fn matching_rows(
    cfg: &Config,
    leader: Option<u16>,
    filter: &str,
) -> Vec<(BindingIndex, String, String)> {
    let en = cfg.is_en();
    let filter = filter.to_lowercase();
    bindings(cfg)
        .filter_map(|(index, scope, trigger, raw_action)| {
            let mapping = Mapping::parse(trigger, raw_action, leader, en);
            if mapping
                .as_ref()
                .is_ok_and(|mapping| !cfg.mapping_available(mapping))
            {
                return None;
            }
            let trigger = mapping.as_ref().map_or_else(
                |_| trigger.to_owned(),
                |mapping| keys::chord_label(&mapping.chord, leader, en),
            );
            let summary = action::summary(raw_action, en);
            let display = match scope {
                Some(scope) => format!("{summary} · {}", application_label(scope)),
                None => summary,
            };
            let trigger_lower = trigger.to_lowercase();
            let display_lower = display.to_lowercase();
            let scope_label = if scope.is_some() {
                tr(en, "指定软件", "specific app")
            } else {
                tr(en, "全局", "global")
            };
            filter
                .split_whitespace()
                .all(|word| {
                    trigger_lower.contains(word)
                        || display_lower.contains(word)
                        || scope_label.contains(word)
                })
                .then_some((index, trigger, display))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 独立命令规则无需真实插件或前台窗口，适合验证设置草稿。
    fn command_bindings() -> Config {
        Config::from_text(concat!(
            "[command.user.note]\naction = {run:notepad.exe}\n",
            "[map]\n1 = f8 > {command:user.note}\n2 = f9 > {command:user.note}\n",
            "[map.app.1]\nexe = calc.exe\ntrigger = f8\naction = {command:user.note}\n",
        ))
    }

    #[test]
    fn changing_an_existing_shortcut_scope_moves_the_rule_and_keeps_selection_valid() {
        let mut cfg = command_bindings();
        let mut editor = Editor::default();
        editor.select(&cfg, BindingIndex::Global(0));
        let form = editor.form.as_mut().unwrap();
        form.scope.application = true;
        form.scope.exe = "notepad.exe".into();
        form.scope.class = "Notepad".into();
        form.dirty = true;

        editor.commit(&mut cfg).unwrap();
        assert_eq!(cfg.maps[0].0, "f9");
        assert_eq!(cfg.scoped_maps[1].0.exe(), "notepad.exe");
        assert_eq!(cfg.scoped_maps[1].0.class(), "Notepad");
        assert_eq!(cfg.scoped_maps[1].1, "f8");
        assert_eq!(cfg.scoped_maps[1].2, "{command:user.note}");
        assert_eq!(
            editor.form.as_ref().unwrap().index,
            Some(BindingIndex::Application(1))
        );
        assert_eq!(
            BindingIndex::Global(1).after_move(
                Some(BindingIndex::Global(0)),
                Some(BindingIndex::Application(1))
            ),
            BindingIndex::Global(0),
        );

        let form = editor.form.as_mut().unwrap();
        form.scope.application = false;
        form.dirty = true;
        editor.commit(&mut cfg).unwrap();
        assert_eq!(cfg.scoped_maps.len(), 1);
        assert_eq!(cfg.maps[1].0, "f8");
    }

    #[test]
    fn same_chord_conflicts_only_within_the_same_scope() {
        let mut cfg = command_bindings();
        let chord = keys::parse_chord("f8", cfg.leader, true).unwrap();
        let calc = ApplicationScope::new("CALC.EXE", "", true).unwrap();
        let other = ApplicationScope::new("notepad.exe", "Notepad", true).unwrap();
        assert_eq!(
            conflict(&cfg, chord, cfg.leader, None, None),
            Some(BindingIndex::Global(0))
        );
        assert_eq!(
            conflict(&cfg, chord, cfg.leader, Some(&calc), None),
            Some(BindingIndex::Application(0))
        );
        assert_eq!(conflict(&cfg, chord, cfg.leader, Some(&other), None), None);
        assert_eq!(
            conflict(
                &cfg,
                chord,
                cfg.leader,
                Some(&calc),
                Some(BindingIndex::Application(0))
            ),
            None
        );
        let rows = matching_rows(&cfg, cfg.leader, "calc.exe");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, BindingIndex::Application(0));

        let mut editor = Editor::default();
        editor.select(&cfg, BindingIndex::Application(0));
        let form = editor.form.as_mut().unwrap();
        form.scope.application = false;
        form.dirty = true;
        assert!(editor.commit(&mut cfg).is_err());
        assert_eq!(cfg.scoped_maps[0].0, calc);
        assert_eq!(cfg.maps[0].0, "f8");
    }
}
