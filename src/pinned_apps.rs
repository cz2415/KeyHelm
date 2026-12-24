//! 固定项目的持久数据与 Windows 路径校验。

use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf, Prefix},
};

use crate::plugins::remap::same_executable_path;

/// 限制每次需要解析、排序与展示的条目总数。
pub(crate) const MAX_PINS: usize = 64;
/// 显示名称允许使用一个完整的 Windows 文件名长度。
pub(crate) const MAX_PIN_NAME_CHARS: usize = 255;
const MAX_PATH_UNITS: usize = 32_767;

/// 首页和设置使用同一名称，也能覆盖旧插件清单中的名称。
pub(crate) fn label(en: bool) -> &'static str {
    crate::keys::tr(en, "固定项目", "Pinned items")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PinnedApp {
    pub name: String,
    pub path: PathBuf,
}

impl PinnedApp {
    /// 保存实际的文件系统路径。空名称使用文件名，路径失效时也保留条目。
    pub(crate) fn new(name: &str, path: PathBuf) -> Option<Self> {
        if !Self::eligible_path(&path) {
            return None;
        }
        let name = name.trim();
        let name = if name.is_empty() {
            let name = if path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk")
            }) {
                // 沿用已有程序和快捷方式的默认名称。
                path.file_stem()
            } else {
                path.file_name()
            };
            // 盘符和共享根目录没有最后一个路径组件，显示其完整路径。
            name.and_then(|value| value.to_str())
                .or_else(|| path.to_str())?
                .trim()
        } else {
            name
        };
        if name.is_empty()
            || name.chars().count() > MAX_PIN_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            name: name.to_owned(),
            path,
        })
    }

    /// 接收普通文件系统绝对路径，允许不存在的路径以保留用户原配置。
    pub(crate) fn eligible_path(path: &Path) -> bool {
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(prefix)) if {
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..))
            })
            && path.to_str().is_some_and(|value| {
                !value.chars().any(char::is_control)
                    && (value.len() <= MAX_PATH_UNITS
                        || value.encode_utf16().take(MAX_PATH_UNITS + 1).count() <= MAX_PATH_UNITS)
            })
    }

    /// 文件搜索和选择器可能采用不同的分隔符、大小写或尾部分隔符。
    pub(crate) fn path_eq(&self, path: &Path) -> bool {
        /// 统一路径分隔符，同时避免为常见的反斜杠路径分配字符串。
        fn windows_text(path: &Path) -> Option<Cow<'_, str>> {
            path.to_str().map(|value| {
                let value = value.trim_end_matches(['/', '\\']);
                if value.contains('/') {
                    Cow::Owned(value.replace('/', "\\"))
                } else {
                    Cow::Borrowed(value)
                }
            })
        }

        path.is_absolute()
            && windows_text(&self.path)
                .zip(windows_text(path))
                .is_some_and(|(left, right)| same_executable_path(&left, &right))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 接受应用、数据文件、脚本及目录，同时排除非文件系统路径。
    #[test]
    fn pinned_apps_accept_absolute_files_and_directories() {
        let pin = PinnedApp::new(" ", PathBuf::from(r"C:\工具\编辑器.EXE")).unwrap();
        assert_eq!(pin.name, "编辑器");
        assert!(PinnedApp::new("Notes", PathBuf::from(r"C:\Start Menu\Notes.lnk")).is_some());
        assert!(PinnedApp::new("Notes", PathBuf::from(r"C:Notes.exe")).is_none());
        for (path, name) in [
            (r"C:\Notes.txt", "Notes.txt"),
            (r"C:\Tasks\backup.ps1", "backup.ps1"),
            (r"C:\Work\v1.0\", "v1.0"),
            (r"C:\", r"C:\"),
            (r"\\server\share\Tools", "Tools"),
        ] {
            assert_eq!(PinnedApp::new("", path.into()).unwrap().name, name);
        }
        assert!(PinnedApp::new("", r"\\.\pipe\keyhelm".into()).is_none());
        assert!(PinnedApp::new("", "https://example.com".into()).is_none());
        assert!(PinnedApp::new("Notes", PathBuf::from("C:\\No\0tes.exe")).is_none());
        assert!(PinnedApp::new("No\ntes", PathBuf::from(r"C:\Notes.exe")).is_none());
    }

    /// 搜索结果和手工路径使用不同写法时仍能定位到同一个固定项。
    #[test]
    fn pinned_apps_match_windows_path_variants() {
        let pin = PinnedApp::new("", PathBuf::from(r"\\?\C:\Äpps\Notes.EXE")).unwrap();
        assert!(pin.path_eq(Path::new("c:/äpps/notes.exe")));
        assert!(!pin.path_eq(Path::new("d:/äpps/notes.exe")));
        let pin = PinnedApp::new("", PathBuf::from(r"\\?\UNC\server\Share\Notes.lnk")).unwrap();
        assert!(pin.path_eq(Path::new(r"\\SERVER\share\notes.lnk")));
        let folder = PinnedApp::new("", PathBuf::from("C:\\Work\\")).unwrap();
        assert!(folder.path_eq(Path::new("c:/work")));
    }
}
