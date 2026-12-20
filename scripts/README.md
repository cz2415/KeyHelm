# KeyHelm 发布脚本

在仓库根目录执行 `pwsh -NoProfile -File .\scripts\build-release.ps1`，会编译宿主和四个官方插件，在 `target\release` 生成 `KeyHelm.exe`，并在 `target\release\plugins` 生成 ZIP。屏幕标签插件 `screen_search` 同时提供九宫格。默认产物适合本地开发和离线验证。

四个新 ZIP 全部发布后，脚本会清理同目录的旧版官方 ZIP 和已退役的 `grid` 发布包。Cargo 的构建缓存继续用于增量编译。

已安装旧版 `screen_search` 时，可以导入同为 `0.1.0` 的新包升级。若旧版 DLL 正在使用，重启 KeyHelm 后即可使用九宫格。

## GitHub 自动发布

- `v0.1.0` 这类标签发布 Windows x64 宿主 EXE 和四个官方插件。标签须对应 `Cargo.toml` 里的宿主版本。
- `plugin-mouse-v0.1.0` 这类标签只发布对应的官方插件 ZIP。标签须对应插件清单和 Cargo 包的版本。单插件 Release 保持主程序的最新版下载链接指向宿主 Release。
- 发布工作流校验 Release 草稿的附件，然后公开 Release，最后更新 `main` 上的 `plugin-index.json`。重跑「Release」工作流时可填写现有标签，流程会续传草稿并保留已发布版本的附件和历史地址。
- 可以在仓库 Actions Secrets 中配置 `KEYHELM_PLUGIN_SIGNING_KEY_PEM`，值为 ECDSA P-256 PKCS#8 私钥 PEM。后续单插件发布要使用同一把密钥，才能让签名宿主验证它。缺少此 secret 时生成无签名插件包。GitHub Release 工作流使用仓库自带的 `GITHUB_TOKEN`，权限由工作流配置。

## 安装到当前用户目录

使用 `-InstallLocal` 可在构建和打包成功后，把本次的 `KeyHelm.exe` 安装到 `%LOCALAPPDATA%\Programs\KeyHelm\KeyHelm.exe`。原始产物和插件 ZIP 继续保留在输出目录，现有配置和已安装插件继续使用原位置。安装目标被占用时，先通过托盘退出该副本，再重试。

```powershell
pwsh -NoProfile -File .\scripts\build-release.ps1 -InstallLocal
```

## 签名插件包

正式发布使用自备的 ECDSA P-256 PEM 私钥。将现有私钥路径传给发布脚本即可从同一次构建得到匹配的宿主和插件包。

```powershell
pwsh -NoProfile -File .\scripts\build-release.ps1 -SigningKeyPem 'D:\keys\keyhelm-release.pem'
```

私钥留在签名进程，传给 Cargo 的只有 P-256 公钥坐标。正式宿主在安装时验证 ZIP 中的 `signature.bin`，也会在加载 DLL 前复验安装后的文件。签名同时覆盖清单和 DLL，密钥更换时需要成套发布宿主和插件包。

ZIP 使用 STORE 条目，根目录包含 `manifest.ini`、`plugin.dll`，签名包另有 `signature.bin`。ZIP 可以原样离线导入，也可以上传到 GitHub Releases，通过附件的 HTTPS 下载地址安装。

如果现有 `KeyHelm.exe` 正在运行，可用 `-TargetDir .\target\signed-release` 将这次构建和 ZIP 放进独立目录。

## 为 Windows EXE 签名

Authenticode 签名让 Windows 识别宿主 EXE 的发布者。以 `-AuthenticodeThumbprint` 指定已在 `CurrentUser\My` 或 `LocalMachine\My` 中可用的受信代码签名证书。脚本使用 SHA-256 签署并复验本次编译的 `KeyHelm.exe`，使用 `-AuthenticodeTimestampServer` 可请求时间戳。

```powershell
pwsh -NoProfile -File .\scripts\build-release.ps1 -AuthenticodeThumbprint '<证书指纹>' -AuthenticodeTimestampServer '<时间戳服务 URL>'
```

若源码目录带 Windows 低完整性标签，在普通用户目录中生成本机运行版。这样启动的 KeyHelm 可以写入 `%APPDATA%\KeyHelm`。

```powershell
cargo build --release --offline --target-dir "$env:LOCALAPPDATA\KeyHelm-Dev\build"
```

EXE 和插件 ZIP 可以在同一次构建中分别签名。EXE 签名使用已有证书及系统信任链，插件包签名使用 `-SigningKeyPem` 指定的私钥。
