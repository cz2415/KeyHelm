# KeyHelm 插件模板

示例实现动态搜索和宿主管理的 egui 面板。插件只依赖 KeyHelm 的 ABI crate。

在仓库根目录构建、打包：

```powershell
cargo build --release --offline -p keyhelm-plugin-starter
pwsh.exe -NoProfile -File .\scripts\build-release.ps1 `
  -PluginManifest .\examples\plugin-starter\manifest.toml `
  -PluginDll .\target\release\keyhelm_plugin_starter.dll `
  -PackageZip .\target\release\demo.snippets-0.1.0-windows-x64.zip
```

在开发版的设置中，通过「插件 → 已安装 → 导入本地 ZIP」导入生成的包。

1. 松开 `Ctrl+Alt` 打开启动器，输入 `@demo.snippets/search meeting`，结果由宿主绘制。
2. 按 `Enter` 查看面板，或用 `@demo.snippets/open` 直接打开。
3. 修改字段，点「更新预览」，再点「分离窗口」。当前会话和表单会跟到独立窗口。

从此目录新建插件时，更新 `manifest.toml`、`PLUGIN_ID` 和 crate 名称。正式版安装使用发行配置要求的签名包。

更多说明见 [插件开发文档](../../docs/plugin-development.md)。
