//! 字幕生成流水线：mpv 提取音频 → whisper 转写 → 本地模型翻译 → 写库 + 导出 .ass。
//!
//! 全程在后台线程跑（转写可能要几分钟），通过 `subtitle-progress` 事件回报阶段与进度，
//! 任务状态同时落 `subtitle_jobs` 表，前端刷新/重启后仍能看到「生成中/完成/失败」。

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::params;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use crate::assets;
use crate::db;
use crate::mpv::mpv_path;
use crate::subtitle::{self, Segment};

const TRANSLATE_SCRIPT: &str = include_str!("translate_ct2.py");

struct Reporter {
    video_id: i64,
}

impl Reporter {
    fn emit(&self, app: &AppHandle, stage: &str, progress: u32, message: &str) {
        let _ = app.emit(
            "subtitle-progress",
            json!({
                "videoId": self.video_id,
                "stage": stage,
                "progress": progress,
                "message": message,
            }),
        );
    }
}

/// 在后台线程启动生成。调用方（命令）立刻返回，进度走事件。
pub fn spawn(
    app: AppHandle,
    video_id: i64,
    source_lang: String,
    target_lang: String,
    force_cpu: bool,
) {
    std::thread::spawn(move || {
        if let Err(e) = run(&app, video_id, &source_lang, &target_lang, force_cpu) {
            mark_failed(&app, video_id, &e);
        }
    });
}

fn mark_failed(app: &AppHandle, video_id: i64, e: &str) {
    if let Some(state) = app.try_state::<crate::AppState>() {
        if let Ok(root) = crate::require_root(&state) {
            if let Ok(conn) = db::open_project_db(crate::project_db_path(&root)) {
                let _ = subtitle::finish_job(&conn, video_id, "failed", e);
            }
        }
    }
    let _ = app.emit(
        "subtitle-progress",
        json!({
            "videoId": video_id, "stage": "failed", "progress": 0, "message": e
        }),
    );
}

