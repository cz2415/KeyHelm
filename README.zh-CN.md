# KeyHelm

**键盘优先的 Windows 启动器与插件平台**

[English README](README.md)

[![Windows x64](https://img.shields.io/badge/Windows-11%20%7C%20x64-2563eb?style=flat-square)](https://github.com/cz2415/KeyHelm/releases/latest)
[![插件](https://img.shields.io/badge/官方插件-6-14b8a6?style=flat-square)](#官方插件)

按下并松开 `Ctrl` + `Alt`，KeyHelm 启动。输入应用、文件、命令或插件关键词，按 `Enter` 执行。需要鼠标控制、屏幕定位、固定项目或按键重映射时，安装对应插件即可。

## 界面预览

下面截图来自当前版本中文界面。

<table>
  <tr>
    <td><img src="docs/screenshots/settings-general-zh.png" alt="KeyHelm 常规设置中文界面" width="440"></td>
    <td><img src="docs/screenshots/plugins-marketplace-zh.png" alt="KeyHelm 插件市场中文界面" width="440"></td>
  </tr>
  <tr>
    <td align="center">常规设置</td>
    <td align="center">插件市场</td>
  </tr>
</table>

## 一眼看懂 KeyHelm

| 入口 | 可以做什么 |
| --- | --- |
| `Ctrl` + `Alt` | 打开启动器，搜索应用、文件、命令和插件结果 |
| `@` | 搜索命令，例如 `@user.open-notes` |
| `/` | 进入文件搜索，例如 `/report` |
| `Right Win` | 进入屏幕标签或键盘鼠标模式 |
| `Space` | 默认 Leader 键，配合高级重映射使用 |

| 官方插件 | 适合场景 | 是否需要配置 |
| --- | --- | --- |
| 应用搜索 | 找到并启动已安装应用 | 不需要 |
| 文件搜索 | 搜索文件和文件夹 | 需要运行 Everything |
| 固定项目 | 把常用项目放到启动器首页 | 添加固定项目 |
| 屏幕标签 | 用字母点击控件，用九宫格定位 | 可调整标签外观 |
| 键盘鼠标 | 用键盘移动、点击、滚动和拖拽 | 可调整指针速度 |
| 高级重映射 | 配置 Leader、按键序列和双击动作 | 可调整 Leader 延迟和快捷键 |

## 下载与安装

### 安装 KeyHelm

1. 打开 [最新版本](https://github.com/cz2415/KeyHelm/releases/latest)。
2. 在 **Assets** 下载 `KeyHelm.exe`。
3. 双击运行。KeyHelm 会驻留系统托盘。
4. 点击托盘图标打开设置，在 **插件 → 插件市场** 安装需要的官方插件。

KeyHelm 支持 Windows x64，已在 Windows 11 验证。关闭设置窗口后，程序继续在托盘运行。右键托盘图标可以退出程序。

### 安装官方插件

1. 打开 **设置 → 插件 → 插件市场**。
2. 搜索插件名称，查看右侧说明。
3. 点击 **安装**，等待安装完成。
4. 切换到 **已安装**，可以启用、停用、更新或卸载插件。

离线安装时，从 [Releases](https://github.com/cz2415/KeyHelm/releases) 下载插件 ZIP，打开 **已安装 → 导入本地 ZIP**，选择 ZIP 文件即可。

插件 DLL 会在 KeyHelm 进程内运行，只安装来源可信的 ZIP。插件安装后，部分功能需要重启 KeyHelm 才会完全加载。

## 官方插件

### 1. 应用搜索

**做什么**

按应用名、拼音或首字母查找已安装的 Windows 应用。

**怎么用**

1. 按下并松开 `Ctrl` + `Alt`。
2. 输入应用名，例如 `code`、`微信` 或 `vs`。
3. 用 `↑` / `↓` 选择结果，按 `Enter` 启动。

**配置**

无需额外配置。安装后即可使用。

### 2. 文件搜索

**做什么**

通过 Everything 的本地索引搜索文件和文件夹，结果直接出现在启动器里。

**怎么用**

1. 安装并运行 [Everything](https://www.voidtools.com/zh-cn/)。
2. 按下并松开 `Ctrl` + `Alt`。
3. 输入 `/`，再输入查询条件，例如 `/report`、`/*.pdf` 或 `/project docs`。
4. 选择结果后按 `Enter` 打开文件或文件夹。

**配置**

Everything 负责维护本机索引，KeyHelm 负责查询和打开结果。Everything 没有运行时，插件会提示先启动 Everything。

### 3. 固定项目

**做什么**

把常用应用、文件、文件夹和脚本固定到启动器首页，搜索框为空时可以直接选择。

**怎么用**

- 在 **设置 → 固定项目** 中点击 **添加文件** 或 **添加文件夹**。
- 在搜索结果上右键，选择 **固定到启动器**。
- 选中搜索结果后按 `Ctrl` + `D` 也可以固定。
- 启动器搜索框为空时，用鼠标点击图标，或用方向键选择后按 `Enter` 打开。

**配置**

设置页支持修改显示名称、重新定位路径、上下移动和移除。修改后点击 **保存设置**。停用插件后，固定清单仍然保留。

### 4. 屏幕标签

![屏幕标签设置](docs/screenshots/plugin-screen-labels-zh.png)

**做什么**

给当前屏幕上的按钮、输入框和文字贴上字母标签。输入标签即可点击或聚焦控件，不需要移动鼠标寻找位置。

**怎么用**

1. 按一下 `Right Win` 进入标签模式。
2. 输入控件旁边的字母，直接点击或聚焦控件。
3. 按 `Tab` 在控件和屏幕文字之间切换。
4. 按 `G` 进入九宫格，输入格子编号定位屏幕任意位置。
5. 按 `Esc` 退出。

**配置**

打开 **设置 → 插件 → 已安装 → 屏幕标签**，可以实时调整标签颜色、字体、字号、间距和圆角。预览确认后点击 **保存标签外观**。

### 5. 键盘鼠标

![键盘鼠标设置](docs/screenshots/plugin-keyboard-mouse-zh.png)

**做什么**

用键盘移动指针、左击、右击、滚动和拖拽，适合不方便使用鼠标的场景。

**怎么用**

- 按住 `Right Win`，用 `W` `A` `S` `D` 移动指针。
- 按 `Q` 左击，按 `E` 右击。
- 使用滚动键和拖拽绑定完成滚动、按住移动等操作。
- 松开 `Right Win` 退出当前动作。

**配置**

在 **设置 → 插件 → 已安装 → 键盘鼠标** 修改 **指针移动速度（%）**。允许范围是 `10–400`，默认值是 `100`。

部分管理员权限窗口会拦截普通权限进程发送的输入。如果移动鼠标或点击在某些软件中无效，建议右键 `KeyHelm.exe`，选择 **以管理员身份运行**。

### 6. 高级重映射

![高级重映射设置](docs/screenshots/plugin-remap-zh.png)

**做什么**

把 Leader 组合、按键序列和双击动作映射成按键、鼠标动作或程序。它适合把常用操作放到固定的键位上。

**怎么用**

默认 Leader 键是 `Space`。按住 `Space` 后再按其他键即可触发组合。

启动器输入框正在组词时，输入法优先处理原生 `Space`、方向键和 `Enter`。完成选词并松开 `Space` 后，Leader 组合恢复可用。

| 组合 | 默认动作 |
| --- | --- |
| `Space` + `H` / `L` | 左移 / 右移光标 |
| `Space` + `J` / `K` | 下移 / 上移选择项 |
| `Space` + `O` | 打开当前结果 |
| `Space` 连按两次 + `D` | 选中当前行并删除 |

**配置**

在 **设置 → 插件 → 已安装 → 高级重映射** 修改 **Leader 按住时长（毫秒）**，范围是 `0–500`，默认值是 `0`。

在 **设置 → 快捷键** 中选择 **执行命令**，可以把组合绑定到任意命令。启用高级重映射后，也可以录制 Leader 组合和双击快捷键。

**样例一，Leader 组合**

```toml
[[map]]
trigger = "leader+h"
action = "left"

[[map]]
trigger = "leader+o"
action = "end enter"
```

**样例二，双击触发**

```toml
[[map]]
trigger = "leader+d*2"
action = "home shift+end shift+right delete"
```

**样例三，启动程序**

先在 **设置 → 命令管理** 新建命令，例如命令名 `user.open-notes`，程序填写 `notepad.exe`。再在 **设置 → 快捷键** 绑定该命令，或者在配置文件中写入：

```toml
[[map]]
trigger = "leader+n"
action = "{command:user.open-notes}"
```

## 命令与快捷键

### 命令搜索

在启动器输入 `@` 可以列出所有命令。继续输入完整命令名、显示名称或别名，按 `Enter` 执行。命令搜索始终可用。

在 **设置 → 命令管理** 中可以新建用户命令，也可以给插件命令添加别名。程序和参数分开填写。运行 PowerShell 脚本时，程序填写 `powershell.exe`，参数可以写 `-NoProfile -File "D:\Scripts\task.ps1"`。

### 快捷键范围

在 **设置 → 快捷键** 中点击 **录制**，然后在设置窗口按下目标组合。快捷键可以作用于所有软件，也可以限制到指定 EXE、绝对路径或窗口 Class。

KeyHelm 普通权限运行时，Windows 可能阻止它向管理员窗口发送按键。安全桌面和 `Ctrl` + `Alt` + `Delete` 由 Windows 处理。

## 常用启动方式

```powershell
# 静默启动并驻留托盘
KeyHelm.exe --background

# 直接打开设置
KeyHelm.exe settings
```

设置文件位于 `%APPDATA%\KeyHelm\KeyHelm.toml`。已安装插件位于 `%LOCALAPPDATA%\KeyHelm\plugins`。

## 构建与开发

开发插件请阅读 [插件开发文档](docs/plugin-development.md)，或从 [Rust 插件模板](examples/plugin-starter/) 开始。发布脚本说明在 [scripts/README.md](scripts/README.md)。

```powershell
cargo fetch --locked
cargo test --offline --workspace
pwsh -NoProfile -File .\scripts\build-release.ps1
```

## GitHub Actions 自动发布

仓库已经配置 **Release** workflow。发布新版本时，先更新 `Cargo.toml` 和官方插件清单中的版本号，再提交到 `main`。创建并推送版本标签后，GitHub Actions 会自动完成测试、Windows x64 构建、插件 ZIP 打包、GitHub Release 发布和 `plugin-index.json` 更新。

```powershell
git tag v0.1.1
git push origin v0.1.1
```

宿主版本使用 `vX.Y.Z` 标签。只发布单个官方插件时，使用 `plugin-mouse-vX.Y.Z` 这类标签。也可以在 **Actions → Release → Run workflow** 中输入已有标签，重新执行中断的发布流程。

把 ECDSA P-256 私钥 PEM 放入仓库 Secret `KEYHELM_PLUGIN_SIGNING_KEY_PEM`，插件 ZIP 会带有签名。未配置该 Secret 时仍会生成 ZIP，但宿主不会对插件包做签名验证。完整参数和签名说明见 [发布脚本说明](scripts/README.md)。

问题和建议可以提交到 [GitHub Issues](https://github.com/cz2415/KeyHelm/issues)。
