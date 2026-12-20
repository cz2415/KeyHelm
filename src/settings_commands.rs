//! 命令管理。命令和快捷键共享设置草稿，按页脚的保存按钮统一生效。

use super::*;
use crate::commands::{self, CommandRow, UserCommand};
use windows::core::PWSTR;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Controls::{EM_SETREADONLY, EM_SETSEL};

pub(super) const LIST: i32 = 300;
pub(super) const NEW: i32 = 301;
pub(super) const ERROR: i32 = 302;
pub(super) const SOURCE: i32 = 303;
pub(super) const ROW_H: i32 = 28;
const FILTER: i32 = 304;
const TITLE: i32 = 305;
const ID: i32 = 306;
const ID_LABEL: i32 = 307;
const ALIASES: i32 = 308;
const ALIASES_LABEL: i32 = 309;
const DISPLAY_NAME: i32 = 310;
const DISPLAY_NAME_LABEL: i32 = 311;
const PRIMARY: i32 = 312;
const PRIMARY_LABEL: i32 = 313;
const ARGS: i32 = 314;
const ARGS_LABEL: i32 = 315;
const BROWSE: i32 = 316;
const DELETE: i32 = 317;
const REVERT: i32 = 318;
const COUNT: i32 = 319;
const BROWSE_W: i32 = 78;

#[derive(Default)]
pub(super) struct Editor {
    rows: Vec<ListRow>,
    id: Option<String>,
    creating: bool,
    user: bool,
    dirty: bool,
}

struct ListRow {
    id: String,
    aliases: String,
}

/// 命令页沿用快捷键的列表、表单和设置窗口主题。
pub(super) unsafe fn build(hwnd: HWND, en: bool) {
    edit(hwnd, FILTER, PAD, 54, MAP_LIST_WIDTH - 94);
    soft_button(
        hwnd,
        en,
        NEW,
        ("＋ 新建", "+ New"),
        Rect::wh(PAD + MAP_LIST_WIDTH - 86, 54, 86, FIELD_H),
    );
    for (x, width, zh, eng) in [
        (10, paint::COMMAND_ALIAS_COLUMN - 10, "完整命令名", "Command ID"),
        (
            paint::COMMAND_ALIAS_COLUMN,
            MAP_LIST_WIDTH - paint::COMMAND_ALIAS_COLUMN,
            "别名",
            "Aliases",
        ),
    ] {
        let label = small_text(hwnd, 0, PAD + x, 86, width, 17);
        let label_text = wide(keys::tr(en, zh, eng));
        let _ = SetWindowTextW(label, PCWSTR(label_text.as_ptr()));
        bind(label, zh, eng);
    }
    add(
        hwnd,
        w!("LISTBOX"),
        "",
        WS_TABSTOP.0 | WS_VSCROLL.0 | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32,
        0,
        LIST,
        PAD,
        103,
        MAP_LIST_WIDTH,
        ROW_H * MAP_VISIBLE_ROWS,
        false,
    );
    let height = with_ui(|u| (ROW_H as f32 * u.sc).round() as isize).unwrap_or(ROW_H as isize);
    send(hwnd, LIST, LB_SETITEMHEIGHT, 0, height);
    small_text(hwnd, COUNT, PAD, 387, MAP_LIST_WIDTH, 17);

    let right = EDITOR_X + EDITOR_W;
    heading(hwnd, TITLE, "", EDITOR_X, 54, EDITOR_W - 180);
    soft_button(
        hwnd,
        en,
        REVERT,
        ("撤销编辑", "Revert edit"),
        Rect::wh(right - 180, 54, 86, 25),
    );
    soft_button(hwnd, en, DELETE, ("删除", "Delete"), Rect::wh(right - 86, 54, 86, 25));
    small_text(hwnd, SOURCE, EDITOR_X, 81, EDITOR_W, 19);
    label_id(
        hwnd,
        ID_LABEL,
        EDITOR_X,
        103,
        EDITOR_W,
        en,
        ("完整命令名", "Command ID"),
    );
    edit(hwnd, ID, EDITOR_X, 122, EDITOR_W);
    label_id(hwnd, ALIASES_LABEL, EDITOR_X, 151, EDITOR_W, en, ("别名", "Aliases"));
    edit(hwnd, ALIASES, EDITOR_X, 170, EDITOR_W);
    label_id(hwnd, DISPLAY_NAME_LABEL, EDITOR_X, 199, EDITOR_W, en, ("显示名称", "Display name"));
    edit(hwnd, DISPLAY_NAME, EDITOR_X, 218, EDITOR_W);
    label_id(
        hwnd,
        PRIMARY_LABEL,
        EDITOR_X,
        247,
        EDITOR_W,
        en,
        ("程序或路径", "Program or path"),
    );
    edit(hwnd, PRIMARY, EDITOR_X, 266, EDITOR_W - BROWSE_W - 8);
    button_t(hwnd, en, "浏览…", "Browse…", BROWSE, right - BROWSE_W, 266, BROWSE_W);
    label_id(hwnd, ARGS_LABEL, EDITOR_X, 295, EDITOR_W, en, ("参数", "Arguments"));
    edit(hwnd, ARGS, EDITOR_X, 314, EDITOR_W);
    small_text(hwnd, ERROR, EDITOR_X, 351, EDITOR_W, 40);
    apply_lang(hwnd, en);
}

