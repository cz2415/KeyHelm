//! 仅在启动器搜索线程中合并快捷方式和 Windows 应用目录。

use std::cell::OnceCell;
use std::collections::{hash_map::Entry, HashMap};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::*;

use super::aliases::{add_desktop_names, add_package_aliases, add_version_names};
use super::package::PackageReader;
use super::pinyin::{has_han, Pinyin};
use super::AppEntry;
use crate::commands::AppTarget;

/// 先发布开始菜单。Windows 枚举 AppsFolder 可能较慢，期间仍可搜索和启动。
pub(super) fn scan_apps(
    cancel: &Weak<()>,
    publish_links: impl FnOnce(Vec<AppEntry>),
) -> Vec<AppEntry> {
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let mut apps = Vec::new();
    let pinyin = OnceCell::new();
    for (programs, startup) in [
        (FOLDERID_Programs, FOLDERID_Startup),
        (FOLDERID_CommonPrograms, FOLDERID_CommonStartup),
    ] {
        if let Some(root) = known_folder(&programs) {
            scan_folder(&root, known_folder(&startup).as_deref(), &mut apps, cancel);
        }
    }
    for app in &mut apps {
        if cancel.strong_count() == 0 {
            break;
        }
        if com {
            unsafe { localize_shortcut(app) };
        }
        add_pinyin(app, &pinyin);
    }
    if !com {
        return merge_apps(apps, cancel, |_| None);
    }
    let mut apps = merge_apps(apps, cancel, |target| unsafe { destination(target) });
    if cancel.strong_count() != 0 {
        publish_links(apps.clone());
        unsafe { scan_shell(&mut apps, cancel, &pinyin) };
    }
    let result = merge_apps(apps, cancel, |target| unsafe { destination(target) });
    unsafe { CoUninitialize() };
    result
}

/// Windows 可为快捷方式本地化显示名，保留磁盘上的原名用于搜索。
unsafe fn localize_shortcut(app: &mut AppEntry) {
    let AppTarget::File(path) = &app.target else {
        return;
    };
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
    else {
        return;
    };
    let Some(mut name) = item
        .GetDisplayName(SIGDN_NORMALDISPLAY)
        .ok()
        .and_then(|s| take_text(s))
    else {
        return;
    };
    if name
        .get(name.len().saturating_sub(4)..)
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".lnk"))
    {
        name.truncate(name.len() - 4);
    }
    if !name.is_empty() && name != app.name {
        let original = std::mem::replace(&mut app.name, name);
        app.folded = app.name.to_lowercase();
        app.add_alias(&original);
    }
}

/// 收录显示名和中文别名的拼音，整个索引阶段复用同一个转写器。
fn add_pinyin(app: &mut AppEntry, converter: &OnceCell<Option<Pinyin>>) {
    let aliases: Vec<_> = std::iter::once(&app.name)
        .chain(&app.aliases)
        .filter(|name| has_han(name))
        .filter_map(|name| converter.get_or_init(Pinyin::new).as_ref()?.aliases(name))
        .flatten()
        .collect();
    for alias in aliases {
        app.add_alias(&alias);
    }
}

/// 读取 Shell 返回的字符串，连同无效 UTF-16 的情况一起释放原始内存。
pub(super) unsafe fn take_text(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let text = value.to_string().ok();
    CoTaskMemFree(Some(value.0.cast()));
    text.filter(|s| !s.is_empty())
}

/// 直接使用本地化显示名和绝对标识，避免把应用 ID 当作磁盘路径。
unsafe fn scan_shell(
    apps: &mut Vec<AppEntry>,
    cancel: &Weak<()>,
    pinyin: &OnceCell<Option<Pinyin>>,
) {
    let Ok(folder) =
        SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
    else {
        return;
    };
    let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
        return;
    };
    let packages = OnceCell::new();
    while cancel.strong_count() != 0 {
        let mut next = [None];
        if items.Next(&mut next, None).is_err() {
            break;
        }
        let Some(item) = next[0].take() else { break };
        let Some(name) = item
            .GetDisplayName(SIGDN_NORMALDISPLAY)
            .ok()
            .and_then(|s| take_text(s))
        else {
            continue;
        };
        let Ok(pidl) = SHGetIDListFromObject(&item) else {
            continue;
        };
        if pidl.is_null() {
            continue;
        }
        // ILGetSize 包括结尾的空项，复制后即可释放 Shell 分配的内存。
        let size = ILGetSize(Some(pidl)) as usize;
        let bytes = Arc::from(std::slice::from_raw_parts(pidl.cast::<u8>(), size));
        CoTaskMemFree(Some(pidl.cast()));
        if size > 2 {
            let mut app = AppEntry::new(name, AppTarget::Shell(bytes));
            if let Ok(item) = item.cast::<IShellItem2>() {
                if let Some(id) = item
                    .GetString(&PKEY_AppUserModel_ID)
                    .ok()
                    .and_then(|s| take_text(s))
                {
                    add_shell_aliases(&mut app, &id, &item, &packages);
                }
            }
            add_pinyin(&mut app, pinyin);
            apps.push(app);
        }
    }
}

