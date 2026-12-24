//! 启动器首页卡片。宿主统一处理宽度、键盘选中和打开动作。

use std::os::windows::ffi::OsStrExt;

use egui::{Align, Color32, Context, FontId, Frame, Layout, Rect, Response, ScrollArea, Sense, Ui};
use keyhelm_plugin_api::pinned_apps as api;

use super::icons::IconLoader;
use crate::{
    commands::AppTarget,
    config::Config,
    home_plugins,
    keys::tr,
    main_push::Job,
    pinned_apps::{PinnedApp, MAX_PINS},
};

const CARD_MIN_WIDTH: f32 = 72.0;
const CARD_HEIGHT: f32 = 78.0;
const MAX_COLUMNS: usize = 6;
const PIN_SIZE: f32 = 36.0;
const PIN_ICON_SIZE: f32 = 22.0;
const PIN_GAP: f32 = 5.0;
const MAX_PIN_COLUMNS: usize = 16;
const MAX_HOME_HEIGHT: f32 = 355.0;

#[derive(Clone, Copy)]
enum CardLayout {
    Regular(f32),
    Compact,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Keys {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub enter: bool,
}

pub(super) enum Interaction {
    Open(AppTarget),
    Unpin(PinnedApp),
    Manage,
    Select { plugin: String, item: String },
    PageChanged,
}

#[derive(PartialEq, Eq)]
struct Item {
    label: String,
    icon: Option<AppTarget>,
    /// 固定项直接打开路径。其他区块将稳定 ID 交回原插件。
    plugin_item: Option<String>,
}

struct Section {
    id: String,
    title: String,
    items: Vec<Item>,
    offset: usize,
    requested: bool,
    pending: Option<Job<Vec<home_plugins::Item>>>,
}

impl Section {
    fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            items: Vec::new(),
            offset: 0,
            requested: false,
            pending: None,
        }
    }

    /// 外部区块按需后台查询。离开首页时取消尚未完成的查询。
    fn poll(&mut self, ctx: &Context, en: bool, visible: bool) {
        if self.id == api::ID {
            return;
        }
        if !visible {
            if self.pending.take().is_some() {
                self.requested = false;
            }
            return;
        }
        if !self.requested {
            self.requested = true;
            let wake = ctx.clone();
            self.pending = Some(home_plugins::load(self.id.clone(), en, move || {
                wake.request_repaint()
            }));
        }
        if let Some(items) = self.pending.as_ref().and_then(Job::try_take) {
            self.pending = None;
            self.items = items
                .into_iter()
                .map(|item| Item {
                    label: item.title,
                    icon: item.icon,
                    plugin_item: Some(item.id),
                })
                .collect();
        }
    }
}

#[derive(Default)]
pub(super) struct Home {
    sections: Vec<Section>,
    /// 保存区块下标和当前页的列。异步到达的前置区块不会挪动已选区块。
    selected: Option<(usize, usize)>,
    missing: Option<AppTarget>,
    english: bool,
}

impl Home {
    /// 同步区块顺序和可见性。仍在首页的插件保留既有会话数据。
    pub(super) fn sync(&mut self, cfg: &Config) {
        let en = cfg.is_en();
        let configured = cfg.home_sections();
        let visible = configured.iter().filter(|section| section.visible);
        if en != self.english
            || !self
                .sections
                .iter()
                .map(|section| section.id.as_str())
                .eq(visible.clone().map(|section| section.id))
        {
            self.selected = None;
        }
        let mut previous = std::mem::take(&mut self.sections);
        self.sections = visible
            .map(|definition| {
                let mut section = previous
                    .iter()
                    .position(|section| section.id == definition.id)
                    .filter(|_| en == self.english)
                    .map_or_else(
                        || Section::new(definition.id, definition.title),
                        |index| previous.remove(index),
                    );
                definition.title.clone_into(&mut section.title);
                if definition.id == api::ID {
                    let items = pinned_items(cfg);
                    if section.items != items {
                        section.items = items;
                        section.offset = 0;
                        self.selected = None;
                        self.missing = None;
                    }
                }
                section
            })
            .collect();
        self.english = en;
    }