/// 原地更新提示，保留未提交的表单文本。
pub(super) unsafe fn apply_lang(hwnd: HWND, en: bool) {
    for (id, zh, eng) in [
        (
            FILTER,
            "搜索命令 ID、名称或别名",
            "Search command IDs, names or aliases",
        ),
        (ID, "例如 user.open-notes", "Example: user.open-notes"),
        (ALIASES, "多个别名用逗号分隔", "Separate aliases with commas"),
        (DISPLAY_NAME, "可选，显示在搜索结果中", "Optional. Shown in search results."),
    ] {
        let hint = wide(keys::tr(en, zh, eng));
        send(hwnd, id, EM_SETCUEBANNER, 1, hint.as_ptr() as isize);
    }
    refresh(hwnd);
}

/// 重新读取已安装插件和当前草稿，过滤时保留表单及其选择。
pub(super) unsafe fn refresh(hwnd: HWND) {
    if with_ui(|u| u.page) != Some(COMMANDS) {
        return;
    }
    refresh_list(hwnd);
    let Some((id, creating)) = with_ui(|u| (u.commands.id.clone(), u.commands.creating)) else {
        return;
    };
    if creating || id.as_deref().and_then(find).is_some() {
        show_editor(hwnd);
    } else {
        let first = with_ui(|u| u.commands.rows.first().map(|row| row.id.clone())).flatten();
        load(hwnd, first.as_deref(), false);
        select_current(hwnd);
    }
}

/// 搜索只替换可见列表，正在编辑的命令可以暂时被筛掉。
unsafe fn refresh_list(hwnd: HWND) {
    let query = text(hwnd, FILTER);
    let Some((labels, en)) = with_ui(|u| {
        let rows = commands::rows(&u.draft);
        u.commands.rows = commands::search(&rows, &query)
            .into_iter()
            .map(|row| ListRow {
                id: row.id.clone(),
                aliases: row.aliases.join(", "),
            })
            .collect();
        let labels = u
            .commands
            .rows
            .iter()
            .map(|row| wide(&format!("{}  {}", row.id, row.aliases)))
            .collect::<Vec<_>>();
        (labels, u.draft.is_en())
    }) else {
        return;
    };
    let list = ctl(hwnd, LIST);
    let top = send(hwnd, LIST, LB_GETTOPINDEX, 0, 0).max(0) as usize;
    let _ = SendMessageW(list, WM_SETREDRAW, Some(WPARAM(0)), Some(LPARAM(0)));
    send(hwnd, LIST, LB_RESETCONTENT, 0, 0);
    for label in &labels {
        send(hwnd, LIST, LB_ADDSTRING, 0, label.as_ptr() as isize);
    }
    if let Some(at) = select_current(hwnd) {
        if top <= at && at - top < MAP_VISIBLE_ROWS as usize {
            send(hwnd, LIST, LB_SETTOPINDEX, top, 0);
        }
    }
    let _ = SendMessageW(list, WM_SETREDRAW, Some(WPARAM(1)), Some(LPARAM(0)));
    let _ = InvalidateRect(Some(list), None, false);
    let count = labels.len();
    let summary = if count == 0 {
        keys::tr(en, "没有匹配的命令", "No matching commands").to_owned()
    } else if en {
        format!("{count} command{}", if count == 1 { "" } else { "s" })
    } else {
        format!("{count} 条命令")
    };
    set_text(hwnd, COUNT, &summary);
}

