//! 插件市场、安装管理和由清单生成的插件设置表单。

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use egui::{Align, Button, ComboBox, DragValue, Frame, Layout, RichText, ScrollArea, TextEdit, Ui};

use crate::config::Config;
use crate::keys::tr;
use crate::plugin_catalog::{self, Catalog, Entry, Release};
use crate::plugin_definition::{Definition, SettingKind};
use crate::plugin_package::{self, Installed, Source};
use crate::{hook, plugin_host};

mod label_style;

#[derive(Default)]
pub(super) struct Editor {
    catalog: Option<Catalog>,
    checked: bool,
    installed_tab: bool,
    filter: String,
    selected: Option<String>,
    url: String,
    fields: Option<Fields>,
    label_style: Option<label_style::Editor>,
    confirm: Option<Source>,
    job: Option<Receiver<Result<Completion, String>>>,
    pending_uninstall: Option<String>,
    status: String,
    error: bool,
}

enum Completion {
    Catalog(Catalog),
    Installed(Installed),
    Removed,
}

struct Fields {
    id: String,
    version: String,
    values: Vec<String>,
}

impl Editor {
    /// 隐藏插件页时，释放只用于外观预览的资源。
    pub(super) fn leave(&mut self) {
        if let Some(style) = &mut self.label_style {
            style.hide();
        }
    }

