#requires -Version 7.0

[CmdletBinding(DefaultParameterSetName = 'Workspace')]
param(
    [string]$SigningKeyPem,
    [Parameter(ParameterSetName = 'Workspace')]
    [string]$TargetDir,
    [Parameter(ParameterSetName = 'Workspace')]
    [switch]$InstallLocal,
    [Parameter(ParameterSetName = 'Workspace')]
    [string]$AuthenticodeThumbprint,
    [Parameter(ParameterSetName = 'Workspace')]
    [string]$AuthenticodeTimestampServer,
    [Parameter(Mandatory, ParameterSetName = 'Plugin')]
    [string]$PluginManifest,
    [Parameter(Mandatory, ParameterSetName = 'Plugin')]
    [string]$PluginDll,
    [Parameter(Mandatory, ParameterSetName = 'Plugin')]
    [string]$PackageZip
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$targetDir = if ($TargetDir) {
    [IO.Path]::GetFullPath($TargetDir, (Get-Location).ProviderPath)
} else {
    Join-Path $repoRoot 'target'
}
$releaseDir = Join-Path $targetDir 'release'
$packagesDir = Join-Path $releaseDir 'plugins'
$officialIds = @('app_search', 'file_search', 'screen_search', 'mouse', 'remap', 'pinned_apps')
$retiredOfficialIds = @('grid')

function Add-PluginEntry {
    param(
        [IO.Compression.ZipArchive]$Archive,
        [string]$Name,
        [byte[]]$Bytes
    )

    # 宿主直接检查 ZIP STORE 条目和 CRC。通过可寻址文件流写入，以便回填本地文件头。
    $entry = $Archive.CreateEntry($Name, [IO.Compression.CompressionLevel]::NoCompression)
    $entryStream = $entry.Open()
    try {
        $entryStream.Write($Bytes, 0, $Bytes.Length)
    } finally {
        $entryStream.Dispose()
    }
}

function Get-PluginSignature {
    param([Security.Cryptography.ECDsa]$Key, [byte[]]$Manifest, [byte[]]$Library)

    # 与宿主使用同一签名域和小端长度前缀，清单与 DLL 都按原始字节签名。
    $hash = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
    try {
        $hash.AppendData([Text.Encoding]::ASCII.GetBytes("KeyHelm-Plugin-v1`0"))
        $hash.AppendData([BitConverter]::GetBytes([uint32]$Manifest.Length))
        $hash.AppendData($Manifest)
        $hash.AppendData($Library)
        return ,($Key.SignHash($hash.GetHashAndReset(), [Security.Cryptography.DSASignatureFormat]::IeeeP1363FixedFieldConcatenation))
    } finally {
        $hash.Dispose()
    }
}

function Write-PluginZip {
    param([string]$Path, [string]$Manifest, [string]$Library, [Security.Cryptography.ECDsa]$SigningKey)

    $manifestBytes = [IO.File]::ReadAllBytes($Manifest)
    $libraryBytes = [IO.File]::ReadAllBytes($Library)
    $file = [IO.File]::Open($Path, [IO.FileMode]::CreateNew)
    try {
        $archive = [IO.Compression.ZipArchive]::new($file, [IO.Compression.ZipArchiveMode]::Create, $true)
        try {
            Add-PluginEntry -Archive $archive -Name 'manifest.toml' -Bytes $manifestBytes
            Add-PluginEntry -Archive $archive -Name 'plugin.dll' -Bytes $libraryBytes
            if ($SigningKey) {
                $signatureBytes = Get-PluginSignature -Key $SigningKey -Manifest $manifestBytes -Library $libraryBytes
                Add-PluginEntry -Archive $archive -Name 'signature.bin' -Bytes $signatureBytes
            }
        } finally {
            $archive.Dispose()
        }
        $file.Flush($true)
        if ($file.Length -gt 16MB) {
            throw 'Plugin ZIP exceeds the 16 MiB installer limit.'
        }
    } finally {
        $file.Dispose()
    }
}

function Add-StagedPluginZip {
    param(
        [Collections.Generic.List[object]]$Staged,
        [string]$Destination,
        [string]$Manifest,
        [string]$Library,
        [Security.Cryptography.ECDsa]$SigningKey
    )

    # 本地单包和整套发行都先在输出目录准备完整 ZIP，再原子替换目标。
    $directory = Split-Path -Parent $Destination
    $null = [IO.Directory]::CreateDirectory($directory)
    $temporary = Join-Path $directory ('.' + [Guid]::NewGuid().ToString('N') + '.tmp')
    $Staged.Add(@{ Temporary = $temporary; Destination = $Destination })
    Write-PluginZip -Path $temporary -Manifest $Manifest -Library $Library -SigningKey $SigningKey
}

function Remove-PreviousOfficialPackages {
    param(
        [string]$Directory,
        [string[]]$CurrentPaths,
        [string[]]$OfficialIds
    )

    # 只在本次发布目录的直接子文件中识别旧官方产物，避免跟进目录链接。
    $output = Get-Item -LiteralPath $Directory
    if ($output.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Cannot prune release packages through a directory link: '$Directory'."
    }
    $ids = ($OfficialIds | ForEach-Object { [regex]::Escape($_) }) -join '|'
    $namePattern = "\A(?:$ids)-[0-9]+\.[0-9]+\.[0-9]+-windows-x64\.zip\z"
    foreach ($file in Get-ChildItem -LiteralPath $output.FullName -File -Filter '*.zip') {
        if ($file.FullName -notin $CurrentPaths -and $file.Name -match $namePattern -and
            -not ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            [IO.File]::Delete($file.FullName)
        }
    }
}

function Invoke-CargoRelease {
    param([string]$PublicKey)

    # 只把公钥放入 Cargo 子进程环境，私钥始终留在打包进程内。
    $build = [Diagnostics.ProcessStartInfo]::new((Get-Command cargo -CommandType Application).Source)
    $build.WorkingDirectory = $repoRoot
    $build.UseShellExecute = $false
    foreach ($argument in @('build', '--release', '--locked', '--offline', '--workspace', '--target-dir', $targetDir)) {
        $build.ArgumentList.Add($argument)
    }
    $null = $build.Environment.Remove('KEYHELM_PLUGIN_PUBLIC_KEY')
    if ($PublicKey) {
        $build.Environment['KEYHELM_PLUGIN_PUBLIC_KEY'] = $PublicKey
    }
    $process = [Diagnostics.Process]::Start($build)
    try {
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "Cargo release build failed (exit code $($process.ExitCode))."
        }
    } finally {
        $process.Dispose()
    }
}

