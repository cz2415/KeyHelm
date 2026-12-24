# KeyHelm

[下载与使用说明（简体中文）](README.zh-CN.md) · [Download for Windows x64](https://github.com/cz2415/KeyHelm/releases/latest)

KeyHelm lets you launch apps and control Windows from the keyboard. Press `Ctrl` and `Alt` together, then release both keys to open the launcher. Add the plugins you need for app search, screen labels, pointer control, or key remapping.

## Get started

1. Open the [latest release](https://github.com/cz2415/KeyHelm/releases/latest) and download **KeyHelm.exe** from **Assets**. KeyHelm runs directly on Windows x64 and was tested on Windows 11.
2. Double-click the EXE to start KeyHelm in the system tray and show a running notification. Click the tray icon to open Settings. To switch the interface to English, open **基本控制 → 界面语言**, choose **English**, and save. Open **Settings → Plugins → Marketplace**, select **Application search**, and click **Install**.
3. Press and release `Ctrl` + `Alt`, type part of an app name, and press `Enter` to launch it. Use `↑` and `↓` to move through the results.

KeyHelm runs in the system tray when you close Settings. Click the tray icon to reopen Settings, or right-click it and choose **Exit** to stop KeyHelm. Use `KeyHelm.exe --background` for silent startup or `KeyHelm.exe settings` to open Settings directly.

The launcher hotkey also works while Settings is open; the launcher appears on top, and opening Settings puts the launcher away. The launcher and Settings appear fully drawn, without a fade-in or a blank flash. If the interface fails to start, KeyHelm reports it as a tray notification. Drag the left or right edge of the launcher to change its width; the height always follows the content. The width is kept until KeyHelm exits. While a search plugin is still working, the launcher keeps the previous results on screen instead of flashing **No matching results**; the message appears only once the search has finished with nothing to show.

Choose the app theme in **Settings → Appearance**. To adjust screen label colors, fonts, or spacing, open **Settings → Plugins → Installed → Screen Labels** and choose **Save label appearance** after previewing your changes.

**Save settings** applies your changes, briefly shows **Settings saved**, and keeps the current page open. Select **Close** when you're done.

## Commands

Open **Settings → Commands** to create a user command or add search aliases to a plugin command. Enter the program or path and its arguments separately. For a PowerShell script, enter `powershell.exe` and arguments such as `-NoProfile -File "D:\Scripts\task.ps1"`. Separate aliases with commas and choose **Save settings**.

User command IDs such as `user.open-notes` are editable. Renaming a command updates its existing shortcuts. The optional **Display name** appears in search results and can use any language. Plugin command IDs, such as `screen_search/grid`, come from the plugin. Edit their aliases in KeyHelm.

Type `@` in the launcher to list commands, then type their full name, display name, or an alias. An exact alias appears ahead of partial matches. Use `↑` and `↓` to select a result and `Enter` to run it. Command search works without the Application search plugin.

**Advanced remapping** uses the same Leader rules in KeyHelm and other apps. With the default bindings, hold `Space` and press `H` / `L` to move the text cursor, `J` / `K` to move through results, or `O` to open. Holding Leader does not repeat its original key. Releasing it sends that key once to the foreground window only if you pressed no other key while holding it. While composing in the launcher search box, the input method handles native `Space`, the arrow keys, and `Enter`. After selecting a candidate and releasing `Space`, Space Leader shortcuts work again.

Plugins can supply dynamic results through `onMainPush`. For example, after installing the starter plugin, enter `@demo.snippets/search meeting` to see results as you type. Panels open inside the launcher. Use **Detach window** to move a panel into its own window, **Return to launcher** to move it back, or `Esc` to leave it.

Choose **Run command** in **Settings → Shortcuts** to bind a command to a shortcut, including Leader and double-tap shortcuts when Advanced remapping is enabled. Search by alias when selecting a command. KeyHelm saves its full name, so alias changes leave shortcuts valid.

## Shortcut scope

In **Settings → Shortcuts**, use **Record** and press the desired key combination in the Settings window. Press and release a modifier by itself to record it. With Advanced remapping enabled, hold the Leader key and press another key to record a Leader shortcut.

Text fields in the launcher, Settings, and plugin windows support the system clipboard and bound Leader editing shortcuts.

Choose **Global** to use a shortcut in any app, including the launcher and plugin windows. Choose **Specific application** to match an EXE filename, an absolute EXE path, a Windows window class, or both conditions together. **Choose an open window** can fill in its executable and class. If several bindings match, KeyHelm tries EXE + Class, EXE, Class, then Global. A full path takes precedence over a filename at the same scope. The launcher's own trigger and the screen mode's emergency exit remain reserved.

Windows can block input to an elevated target when KeyHelm runs without elevation. Shortcuts cannot intercept the secure desktop or Ctrl+Alt+Delete.

## Official plugins

| Plugin | What you can do | Package name |
| --- | --- | --- |
| Application search | Find and launch apps by name or pinyin. | `app_search-…-windows-x64.zip` |
| File search | Search indexed files through Everything. Type `/` in the launcher. | `file_search-…-windows-x64.zip` |
| Pinned items | Keep frequently used apps, files, folders, and scripts under the search box. | `pinned_apps-…-windows-x64.zip` |
| Screen labels | Click visible controls or screen text by typing labels. Use the grid to reach a point on the screen. | `screen_search-…-windows-x64.zip` |
| Keyboard mouse | Move, click, scroll, and drag with the keyboard. | `mouse-…-windows-x64.zip` |
| Advanced remapping | Map key combinations, leader sequences, and double taps to actions. | `remap-…-windows-x64.zip` |

The file search plugin uses the local Everything index. KeyHelm checks Everything when the plugin is enabled. Start your query with `/` in the launcher to search files and folders. If Everything is unavailable, the launcher shows a message only while using `/` to search files.

With **Pinned items** enabled, right-click a file or folder in the search results and choose **Pin to launcher**, or select the result and press `Ctrl+D`. When the search box is empty, hover over a pinned icon or select it with the arrow keys to see its name and path. Click the icon or press `Enter` on the selected item to open it. Folders open in Explorer. Files, including scripts, use their Windows file associations. In **Settings → Pinned items**, add files or folders, rename entries, change their order, or update their paths. Changes take effect when you save. The list is kept when you disable the plugin.

Plugins can add sections to the launcher home page. In **Settings → Launcher home**, choose which sections to display and in what order. With an empty search box, use `↑` / `↓` to move between sections and `←` / `→` to move between their cards. See the [home section plugin example](examples/home-starter/).

In **Marketplace**, search for a plugin, read its details, and choose **Install** or **Update**. The **Installed** tab shows your plugins, their settings, and the options to enable, disable, or uninstall them. For offline installation, download a plugin ZIP from [Releases](https://github.com/cz2415/KeyHelm/releases) and choose **Installed → Import local ZIP**. Select the ZIP file as downloaded.

### Try the defaults

- **Screen labels.** Tap `Right Win`, then type the label on the control you want to click. Press `Tab` to switch between controls and screen text, `G` for the grid, or `Esc` to exit.
- **Keyboard mouse.** Hold `Right Win` and use `W A S D` to move the pointer. Press `Q` for a left click or `E` for a right click while holding it.
- **Advanced remapping.** Hold `Space` and press `H J K L` for arrow keys. Edit shortcut assignments in **Settings → Shortcuts**.

Settings are stored in `%APPDATA%\KeyHelm\KeyHelm.toml`. Installed plugins are stored under `%LOCALAPPDATA%\KeyHelm\plugins`.

Each shortcut is a `[[map]]` entry with a `trigger` and an `action`. Add `exe`, `class`, or both to limit it to matching windows.

## Build from source

Install the Rust MSVC toolchain, Visual Studio Build Tools with the C++ workload and Windows SDK, and PowerShell 7. In the repository root, run the following commands.

```powershell
cargo fetch --locked
cargo test --offline --workspace
pwsh -NoProfile -File .\scripts\build-release.ps1
```

The release build writes `KeyHelm.exe` to `target\release\` and the official plugin ZIPs to `target\release\plugins\`. See the [release guide](scripts/README.md) for packaging and signing, or start with the [Rust plugin template](examples/plugin-starter/) and [plugin developer guide](docs/plugin-development.md).

Report bugs and request features in [GitHub Issues](https://github.com/cz2415/KeyHelm/issues).