/// 从系统应用标识补充语言无关的名称，用原有 Shell 目标启动和取图标。
unsafe fn add_shell_aliases(
    app: &mut AppEntry,
    id: &str,
    item: &IShellItem2,
    packages: &OnceCell<Option<PackageReader>>,
) {
    if let Some((family, _)) = id.split_once('!') {
        if let Some((package, _)) = family.rsplit_once('_') {
            let product = package.rsplit('.').next().unwrap_or(package);
            app.add_product_alias(product);
        }
        if let Some(reader) = packages.get_or_init(|| PackageReader::new()) {
            reader.add_aliases(app, id, item);
        }
        add_package_aliases(app, id);
    } else {
        let path = Path::new(id);
        if let Some(stem) = desktop_executable_stem(path) {
            add_desktop_names(app, stem);
            add_version_names(app, path);
        }
    }
}

/// 只有绝对 EXE 路径能安全用作经典应用的文件标识。
fn desktop_executable_stem(path: &Path) -> Option<&str> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return None;
    }
    path.file_stem()?.to_str()
}

/// 只读目标属性，不调用会弹窗或联网修复快捷方式的 Resolve。
unsafe fn destination(target: &AppTarget) -> Option<String> {
    let item: IShellItem2 = match target {
        AppTarget::File(path) => {
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let shortcut: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            shortcut
                .cast::<IPersistFile>()
                .ok()?
                .Load(PCWSTR(wide.as_ptr()), STGM_READ)
                .ok()?;
            let mut text = [0; 1024];
            shortcut.GetPath(&mut text, std::ptr::null_mut(), 0).ok()?;
            let end = text.iter().position(|&x| x == 0)?;
            return (end > 0 && end < text.len() - 1)
                .then(|| String::from_utf16_lossy(&text[..end]));
        }
        AppTarget::Shell(id) => SHCreateItemFromIDList(id.as_ptr().cast()).ok()?,
    };
    take_text(item.GetString(&PKEY_Link_TargetParsingPath).ok()?)
}

/// 同名才解析目标。同一目标优先保留原快捷方式，并合并其他入口的搜索词。
fn merge_apps(
    mut apps: Vec<AppEntry>,
    cancel: &Weak<()>,
    resolve: impl Fn(&AppTarget) -> Option<String>,
) -> Vec<AppEntry> {
    apps.sort_unstable_by(|a, b| {
        a.folded
            .cmp(&b.folded)
            .then_with(|| a.target.cmp(&b.target))
    });
    apps.dedup_by(|a, b| a.target == b.target);
    let mut merged: Vec<AppEntry> = Vec::with_capacity(apps.len());
    let mut entries = apps.into_iter().peekable();
    let mut seen = HashMap::new();
    while let Some(app) = entries.next() {
        if cancel.strong_count() == 0 {
            return Vec::new();
        }
        let more = entries.peek().is_some_and(|next| next.folded == app.folded);
        let mut duplicate = None;
        if more || !seen.is_empty() {
            if let Some(path) = resolve(&app.target) {
                match seen.entry(path.to_lowercase()) {
                    Entry::Occupied(entry) => duplicate = Some(*entry.get()),
                    Entry::Vacant(entry) => {
                        entry.insert(merged.len());
                    }
                }
            }
        }
        if let Some(idx) = duplicate {
            for alias in app.aliases {
                merged[idx].add_alias(&alias);
            }
        } else {
            merged.push(app);
        }
        if !more {
            seen.clear();
        }
    }
    merged
}

