//! 安装本地或 HTTPS 插件包。只有验证完成的版本能通过 active 文件被宿主发现。

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

use crate::plugin_definition::{self, valid_id, Definition, MANIFEST_FILE, MAX_MANIFEST};
pub(crate) use crate::plugin_definition::valid_version;

#[path = "plugin_package/signature.rs"]
mod signature;

const MAX_PACKAGE: usize = 16 * 1024 * 1024;
static COMMIT: Mutex<()> = Mutex::new(());

pub(crate) enum Source {
    File(PathBuf),
    Url(String),
    /// 官方目录项限定了此下载应提供的插件和版本。
    Official { url: String, id: String, version: String },
}

#[derive(Debug)]
pub(crate) struct Installed {
    pub id: String,
    pub version: String,
}

/// 返回当前用户的插件目录，与发布 ZIP 所在的目录分开。
pub(crate) fn root() -> Result<PathBuf, String> {
    let directory = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let directory = directory
        .filter(|path| path.is_absolute())
        .ok_or("LOCALAPPDATA is unavailable.")?;
    Ok(directory.join("KeyHelm").join("plugins"))
}

/// 读取整包、检查格式和 DLL，再原子提交已安装版本。调用方在窗口后台执行。
pub(crate) fn install(source: Source) -> Result<Installed, String> {
    let (package, expected) = match source {
        Source::File(path) => (read_package(&path).map_err(|error| error.to_string())?, None),
        Source::Url(address) => (download_https_bytes(&address, MAX_PACKAGE)?, None),
        Source::Official { url, id, version } => (download_https_bytes(&url, MAX_PACKAGE)?, Some((id, version))),
    };
    let expected = expected.as_ref().map(|(id, version)| (id.as_str(), version.as_str()));
    install_bundle(&root()?, &package, expected)
}

/// 读取指定的 TOML 清单。调用方在加载代码前另行验证签名。
pub(crate) fn read_definition(path: &Path) -> Option<Definition> {
    let bytes = read_limited(path, MAX_MANIFEST).ok()?;
    plugin_definition::parse(&bytes).ok()
}

/// 安装槽必须是插件的三段版本号。
pub(crate) fn slot_version<'a>(id: &str, slot: &'a str) -> Option<&'a str> {
    (valid_id(id) && valid_version(slot)).then_some(slot)
}

/// 根据清单识别屏幕标签附带的九宫格入口。
pub(crate) fn declares_grid(definition: &Definition) -> bool {
    definition.id == "screen_search"
        && definition
            .commands
            .iter()
            .any(|command| command.key == "grid")
}

/// 校验清单和安装槽的对应关系。发行版还需要复验清单和 DLL 的签名。
pub(crate) fn trusted_installed(directory: &Path) -> bool {
    (|| {
        let manifest = read_limited(&directory.join(MANIFEST_FILE), MAX_MANIFEST).ok()?;
        let metadata = plugin_definition::parse(&manifest).ok()?;
        let slot = directory.file_name()?.to_str()?;
        let version = slot_version(&metadata.id, slot)?;
        if version != metadata.version
            || directory.parent()?.file_name()?.to_str()? != metadata.id
        {
            return None;
        }
        if !signature::required() {
            return Some(());
        }
        let signature_bytes =
            read_limited(&directory.join("signature.bin"), signature::LENGTH).ok()?;
        let dll = read_package(&directory.join("plugin.dll")).ok()?;
        signature::verify(&manifest, &dll, Some(&signature_bytes)).then_some(())
    })()
    .is_some()
}

/// 撤销激活状态后释放磁盘文件。正在使用的 DLL 留在原位，安装器可以复用该版本。
pub(crate) fn uninstall(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Unsupported plugin ID.".into());
    }
    uninstall_at(&root()?.join(id), id).map_err(|error| error.to_string())
}

const REMOVE_PENDING: &str = ".remove-pending";

/// 启动时重试上次因 DLL 占用而未完成的卸载。
pub(crate) fn cleanup_pending() {
    let Ok(root) = root() else { return };
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue };
        if !ordinary_directory(&metadata) || !path.join(REMOVE_PENDING).is_file() { continue; }
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
        let _ = uninstall_at(&path, &id);
    }
}