    /// 扫描已完成的回复，并为首次显示的非固定区块启动查询。
    pub(super) fn poll(&mut self, ctx: &Context, visible: bool) {
        for section in &mut self.sections {
            section.poll(ctx, self.english, visible);
        }
        if self
            .selected
            .is_some_and(|(row, _)| self.sections[row].items.is_empty())
        {
            self.clear_selection();
        }
    }

    /// 停用或从首页隐藏后的插件不能继续接收当前卡片动作。
    pub(super) fn contains(&self, id: &str) -> bool {
        self.sections.iter().any(|section| section.id == id)
    }

    /// 插件处理卡片后可以留下首页，由下一次查询更新该区块。
    pub(super) fn reload(&mut self, id: &str) {
        if let Some(section) = self.sections.iter_mut().find(|section| section.id == id) {
            section.requested = false;
            section.pending = None;
        }
    }

    pub(super) fn available(&self) -> bool {
        self.sections
            .iter()
            .any(|section| !section.items.is_empty())
    }

    pub(super) fn focused(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
    }

    pub(super) fn mark_missing(&mut self, target: AppTarget) {
        self.missing = Some(target);
    }

    /// 所有插件共享纵向滚动区。上下选择区块，左右选择区块中的卡片。
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        icons: &mut Option<IconLoader>,
        keys: Keys,
        en: bool,
    ) -> Option<Interaction> {
        let mut targets = Vec::new();
        self.move_between_sections(keys);
        // 单区块继续紧贴内容。多区块共用固定最大高度的滚动区。
        let has_multiple = self
            .sections
            .iter()
            .filter(|section| !section.items.is_empty())
            .nth(1)
            .is_some();
        let mut draw = |ui: &mut Ui| {
            let mut action = None;
            for (index, section) in self
                .sections
                .iter_mut()
                .enumerate()
                .filter(|(_, section)| !section.items.is_empty())
            {
                let mut selected = self
                    .selected
                    .filter(|(active, _)| *active == index)
                    .map(|(_, column)| column);
                let keys = if selected.is_some() {
                    keys
                } else {
                    Keys::default()
                };
                let pinned = section.id == api::ID;
                let response = Frame::new()
                    .fill(ui.visuals().window_fill)
                    .inner_margin(egui::Margin::symmetric(10, if pinned { 5 } else { 8 }))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        // 固定图标区用主题的小号弱化文本作为标题。
                        let title = egui::RichText::new(&section.title);
                        ui.label(if pinned { title.small().weak() } else { title.strong() });
                        ui.add_space(if pinned { 1.0 } else { 3.0 });
                        draw_cards(
                            ui,
                            section,
                            &mut selected,
                            keys,
                            icons.as_ref(),
                            &mut targets,
                            self.missing.as_ref(),
                            en,
                        )
                    });
                if let Some(column) = selected {
                    self.selected = Some((index, column));
                    if keys.up || keys.down {
                        response.response.scroll_to_me(None);
                    }
                }
                if response.inner.is_some() {
                    action = response.inner;
                }
            }
            action
        };
        let action = if has_multiple {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), MAX_HOME_HEIGHT),
                Layout::top_down(Align::Min),
                |ui| {
                    ScrollArea::vertical()
                        .max_height(MAX_HOME_HEIGHT)
                        .show(ui, &mut draw)
                        .inner
                },
            )
            .inner
        } else {
            draw(ui)
        };
        IconLoader::update_targets(icons, ui.ctx(), targets.iter());
        action
    }

    /// 跳过暂未返回条目的区块，上移到第一个区块之外时回到搜索框。
    fn move_between_sections(&mut self, keys: Keys) {
        let indices = self
            .sections
            .iter()
            .enumerate()
            .filter_map(|(i, section)| (!section.items.is_empty()).then_some(i));
        if keys.up {
            self.selected = self.selected.and_then(|(row, column)| {
                indices
                    .filter(|&index| index < row)
                    .next_back()
                    .map(|index| (index, column))
            });
        } else if keys.down {
            let mut indices = indices;
            self.selected = match self.selected {
                Some((row, column)) => indices
                    .find(|&index| index > row)
                    .map(|index| (index, column))
                    .or(self.selected),
                None => indices.next().map(|index| (index, 0)),
            };
        }
    }
}

