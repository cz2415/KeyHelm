//! 把"依赖 comctl32 6"写进 exe 的清单. 托盘菜单和选色对话框靠它才有现在的样子;
//! 没有的话菜单是老式粗体字. 程序本身不直接用 comctl32 的控件.
//! (`\ ` 是 cargo 的转义, 表示这一串是一个参数里的空格.)

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=KeyHelm.rc");
    println!("cargo:rerun-if-changed=KeyHelm.ico");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' \
         version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    );
    if let Some(rc) = find_rc() {
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("KeyHelm.res");
        let ok = Command::new(rc)
            .args(["/nologo", "/fo"])
            .arg(&out)
            .arg("KeyHelm.rc")
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            println!("cargo:rustc-link-arg={}", out.display());
        }
    }
}

fn find_rc() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut dirs: Vec<_> = std::fs::read_dir(kits).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter().rev().map(|d| d.join("x64\\rc.exe")).find(|p| p.is_file())
}
