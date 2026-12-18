# KeyHelm 插件开发

插件 ZIP 在根目录包含 `manifest.ini` 和 Windows x64 的 `plugin.dll`。第三方 ID 使用独立命名空间，例如 `example.clipboard`，整个 ID 最多 31 个 ASCII 字符。每次更改清单或 DLL 后递增版本号。设置键和命令键使用小写字母、数字和下划线。

## 声明设置与命令

```ini
id = example.clipboard
version = 0.1.0
abi = 1
arch = x86_64
name_zh = 剪贴板历史
name_en = Clipboard history

[setting.history_limit]
type = integer
label_zh = 保留条数
label_en = History limit
default = 50
min = 1
max = 500

[setting.remember_images]
type = boolean
label_zh = 记录图片
label_en = Remember images
default = false

[setting.mode]
type = choice
label_zh = 模式
label_en = Mode
default = compact
options = compact|detailed

[command.open]
label_zh = 打开剪贴板历史
label_en = Open clipboard history
shortcut = Ctrl+Shift+F8
```

`text` 使用单行文本。`boolean` 使用 `true` 或 `false`，`integer` 提供 `min` 和 `max`，`choice` 用 `|` 隔开合法选项。KM 按插件 ID 和设置键保存用户值。新增字段从 `default` 取值，升级后原值仍符合声明时继续使用。停用或卸载会保留用户设置。

命令通过统一输入框搜索，也能在「快捷键」的「插件命令」下拉框中绑定。`shortcut` 是推荐值，由用户决定是否采用。动作的持久化格式是 `{plugin:example.clipboard/open}`。

## 导出接口

为 Rust 插件设置 `crate-type = ["cdylib"]`，并依赖仓库的 `crates/plugin_api`。每个 DLL 导出 `keyhelm_plugin_v1`，返回和清单相同的身份：

```rust
#[no_mangle]
pub extern "C" fn keyhelm_plugin_v1() -> keyhelm_plugin_api::Identity {
    keyhelm_plugin_api::identity("example.clipboard")
}
```

带命令的 DLL 另导出 `unsafe extern "C" fn keyhelm_command_v1(call: *const Invocation) -> u8`，参数类型来自 `keyhelm_plugin_api::command`。调用携带命令键、触发前的前台窗口和已校验的设置快照。字符串和设置仅在本次调用中有效，需要异步保留时由插件先复制。命令在线程池执行，插件应处理多个并发调用，返回 `1` 表示已处理，返回 `0` 表示失败。

## 打包和导入

使用项目的发布脚本打包已经编译好的 DLL：

```powershell
pwsh.exe -NoProfile -File .\scripts\build-release.ps1 `
  -PluginManifest .\manifest.ini -PluginDll .\example.dll `
  -PackageZip .\example.clipboard-0.1.0-windows-x64.zip
```

开发版在用户确认来源后可导入无签名包。带发行公钥的宿主按嵌入的公钥验签。原生插件 DLL 在 KM 进程中运行，应只安装来源可信的插件。可通过「设置 → 插件」导入本地 ZIP，或填写同一 ZIP 的 HTTPS 地址。