/// 卸载只清理安装器拥有的固定文件，并跳过重解析点和占用中的二进制。
fn uninstall_at(plugin: &Path, id: &str) -> io::Result<()> {
    let _commit = COMMIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let metadata = match fs::symlink_metadata(plugin) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !ordinary_directory(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Plugin path is not a regular directory.",
        ));
    }
    match fs::remove_file(plugin.join("active")) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut pending = false;
    if let Ok(entries) = fs::read_dir(plugin) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .and_then(|slot| slot_version(id, slot))
                .is_none()
                || !fs::symlink_metadata(entry.path())
                    .is_ok_and(|metadata| ordinary_directory(&metadata))
            {
                continue;
            }
            let directory = entry.path();
            match fs::remove_file(directory.join("plugin.dll")) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(_) => {
                    pending = true;
                    continue;
                }
            }
            if fs::remove_file(directory.join(MANIFEST_FILE))
                .is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            { pending = true; }
            if fs::remove_file(directory.join("signature.bin"))
                .is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
            { pending = true; }
            if fs::remove_dir(directory).is_err() { pending = true; }
        }
    }
    if pending {
        // 当前进程仍映射 DLL 时无法删除，下一次启动会先处理这个标记。
        let _ = write_new(&plugin.join(REMOVE_PENDING), b"pending\n");
    } else {
        let _ = fs::remove_file(plugin.join(REMOVE_PENDING));
        let _ = fs::remove_dir(plugin);
    }
    Ok(())
}

/// Windows junction 和符号链接属于重解析点，不能作为清理目录。
fn ordinary_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && metadata.file_attributes() & 0x0400 == 0
}

/// 读取上限同时约束本地 ZIP 和已存在版本的比较操作。
fn read_package(path: &Path) -> io::Result<Vec<u8>> {
    read_limited(path, MAX_PACKAGE)
}

/// 对单个插件文件读取上限加一，从而识别超出格式限制的文件。
pub(crate) fn read_limited(path: &Path, maximum: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((maximum + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Plugin file exceeds the size limit.",
        ));
    }
    Ok(bytes)
}

/// 发布脚本生成标准 ZIP STORE 包。条目内容直接引用校验后的包字节。
struct Bundle<'a> {
    manifest: &'a [u8],
    dll: &'a [u8],
    signature: Option<&'a [u8]>,
}

impl<'a> Bundle<'a> {
    /// 同时检查固定包尾、中央记录和本地记录，只接受已知的根条目。
    fn read(bytes: &'a [u8]) -> Option<Self> {
        let end = bytes.len().checked_sub(22)?;
        let count = usize::from(u16_at(bytes, end + 10)?);
        if bytes.len() > MAX_PACKAGE
            || u32_at(bytes, end)? != 0x0605_4b50
            || u32_at(bytes, end + 4)? != 0
            || usize::from(u16_at(bytes, end + 8)?) != count
            || !(2..=3).contains(&count)
            || u16_at(bytes, end + 20)? != 0
        {
            return None;
        }
        let central = u32_at(bytes, end + 16)? as usize;
        let length = u32_at(bytes, end + 12)? as usize;
        if central.checked_add(length)? != end {
            return None;
        }
        let mut directory = bytes.get(central..end)?;
        let mut entries = [None; 3];
        let mut all_ranges = [(0, 0); 3];
        let ranges = &mut all_ranges[..count];
        for range in &mut *ranges {
            let (entry, remainder) = ZipEntry::read(directory, bytes.get(..central)?)?;
            let slot = match entry.name {
                name if name == MANIFEST_FILE.as_bytes() => &mut entries[0],
                b"plugin.dll" => &mut entries[1],
                b"signature.bin" if entry.data.len() == signature::LENGTH => &mut entries[2],
                _ => return None,
            };
            if slot.replace(entry.data).is_some() {
                return None;
            }
            *range = (entry.start, entry.end);
            directory = remainder;
        }
        // 本地记录覆盖整个载荷，不能重叠或藏有额外条目。
        ranges.sort_unstable();
        if !directory.is_empty()
            || ranges[0].0 != 0
            || ranges.windows(2).any(|pair| pair[0].1 != pair[1].0)
            || ranges[count - 1].1 != central
        {
            return None;
        }
        Some(Self {
            manifest: entries[0]?,
            dll: entries[1]?,
            signature: entries[2],
        })
    }
}

/// 中央目录与本地记录为同一条目保存了两份元数据，提取前逐项核对。
struct ZipEntry<'a> {
    name: &'a [u8],
    data: &'a [u8],
    start: usize,
    end: usize,
}

impl<'a> ZipEntry<'a> {
    /// 当前发行格式使用 ZIP STORE，无数据描述符、分卷、加密或 ZIP64。
    fn read(directory: &'a [u8], payload: &'a [u8]) -> Option<(Self, &'a [u8])> {
        if u32_at(directory, 0)? != 0x0201_4b50 || u16_at(directory, 34)? != 0 {
            return None;
        }
        let flags = u16_at(directory, 8)?;
        let length = u32_at(directory, 20)?;
        let crc = u32_at(directory, 16)?;
        if flags & !0x0800 != 0 || u16_at(directory, 10)? != 0 || u32_at(directory, 24)? != length {
            return None;
        }
        let name_length = usize::from(u16_at(directory, 28)?);
        let extra_length = usize::from(u16_at(directory, 30)?);
        let comment_length = usize::from(u16_at(directory, 32)?);
        let name = directory.get(46..46 + name_length)?;
        let remainder = directory.get(46 + name_length + extra_length + comment_length..)?;
        let start = u32_at(directory, 42)? as usize;
        let local = payload.get(start..)?;
        if u32_at(local, 0)? != 0x0403_4b50
            || u16_at(local, 6)? != flags
            || u16_at(local, 8)? != 0
            || u32_at(local, 14)? != crc
            || u32_at(local, 18)? != length
            || u32_at(local, 22)? != length
            || usize::from(u16_at(local, 26)?) != name_length
            || local.get(30..30 + name_length)? != name
        {
            return None;
        }
        let data_start = 30 + name_length + usize::from(u16_at(local, 28)?);
        let data_end = data_start.checked_add(length as usize)?;
        let data = local.get(data_start..data_end)?;
        if crc32(data) != crc {
            return None;
        }
        Some((
            Self {
                name,
                data,
                start,
                end: start.checked_add(data_end)?,
            },
            remainder,
        ))
    }
}

