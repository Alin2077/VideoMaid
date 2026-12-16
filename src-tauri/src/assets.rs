//! 外部资产：whisper 转写器、Python 翻译运行时、以及按需下载的模型。
//!
//! 二进制随应用打包（mpv / whisper / python），模型太大（几百 MB）改为首次生成时
//! 下载到应用数据目录，并优先走 hf-mirror（国内直连 HuggingFace 常超时）。

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tauri::{AppHandle, Manager};

/// 按顺序解析可执行文件：环境变量 -> 打包资源目录 -> 开发期 .tools。
fn resolve(app: &AppHandle, env_key: &str, res_rel: &str, dev_rel: &str) -> Option<PathBuf> {
    if let Ok(p) = std::env::var(env_key) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(dir) = app.path().resource_dir() {
        let p = dir.join(res_rel);
        if p.is_file() {
            return Some(p);
        }
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dev_rel);
    if dev.is_file() {
        return Some(dev);
    }
    None
}

pub fn whisper_cli(app: &AppHandle) -> Result<PathBuf, String> {
    resolve(app, "VIDEOMAG_WHISPER", "whisper/whisper-cli.exe", "../.tools/whisper/whisper-cli.exe")
        .ok_or_else(|| "找不到 whisper-cli.exe（应随应用打包在 whisper/ 目录下）".to_string())
}

// —— CUDA 版 whisper（NVIDIA 显卡加速）——
//
// CUDA 运行库解压后约 1.25GB，打进安装包不现实，改为「首次生成时下载到应用数据目录」。
// 没有 N 卡时回退到打包的 CPU 版。实测长视频约 5 倍速。

const WHISPER_CUDA_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip";
const WHISPER_CUDA_SHA256: &str =
    "34f872ce724ca1ff0a4afca481853e5ee74250f8cb22153e499f953562846039";

// 资产状态缓存：`nvidia-smi` / `python --version` 这些外部进程很耗时，
// 不能每次点开视频详情都跑一遍（会卡界面）。这里算一次缓存，下载/装好组件后再失效。
static NVIDIA_CACHE: OnceLock<bool> = OnceLock::new();
static STATUS_CACHE: OnceLock<Mutex<Option<AssetStatus>>> = OnceLock::new();

fn status_cache() -> &'static Mutex<Option<AssetStatus>> {
    STATUS_CACHE.get_or_init(|| Mutex::new(None))
}

/// 组件装好/删除后调用，让下次 status() 重新计算。
pub fn invalidate_status() {
    *status_cache().lock().unwrap() = None;
}

pub fn has_nvidia_gpu() -> bool {
    *NVIDIA_CACHE.get_or_init(|| {
        crate::command("nvidia-smi")
            .arg("-L")
            .output()
            .map(|o| o.status.success() && !o.stdout.is_empty())
            .unwrap_or(false)
    })
}

fn whisper_cuda_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join("whisper-cuda"))
}

pub fn is_whisper_cuda_ready(app: &AppHandle) -> bool {
    whisper_cuda_dir(app)
        .map(|d| d.join("whisper-cli.exe").is_file())
        .unwrap_or(false)
}