/// 固定应用用固定宽度的图标按钮，不随空余宽度拉伸。
fn columns(width: f32, gap: f32, pinned: bool) -> usize {
    let (min_width, max_columns) = if pinned {
        (PIN_SIZE, MAX_PIN_COLUMNS)
    } else {
        (CARD_MIN_WIDTH, MAX_COLUMNS)
    };
    (((width + gap) / (min_width + gap)) as usize).clamp(2, max_columns)
}

/// 单个区块的卡片共用可选图标、翻页、悬停提示和标准按钮语义。
fn draw_cards(
    ui: &mut Ui,
    section: &mut Section,
    selected: &mut Option<usize>,
    keys: Keys,
    icons: Option<&IconLoader>,
    targets: &mut Vec<AppTarget>,
    missing: Option<&AppTarget>,
    en: bool,
) -> Option<Interaction> {
    let pinned = section.id == api::ID;
    let gap = if pinned {
        PIN_GAP
    } else {
        ui.spacing().item_spacing.x
    };
    let columns = columns(ui.available_width(), gap, pinned);
    let layout = if pinned {
        CardLayout::Compact
    } else {
        CardLayout::Regular((ui.available_width() + gap) / columns as f32 - gap)
    };
    let paginated = section.items.len() > columns;
    let per_page = if paginated { columns - 1 } else { columns };
    // 调整窗口宽度后，让页首回到新的分页边界。
    section.offset = if paginated {
        let last_page = (section.items.len() - 1) / per_page;
        (section.offset / per_page).min(last_page) * per_page
    } else {
        0
    };
    let end = (section.offset + per_page).min(section.items.len());
    let items = &section.items[section.offset..end];
    let count = items.len() + usize::from(paginated);
    *selected = selected.map(|index| {
        let index = index.min(count - 1);
        if keys.left {
            index.saturating_sub(1)
        } else if keys.right {
            (index + 1).min(count - 1)
        } else {
            index
        }
    });
    let pin_selected = pinned && selected.is_some_and(|index| index < items.len());
    let mut action = None;
    let mut advance = false;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (index, item) in items.iter().enumerate() {
            let active = *selected == Some(index);
            let icon = item
                .icon
                .as_ref()
                .and_then(|target| icons.map(|icons| icons.image_for(target)));
            let row = card(
                ui,
                layout,
                &item.label,
                icon.as_ref(),
                item.icon.is_some(),
                active,
                item.plugin_item.is_none() && item.icon.is_some() && item.icon.as_ref() == missing,
            );
            if let Some(target) = item.icon.as_ref().filter(|_| ui.is_rect_visible(row.rect)) {
                targets.push(target.clone());
            }
            let activate = row.clicked() || (active && keys.enter);
            if let Some(id) = &item.plugin_item {
                row.on_hover_text(&item.label);
                if activate {
                    action = Some(Interaction::Select {
                        plugin: section.id.clone(),
                        item: id.clone(),
                    });
                }
            } else if let Some(AppTarget::File(path)) = &item.icon {
                row.context_menu(|ui| {
                    if ui
                        .button(tr(en, "管理固定项目", "Manage pinned items"))
                        .clicked()
                    {
                        action = Some(Interaction::Manage);
                        ui.close();
                    }
                    if ui.button(tr(en, "取消固定", "Unpin")).clicked() {
                        action = Some(Interaction::Unpin(PinnedApp {
                            name: item.label.clone(),
                            path: path.clone(),
                        }));
                        ui.close();
                    }
                });
                let details = |ui: &mut Ui| {
                    ui.label(&item.label);
                    ui.small(path.to_string_lossy());
                };
                // 键盘选中的固定项优先显示同一款气泡，避免鼠标停在别的图标上时抢走提示。
                if active && ui.is_rect_visible(row.rect) && !egui::Popup::is_any_open(ui.ctx()) {
                    egui::Tooltip::for_widget(&row).show(details);
                } else if !pin_selected {
                    row.on_hover_ui(details);
                }
                if activate {
                    action = Some(Interaction::Open(AppTarget::File(path.clone())));
                }
            }
        }
        if paginated {
            let active = *selected == Some(items.len());
            let label = if end < section.items.len() {
                tr(en, "更多…", "More…")
            } else {
                tr(en, "回到第一组", "First group")
            };
            let row = card(ui, layout, label, None, false, active, false).on_hover_text(label);
            advance = row.clicked() || (active && keys.enter);
        }
    });
    if advance {
        section.offset = if end < section.items.len() { end } else { 0 };
        *selected = Some(0);
        action = Some(Interaction::PageChanged);
        ui.ctx().request_repaint();
    }
    action
}

