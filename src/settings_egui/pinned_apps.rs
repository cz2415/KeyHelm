//! 固定项目设置只编辑草稿，保存流程负责将顺序同步给启动器。

use std::path::PathBuf;

use egui::{Align, Button, Frame, Label, Layout, Margin, TextEdit, Ui};

use crate::commands::AppTarget;
use crate::config::Config;
use crate::keys::tr;
use crate::launcher::icons::IconLoader;
use crate::pinned_apps::{PinnedApp, MAX_PINS, MAX_PIN_NAME_CHARS};

#[derive(Default)]
pub(super) struct Editor {
    icons: Option<IconLoader>,
    error: Option<&'static str>,
}

struct DraggedApp(PathBuf);

enum Edit {
    Move { from: usize, to: usize },
    Replace(usize, Picker),
    Remove(usize),
}

#[derive(Clone, Copy)]
pub(super) enum Picker {
    File,
    Folder,
}

impl Picker {
    /// 文件选择保留快捷方式本身；目录选择只返回文件系统路径。
    fn choose(self, en: bool) -> Option<PathBuf> {
        match self {
            Self::File => super::choose_file_dialog(
                tr(en, "所有文件 (*.*)\0*.*\0", "All files (*.*)\0*.*\0"),
                tr(en, "选择固定的文件", "Choose a file to pin"),
                true,
            ),
            Self::Folder => choose_folder(tr(en, "选择固定的文件夹", "Choose a folder to pin")),
        }
    }
}

impl Editor {
    /// 页签离开后释放纹理和后台图标加载器，草稿由设置窗口保留。
    pub(super) fn leave(&mut self) {
        self.icons = None;
        self.error = None;
    }

    /// 从本机选择文件或文件夹，按当前列表顺序追加。
    pub(super) fn add(&mut self, config: &mut Config, en: bool, picker: Picker) {
        if config.pinned_apps.len() >= MAX_PINS {
            self.error = Some(tr(en, "固定列表已满。", "The pinned items list is full."));
            return;
        }
        let Some(path) = picker.choose(en) else {
            return;
        };
        let Some(app) = PinnedApp::new("", path) else {
            self.invalid_path(en);
            return;
        };
        self.error = if config.add_pinned_app(app) {
            None
        } else {
            Some(tr(en, "这个项目已固定。", "This item is already pinned."))
        };
    }

