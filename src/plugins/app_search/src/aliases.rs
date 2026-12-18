//! 从版本信息和已知品牌名称产生内存索引中的搜索词。

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Storage::EnhancedStorage::{PKEY_FileDescription, PKEY_Software_ProductName};
use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};

use super::catalog::take_text;
use super::AppEntry;

/// 包装应用按完整应用标识匹配品牌名，保留各自的启动入口。
const PACKAGE_ALIASES: &[(&str, &[&str])] = &[
    // System32 的 calc.exe 是兼容入口，名称不在计算器的软件包中。
    (
        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        &["calc", "calc.exe"],
    ),
    (
        "Microsoft.YourPhone_8wekyb3d8bbwe!App",
        &["Phone Link", "手机连接"],
    ),
];

/// 经典应用需要同时匹配本机显示名与 EXE 名，避免别名命中卸载入口或同厂商工具。
struct DesktopBrand {
    names: &'static [&'static str],
    executables: &'static [&'static str],
}

const DESKTOP_BRANDS: &[DesktopBrand] = &[
    DesktopBrand {
        names: &["微信", "weixin", "wechat"],
        executables: &["weixin", "wechat"],
    },
    DesktopBrand {
        names: &[
            "百度网盘",
            "百度云",
            "baidunetdisk",
            "baidu netdisk",
            "baidu yun",
        ],
        executables: &["baidunetdisk", "baiduyunguanjia"],
    },
];

/// 收录已知的包装应用别名，Shell 条目本身仍由系统枚举。
pub(super) fn add_package_aliases(app: &mut AppEntry, id: &str) {
    if let Some((_, names)) = PACKAGE_ALIASES
        .iter()
        .find(|(key, _)| id.eq_ignore_ascii_case(key))
    {
        for name in *names {
            app.add_alias(name);
        }
    }
}

/// 收录经典应用可执行文件的名称和已知品牌别名。
pub(super) fn add_desktop_names(app: &mut AppEntry, stem: &str) {
    app.add_product_alias(stem);
    if let Some(brand) = DESKTOP_BRANDS.iter().find(|brand| {
        brand.names.contains(&app.folded.as_str())
            && brand
                .executables
                .iter()
                .any(|name| stem.eq_ignore_ascii_case(name))
    }) {
        for name in brand.names {
            app.add_alias(name);
        }
    }
}

/// 从程序的版本属性读取产品名和描述，只把它们用作搜索词。
pub(super) unsafe fn add_version_names(app: &mut AppEntry, path: &Path) {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let Ok(exe) = SHCreateItemFromParsingName::<_, _, IShellItem2>(PCWSTR(wide.as_ptr()), None)
    else {
        return;
    };
    for key in [&PKEY_FileDescription, &PKEY_Software_ProductName] {
        if let Some(name) = exe.GetString(key).ok().and_then(|s| take_text(s)) {
            if let Some(product) = name.strip_prefix("Microsoft ") {
                app.add_product_alias(product);
            }
            app.add_product_alias(&name);
        }
    }
}