    /// 目录读缓存并后台刷新，插件安装、卸载也交给后台工作线程。
    pub(super) fn ui(&mut self, ui: &mut Ui, cfg: &Config, en: bool) -> Option<Config> {
        let mut change = self.poll(cfg, en);
        if let Some(id) = self.pending_uninstall.clone() {
            if self.job.is_none() && !cfg.plugins.active(&id) {
                self.pending_uninstall = None;
                self.start(en, move || {
                    plugin_package::uninstall(&id).map(|()| Completion::Removed)
                });
            }
        }
        if self.catalog.is_none() {
            self.catalog = Some(Catalog::cached_or_bundled());
        }
        if !self.checked && !self.installed_tab && !cfg!(test) {
            self.refresh(en);
        }
        ui.horizontal(|ui| {
            let installed = self.installed_tab;
            ui.selectable_value(
                &mut self.installed_tab,
                false,
                tr(en, "插件市场", "Marketplace"),
            );
            ui.selectable_value(&mut self.installed_tab, true, tr(en, "已安装", "Installed"));
            if self.installed_tab != installed {
                self.leave();
                self.filter.clear();
                self.selected = None;
                self.fields = None;
                self.confirm = None;
            }
            if !self.installed_tab
                && ui
                    .add_enabled(
                        self.job.is_none(),
                        egui::Button::new(tr(en, "刷新目录", "Refresh catalog")),
                    )
                    .clicked()
            {
                self.refresh(en);
            }
        });
        if self.installed_tab {
            self.import_ui(ui, en);
        }
        if let Some(source) = self.confirm.take() {
            ui.label(tr(
                en,
                "插件会在 KeyHelm 进程中运行。只安装来自可信来源的 ZIP。",
                "Plugins run inside KeyHelm. Install only ZIP files from trusted sources.",
            ));
            let mut install = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                install = ui.button(tr(en, "继续安装", "Install anyway")).clicked();
                cancel = ui.button(tr(en, "取消", "Cancel")).clicked();
            });
            if install {
                self.install(source, en);
            } else if !cancel {
                self.confirm = Some(source);
            }
        }
        ui.add_space(5.0);
        let width = ui.available_width();
        if width < 465.0 {
            self.list_card(ui, cfg, en);
            self.details_card(ui, cfg, en, &mut change);
        } else {
            ui.horizontal_top(|ui| {
                // 给详情中的字体控件和预览留足空间，列表尺寸随页面宽度变化。
                let list_width = (width * 0.41).clamp(182.0, 264.0);
                let list_height = ui.available_height().clamp(250.0, 355.0);
                let list_bounds =
                    egui::Rect::from_min_size(ui.cursor().min, egui::vec2(list_width, list_height));
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(list_bounds)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_width(list_width);
                        self.list_card(ui, cfg, en);
                    },
                );
                ui.vertical(|ui| self.details_card(ui, cfg, en, &mut change));
            });
        }
        if self.error {
            ui.colored_label(ui.visuals().error_fg_color, &self.status);
        } else if !self.status.is_empty() {
            ui.small(&self.status);
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(80));
        }
        change
    }

    /// 搜索和结果同处一张卡片，边界与右侧详情对齐。
    fn list_card(&mut self, ui: &mut Ui, cfg: &Config, en: bool) {
        surface(ui, |ui| {
            let filter = ui.add(
                TextEdit::singleline(&mut self.filter)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr(en, "搜索插件", "Search plugins")),
            );
            ui.add_space(4.0);
            let direction = super::filter_direction(&filter);
            self.list_ui(ui, cfg, en, direction);
        });
    }

    /// 详情缺省为选择中的插件，空列表由左侧反馈原因。
    fn details_card(&mut self, ui: &mut Ui, cfg: &Config, en: bool, change: &mut Option<Config>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.installed_tab {
            if let Some(definition) = cfg.plugins.definition(&id) {
                surface(ui, |ui| {
                    *change = self.installed_ui(ui, cfg, definition, en).or(change.take());
                });
            }
        } else if let Some(entry) = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.0.iter().find(|entry| entry.id == id))
            .cloned()
        {
            surface(ui, |ui| self.market_ui(ui, cfg, &entry, en));
        }
    }

    /// 后台完成后唤醒宿主，关闭设置也可以完成安装。
    fn start(
        &mut self,
        en: bool,
        job: impl FnOnce() -> Result<Completion, String> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        match std::thread::Builder::new()
            .name("settings-plugins".into())
            .spawn(move || {
                let result = job();
                if matches!(&result, Ok(Completion::Installed(_) | Completion::Removed)) {
                    hook::request_reload_plugins();
                }
                let _ = sender.send(result);
            }) {
            Ok(_) => {
                self.job = Some(receiver);
                self.error = false;
                self.status = tr(en, "正在处理插件…", "Working on plugins…").into();
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn refresh(&mut self, en: bool) {
        if self.job.is_none() {
            self.checked = true;
            self.start(en, || Catalog::refresh().map(Completion::Catalog));
        }
    }

    fn install(&mut self, source: Source, en: bool) {
        self.start(en, move || {
            plugin_package::install(source).map(Completion::Installed)
        });
    }

    /// 仅后台操作未完成时定时重绘；失败后保留可用的目录快照。
    fn poll(&mut self, cfg: &Config, en: bool) -> Option<Config> {
        let result = match self.job.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                Err(tr(en, "插件处理已停止。", "The plugin worker stopped.").into())
            }
        };
        self.job = None;
        match result {
            Ok(Completion::Catalog(catalog)) => {
                self.catalog = Some(catalog);
                self.status.clear();
                None
            }
            Ok(Completion::Installed(plugin)) => {
                self.status = format!(
                    "{} {} {}",
                    tr(en, "已安装", "Installed"),
                    plugin.id,
                    plugin.version
                );
                Some(current_config(cfg))
            }
            Ok(Completion::Removed) => {
                if self.selected.as_deref() == Some("screen_search") {
                    self.label_style = None;
                }
                self.selected = None;
                self.fields = None;
                self.status = tr(en, "已卸载", "Uninstalled").into();
                Some(current_config(cfg))
            }
            Err(error) => {
                self.fail(error);
                None
            }
        }
    }

    /// 本地和 URL 导入沿用发行签名校验，开发版要求确认来源。
    fn import_ui(&mut self, ui: &mut Ui, en: bool) {
        ui.add_enabled_ui(self.job.is_none() && self.confirm.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(tr(en, "导入本地 ZIP", "Import local ZIP"))
                    .clicked()
                {
                    let filter = tr(
                        en,
                        "ZIP 插件 (*.zip)\0*.zip\0",
                        "ZIP plugins (*.zip)\0*.zip\0",
                    );
                    if let Some(path) =
                        super::choose_file(filter, tr(en, "选择插件包", "Choose a plugin package"))
                    {
                        self.import(Source::File(path), en);
                    }
                }
                ui.add(
                    TextEdit::singleline(&mut self.url)
                        .desired_width(220.0)
                        .hint_text("https://"),
                );
                if ui
                    .button(tr(en, "从链接安装", "Install from URL"))
                    .clicked()
                {
                    let url = self.url.trim().to_owned();
                    if url.is_empty() {
                        self.fail(
                            tr(
                                en,
                                "请输入 HTTPS 下载地址。",
                                "Enter an HTTPS download URL.",
                            )
                            .into(),
                        );
                    } else {
                        self.import(Source::Url(url), en);
                    }
                }
            });
        });
    }

    fn import(&mut self, source: Source, en: bool) {
        if option_env!("KEYHELM_PLUGIN_PUBLIC_KEY").is_some() {
            self.install(source, en);
        } else {
            self.confirm = Some(source);
        }
    }

    /// 独立于过滤结果保存插件 ID，后台刷新后仍可更新同一详情。
    fn list_ui(&mut self, ui: &mut Ui, cfg: &Config, en: bool, direction: Option<bool>) {
        let rows: Vec<_> = if self.installed_tab {
            let filter = self.filter.trim().to_lowercase();
            cfg.plugins
                .definitions()
                .iter()
                .filter(|plugin| {
                    [&plugin.id, &plugin.name_zh, &plugin.name_en]
                        .iter()
                        .any(|value| value.to_lowercase().contains(&filter))
                })
                .map(|plugin| {
                    (
                        &plugin.id,
                        if en { &plugin.name_en } else { &plugin.name_zh },
                        installed_status(cfg, plugin, en),
                    )
                })
                .collect()
        } else {
            self.catalog
                .iter()
                .flat_map(|catalog| &catalog.0)
                .filter(|entry| entry.matches(&self.filter))
                .map(|entry| {
                    (
                        &entry.id,
                        if en { &entry.name_en } else { &entry.name_zh },
                        market_status(cfg, entry, en),
                    )
                })
                .collect()
        };
        if rows.is_empty() {
            if self.filter.trim().is_empty() {
                self.leave();
                self.selected = None;
            }
            let message = if !self.filter.trim().is_empty() {
                tr(en, "没有匹配的插件", "No matching plugins")
            } else if self.installed_tab {
                tr(en, "尚未安装插件", "No plugins installed")
            } else {
                tr(en, "暂无可用插件", "No plugins available")
            };
            ui.add_space(8.0);
            ui.weak(message);
            ui.add_space(8.0);
            return;
        }
        let current = rows
            .iter()
            .position(|(id, _, _)| self.selected.as_deref() == Some(id.as_str()));
        if self.selected.is_none() || (self.filter.trim().is_empty() && current.is_none()) {
            if let Some(style) = &mut self.label_style {
                style.hide();
            }
            self.selected = Some(rows[0].0.clone());
        }
        let keyboard_row = direction.and_then(|backwards| {
            let current = rows
                .iter()
                .position(|(id, _, _)| self.selected.as_deref() == Some(id.as_str()));
            super::adjacent_index(rows.len(), current, backwards)
        });
        let mut select = None;
        ScrollArea::vertical()
            .id_salt("plugins-list")
            .max_height(294.0)
            .show(ui, |ui| {
                for (index, (id, name, status)) in rows.into_iter().enumerate() {
                    let selected = self.selected.as_deref() == Some(id);
                    let item = ui
                        .add_sized(
                            [ui.available_width(), 38.0],
                            Button::new(())
                                .left_text(name.as_str())
                                .right_text(RichText::new(status).small().weak())
                                .truncate()
                                .gap(8.0)
                                .selected(selected)
                                .frame_when_inactive(selected)
                                .frame(true),
                        )
                        .on_hover_text(format!("{name} · {status}"));
                    if keyboard_row == Some(index) {
                        item.scroll_to_me(Some(egui::Align::Center));
                    }
                    if item.clicked() || keyboard_row == Some(index) {
                        select = Some(id.clone());
                    }
                }
            });
        if let Some(id) = select {
            if self.selected.as_deref() != Some(&id) {
                self.leave();
                self.selected = Some(id);
                self.fields = None;
            }
        }
    }

    /// 官方目录限制安装包 ID 和版本，详情中显示发布者及兼容版本。
    fn market_ui(&mut self, ui: &mut Ui, cfg: &Config, entry: &Entry, en: bool) {
        ui.heading(if en { &entry.name_en } else { &entry.name_zh });
        ui.label(if en {
            &entry.description_en
        } else {
            &entry.description_zh
        });
        ui.small(format!("{} · {}", entry.id, entry.publisher));
        let Some(release) = entry.compatible_release() else {
            ui.label(tr(en, "没有兼容版本", "No compatible release"));
            return;
        };
        ui.small(&release.version);
        let button = if cfg.plugins.definition(&entry.id).is_some() {
            tr(en, "更新", "Update")
        } else {
            tr(en, "安装", "Install")
        };
        if ui
            .add_enabled(
                self.job.is_none() && can_install(entry, cfg, release),
                egui::Button::new(button),
            )
            .clicked()
        {
            self.install(
                Source::Official {
                    url: release.url.clone(),
                    id: entry.id.clone(),
                    version: release.version.clone(),
                },
                en,
            );
        }
    }

    /// 生效状态来自宿主配置，禁用时保留插件自己的设置值。
    fn installed_ui(
        &mut self,
        ui: &mut Ui,
        cfg: &Config,
        definition: &Definition,
        en: bool,
    ) -> Option<Config> {
        let id = &definition.id;
        ui.heading(if en {
            &definition.name_en
        } else {
            &definition.name_zh
        });
        ui.small(format!(
            "{} · {} · {}",
            id,
            definition.version,
            installed_status(cfg, definition, en)
        ));
        let mut toggle = false;
        let mut remove = false;
        let enabled = cfg.plugins.requested(id);
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui.horizontal(|ui| {
                toggle = ui
                    .button(if enabled {
                        tr(en, "停用", "Disable")
                    } else {
                        tr(en, "启用", "Enable")
                    })
                    .clicked();
                remove = ui.button(tr(en, "卸载", "Uninstall")).clicked();
            });
        });
        if toggle {
            let mut next = current_config(cfg);
            next.plugins.set_enabled(id, !enabled);
            let next = next.with_installed_plugins();
            if !enabled && !next.plugins.active(id) {
                self.fail(
                    tr(
                        en,
                        "无法加载插件，请重新安装。",
                        "Could not load the plugin. Reinstall it and try again.",
                    )
                    .into(),
                );
            } else {
                return self.save_config(next, en);
            }
        }
        if remove {
            let id = id.clone();
            // 先提交停用配置。宿主收到配置后会销毁运行时状态并释放 DLL，
            // 下一帧再启动卸载任务，避免在 DLL 仍被映射时删除安装槽。
            let mut next = current_config(cfg);
            next.plugins.set_enabled(&id, false);
            if let Some(saved) = self.save_config(next.with_installed_plugins(), en) {
                self.pending_uninstall = Some(id);
                return Some(saved);
            }
        }
        if id == "screen_search" {
            // 标签外观只由屏幕标签插件管理，沿用已安装的早期版本配置。
            let style = self
                .label_style
                .get_or_insert_with(|| label_style::Editor::new(cfg));
            if style.ui(ui, en, self.job.is_none()) {
                let mut next = current_config(cfg);
                style.apply_to(&mut next);
                if let Some(saved) = self.save_config(next, en) {
                    self.label_style = Some(label_style::Editor::new(&saved));
                    return Some(saved);
                }
            }
        }
        if cfg.plugins.active(id) && !definition.settings.is_empty() {
            return self.fields_ui(ui, cfg, definition, en);
        }
        self.fields = None;
        None
    }

    /// 复用清单字段，按类型绘制输入并在保存时由配置层再验证一次。
    fn fields_ui(
        &mut self,
        ui: &mut Ui,
        cfg: &Config,
        definition: &Definition,
        en: bool,
    ) -> Option<Config> {
        if self
            .fields
            .as_ref()
            .is_none_or(|fields| fields.id != definition.id || fields.version != definition.version)
        {
            self.fields = Some(Fields {
                id: definition.id.clone(),
                version: definition.version.clone(),
                values: definition
                    .settings
                    .iter()
                    .map(|setting| {
                        cfg.plugin_setting(&definition.id, &setting.key)
                            .unwrap_or_else(|| setting.default.clone())
                    })
                    .collect(),
            });
        }
        let fields = self.fields.as_mut()?;
        ui.separator();
        ui.label(tr(en, "插件设置", "Plugin settings"));
        for (setting, value) in definition.settings.iter().zip(&mut fields.values) {
            ui.push_id(&setting.key, |ui| {
                let label = if en {
                    &setting.label_en
                } else {
                    &setting.label_zh
                };
                ui.label(label);
                match &setting.kind {
                    SettingKind::Boolean => {
                        let mut flag = value == "true";
                        if ui.checkbox(&mut flag, tr(en, "启用", "Enabled")).changed() {
                            *value = flag.to_string();
                        }
                    }
                    SettingKind::Integer { min, max } => {
                        let mut number = value.parse::<i32>().unwrap_or(*min);
                        if ui
                            .add(DragValue::new(&mut number).range(*min..=*max))
                            .changed()
                        {
                            *value = number.to_string();
                        }
                    }
                    SettingKind::Text => {
                        ui.text_edit_singleline(value);
                    }
                    SettingKind::Choice(options) => {
                        ComboBox::from_id_salt("choice")
                            .selected_text(value.as_str())
                            .show_ui(ui, |ui| {
                                for option in options {
                                    ui.selectable_value(value, option.clone(), option);
                                }
                            });
                    }
                }
            });
        }
        if !ui
            .button(tr(en, "保存插件设置", "Save plugin settings"))
            .clicked()
        {
            return None;
        }
        let mut next = current_config(cfg);
        for (setting, value) in definition.settings.iter().zip(&fields.values) {
            if let Err(error) = next.set_plugin_setting(&definition.id, &setting.key, value) {
                self.fail(error);
                return None;
            }
        }
        self.save_config(next.finish(), en)
    }

    fn save_config(&mut self, cfg: Config, en: bool) -> Option<Config> {
        match cfg.save() {
            Ok(_) => {
                self.error = false;
                self.status = tr(en, "已保存", "Saved").into();
                Some(cfg)
            }
            Err(error) => {
                self.fail(error.to_string());
                None
            }
        }
    }

    fn fail(&mut self, error: String) {
        self.error = true;
        self.status = error;
    }
}