/// 读取二字节小端字段，越界时将整个包视为损坏。
fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..)?.first_chunk::<2>().copied()?,
    ))
}

/// 读取四字节小端字段，越界时将整个包视为损坏。
fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..)?.first_chunk::<4>().copied()?,
    ))
}

/// ZIP CRC-32 检查意外损坏。查表由编译器展开，安装时按字节处理。
fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut index = 0;
        while index < table.len() {
            let mut crc = index as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
                bit += 1;
            }
            table[index] = crc;
            index += 1;
        }
        table
    };
    !bytes.iter().fold(!0u32, |crc, &byte| {
        (crc >> 8) ^ TABLE[((crc as u8) ^ byte) as usize]
    })
}

/// PE 区段用于把加载地址换成磁盘位置，无需执行 DLL 就能检查必需导出。
struct PeImage<'a> {
    bytes: &'a [u8],
    sections: &'a [u8],
}

impl<'a> PeImage<'a> {
    /// 定位 x64 DLL 的 PE32+ 可选头及完整区段表。
    fn read(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let header = u32_at(bytes, 0x3c)? as usize;
        let pe = bytes.get(header..)?;
        let optional_len = usize::from(u16_at(pe, 20)?);
        let section_count = usize::from(u16_at(pe, 6)?);
        if u16_at(bytes, 0)? != 0x5a4d
            || header < 0x40
            || u32_at(pe, 0)? != 0x4550
            || u16_at(pe, 4)? != 0x8664
            || optional_len < 120
            || section_count > 96
            || u16_at(pe, 22)? & 0x2000 == 0
            || u16_at(pe, 24)? != 0x020b
        {
            return None;
        }
        let optional = pe.get(24..24 + optional_len)?;
        let sections = pe.get(24 + optional_len..24 + optional_len + 40 * section_count)?;
        Some((Self { bytes, sections }, optional))
    }

    /// 返回由该地址开始的文件区段尾部，以及区段属性。
    fn at_address(&self, address: u32) -> Option<(&'a [u8], u32)> {
        self.sections.chunks_exact(40).find_map(|section| {
            let start = address.checked_sub(u32_at(section, 12)?)? as usize;
            let end = u32_at(section, 16)? as usize;
            if start >= end {
                return None;
            }
            let raw = u32_at(section, 20)? as usize;
            Some((
                self.bytes
                    .get(raw.checked_add(start)?..raw.checked_add(end)?)?,
                u32_at(section, 36)?,
            ))
        })
    }

    /// 查找名字对应的导出序号，确认它指向包内的可执行区段。
    fn has_export(&self, address: u32, length: u32, name: &[u8]) -> Option<()> {
        let end = address.checked_add(length)?;
        if address == 0 || length < 40 {
            return None;
        }
        let (export, _) = self.at_address(address)?;
        let count = u32_at(export, 24)? as usize;
        let functions_count = u32_at(export, 20)? as usize;
        if count > 65_536 || functions_count > 65_536 {
            return None;
        }
        let (functions, _) = self.at_address(u32_at(export, 28)?)?;
        let (names, _) = self.at_address(u32_at(export, 32)?)?;
        let (ordinals, _) = self.at_address(u32_at(export, 36)?)?;
        for index in 0..count {
            let pointer = u32_at(names, index * 4)?;
            let (candidate, _) = self.at_address(pointer)?;
            if !candidate.starts_with(name) || candidate.get(name.len()) != Some(&0) {
                continue;
            }
            let ordinal = usize::from(u16_at(ordinals, index * 2)?);
            if ordinal >= functions_count {
                return None;
            }
            let address_of_function = u32_at(functions, ordinal * 4)?;
            if address_of_function == 0 || (address..end).contains(&address_of_function) {
                return None;
            }
            let (_, flags) = self.at_address(address_of_function)?;
            return (flags & 0x2000_0000 != 0).then_some(());
        }
        None
    }
}

