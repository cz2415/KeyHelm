# KeyHelm 插件开发

插件 ZIP 在根目录包含 `manifest.toml` 和 Windows x64 的 `plugin.dll`。第三方 ID 使用独立命名空间，例如 `example.clipboard`，整个 ID 最多 31 个 ASCII 字符。每次更改清单或 DLL 后递增版本号。设置键和命令键使用小写字母、数字和下划线。

从 [Rust 插件模板](../examples/plugin-starter/) 开始。模板包含动态结果、宿主面板、设置和打包命令。插件使用 `crates/plugin_api` 的 C ABI。KeyHelm 内置 egui，为所有标准面板统一渲染控件和管理窗口。

## 声明设置与命令

```toml
id = "example.clipboard"
version = "0.1.0"
abi = 1
arch = "x86_64"
name_zh = "剪贴板历史"
name_en = "Clipboard history"

[setting.history_limit]
type = "integer"
label_zh = "保留条数"
label_en = "History limit"
default = 50
min = 1
max = 500

[setting.remember_images]
type = "boolean"
label_zh = "记录图片"
label_en = "Remember images"
default = false

[setting.mode]
type = "choice"
label_zh = "模式"
label_en = "Mode"
default = "compact"
options = ["compact", "detailed"]

[command.open]
label_zh = "打开剪贴板历史"
label_en = "Open clipboard history"
shortcut = "Ctrl+Shift+F8"
```

`text` 使用单行字符串。`boolean` 使用 TOML 布尔值 `true` 或 `false`。`integer` 的默认值、`min` 和 `max` 使用整数。`choice` 的 `options` 使用字符串数组，`default` 取其中一个字符串。KeyHelm 按插件 ID 和设置键保存用户值。新增字段从 `default` 取值，升级后原值仍符合声明时继续使用。停用或卸载会保留用户设置。

命令通过统一输入框搜索，也能在「快捷键」的「执行命令」中绑定。`shortcut` 是推荐值，由用户决定是否采用。TOML 的 `[[map]]` 条目用 `action = "{command:example.clipboard/open}"` 保存绑定。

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

```toml
[command.search]
label_zh = "搜索剪贴板"
label_en = "Search the clipboard"
main_push = true
```

导出 `keyhelm_main_push_v1() -> *const main_push::Api`，返回静态 API 表。用户输入 `@example.clipboard/search 关键词` 时，宿主把关键词交给 `query`。从命令列表或快捷键执行此命令，也会进入该插件的动态搜索。

- `query` 收到搜索文本、前台窗口、设置快照、语言和结果上限。用同步 `emit` 输出 ID、标题及可选副标题。宿主按接收顺序统一绘制，相同 ID 只保留一条。回调返回 `0` 时停止提交。
- `select` 收到选中 ID。返回 `HANDLED` 结束搜索，返回 `OPEN_PANEL` 打开同一命令的面板，返回 `FAILED` 保留结果并显示错误。使用 `OPEN_PANEL` 时需同时导出 `keyhelm_panel_v1`。
- 查询和选择可以并发。每条查询只在执行期间借用宿主指针和回调。输入改变或窗口关闭时，宿主丢弃旧结果。

此接口是 KeyHelm 对 uTools 动态结果机制的实现。匹配从显式文本命令开始。 [uTools onMainPush](https://www.u-tools.cn/docs/api-reference/events.html#utools-onmainpush-callback-onselect)

## 文件搜索插件

官方 `file_search` 插件使用 `crates/plugin_api/src/search.rs` 中的异步搜索 ABI，并通过内置的 Everything SDK IPC 查询 Everything 客户端维护的索引。用户在启动器中以 `/` 开头时，后面的文本按 Everything 搜索语法处理。插件只复制绝对路径，宿主负责绘制结果并打开文件或目录。

文件搜索插件还可以导出可选的 `keyhelm_search_status_v1() -> u8`。返回 `0` 表示 Everything 可用，返回 `1` 表示当前没有可用的 Everything 客户端。状态检查应快速返回，查询工作放在会话后台线程中。Everything 客户端未运行时，插件不会安装或管理 Everything Service。

## 固定项目

官方 `pinned_apps` 插件使用独立 ZIP 安装。宿主在启动器首页绘制图标，在设置页编辑有序的 `[[pinned_apps]]` 配置。插件通过 `keyhelm_pinned_paths_v1` 同步返回本次要显示的文件系统条目索引。保留的 `keyhelm_pinned_apps_v1` 入口供旧宿主使用。第三方插件可通过下面的首页区块接口提供自己的卡片。

## 首页区块

在清单顶层声明 `home = true`，并导出 `keyhelm_home_v1() -> *const home::Api`。函数表的定义在 `keyhelm_plugin_api::home`，区块标题来自清单的 `name_zh` 和 `name_en`。

- `query` 接收宿主语言和条目上限。通过同步 `emit` 依次提供条目 ID、标题和可选的图标文件绝对路径。各字段均为 UTF-8。ID 和标题为非空单行文本，同一区块的 ID 应唯一且稳定。回调返回 `0` 时停止提交。插件可以返回空列表。
- `select` 在用户点击卡片或按下 Enter 后接收条目 ID、宿主语言和唤出启动器前的前台窗口句柄。返回 `DISMISS` 关闭启动器，`KEEP` 保留启动器，`FAILED` 显示操作失败。
- 查询和点击处理都在线程池调用，插件须允许并发。指针仅在本次调用内有效。插件需在当前查询线程同步发出条目，并在 C ABI 边界内处理 panic。

用户可以在设置里调整首页区块的可见性和顺序。包含构建、打包及导入步骤的 [Windows 工具示例](../examples/home-starter/) 提供可直接测试的区块。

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
  -PluginManifest .\manifest.toml -PluginDll .\example.dll `
  -PackageZip .\example.clipboard-0.1.0-windows-x64.zip
```

开发版在用户确认来源后可导入无签名包。带发行公钥的宿主按嵌入的公钥验签。原生插件 DLL 在 KM 进程中运行，应只安装来源可信的插件。可通过「设置 → 插件」导入本地 ZIP，或填写同一 ZIP 的 HTTPS 地址。