fn select_current(hwnd: HWND) -> Option<usize> {
    let at = with_ui(|u| {
        u.commands
            .rows
            .iter()
            .position(|row| Some(&row.id) == u.commands.id.as_ref())
    })
    .flatten();
    send(hwnd, LIST, LB_SETCURSEL, at.unwrap_or(usize::MAX), 0);
    at
}

fn find(id: &str) -> Option<CommandRow> {
    with_ui(|u| commands::rows(&u.draft).into_iter().find(|row| row.id == id)).flatten()
}

/// 装填表单时屏蔽变更通知，插件提供的 ID 只读。
unsafe fn load(hwnd: HWND, id: Option<&str>, creating: bool) {
    let row = id.and_then(find);
    let user = row.as_ref().and_then(|row| row.user.as_ref());
    let Some(was_filling) = with_ui(|u| {
        u.commands.id = row.as_ref().map(|row| row.id.clone());
        u.commands.creating = creating;
        u.commands.user = user.is_some();
        u.commands.dirty = false;
        std::mem::replace(&mut u.filling, true)
    }) else {
        return;
    };

    let id_text = if creating {
        "user."
    } else {
        row.as_ref().map_or("", |row| row.id.as_str())
    };
    send(hwnd, ID, EM_SETREADONLY, usize::from(!creating && user.is_none()), 0);
    set_text(hwnd, ID, id_text);
    set_text(
        hwnd,
        ALIASES,
        &row.as_ref().map_or_else(String::new, |row| row.aliases.join(", ")),
    );
    set_text(hwnd, DISPLAY_NAME, user.map_or("", |command| command.display_name.as_str()));
    let (primary, args) = user.map_or_else(|| ("", String::new()), UserCommand::fields);
    set_text(hwnd, PRIMARY, primary);
    set_text(hwnd, ARGS, &args);
    set_text(hwnd, ERROR, "");
    with_ui(|u| u.filling = was_filling);
    show_editor(hwnd);
}

/// 插件命令表单只开放别名，停用状态仍显示来源及动作。
unsafe fn show_editor(hwnd: HWND) {
    let Some((page, en, id, creating, user, dirty)) = with_ui(|u| {
        (
            u.page,
            u.draft.is_en(),
            u.commands.id.clone(),
            u.commands.creating,
            u.commands.user,
            u.commands.dirty,
        )
    }) else {
        return;
    };
    if page != COMMANDS {
        return;
    }
    let has_editor = creating || id.is_some();
    for id in [ID, ID_LABEL, ALIASES, ALIASES_LABEL, SOURCE, REVERT] {
        control_visible(hwnd, id, has_editor);
    }
    for id in [DISPLAY_NAME, DISPLAY_NAME_LABEL, ARGS, ARGS_LABEL, PRIMARY, PRIMARY_LABEL, BROWSE] {
        control_visible(hwnd, id, creating || user);
    }
    control_visible(hwnd, DELETE, user);
    let _ = EnableWindow(ctl(hwnd, REVERT), dirty || creating);
    let title = if creating {
        keys::tr(en, "新建命令", "New command")
    } else if has_editor {
        keys::tr(en, "编辑命令", "Edit command")
    } else {
        ""
    };
    set_text(hwnd, TITLE, title);
    let source = id.as_deref().and_then(find).map_or_else(String::new, |row| {
        if row.user.is_some() {
            row.source
        } else if row.available {
            format!("{} · {}", row.source, row.label)
        } else {
            format!(
                "{} · {} · {}",
                row.source,
                row.label,
                keys::tr(en, "已停用", "Disabled")
            )
        }
    });
    set_text(hwnd, SOURCE, &source);
}