fn run(
    app: &AppHandle,
    video_id: i64,
    source_lang: &str,
    target_lang: &str,
    force_cpu: bool,
) -> Result<(), String> {
    let state = app.state::<crate::AppState>();
    let root = crate::require_root(&state)?;
    let conn = db::open_project_db(crate::project_db_path(&root)).map_err(|e| e.to_string())?;
    let rep = Reporter { video_id };

    let (path, duration_sec): (String, Option<f64>) = conn
        .query_row(
            "SELECT path, duration_sec FROM videos WHERE id = ?1",
            params![video_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| "找不到这个视频".to_string())?;
    let video_path = PathBuf::from(&path);
    if !video_path.is_file() {
        return Err("视频文件不存在".into());
    }

    let need_translate = target_lang != source_lang && !target_lang.is_empty();
    subtitle::begin_job(&conn, video_id, source_lang, target_lang, "small")
        .map_err(|e| e.to_string())?;

    // —— 准备资产（模型缺才下载；有 N 卡则优先 GPU 加速）——
    rep.emit(app, "assets", 0, "准备转写器与模型…");
    subtitle::update_job(&conn, video_id, "assets", 0).map_err(|e| e.to_string())?;
    let proxy = assets::system_proxy();
    let need_cuda = !force_cpu && assets::has_nvidia_gpu() && !assets::is_whisper_cuda_ready(app);
    let whisper = if need_cuda {
        assets::ensure_whisper(app, proxy.as_deref(), |p| {
            rep.emit(app, "assets", p / 10, "下载 GPU 加速组件（约 735MB）…")
        })?
    } else {
        assets::ensure_whisper(app, proxy.as_deref(), |_| {})?
    };
    let python = assets::python_exe(app)?;
    let asr_model = assets::asr_model_path(app)?;
    let tr_model = assets::translate_model_dir(app)?;

    let base = if need_cuda { 10 } else { 0 };
    if !asr_model.is_file() {
        assets::ensure_model(app, proxy.as_deref(), "asr", |p| {
            rep.emit(app, "assets", base + p / 10, "下载转写模型…");
        })?;
    }
    if need_translate && !tr_model.join("model.bin").is_file() {
        assets::ensure_model(app, proxy.as_deref(), "translate", |p| {
            rep.emit(app, "assets", base + 10 + p / 10, "下载翻译模型…");
        })?;
    }

    let work = assets::subtitles_dir(app)?;

    // —— 提取音频（用已打包的 mpv，省掉一个 ffmpeg）——
    rep.emit(app, "extract", 30, "提取音频…");
    subtitle::update_job(&conn, video_id, "extract", 30).map_err(|e| e.to_string())?;
    let wav = work.join(format!("{video_id}.wav"));
    extract_audio(app, &video_path, &wav)?;

    // —— 转写 ——
    rep.emit(app, "transcribe", 40, "语音转写中…");
    subtitle::update_job(&conn, video_id, "transcribe", 40).map_err(|e| e.to_string())?;
    let asr_out = work.join(format!("{video_id}.asr"));
    let duration = duration_sec.unwrap_or(0.0);
    let mut segments = transcribe(
        &whisper,
        &asr_model,
        source_lang,
        &wav,
        &asr_out,
        duration,
        |pct| rep.emit(app, "transcribe", pct, "语音转写中…"),
    )?;

    // —— 翻译 ——
    if need_translate && !segments.is_empty() {
        rep.emit(app, "translate", 80, "翻译中…");
        subtitle::update_job(&conn, video_id, "translate", 80).map_err(|e| e.to_string())?;
        translate(&python, &tr_model, &work, &mut segments)?;
    }

    // —— 导出 + 落库 ——
    rep.emit(app, "export", 95, "生成字幕…");
    subtitle::update_job(&conn, video_id, "export", 95).map_err(|e| e.to_string())?;
    let ass = assets::subtitle_export_path(app, video_id)?;
    write_ass(&ass, &segments)?;
    subtitle::replace_segments(&conn, video_id, &segments).map_err(|e| e.to_string())?;

    let _ = std::fs::remove_file(&wav);
    let _ = std::fs::remove_file(asr_out.with_extension("json"));

    subtitle::finish_job(&conn, video_id, "done", "").map_err(|e| e.to_string())?;
    rep.emit(app, "done", 100, "完成");
    Ok(())
}

/// 用打包的 mpv 把音频抽成 wav。mpv 自带重采样/混音，不需要 ffmpeg。
fn extract_audio(app: &AppHandle, video: &Path, wav: &Path) -> Result<(), String> {
    let mpv = mpv_path(app)?;
    let out = Command::new(mpv)
        .arg("--no-config")
        .arg("--vo=null")
        .arg(format!("--o={}", wav.display()))
        .arg("--of=wav")
        .arg("--oac=pcm_s16le")
        .arg("--audio-channels=mono")
        .arg("--msg-level=all=error")
        .arg(video)
        .output()
        .map_err(|e| format!("启动 mpv 提取音频失败：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("提取音频失败：{}", err.trim()));
    }
    if !wav.is_file() {
        return Err("提取音频失败：没有产出音频文件".into());
    }
    Ok(())
}

/// whisper 的 `-of` 是把 `.json` **追加**在后面（`224.asr` → `224.asr.json`），
/// 不能用 `with_extension`（会替换成 `224.json`，读不到文件）。
fn whisper_json_path(out_base: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", out_base.display()))
}

/// 解析 whisper 输出行 `[00:07.000 --> 00:10.000]  文本` 的结束秒数。
fn parse_segment_end(line: &str) -> Option<f64> {
    let b = line.find("-->")?;
    let rest = &line[b + 3..];
    let end = rest.split(']').next()?.trim();
    let mut parts = end.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// 调 whisper-cli 转写，解析出带毫秒时间轴的句子。
///
/// 转写是最长的一段（长视频可能几十分钟），必须给进度：whisper 会逐行把识别出的
/// 句子打印到 stdout（实测会增量 flush），这里边读边解析时间轴换算进度。
fn transcribe(
    whisper: &Path,
    model: &Path,
    lang: &str,
    wav: &Path,
    out_base: &Path,
    duration_sec: f64,
    mut on_progress: impl FnMut(u32),
) -> Result<Vec<Segment>, String> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};

    let mut child = Command::new(whisper)
        .arg("-m")
        .arg(model)
        .arg("-l")
        .arg(lang)
        .arg("-f")
        .arg(wav)
        .arg("-oj")
        .arg("-of")
        .arg(out_base)
        // 不把上一段文字当上下文：否则开头是音乐/静音时会一路「音楽」下去
        // （实测整段 2.5 小时会全变成「(音楽)」）。关掉后每 30 秒窗口独立识别。
        .arg("-mc")
        .arg("0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 whisper 失败：{e}"))?;

    // stderr 单独排空：写满管道会卡住 whisper；失败时用它报错。
    let stderr = child.stderr.take().unwrap();
    let err_buf = Arc::new(Mutex::new(String::new()));
    let err_buf2 = err_buf.clone();
    let err_thread = std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => err_buf2
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => break,
            }
        }
    });

    let stdout = child.stdout.take().unwrap();
    let reader = BufReader::new(stdout);
    let mut last_end = 0.0f64;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if let Some(end) = parse_segment_end(&line) {
            last_end = end;
            if duration_sec > 0.0 {
                let ratio = (last_end / duration_sec).clamp(0.0, 1.0);
                on_progress(40 + (ratio * 40.0).round() as u32);
            }
        }
    }
    let status = child
        .wait()
        .map_err(|e| format!("等待 whisper 结束失败：{e}"))?;
    let _ = err_thread.join();
    if !status.success() {
        let err = err_buf.lock().unwrap().clone();
        let err: String = err.trim().chars().take(500).collect();
        return Err(format!("转写失败：{err}"));
    }
    let json_path = whisper_json_path(out_base);
    let text = std::fs::read_to_string(&json_path).map_err(|e| format!("读转写结果失败：{e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("解析转写结果失败：{e}"))?;
    let arr = value
        .get("transcription")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "转写结果里没有 transcription".to_string())?;
    let mut segs = Vec::new();
    for item in arr {
        let from = item
            .pointer("/offsets/from")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let to = item
            .pointer("/offsets/to")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let t = item
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if t.is_empty() {
            continue;
        }
        segs.push(Segment {
            seq: 0,
            start_ms: from,
            end_ms: to,
            source_text: t,
            translated_text: String::new(),
        });
    }
    if segs.is_empty() {
        return Err("没有识别到语音（可能无人声）".into());
    }
    Ok(segs)
}