/// 插件目录和详情使用同一组主题色与边线。
fn surface(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

/// 插件操作以磁盘当前配置为基线，避免提交其他设置页未保存的编辑。
fn current_config(applied: &Config) -> Config {
    Config::read_existing()
        .unwrap_or_else(|| applied.clone())
        .with_installed_plugins()
}

fn installed_status(cfg: &Config, plugin: &Definition, en: bool) -> &'static str {
    if !cfg.plugins.requested(&plugin.id) {
        tr(en, "已停用", "Disabled")
    } else if plugin_host::update_pending(&plugin.id) {
        tr(en, "重启后更新", "Update pending restart")
    } else if cfg.plugins.active(&plugin.id) {
        tr(en, "已启用", "Enabled")
    } else {
        tr(en, "未加载", "Could not load")
    }
}

fn market_status(cfg: &Config, entry: &Entry, en: bool) -> &'static str {
    match (
        cfg.plugins.definition(&entry.id),
        entry.compatible_release(),
    ) {
        (Some(plugin), _) if plugin_host::update_pending(&plugin.id) => {
            tr(en, "重启后更新", "Update pending restart")
        }
        (Some(_), Some(release)) if can_install(entry, cfg, release) => {
            tr(en, "有更新", "Update available")
        }
        (Some(_), _) => tr(en, "已安装", "Installed"),
        (None, Some(_)) => tr(en, "可安装", "Available"),
        (None, None) => tr(en, "没有兼容版本", "No compatible release"),
    }
}