/// 快捷键页可能还保留着未提交的编辑，只更新其中引用旧命令名的动作字段。
fn rename_shortcut_draft(hwnd: HWND, previous: &str, id: &str) {
    if previous == id || with_ui(|u| u.kind) != Some(Kind::Command) || text(hwnd, ED_ACT).trim() != previous {
        return;
    }
    let Some(was_filling) = with_ui(|u| std::mem::replace(&mut u.filling, true)) else {
        return;
    };
    set_text(hwnd, ED_ACT, id);
    with_ui(|u| u.filling = was_filling);
}

/// 校验并写入设置草稿，让刚添加的命令能立即在快捷键表单中选择。
pub(super) unsafe fn commit(hwnd: HWND) -> bool {
    let Some((en, dirty, creating, user, original)) = with_ui(|u| {
        (
            u.draft.is_en(),
            u.commands.dirty,
            u.commands.creating,
            u.commands.user,
            u.commands.id.clone(),
        )
    }) else {
        return false;
    };
    if !dirty {
        return true;
    }
    let id = if user || creating {
        text(hwnd, ID).trim().to_owned()
    } else if let Some(id) = &original {
        id.clone()
    } else {
        return false;
    };
    let aliases = text(hwnd, ALIASES)
        .split([',', '，'])
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .map(str::to_owned)
        .collect();
    let result = if user || creating {
        let (primary, args) = (text(hwnd, PRIMARY), text(hwnd, ARGS));
        let display_name = text(hwnd, DISPLAY_NAME).trim().to_owned();
        with_ui(|u| {
            // 只改名称或别名时保留原始参数，避免归一化旧配置迁移来的程序字符串。
            let unchanged = original.as_deref().and_then(|id| u.draft.user_command(id)).filter(|command| {
                let (previous_primary, previous_args) = command.fields();
                previous_primary == primary && previous_args == args
            });
            let mut command = match unchanged {
                Some(command) => command.clone(),
                None => UserCommand::from_fields(&primary, &args, en)?,
            };
            command.display_name = display_name;
            u.draft.save_user_command(original.as_deref(), &id, command, aliases)
        })
        .unwrap_or(Ok(()))
    } else {
        with_ui(|u| u.draft.set_command_aliases(&id, aliases)).unwrap_or(Ok(()))
    };
    if let Err(error) = result {
        set_text(hwnd, ERROR, &error);
        return false;
    }
    if let Some(previous) = original.as_deref() {
        rename_shortcut_draft(hwnd, previous, &id);
    }
    load(hwnd, Some(&id), false);
    if with_ui(|u| u.page) == Some(COMMANDS) {
        refresh_list(hwnd);
    }
    true
}

pub(super) unsafe fn new_command(hwnd: HWND) {
    if !commit(hwnd) {
        return;
    }
    load(hwnd, None, true);
    set_text(hwnd, FILTER, "");
    select_current(hwnd);
    let _ = SetFocus(Some(ctl(hwnd, ID)));
    send(hwnd, ID, EM_SETSEL, 5, 5);
}

/// 只有键盘录入和鼠标点击能改变编辑对象，程序设定选择时不提交两遍。
unsafe fn select_row(hwnd: HWND, at: usize) {
    let next = with_ui(|u| u.commands.rows.get(at).map(|row| row.id.clone())).flatten();
    if next.is_none() || next == with_ui(|u| u.commands.id.clone()).flatten() {
        return;
    }
    if commit(hwnd) {
        load(hwnd, next.as_deref(), false);
    }
    select_current(hwnd);
}

/// 搜索框用上下键将焦点交给结果列表。
pub(super) unsafe fn translate(hwnd: HWND, msg: &MSG) -> bool {
    if msg.hwnd != ctl(hwnd, FILTER) || msg.message != WM_KEYDOWN || !matches!(msg.wParam.0, 0x26 | 0x28) {
        return false;
    }
    if send(hwnd, LIST, LB_GETCURSEL, 0, 0) < 0 {
        let count = send(hwnd, LIST, LB_GETCOUNT, 0, 0);
        if count <= 0 {
            return false;
        }
        select_row(hwnd, if msg.wParam.0 == 0x26 { count as usize - 1 } else { 0 });
    }
    let _ = SetFocus(Some(ctl(hwnd, LIST)));
    true
}

