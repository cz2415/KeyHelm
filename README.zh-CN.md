# KeyHelm

[English README](README.md) · [下载 Windows x64 版](https://github.com/cz2415/KeyHelm/releases/latest)

KeyHelm 是 Windows 上的键盘入口和插件宿主。按下 `Ctrl` + `Alt`，两键松开后打开启动器。需要搜索应用、给屏幕贴标签、移动指针或重映射按键时，可以按需安装插件。

## 快速开始

1. 打开 [最新版本](https://github.com/cz2415/KeyHelm/releases/latest)，在 **Assets** 中下载 `KeyHelm.exe`。支持 Windows x64，已在 Windows 11 测试。
2. 双击 EXE 后，KeyHelm 驻留系统托盘并提示「KeyHelm 已在运行」。点击托盘图标打开设置，在「插件 → 插件市场」选择「应用搜索」，点击「安装」。
3. 按下并松开 `Ctrl` + `Alt`，输入应用名，用 `↑` / `↓` 选中结果，再按 `Enter` 启动。

关闭设置后，KeyHelm 继续在系统托盘运行。左键点击托盘图标重新打开设置，右键菜单选择「退出」可结束程序。用 `KeyHelm.exe --background` 可静默启动，用 `KeyHelm.exe settings` 可直接打开设置。

设置窗口开着时同样可以用快捷键唤出启动器，启动器显示在最上层；打开设置会收起启动器。启动器和设置窗口画好后直接出现，没有淡入，也不会先闪一下空白。界面启动失败时会用托盘气泡提示。拖动启动器的左右边缘可以改宽度，高度始终跟随内容；宽度在退出 KeyHelm 前一直沿用。

在「设置 → 外观」切换软件主题。屏幕标签的颜色、字体和间距在「设置 → 插件 → 已安装 → 屏幕标签」中调整，确认实时预览后点击「保存标签外观」。

## 命令

打开「设置 → 命令管理」可新建用户命令，也能给插件命令加搜索别名。程序与参数分开填写。运行 PowerShell 脚本时，程序填写 `powershell.exe`，参数可写 `-NoProfile -File "D:\Scripts\task.ps1"`。多个别名用逗号分隔，完成后点击「保存设置」。

用户命令名可修改，例如 `user.open-notes`。改名会同步更新已有快捷键。「显示名称」可填中文，如「打开笔记」，供启动器展示和搜索。插件命令名由插件提供，例如 `screen_search/grid`，可在 KeyHelm 中编辑它的别名。

启动器中输入 `@` 列出命令，可继续输入完整命令名、显示名称或别名。别名精确匹配排在部分匹配前。用 `↑` / `↓` 选择结果，按 `Enter` 执行。命令搜索无需安装「应用搜索」插件。

输入框里「高级重映射」的 Leader 快捷键照常可用：按住 `Space` 再按映射键（例如 `J` / `K` 移动选中项、`O` 打开）。输入法组词期间同样生效；单点 `Space` 仍交给输入法选词。组词期间原生方向键和 `Enter` 留给输入法。

插件可通过 `onMainPush` 提供动态结果。安装示例插件后，输入 `@demo.snippets/search meeting` 即可查看。插件面板默认在启动器内打开，点「分离窗口」可单独显示，点「移回启动器」可带着当前输入和选中项返回，`Esc` 退出面板。

在「设置 → 快捷键」中选择「执行命令」可绑定命令。启用高级重映射后，也可用 Leader 或连按两次触发。选择命令时可用别名查找，保存的是完整命令名，修改别名后原快捷键仍然有效。旧配置中的启动程序和执行脚本快捷键会迁移为用户命令。

## 官方插件

| 官方插件 | 功能 |
| --- | --- |
| 应用搜索 | 按应用名、拼音或首字母搜索并启动应用 |
| 屏幕标签 | 给控件和屏幕文字贴标签，附带九宫格定位 |
| 键盘鼠标 | 用键盘移动指针、点击、滚动和拖拽 |
| 高级重映射 | 配置 Leader、双击触发和高级快捷键映射 |

在「插件市场」搜索、查看说明、安装或更新插件。在「已安装」页启停、卸载或修改插件设置。离线安装时，从 [Releases](https://github.com/cz2415/KeyHelm/releases) 下载插件 ZIP，在「已安装」页点击「导入本地 ZIP」并选择下载的文件。

## 常用按键

- **屏幕标签。** 点一下右 `Win`，键入控件旁边的标签。`Tab` 切换控件和屏幕文字，`G` 进入九宫格，`Esc` 退出。
- **键盘鼠标。** 按住右 `Win`，用 `W A S D` 移动指针，按 `Q` 左击，按 `E` 右击。
- **高级重映射。** 按住 `Space`，用 `H J K L` 代替方向键。打开「设置 → 快捷键」可修改绑定。

配置文件位于 `%APPDATA%\KeyHelm\KeyHelm.ini`，已安装的插件位于 `%LOCALAPPDATA%\KeyHelm\plugins`。

开发与构建请参考 [英文 README](README.md#build-from-source)、[发布脚本说明](scripts/README.md)、[插件开发文档](docs/plugin-development.md)和 [Rust 插件模板](examples/plugin-starter/)。问题和建议可以提交到 [GitHub Issues](https://github.com/cz2415/KeyHelm/issues)。