/// 已安装的插件仅在商店提供更高版本时可更新。
fn can_install(entry: &Entry, cfg: &Config, release: &Release) -> bool {
    let Some(plugin) = cfg.plugins.definition(&entry.id) else {
        return true;
    };
    !plugin_host::update_pending(&entry.id)
        && plugin_catalog::newer_version(&release.version, &plugin.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_shows_multiple_rows_at_standard_window_width() {
        let cfg = Config::default();
        let entries = [
            ("app_search", "Application Search"),
            ("file_search", "File Search"),
            ("screen_search", "Screen Labels"),
            ("mouse", "Keyboard Mouse"),
            ("remap", "Advanced Remapping"),
        ]
        .into_iter()
        .map(|(id, label)| Entry {
            id: id.into(),
            name_zh: label.into(),
            name_en: label.into(),
            description_zh: String::new(),
            description_en: String::new(),
            publisher: String::new(),
            keywords: String::new(),
            releases: Vec::new(),
        })
        .collect();
        let mut editor = Editor {
            catalog: Some(Catalog(entries)),
            ..Editor::default()
        };
        let ctx = egui::Context::default();
        let size = egui::vec2(696.0, 500.0);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..egui::RawInput::default()
            },
            |ui| {
                editor.ui(ui, &cfg, true);
            },
        );
        // 约束列表可见高度；布局只到 0px 时只能显示首行。
        assert!(output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(row) =>
                row.galley.text().contains("Advanced Remapping")
                    && clipped.clip_rect.contains(row.pos),
            _ => false,
        }));
        output.textures_delta.clear();
    }

    #[test]
    fn installed_screen_labels_own_their_appearance_at_narrow_width() {
        let mut cfg = Config::default();
        cfg.lang = "en".into();
        cfg.plugins.set_enabled("screen_search", false);
        let mut editor = Editor {
            installed_tab: true,
            selected: Some("screen_search".into()),
            ..Editor::default()
        };
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 660.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(area),
                ..egui::RawInput::default()
            },
            |ui| {
                assert!(editor.ui(ui, &cfg, true).is_none());
                assert!(ui.min_rect().right() <= area.right() + 1.0);
            },
        );
        // 此测试检查布局和归属，无需把纹理数据提交给 GPU。
        output.textures_delta.clear();
        assert!(editor.label_style.is_some());
    }
}
