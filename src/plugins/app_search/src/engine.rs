//! 应用搜索。管理开始菜单、AppsFolder 索引和精确 PATH 查询。

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Weak};

use crate::commands::{AppTarget, ResultCommand};
use crate::search::{SearchChange, SearchResponse, SearchResult, SearchSession, SearchWake};

#[path = "aliases.rs"]
mod aliases;
#[path = "catalog.rs"]
mod catalog;
#[path = "package.rs"]
mod package;
#[path = "pinyin.rs"]
mod pinyin;
use catalog::scan_apps;

#[derive(Clone)]
struct AppEntry {
    name: String,
    folded: String,
    aliases: Vec<String>,
    target: AppTarget,
}

impl AppEntry {
    /// 一个应用条目只有一个显示名和启动目标，别名只参与匹配。
    fn new(name: String, target: AppTarget) -> Self {
        Self {
            folded: name.to_lowercase(),
            name,
            aliases: Vec::new(),
            target,
        }
    }

    /// 索引阶段合并重复的搜索词，避免每次查询时再转换大小写。
    fn add_alias(&mut self, alias: &str) {
        let alias = alias.trim().to_lowercase();
        if !alias.is_empty() && alias != self.folded && !self.aliases.contains(&alias) {
            self.aliases.push(alias);
        }
    }

    /// 产品标识和文件名常写成 PascalCase，同时收录用户输入的分词形式。
    fn add_product_alias(&mut self, name: &str) {
        self.add_alias(name);
        let mut words = String::with_capacity(name.len());
        let mut after_lowercase = false;
        for ch in name.chars() {
            if after_lowercase && ch.is_ascii_uppercase() {
                words.push(' ');
            }
            words.push(ch);
            after_lowercase = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
        if words != name {
            self.add_alias(&words);
        }
    }

    /// 已索引的全名和别名优先于同名 PATH 程序。
    fn has_name(&self, query: &str) -> bool {
        self.folded == query || self.aliases.iter().any(|alias| alias == query)
    }

    /// 按最符合查询的名称排序。同分时，显示名排在别名前面。
    fn rank(&self, query: &str) -> Option<(u8, usize, bool)> {
        std::iter::once((&self.folded, false))
            .chain(self.aliases.iter().map(|alias| (alias, true)))
            .filter_map(|(name, alias)| score(name, query).map(|(kind, gap)| (kind, gap, alias)))
            .min()
    }

    /// 生成宿主可直接呈现的结果。
    fn result(&self) -> SearchResult {
        SearchResult {
            title: self.name.clone(),
            command: ResultCommand::Open(self.target.clone()),
        }
    }
}

struct SearchWorker {
    _lifetime: Arc<()>,
    commands: mpsc::Sender<String>,
    updates: mpsc::Receiver<SearchUpdate>,
}

enum SearchUpdate {
    Apps { apps: Vec<AppEntry>, complete: bool },
    Command { name: String, app: Option<AppEntry> },
}

enum CommandState {
    Pending,
    Ready(Option<AppEntry>),
}

struct AppSearch {
    worker: SearchWorker,
    scanning: bool,
    shell_pending: bool,
    command: Option<(String, CommandState)>,
    apps: Vec<AppEntry>,
}

/// 启用的搜索每次打开窗口时建立独立会话。
pub(super) fn start(wake: SearchWake) -> Option<Box<dyn SearchSession>> {
    Some(Box::new(AppSearch {
        worker: start_search_worker(wake)?,
        scanning: true,
        shell_pending: false,
        command: None,
        apps: Vec::new(),
    }))
}

impl AppSearch {
    /// 后台查询精确的 PATH 命令，已有同名应用或别名时直接用索引结果。
    fn request_command(&mut self, query: &str, folded: &str) {
        let name = command_filename(query)
            .filter(|_| !self.scanning && !self.apps.iter().any(|app| app.has_name(folded)));
        let Some(name) = name else {
            self.command = None;
            return;
        };
        if self
            .command
            .as_ref()
            .is_some_and(|(current, _)| *current == name)
        {
            return;
        }
        self.command = self
            .worker
            .commands
            .send(name.clone())
            .ok()
            .map(|()| (name, CommandState::Pending));
    }
}

impl SearchSession for AppSearch {
    /// 已索引的全名和别名优先，PATH 补充未收录的精确命令。
    fn search(&mut self, query: &str, limit: usize) -> SearchResponse {
        let folded = query.trim().to_lowercase();
        self.request_command(query, &folded);
        // 等应用别名收齐再展示 PATH 结果，避免先显示兼容入口，再切换图标和启动目标。
        let command = if self.shell_pending {
            None
        } else {
            self.command.as_ref()
        };
        let loading = self.scanning || matches!(command, Some((_, CommandState::Pending)));
        // 索引里的匹配同步给出。PATH 查询未完成只说明列表之后还可能多出一项，不扣住已有结果：
        // 扣住的话每敲一键都要先空一次，宿主只能先显示空列表再换成结果。
        let mut results = Vec::new();
        if limit > 0 {
            if let Some((_, CommandState::Ready(Some(app)))) = command {
                results.push(app.result());
            }
            results.extend(
                find_matches(&self.apps, &folded, limit - results.len())
                    .into_iter()
                    .map(|idx| self.apps[idx].result()),
            );
        }
        SearchResponse {
            loading: loading || (self.shell_pending && results.is_empty()),
            results,
        }
    }