/// 检查握手和必需导出，并要求九宫格清单与 DLL 导出同时存在。
fn is_plugin_dll(bytes: &[u8], definition: &Definition) -> bool {
    (|| {
        let (image, optional) = PeImage::read(bytes)?;
        if u32_at(optional, 108)? == 0 {
            return None;
        }
        let address = u32_at(optional, 112)?;
        let length = u32_at(optional, 116)?;
        let id = definition.id.as_str();
        let entry: Option<&[u8]> = match id {
            "app_search" => Some(b"keyhelm_search_v1"),
            "file_search" => Some(b"keyhelm_search_v1"),
            "screen_search" => Some(b"keyhelm_scan_v1"),
            "mouse" => Some(b"keyhelm_mouse_v1"),
            "remap" => Some(b"keyhelm_remap_v1"),
            keyhelm_plugin_api::pinned_apps::ID => keyhelm_plugin_api::pinned_apps::SYMBOL.strip_suffix(&[0]),
            _ => None,
        };
        image.has_export(address, length, b"keyhelm_plugin_v1")?;
        if let Some(entry) = entry {
            image.has_export(address, length, entry)?;
        }
        // 可选能力和加载阶段使用同一份规则，PE 查询需要去掉末尾的零。
        for name in definition.command_exports() {
            image.has_export(address, length, name.strip_suffix(&[0])?)?;
        }
        if id == "screen_search" {
            let exports_grid = image
                .has_export(address, length, b"keyhelm_grid_v1")
                .is_some();
            if exports_grid != declares_grid(definition) {
                return None;
            }
        }
        Some(())
    })()
    .is_some()
}

/// 从包字节准备安装项。所有路径均来自已校验的 ID、版本和固定条目名。
fn install_bundle(root: &Path, bytes: &[u8], expected: Option<(&str, &str)>) -> Result<Installed, String> {
    let bundle = Bundle::read(bytes).ok_or("Invalid or unsupported plugin ZIP.")?;
    let manifest = plugin_definition::parse(bundle.manifest)?;
    if expected.is_some_and(|(id, version)| id != manifest.id || version != manifest.version) {
        return Err("The downloaded package does not match the plugin catalog entry.".into());
    }
    if !signature::verify(bundle.manifest, bundle.dll, bundle.signature) {
        return Err("Plugin signature is missing or invalid for this KeyHelm release.".into());
    }
    if !is_plugin_dll(bundle.dll, &manifest) {
        return Err(
            "The plugin DLL must be Windows x64 and export the required KeyHelm v1 entry points."
                .into(),
        );
    }
    publish(root, &manifest, &bundle).map_err(|error| error.to_string())?;
    Ok(Installed {
        id: manifest.id,
        version: manifest.version,
    })
}

#[cfg(test)]
fn install_at(root: &Path, bytes: &[u8]) -> Result<Installed, String> {
    install_bundle(root, bytes, None)
}

/// 临时安装目录从当前插件目录排他创建，确保提交操作是同卷重命名。
struct Stage(PathBuf);

impl Stage {
    /// 进程号和序号区分并发安装及上次异常退出留下的目录。
    fn create(plugin: &Path) -> io::Result<Self> {
        static NEXT_STAGE: AtomicU32 = AtomicU32::new(0);
        loop {
            let counter = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let path = plugin.join(format!(".install-{}-{counter}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        remove_bundle(&self.0.join("bundle"));
        let _ = fs::remove_file(self.0.join("active"));
        let _ = fs::remove_dir(&self.0);
    }
}

/// 清除安装器自己创建的固定文件，不触碰同目录的其他数据。
fn remove_bundle(directory: &Path) {
    let _ = fs::remove_file(directory.join(MANIFEST_FILE));
    let _ = fs::remove_file(directory.join("plugin.dll"));
    let _ = fs::remove_file(directory.join("signature.bin"));
    let _ = fs::remove_dir(directory);
}

/// 同步一个新文件。句柄在更名提交前关闭。
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::options().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// 版本可重复安装。相同版本有不同内容时保留旧文件和当前激活指针。
fn publish(root: &Path, metadata: &Definition, bundle: &Bundle<'_>) -> io::Result<()> {
    let plugin = root.join(&metadata.id);
    fs::create_dir_all(&plugin)?;
    if !ordinary_directory(&fs::symlink_metadata(&plugin)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Plugin path is not a regular directory.",
        ));
    }
    let stage = Stage::create(&plugin)?;
    let staged_bundle = stage.0.join("bundle");
    fs::create_dir(&staged_bundle)?;
    write_new(&staged_bundle.join(MANIFEST_FILE), bundle.manifest)?;
    write_new(&staged_bundle.join("plugin.dll"), bundle.dll)?;
    let staged_signature = staged_bundle.join("signature.bin");
    if let Some(signature) = bundle.signature {
        write_new(&staged_signature, signature)?;
    }
    let staged_active = stage.0.join("active");
    write_new(&staged_active, metadata.version.as_bytes())?;

    // 只在发布时串行，查询线程始终读取完整的旧指针或新指针。
    let _commit = COMMIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let installed_slot = plugin.join(&metadata.version);
    let created = match fs::symlink_metadata(&installed_slot) {
        Ok(existing) => {
            if !ordinary_directory(&existing)
                || read_limited(&installed_slot.join(MANIFEST_FILE), MAX_MANIFEST)?
                    != bundle.manifest
                || read_package(&installed_slot.join("plugin.dll"))? != bundle.dll
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Plugin version has different installed files.",
                ));
            }
            // 同一版本的原始文件相同时，可补充或更新已由当前公钥校验的签名。
            let installed_signature = installed_slot.join("signature.bin");
            if bundle.signature.is_some()
                && (signature::required() || !installed_signature.exists())
            {
                fs::rename(&staged_signature, &installed_signature)?;
            }
            false
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::rename(&staged_bundle, &installed_slot)?;
            true
        }
        Err(error) => return Err(error),
    };
    let result = fs::rename(&staged_active, plugin.join("active"));
    if result.is_err() && created {
        remove_bundle(&installed_slot);
    }
    result
}