fn sha256_file(path: &std::path::Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    loop {
        use std::io::Read;
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 下载并解压 CUDA 版 whisper。进度 0-100。
pub fn ensure_whisper_cuda(
    app: &AppHandle,
    proxy: Option<&str>,
    mut on_progress: impl FnMut(u32),
) -> Result<(), String> {
    let dir = whisper_cuda_dir(app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let data = app_data_dir(app)?;
    let zip_path = data.join("whisper-cuda.zip");
    let client = http_client(proxy)?;
    if !zip_path.is_file()
        || sha256_file(&zip_path).ok().as_deref() != Some(WHISPER_CUDA_SHA256)
    {
        let urls = [WHISPER_CUDA_URL];
        download_file(&client, &zip_path, &urls, |p| on_progress(p))?;
    }
    if sha256_file(&zip_path)? != WHISPER_CUDA_SHA256 {
        let _ = std::fs::remove_file(&zip_path);
        return Err("GPU 加速组件校验失败（SHA256 不符）".into());
    }
    let tmp = data.join("_whisper_cuda_ext");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let out = crate::command("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg("Expand-Archive")
        .arg("-LiteralPath")
        .arg(&zip_path)
        .arg("-DestinationPath")
        .arg(&tmp)
        .arg("-Force")
        .output()
        .map_err(|e| format!("解压 GPU 组件失败：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "解压 GPU 组件失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let release = tmp.join("Release");
    let mut copied = 0usize;
    for entry in std::fs::read_dir(&release).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        let keep = name == "whisper-cli.exe"
            || name == "whisper.dll"
            || name == "ggml.dll"
            || name == "ggml-base.dll"
            || name == "ggml-cuda.dll"
            || name == "cudart64_12.dll"
            || name == "cublas64_12.dll"
            || name == "cublasLt64_12.dll"
            || name == "nvblas64_12.dll"
            || name == "nvrtc64_120_0.dll"
            || name == "nvrtc-builtins64_124.dll"
            || name.starts_with("ggml-cpu-");
        if keep {
            std::fs::copy(entry.path(), dir.join(&name)).map_err(|e| e.to_string())?;
            copied += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_file(&zip_path);
    if copied == 0 {
        return Err("解压后没找到 whisper-cli.exe".into());
    }
    invalidate_status();
    on_progress(100);
    Ok(())
}

/// 选择 whisper：有 N 卡就用 CUDA 版（没有就下载），否则用打包的 CPU 版。
pub fn ensure_whisper(
    app: &AppHandle,
    proxy: Option<&str>,
    on_progress: impl FnMut(u32),
) -> Result<PathBuf, String> {
    if has_nvidia_gpu() {
        if is_whisper_cuda_ready(app) {
            return Ok(whisper_cuda_dir(app)?.join("whisper-cli.exe"));
        }
        ensure_whisper_cuda(app, proxy, on_progress)?;
        return Ok(whisper_cuda_dir(app)?.join("whisper-cli.exe"));
    }
    whisper_cli(app)
}

pub fn python_exe(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(p) = resolve(
        app,
        "VIDEOMAG_PYTHON",
        "python/python.exe",
        "../.tools/python/Scripts/python.exe",
    ) {
        return Ok(p);
    }
    // 开发期兜底：直接用系统 PATH 上的 python（发布版应由打包的 python 命中）。
    for name in ["python.exe", "python3.exe", "py.exe"] {
        if let Some(p) = which(name) {
            return Ok(p);
        }
    }
    Err("找不到 Python（翻译需要，应随应用打包在 python/ 目录下）".to_string())
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

pub fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app_data_dir(app)?.join("models");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn subtitles_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app_data_dir(app)?.join("subtitles");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn subtitle_export_path(app: &AppHandle, video_id: i64) -> Result<PathBuf, String> {
    Ok(subtitles_dir(app)?.join(format!("{video_id}.ass")))
}

pub fn asr_model_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(models_dir(app)?.join("ggml-small.bin"))
}

pub fn translate_model_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(models_dir(app)?.join("opus-mt-ja-zh-ct2"))
}

/// 一个模型文件：目标相对路径 + 候选下载 URL（第一个失败换下一个）。
struct ModelFile {
    rel: String,
    urls: Vec<String>,
}

const HF_MIRROR: &str = "https://hf-mirror.com";

fn asr_files() -> Vec<ModelFile> {
    vec![ModelFile {
        rel: "ggml-small.bin".into(),
        urls: vec![
            format!("{HF_MIRROR}/ggerganov/whisper.cpp/resolve/main/ggml-small.bin"),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin".into(),
        ],
    }]
}

fn translate_files() -> Vec<ModelFile> {
    const REPO: &str = "guxiangzhuier/opus-mt-ja-zh-jav-ct2-int8";
    ["config.json", "model.bin", "source.spm", "target.spm", "shared_vocabulary.json"]
        .iter()
        .map(|n| ModelFile {
            rel: (*n).into(),
            urls: vec![
                format!("{HF_MIRROR}/{REPO}/resolve/main/{n}"),
                format!("https://huggingface.co/{REPO}/resolve/main/{n}"),
            ],
        })
        .collect()
}

fn http_client(proxy: Option<&str>) -> Result<reqwest::blocking::Client, String> {
    let mut b = reqwest::blocking::Client::builder().timeout(Duration::from_secs(30));
    if let Some(p) = proxy {
        if !p.is_empty() {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?);
        }
    }
    b.build().map_err(|e| e.to_string())
}

/// 下载一个文件，返回是否真的下载了（已存在则跳过）。进度通过 `on_progress` 回报（0-100）。
fn download_file(
    client: &reqwest::blocking::Client,
    dest: &std::path::Path,
    urls: &[&str],
    mut on_progress: impl FnMut(u32),
) -> Result<(), String> {
    if dest.is_file() {
        on_progress(100);
        return Ok(());
    }
    let tmp = dest.with_extension("part");
    let mut last_err = String::from("没有可用的下载地址");
    for url in urls {
        let resp = match client.get(*url).send() {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        if !resp.status().is_success() {
            last_err = format!("HTTP {}", resp.status());
            continue;
        }
        let total = resp.content_length().unwrap_or(0);
        let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut downloaded: u64 = 0;
        let mut buf = [0u8; 64 * 1024];
        let mut reader = std::io::BufReader::new(resp);
        loop {
            use std::io::Read;
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            downloaded += n as u64;
            if total > 0 {
                on_progress(((downloaded * 100) / total) as u32);
            }
        }
        drop(file);
        std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
        on_progress(100);
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    Err(last_err)
}

/// 确保某个模型的所有文件都在。`on_progress(kind, percent)` 回报整体进度。
pub fn ensure_model(
    app: &AppHandle,
    proxy: Option<&str>,
    kind: &str,
    mut on_progress: impl FnMut(u32),
) -> Result<(), String> {
    let (dir, files): (PathBuf, Vec<ModelFile>) = match kind {
        "asr" => (models_dir(app)?, asr_files()),
        "translate" => (translate_model_dir(app)?, translate_files()),
        _ => return Err(format!("未知模型：{kind}")),
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let client = http_client(proxy)?;
    let n = files.len().max(1) as u32;
    for (i, f) in files.iter().enumerate() {
        let dest = dir.join(&f.rel);
        let base = (i as u32) * 100 / n;
        let span = 100 / n;
        let urls: Vec<&str> = f.urls.iter().map(|s| s.as_str()).collect();
        download_file(&client, &dest, &urls, |p| {
            on_progress(base + p * span / 100);
        })?;
    }
    let _ = app;
    invalidate_status();
    Ok(())
}

/// 供 UI 查询当前资产是否就绪（模型可能还没下载）。
#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AssetStatus {
    pub whisper: bool,
    pub python: bool,
    pub asr_model: bool,
    pub translate_model: bool,
    pub nvidia: bool,
    pub cuda_ready: bool,
    pub asr_model_path: String,
    pub translate_model_path: String,
}

/// 计算资产状态（会跑 nvidia-smi 等外部进程，比较慢）。只在这里调用，结果由 status() 缓存。
fn compute_status(app: &AppHandle) -> AssetStatus {
    let asr = asr_model_path(app).unwrap_or_default();
    let tr = translate_model_dir(app).unwrap_or_default();
    let nvidia = has_nvidia_gpu();
    AssetStatus {
        whisper: whisper_cli(app).is_ok() || (nvidia && is_whisper_cuda_ready(app)),
        python: python_exe(app).is_ok(),
        asr_model: asr.is_file(),
        translate_model: tr.join("model.bin").is_file(),
        nvidia,
        cuda_ready: is_whisper_cuda_ready(app),
        asr_model_path: asr.to_string_lossy().to_string(),
        translate_model_path: tr.to_string_lossy().to_string(),
    }
}

/// 供 UI 查询：优先返回缓存，避免每次点开视频详情都去跑外部进程。
pub fn status(app: &AppHandle) -> AssetStatus {
    let cache = status_cache();
    if let Some(s) = cache.lock().unwrap().clone() {
        return s;
    }
    let s = compute_status(app);
    *cache.lock().unwrap() = Some(s.clone());
    s
}

/// 读取系统代理（借 Windows .WinINET），下载模型时用。
pub fn system_proxy() -> Option<String> {
    crate::windows_system_proxy()
}