    /// 接收索引分批更新，忽略快速输入期间过时的 PATH 回复。一次唤醒可能排下几条，全部取完，
    /// 否则最后一条要等到下一次重绘才生效。
    fn poll(&mut self) -> SearchChange {
        let mut change = SearchChange::None;
        while let Ok(update) = self.worker.updates.try_recv() {
            change = change.max(match update {
                SearchUpdate::Apps { apps, complete } => {
                    self.apps = apps;
                    self.scanning = false;
                    self.shell_pending = !complete;
                    SearchChange::Index
                }
                SearchUpdate::Command { name, app } => match self.command.as_mut() {
                    Some((current, state)) if *current == name => {
                        *state = CommandState::Ready(app);
                        SearchChange::Query
                    }
                    _ => SearchChange::None,
                },
            });
        }
        change
    }
}

/// PATH 查询和索引构建互不阻塞，窗口关闭后释放通道和取消标记。
fn start_search_worker(wake: SearchWake) -> Option<SearchWorker> {
    let lifetime = Arc::new(());
    let cancel = Arc::downgrade(&lifetime);
    let (commands, requests) = mpsc::channel::<String>();
    let (send, updates) = mpsc::channel();
    std::thread::Builder::new()
        .name("launcher-search".into())
        .spawn(move || {
            let publish = |update| send.send(update).is_ok() && wake();
            std::thread::scope(|scope| {
                let index = || {
                    let apps = scan_apps(&cancel, |apps| {
                        publish(SearchUpdate::Apps {
                            apps,
                            complete: false,
                        });
                    });
                    publish(SearchUpdate::Apps {
                        apps,
                        complete: true,
                    });
                };
                if std::thread::Builder::new()
                    .name("launcher-index".into())
                    .spawn_scoped(scope, index)
                    .is_err()
                {
                    index();
                }
                let path = std::env::var_os("PATH").unwrap_or_default();
                while let Ok(first) = requests.recv() {
                    // 搜索仍在进行时用户可能已改了好几个字符，只查最新的输入。
                    let name = requests.try_iter().last().unwrap_or(first);
                    let app =
                        command_path(&name, std::env::split_paths(&path), &cancel).map(|target| {
                            let name = target
                                .file_stem()
                                .unwrap_or(target.as_os_str())
                                .to_string_lossy()
                                .into_owned();
                            AppEntry::new(name, AppTarget::File(target))
                        });
                    if !publish(SearchUpdate::Command { name, app }) {
                        break;
                    }
                }
            });
        })
        .ok()?;
    Some(SearchWorker {
        _lifetime: lifetime,
        commands,
        updates,
    })
}

/// 将用户输入转换为单个 EXE 文件名。搜索框只解析文件名，不解析路径或命令参数。
fn command_filename(query: &str) -> Option<String> {
    let query = query.trim();
    if query.is_empty()
        || query.ends_with('.')
        || query
            .chars()
            .any(|ch| ch.is_control() || r#"\/:*?"<>|"#.contains(ch))
    {
        return None;
    }
    if Path::new(query)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        Some(query.to_owned())
    } else {
        Some(format!("{query}.exe"))
    }
}

/// 按 PATH 顺序检查明确的目录，不遍历目录或隐式搜索当前工作目录。
fn command_path(
    name: &str,
    dirs: impl IntoIterator<Item = PathBuf>,
    cancel: &Weak<()>,
) -> Option<PathBuf> {
    for dir in dirs {
        if cancel.strong_count() == 0 {
            break;
        }
        if dir.is_absolute() {
            let path = dir.join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// 精确、前缀、连续和跳字按此顺序排列，跳字时优先匹配更紧密的名字。
fn score(name: &str, query: &str) -> Option<(u8, usize)> {
    if name == query {
        return Some((0, 0));
    }
    if name.starts_with(query) {
        return Some((1, 0));
    }
    if let Some(pos) = name.find(query) {
        return Some((2, pos));
    }

    let mut chars = query.chars();
    let mut next = chars.next()?;
    let mut first = None;
    for (pos, ch) in name.chars().enumerate() {
        if ch == next {
            let start = *first.get_or_insert(pos);
            let Some(ch) = chars.next() else {
                return Some((3, pos - start));
            };
            next = ch;
        }
    }
    None
}

/// 筛选并排序匹配项，调用方传入已经裁剪并转为小写的查询。
fn find_matches(apps: &[AppEntry], query: &str, limit: usize) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<_> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| app.rank(query).map(|rank| (rank, i)))
        .collect();
    matches.sort_unstable();
    matches.into_iter().take(limit).map(|(_, i)| i).collect()
}

/// 查找一个仅由 AppsFolder 提供的本地化名称，供隐藏窗口测试使用。
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn test_shell_app_name() -> Option<String> {
    let lifetime = Arc::new(());
    let apps = scan_apps(&Arc::downgrade(&lifetime), |_| {});
    apps.iter()
        .find(|a| {
            matches!(a.target, AppTarget::Shell(_))
                && apps.iter().filter(|b| b.folded == a.folded).count() == 1
        })
        .map(|app| app.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const MAX_RESULTS: usize = 8;
    #[test]
    fn ranks_exact_prefix_substring_and_subsequence() {
        let apps = [
            "Visual Studio Code",
            "my VSC app",
            "VSC tools",
            "VSC",
            "scv",
        ]
        .map(|name| AppEntry::new(name.into(), AppTarget::File(PathBuf::new())));
        assert_eq!(find_matches(&apps, "vsc", MAX_RESULTS), vec![3, 2, 1, 0]);
        assert_eq!(find_matches(&apps, "xyz", MAX_RESULTS), Vec::<usize>::new());
        assert_eq!(score("视觉编辑器", "视编器"), Some((3, 4)));
        assert_eq!(score("视觉编辑器", "编视"), None);
    }

    #[test]
    fn ranks_skipped_letters_by_first_matching_span() {
        let redis = score("another redis desktop manager", "esger");
        let weasel = score("weasel dictionary manager", "esger");
        assert_eq!(redis, Some((3, 23)));
        assert_eq!(weasel, Some((3, 23)));
        assert!(score("es manager", "esger").unwrap() < redis.unwrap());
    }

    #[test]
    fn hides_empty_queries_and_limits_matches() {
        let apps: Vec<_> = (0..12)
            .map(|i| AppEntry::new(format!("App {i:02}"), AppTarget::File(PathBuf::new())))
            .collect();
        let expected: Vec<_> = (0..MAX_RESULTS).collect();
        assert!(find_matches(&apps, "", MAX_RESULTS).is_empty());
        assert_eq!(find_matches(&apps, "a", MAX_RESULTS), expected);
    }

    /// 不启动后台线程的会话：索引和 PATH 状态由测试直接填，通道两端都留在手里。
    fn idle_search(
        apps: Vec<AppEntry>,
        command: Option<(String, CommandState)>,
    ) -> (AppSearch, mpsc::Receiver<String>, mpsc::Sender<SearchUpdate>) {
        let (commands, requests) = mpsc::channel();
        let (send, updates) = mpsc::channel();
        let search = AppSearch {
            worker: SearchWorker {
                _lifetime: Arc::new(()),
                commands,
                updates,
            },
            scanning: false,
            shell_pending: false,
            command,
            apps,
        };
        (search, requests, send)
    }

    #[test]
    fn index_matches_are_returned_while_the_path_lookup_is_pending() {
        let app = AppEntry::new("Git Bash".into(), AppTarget::File(PathBuf::new()));
        let (mut search, _requests, _send) = idle_search(vec![app], None);
        // PATH 里的 git.exe 还没查到：索引里的 Git Bash 先显示，插件只标明后台还有查询。
        let response = search.search("git", MAX_RESULTS);
        assert!(matches!(search.command, Some((_, CommandState::Pending))));
        assert!(response.loading);
        assert_eq!(
            response
                .results
                .iter()
                .map(|result| result.title.as_str())
                .collect::<Vec<_>>(),
            ["Git Bash"]
        );
    }

    #[test]
    fn poll_takes_every_queued_update_and_skips_stale_path_replies() {
        let (mut search, _requests, send) =
            idle_search(Vec::new(), Some(("gi.exe".into(), CommandState::Pending)));
        send.send(SearchUpdate::Command {
            name: "g.exe".into(),
            app: None,
        })
        .unwrap();
        send.send(SearchUpdate::Command {
            name: "gi.exe".into(),
            app: None,
        })
        .unwrap();
        // 过时的 g.exe 回复被跳过，同一次调用里把 gi.exe 的回复也取到。
        assert_eq!(search.poll(), SearchChange::Query);
        assert!(matches!(search.command, Some((_, CommandState::Ready(None)))));
        assert_eq!(search.poll(), SearchChange::None);
    }

    #[test]
    fn command_lookup_only_accepts_an_executable_name_in_path_order() {
        assert_eq!(command_filename(" idea "), Some("idea.exe".into()));
        assert_eq!(command_filename("idea.EXE"), Some("idea.EXE".into()));
        assert_eq!(command_filename(""), None);
        for query in [
            "C:\\bin\\idea.exe",
            "../idea",
            "idea:foo",
            "idea*.exe",
            "..",
        ] {
            assert_eq!(command_filename(query), None);
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("keyhelm-path-{stamp}"));
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let first_exe = first.join("idea.exe");
        let second_exe = second.join("idea.exe");
        fs::write(&first_exe, []).unwrap();
        fs::write(&second_exe, []).unwrap();
        let lookup = Arc::new(());
        let cancel = Arc::downgrade(&lookup);
        assert_eq!(
            command_path(
                "idea.exe",
                [PathBuf::from("."), first.clone(), second.clone()],
                &cancel
            ),
            Some(first_exe.clone())
        );
        drop(lookup);
        assert!(command_path("idea.exe", [first.clone(), second.clone()], &cancel).is_none());
        fs::remove_file(first_exe).unwrap();
        fs::remove_file(second_exe).unwrap();
        fs::remove_dir(first).unwrap();
        fs::remove_dir(second).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
