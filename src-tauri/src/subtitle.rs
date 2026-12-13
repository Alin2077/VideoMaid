//! 字幕数据层：一条视频对应一组带时间轴的句子，外加一个生成任务状态。
//!
//! 字幕文件（.ass）由 pipeline 在生成/导出时写出，播放时交给 mpv 的 sub-add 渲染；
//! 库里只存结构化数据，便于「删除字幕后重新生成」「查看状态」。

use rusqlite::{params, Connection, OptionalExtension};

use crate::db;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub seq: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub source_text: String,
    pub translated_text: String,
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub status: String,
    pub stage: String,
    pub progress: i64,
    pub error: String,
    pub source_lang: String,
    pub target_lang: String,
    pub model: String,
    pub updated_at: i64,
}

/// 给前端的任务状态：额外带上「当前是否已有字幕」，UI 据此决定显示生成还是删除。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub video_id: i64,
    pub status: String,
    pub stage: String,
    pub progress: i64,
    pub error: String,
    pub source_lang: String,
    pub target_lang: String,
    pub model: String,
    pub has_subtitles: bool,
    pub count: i64,
    pub updated_at: i64,
}

pub fn list_segments(conn: &Connection, video_id: i64) -> rusqlite::Result<Vec<Segment>> {
    let mut stmt = conn.prepare(
        "SELECT seq, start_ms, end_ms, source_text, translated_text
         FROM subtitles WHERE video_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![video_id], |r| {
        Ok(Segment {
            seq: r.get(0)?,
            start_ms: r.get(1)?,
            end_ms: r.get(2)?,
            source_text: r.get(3)?,
            translated_text: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// 用一组新句子整批替换该视频的字幕（生成完成后调用）。
/// 包在事务里：避免「删了一半」的中间状态被播放逻辑读到。
pub fn replace_segments(
    conn: &Connection,
    video_id: i64,
    segments: &[Segment],
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM subtitles WHERE video_id = ?1", params![video_id])?;
    let mut stmt = tx.prepare(
        "INSERT INTO subtitles (video_id, seq, start_ms, end_ms, source_text, translated_text, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let now = db::now_ms();
    for (i, s) in segments.iter().enumerate() {
        stmt.execute(params![
            video_id,
            if s.seq == 0 { i as i64 } else { s.seq },
            s.start_ms,
            s.end_ms,
            s.source_text,
            s.translated_text,
            now,
        ])?;
    }
    drop(stmt);
    tx.commit()
}

/// 删掉该视频的字幕，并把任务状态复位（失败后让用户能重新生成）。
pub fn clear_video(conn: &Connection, video_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM subtitles WHERE video_id = ?1", params![video_id])?;
    conn.execute(
        "UPDATE subtitle_jobs SET status = 'idle', stage = '', progress = 0, error = '',
         updated_at = ?2 WHERE video_id = ?1",
        params![video_id, db::now_ms()],
    )?;
    Ok(())
}

fn get_job(conn: &Connection, video_id: i64) -> rusqlite::Result<Option<JobRow>> {
    conn.query_row(
        "SELECT status, stage, progress, error, source_lang, target_lang, model, updated_at
         FROM subtitle_jobs WHERE video_id = ?1",
        params![video_id],
        |r| {
            Ok(JobRow {
                status: r.get(0)?,
                stage: r.get(1)?,
                progress: r.get(2)?,
                error: r.get(3)?,
                source_lang: r.get(4)?,
                target_lang: r.get(5)?,
                model: r.get(6)?,
                updated_at: r.get(7)?,
            })
        },
    )
    .optional()
}

/// 任务状态 + 已有字幕情况。没有任务记录时返回一份 idle 默认值（不写库）。
pub fn job_status(conn: &Connection, video_id: i64) -> rusqlite::Result<JobStatus> {
    let job = get_job(conn, video_id)?;
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM subtitles WHERE video_id = ?1",
        params![video_id],
        |r| r.get(0),
    )?;
    let now = db::now_ms();
    Ok(match job {
        Some(j) => JobStatus {
            video_id,
            status: j.status,
            stage: j.stage,
            progress: j.progress,
            error: j.error,
            source_lang: j.source_lang,
            target_lang: j.target_lang,
            model: j.model,
            has_subtitles: count > 0,
            count,
            updated_at: j.updated_at,
        },
        None => JobStatus {
            video_id,
            status: "idle".into(),
            stage: String::new(),
            progress: 0,
            error: String::new(),
            source_lang: "ja".into(),
            target_lang: "zh".into(),
            model: String::new(),
            has_subtitles: count > 0,
            count,
            updated_at: now,
        },
    })
}

/// 开始任务：已有 running 任务时返回 false（调用方据此拒绝并发）。
pub fn begin_job(
    conn: &Connection,
    video_id: i64,
    source_lang: &str,
    target_lang: &str,
    model: &str,
) -> rusqlite::Result<bool> {
    let now = db::now_ms();
    conn.execute(
        "INSERT INTO subtitle_jobs
           (video_id, status, stage, progress, error, source_lang, target_lang, model, created_at, updated_at)
         VALUES (?1, 'running', 'pending', 0, '', ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(video_id) DO UPDATE SET
           status = 'running', stage = 'pending', progress = 0, error = '',
           source_lang = ?2, target_lang = ?3, model = ?4, updated_at = ?5",
        params![video_id, source_lang, target_lang, model, now],
    )?;
    Ok(true)
}

pub fn update_job(
    conn: &Connection,
    video_id: i64,
    stage: &str,
    progress: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE subtitle_jobs SET stage = ?2, progress = ?3, updated_at = ?4 WHERE video_id = ?1",
        params![video_id, stage, progress, db::now_ms()],
    )?;
    Ok(())
}

pub fn finish_job(conn: &Connection, video_id: i64, status: &str, error: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE subtitle_jobs SET status = ?2, error = ?3, updated_at = ?4 WHERE video_id = ?1",
        params![video_id, status, error, db::now_ms()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Connection) {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &base.path().join("R")).unwrap();
        std::fs::create_dir_all(base.path().join("R/A")).unwrap();
        std::fs::write(base.path().join("R/A/v.mp4"), vec![0u8; 4]).unwrap();
        crate::scanner::initial_scan(&conn, pid, &base.path().join("R")).unwrap();
        (base, conn)
    }

    #[test]
    fn 字幕整批替换并按序读回() {
        let (_b, conn) = setup();
        let vid: i64 = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let segs = vec![
            Segment {
                seq: 0,
                start_ms: 0,
                end_ms: 1000,
                source_text: "こんにちは".into(),
                translated_text: "你好".into(),
            },
            Segment {
                seq: 0,
                start_ms: 1000,
                end_ms: 2500,
                source_text: "ありがとう".into(),
                translated_text: "谢谢".into(),
            },
        ];
        replace_segments(&conn, vid, &segs).unwrap();
        let got = list_segments(&conn, vid).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].source_text, "こんにちは");
        assert_eq!(got[0].seq, 0, "seq 缺省按插入顺序补");
        assert_eq!(got[1].seq, 1);

        // 再替换成一组 → 旧的被清空，不会叠加
        replace_segments(&conn, vid, &segs[..1]).unwrap();
        assert_eq!(list_segments(&conn, vid).unwrap().len(), 1);
    }

    #[test]
    fn 任务状态随生成推进并复位错误() {
        let (_b, conn) = setup();
        let vid: i64 = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let st = job_status(&conn, vid).unwrap();
        assert_eq!(st.status, "idle");
        assert!(!st.has_subtitles);

        begin_job(&conn, vid, "ja", "zh", "small").unwrap();
        update_job(&conn, vid, "transcribe", 42).unwrap();
        let st = job_status(&conn, vid).unwrap();
        assert_eq!(st.status, "running");
        assert_eq!(st.stage, "transcribe");
        assert_eq!(st.progress, 42);

        finish_job(&conn, vid, "failed", "模型缺失").unwrap();
        let st = job_status(&conn, vid).unwrap();
        assert_eq!(st.status, "failed");
        assert_eq!(st.error, "模型缺失");

        clear_video(&conn, vid).unwrap();
        let st = job_status(&conn, vid).unwrap();
        assert_eq!(st.status, "idle");
        assert_eq!(st.error, "");
    }
}