/// 由 WinHTTP 管理下载句柄，保证错误分支也按请求、连接、会话顺序关闭。
struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void) -> windows::core::Result<Self> {
        if handle.is_null() {
            Err(windows::core::Error::from_thread())
        } else {
            Ok(Self(handle))
        }
    }

    /// WinHTTP 的策略选项接受 DWORD。
    fn option(&self, option: u32, value: u32) -> windows::core::Result<()> {
        unsafe { WinHttpSetOption(Some(self.0), option, Some(&value.to_ne_bytes())) }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// 解析 HTTPS 目标，拒绝 URL 凭据，并保留发布链接所需的查询参数。
fn split_https(address: &str) -> Result<(Vec<u16>, u16, Vec<u16>), String> {
    let address = address.trim();
    if address.len() > 8192 || address.contains('\\') || address.chars().any(char::is_control) {
        return Err("Invalid plugin download link.".into());
    }
    let address = address
        .split('#')
        .next()
        .filter(|address| !address.is_empty())
        .ok_or("Invalid plugin download link.")?;
    let url: Vec<u16> = address.encode_utf16().collect();
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    unsafe { WinHttpCrackUrl(&url, ICU_REJECT_USERPWD.0, &mut parts) }
        .map_err(|error| error.to_string())?;
    if parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS || parts.dwHostNameLength == 0 {
        return Err("An HTTPS plugin download link is required.".into());
    }
    // WinHttpCrackUrl 在未传入缓冲区时返回指向 url 子段的指针。
    let mut host =
        unsafe { slice::from_raw_parts(parts.lpszHostName.0, parts.dwHostNameLength as usize) }
            .to_vec();
    let mut path = if parts.dwUrlPathLength == 0 {
        vec![b'/' as u16]
    } else {
        unsafe { slice::from_raw_parts(parts.lpszUrlPath.0, parts.dwUrlPathLength as usize) }
            .to_vec()
    };
    if parts.dwExtraInfoLength != 0 {
        path.extend_from_slice(unsafe {
            slice::from_raw_parts(parts.lpszExtraInfo.0, parts.dwExtraInfoLength as usize)
        });
    }
    host.push(0);
    path.push(0);
    Ok((host, parts.nPort, path))
}

/// 在工作线程使用系统代理和 TLS，限制重定向、下载时间与响应体大小。
pub(crate) fn download_https_bytes(address: &str, maximum: usize) -> Result<Vec<u8>, String> {
    let (host, port, path) = split_https(address)?;
    download_https(&host, port, &path, maximum).map_err(|error| error.to_string())
}

/// 下载使用 WinHTTP 默认的服务器证书验证。
fn download_https(
    host: &[u16],
    port: u16,
    path: &[u16],
    maximum: usize,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let session = Internet::new(unsafe {
        WinHttpOpen(
            w!("KeyHelm Plugin Installer/1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    })?;
    unsafe { WinHttpSetTimeouts(session.0, 5_000, 10_000, 10_000, 15_000) }?;
    let connection =
        Internet::new(unsafe { WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0) })?;
    let request = Internet::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    })?;
    request.option(
        WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    )?;
    request.option(WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, 5)?;
    request.option(WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES)?;
    request.option(
        WINHTTP_OPTION_AUTOLOGON_POLICY,
        WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
    )?;
    let started = Instant::now();
    unsafe { WinHttpSendRequest(request.0, None, None, 0, 0, 0) }?;
    unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) }?;
    let mut status = 0u32;
    let mut status_size = size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(ptr::from_mut(&mut status).cast()),
            &mut status_size,
            ptr::null_mut(),
        )
    }?;
    if status != 200 {
        return Err(format!("Plugin download failed (HTTP {status}).").into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        if started.elapsed() > Duration::from_secs(60) {
            return Err("Plugin download timed out.".into());
        }
        let mut count = 0;
        unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut count,
            )
        }?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len() + count as usize > maximum {
            return Err("The download exceeds the size limit.".into());
        }
        bytes.extend_from_slice(&buffer[..count as usize]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    const SCAN_ENTRY: &[u8] = b"keyhelm_scan_v1";
    const GRID_ENTRY: &[u8] = b"keyhelm_grid_v1";

    /// 构建足以验证 PE 导出地址转换的最小 x64 DLL 样本。
    fn dll_fixture(other_entries: &[&[u8]]) -> Vec<u8> {
        let entry_count = (other_entries.len() + 1) as u32;
        let mut dll = vec![0; 0x400];
        for (offset, value) in [
            (0, 0x5a4du16),
            (0x84, 0x8664),
            (0x86, 1),
            (0x94, 0xf0),
            (0x96, 0x2000),
            (0x98, 0x20b),
        ] {
            dll[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (0x3c, 0x80u32),
            (0x80, 0x4550),
            (0x104, 1),
            (0x108, 0x1000),
            (0x10c, 0x100),
            (0x194, 0x1000),
            (0x198, 0x200),
            (0x19c, 0x200),
            (0x1ac, 0x2000_0000),
            (0x214, entry_count),
            (0x218, entry_count),
            (0x21c, 0x1040),
            (0x220, 0x1050),
            (0x224, 0x1060),
        ] {
            dll[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (index, name) in std::iter::once(b"keyhelm_plugin_v1".as_slice())
            .chain(other_entries.iter().copied())
            .enumerate()
        {
            let function = 0x240 + 4 * index;
            let name_pointer = 0x250 + 4 * index;
            let ordinal = 0x260 + 2 * index;
            let name_offset = 0x280 + 0x20 * index;
            dll[function..function + 4]
                .copy_from_slice(&(0x1100u32 + 8 * index as u32).to_le_bytes());
            dll[name_pointer..name_pointer + 4]
                .copy_from_slice(&(0x1080u32 + 0x20 * index as u32).to_le_bytes());
            dll[ordinal..ordinal + 2].copy_from_slice(&(index as u16).to_le_bytes());
            dll[name_offset..name_offset + name.len()].copy_from_slice(name);
        }
        dll
    }

    /// 用标准 STORE 记录拼装测试包，便于独立构造损坏和重复条目。
    fn zip_fixture(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut local = Vec::new();
        let mut central = Vec::new();
        for &(name, bytes) in entries {
            let offset = local.len() as u32;
            let crc = crc32(bytes);
            let size = bytes.len() as u32;
            let name_length = name.len() as u16;
            let mut header = [0; 30];
            header[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
            header[4..6].copy_from_slice(&20u16.to_le_bytes());
            header[14..18].copy_from_slice(&crc.to_le_bytes());
            header[18..22].copy_from_slice(&size.to_le_bytes());
            header[22..26].copy_from_slice(&size.to_le_bytes());
            header[26..28].copy_from_slice(&name_length.to_le_bytes());
            local.extend_from_slice(&header);
            local.extend_from_slice(name.as_bytes());
            local.extend_from_slice(bytes);

            let mut header = [0; 46];
            header[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
            header[6..8].copy_from_slice(&20u16.to_le_bytes());
            header[16..20].copy_from_slice(&crc.to_le_bytes());
            header[20..24].copy_from_slice(&size.to_le_bytes());
            header[24..28].copy_from_slice(&size.to_le_bytes());
            header[28..30].copy_from_slice(&name_length.to_le_bytes());
            header[42..46].copy_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(&header);
            central.extend_from_slice(name.as_bytes());
        }
        let offset = local.len() as u32;
        let length = central.len() as u32;
        let count = entries.len() as u16;
        local.extend_from_slice(&central);
        local.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        local.extend_from_slice(&[0; 4]);
        local.extend_from_slice(&count.to_le_bytes());
        local.extend_from_slice(&count.to_le_bytes());
        local.extend_from_slice(&length.to_le_bytes());
        local.extend_from_slice(&offset.to_le_bytes());
        local.extend_from_slice(&[0; 2]);
        local
    }

    /// 生成可选声明九宫格能力的屏幕标签测试包。
    fn pack(version: &str, dll: &[u8], grid: bool) -> Vec<u8> {
        let mut manifest =
            format!("id = 'screen_search'\nversion = '{version}'\nabi = 1\narch = 'x86_64'\n");
        if grid {
            manifest.push_str("[command.grid]\nlabel_zh = '九宫格'\nlabel_en = 'Grid'\n");
        }
        zip_fixture(&[(MANIFEST_FILE, manifest.as_bytes()), ("plugin.dll", dll)])
    }

    #[test]
    fn validates_complete_zip_and_expected_dll_export() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let mut dll = dll_fixture(&[SCAN_ENTRY]);
        let package = pack("1.0.0", &dll, false);
        let bundle = Bundle::read(&package).unwrap();
        let definition = plugin_definition::parse(bundle.manifest).unwrap();
        assert_eq!(bundle.dll, dll);
        assert!(is_plugin_dll(&dll, &definition));
        assert!(!is_plugin_dll(&dll_fixture(&[]), &definition));
        dll[0x280] = b'x';
        assert!(!is_plugin_dll(&dll, &definition));
        let mut bad_zip = package.clone();
        bad_zip[42] ^= 1;
        assert!(Bundle::read(&bad_zip).is_none());
        assert!(Bundle::read(&package[..package.len() - 1]).is_none());
        assert!(
            Bundle::read(&zip_fixture(&[("../manifest.toml", b""), ("plugin.dll", &dll)])).is_none()
        );
        assert!(
            Bundle::read(&zip_fixture(&[("manifest.ini", bundle.manifest), ("plugin.dll", &dll)]))
                .is_none()
        );
        assert!(
            Bundle::read(&zip_fixture(&[("plugin.dll", &dll), ("plugin.dll", &dll)])).is_none()
        );
    }

    /// 固定应用的独立安装包必须包含提供首页应用顺序的入口。
    #[test]
    fn pinned_apps_package_requires_its_provider_export() {
        let manifest = include_bytes!("plugins/pinned_apps/manifest.toml");
        let definition = plugin_definition::parse(manifest).unwrap();
        let entry = keyhelm_plugin_api::pinned_apps::SYMBOL.strip_suffix(&[0]).unwrap();
        assert!(!is_plugin_dll(&dll_fixture(&[]), &definition));
        assert!(is_plugin_dll(&dll_fixture(&[entry]), &definition));
    }

    /// 首页能力需要专用入口，只有首页能力的插件可沿用普通安装流程。
    #[test]
    fn home_provider_package_requires_its_declared_export() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let manifest = include_bytes!("../examples/home-starter/manifest.toml");
        let pack = |exports: &[&[u8]]| {
            let dll = dll_fixture(exports);
            zip_fixture(&[(MANIFEST_FILE, manifest), ("plugin.dll", &dll)])
        };
        let export = keyhelm_plugin_api::home::SYMBOL.strip_suffix(&[0]).unwrap();
        assert!(install_at(&stage.0, &pack(&[])).is_err());
        let installed = install_at(&stage.0, &pack(&[export])).unwrap();
        assert_eq!(installed.id, "demo.home");
        let manifest = stage.0.join(&installed.id).join(&installed.version).join(MANIFEST_FILE);
        let definition = read_definition(&manifest).unwrap();
        assert!(definition.home);
        assert!(definition.commands.is_empty());
    }

    #[test]
    fn official_install_rejects_a_different_id_or_version_before_writing() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let package = pack("1.0.0", &dll_fixture(&[SCAN_ENTRY]), false);
        for expected in [("mouse", "1.0.0"), ("screen_search", "2.0.0")] {
            assert!(install_bundle(&stage.0, &package, Some(expected)).unwrap_err().contains("catalog entry"));
            assert_eq!(fs::read_dir(&stage.0).unwrap().count(), 0);
        }
    }

    #[test]
    fn third_party_command_install_checks_export_and_reads_back_definition() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let root = &stage.0;
        let dll = dll_fixture(&[]);
        let manifest = b"id = 'vendor.example'\nversion = '1.0.0'\nabi = 1\narch = 'x86_64'\n\
            [command.show]\nlabel_zh = 'Show'\nlabel_en = 'Show'\n";
        let third_party =
            |dll: &[u8]| zip_fixture(&[(MANIFEST_FILE, manifest), ("plugin.dll", dll)]);
        assert!(install_at(root, &third_party(&dll)).is_err());
        let dll = dll_fixture(&[b"keyhelm_command_v1"]);
        let installed = install_at(root, &third_party(&dll)).unwrap();
        assert_eq!(installed.id, "vendor.example");
        let plugin = root.join(&installed.id);
        let path = plugin.join(&installed.version).join(MANIFEST_FILE);
        let definition = read_definition(&path).unwrap();
        assert_eq!(definition.commands[0].key, "show");
        fs::write(&path, vec![b' '; MAX_MANIFEST + 1]).unwrap();
        assert!(read_definition(&path).is_none());
        uninstall_at(&plugin, &installed.id).unwrap();
        assert!(!plugin.exists());
    }

    #[test]
    fn main_push_and_panel_install_require_only_the_declared_command_exports() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let manifest = b"id = 'demo.dynamic'\nversion = '1.0.0'\nabi = 1\narch = 'x86_64'\n\
            [command.find]\nlabel_zh = 'Find'\nlabel_en = 'Find'\nmain_push = true\npanel = true\n";
        let package = |exports: &[&[u8]]| {
            let dll = dll_fixture(exports);
            zip_fixture(&[(MANIFEST_FILE, manifest), ("plugin.dll", &dll)])
        };
        let push = b"keyhelm_main_push_v1".as_slice();
        let panel = b"keyhelm_panel_v1".as_slice();
        assert!(install_at(&stage.0, &package(&[push])).is_err());
        assert!(install_at(&stage.0, &package(&[panel])).is_err());
        let installed = install_at(&stage.0, &package(&[push, panel])).unwrap();
        assert_eq!(installed.id, "demo.dynamic");
    }

    #[test]
    fn reinstallation_and_failed_commit_preserve_existing_versions() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let root = &stage.0;
        let dll = dll_fixture(&[SCAN_ENTRY]);
        let one = pack("1.0.0", &dll, false);
        let two = pack("2.0.0", &dll, false);
        assert_eq!(install_at(root, &one).unwrap().version, "1.0.0");
        assert_eq!(install_at(root, &one).unwrap().version, "1.0.0");
        let plugin = root.join("screen_search");
        let active = plugin.join("active");
        let mut changed_dll = dll.clone();
        changed_dll[0x301] = 1;
        assert!(install_at(root, &pack("1.0.0", &changed_dll, false)).is_err());
        assert_eq!(fs::read_to_string(&active).unwrap(), "1.0.0");
        assert_eq!(
            fs::read(plugin.join("1.0.0").join("plugin.dll")).unwrap(),
            dll
        );
        fs::remove_file(&active).unwrap();
        fs::create_dir(&active).unwrap();
        assert!(install_at(root, &two).is_err());
        assert!(!plugin.join("2.0.0").exists());
        fs::remove_dir(&active).unwrap();
        install_at(root, &one).unwrap();
        install_at(root, &two).unwrap();
        assert_eq!(fs::read_to_string(&active).unwrap(), "2.0.0");
        assert_eq!(fs::read_dir(&plugin).unwrap().count(), 3);
        uninstall_at(&plugin, "screen_search").unwrap();
        assert!(!plugin.exists());
    }

    #[test]
    fn plugin_update_keeps_the_previous_version_while_its_dll_is_in_use() {
        let stage = Stage::create(&std::env::temp_dir()).unwrap();
        let root = &stage.0;
        let old = dll_fixture(&[SCAN_ENTRY]);
        let new = dll_fixture(&[SCAN_ENTRY, GRID_ENTRY]);
        let old_package = pack("0.1.0", &old, false);
        let new_package = pack("0.1.1", &new, true);
        assert!(install_at(root, &pack("0.1.0", &old, true)).is_err());
        assert!(install_at(root, &pack("0.1.0", &new, false)).is_err());

        let id = "screen_search";
        let plugin = root.join(id);
        let old_slot = plugin.join("0.1.0");
        let new_slot = plugin.join("0.1.1");
        let active = plugin.join("active");
        assert_eq!(install_at(root, &old_package).unwrap().version, "0.1.0");
        assert_eq!(fs::read_to_string(&active).unwrap(), "0.1.0");
        let lock = File::options()
            .read(true)
            .share_mode(1)
            .open(old_slot.join("plugin.dll"))
            .unwrap();
        assert_eq!(install_at(root, &new_package).unwrap().version, "0.1.1");
        assert_eq!(fs::read_to_string(&active).unwrap(), "0.1.1");
        assert_eq!(fs::read(old_slot.join("plugin.dll")).unwrap(), old);
        assert_eq!(fs::read(new_slot.join("plugin.dll")).unwrap(), new);
        assert!(trusted_installed(&old_slot));
        assert!(trusted_installed(&new_slot));

        uninstall_at(&plugin, id).unwrap();
        assert!(old_slot.exists());
        assert!(!new_slot.exists());
        assert!(!active.exists());
        assert_eq!(install_at(root, &new_package).unwrap().version, "0.1.1");
        assert_eq!(fs::read_to_string(&active).unwrap(), "0.1.1");
        assert!(old_slot.exists());
        drop(lock);
        uninstall_at(&plugin, id).unwrap();
        assert!(!plugin.exists());
    }

    #[test]
    fn install_slot_requires_a_valid_plugin_id_and_three_part_version() {
        assert_eq!(slot_version("screen_search", "0.1.0"), Some("0.1.0"));
        assert_eq!(slot_version("screen_search", "0.1.0-grid"), None);
        assert_eq!(slot_version("screen_search", "../0.1.0"), None);
        assert_eq!(slot_version("grid", "0.1.0"), None);
    }

    #[test]
    fn parses_https_redirect_targets_with_queries() {
        let (host, port, path) =
            split_https("https://example.org:8443/file.zip?token=123#anchor").unwrap();
        assert_eq!(
            String::from_utf16(&host[..host.len() - 1]).unwrap(),
            "example.org"
        );
        assert_eq!(port, 8443);
        assert_eq!(
            String::from_utf16(&path[..path.len() - 1]).unwrap(),
            "/file.zip?token=123"
        );
        assert!(split_https("http://example.org/file.zip").is_err());
        assert!(split_https("https://user:pass@example.org/file.zip").is_err());
        assert!(split_https("#empty").is_err());
    }
}
