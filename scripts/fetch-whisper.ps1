# 下载 whisper.cpp 的 Windows x64 构建，只取运行所需的几个文件（约 3.4MB）。
# 与 fetch-mpv.ps1 同一套约定：固定 release、校验 SHA256、解压到 .tools/。
$ErrorActionPreference = "Stop"

$tag = "b5907"
$url = "https://github.com/ggml-org/whisper.cpp/releases/download/$tag/whisper-bin-x64.zip"
$sha256 = "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b"

$dst = ".tools/whisper"
$zip = ".tools/_whisper.zip"
$ext = ".tools/_whisper_ext"

Remove-Item -Recurse -Force $dst, $ext -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $dst | Out-Null

Invoke-WebRequest -Uri $url -OutFile $zip
$got = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
if ($got -ne $sha256) {
    throw "whisper 压缩包 SHA256 不符：$got"
}

Expand-Archive -Path $zip -DestinationPath $ext -Force
$cli = Get-ChildItem -Path $ext -Recurse -Filter whisper-cli.exe | Select-Object -First 1
if (-not $cli) { throw "压缩包里找不到 whisper-cli.exe" }
$dir = $cli.DirectoryName
foreach ($f in @("whisper-cli.exe", "whisper.dll", "ggml.dll", "ggml-base.dll", "ggml-cpu-x64.dll")) {
    Copy-Item (Join-Path $dir $f) -Destination $dst
}

Remove-Item -Recurse -Force $ext, $zip -ErrorAction SilentlyContinue
Write-Host "whisper 就绪：$dst"
