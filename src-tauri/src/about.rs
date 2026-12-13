//! 「关于 / 详情」页的数据：把应用、系统、数据库、字幕组件、资产状态汇成一份可复制的清单。
//! 目的：用户（以及反馈问题时）能快速了解当前软件装了哪些东西、什么版本。

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::{assets, db, mpv::mpv_path};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfo {
    pub app_name: String,
    pub app_version: String,
    pub tauri_version: String,
    pub os_name: String,
    pub os_version: String,
    pub arch: String,
    pub cpu: String,
    pub memory: String,
    pub gpus: Vec<String>,
    pub schema_version: i64,
    pub project_db: String,
    pub index_db: String,
    pub log_path: String,
    pub videos: Option<i64>,
    pub folders: Option<i64>,
    pub asr_engine: String,
    pub asr_model: String,
    pub translate_engine: String,
    pub translate_model: String,
    pub python: String,
    pub mpv: String,
    pub subtitle_ready: bool,
    pub cuda_ready: bool,
    pub repo: String,
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 一次性向 PowerShell 要：系统、CPU、内存、显卡。失败就留空，不影响其它信息。
#[cfg(windows)]
fn system_info() -> (String, String, String, String, Vec<String>) {
    let script = "Get-CimInstance Win32_OperatingSystem | ForEach-Object { \"OS=$($_.Caption) $($_.Version)\" }; \
                   \"CPU=\" + (Get-CimInstance Win32_Processor | Select-Object -First 1).Name; \
                   \"MEM=\" + [math]::Round((Get-CimInstance Win32_OperatingSystem).TotalVisibleMemorySize/1MB,1) + \" GB\"; \
                   \"GPU=\" + ((Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }) -join ' ;; ')";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    let mut os = String::new();
    let mut cpu = String::new();
    let mut mem = String::new();
    let mut gpus = Vec::new();
    for line in out.lines() {
        if let Some(v) = line.strip_prefix("OS=") {
            // Caption 与 Version 之间用最后一个空格切：Caption 可能含空格
            os = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("CPU=") {
            cpu = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("MEM=") {
            mem = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("GPU=") {
            gpus = v.split(";;").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
    }
    let (name, version) = match os.rsplit_once(' ') {
        Some((n, v)) => (n.to_string(), v.to_string()),
        None => (os.clone(), String::new()),
    };
    (name, version, cpu, mem, gpus)
}

#[cfg(not(windows))]
fn system_info() -> (String, String, String, String, Vec<String>) {
    (
        std::env::consts::OS.to_string(),
        String::new(),
        String::new(),
        String::new(),
        Vec::new(),
    )
}

pub fn collect(app: &AppHandle, state: &State<'_, crate::AppState>) -> Result<AboutInfo, String> {
    let cfg = app.config();
    let app_name = cfg.product_name.clone().unwrap_or_else(|| "videoMag".to_string());
    let app_version = cfg.version.clone().unwrap_or_default();

    let (os_name, os_version, cpu, memory, gpus) = system_info();
    let arch = std::env::consts::ARCH.to_string();

    let root = crate::require_root(state).ok();
    let project_db = root
        .as_ref()
        .map(|r| crate::project_db_path(r).to_string_lossy().to_string())
        .unwrap_or_else(|| "未打开项目".to_string());
    let index_db = crate::index_db_path(app)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let log_path = app
        .path()
        .app_data_dir()
        .map(|d| d.join("logs").join("videomag.log").to_string_lossy().to_string())
        .unwrap_or_default();

    // 打开项目时顺手统计一下数量，让「详情」更有用。
    let (mut videos, mut folders) = (None, None);
    if let Some(root) = &root {
        if let Ok(conn) = db::open_project_db(crate::project_db_path(root)) {
            videos = conn
                .query_row("SELECT COUNT(*) FROM videos", [], |r| r.get::<_, i64>(0))
                .ok();
            folders = conn
                .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get::<_, i64>(0))
                .ok();
        }
    }

    let asr_model = assets::asr_model_path(app).unwrap_or_default();
    let tr_model = assets::translate_model_dir(app).unwrap_or_default();
    let python = assets::python_exe(app).ok();

    let asr_engine = if assets::is_whisper_cuda_ready(app) {
        "whisper.cpp（CUDA 加速）"
    } else {
        "whisper.cpp（CPU）"
    }
    .to_string();

    let python_version = python
        .as_ref()
        .and_then(|p| run(&p.to_string_lossy(), &["--version"]))
        .map(|s| s.replace("Python", "").trim().to_string())
        .unwrap_or_else(|| "未安装".to_string());

    let translate_engine = python
        .as_ref()
        .and_then(|p| {
            run(
                &p.to_string_lossy(),
                &["-c", "import ctranslate2; print(ctranslate2.__version__)"],
            )
        })
        .map(|s| format!("CTranslate2 {s}"))
        .unwrap_or_else(|| "未安装".to_string());

    let mpv = mpv_path(app)
        .ok()
        .and_then(|p| run(&p.to_string_lossy(), &["--version"]))
        .map(|s| first_line(&s))
        .unwrap_or_else(|| "未安装".to_string());

    Ok(AboutInfo {
        app_name,
        app_version,
        tauri_version: tauri::VERSION.to_string(),
        os_name,
        os_version,
        arch,
        cpu,
        memory,
        gpus,
        schema_version: db::SCHEMA_VERSION,
        project_db,
        index_db,
        log_path,
        videos,
        folders,
        asr_engine,
        asr_model: asr_model.to_string_lossy().to_string(),
        translate_engine,
        translate_model: tr_model.to_string_lossy().to_string(),
        python: python_version,
        mpv,
        subtitle_ready: assets::status(app).whisper && python.is_some(),
        cuda_ready: assets::is_whisper_cuda_ready(app),
        repo: "https://github.com/Alin2077/VideoMaid".to_string(),
    })
}

/// 给前端拼一份「一键复制」的纯文本。
pub fn as_text(info: &AboutInfo) -> String {
    let mut s = String::new();
    s.push_str(&format!("应用：{} v{}\n", info.app_name, info.app_version));
    s.push_str(&format!("Tauri：{}\n", info.tauri_version));
    s.push_str(&format!(
        "系统：{} {}（{}）\n",
        info.os_name, info.os_version, info.arch
    ));
    s.push_str(&format!("CPU：{}\n", info.cpu));
    if !info.memory.is_empty() {
        s.push_str(&format!("内存：{}\n", info.memory));
    }
    if !info.gpus.is_empty() {
        s.push_str(&format!("显卡：{}\n", info.gpus.join("；")));
    }
    s.push_str(&format!("数据库版本：{}\n", info.schema_version));
    if let (Some(v), Some(f)) = (info.videos, info.folders) {
        s.push_str(&format!("项目：{} 个视频 / {} 个文件夹\n", v, f));
    }
    s.push_str(&format!("项目库：{}\n", info.project_db));
    s.push_str(&format!("索引库：{}\n", info.index_db));
    s.push_str(&format!("日志：{}\n", info.log_path));
    s.push_str(&format!("字幕转写：{}，模型 {}\n", info.asr_engine, info.asr_model));
    s.push_str(&format!("字幕翻译：{}，模型 {}\n", info.translate_engine, info.translate_model));
    s.push_str(&format!("Python：{}\n", info.python));
    s.push_str(&format!("mpv：{}\n", info.mpv));
    s.push_str(&format!("仓库：{}\n", info.repo));
    s
}
