# 准备 mpv 播放内核（Windows 绿色版）。
#
# mpv 约 123MB 且是第三方二进制，不随仓库分发；本地构建和 CI 都用本脚本
# 下载固定版本、校验 SHA256 后解压到 .tools/mpv/。
#
# 用法（在项目根目录）：
#   powershell -ExecutionPolicy Bypass -File scripts/fetch-mpv.ps1
#
# 需要 7-Zip 提供的 7z（GitHub Actions 的 windows runner 自带；
# 本地没有就先 `winget install --id 7zip.7zip -e`）。

$ErrorActionPreference = "Stop"

$version = "20261208"
$asset   = "mpv-x86_64-$version-git-afd386480c.7z"
$url     = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/$version/$asset"
$sha256  = "fec0497e6baadcfbda036a3934d40de9b9d1647371e71227102d218ebd3f7c41"

$root    = Split-Path -Parent $PSScriptRoot          # 项目根（scripts 的上一级）
$dl      = Join-Path $root ".tools/dl"
$dest    = Join-Path $root ".tools/mpv"
$archive = Join-Path $dl $asset

New-Item -ItemType Directory -Force -Path $dl | Out-Null

if (-not (Get-Command 7z -ErrorAction SilentlyContinue)) {
    Write-Host "未找到 7z。请先安装 7-Zip：winget install --id 7zip.7zip -e" -ForegroundColor Yellow
    exit 1
}

if (-not (Test-Path $archive)) {
    Write-Host "下载 $url"
    Invoke-WebRequest -Uri $url -OutFile $archive
}

$actual = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash
if ($actual -ne $sha256) {
    Write-Host "SHA256 校验失败："
    Write-Host "  期望 $sha256"
    Write-Host "  实际 $actual"
    exit 1
}
Write-Host "SHA256 校验通过。"

# 先解压到临时目录，再把 mpv.exe 所在那一层提上来（不同版本压缩包的嵌套层数可能不同）。
$tmp = Join-Path $dl "mpv-extract"
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
& 7z x $archive "-o$tmp" -y | Out-Null

$src = (Get-ChildItem -Path $tmp -Recurse -Filter mpv.exe | Select-Object -First 1).DirectoryName
if (-not $src) {
    Write-Host "解压后找不到 mpv.exe" -ForegroundColor Red
    exit 1
}

Remove-Item -Recurse -Force $dest -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Get-ChildItem -Path $src | Move-Item -Destination $dest -Force
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue

Write-Host "完成：$dest\mpv.exe"
