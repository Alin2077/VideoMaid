use rusqlite::{params, Connection, OptionalExtension};

use crate::db::{bad, now_ms};
use crate::model::HighlightRow;

/// 高能点：某个视频的一个时间点。存在项目库里，跟着视频走（视频被删就级联删掉）。

/// 视频必须属于本项目，否则别的库里的 id 传进来就能读写。
fn ensure_video(conn: &Connection, project_id: i64, video_id: i64) -> rusqlite::Result<()> {
    let hit: i64 = conn.query_row(
        "SELECT COUNT(*) FROM videos WHERE id = ?1 AND project_id = ?2",
        params![video_id, project_id],
        |r| r.get(0),
    )?;
    if hit == 0 {
        return Err(bad("视频不存在"));
    }
    Ok(())
}

/**
 * 记一个高能点。
 *
 * `time_key = round(time_sec)`：1 秒内重复点只留一个，返回已有的那条。
 * 时间是 mpv 报上来的，不取整存储，跳转精度不受影响。
 */
pub fn add(
    conn: &Connection,
    project_id: i64,
    video_id: i64,
    time_sec: f64,
) -> rusqlite::Result<HighlightRow> {
    ensure_video(conn, project_id, video_id)?;
    // 位置来自 mpv 的 time-pos，正常不会是 NaN；真混进来也不能往库里写
    // （SQLite 会把 NaN 存成 NULL，跳转就废了）。
    if !time_sec.is_finite() {
        return Err(bad("当前播放位置无效，记不了高能点"));
    }
    let key = time_sec.round() as i64;
    let now = now_ms();
    if let Some((id, t, created)) = conn
        .query_row(
            "SELECT id, time_sec, created_at FROM highlights
             WHERE video_id = ?1 AND time_key = ?2",
            params![video_id, key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
    {
        return Ok(HighlightRow {
            id,
            video_id: video_id,
            time_sec: t,
            created_at: created,
        });
    }
    conn.execute(
        "INSERT INTO highlights (video_id, time_sec, time_key, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![video_id, time_sec, key, now],
    )?;
    Ok(HighlightRow {
        id: conn.last_insert_rowid(),
        video_id,
        time_sec,
        created_at: now,
    })
}

/// 某个视频的全部高能点，按时间升序（播放时从头看过去最自然）。
pub fn list(
    conn: &Connection,
    project_id: i64,
    video_id: i64,
) -> rusqlite::Result<Vec<HighlightRow>> {
    ensure_video(conn, project_id, video_id)?;
    let mut stmt = conn.prepare(
        "SELECT id, video_id, time_sec, created_at FROM highlights
         WHERE video_id = ?1 ORDER BY time_sec, id",
    )?;
    let rows = stmt
        .query_map(params![video_id], |r| {
            Ok(HighlightRow {
                id: r.get(0)?,
                video_id: r.get(1)?,
                time_sec: r.get(2)?,
                created_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn delete(conn: &Connection, project_id: i64, id: i64) -> rusqlite::Result<()> {
    // 走 JOIN 判定归属，避免「删到别的项目的同 id 行」。
    let n = conn.execute(
        "DELETE FROM highlights WHERE id = ?1 AND video_id IN
           (SELECT id FROM videos WHERE project_id = ?2)",
        params![id, project_id],
    )?;
    if n == 0 {
        return Err(bad("高能点不存在"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::scanner;

    struct Tmp {
        _dir: tempfile::TempDir,
        conn: Connection,
        pid: i64,
        video: i64,
    }

    fn setup() -> Tmp {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("v.mp4"), vec![0u8; 10]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();
        let video = conn
            .query_row("SELECT id FROM videos", [], |r| r.get(0))
            .unwrap();
        Tmp { _dir: base, conn, pid, video }
    }

    #[test]
    fn 记录_列出_删除() {
        let t = setup();
        let a = add(&t.conn, t.pid, t.video, 12.4).unwrap();
        let b = add(&t.conn, t.pid, t.video, 78.9).unwrap();
        assert_eq!(a.time_sec, 12.4);

        let all = list(&t.conn, t.pid, t.video).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, a.id, "按时间升序");
        assert_eq!(all[1].id, b.id);

        delete(&t.conn, t.pid, a.id).unwrap();
        let all = list(&t.conn, t.pid, t.video).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, b.id);
    }

    #[test]
    fn 一秒内重复点只记一个() {
        let t = setup();
        let a = add(&t.conn, t.pid, t.video, 30.0).unwrap();
        let b = add(&t.conn, t.pid, t.video, 30.4).unwrap();
        assert_eq!(a.id, b.id, "1 秒内的重复应该返回同一条");
        assert_eq!(list(&t.conn, t.pid, t.video).unwrap().len(), 1);
        // 超过 1 秒就是新的一点
        let c = add(&t.conn, t.pid, t.video, 31.2).unwrap();
        assert_ne!(c.id, a.id);
    }

    #[test]
    fn 项目之间互相看不见() {
        let t = setup();
        add(&t.conn, t.pid, t.video, 5.0).unwrap();
        // 别的项目的 id（这里用一个不可能存在的 project_id）读不到任何东西
        assert!(list(&t.conn, t.pid + 1000, t.video).is_err());
        assert!(delete(&t.conn, t.pid + 1000, 1).is_err());
    }
}
