# KeyHelm

[下载与使用说明（简体中文）](README.zh-CN.md) · [Download for Windows x64](https://github.com/cz2415/KeyHelm/releases/latest)

KeyHelm lets you launch apps and control Windows from the keyboard. Press `Ctrl` and `Alt` together, then release both keys to open the launcher. Add the plugins you need for app search, screen labels, pointer control, or key remapping.

## Get started

1. Open the [latest release](https://github.com/cz2415/KeyHelm/releases/latest) and download **KeyHelm.exe** from **Assets**. KeyHelm runs directly on Windows x64 and was tested on Windows 11.
2. Double-click the EXE. To switch the interface to English, open **基本控制 → 界面语言**, choose **English**, and save. Open **Settings → Plugins → Marketplace**, select **Application search**, and click **Install**.
3. Press and release `Ctrl` + `Alt`, type part of an app name, and press `Enter` to launch it. Use `↑` and `↓` to move through the results.

KeyHelm runs in the system tray when you close Settings. Click the tray icon to reopen Settings, or right-click it and choose **Exit** to stop KeyHelm.

## Official plugins

| Plugin | What you can do | Package name |
| --- | --- | --- |
| Application search | Find and launch apps by name or pinyin. | `app_search-…-windows-x64.zip` |
| Screen labels | Click visible controls or screen text by typing labels. Use the grid to reach a point on the screen. | `screen_search-…-windows-x64.zip` |
| Keyboard mouse | Move, click, scroll, and drag with the keyboard. | `mouse-…-windows-x64.zip` |
| Advanced remapping | Map key combinations, leader sequences, and double taps to actions. | `remap-…-windows-x64.zip` |

In **Marketplace**, search for a plugin, read its details, and choose **Install** or **Update**. The **Installed** tab shows your plugins, their settings, and the options to enable, disable, or uninstall them. For offline installation, download a plugin ZIP from [Releases](https://github.com/cz2415/KeyHelm/releases) and choose **Installed → Import local ZIP**. Select the ZIP file as downloaded.

### Try the defaults

- **Screen labels.** Tap `Right Win`, then type the label on the control you want to click. Press `Tab` to switch between controls and screen text, `G` for the grid, or `Esc` to exit.
- **Keyboard mouse.** Hold `Right Win` and use `W A S D` to move the pointer. Press `Q` for a left click or `E` for a right click while holding it.
- **Advanced remapping.** Hold `Space` and press `H J K L` for arrow keys. Edit shortcut assignments in **Settings → Shortcuts**.

Settings are stored in `%APPDATA%\KeyHelm\KeyHelm.ini`. Installed plugins are stored under `%LOCALAPPDATA%\KeyHelm\plugins`.

## Build from source

Install the Rust MSVC toolchain, Visual Studio Build Tools with the C++ workload and Windows SDK, and PowerShell 7. In the repository root, run the following commands.

```powershell
cargo fetch --locked
cargo test --offline --workspace
pwsh -NoProfile -File .\scripts\build-release.ps1
```

The release build writes `KeyHelm.exe` to `target\release\` and the official plugin ZIPs to `target\release\plugins\`. See the [release guide](scripts/README.md) for packaging and signing, or the [plugin developer guide](docs/plugin-development.md) for the manifest and native plugin API.

Report bugs and request features in [GitHub Issues](https://github.com/cz2415/KeyHelm/issues).
