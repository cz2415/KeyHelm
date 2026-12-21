# KeyHelm 插件开发

插件 ZIP 在根目录包含 `manifest.ini` 和 Windows x64 的 `plugin.dll`。第三方 ID 使用独立命名空间，例如 `example.clipboard`，整个 ID 最多 31 个 ASCII 字符。每次更改清单或 DLL 后递增版本号。设置键和命令键使用小写字母、数字和下划线。

从 [Rust 插件模板](../examples/plugin-starter/) 开始。模板包含动态结果、宿主面板、设置和打包命令。插件使用 `crates/plugin_api` 的 C ABI。KeyHelm 内置 egui，为所有标准面板统一渲染控件和管理窗口。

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

如果所有命令均声明 `main_push` 或 `panel`，只需导出对应的新接口和身份接口。普通命令可以和这两种命令放在同一插件中。

## 动态搜索 onMainPush

```ini
[command.search]
label_zh = 搜索剪贴板
label_en = Search the clipboard
main_push = true
```

导出 `keyhelm_main_push_v1() -> *const main_push::Api`，返回静态 API 表。用户输入 `@example.clipboard/search 关键词` 时，宿主把关键词交给 `query`。从命令列表或快捷键执行此命令，也会进入该插件的动态搜索。

- `query` 收到搜索文本、前台窗口、设置快照、语言和结果上限。用同步 `emit` 输出 ID、标题及可选副标题。宿主按接收顺序统一绘制，相同 ID 只保留一条。回调返回 `0` 时停止提交。
- `select` 收到选中 ID。返回 `HANDLED` 结束搜索，返回 `OPEN_PANEL` 打开同一命令的面板，返回 `FAILED` 保留结果并显示错误。使用 `OPEN_PANEL` 时需同时导出 `keyhelm_panel_v1`。
- 查询和选择可以并发。每条查询只在执行期间借用宿主指针和回调。输入改变或窗口关闭时，宿主丢弃旧结果。

此接口是 KeyHelm 对 uTools 动态结果机制的实现。匹配从显式文本命令开始。 [uTools onMainPush](https://www.u-tools.cn/docs/api-reference/events.html#utools-onmainpush-callback-onselect)

## 宿主面板

要让命令直接打开面板，在清单的 `[command.*]` 添加 `panel = true`。从动态结果进入面板时，宿主把结果 ID 作为 `Open.value` 传入。直接打开的 `value` 为空。

导出 `keyhelm_panel_v1() -> *const panel::Api`，返回静态 API 表。

1. `open` 复制需要保留的数据并返回插件会话指针。返回空指针表示打开失败。
2. `view` 依次输出控件。SDK 提供标题、说明、可搜索列表项、按钮、文本输入、开关、下拉选择和有界整数。交互控件的 key 在面板内唯一。
3. `action` 收到控件 key 和当前表单值。返回 `KEEP` 保留视图，`REFRESH` 重新调用 `view`，`CLOSE` 关闭面板，`FAILED` 显示失败状态。
4. `close` 释放本次成功建立的会话。一个面板会话的调用由同一后台线程串行执行。插件的其他接口仍可能同时运行。

面板默认显示在启动器内。列表使用统一搜索框，`↑`、`↓` 和 `Enter` 选择及执行。`Esc` 或「返回」退出内嵌面板。「分离窗口」把同一面板移进独立窗口，保留当前输入和选择。「移回启动器」恢复为内嵌面板。关闭独立窗口会结束插件会话。 [uTools 插件窗口架构](https://www.u-tools.cn/docs/development/plugin-architecture.html)

本接口使用 UTF-8 和固定 C 布局。来自宿主的指针只在当前回调内有效，传给宿主的控件只在同步 `emit` 内有效。分配由分配方释放，回调内的 panic 必须在 ABI 边界内处理。

## 打包和导入

使用项目的发布脚本打包已经编译好的 DLL：

```powershell
pwsh.exe -NoProfile -File .\scripts\build-release.ps1 `
  -PluginManifest .\manifest.ini -PluginDll .\example.dll `
  -PackageZip .\example.clipboard-0.1.0-windows-x64.zip
```

开发版在用户确认来源后可导入无签名包。带发行公钥的宿主按嵌入的公钥验签。原生插件 DLL 在 KM 进程中运行，应只安装来源可信的插件。可通过「设置 → 插件」导入本地 ZIP，或填写同一 ZIP 的 HTTPS 地址。