    /// 绘制当前顺序，行内操作在遍历结束后再修改列表。
    pub(super) fn ui(&mut self, ui: &mut Ui, config: &mut Config, en: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(config.pinned_apps.len() < MAX_PINS, |ui| {
                if ui.button(tr(en, "添加文件…", "Add file…")).clicked() {
                    self.add(config, en, Picker::File);
                }
                if ui.button(tr(en, "添加文件夹…", "Add folder…")).clicked() {
                    self.add(config, en, Picker::Folder);
                }
            });
        });
        if let Some(error) = self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if config.pinned_apps.is_empty() {
            ui.weak(tr(en, "尚未固定项目", "No pinned items yet"));
            return;
        }

        let mut edit = None;
        let mut dropped = None;
        let mut visible_targets = Vec::new();
        let count = config.pinned_apps.len();
        for (index, app) in config.pinned_apps.iter_mut().enumerate() {
            let target = AppTarget::File(app.path.clone());
            let id = ui.make_persistent_id(&app.path);
            let row = Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().window_stroke)
                .corner_radius(6)
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    edit = self
                        .row(ui, id, app, &target, index, count, en)
                        .or(edit.take());
                })
                .response;
            if ui.clip_rect().intersects(row.rect) {
                // 只加载滚动视图中实际可见的图标，避免大列表反复替换缓存。
                visible_targets.push(target);
            }
            // 子控件也属于放置区，鼠标压在名称输入框上时仍可完成排序。
            if let Some(source) = egui::DragAndDrop::payload::<DraggedApp>(ui.ctx())
                .filter(|_| row.container_contains_pointer())
            {
                let after = ui
                    .ctx()
                    .pointer_interact_pos()
                    .is_some_and(|point| point.y >= row.rect.center().y);
                let y = if after {
                    row.rect.bottom()
                } else {
                    row.rect.top()
                };
                ui.painter()
                    .hline(row.rect.x_range(), y, ui.visuals().selection.stroke);
                if ui.input(|input| input.pointer.any_released()) {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                    dropped = Some((source, index, after));
                }
            }
        }
        if let Some((source, index, after)) = dropped {
            edit = config
                .pinned_apps
                .iter()
                .position(|candidate| candidate.path_eq(&source.0))
                .map(|from| Edit::Move {
                    from,
                    to: drop_index(from, index, after),
                })
                .or(edit);
        }
        IconLoader::update_targets(&mut self.icons, ui.ctx(), visible_targets.iter());
        match edit {
            Some(Edit::Move { from, to }) if from != to => {
                let app = config.pinned_apps.remove(from);
                config.pinned_apps.insert(to, app);
                self.error = None;
            }
            Some(Edit::Replace(index, picker)) => self.relocate(config, index, en, picker),
            Some(Edit::Remove(index)) => {
                config.pinned_apps.remove(index);
                self.error = None;
            }
            _ => {}
        }
    }

    /// 路径替换保留名称与顺序，也能修复已经移动的项目。
    fn relocate(&mut self, config: &mut Config, index: usize, en: bool, picker: Picker) {
        let Some(path) = picker.choose(en) else {
            return;
        };
        if config
            .pinned_apps
            .iter()
            .enumerate()
            .any(|(other, app)| index != other && app.path_eq(&path))
        {
            self.error = Some(tr(en, "这个项目已固定。", "This item is already pinned."));
            return;
        }
        if !PinnedApp::eligible_path(&path) {
            self.invalid_path(en);
            return;
        }
        config.pinned_apps[index].path = path;
        self.error = None;
    }

    /// 配置只能保存普通文件系统路径。
    fn invalid_path(&mut self, en: bool) {
        self.error = Some(tr(
            en,
            "请选择有效的文件或文件夹。",
            "Choose a valid file or folder.",
        ));
    }

    /// 路径作为编辑控件的稳定 ID，移动后仍对应同一个应用。
    fn row(
        &self,
        ui: &mut Ui,
        id: egui::Id,
        app: &mut PinnedApp,
        target: &AppTarget,
        index: usize,
        count: usize,
        en: bool,
    ) -> Option<Edit> {
        let mut edit = None;
        ui.horizontal(|ui| {
            ui.dnd_drag_source(id.with("drag"), DraggedApp(app.path.clone()), |ui| {
                ui.label("≡")
            })
            .response
            .on_hover_text(tr(en, "拖动排序", "Drag to reorder"));
            if let Some(icons) = &self.icons {
                ui.add(icons.image_for(target));
            } else {
                ui.add_space(18.0);
            }
            let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr(en, "移除", "Remove")).clicked() {
                    edit = Some(Edit::Remove(index));
                }
                if ui
                    .add_enabled(index + 1 < count, Button::new(tr(en, "下移", "Move down")))
                    .clicked()
                {
                    edit = Some(Edit::Move {
                        from: index,
                        to: index + 1,
                    });
                }
                if ui
                    .add_enabled(index > 0, Button::new(tr(en, "上移", "Move up")))
                    .clicked()
                {
                    edit = Some(Edit::Move {
                        from: index,
                        to: index - 1,
                    });
                }
                ui.add(
                    TextEdit::singleline(&mut app.name)
                        .id(id.with("name"))
                        .char_limit(MAX_PIN_NAME_CHARS)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr(en, "显示名称", "Display name")),
                )
                .on_hover_text(tr(en, "显示名称", "Display name"));
            });
        });
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            ui.menu_button(tr(en, "重新定位…", "Relocate…"), |ui| {
                if ui.button(tr(en, "选择文件…", "Choose file…")).clicked() {
                    edit = Some(Edit::Replace(index, Picker::File));
                    ui.close();
                }
                if ui.button(tr(en, "选择文件夹…", "Choose folder…")).clicked() {
                    edit = Some(Edit::Replace(index, Picker::Folder));
                    ui.close();
                }
            });
            let path = app.path.to_string_lossy();
            let space = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(space, Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(path.as_ref()).truncate())
                    .on_hover_text(path.as_ref());
            });
        });
        edit
    }
}

