# KeyHelm 首页区块示例

`demo.home` 在空白启动器首页提供「Windows 工具」区块。点击卡片可启动记事本、资源管理器，或通过「更多工具」显示控制面板。卡片和键盘交互由 KeyHelm 绘制及处理。

在仓库根目录构建、打包：

```powershell
cargo build --release --offline -p keyhelm-home-starter
pwsh.exe -NoProfile -File .\scripts\build-release.ps1 `
  -PluginManifest .\examples\home-starter\manifest.toml `
  -PluginDll .\target\release\keyhelm_home_starter.dll `
  -PackageZip .\target\release\demo.home-0.1.0-windows-x64.zip
```

在开发版 KeyHelm 的「设置 → 插件 → 已安装 → 导入本地 ZIP」中导入并启用。呼出启动器并保持搜索框为空，即可看到示例区块。正式版使用发行配置要求的签名包。

开发自己的区块时，修改清单 ID、`PLUGIN_ID` 和 crate 名称。相关字段和回调约定见 [首页区块接口](../../docs/plugin-development.md#首页区块)。