function Install-LocalKeyHelm {
    param([string]$Source)

    if (-not $env:LOCALAPPDATA -or -not [IO.Path]::IsPathFullyQualified($env:LOCALAPPDATA)) {
        throw 'LOCALAPPDATA is unavailable. KeyHelm was built but could not be installed locally.'
    }
    $directory = Join-Path $env:LOCALAPPDATA 'Programs\KeyHelm'
    $destination = Join-Path $directory 'KeyHelm.exe'
    $temporary = Join-Path $directory ('.KeyHelm-' + [Guid]::NewGuid().ToString('N') + '.tmp.exe')
    $null = [IO.Directory]::CreateDirectory($directory)
    try {
        # 在同一目录准备完整副本，再替换目标文件，保留构建产物和用户数据。
        [IO.File]::Copy($Source, $temporary)
        try {
            [IO.File]::Move($temporary, $destination, $true)
        } catch {
            $code = $_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -in 5, 32, 33) {
                throw "Could not replace '$destination'. Close any running installed copy of KeyHelm and check that the folder is writable. Build artifacts are still in '$releaseDir'."
            }
            throw
        }
    } finally {
        [IO.File]::Delete($temporary)
    }
    Write-Output $destination
}

function Get-ReleaseAuthenticodeCertificate {
    param([string]$Thumbprint)

    # 证书管理器复制的指纹可能带空格或不可见的方向标记。
    $normalized = $Thumbprint -replace '[\s\p{Cf}]', ''
    if ($normalized -notmatch '\A[0-9a-fA-F]{40}\z') {
        throw 'Authenticode certificate thumbprint must contain 40 hexadecimal characters.'
    }
    $codeSigningOid = '1.3.6.1.5.5.7.3.3'
    $rejections = [Collections.Generic.List[string]]::new()
    foreach ($store in @('Cert:\CurrentUser\My', 'Cert:\LocalMachine\My')) {
        $certificate = Get-Item -LiteralPath (Join-Path $store $normalized) -ErrorAction SilentlyContinue
        if (-not $certificate) {
            continue
        }
        $purposes = $certificate.Extensions |
            Where-Object { $_ -is [Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension] } |
            ForEach-Object { $_.EnhancedKeyUsages | ForEach-Object Value }
        if (-not $certificate.HasPrivateKey -or $codeSigningOid -notin $purposes) {
            $rejections.Add("$store lacks the private key or the Code Signing usage.")
            continue
        }
        $chain = [Security.Cryptography.X509Certificates.X509Chain]::new()
        try {
            $null = $chain.ChainPolicy.ApplicationPolicy.Add([Security.Cryptography.Oid]::new($codeSigningOid))
            if ($chain.Build($certificate)) {
                return $certificate
            }
            $reasons = ($chain.ChainStatus | ForEach-Object { $_.StatusInformation.Trim() }) -join ' '
            $rejections.Add("$store certificate chain verification failed. $reasons")
        } finally {
            $chain.Dispose()
        }
    }
    if ($rejections.Count -gt 0) {
        throw ('No trusted Authenticode code-signing certificate is usable. ' + ($rejections -join ' '))
    }
    throw 'Authenticode certificate was not found in CurrentUser\My or LocalMachine\My.'
}

