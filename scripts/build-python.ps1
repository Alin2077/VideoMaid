# 构建可重定位的 Python 运行时（含翻译需要的 CTranslate2 + SentencePiece）。
#
# 为什么不用 venv：venv 的 pyvenv.cfg 写死了构建机的解释器路径，打包到用户机器上会失效。
# python-build-standalone 的 install_only 是完整且可重定位的，直接整目录随应用分发。
$ErrorActionPreference = "Stop"

$release = "20261211"
$version = "3.12.16"
$asset = "cpython-$version+$release-x86_64-pc-windows-msvc-install_only.tar.gz"
$url = "https://github.com/astral-sh/python-build-standalone/releases/download/$release/$asset"
$sha256 = "f9dad5bbd14035202bf9598e2032ac15d3036b6ab3e1acaaa13d3f9986168b82"

$dst = ".tools/python"
$tar = ".tools/_py.tar.gz"
$ext = ".tools/_py_ext"

Remove-Item -Recurse -Force $dst, $ext -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $ext | Out-Null

# 已有正确压缩包就复用（网络抖动时不用每次重下 45MB）。
$needDownload = $true
if (Test-Path $tar) {
    if ((Get-FileHash -Algorithm SHA256 $tar).Hash.ToLower() -eq $sha256) {
        $needDownload = $false
    }
}
if ($needDownload) {
    Invoke-WebRequest -Uri $url -OutFile $tar
}
$got = (Get-FileHash -Algorithm SHA256 $tar).Hash.ToLower()
if ($got -ne $sha256) {
    throw "Python 压缩包 SHA256 不符：$got"
}

tar -xzf $tar -C $ext
Move-Item (Join-Path $ext "python") $dst
Remove-Item -Recurse -Force $ext, $tar -ErrorAction SilentlyContinue

& "$dst/python.exe" -m pip install --no-warn-script-location "ctranslate2==4.9.3" "sentencepiece==0.2.3"

# 精简：这些对「跑翻译脚本」没有用，能省近 60MB。
# 注意：Windows PowerShell 5.1 不支持把 @(...) 直接当 Remove-Item 的参数，要显式 -Path 或循环。
$prune = @(
    "$dst/include", "$dst/libs", "$dst/Scripts", "$dst/tcl",
    "$dst/Lib/test", "$dst/Lib/idlelib", "$dst/Lib/tkinter",
    "$dst/Lib/lib2to3", "$dst/Lib/ensurepip", "$dst/Lib/pydoc_data",
    "$dst/Lib/site-packages/pip", "$dst/Lib/site-packages/setuptools",
    "$dst/Lib/site-packages/wheel", "$dst/Lib/site-packages/pkg_resources"
)
foreach ($p in $prune) {
    Remove-Item -Recurse -Force -Path $p -ErrorAction SilentlyContinue
}
Remove-Item -Force -Path "$dst/*.pdb" -ErrorAction SilentlyContinue

Write-Host "python 就绪：$dst"
