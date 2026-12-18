# KeyHelm

[English README](README.md) · [下载 Windows x64 版](https://github.com/cz2415/KeyHelm/releases/latest)

KeyHelm 是 Windows 上的键盘入口和插件宿主。按下 `Ctrl` + `Alt`，两键松开后打开启动器。需要搜索应用、给屏幕贴标签、移动指针或重映射按键时，可以按需安装插件。

## 快速开始

1. 打开 [最新版本](https://github.com/cz2415/KeyHelm/releases/latest)，在 **Assets** 中下载 `KeyHelm.exe`，双击运行。支持 Windows x64，已在 Windows 11 测试。
2. 打开「设置 → 插件 → 插件市场」，选择「应用搜索」，点击「安装」。
3. 按下并松开 `Ctrl` + `Alt`，输入应用名，用 `↑` / `↓` 选中结果，再按 `Enter` 启动。

关闭设置后，KeyHelm 继续在系统托盘运行。左键点击托盘图标重新打开设置，右键菜单选择「退出」可结束程序。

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

开发与构建请参考 [英文 README](README.md#build-from-source)、[发布脚本说明](scripts/README.md)和[插件开发文档](docs/plugin-development.md)。问题和建议可以提交到 [GitHub Issues](https://github.com/cz2415/KeyHelm/issues)。
