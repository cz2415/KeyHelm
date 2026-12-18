//! 从已安装的 MSIX 应用清单和版本信息读取搜索别名。

use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Storage::Packaging::Appx::{
    AppxFactory, IAppxFactory, IAppxManifestApplication,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CLSCTX_INPROC_SERVER, STGM_READ, STGM_SHARE_DENY_NONE,
};
use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
use windows::Win32::UI::Shell::{IShellItem2, SHCreateStreamOnFileEx};

use super::aliases::add_version_names;
use super::{catalog::take_text, AppEntry};

pub(super) struct PackageReader {
    factory: IAppxFactory,
    install_path: PROPERTYKEY,
}

impl PackageReader {
    /// 在索引线程上复用清单解析器和 Shell 的安装路径属性键。
    pub(super) unsafe fn new() -> Option<Self> {
        let mut install_path = PROPERTYKEY::default();
        PSGetPropertyKeyFromName(
            w!("System.AppUserModel.PackageInstallPath"),
            &mut install_path,
        )
        .ok()?;
        let factory = CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        Some(Self {
            factory,
            install_path,
        })
    }

    /// 读取当前应用的清单条目。一个包内有多个应用时按完整 AUMID 区分。
    unsafe fn application(&self, root: &Path, id: &str) -> Option<IAppxManifestApplication> {
        let manifest: Vec<_> = root
            .join("AppxManifest.xml")
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let stream = SHCreateStreamOnFileEx(
            PCWSTR(manifest.as_ptr()),
            (STGM_READ | STGM_SHARE_DENY_NONE).0,
            0,
            false,
            None,
        )
        .ok()?;
        let applications = self
            .factory
            .CreateManifestReader(&stream)
            .ok()?
            .GetApplications()
            .ok()?;
        while applications.GetHasCurrent().ok()?.as_bool() {
            let application = applications.GetCurrent().ok()?;
            if application
                .GetAppUserModelId()
                .ok()
                .and_then(|s| take_text(s))
                .is_some_and(|aumid| aumid.eq_ignore_ascii_case(id))
            {
                return Some(application);
            }
            let _ = applications.MoveNext().ok()?;
        }
        None
    }

    /// 用清单和程序文件的别名补充本地化显示名，启动和图标仍由索引条目提供。
    pub(super) unsafe fn add_aliases(&self, app: &mut AppEntry, id: &str, item: &IShellItem2) {
        let Some(root) = item
            .GetString(&self.install_path)
            .ok()
            .and_then(|s| take_text(s))
        else {
            return;
        };
        let root = Path::new(&root);
        let Some(application) = self.application(root, id) else {
            return;
        };
        if let Some(name) = application
            .GetStringValue(w!("DisplayName"))
            .ok()
            .and_then(|s| take_text(s))
        {
            // ms-resource URI 不是显示文字，本地化名称已通过 AppsFolder 取得。
            if !name.starts_with("ms-resource:") {
                app.add_product_alias(&name);
            }
        }
        let Some(filename) = application
            .GetStringValue(w!("Executable"))
            .ok()
            .and_then(|s| take_text(s))
        else {
            return;
        };
        let relative = Path::new(&filename);
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return;
        }
        if let Some(stem) = relative.file_stem().and_then(|value| value.to_str()) {
            app.add_product_alias(stem);
        }
        if let Some(name) = relative.file_name().and_then(|value| value.to_str()) {
            app.add_alias(name);
        }

        add_version_names(app, &root.join(relative));
    }
}
