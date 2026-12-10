use std::path::Path;

use rusqlite::{params, Connection};

use crate::db::bad;

/// 垃圾箱的单条操作：放入 / 还原 / 彻底删除。
/// 放入垃圾箱只是给 videos.trashed_at 打时间戳，文件仍在原路径；
/// 彻底删除才是真正删掉磁盘文件 + 库记录（标签/播放记录靠外键级联清掉）。

/// 放入垃圾箱：记下 trashed_at（当前毫秒）。返回之前是否已在垃圾箱。
pub fn trash(conn: &Connection, project_id: i64, video_id: i64, now_ms: i64) -> rusqlite::Result<()> {
    let n = conn.execute(
        "UPDATE videos SET trashed_at = ?1 WHERE id = ?2 AND project_id = ?3",
        params![now_ms, video_id, project_id],
    )?;
    if n == 0 {
        return Err(bad("视频不存在"));
    }
    Ok(())
}

/// 还原：清掉 trashed_at，回到正常可见。
pub fn restore(conn: &Connection, project_id: i64, video_id: i64) -> rusqlite::Result<()> {
    let n = conn.execute(
        "UPDATE videos SET trashed_at = NULL WHERE id = ?1 AND project_id = ?2",
        params![video_id, project_id],
    )?;
    if n == 0 {
        return Err(bad("视频不存在"));
    }
    Ok(())
}

/// 彻底删除：删磁盘文件 + 库记录。返回删掉的文件路径（供日志）。
pub fn delete(conn: &Connection, project_id: i64, root: &Path, video_id: i64) -> rusqlite::Result<String> {
    let path: String = conn
        .query_row(
            "SELECT path FROM videos WHERE id = ?1 AND project_id = ?2",
            params![video_id, project_id],
            |r| r.get(0),
        )
        .map_err(|_| bad("视频不存在"))?;

    let p = Path::new(&path);
    // 和 folders::delete 一样的安全边界：库里的 path 来自自己的扫描，理应在项目根内。
    if !p.starts_with(root) {
        return Err(bad("视频不在项目目录内，拒绝删除"));
    }
    if p.exists() {
        std::fs::remove_file(p).map_err(|e| bad(format!("删除文件失败：{e}")))?;
    }
    conn.execute("DELETE FROM videos WHERE id = ?1", params![video_id])?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::scanner;

    struct Tmp {
        _dir: tempfile::TempDir,
        root: std::path::PathBuf,
        conn: Connection,
        pid: i64,
        vid: i64,
    }

    fn setup() -> Tmp {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a").join("v.mp4"), vec![0u8; 10]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();
        let vid = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0))
            .unwrap();
        Tmp { _dir: base, root, conn, pid, vid }
    }

    fn trashed_at(conn: &Connection, vid: i64) -> Option<i64> {
        conn.query_row(
            "SELECT trashed_at FROM videos WHERE id = ?1",
            params![vid],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn 放入垃圾箱打时间戳_文件仍在() {
        let t = setup();
        let now = 1_700_000_000_000i64;
        trash(&t.conn, t.pid, t.vid, now).unwrap();
        assert_eq!(trashed_at(&t.conn, t.vid), Some(now));
        assert!(t.root.join("a").join("v.mp4").exists(), "文件还在原路径");
    }

    #[test]
    fn 还原清除时间戳() {
        let t = setup();
        trash(&t.conn, t.pid, t.vid, 1).unwrap();
        restore(&t.conn, t.pid, t.vid).unwrap();
        assert_eq!(trashed_at(&t.conn, t.vid), None);
    }

    #[test]
    fn 彻底删除连文件和记录一起没() {
        let t = setup();
        let path = t.root.join("a").join("v.mp4").to_string_lossy().to_string();
        trash(&t.conn, t.pid, t.vid, 1).unwrap();
        let removed = delete(&t.conn, t.pid, &t.root, t.vid).unwrap();
        assert_eq!(removed, path);
        assert!(!t.root.join("a").join("v.mp4").exists(), "磁盘文件应被删掉");
        let n: i64 = t
            .conn
            .query_row("SELECT COUNT(*) FROM videos WHERE id = ?1", params![t.vid], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "库记录应被删掉");
    }

    #[test]
    fn 操作按项目隔离_找不到就报错() {
        let t = setup();
        assert!(trash(&t.conn, t.pid, 9999, 1).is_err());
        assert!(restore(&t.conn, t.pid, 9999).is_err());
        assert!(delete(&t.conn, t.pid, &t.root, 9999).is_err());
    }
}
