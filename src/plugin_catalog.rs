//! 官方插件目录。界面用本地快照搜索，联网刷新由工作线程执行。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::{Interface, RuntimeName, Type, HSTRING};
use windows::Data::Json::{IJsonObjectStatics, JsonObject};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{
    RoGetActivationFactory, RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
    RO_INIT_SINGLETHREADED,
};

use crate::plugin_definition::{valid_version, IDS};
use crate::plugin_package;

const INDEX_URL: &str = "https://raw.githubusercontent.com/cz2415/KeyHelm/main/plugin-index.json";
const ASSETS: &str = "https://github.com/cz2415/KeyHelm/releases/download/";
const BUNDLED: &[u8] = include_bytes!("../plugin-index.json");
const MAX_INDEX: usize = 96 * 1024;
const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog(pub Vec<Entry>);

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub id: String,
    pub name_zh: String,
    pub name_en: String,
    pub description_zh: String,
    pub description_en: String,
    pub publisher: String,
    pub keywords: String,
    pub releases: Vec<Release>,
}

#[derive(Clone, Debug)]
pub(crate) struct Release {
    pub version: String,
    pub min_host: String,
    pub max_host: Option<String>,
    pub url: String,
}

impl Catalog {
    /// 首次使用或网络断开时，读取上次成功的目录或当前构建随附的快照。
    pub fn cached_or_bundled() -> Self {
        cache_path()
            .ok()
            .and_then(|path| plugin_package::read_limited(&path, MAX_INDEX).ok())
            .and_then(|bytes| Self::parse(&bytes).ok())
            .or_else(|| Self::parse(BUNDLED).ok())
            .unwrap_or_default()
            .with_bundled_pinned_apps()
    }

    /// 下载并验完完整目录后才更新磁盘缓存，失败时保留之前的数据。
    pub fn refresh() -> Result<Self, String> {
        let bytes = plugin_package::download_https_bytes(INDEX_URL, MAX_INDEX)?;
        let catalog = Self::parse(&bytes)?;
        if let Ok(path) = cache_path() {
            let _ = write_cache(&path, &bytes);
        }
        Ok(catalog.with_bundled_pinned_apps())
    }

    /// 用随宿主提供的固定应用条目补齐发布前的旧目录，保留其中已有的版本。
    fn with_bundled_pinned_apps(mut self) -> Self {
        let id = keyhelm_plugin_api::pinned_apps::ID;
        if !self.0.iter().any(|entry| entry.id == id) {
            if let Ok(bundled) = Self::parse(BUNDLED) {
                self.0.extend(bundled.0.into_iter().filter(|entry| entry.id == id));
            }
        }
        self
    }

    /// 使用系统 JSON 解析器，再按 KeyHelm 的目录格式验证字段和发布地址。
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_INDEX {
            return Err("The plugin catalog exceeds the size limit.".into());
        }
        let _runtime = Runtime::enter()?;
        let json = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
        let root = parse_json(json).map_err(|error| error.to_string())?;
        if root.GetNamedNumber(&HSTRING::from("schema")).ok() != Some(1.0) {
            return Err("Unsupported plugin catalog schema.".into());
        }
        let plugins = root
            .GetNamedArray(&HSTRING::from("plugins"))
            .map_err(|error| error.to_string())?;
        // 旧宿主只读取 plugins 且限制条目数，新增的官方插件写在可选数组中。
        let additional_key = HSTRING::from("additional_plugins");
        let additional = root
            .HasKey(&additional_key)
            .and_then(|has| has.then(|| root.GetNamedArray(&additional_key)).transpose())
            .map_err(|error| error.to_string())?;
        let mut results: Vec<Entry> = Vec::new();
        for group in std::iter::once(plugins).chain(additional) {
            let count = group.Size().map_err(|error| error.to_string())?;
            if count as usize > IDS.len() - results.len() {
                return Err("The official plugin catalog has too many entries.".into());
            }
            for index in 0..count {
                let json = group.GetObjectAt(index).map_err(|error| error.to_string())?;
                let plugin = Entry::parse(&json)?;
                if results.iter().any(|other| other.id == plugin.id) {
                    return Err("Duplicate plugin ID in the catalog.".into());
                }
                results.push(plugin);
            }
        }
        Ok(Self(results))
    }
}

impl Entry {
    /// 目录排序保持编辑顺序，匹配在本机对每个搜索词进行。
    pub fn matches(&self, query: &str) -> bool {
        let fields = [
            &self.id,
            &self.name_zh,
            &self.name_en,
            &self.keywords,
            &self.description_zh,
            &self.description_en,
            &self.publisher,
        ];
        let fields = fields.map(|field| field.to_lowercase());
        query
            .to_lowercase()
            .split_whitespace()
            .all(|word| fields.iter().any(|field| field.contains(word)))
    }

