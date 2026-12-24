fn main() {
    // 将 Everything 官方 SDK 的 IPC 客户端编译进插件，避免用户额外安装 SDK DLL。
    cc::Build::new()
        .file("vendor/src/Everything.c")
        .include("vendor/include")
        .include("vendor/ipc")
        .compile("everything_sdk");
    // Everything SDK 还会调用窗口、Shell 和服务管理 API，Rust 依赖不会自动为 C 对象补齐这些库。
    println!("cargo:rustc-link-lib=user32");
    println!("cargo:rustc-link-lib=shell32");
    println!("cargo:rustc-link-lib=advapi32");
}