/// 解析当前用户或公共开始菜单的目录，遵循 Windows 目录重定向。
fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let result = PathBuf::from(std::ffi::OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Some(result)
    }
}

/// 不进入目录联接或符号链接，避免访问树外位置或形成遍历循环。
fn scan_folder(root: &Path, startup: Option<&Path>, apps: &mut Vec<AppEntry>, cancel: &Weak<()>) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        if cancel.strong_count() == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.strong_count() == 0 {
                return;
            }
            let Ok(ty) = entry.file_type() else { continue };
            let path = entry.path();
            if ty.is_dir() {
                if startup.is_some_and(|dir| dir.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                {
                    continue;
                }
                if entry
                    .metadata()
                    .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0)
                {
                    pending.push(path);
                }
            } else if ty.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            {
                if let Some(stem) = path.file_stem() {
                    let name = stem.to_string_lossy().into_owned();
                    apps.push(AppEntry::new(name, AppTarget::File(path)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造没有真实文件依赖的索引项。
    fn entry(name: &str, path: &str) -> AppEntry {
        AppEntry::new(name.into(), AppTarget::File(path.into()))
    }

    #[test]
    fn wechat_brand_alias_identifies_the_installed_messenger() {
        let mut weixin = entry("微信", "微信.lnk");
        add_desktop_names(&mut weixin, "WEIXIN");
        assert!(weixin.has_name("wechat"));
        assert!(weixin.has_name("weixin"));
        assert_eq!(weixin.name, "微信");
        assert_eq!(weixin.target, AppTarget::File("微信.lnk".into()));

        let mut wechat = entry("WeChat", "WeChat.lnk");
        add_desktop_names(&mut wechat, "WeChat");
        assert!(wechat.has_name("微信"));

        for (name, stem) in [
            ("卸载微信", "Weixin"),
            ("微信开发者工具", "WeChatDevTools"),
            ("微信", "Uninstall"),
        ] {
            let mut other = entry(name, "Other.lnk");
            add_desktop_names(&mut other, stem);
            assert!(!other.has_name("wechat"), "{name}");
        }
    }

    #[test]
    fn merge_only_resolves_collisions_and_prefers_shortcuts() {
        let lifetime = Arc::new(());
        let mut shell = entry("Editor", "");
        shell.target = AppTarget::Shell(Arc::from([0u8; 2]));
        shell.add_alias("Edit Tool");
        let apps = vec![
            shell,
            entry("editor", "a.lnk"),
            entry("Editor", "b.lnk"),
            entry("Editor", "c.lnk"),
            entry("Editor", "unknown.lnk"),
            entry("Unique", "unique.lnk"),
        ];
        let merged = merge_apps(apps, &Arc::downgrade(&lifetime), |target| match target {
            AppTarget::Shell(_) => Some("EDITOR.EXE".into()),
            AppTarget::File(path) => match path.to_str().unwrap() {
                "a.lnk" | "b.lnk" => Some("editor.exe".into()),
                "c.lnk" => Some("other/editor.exe".into()),
                "unknown.lnk" => None,
                _ => panic!("unique names need no resolution"),
            },
        });
        let paths: Vec<_> = merged.iter().map(|app| &app.target).collect();
        let expected = ["a.lnk", "c.lnk", "unknown.lnk", "unique.lnk"]
            .map(|path| AppTarget::File(path.into()));
        assert_eq!(paths, expected.iter().collect::<Vec<_>>());
        assert!(merged[0].has_name("edit tool"));
    }

    #[test]
    fn skips_only_the_configured_startup_folder() {
        let root = std::env::temp_dir().join(format!("keyhelm-links-{}", std::process::id()));
        let startup = root.join("Startup");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&startup).unwrap();
        let regular = root.join("Tool.lnk");
        let auto = startup.join("Tool.lnk");
        fs::write(&regular, []).unwrap();
        fs::write(&auto, []).unwrap();
        let lifetime = Arc::new(());
        let mut apps = Vec::new();
        scan_folder(&root, Some(&startup), &mut apps, &Arc::downgrade(&lifetime));
        fs::remove_file(&regular).unwrap();
        fs::remove_file(auto).unwrap();
        fs::remove_dir(startup).unwrap();
        fs::remove_dir(root).unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].target, AppTarget::File(regular));
    }
}