    /// 一个插件可保留多个发行版本，宿主选出当前可安装的最新版。
    pub fn compatible_release(&self) -> Option<&Release> {
        self.release_for(HOST_VERSION)
    }

    fn release_for(&self, host: &str) -> Option<&Release> {
        let host = version_parts(host)?;
        self.releases
            .iter()
            .filter(|release| {
                version_parts(&release.min_host).is_some_and(|min| host >= min)
                    && release
                        .max_host
                        .as_deref()
                        .and_then(version_parts)
                        .is_none_or(|max| host <= max)
            })
            .max_by_key(|release| version_parts(&release.version))
    }

    fn parse(json: &JsonObject) -> Result<Self, String> {
        let id = field(json, "id", 32)?;
        if !IDS.contains(&id.as_str()) {
            return Err("Unknown official plugin ID in the catalog.".into());
        }
        let items = json
            .GetNamedArray(&HSTRING::from("releases"))
            .map_err(|error| error.to_string())?;
        let count = items.Size().map_err(|error| error.to_string())?;
        if !(1..=32).contains(&count) {
            return Err("Invalid number of plugin releases.".into());
        }
        let mut releases: Vec<Release> = Vec::with_capacity(count as usize);
        for index in 0..count {
            let json = items
                .GetObjectAt(index)
                .map_err(|error| error.to_string())?;
            let release = Release::parse(&json, &id)?;
            if releases
                .iter()
                .any(|other| other.version == release.version)
            {
                return Err("Duplicate plugin version in the catalog.".into());
            }
            releases.push(release);
        }
        Ok(Self {
            id,
            name_zh: field(json, "name_zh", 100)?,
            name_en: field(json, "name_en", 100)?,
            description_zh: field(json, "description_zh", 600)?,
            description_en: field(json, "description_en", 600)?,
            publisher: field(json, "publisher", 100)?,
            keywords: field(json, "keywords", 300)?,
            releases,
        })
    }
}

impl Release {
    /// URL 只能指向此插件对应的官方发行附件，版本区间也必须有效。
    fn parse(json: &JsonObject, id: &str) -> Result<Self, String> {
        let version = field(json, "version", 32)?;
        let min_host = field(json, "min_host", 32)?;
        let max_host = json
            .HasKey(&HSTRING::from("max_host"))
            .map_err(|error| error.to_string())?
            .then(|| field(json, "max_host", 32))
            .transpose()?;
        let min = version_parts(&min_host).ok_or("Invalid minimum KeyHelm version.")?;
        if max_host
            .as_ref()
            .is_some_and(|value| version_parts(value).is_none_or(|max| min > max))
        {
            return Err("Invalid maximum KeyHelm version.".into());
        }
        let url = field(json, "url", 240)?;
        if !valid_version(&version) || !valid_asset_url(&url, id, &version) {
            return Err("Invalid official plugin release URL or version.".into());
        }
        Ok(Self {
            version,
            min_host,
            max_host,
            url,
        })
    }
}

/// 按数值比较三段版本号，支持从 0.1.9 升级到 0.1.10。
pub(crate) fn newer_version(candidate: &str, installed: &str) -> bool {
    version_parts(candidate)
        .zip(version_parts(installed))
        .is_some_and(|(left, right)| left > right)
}