/// 调打包的 Python + CTranslate2 模型逐句翻译。
fn translate(
    python: &Path,
    model_dir: &Path,
    work: &Path,
    segments: &mut [Segment],
) -> Result<(), String> {
    let script = work.join("translate_ct2.py");
    std::fs::write(&script, TRANSLATE_SCRIPT).map_err(|e| format!("写翻译脚本失败：{e}"))?;
    let input = work.join("translate_in.json");
    let output = work.join("translate_out.json");
    let texts: Vec<&str> = segments.iter().map(|s| s.source_text.as_str()).collect();
    std::fs::write(
        &input,
        serde_json::to_string(&texts).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写翻译输入失败：{e}"))?;

    let out = Command::new(python)
        .arg(&script)
        .arg("--model-dir")
        .arg(model_dir)
        .arg("--input")
        .arg(&input)
        .arg("--output")
        .arg(&output)
        .output()
        .map_err(|e| format!("启动翻译失败：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("翻译失败：{}", err.trim()));
    }
    let text = std::fs::read_to_string(&output).map_err(|e| format!("读翻译结果失败：{e}"))?;
    let translated: Vec<String> =
        serde_json::from_str(&text).map_err(|e| format!("解析翻译结果失败：{e}"))?;
    for (seg, zh) in segments.iter_mut().zip(translated.iter()) {
        seg.translated_text = zh.clone();
    }
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&output);
    Ok(())
}

fn ass_time(ms: i64) -> String {
    let ms = ms.max(0);
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1000;
    let cs = (ms % 1000) / 10;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

fn ass_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('{', "(")
        .replace('}', ")")
        .replace('\n', "\\N")
}

/// 写双语 ASS：日文一行、中文一行（没翻译时只出日文）。
pub fn write_ass(path: &Path, segments: &[Segment]) -> Result<(), String> {
    let mut out = String::new();
    out.push_str("[Script Info]\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str("PlayResX: 1280\n");
    out.push_str("PlayResY: 720\n");
    out.push_str("ScaledBorderAndShadow: yes\n");
    out.push_str("WrapStyle: 0\n\n");
    out.push_str("[V4+ Styles]\n");
    out.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    out.push_str("Style: JP,Microsoft YaHei UI,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1,2,10,10,30,1\n");
    out.push_str("Style: ZH,Microsoft YaHei UI,24,&H0000FFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1,2,10,10,8,1\n\n");
    out.push_str("[Events]\n");
    out.push_str("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    for seg in segments {
        let start = ass_time(seg.start_ms);
        let end = ass_time(seg.end_ms);
        out.push_str(&format!(
            "Dialogue: 0,{},{},JP,,0,0,0,,{}\n",
            start,
            end,
            ass_escape(&seg.source_text)
        ));
        if !seg.translated_text.is_empty() {
            out.push_str(&format!(
                "Dialogue: 0,{},{},ZH,,0,0,0,,{}\n",
                start,
                end,
                ass_escape(&seg.translated_text)
            ));
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, out).map_err(|e| format!("写字幕文件失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ass_时间格式与转义() {
        assert_eq!(ass_time(0), "0:00:00.00");
        assert_eq!(ass_time(7000), "0:00:07.00");
        assert_eq!(ass_time(3_661_234), "1:01:01.23");
        assert_eq!(ass_escape("a{b}\\c"), "a(b)\\\\c");
    }

    #[test]
    fn whisper_输出路径是追加_json() {
        assert_eq!(
            whisper_json_path(Path::new("/tmp/224.asr")),
            PathBuf::from("/tmp/224.asr.json")
        );
    }

    #[test]
    fn 解析_whisper_行的结束时间() {
        assert_eq!(
            parse_segment_end("[00:00:07.000 --> 00:00:10.500]  こんにちは"),
            Some(10.5)
        );
        assert_eq!(
            parse_segment_end("[01:02:03.250 --> 01:02:04.000]  x"),
            Some(3724.0)
        );
        assert_eq!(parse_segment_end("whisper_init: nope"), None);
    }

    #[test]
    fn 单语与双语都写出对话行() {
        let segs = vec![Segment {
            seq: 0,
            start_ms: 0,
            end_ms: 1000,
            source_text: "こんにちは".into(),
            translated_text: "你好".into(),
        }];
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.ass");
        write_ass(&p, &segs).unwrap();
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains("Dialogue: 0,0:00:00.00,0:00:01.00,JP,,0,0,0,,こんにちは"));
        assert!(s.contains("Dialogue: 0,0:00:00.00,0:00:01.00,ZH,,0,0,0,,你好"));

        let mut solo = segs.clone();
        solo[0].translated_text = String::new();
        write_ass(&p, &solo).unwrap();
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains(",JP,"));
        assert!(!s.contains(",ZH,"));
    }
}