/// 分派本页控件事件，删除先通过配置层检查现有快捷键引用。
pub(super) unsafe fn command(hwnd: HWND, id: i32, note: u32) -> bool {
    if !(LIST..=COUNT).contains(&id) || with_ui(|u| u.page) != Some(COMMANDS) {
        return false;
    }
    match (id, note) {
        (FILTER, EN_CHANGE) => refresh_list(hwnd),
        (LIST, LBN_SELCHANGE) => {
            if let Ok(at) = usize::try_from(send(hwnd, LIST, LB_GETCURSEL, 0, 0)) {
                select_row(hwnd, at);
            }
        }
        (NEW, BN_CLICKED) => new_command(hwnd),
        (DELETE, BN_CLICKED) => {
            let result = with_ui(|u| u.commands.id.clone().map(|id| u.draft.remove_user_command(&id))).flatten();
            match result {
                Some(Ok(())) => {
                    load(hwnd, None, false);
                    refresh(hwnd);
                }
                Some(Err(error)) => set_text(hwnd, ERROR, &error),
                None => {}
            }
        }
        (REVERT, BN_CLICKED) => {
            let id = with_ui(|u| u.commands.id.clone()).flatten();
            load(hwnd, id.as_deref(), false);
            refresh(hwnd);
        }
        (BROWSE, BN_CLICKED) => browse(hwnd),
        (ID | ALIASES | DISPLAY_NAME | PRIMARY | ARGS, EN_CHANGE) => {
            with_ui(|u| u.commands.dirty = true);
            set_text(hwnd, ERROR, "");
            let _ = EnableWindow(ctl(hwnd, REVERT), true);
        }
        _ => {}
    }
    true
}