/// 应用名始终提供给无障碍接口。紧凑按钮只绘制图标，常规卡片显示最多两行标题。
fn card(
    ui: &mut Ui,
    layout: CardLayout,
    label: &str,
    icon: Option<&egui::Image<'_>>,
    reserve_icon: bool,
    selected: bool,
    missing: bool,
) -> Response {
    let (size, compact) = match layout {
        CardLayout::Regular(width) => (egui::vec2(width, CARD_HEIGHT), false),
        CardLayout::Compact => (egui::Vec2::splat(PIN_SIZE), true),
    };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.style().interact_selectable(&response, selected);
    if !compact || selected || response.hovered() || response.has_focus() {
        ui.painter().rect(
            rect.shrink(0.5),
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect = if compact {
        Rect::from_center_size(rect.center(), egui::Vec2::splat(PIN_ICON_SIZE))
    } else {
        Rect::from_center_size(
            egui::pos2(rect.center().x, rect.top() + 24.0),
            egui::Vec2::splat(30.0),
        )
    };
    if let Some(icon) = icon {
        let icon = icon.clone().fit_to_exact_size(icon_rect.size());
        if missing {
            icon.tint(Color32::from_white_alpha(115))
                .paint_at(ui, icon_rect);
        } else {
            icon.paint_at(ui, icon_rect);
        }
    }
    if compact {
        if !reserve_icon {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                FontId::proportional(16.0),
                visuals.text_color(),
            );
        } else if icon.is_none() {
            // 等后台图标加载时仍保留可点击的占位。
            ui.painter().rect_stroke(
                icon_rect.shrink(3.0),
                2.0,
                egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
                egui::StrokeKind::Inside,
            );
        }
        return response;
    }
    let color = if missing {
        ui.visuals().weak_text_color()
    } else {
        visuals.text_color()
    };
    let mut job = egui::text::LayoutJob::simple(
        label.to_owned(),
        FontId::proportional(13.0),
        color,
        size.x - 10.0,
    );
    job.halign = Align::Center;
    job.wrap.max_rows = 2;
    let galley = ui.painter().layout_job(job);
    let y = if reserve_icon {
        rect.top() + 41.0
    } else {
        rect.center().y - galley.size().y * 0.5
    };
    ui.painter()
        .galley(egui::pos2(rect.center().x, y), galley, color);
    response
}

/// 插件只借用路径并返回索引。宿主持有要画的标签与可执行目标。
fn pinned_items(cfg: &Config) -> Vec<Item> {
    if !cfg.plugins.pinned_apps_enabled() || cfg.pinned_apps.is_empty() {
        return Vec::new();
    }
    let encoded: Vec<Vec<u16>> = cfg
        .pinned_apps
        .iter()
        .take(MAX_PINS)
        .map(|app| app.path.as_os_str().encode_wide().collect())
        .collect();
    let paths: Vec<_> = encoded
        .iter()
        .map(|path| api::Path {
            units: path.as_ptr(),
            len: path.len(),
        })
        .collect();
    let mut indexes: Vec<usize> = Vec::with_capacity(paths.len());
    let visited = crate::plugin_host::with_module(api::ID, |module| unsafe {
        let Some(entry) = module.symbol::<api::Entry>(api::PATHS_SYMBOL) else {
            // 旧插件只会返回 EXE/LNK；宿主按保存的顺序补足对其他路径的支持。
            indexes.extend(0..paths.len());
            return Some(());
        };
        let plugin = entry().as_ref()?;
        (plugin.visit)(
            paths.as_ptr(),
            paths.len(),
            visit_index,
            (&mut indexes as *mut Vec<usize>) as usize,
        );
        Some(())
    })
    .flatten();
    if visited.is_none() {
        // 单元测试沿用官方插件模拟启用的约定，实际运行必须得到 DLL 回调。
        #[cfg(test)]
        indexes.extend(0..paths.len());
        #[cfg(not(test))]
        return Vec::new();
    }
    indexes
        .into_iter()
        .filter(|&index| index < paths.len())
        .map(|index| &cfg.pinned_apps[index])
        .map(|app| Item {
            label: app.name.clone(),
            icon: Some(AppTarget::File(app.path.clone())),
            plugin_item: None,
        })
        .collect()
}

/// 限制回调返回的索引数量，并保持插件给出的顺序。
unsafe extern "C" fn visit_index(context: usize, index: usize) {
    let indexes = &mut *(context as *mut Vec<usize>);
    if index < indexes.capacity() && !indexes.contains(&index) {
        indexes.push(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无需系统输入，在连续的 egui 帧中驱动首页。
    fn draw(
        ctx: &Context,
        home: &mut Home,
        icons: &mut Option<IconLoader>,
        keys: Keys,
    ) -> Option<Interaction> {
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(260.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| action = home.show(ui, icons, keys, true),
        );
        // 离屏测试没有渲染器，字体和图标纹理不会上传。
        output.textures_delta.clear();
        action
    }

    /// 上下键切换区块并跳过空区块，选中动作携带原插件及其稳定 ID。
    #[test]
    fn home_navigation_stays_with_the_selected_plugin() {
        let mut recent = Section::new("demo.recent", "Recent");
        recent.items = vec![Item {
            label: "Notes".into(),
            icon: None,
            plugin_item: Some("notes".into()),
        }];
        let empty = Section::new("demo.waiting", "Waiting");
        let mut tools = Section::new("demo.tools", "Tools");
        tools.items = vec![Item {
            label: "Terminal".into(),
            icon: None,
            plugin_item: Some("terminal".into()),
        }];
        let mut home = Home {
            sections: vec![recent, empty, tools],
            ..Home::default()
        };
        let ctx = Context::default();
        let mut icons = None;
        let down = Keys {
            down: true,
            ..Keys::default()
        };
        draw(&ctx, &mut home, &mut icons, down);
        assert_eq!(home.selected, Some((0, 0)));
        draw(&ctx, &mut home, &mut icons, down);
        assert_eq!(home.selected, Some((2, 0)));
        let action = draw(
            &ctx,
            &mut home,
            &mut icons,
            Keys {
                enter: true,
                ..Keys::default()
            },
        );
        assert!(
            matches!(action, Some(Interaction::Select { plugin, item }) if plugin == "demo.tools" && item == "terminal")
        );
        draw(
            &ctx,
            &mut home,
            &mut icons,
            Keys {
                up: true,
                ..Keys::default()
            },
        );
        assert_eq!(home.selected, Some((0, 0)));
    }

    /// 窄窗口的「更多」能用键盘翻页。停用后隐藏，重开后恢复保存的项目。
    #[test]
    fn keyboard_reaches_other_pages_and_disabled_plugin_hides_them() {
        let mut cfg = Config::default();
        for index in 0..7 {
            let app = PinnedApp::new("", format!(r"C:\Tools\app{index}.exe").into()).unwrap();
            assert!(cfg.add_pinned_app(app));
        }
        let ctx = egui::Context::default();
        let mut home = Home::default();
        home.sync(&cfg);
        let mut icons = None;
        let mut frame = |home: &mut Home, keys| draw(&ctx, home, &mut icons, keys);
        frame(
            &mut home,
            Keys {
                down: true,
                ..Keys::default()
            },
        );
        assert_eq!(home.selected, Some((0, 0)));
        let per_page = columns(240.0, PIN_GAP, true) - 1;
        for _ in 0..per_page {
            frame(
                &mut home,
                Keys {
                    right: true,
                    ..Keys::default()
                },
            );
        }
        assert!(matches!(
            frame(
                &mut home,
                Keys {
                    enter: true,
                    ..Keys::default()
                }
            ),
            Some(Interaction::PageChanged)
        ));
        assert_eq!(home.sections[0].offset, per_page);
        let action = frame(
            &mut home,
            Keys {
                enter: true,
                ..Keys::default()
            },
        );
        assert!(
            matches!(action, Some(Interaction::Open(AppTarget::File(path))) if path == cfg.pinned_apps[per_page].path)
        );
        frame(
            &mut home,
            Keys {
                up: true,
                ..Keys::default()
            },
        );
        assert!(!home.focused());
        cfg.plugins.set_enabled(api::ID, false);
        home.sync(&cfg);
        assert!(!home.available());
        cfg.plugins.set_enabled(api::ID, true);
        home.sync(&cfg);
        assert_eq!(home.sections[0].items.len(), 7);
    }

    /// 固定项的名称和路径随键盘选中项更新，回到搜索框后隐藏。
    #[test]
    fn pinned_cards_show_details_when_selected() {
        fn has_text(shape: &egui::Shape, label: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text() == label,
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, label)),
                _ => false,
            }
        }
        let mut cfg = Config::default();
        let editor = ("Pinned editor", r"C:\Tools\editor.exe");
        let folder = ("Pinned folder", r"C:\Tools\Folder");
        for (name, path) in [editor, folder] {
            assert!(cfg.add_pinned_app(PinnedApp::new(name, path.into()).unwrap()));
        }
        let mut home = Home::default();
        home.sync(&cfg);
        let mut tools = Section::new("demo.tools", "Tools");
        tools.items.push(Item {
            label: "Plugin item".into(),
            icon: None,
            plugin_item: Some("example".into()),
        });
        home.sections.push(tools);
        let ctx = Context::default();
        let mut icons = None;
        let mut verify_frame = |keys, selected| {
            draw(&ctx, &mut home, &mut icons, keys);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                home.show(ui, &mut icons, Keys::default(), true);
            });
            let painted = |label| output.shapes.iter().any(|shape| has_text(&shape.shape, label));
            for item in [editor, folder] {
                assert_eq!(painted(item.0), selected == Some(item), "{}", item.0);
                assert_eq!(painted(item.1), selected == Some(item), "{}", item.1);
            }
            assert!(painted("Plugin item"));
            output.textures_delta.clear();
        };
        verify_frame(Keys::default(), None);
        verify_frame(Keys { down: true, ..Keys::default() }, Some(editor));
        verify_frame(Keys { right: true, ..Keys::default() }, Some(folder));
        verify_frame(Keys { up: true, ..Keys::default() }, None);
    }
}