function Set-ReleaseAuthenticode {
    param(
        [string]$Path,
        [Security.Cryptography.X509Certificates.X509Certificate2]$Certificate,
        [string]$TimestampServer
    )

    # 在副本上签名和复验，避免失败时损坏编译产物，也避免改写 Cargo 的硬链接缓存。
    $directory = Split-Path -Parent $Path
    $temporary = Join-Path $directory ('.KeyHelm-signing-' + [Guid]::NewGuid().ToString('N') + '.exe')
    try {
        [IO.File]::Copy($Path, $temporary)
        $options = @{ LiteralPath = $temporary; Certificate = $Certificate; HashAlgorithm = 'SHA256' }
        if ($TimestampServer) {
            $options.TimestampServer = $TimestampServer
        }
        $signing = Set-AuthenticodeSignature @options
        if ($signing.Status -ne 'Valid') {
            throw "Authenticode signing failed: $($signing.StatusMessage)"
        }
        $verified = Get-AuthenticodeSignature -LiteralPath $temporary
        if ($verified.Status -ne 'Valid' -or $verified.SignerCertificate.Thumbprint -ne $Certificate.Thumbprint) {
            throw "Authenticode verification failed: $($verified.StatusMessage)"
        }
        if ($TimestampServer -and -not $verified.TimeStamperCertificate) {
            throw 'Authenticode signing completed without the requested timestamp.'
        }
        [IO.File]::Move($temporary, $Path, $true)
    } finally {
        [IO.File]::Delete($temporary)
    }
}

