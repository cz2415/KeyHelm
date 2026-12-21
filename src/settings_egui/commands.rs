//! 命令列表和编辑表单，直接复用配置层的命令及别名校验。

use egui::{RichText, ScrollArea, TextEdit, Ui};

use crate::commands::{self, UserCommand};
use crate::config::Config;
use crate::keys::tr;

#[path = "list_style.rs"]
pub(super) mod list_style;

#[derive(Default)]
pub(super) struct Editor {
    filter: String,
    form: Option<Form>,
    reverted: bool,
}

struct Form {
    original: Option<String>,
    id: String,
    name: String,
    program: String,
    arguments: String,
    aliases: String,
    user: bool,
    dirty: bool,
    focus_id: bool,
}

pub(super) enum Action {
    Select(String),
    New,
    Delete(String),
}

impl Editor {
    /// 从配置读出选中命令，禁用插件的命令仍允许编辑搜索别名。
    pub(super) fn select(&mut self, id: Option<&str>, cfg: &Config) {
        self.form = id
            .and_then(|id| commands::rows(cfg).into_iter().find(|row| row.id == id))
            .map(|row| {
                let mut form = Form {
                    original: Some(row.id.clone()),
                    id: row.id,
                    name: String::new(),
                    program: String::new(),
                    arguments: String::new(),
                    aliases: row.aliases.join(", "),
                    user: row.user.is_some(),
                    dirty: false,
                    focus_id: false,
                };
                if let Some(user) = row.user {
                    let (program, arguments) = user.fields();
                    form.program = program.to_owned();
                    form.arguments = arguments;
                    form.name = user.display_name;
                }
                form
            });
    }

    /// 新建表单先使用合法命令名前缀，输入焦点移到命令 ID。
    pub(super) fn new_command(&mut self) {
        self.filter.clear();
        self.form = Some(Form {
            original: None,
            id: "user.".into(),
            name: String::new(),
            program: String::new(),
            arguments: String::new(),
            aliases: String::new(),
            user: true,
            dirty: false,
            focus_id: true,
        });
    }

    /// 校验并合入命令草稿，保留只修改了标题或别名的原始运行参数。
    pub(super) fn commit(&mut self, cfg: &mut Config) -> Result<Option<(String, String)>, String> {
        let Some(form) = self.form.as_mut().filter(|form| form.dirty) else {
            return Ok(None);
        };
        let en = cfg.is_en();
        let id = form.id.trim();
        let aliases = form
            .aliases
            .split([',', '，'])
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .map(str::to_owned)
            .collect();
        if form.user {
            let mut command = if let Some(existing) = form
                .original
                .as_deref()
                .and_then(|original| cfg.user_command(original))
                .filter(|command| {
                    command.fields() == (form.program.as_str(), form.arguments.clone())
                }) {
                existing.clone()
            } else {
                UserCommand::from_fields(&form.program, &form.arguments, en)?
            };
            command.display_name = form.name.trim().to_owned();
            cfg.save_user_command(form.original.as_deref(), id, command, aliases)?;
        } else {
            cfg.set_command_aliases(id, aliases)?;
        }
        let rename = form
            .original
            .as_ref()
            .filter(|previous| *previous != id)
            .map(|old| (old.clone(), id.to_owned()));
        let id = id.to_owned();
        self.select(Some(&id), cfg);
        Ok(rename)
    }

    /// 用户点击撤销后通知上层清除之前的字段校验消息。
    pub(super) fn reverted(&mut self) -> bool {
        std::mem::take(&mut self.reverted)
    }

