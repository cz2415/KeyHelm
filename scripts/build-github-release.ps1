#requires -Version 7.3

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Tag,
    [Parameter(Mandatory)]
    [string]$OutputDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$repositoryRoot = Split-Path -Parent $PSScriptRoot
$output = [IO.Path]::GetFullPath($OutputDirectory, (Get-Location).ProviderPath)
$assets = Join-Path $output 'assets'
$targetDirectory = Join-Path $output 'target'
$officialIds = @('app_search', 'screen_search', 'mouse', 'remap')

# 标签必须对应当前源码中的宿主或插件版本。
$match = [regex]::Match($Tag, '\A(?:plugin-(?<plugin>app_search|screen_search|mouse|remap)-)?v(?<version>\d+\.\d+\.\d+)\z')
if (-not $match.Success) {
    throw 'Use a host tag such as v0.1.0 or a plugin tag such as plugin-mouse-v0.1.0.'
}
$pluginId = $match.Groups['plugin'].Value
$version = $match.Groups['version'].Value
$isHost = !$pluginId

# 在任何 Cargo 子进程启动前移除私钥环境变量。
$privatePem = $env:KEYHELM_PLUGIN_SIGNING_KEY_PEM
$env:KEYHELM_PLUGIN_SIGNING_KEY_PEM = $null
$signingFile = $null
Push-Location -LiteralPath $repositoryRoot
try {
    $metadata = cargo metadata --locked --offline --no-deps --format-version 1 | ConvertFrom-Json
    $ids = if ($isHost) { $officialIds } else { @($pluginId) }
    if ($isHost -and @($metadata.packages | Where-Object { $_.name -ceq 'keyhelm' -and $_.version -ceq $version }).Count -ne 1) {
        throw "The host version in Cargo.toml does not match '$Tag'."
    }

    $packages = @(foreach ($id in $ids) {
        $manifest = Join-Path $repositoryRoot "src/plugins/$id/manifest.ini"
        $manifestText = [IO.File]::ReadAllText($manifest)
        $manifestVersion = [regex]::Match($manifestText, '(?m)^\s*version\s*=\s*(?<version>\d+\.\d+\.\d+)[ \t\r]*$').Groups['version'].Value
        $crate = 'keyhelm-plugin-' + $id.Replace('_', '-')
        if (!$manifestVersion -or @($metadata.packages | Where-Object { $_.name -ceq $crate -and $_.version -ceq $manifestVersion }).Count -ne 1) {
            throw "The Cargo and plugin manifest versions disagree for '$id'."
        }
        if (!$isHost -and $version -cne $manifestVersion) {
            throw "The manifest version for '$id' does not match '$Tag'."
        }
        [ordered]@{
            id = $id
            version = $manifestVersion
            file = "$id-$manifestVersion-windows-x64.zip"
        }
    })

    $null = [IO.Directory]::CreateDirectory($assets)
    $signing = @{}
    if ($privatePem) {
        $signingFile = Join-Path $output ('.signing-' + [Guid]::NewGuid().ToString('N') + '.pem')
        [IO.File]::WriteAllText($signingFile, $privatePem)
        $signing.SigningKeyPem = $signingFile
    } else {
        Write-Warning 'Plugin ZIPs in this build have no release signature. Set the KEYHELM_PLUGIN_SIGNING_KEY_PEM repository secret to sign them.'
    }
    $privatePem = $null

    if ($isHost) {
        & (Join-Path $PSScriptRoot 'build-release.ps1') -TargetDir $targetDirectory @signing
        Copy-Item -LiteralPath (Join-Path $targetDirectory 'release/KeyHelm.exe') -Destination $assets
        foreach ($package in $packages) {
            Copy-Item -LiteralPath (Join-Path $targetDirectory "release/plugins/$($package.file)") -Destination $assets
        }
    } else {
        $crate = 'keyhelm-plugin-' + $pluginId.Replace('_', '-')
        cargo build --release --locked --offline --package $crate --target-dir $targetDirectory
        $packageArgs = @{
            PluginManifest = Join-Path $repositoryRoot "src/plugins/$pluginId/manifest.ini"
            PluginDll = Join-Path $targetDirectory "release/keyhelm_plugin_$pluginId.dll"
            PackageZip = Join-Path $assets $packages[0].file
        }
        & (Join-Path $PSScriptRoot 'build-release.ps1') @packageArgs @signing
    }

    # 发布步骤从清单中选取附件，避免上传构建缓存或签名输入。
    $release = [ordered]@{ tag = $Tag; host = $isHost; plugins = @($packages) }
    $json = ($release | ConvertTo-Json -Depth 8).Replace("`r`n", "`n")
    [IO.File]::WriteAllText((Join-Path $output 'release.json'), "$json`n")
} finally {
    if ($signingFile) { [IO.File]::Delete($signingFile) }
    Pop-Location
}
