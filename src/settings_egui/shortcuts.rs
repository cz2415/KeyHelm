//! 原生快捷键配置的 egui 表单，动作解析和冲突规则与钩子共用。

use egui::{ComboBox, RichText, ScrollArea, TextEdit, Ui};

use crate::commands;
use crate::config::Config;
use crate::keys::{self, tr};
use crate::plugins::remap::{self, Mapping};
use crate::settings_action::{self as action, Kind};

use super::commands::list_style;

#[derive(Default)]
pub(super) struct Editor {
    filter: String,
    form: Option<Form>,
    error: String,
}

struct Form {
    index: Option<usize>,
    trigger: String,
    target: String,
    kind: Kind,
    double: bool,
    pass: bool,
    dirty: bool,
    focus_trigger: bool,
}

pub(super) enum Recording {
    Keep,
    Toggle,
    Cancel,
}

impl Editor {
    /// 根据原始配置载入现有项。未改动时保留旧写法。
    fn select(&mut self, cfg: &Config, index: usize) {
        let (trigger, raw) = &cfg.maps[index];
        let (trigger, pass) = remap::split_pass(trigger);
        let double = trigger.strip_suffix("*2");
        let (kind, target) = action::decode(raw, cfg.is_en());
        self.form = Some(Form {
            index: Some(index),
            trigger: double.unwrap_or(trigger).to_owned(),
            target,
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
        if conflict(cfg, mapping.chord, leader, form.index).is_some() {
            return Err(tr(en, "此组合已绑定。", "This shortcut is already bound.").into());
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
        if let Some(index) = form.index {
            cfg.maps[index] = (trigger, action);
        } else {
            form.index = Some(cfg.maps.len());
            cfg.maps.push((trigger, action));
        }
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
                                .button(tr(en, "恢复默认快捷键", "Restore default shortcuts"))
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
                    .and_then(|chord| conflict(cfg, chord, leader, form.index))
                {
                    let (trigger, target) = &cfg.maps[index];
                    let available = Mapping::parse(trigger, target, leader, en)
                        .is_ok_and(|mapping| cfg.mapping_available(&mapping));
                    if available {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr(en, "此组合已绑定。", "This shortcut is already bound."),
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
                                "此组合已保留给停用的规则。",
                                "A disabled rule reserves this shortcut.",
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
                cfg.maps.remove(index);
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
            match self.commit_with_leader(cfg, leader) {
                Ok(()) => {
                    self.select(cfg, index);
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

/// 与常驻映射共用物理键比较，重复键按最后应用的规则定位。
fn conflict(
    cfg: &Config,
    chord: keys::Chord,
    leader: Option<u16>,
    except: Option<usize>,
) -> Option<usize> {
    cfg.maps
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, (trigger, _))| {
            (Some(index) != except
                && keys::parse_chord(remap::split_pass(trigger).0, leader, cfg.is_en())
                    .is_ok_and(|other| remap::same_trigger(chord, other)))
            .then_some(index)
        })
}

/// 按照宿主当前启用的插件和搜索条件列出快捷键。
fn matching_rows(cfg: &Config, leader: Option<u16>, filter: &str) -> Vec<(usize, String, String)> {
    let en = cfg.is_en();
    let filter = filter.to_lowercase();
    cfg.maps
        .iter()
        .enumerate()
        .filter_map(|(index, (trigger, raw_action))| {
            let mapping = Mapping::parse(trigger, raw_action, leader, en);
            if mapping
                .as_ref()
                .is_ok_and(|mapping| !cfg.mapping_available(mapping))
            {
                return None;
            }
            let trigger = mapping.as_ref().map_or_else(
                |_| trigger.clone(),
                |mapping| keys::chord_label(&mapping.chord, leader, en),
            );
            let display = action::summary(raw_action, en);
            let (trigger_lower, display_lower) = (trigger.to_lowercase(), display.to_lowercase());
            filter
                .split_whitespace()
                .all(|word| trigger_lower.contains(word) || display_lower.contains(word))
                .then_some((index, trigger, display))
        })
        .collect()
}