    /// 显示匹配命令和对应的表单。切换命令时由上层决定能否离开未提交项。
    pub(super) fn ui(&mut self, ui: &mut Ui, cfg: &Config) -> Option<Action> {
        let en = cfg.is_en();
        let mut action = None;
        let mut revert = None;
        ui.columns(2, |columns| {
            list_style::card(&mut columns[0], |ui| {
                let direction = ui
                    .horizontal(|ui| {
                        let filter = ui.add(
                            TextEdit::singleline(&mut self.filter)
                                .desired_width((ui.available_width() - 62.0).max(60.0))
                                .hint_text(tr(en, "搜索命令", "Search commands")),
                        );
                        if ui.button(tr(en, "新建", "New")).clicked() {
                            action = Some(Action::New);
                        }
                        super::filter_direction(&filter)
                    })
                    .inner;
                ui.add_space(6.0);
                let rows = commands::rows(cfg);
                let matches = commands::search(&rows, &self.filter);
                if self.form.is_none() && self.filter.is_empty() {
                    if let Some(row) = matches.first() {
                        self.select(Some(&row.id), cfg);
                    }
                }
                let selected_id = self.form.as_ref().and_then(|form| form.original.as_deref());
                let next = direction.and_then(|backward| {
                    let current = matches
                        .iter()
                        .position(|row| Some(row.id.as_str()) == selected_id);
                    super::adjacent_index(matches.len(), current, backward)
                });
                if matches.is_empty() {
                    list_style::empty(
                        ui,
                        if self.filter.trim().is_empty() {
                            tr(en, "还没有命令。", "No commands yet.")
                        } else {
                            tr(en, "没有匹配的命令。", "No matching commands.")
                        },
                    );
                }
                ScrollArea::vertical()
                    .id_salt("command-list")
                    .max_height(350.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (index, row) in matches.into_iter().enumerate() {
                            let selected = selected_id == Some(row.id.as_str());
                            let detail = if row.available {
                                row.id.clone()
                            } else {
                                format!("{} · {}", row.id, tr(en, "已停用", "Disabled"))
                            };
                            let item = ui
                                .push_id(&row.id, |ui| {
                                    list_style::row(ui, selected, &row.label, &detail)
                                })
                                .inner
                                .on_hover_text(format!("{}\n{detail}", row.label));
                            if next == Some(index) {
                                item.scroll_to_me(Some(egui::Align::Center));
                            }
                            if !selected && (item.clicked() || next == Some(index)) {
                                action = Some(Action::Select(row.id.clone()));
                            }
                        }
                    });
            });
            list_style::card(&mut columns[1], |ui| {
                let Some(form) = &mut self.form else {
                    list_style::empty(
                        ui,
                        tr(
                            en,
                            "选择命令或新建命令。",
                            "Select a command or create one.",
                        ),
                    );
                    return;
                };
                ui.heading(if form.original.is_some() {
                    tr(en, "命令详情", "Command details")
                } else {
                    tr(en, "新建命令", "New command")
                });
                ui.add_space(6.0);
                ui.label(RichText::new(tr(en, "命令 ID", "Command ID")).strong());
                let id = ui.add_enabled(
                    form.user,
                    TextEdit::singleline(&mut form.id).desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut form.focus_id) {
                    id.request_focus();
                }
                form.dirty |= id.changed();
                if form.user {
                    ui.label(tr(en, "显示名称（可选）", "Display name (optional)"));
                    form.dirty |= ui
                        .add(TextEdit::singleline(&mut form.name).desired_width(f32::INFINITY))
                        .changed();
                    ui.label(tr(en, "程序或路径", "Program or path"));
                    ui.horizontal(|ui| {
                        let path_width = (ui.available_width() - 73.0).max(48.0);
                        form.dirty |= ui
                            .add(TextEdit::singleline(&mut form.program).desired_width(path_width))
                            .changed();
                        if ui.button(tr(en, "浏览", "Browse")).clicked() {
                            let filter = tr(
                                en,
                                "可执行文件 (*.exe)\0*.exe\0所有文件\0*.*\0",
                                "Executables (*.exe)\0*.exe\0All files\0*.*\0",
                            );
                            if let Some(path) =
                                super::choose_file(filter, tr(en, "选择程序", "Choose a program"))
                            {
                                form.program = path.to_string_lossy().into_owned();
                                form.dirty = true;
                            }
                        }
                    });
                    ui.label(tr(en, "参数", "Arguments"));
                    form.dirty |= ui
                        .add(TextEdit::singleline(&mut form.arguments).desired_width(f32::INFINITY))
                        .changed();
                }
                ui.label(tr(
                    en,
                    "搜索别名（逗号分隔）",
                    "Search aliases (comma-separated)",
                ));
                form.dirty |= ui
                    .add(TextEdit::singleline(&mut form.aliases).desired_width(f32::INFINITY))
                    .changed();
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            form.dirty,
                            egui::Button::new(tr(en, "撤销修改", "Revert changes")),
                        )
                        .clicked()
                    {
                        revert = Some(form.original.clone());
                    }
                    if form.user
                        && ui
                            .add_enabled(
                                form.original.is_some(),
                                egui::Button::new(
                                    RichText::new(tr(en, "删除命令", "Delete command"))
                                        .color(ui.visuals().error_fg_color),
                                ),
                            )
                            .clicked()
                    {
                        action = form.original.clone().map(Action::Delete);
                    }
                });
            });
        });
        if let Some(id) = revert {
            if let Some(id) = id {
                self.select(Some(&id), cfg);
            } else {
                self.new_command();
            }
            self.reverted = true;
        }
        action
    }
}
