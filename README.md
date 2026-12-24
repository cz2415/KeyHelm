# KeyHelm

**Keyboard-first Windows launcher and plugin platform**

[简体中文](README.zh-CN.md)

[![Windows x64](https://img.shields.io/badge/Windows-11%20%7C%20x64-2563eb?style=flat-square)](https://github.com/cz2415/KeyHelm/releases/latest)
[![Plugins](https://img.shields.io/badge/official%20plugins-6-14b8a6?style=flat-square)](#official-plugins)

Press and release `Ctrl` + `Alt` to open KeyHelm. Search for an app, file, command, or plugin result, then press `Enter`. Install the plugins you need for pointer control, screen labels, pinned items, or key remapping.

## Interface preview

These screenshots come from the current Chinese interface.

<table>
  <tr>
    <td><img src="docs/screenshots/settings-general-zh.png" alt="KeyHelm general settings" width="440"></td>
    <td><img src="docs/screenshots/plugins-marketplace-zh.png" alt="KeyHelm plugin marketplace" width="440"></td>
  </tr>
  <tr>
    <td align="center">General settings</td>
    <td align="center">Plugin marketplace</td>
  </tr>
</table>

## KeyHelm at a glance

| Entry | What it does |
| --- | --- |
| `Ctrl` + `Alt` | Opens the launcher for apps, files, commands, and plugin results |
| `@` | Searches commands such as `@user.open-notes` |
| `/` | Enters file search, for example `/report` |
| `Right Win` | Enters screen labels or keyboard mouse mode |
| `Space` | Default Leader key for Advanced remapping |

| Official plugin | Use it for | Configuration |
| --- | --- | --- |
| Application search | Find and launch installed apps | None |
| File search | Search files and folders | Everything must be running |
| Pinned items | Keep frequently used items on the launcher home | Add pinned items |
| Screen labels | Click controls by typing labels and use the grid | Label appearance is configurable |
| Keyboard mouse | Move, click, scroll, and drag with the keyboard | Pointer speed is configurable |
| Advanced remapping | Configure Leader chords, sequences, and double taps | Leader delay and shortcuts are configurable |

## Download and install

### Install KeyHelm

1. Open the [latest release](https://github.com/cz2415/KeyHelm/releases/latest).
2. Download `KeyHelm.exe` from **Assets**.
3. Double-click it. KeyHelm stays in the system tray.
4. Click the tray icon to open Settings, then install the official plugins you need from **Plugins → Marketplace**.

KeyHelm runs on Windows x64 and has been tested on Windows 11. Closing Settings leaves KeyHelm running in the tray. Right-click the tray icon to exit.

### Install official plugins

1. Open **Settings → Plugins → Marketplace**.
2. Search for a plugin and read its description.
3. Click **Install** and wait for the operation to finish.
4. Open **Installed** to enable, disable, update, or uninstall plugins.

For offline installation, download a plugin ZIP from [Releases](https://github.com/cz2415/KeyHelm/releases), then choose **Installed → Import local ZIP**.

Plugin DLLs run inside the KeyHelm process. Install ZIPs only from sources you trust. Some plugin updates require restarting KeyHelm before they load completely.

## Official plugins

### 1. Application search

Find installed Windows applications by name, pinyin, or initials.

**Use it**

1. Press and release `Ctrl` + `Alt`.
2. Type an app name such as `code`, `微信`, or `vs`.
3. Use `↑` / `↓` to select a result and press `Enter` to launch it.

**Configuration**

No additional configuration is required after installation.

### 2. File search

Search files and folders through the local Everything index.

**Use it**

1. Install and run [Everything](https://www.voidtools.com/).
2. Press and release `Ctrl` + `Alt`.
3. Type `/` followed by a query such as `/report`, `/*.pdf`, or `/project docs`.
4. Press `Enter` on a result to open the file or folder.

**Configuration**

Everything maintains the local index and KeyHelm queries and opens the results. The plugin asks you to start Everything when its client is unavailable.

### 3. Pinned items

Keep frequently used apps, files, folders, and scripts on the launcher home.

**Use it**

- Open **Settings → Pinned items**, then choose **Add file** or **Add folder**.
- Right-click a search result and choose **Pin to launcher**.
- Select a result and press `Ctrl` + `D` to pin it.
- With an empty search box, click a pinned icon or select it with the arrow keys and press `Enter`.

**Configuration**

Settings lets you edit display names, relocate paths, move items, and remove items. Choose **Save settings** after editing. The pinned list remains available after the plugin is disabled.

### 4. Screen labels

Put letter labels over controls, text fields, and screen text. Type a label to click or focus the target without searching for it with the mouse.

![Screen labels settings](docs/screenshots/plugin-screen-labels-zh.png)

**Use it**

1. Tap `Right Win` to enter label mode.
2. Type the letter beside a control to click or focus it.
3. Press `Tab` to switch between controls and screen text.
4. Press `G` to enter the grid and locate any point on the screen.
5. Press `Esc` to exit.

**Configuration**

Open **Settings → Plugins → Installed → Screen labels** to adjust label colors, font, size, spacing, and corner radius. Preview the result and choose **Save label appearance**.

### 5. Keyboard mouse

Move the pointer, click, scroll, and drag from the keyboard.

![Keyboard mouse settings](docs/screenshots/plugin-keyboard-mouse-zh.png)

**Use it**

- Hold `Right Win` and use `W` `A` `S` `D` to move the pointer.
- Press `Q` for a left click and `E` for a right click.
- Use the scroll and drag bindings for scrolling and held-pointer actions.
- Release `Right Win` to leave the current action.

**Configuration**

Open **Settings → Plugins → Installed → Keyboard mouse** and edit **Pointer speed (%)**. The allowed range is `10–400`, with `100` as the default.

Some elevated applications block input sent by a non-elevated process. If pointer movement or clicks fail in a particular application, right-click `KeyHelm.exe` and choose **Run as administrator**.

### 6. Advanced remapping

Map Leader chords, key sequences, and double taps to keystrokes, mouse actions, or programs.

![Advanced remapping settings](docs/screenshots/plugin-remap-zh.png)

**Use it**

The default Leader key is `Space`. Hold `Space` and press another key to run a chord.

| Chord | Default action |
| --- | --- |
| `Space` + `H` / `L` | Move the text cursor left / right |
| `Space` + `J` / `K` | Move the selected item down / up |
| `Space` + `O` | Open the current result |
| Double-tap `Space` + `D` | Select the current line and delete it |

When the launcher is composing text, the input method handles native `Space`, arrow keys, and `Enter`. Leader shortcuts resume after the candidate is selected and `Space` is released.

**Configuration**

Open **Settings → Plugins → Installed → Advanced remapping** and edit **Leader delay (ms)**. The allowed range is `0–500`, with `0` as the default.

In **Settings → Shortcuts**, choose **Run command** to bind a chord to any command. With Advanced remapping enabled, you can also record Leader and double-tap shortcuts.

**Example one, Leader chords**

```toml
[[map]]
trigger = "leader+h"
action = "left"

[[map]]
trigger = "leader+o"
action = "end enter"
```

**Example two, double tap**

```toml
[[map]]
trigger = "leader+d*2"
action = "home shift+end shift+right delete"
```

**Example three, launch a program**

Create `user.open-notes` in **Settings → Commands** and set its program to `notepad.exe`. Bind that command in **Settings → Shortcuts**, or add this map entry:

```toml
[[map]]
trigger = "leader+n"
action = "{command:user.open-notes}"
```

## Commands and shortcuts

Type `@` in the launcher to list commands. Continue with a command ID, display name, or alias, then press `Enter`. Command search is always available.

Open **Settings → Commands** to create a user command or add aliases to plugin commands. Enter the program and arguments separately. For a PowerShell script, use `powershell.exe` as the program and arguments such as `-NoProfile -File "D:\Scripts\task.ps1"`.

In **Settings → Shortcuts**, choose **Record** and press the desired combination. A shortcut can be global or limited to an EXE filename, absolute path, or window class.

Windows can block input sent to an elevated target when KeyHelm runs without elevation. The secure desktop and `Ctrl` + `Alt` + `Delete` remain under Windows control.

## Common launch modes

```powershell
# Start silently in the system tray
KeyHelm.exe --background

# Open Settings directly
KeyHelm.exe settings
```

Settings are stored in `%APPDATA%\KeyHelm\KeyHelm.toml`. Installed plugins are stored under `%LOCALAPPDATA%\KeyHelm\plugins`.

## Build and develop

Read the [plugin development guide](docs/plugin-development.md), start with the [Rust plugin template](examples/plugin-starter/), or see the [release script guide](scripts/README.md).

```powershell
cargo fetch --locked
cargo test --offline --workspace
pwsh -NoProfile -File .\scripts\build-release.ps1
```

## Automatic GitHub Actions releases

The repository includes a **Release** workflow. Update the versions in `Cargo.toml` and the official plugin manifests, commit to `main`, then push a version tag. GitHub Actions runs the tests, builds Windows x64 artifacts, packages the official plugin ZIPs, publishes the GitHub Release, and updates `plugin-index.json`.

```powershell
git tag v0.1.1
git push origin v0.1.1
```

Use `vX.Y.Z` for a host release. Use a tag such as `plugin-mouse-vX.Y.Z` for a single official plugin. To retry an interrupted release, open **Actions → Release → Run workflow** and enter the existing tag.

Set the repository secret `KEYHELM_PLUGIN_SIGNING_KEY_PEM` to an ECDSA P-256 private-key PEM to sign plugin ZIPs. Without the secret, the workflow still creates ZIPs without plugin signatures. See the [release script guide](scripts/README.md) for signing details.

Report bugs and request features in [GitHub Issues](https://github.com/cz2415/KeyHelm/issues).