/// 将释放点所在的行边界，换算为移走原行后的新下标。
fn drop_index(from: usize, row: usize, after: bool) -> usize {
    let boundary = row + usize::from(after);
    boundary - usize::from(from < boundary)
}

/// 用 Windows 文件对话框的目录模式选取本机或网络文件夹。
fn choose_folder(title: &str) -> Option<PathBuf> {
    use windows::{
        core::PCWSTR,
        Win32::{
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            },
            UI::{
                Shell::{
                    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
                    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
                },
                WindowsAndMessaging::GetForegroundWindow,
            },
        },
    };

    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return None;
        }
        let result = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let options = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(
                    options
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR,
                )
                .ok()?;
            dialog.SetTitle(PCWSTR(title.as_ptr())).ok()?;
            dialog.Show(Some(GetForegroundWindow())).ok()?;
            let path = dialog
                .GetResult()
                .ok()?
                .GetDisplayName(SIGDN_FILESYSPATH)
                .ok()?;
            // Shell 通过任务分配器返回字符串，在退出 COM 前释放。
            let result = path.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(path.0.cast()));
            result
        })();
        CoUninitialize();
        result
    }
}

/// 保存前整理名称，空名称使用文件名。
pub(super) fn normalize(config: &mut Config) -> Result<(), &'static str> {
    let en = config.is_en();
    for app in &mut config.pinned_apps {
        *app = PinnedApp::new(&app.name, app.path.clone()).ok_or_else(|| {
            tr(
                en,
                "固定项目的名称或路径无效。",
                "A pinned item has an invalid name or path.",
            )
        })?;
    }
    Ok(())
}

/// 当启动器和设置窗口同时编辑列表时，提示用户载入并查看最新顺序。
pub(super) fn conflict(en: bool) -> &'static str {
    tr(
        en,
        "固定列表已在其他窗口修改。请载入已保存的列表后再编辑。",
        "Pinned items changed in another window. Reload the saved list before editing.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_uses_the_slot_before_or_after_the_target_row() {
        assert_eq!(drop_index(0, 3, true), 3);
        assert_eq!(drop_index(3, 0, false), 0);
        assert_eq!(drop_index(2, 2, true), 2);
        assert_eq!(drop_index(2, 2, false), 2);
        assert_eq!(drop_index(0, 1, false), 0);
    }

    /// 名称输入框覆盖行背景时仍可在这一行放置拖动的应用。
    #[test]
    fn drag_can_drop_over_a_name_field() {
        use egui::{Event, Modifiers, PointerButton, Pos2};

        let mut config = Config::default();
        let first = PinnedApp::new("One", PathBuf::from(r"C:\Programs\one.exe")).unwrap();
        let second = PinnedApp::new("Two", PathBuf::from(r"C:\Programs\two.exe")).unwrap();
        config.pinned_apps = vec![first.clone(), second.clone()];
        let mut editor = Editor::default();
        let ctx = egui::Context::default();

        let run = |editor: &mut Editor, config: &mut Config, events| {
            let mut ids = [egui::Id::NULL; 2];
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(520.0, 320.0),
                    )),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    ids = [
                        ui.make_persistent_id(&second.path).with("drag"),
                        ui.make_persistent_id(&first.path).with("name"),
                    ];
                    editor.ui(ui, config, true);
                },
            );
            output.textures_delta.clear();
            ids.map(|id| ctx.read_response(id).map(|response| response.rect.center()))
        };
        let [Some(source), Some(target)] = run(&mut editor, &mut config, Vec::new()) else {
            panic!("pinned app controls were not rendered");
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run(
            &mut editor,
            &mut config,
            vec![Event::PointerMoved(source), button(source, true)],
        );
        run(&mut editor, &mut config, vec![Event::PointerMoved(target)]);
        run(&mut editor, &mut config, vec![button(target, false)]);
        assert_eq!(config.pinned_apps, [second, first]);
    }
}
