//! 外部资产：whisper 转写器、Python 翻译运行时、以及按需下载的模型。
//!
//! 二进制随应用打包（mpv / whisper / python），模型太大（几百 MB）改为首次生成时
//! 下载到应用数据目录，并优先走 hf-mirror（国内直连 HuggingFace 常超时）。

use std::io::Write;
use std::path::PathBuf;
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
    Ok(())
}

/// 供 UI 查询当前资产是否就绪（模型可能还没下载）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetStatus {
    pub whisper: bool,
    pub python: bool,
    pub asr_model: bool,
    pub translate_model: bool,
    pub asr_model_path: String,
    pub translate_model_path: String,
}

pub fn status(app: &AppHandle) -> AssetStatus {
    let asr = asr_model_path(app).unwrap_or_default();
    let tr = translate_model_dir(app).unwrap_or_default();
    AssetStatus {
        whisper: whisper_cli(app).is_ok(),
        python: python_exe(app).is_ok(),
        asr_model: asr.is_file(),
        translate_model: tr.join("model.bin").is_file(),
        asr_model_path: asr.to_string_lossy().to_string(),
        translate_model_path: tr.to_string_lossy().to_string(),
    }
}

/// 读取系统代理（借 Windows .WinINET），下载模型时用。
pub fn system_proxy() -> Option<String> {
    crate::windows_system_proxy()
}