$signingKey = $null
$authenticodeCertificate = $null
$staged = [Collections.Generic.List[object]]::new()
try {
    if ($AuthenticodeTimestampServer) {
        if (-not $AuthenticodeThumbprint) {
            throw '-AuthenticodeTimestampServer requires -AuthenticodeThumbprint.'
        }
        $timestampUri = $null
        if (-not [Uri]::TryCreate($AuthenticodeTimestampServer, [UriKind]::Absolute, [ref]$timestampUri) -or
            $timestampUri.Scheme -notin @('http','https') -or -not $timestampUri.Host -or $timestampUri.UserInfo) {
            throw 'Authenticode timestamp server must be an absolute HTTP or HTTPS URL without credentials.'
        }
    }
    if ($AuthenticodeThumbprint) {
        $authenticodeCertificate = Get-ReleaseAuthenticodeCertificate -Thumbprint $AuthenticodeThumbprint
    }
    $publicKey = ''
    if ($SigningKeyPem) {
        $signingKey = [Security.Cryptography.ECDsa]::Create()
        $signingKey.ImportFromPem([IO.File]::ReadAllText((Resolve-Path -LiteralPath $SigningKeyPem).Path))
        $public = $signingKey.ExportParameters($false)
        if ($public.Curve.Oid.Value -ne '1.2.840.10045.3.1.7' -or $public.Q.X.Length -ne 32 -or $public.Q.Y.Length -ne 32) {
            throw 'Plugin signing requires an ECDSA P-256 private key in PEM format.'
        }
        # 提前发现误传入的公钥，避免构建完成后才发现无法签包。
        $null = $signingKey.SignHash([byte[]]::new(32), [Security.Cryptography.DSASignatureFormat]::IeeeP1363FixedFieldConcatenation)
        $publicKey = [Convert]::ToHexString($public.Q.X) + [Convert]::ToHexString($public.Q.Y)
    }
    if ($PSCmdlet.ParameterSetName -eq 'Plugin') {
        $manifest = (Resolve-Path -LiteralPath $PluginManifest).ProviderPath
        if ([IO.Path]::GetExtension($manifest) -ne '.toml') {
            throw "-PluginManifest must point to a TOML file, for example 'manifest.toml'."
        }
        $library = (Resolve-Path -LiteralPath $PluginDll).ProviderPath
        $destination = [IO.Path]::GetFullPath($PackageZip, (Get-Location).ProviderPath)
        if ([IO.Path]::GetExtension($destination) -ne '.zip') {
            throw 'Plugin package output must have a .zip extension.'
        }
        if ($destination -in @($manifest, $library)) {
            throw 'Plugin package output must differ from both input files.'
        }
        Add-StagedPluginZip -Staged $staged -Destination $destination -Manifest $manifest -Library $library -SigningKey $signingKey
    } else {
        Invoke-CargoRelease -PublicKey $publicKey
        foreach ($id in $officialIds) {
            $manifest = Join-Path $repoRoot "src/plugins/$id/manifest.toml"
            $library = Join-Path $releaseDir "keyhelm_plugin_$id.dll"
            if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) {
                throw "Missing plugin manifest '$manifest'."
            }
            # 只读取官方清单的顶层发布元数据，避免把设置表中的同名字段当成版本号。
            $header = ([IO.File]::ReadAllText($manifest) -split '(?m)^[ \t]*\[', 2)[0]
            $idLine = [regex]::Match($header, '(?m)^[ \t]*id[ \t]*=[ \t]*(?<quote>["''])(?<id>[a-z_]+)\k<quote>[ \t]*(?:#[^\r\n]*)?\r?$')
            $versionLine = [regex]::Match($header, '(?m)^[ \t]*version[ \t]*=[ \t]*(?<quote>["''])(?<version>[0-9]+\.[0-9]+\.[0-9]+)\k<quote>[ \t]*(?:#[^\r\n]*)?\r?$')
            if ($idLine.Groups['id'].Value -cne $id) {
                throw "Expected a top-level TOML string id = '$id' in '$manifest'."
            }
            if (-not $versionLine.Success) {
                throw "Expected a top-level quoted version in X.Y.Z form in '$manifest'."
            }
            $version = $versionLine.Groups['version'].Value
            $destination = Join-Path $packagesDir "$id-$version-windows-x64.zip"
            Add-StagedPluginZip -Staged $staged -Destination $destination -Manifest $manifest -Library $library -SigningKey $signingKey
        }
        if ($authenticodeCertificate) {
            $keyHelmExe = Join-Path $releaseDir 'KeyHelm.exe'
            Set-ReleaseAuthenticode -Path $keyHelmExe -Certificate $authenticodeCertificate -TimestampServer $AuthenticodeTimestampServer
        }
    }
    # 所有 ZIP 都构建成功后逐个原子替换发布文件，再收走上一批官方产物。
    foreach ($package in $staged) {
        [IO.File]::Move($package.Temporary, $package.Destination, $true)
        Write-Output $package.Destination
    }
    if ($PSCmdlet.ParameterSetName -ne 'Plugin') {
        Remove-PreviousOfficialPackages -Directory $packagesDir -CurrentPaths $staged.Destination -OfficialIds ($officialIds + $retiredOfficialIds)
    }
    if ($InstallLocal) {
        Install-LocalKeyHelm -Source (Join-Path $releaseDir 'KeyHelm.exe')
    }
} finally {
    if ($signingKey) {
        $signingKey.Dispose()
    }
    if ($authenticodeCertificate) {
        $authenticodeCertificate.Dispose()
    }
    foreach ($package in $staged) {
        [IO.File]::Delete($package.Temporary)
    }
}
