# 仅由 GitHub 托管的 Windows 发布任务调用，避免向开发机的个人证书库写入任何内容。
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:KO_SIGNING_RUNNER -ne 'github-hosted') {
    throw '只允许在专用 GitHub 托管运行器中签署发布程序。'
}
$binary = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\build-ci\kolauncher.exe')).FullName

# 仅当四个字段全部为空时才接受显式豁免。部分配置、证书错误、签名失败均中止发布。
if (!$env:KO_WINDOWS_CERT_SHA256 -and !$env:KO_WINDOWS_TIMESTAMP_URL -and
    !$env:KO_WINDOWS_PFX_BASE64 -and !$env:KO_WINDOWS_PFX_PASSWORD -and $env:ALLOW_UNSIGNED -eq 'true') {
    Write-Warning '本次未配置 Windows 签名，草稿中将标明此限制。'
    'signed=false' >> $env:GITHUB_OUTPUT
    "sha256=$((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash)" >> $env:GITHUB_OUTPUT
    return
}
if ($env:KO_WINDOWS_CERT_SHA256 -notmatch '^[a-f0-9]{64}$' -or
    !$env:KO_WINDOWS_PFX_BASE64 -or !$env:KO_WINDOWS_PFX_PASSWORD) {
    throw '请核对证书 SHA-256 指纹以及 windows-signing 环境中的 PFX 和密码。'
}
$timestamp = [Uri]$env:KO_WINDOWS_TIMESTAMP_URL
if (!$timestamp.IsAbsoluteUri -or $timestamp.Scheme -notin @('https', 'http') -or $timestamp.UserInfo) {
    throw 'KO_WINDOWS_TIMESTAMP_URL 必须是无凭据的 RFC 3161 时间戳服务地址。'
}

# 选择已安装的最新版 x64 SDK 工具。只从 Windows Kits 的绝对路径启动程序。
$sdk = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
$tool = Get-ChildItem -Path "$sdk\*\x64\signtool.exe" -File |
    Where-Object { $_.Directory.Parent.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
    Select-Object -First 1 -ExpandProperty FullName
if (!$tool) { throw 'Windows SDK 缺少 x64 signtool.exe。' }

# 不写出 PFX，不将密码放入命令行。仅在运行器的用户密钥容器里暂存私钥，让 SignTool 可用。
# X509Certificate2 未设置 PersistKeySet，释放时自动清理导入的临时私钥。
try {
    $bytes = [Convert]::FromBase64String($env:KO_WINDOWS_PFX_BASE64)
    $certificate = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
        $bytes, $env:KO_WINDOWS_PFX_PASSWORD, [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::UserKeySet)
} catch {
    throw '无法解码或解锁 PFX，请检查 windows-signing 环境中的证书和密码。'
} finally {
    # 调用 SDK 前清空子进程可继承的敏感变量。任何导入错误都只输出固定错误信息。
    $env:KO_WINDOWS_PFX_BASE64 = $null
    $env:KO_WINDOWS_PFX_PASSWORD = $null
    if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
}

$store = [System.Security.Cryptography.X509Certificates.X509Store]::new('My', 'CurrentUser')
$added = $false
try {
    # 按 DER 全证书的 SHA-256 固定发布者。/sha1 只用于在本机证书库查找已核对的证书。
    if (!$certificate.HasPrivateKey -or $certificate.GetCertHashString('SHA256') -ne $env:KO_WINDOWS_CERT_SHA256) {
        throw 'PFX 缺少私钥或与指定的发布者证书不一致。'
    }
    $store.Open('ReadWrite')
    if ($store.Certificates.Thumbprint -contains $certificate.Thumbprint) {
        throw '运行器已安装同一证书，为避免覆盖而中止签名。'
    }
    $store.Add($certificate)
    $added = $true
    & $tool sign /sha1 $certificate.Thumbprint /fd SHA256 /tr $timestamp.AbsoluteUri /td SHA256 $binary
    if ($LASTEXITCODE -ne 0) { throw 'Windows 签名或请求时间戳失败。' }

    # 按 Authenticode 信任策略检查全部签名。即使工具只给出警告也拒绝继续归档。
    & $tool verify /pa /all /tw $binary
    if ($LASTEXITCODE -ne 0) { throw 'Windows 拒绝签名或缺少可信时间戳。' }
    $signature = Get-AuthenticodeSignature -LiteralPath $binary
    if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate -or
        $signature.SignerCertificate.GetCertHashString('SHA256') -ne $env:KO_WINDOWS_CERT_SHA256) {
        throw '签名发布者、证书链或时间戳未通过复核。'
    }
    'signed=true' >> $env:GITHUB_OUTPUT
    "sha256=$((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash)" >> $env:GITHUB_OUTPUT
} finally {
    # 只移除此步骤放入的证书。失败时也释放资源，后续归档步骤无需使用私钥。
    if ($added) { $store.Remove($certificate) }
    $store.Dispose()
    $certificate.Dispose()
}