/// 原生文件选择器优先显示可执行文件，手填路径也可使用 PATH 上的程序名。
unsafe fn browse(hwnd: HWND) {
    let en = with_ui(|u| u.draft.is_en()).unwrap_or(false);
    let filter = wide(keys::tr(
        en,
        "可执行文件 (*.exe)\0*.exe\0所有文件\0*.*\0",
        "Executables (*.exe)\0*.exe\0All files\0*.*\0",
    ));
    let title = wide(keys::tr(en, "选择要运行的程序", "Choose a program to run"));
    let mut path = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrTitle: PCWSTR(title.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if GetOpenFileNameW(&mut dialog).as_bool() {
        let end = path.iter().position(|&ch| ch == 0).unwrap_or(path.len());
        set_text(hwnd, PRIMARY, &String::from_utf16_lossy(&path[..end]));
    }
}

pub(super) fn draw_row(d: &DRAWITEMSTRUCT, font: HFONT, sc: f32, palette: &paint::Palette) {
    with_ui(|u| {
        if let Some(row) = u.commands.rows.get(d.itemID as usize) {
            paint::command_row(d, &row.id, &row.aliases, font, sc, palette);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens the command settings controls off screen without injecting input"]
    fn command_settings_commit_search_edit_and_protect_references() {
        unsafe {
            let cfg = Config::from_text("[plugins]\nscreen_search = false");
            let hwnd = create(cfg, true).expect("offscreen settings window");
            select_page(hwnd, COMMANDS);
            set_text(hwnd, FILTER, "screen_search/grid");
            select_row(hwnd, 0);
            assert_eq!(text(hwnd, ID), "screen_search/grid");
            assert!(text(hwnd, SOURCE).contains("已停用"));
            assert_ne!(GetWindowLongW(ctl(hwnd, ID), GWL_STYLE) & ES_READONLY, 0);
            assert!(!IsWindowVisible(ctl(hwnd, PRIMARY)).as_bool());
            assert!(!IsWindowVisible(ctl(hwnd, DISPLAY_NAME)).as_bool());
            set_text(hwnd, ALIASES, "网格别名");
            assert!(commit(hwnd));
            set_text(hwnd, FILTER, "网格别名");
            assert_eq!(send(hwnd, LIST, LB_GETCOUNT, 0, 0), 1);

            new_command(hwnd);
            set_text(hwnd, ID, "user.daily-report");
            set_text(hwnd, ALIASES, "日报， 运行日报, daily report");
            assert!(IsWindowVisible(ctl(hwnd, DISPLAY_NAME)).as_bool());
            set_text(hwnd, DISPLAY_NAME, "生成每日摘要");
            set_text(hwnd, PRIMARY, "powershell.exe");
            let args = r#"-NoProfile -NonInteractive -File "D:\My Scripts\report.ps1" -Name "中文 名" """#;
            set_text(hwnd, ARGS, args);

            // 切到快捷键页先提交命令到同一份草稿，用户无需先关闭设置窗口。
            select_page(hwnd, SHORTCUTS);
            assert_eq!(with_ui(|u| u.page), Some(SHORTCUTS));
            let command = with_ui(|u| u.draft.user_command("user.daily-report").cloned())
                .flatten()
                .unwrap();
            assert_eq!(command.display_name, "生成每日摘要");
            assert_eq!(find("user.daily-report").unwrap().label, "生成每日摘要");
            assert_eq!(command.run.program, "powershell.exe");
            assert_eq!(
                command.run.args[3..],
                [r"D:\My Scripts\report.ps1", "-Name", "中文 名", ""]
            );
            assert_eq!(
                with_ui(|u| u.draft.command_aliases("user.daily-report").to_vec()).unwrap(),
                ["日报", "运行日报", "daily report"]
            );

            new_map(hwnd);
            change_kind(hwnd, Kind::Command);
            set_text(hwnd, ED_TRIG, "f9");
            set_text(hwnd, ED_ACT, "user.daily-report");
            assert!(commit_editor(hwnd));
            let index = with_ui(|u| u.editing).flatten().unwrap();
            set_text(hwnd, ED_TRIG, "");
            select_page(hwnd, COMMANDS);
            set_text(hwnd, FILTER, "生成每日摘要");
            assert_eq!(send(hwnd, LIST, LB_GETCOUNT, 0, 0), 1);
            assert_eq!(text(hwnd, ID), "user.daily-report");
            assert_eq!(GetWindowLongW(ctl(hwnd, ID), GWL_STYLE) & ES_READONLY, 0);
            assert_eq!(text(hwnd, DISPLAY_NAME), "生成每日摘要");
            assert_eq!(text(hwnd, PRIMARY), "powershell.exe");
            assert_eq!(text(hwnd, ARGS), args);

            // 改名同时更新已提交绑定及还在修改触发键的表单，程序和参数保持原样。
            set_text(hwnd, ID, "user.report");
            select_page(hwnd, SHORTCUTS);
            assert_eq!(with_ui(|u| u.page), Some(SHORTCUTS));
            assert_eq!(text(hwnd, ED_ACT), "user.report");
            assert_eq!(text(hwnd, ED_TRIG), "");
            assert_eq!(with_ui(|u| (u.editing, u.dirty)), Some((Some(index), true)));
            assert_eq!(with_ui(|u| u.draft.maps[index].1.clone()).unwrap(), "{command:user.report}");
            assert!(find("user.daily-report").is_none());
            assert_eq!(find("user.report").unwrap().user.unwrap(), command);
            set_text(hwnd, ED_TRIG, "f9");
            assert!(commit_editor(hwnd));
            select_page(hwnd, COMMANDS);

            super::command(hwnd, DELETE, BN_CLICKED);
            assert!(!text(hwnd, ERROR).is_empty());
            assert!(find("user.report").is_some());
            with_ui(|u| {
                u.draft.maps.remove(index);
            });
            super::command(hwnd, DELETE, BN_CLICKED);
            assert!(find("user.report").is_none());
            assert_eq!(send(hwnd, LIST, LB_GETCOUNT, 0, 0), 0);
            let _ = DestroyWindow(hwnd);
        }
    }
}
