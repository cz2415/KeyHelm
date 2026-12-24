#requires -Version 7.3

[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Repository,
    [Parameter(Mandatory)]
    [string]$OutputDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

function Get-RemoteRelease {
    param([string]$Tag)

    # gh 同时查询公开发行和指定标签的草稿，方便中断后续传。
    $PSNativeCommandUseErrorActionPreference = $false
    $reply = gh release view $Tag --repo $Repository --json 'assets,isDraft,url' 2>&1
    if ($LASTEXITCODE -eq 0) { return (($reply -join "`n") | ConvertFrom-Json) }
    $errorText = $reply -join "`n"
    if ($errorText -match '\brelease not found\b') { return $null }
    throw $errorText
}

function Update-MarketplaceCatalog {
    param($Packages, $Remote)

    # GitHub Contents API 按当前 Blob SHA 更新，同一时间发布不同插件时重读目录再合并。
    $endpoint = "repos/$Repository/contents/plugin-index.json"
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        $file = gh api "$endpoint`?ref=main" | ConvertFrom-Json
        $content = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($file.content))
        $catalog = $content | ConvertFrom-Json -AsHashtable
        if ($catalog.schema -ne 1) { throw 'Unexpected marketplace catalog schema.' }

        $entries = @($catalog.plugins)
        if ($catalog.Contains('additional_plugins')) {
            $entries += @($catalog.additional_plugins)
        }
        $changed = $false
        foreach ($package in $Packages) {
            $plugin = @($entries | Where-Object { $_.id -ceq $package.id })
            if ($plugin.Count -ne 1) { throw "Expected one catalog entry for '$($package.id)'." }
            # 旧版本保留原有包地址和兼容范围，整套发行也不会用同版本 ZIP 覆盖它们。
            if (@($plugin[0].releases | Where-Object { $_.version -ceq $package.version }).Count -ne 0) { continue }

            $asset = $Remote.assets | Where-Object { $_.name -ceq $package.file }
            $entry = [ordered]@{
                version = $package.version
                min_host = '0.1.0' # 官方插件 ABI 1 随该版宿主首次发布。
                url = $asset.url
            }
            $plugin[0].releases = @($entry) + @($plugin[0].releases)
            $changed = $true
        }
        if (!$changed) { return }

        $json = ($catalog | ConvertTo-Json -Depth 18).Replace("`r`n", "`n")
        $body = @{
            branch = 'main'
            sha = $file.sha
            message = "chore: update marketplace for $($Remote.url.Split('/')[-1])"
            content = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("$json`n"))
        } | ConvertTo-Json -Compress
        $PSNativeCommandUseErrorActionPreference = $false
        $reply = $body | gh api --method PUT $endpoint --input - 2>&1
        $exitCode = $LASTEXITCODE
        $PSNativeCommandUseErrorActionPreference = $true
        if ($exitCode -eq 0) { return }
        $failure = $reply -join "`n"
        if ($failure -notmatch 'HTTP (409|422)' -or $attempt -eq 3) { throw $failure }
        Start-Sleep -Milliseconds (500 * ($attempt + 1))
    }
}

$output = [IO.Path]::GetFullPath($OutputDirectory, (Get-Location).ProviderPath)
$release = Get-Content -LiteralPath (Join-Path $output 'release.json') -Raw | ConvertFrom-Json
$assets = @()
if ($release.host) { $assets += 'KeyHelm.exe' }
$assets += @($release.plugins.file)
$latest = '--latest=' + $release.host.ToString().ToLowerInvariant()

$remote = Get-RemoteRelease -Tag $release.tag
if (!$remote) {
    $title = if ($release.host) { "KeyHelm $($release.tag)" } else { "KeyHelm plugin $($release.plugins[0].id) $($release.plugins[0].version)" }
    $notes = if ($release.host) {
        'Download KeyHelm.exe for Windows x64. Install optional plugins from Settings > Plugins > Marketplace, or import a plugin ZIP locally.'
    } else {
        'Install or update this plugin from KeyHelm Marketplace, or import the ZIP in Settings > Plugins.'
    }
    gh release create $release.tag --repo $Repository --verify-tag --draft $latest --title $title --notes $notes
    $remote = Get-RemoteRelease -Tag $release.tag
    if (!$remote) { throw "Could not open the release draft for '$($release.tag)'." }
}

# 补传草稿中尚未收到的附件。已经公开的版本禁止被重跑替换。
$uploads = @{}
foreach ($name in $assets) {
    $existing = @($remote.assets | Where-Object { $_.name -ceq $name })
    if ($existing.Count -ne 0) { continue }
    if (!$remote.isDraft) { throw "Published release '$($release.tag)' is missing '$name'." }
    $file = Get-Item -LiteralPath (Join-Path (Join-Path $output 'assets') $name)
    gh release upload $release.tag $file.FullName --repo $Repository
    $uploads[$name] = $file
}

$remote = Get-RemoteRelease -Tag $release.tag
foreach ($name in $assets) {
    $verified = @($remote.assets | Where-Object { $_.name -ceq $name -and $_.state -eq 'uploaded' -and $_.size -gt 0 })
    if ($verified.Count -ne 1) { throw "Could not verify uploaded asset '$name'." }
    if ($uploads.ContainsKey($name)) {
        $expected = 'sha256:' + (Get-FileHash -LiteralPath $uploads[$name].FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($verified[0].size -ne $uploads[$name].Length -or ($verified[0].digest -and $verified[0].digest -cne $expected)) {
            throw "The uploaded asset '$name' differs from the build output."
        }
    }
}
if ($remote.isDraft) {
    gh release edit $release.tag --repo $Repository --draft=false $latest
    $remote = Get-RemoteRelease -Tag $release.tag
}
if (!$remote -or $remote.isDraft) { throw "Release '$($release.tag)' is still a draft." }
Update-MarketplaceCatalog -Packages $release.plugins -Remote $remote
Write-Output $remote.url