fn version_parts(value: &str) -> Option<[u32; 3]> {
    if !valid_version(value) {
        return None;
    }
    let mut parts = value.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

/// 同一仓库发布既支持宿主版本标签，也支持插件自己的发布标签。
fn valid_asset_url(url: &str, id: &str, version: &str) -> bool {
    let Some((tag, name)) = url
        .strip_prefix(ASSETS)
        .and_then(|value| value.split_once('/'))
    else {
        return false;
    };
    name == format!("{id}-{version}-windows-x64.zip")
        && (tag.strip_prefix('v').is_some_and(valid_version)
            || tag == format!("plugin-{id}-v{version}"))
}

/// 有界的单行纯文本可安全显示在原生 Win32 控件中。
fn field(json: &JsonObject, key: &'static str, maximum: usize) -> Result<String, String> {
    let value = json
        .GetNamedString(&HSTRING::from(key))
        .map_err(|_| format!("Missing plugin catalog field: {key}."))?;
    let value = value.to_string();
    if value.trim().is_empty() || value.len() > maximum || value.chars().any(char::is_control) {
        return Err(format!("Invalid plugin catalog field: {key}."));
    }
    Ok(value)
}

/// WinRT JSON 同时用于已进入 STA 的界面线程和新建的下载线程。
struct Runtime;

/// JSON 工厂随本次解析释放，下次刷新使用当时所在的 WinRT apartment。
fn parse_json(input: &str) -> windows::core::Result<JsonObject> {
    let input = HSTRING::from(input);
    unsafe {
        let factory: IJsonObjectStatics = RoGetActivationFactory(&HSTRING::from(JsonObject::NAME))?;
        let mut result = std::ptr::null_mut();
        // 使用 WinRT 工厂的 Parse ABI，返回的接口由 JsonObject 独占并负责释放。
        (factory.vtable().Parse)(
            factory.as_raw(),
            std::mem::transmute_copy(&input),
            &mut result,
        )
        .ok()?;
        Type::from_abi(result)
    }
}

impl Runtime {
    fn enter() -> Result<Self, String> {
        unsafe {
            match RoInitialize(RO_INIT_MULTITHREADED) {
                Err(error) if error.code() == RPC_E_CHANGED_MODE => {
                    RoInitialize(RO_INIT_SINGLETHREADED)
                }
                result => result,
            }
            .map_err(|error| error.to_string())?;
        }
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn cache_path() -> Result<PathBuf, String> {
    plugin_package::root()?
        .parent()
        .map(|path| path.join("plugin-index.json"))
        .ok_or_else(|| "The plugin catalog cache directory is unavailable.".into())
}

/// 在同一目录先写临时文件，再原子替换旧缓存。
fn write_cache(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_WRITE: AtomicU32 = AtomicU32::new(0);
    if plugin_package::read_limited(path, MAX_INDEX).is_ok_and(|cached| cached == bytes) {
        return Ok(());
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let (temporary, mut file) = loop {
        let id = NEXT_WRITE.fetch_add(1, Ordering::Relaxed);
        let temporary = dir.join(format!(".plugin-index-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_covers_all_official_plugins_and_searches_in_both_languages() {
        let catalog = Catalog::parse(BUNDLED).unwrap();
        assert_eq!(catalog.0.len(), IDS.len());
        assert!(catalog
            .0
            .iter()
            .all(|entry| entry.compatible_release().is_some()));
        let screen = catalog
            .0
            .iter()
            .find(|entry| entry.id == "screen_search")
            .unwrap();
        assert!(screen.matches("九宫格"));
        assert!(screen.matches("OCR GRID"));
        assert!(!screen.matches("launcher"));
    }

    /// 旧版缓存和旧版宿主仍能读取原来的目录数组。
    #[test]
    fn cached_legacy_catalog_gains_the_bundled_pinned_apps_entry() {
        let bundled = std::str::from_utf8(BUNDLED).unwrap();
        // 目录文件可能使用 LF 或 CRLF，按字段截断比匹配换行序列稳定。
        let (legacy, _) = bundled.split_once("\"additional_plugins\"").unwrap();
        let legacy = format!("{}\n}}", legacy.trim_end().trim_end_matches(','));
        let catalog = Catalog::parse(legacy.as_bytes()).unwrap();
        assert_eq!(catalog.0.len() + 1, IDS.len());
        assert_eq!(
            catalog.with_bundled_pinned_apps().0.last().unwrap().id,
            keyhelm_plugin_api::pinned_apps::ID,
        );
    }

    #[test]
    fn catalog_selects_latest_compatible_release_and_enforces_version_bounds() {
        let mut catalog = Catalog::parse(BUNDLED).unwrap();
        let mut plugin = catalog.0.remove(0);
        plugin.releases.push(Release {
            version: "0.1.10".into(),
            min_host: "0.1.1".into(),
            max_host: Some("0.1.9".into()),
            url: String::new(),
        });
        assert_ne!(plugin.release_for("0.1.0").unwrap().version, "0.1.10");
        assert_eq!(plugin.release_for("0.1.9").unwrap().version, "0.1.10");
        assert_ne!(plugin.release_for("0.1.10").unwrap().version, "0.1.10");
        assert!(newer_version("0.1.10", "0.1.9"));
        assert!(!newer_version("0.01.0", "0.1.0"));
    }

    #[test]
    fn catalog_rejects_malformed_schema_and_misdirected_assets() {
        let bundled = std::str::from_utf8(BUNDLED).unwrap();
        assert!(
            Catalog::parse(bundled.replace("\"schema\": 1", "\"schema\": 2").as_bytes()).is_err()
        );
        assert!(Catalog::parse(
            bundled
                .replace("github.com/cz2415", "github.com/other")
                .as_bytes()
        )
        .is_err());
        assert!(Catalog::parse(
            bundled
                .replace("0.1.0-windows-x64.zip", "8.8.0-windows-x64.zip")
                .as_bytes()
        )
        .is_err());
        assert!(valid_asset_url(
            "https://github.com/cz2415/KeyHelm/releases/download/plugin-mouse-v0.1.1/mouse-0.1.1-windows-x64.zip",
            "mouse", "0.1.1",
        ));
        assert!(!valid_asset_url(
            "https://github.com/cz2415/KeyHelm/releases/download/plugin-screen_search-v0.1.1/mouse-0.1.1-windows-x64.zip",
            "mouse", "0.1.1",
        ));
    }
}
