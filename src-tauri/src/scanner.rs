use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use rusqlite::{OptionalExtension, params, Connection};
use walkdir::WalkDir;

use crate::model::ScanStats;

pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "rmvb", "rm", "m4v", "mpg", "mpeg", "ts", "m2ts",
    "vob", "webm", "3gp", "asf", "f4v", "ogv", "divx", "mts", "m2v",
];

const SKIP_DIR: &str = ".videomag";

/// 垃圾箱保留期：超过 15 天的垃圾箱视频在扫描时自动彻底删除。
pub const TRASH_RETENTION_MS: i64 = 15 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct DiskFolder {
    pub path: String,
    pub parent_path: Option<String>,
    pub name: String,
    pub depth: i32,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct DiskVideo {
    pub path: String,
    pub folder_path: String,
    pub file_name: String,
    pub ext: String,
    pub size_bytes: i64,
    pub mtime: i64,
}

#[derive(Debug, Default)]
pub struct WalkResult {
    pub folders: Vec<DiskFolder>,
    pub videos: Vec<DiskVideo>,
    pub skipped_inaccessible: i64,
}

pub fn is_video_file(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => VIDEO_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => false,
    }
}

pub fn to_millis(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn walk_project(root: &Path) -> std::io::Result<WalkResult> {
    let root_str = root.to_string_lossy().to_string();
    let mut out = WalkResult::default();
    let mut dir_depth: BTreeMap<String, i32> = BTreeMap::new();
    dir_depth.insert(root_str.clone(), 0);

    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || e.file_name() != SKIP_DIR)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                out.skipped_inaccessible += 1;
                continue;
            }
        };
        let path = entry.path();
        if path == root {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => {
                out.skipped_inaccessible += 1;
                continue;
            }
        };
        let path_str = path.to_string_lossy().to_string();
        if meta.is_dir() {
            let parent_path = path.parent().map(|p| p.to_string_lossy().to_string());
            let depth = parent_path
                .as_ref()
                .and_then(|p| dir_depth.get(p).copied())
                .map(|d| d + 1)
                .unwrap_or(0);
            dir_depth.insert(path_str.clone(), depth);
            out.folders.push(DiskFolder {
                path: path_str,
                parent_path,
                name,
                depth,
                mtime: to_millis(meta.modified().unwrap_or(std::time::UNIX_EPOCH)),
            });
        } else if meta.is_file() && is_video_file(&name) {
            let folder_path = path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| root_str.clone());
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            out.videos.push(DiskVideo {
                path: path_str,
                folder_path,
                file_name: name,
                ext,
                size_bytes: meta.len() as i64,
                mtime: to_millis(meta.modified().unwrap_or(std::time::UNIX_EPOCH)),
            });
        }
    }
    Ok(out)
}

/// 根文件夹本身也是 folders 一行：depth=0、parent_id=NULL。
pub fn create_project(conn: &Connection, root: &Path) -> rusqlite::Result<i64> {
    let root_str = root.to_string_lossy().to_string();
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| root_str.clone());
    let now = crate::db::now_ms();
    conn.execute(
        "INSERT INTO projects (root_path, name, created_at, last_opened_at) VALUES (?1, ?2, ?3, ?3)",
        params![root_str, name, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn initial_scan(conn: &Connection, project_id: i64, root: &Path) -> rusqlite::Result<ScanStats> {
    let walked =
        walk_project(root).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let mut stats = ScanStats {
        folders: 0,
        videos: 0,
        skipped_inaccessible: walked.skipped_inaccessible,
        expired_trash: 0,
    };

    let tx = conn.unchecked_transaction()?;

    let root_str = root.to_string_lossy().to_string();
    let root_mtime = root.metadata().and_then(|m| m.modified()).map(to_millis).unwrap_or(0);
    tx.execute(
        "INSERT INTO folders (project_id, parent_id, name, path, depth, mtime) VALUES (?1, NULL, ?2, ?3, 0, ?4)",
        params![
            project_id,
            root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            root_str,
            root_mtime
        ],
    )?;

    let mut folder_id_by_path: BTreeMap<String, i64> = BTreeMap::new();
    folder_id_by_path.insert(root_str.clone(), tx.last_insert_rowid());

    let mut folders = walked.folders.clone();
    folders.sort_by_key(|f| f.depth);
    for f in &folders {
        let parent_id = f.parent_path.as_ref().and_then(|p| folder_id_by_path.get(p).copied());
        tx.execute(
            "INSERT INTO folders (project_id, parent_id, name, path, depth, mtime) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![project_id, parent_id, f.name, f.path, f.depth, f.mtime],
        )?;
        folder_id_by_path.insert(f.path.clone(), tx.last_insert_rowid());
        stats.folders += 1;
    }

    for v in &walked.videos {
        let folder_id = folder_id_by_path
            .get(&v.folder_path)
            .copied()
            .unwrap_or_else(|| panic!("video folder missing: {}", v.folder_path));
        tx.execute(
            "INSERT INTO videos (project_id, folder_id, file_name, path, ext, size_bytes, mtime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![project_id, folder_id, v.file_name, v.path, v.ext, v.size_bytes, v.mtime],
        )?;
        stats.videos += 1;
    }

    tx.commit()?;
    recompute_aggregates(conn, project_id)?;
    Ok(stats)
}

/// 重新扫描：新增 INSERT，消失的标记 missing=1，能靠指纹配对的按改名/移动处理。
pub fn resync(conn: &Connection, project_id: i64, root: &Path) -> rusqlite::Result<ScanStats> {
    // 垃圾箱自动清理要在 walk 之前：过期视频先删掉，walk 才不会把它当「还在」重新对账。
    let expired = expire_trash(conn, project_id)?;
    if expired > 0 {
        log::info!("垃圾箱自动清理：删除 {expired} 个超过 {TRASH_RETENTION_MS}ms 的视频");
    }

    let walked =
        walk_project(root).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let mut stats = ScanStats {
        folders: 0,
        videos: 0,
        skipped_inaccessible: walked.skipped_inaccessible,
        expired_trash: expired,
    };

    let tx = conn.unchecked_transaction()?;

    // 1. 文件夹：磁盘上没了的标 missing
    let root_str = root.to_string_lossy().to_string();
    let mut db_folders: Vec<(i64, String, i64)> = tx
        .prepare("SELECT id, path, missing FROM folders WHERE project_id = ?1")?
        .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut disk_folder_paths: HashSet<String> =
        walked.folders.iter().map(|f| f.path.clone()).collect();
    // walk_project 不把根目录自己算进遍历结果，这里手动补上，
    // 否则每次重新扫描根文件夹都会被判成「磁盘上没了」。
    disk_folder_paths.insert(root_str.clone());
    for (id, path, _missing) in &db_folders {
        if !disk_folder_paths.contains(path) {
            tx.execute("UPDATE folders SET missing = 1 WHERE id = ?1", params![id])?;
        }
    }
    // 历史数据里根文件夹可能已被误标 missing=1，纠正回来
    tx.execute(
        "UPDATE folders SET missing = 0 WHERE project_id = ?1 AND depth = 0",
        params![project_id],
    )?;

    // 2. 文件夹：新增插入 / 恢复已消失后又回来的
    let mut folder_id_by_path: BTreeMap<String, i64> = BTreeMap::new();
    // path -> missing：仅用于判断「已存在」的行是否需要从 missing=1 恢复为 0
    let mut folder_missing_by_path: HashMap<String, i64> = HashMap::new();
    // 根文件夹行（depth=0）理应由 initial_scan 建好，但项目行存在而根行缺失是可达状态
    // （例如 initial_scan 事务回滚或中途 panic）。此时补插一行，而不是直接报 QueryReturnedNoRows
    // ——否则该项目在「项目已存在」路径上会永久打不开。
    let root_mtime = root.metadata().and_then(|m| m.modified()).map(to_millis).unwrap_or(0);
    let root_id: Option<i64> = tx
        .query_row(
            "SELECT id FROM folders WHERE project_id = ?1 AND depth = 0",
            params![project_id],
            |r| r.get(0),
        )
        .optional()?;
    let root_id = match root_id {
        Some(id) => id,
        None => {
            tx.execute(
                "INSERT INTO folders (project_id, parent_id, name, path, depth, mtime) VALUES (?1, NULL, ?2, ?3, 0, ?4)",
                params![
                    project_id,
                    root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    root_str,
                    root_mtime
                ],
            )?;
            tx.last_insert_rowid()
        }
    };
    folder_id_by_path.insert(root_str.clone(), root_id);
    for (id, path, missing) in db_folders.drain(..) {
        folder_id_by_path.entry(path.clone()).or_insert(id);
        folder_missing_by_path.entry(path).or_insert(missing);
    }
    let mut folders = walked.folders.clone();
    folders.sort_by_key(|f| f.depth);
    for f in &folders {
        if let Some(id) = folder_id_by_path.get(&f.path).copied() {
            // 路径已存在：若上一轮被标 missing=1，说明文件夹又回到磁盘上，恢复显示。
            if folder_missing_by_path.get(&f.path).copied().unwrap_or(0) == 1 {
                tx.execute("UPDATE folders SET missing = 0 WHERE id = ?1", params![id])?;
            }
            continue;
        }
        let parent_id = f.parent_path.as_ref().and_then(|p| folder_id_by_path.get(p).copied());
        tx.execute(
            "INSERT INTO folders (project_id, parent_id, name, path, depth, mtime, missing) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![project_id, parent_id, f.name, f.path, f.depth, f.mtime],
        )?;
        folder_id_by_path.insert(f.path.clone(), tx.last_insert_rowid());
        stats.folders += 1;
    }

    // 3. 视频：分成 未变 / 消失 / 新增
    // 注意：这里要连 missing=1 的一起读，既用来判定「路径已存在」，
    // 也用来把「之前消失、现在又回来」的文件恢复成 missing=0。
    let db_videos: Vec<(i64, String, String, i64, i64, i64)> = tx
        .prepare("SELECT id, path, file_name, size_bytes, mtime, missing FROM videos WHERE project_id = ?1")?
        .query_map(params![project_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let disk_video_paths: HashSet<String> =
        walked.videos.iter().map(|v| v.path.clone()).collect();

    let mut db_video_paths: HashSet<String> = HashSet::new();
    let mut vanished: Vec<(i64, String, i64, i64)> = Vec::new();
    let mut reappeared: Vec<i64> = Vec::new();
    for (id, path, name, size, mtime, missing) in db_videos {
        db_video_paths.insert(path.clone());
        if missing == 0 {
            if !disk_video_paths.contains(&path) {
                vanished.push((id, name, size, mtime));
            }
        } else if disk_video_paths.contains(&path) {
            reappeared.push(id);
        }
    }
    // 「新增」= 磁盘上有、但数据库里（无论 missing 与否）没有该路径的视频。
    // 未变的视频必须排除，否则 INSERT 会撞 UNIQUE(project_id, path)。
    let newly: Vec<DiskVideo> = walked
        .videos
        .iter()
        .filter(|v| !db_video_paths.contains(&v.path))
        .cloned()
        .collect();

    // 4. 指纹重认
    let matched = reidentify(&vanished, &newly);

    // 4b. 之前消失、现在原路径又回来的：直接恢复，保留 id 与全部数据。
    for id in &reappeared {
        tx.execute("UPDATE videos SET missing = 0 WHERE id = ?1", params![id])?;
    }

    // 5. 配上的：更新路径与归属，id / 标签 / 星级 / 播放记录全部保留
    for (old_id, new_path) in &matched {
        let v = newly.iter().find(|v| &v.path == new_path).unwrap();
        let folder_id = folder_id_by_path.get(&v.folder_path).copied().ok_or_else(|| {
            rusqlite::Error::InvalidParameterName(format!("folder missing: {}", v.folder_path))
        })?;
        tx.execute(
            "UPDATE videos SET path=?1, folder_id=?2, file_name=?3, ext=?4, size_bytes=?5, mtime=?6, missing=0 WHERE id=?7",
            params![v.path, folder_id, v.file_name, v.ext, v.size_bytes, v.mtime, old_id],
        )?;
    }

    // 6. 配不上的消失视频：missing=1（默认不显示，标签和记录保留）
    for (id, _name, _size, _mtime) in &vanished {
        if !matched.contains_key(id) {
            tx.execute("UPDATE videos SET missing = 1 WHERE id = ?1", params![id])?;
        }
    }

    // 7. 真正新增的：INSERT
    let matched_paths: HashSet<&String> = matched.values().collect();
    for v in &newly {
        if matched_paths.contains(&v.path) {
            continue;
        }
        let folder_id = folder_id_by_path.get(&v.folder_path).copied().ok_or_else(|| {
            rusqlite::Error::InvalidParameterName(format!("folder missing: {}", v.folder_path))
        })?;
        tx.execute(
            "INSERT INTO videos (project_id, folder_id, file_name, path, ext, size_bytes, mtime) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![project_id, folder_id, v.file_name, v.path, v.ext, v.size_bytes, v.mtime],
        )?;
        stats.videos += 1;
    }

    tx.commit()?;
    recompute_aggregates(conn, project_id)?;
    Ok(stats)
}

/// 用 `(size_bytes, mtime)` 在「消失」与「新增」之间配对。
/// 返回 `旧 video_id -> 新路径`。
/// 指纹组内有多个候选时，只有文件名唯一命中才配对，避免标签串到别的文件上。
pub fn reidentify(
    vanished: &[(i64, String, i64, i64)],
    newly: &[DiskVideo],
) -> HashMap<i64, String> {
    let mut by_fp: HashMap<(i64, i64), Vec<&DiskVideo>> = HashMap::new();
    for v in newly {
        by_fp.entry((v.size_bytes, v.mtime)).or_default().push(v);
    }

    let mut used: HashSet<String> = HashSet::new();
    let mut result = HashMap::new();

    for (id, name, size, mtime) in vanished {
        let cands = match by_fp.get(&(*size, *mtime)) {
            Some(c) => c,
            None => continue,
        };
        let pick = if cands.len() == 1 {
            Some(cands[0])
        } else {
            let same: Vec<&&DiskVideo> = cands.iter().filter(|c| c.file_name == *name).collect();
            if same.len() == 1 { Some(*same[0]) } else { None }
        };
        if let Some(p) = pick {
            if used.insert(p.path.clone()) {
                result.insert(*id, p.path.clone());
            }
        }
    }
    result
}

/// 垃圾箱自动清理：彻底删除「放入垃圾箱超过保留期」的视频（磁盘文件 + 库记录）。
///
/// 先删文件、后删行：文件删不掉（被占用等）就留着这一行，下次扫描再试，
/// 避免「库删了、文件还在」被下一次扫描当成全新视频重新入库。
/// 返回删掉的个数。
pub fn expire_trash(conn: &Connection, project_id: i64) -> rusqlite::Result<i64> {
    let cutoff = crate::db::now_ms() - TRASH_RETENTION_MS;
    let rows: Vec<(i64, String)> = conn
        .prepare(
            "SELECT id, path FROM videos
             WHERE project_id = ?1 AND trashed_at IS NOT NULL AND trashed_at < ?2",
        )?
        .query_map(params![project_id, cutoff], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    let mut deleted = 0;
    for (id, path) in rows {
        if std::path::Path::new(&path).exists() && std::fs::remove_file(&path).is_err() {
            continue;
        }
        conn.execute("DELETE FROM videos WHERE id = ?1", params![id])?;
        deleted += 1;
    }
    Ok(deleted)
}

pub fn recompute_aggregates(conn: &Connection, project_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE folders SET
            size_bytes = COALESCE((SELECT SUM(size_bytes) FROM videos WHERE folder_id = folders.id AND missing = 0 AND trashed_at IS NULL), 0),
            video_count = COALESCE((SELECT COUNT(*) FROM videos WHERE folder_id = folders.id AND missing = 0 AND trashed_at IS NULL), 0)
         WHERE project_id = ?1",
        params![project_id],
    )?;

    // 自底向上：depth 大的（子孙）先算，父级再取子孙的累计值
    let mut rows: Vec<(i64, i32)> = conn
        .prepare("SELECT id, depth FROM folders WHERE project_id = ?1")?
        .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    rows.sort_by(|a, b| b.1.cmp(&a.1));

    for (id, _depth) in rows {
        let child_size: i64 = conn.query_row(
            "SELECT COALESCE(SUM(total_size_bytes), 0) FROM folders WHERE parent_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let child_count: i32 = conn.query_row(
            "SELECT COALESCE(SUM(total_video_count), 0) FROM folders WHERE parent_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let (self_size, self_count): (i64, i32) = conn.query_row(
            "SELECT size_bytes, video_count FROM folders WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        conn.execute(
            "UPDATE folders SET total_size_bytes = ?1, total_video_count = ?2 WHERE id = ?3",
            params![self_size + child_size, self_count + child_count, id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn touch(p: &std::path::Path, size: u64) {
        std::fs::write(p, vec![0u8; size as usize]).unwrap();
    }

    #[test]
    fn walk_collects_folders_and_whitelisted_videos_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join(".videomag")).unwrap();

        touch(&root.join("a/1.mp4"), 10);
        touch(&root.join("a/b/2.mkv"), 20);
        touch(&root.join("a/b/3.txt"), 30);
        touch(&root.join(".videomag/4.mp4"), 40);

        let found = walk_project(root).unwrap();

        let mut folder_paths: Vec<String> = found.folders.iter().map(|f| f.path.clone()).collect();
        folder_paths.sort();
        assert_eq!(
            folder_paths,
            vec![
                root.join("a").to_string_lossy().to_string(),
                root.join("a").join("b").to_string_lossy().to_string(),
            ]
        );

        let mut video_paths: Vec<String> = found.videos.iter().map(|v| v.path.clone()).collect();
        video_paths.sort();
        assert_eq!(
            video_paths,
            vec![
                root.join("a").join("1.mp4").to_string_lossy().to_string(),
                root.join("a").join("b").join("2.mkv").to_string_lossy().to_string(),
            ]
        );
    }

    #[test]
    fn walk_does_not_fail_on_missing_root() {
        let dir = tempfile::tempdir().unwrap();
        let found = walk_project(&dir.path().join("nope")).unwrap();
        assert!(found.folders.is_empty());
        assert!(found.videos.is_empty());
    }

    #[test]
    fn initial_scan_inserts_root_folder_and_videos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/x.mp4"), vec![0u8; 100]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        let stats = initial_scan(&conn, pid, root).unwrap();

        assert_eq!(stats.videos, 1);
        assert_eq!(stats.folders, 1);

        let total: i64 = conn.query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 2); // 根 + a

        let depth: i32 = conn
            .query_row(
                "SELECT depth FROM folders WHERE path = ?1",
                params![root.join("a").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(depth, 1);
    }

    #[test]
    fn aggregates_sum_self_and_subtree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/1.mp4"), vec![0u8; 100]).unwrap();
        std::fs::write(root.join("a/b/2.mp4"), vec![0u8; 200]).unwrap();
        std::fs::write(root.join("3.mp4"), vec![0u8; 50]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        let (self_size, total_size, self_count, total_count): (i64, i64, i32, i32) = conn
            .query_row(
                "SELECT size_bytes, total_size_bytes, video_count, total_video_count FROM folders WHERE depth = 0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(self_size, 50);
        assert_eq!(total_size, 350);
        assert_eq!(self_count, 1);
        assert_eq!(total_count, 3);

        let (a_total, a_count): (i64, i32) = conn
            .query_row(
                "SELECT total_size_bytes, total_video_count FROM folders WHERE path = ?1",
                params![root.join("a").to_string_lossy().to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(a_total, 300);
        assert_eq!(a_count, 2);
    }

    #[test]
    fn resync_marks_removed_video_missing_and_inserts_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("gone.mp4"), vec![0u8; 50]).unwrap();
        std::fs::write(root.join("stay.mp4"), vec![0u8; 60]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        std::fs::remove_file(root.join("gone.mp4")).unwrap();
        std::fs::write(root.join("new.mp4"), vec![0u8; 70]).unwrap();

        resync(&conn, pid, root).unwrap();

        let gone: i64 = conn
            .query_row(
                "SELECT missing FROM videos WHERE path = ?1",
                params![root.join("gone.mp4").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gone, 1);

        let new_missing: i64 = conn
            .query_row(
                "SELECT missing FROM videos WHERE path = ?1",
                params![root.join("new.mp4").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(new_missing, 0);
    }

    #[test]
    fn resync_creates_missing_root_folder_row_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/1.mp4"), vec![0u8; 100]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        // 构造「projects 行存在但没有 depth=0 的 folders 行」的状态：
        // 模拟 initial_scan 事务回滚 / 中途 panic 后 folders 只剩子行的情形。
        conn.execute("DELETE FROM folders WHERE depth = 0", [])
            .unwrap();
        let root_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM folders WHERE project_id = ?1 AND depth = 0",
                params![pid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(root_rows, 0);

        // 不报错，且根行被补建（parent_id 为 NULL、depth 为 0）。
        resync(&conn, pid, root).unwrap();

        let root_str = root.to_string_lossy().to_string();
        let (depth, parent_id, path, name): (i32, Option<i64>, String, String) = conn
            .query_row(
                "SELECT depth, parent_id, path, name FROM folders WHERE project_id = ?1 AND depth = 0",
                params![pid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(depth, 0);
        assert_eq!(parent_id, None);
        assert_eq!(path, root_str);
        assert_eq!(name, root.file_name().unwrap().to_string_lossy().to_string());

        // 子文件夹与视频仍然正常，且子文件夹挂在新根行下（无重复根行）。
        let root_id: i64 = conn
            .query_row(
                "SELECT id FROM folders WHERE project_id = ?1 AND depth = 0",
                params![pid],
                |r| r.get(0),
            )
            .unwrap();
        let a_parent: Option<i64> = conn
            .query_row(
                "SELECT parent_id FROM folders WHERE path = ?1",
                params![root.join("a").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(a_parent, Some(root_id));
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 2); // 根 + a
        let videos: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM videos WHERE project_id = ?1 AND missing = 0",
                params![pid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(videos, 1);
    }

    #[test]
    fn resync_restores_recreated_folder_and_its_videos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a").join("b")).unwrap();
        std::fs::write(root.join("a").join("b/inside.mp4"), vec![0u8; 80]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        let b_path = root.join("a").join("b").to_string_lossy().to_string();
        let v_path = root
            .join("a")
            .join("b")
            .join("inside.mp4")
            .to_string_lossy()
            .to_string();

        // 首次扫描后：b 与 inside.mp4 均可见
        let b_missing: i64 = conn
            .query_row(
                "SELECT missing FROM folders WHERE path = ?1",
                params![b_path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_missing, 0);

        // 2. 删掉子文件夹 b → resync → b 与内部视频都 missing=1
        std::fs::remove_dir_all(root.join("a").join("b")).unwrap();
        resync(&conn, pid, root).unwrap();

        let b_missing: i64 = conn
            .query_row(
                "SELECT missing FROM folders WHERE path = ?1",
                params![b_path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(b_missing, 1);
        let v_missing: i64 = conn
            .query_row(
                "SELECT missing FROM videos WHERE path = ?1",
                params![v_path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v_missing, 1);

        // 3. 原样重建 b → resync → b 恢复 missing=0，位置不变
        std::fs::create_dir_all(root.join("a").join("b")).unwrap();
        std::fs::write(root.join("a").join("b/inside.mp4"), vec![0u8; 80]).unwrap();
        resync(&conn, pid, root).unwrap();

        let (b_missing, parent_id, depth): (i64, Option<i64>, i32) = conn
            .query_row(
                "SELECT missing, parent_id, depth FROM folders WHERE path = ?1",
                params![b_path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(b_missing, 0);

        // 重新出现在原位置：parent 仍指向 a，depth 仍为 2
        let a_id: i64 = conn
            .query_row(
                "SELECT id FROM folders WHERE path = ?1",
                params![root.join("a").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent_id, Some(a_id));
        assert_eq!(depth, 2);

        // 4. 内部视频 missing=0，且归属到 b（没有重复插入）
        let b_id: i64 = conn
            .query_row(
                "SELECT id FROM folders WHERE path = ?1",
                params![b_path],
                |r| r.get(0),
            )
            .unwrap();
        let (v_missing, v_folder_id): (i64, i64) = conn
            .query_row(
                "SELECT missing, folder_id FROM videos WHERE path = ?1",
                params![v_path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(v_missing, 0);
        assert_eq!(v_folder_id, b_id);

        let vcount: i64 = conn
            .query_row("SELECT COUNT(*) FROM videos", [], |r| r.get(0))
            .unwrap();
        assert_eq!(vcount, 1);
        let fcount: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fcount, 3); // 根 + a + b
    }

    fn dv(path: &str, name: &str, size: i64, mtime: i64, folder: &str) -> DiskVideo {
        DiskVideo {
            path: path.to_string(),
            folder_path: folder.to_string(),
            file_name: name.to_string(),
            ext: "mp4".to_string(),
            size_bytes: size,
            mtime,
        }
    }

    #[test]
    fn reidentify_pairs_rename_with_same_fingerprint() {
        let vanished = vec![(10, "old.mp4".to_string(), 1000, 555)];
        let newly = vec![dv("F/new.mp4", "new.mp4", 1000, 555, "F")];
        let m = reidentify(&vanished, &newly);
        assert_eq!(m.get(&10).map(String::as_str), Some("F/new.mp4"));
    }

    #[test]
    fn reidentify_pairs_move_between_folders() {
        let vanished = vec![(11, "a.mp4".to_string(), 2000, 777)];
        let newly = vec![dv("G/a.mp4", "a.mp4", 2000, 777, "G")];
        let m = reidentify(&vanished, &newly);
        assert_eq!(m.get(&11).map(String::as_str), Some("G/a.mp4"));
    }

    #[test]
    fn reidentify_refuses_ambiguous_pairing() {
        let vanished = vec![
            (20, "x.mp4".to_string(), 3000, 888),
            (21, "y.mp4".to_string(), 3000, 888),
        ];
        let newly = vec![
            dv("H/p.mp4", "p.mp4", 3000, 888, "H"),
            dv("H/q.mp4", "q.mp4", 3000, 888, "H"),
        ];
        let m = reidentify(&vanished, &newly);
        assert!(m.is_empty());
    }

    #[test]
    fn reidentify_uses_name_to_break_tie() {
        let vanished = vec![
            (30, "keep.mp4".to_string(), 4000, 999),
            (31, "other.mp4".to_string(), 4000, 999),
        ];
        let newly = vec![
            dv("H/keep.mp4", "keep.mp4", 4000, 999, "H"),
            dv("H/zzz.mp4", "zzz.mp4", 4000, 999, "H"),
        ];
        let m = reidentify(&vanished, &newly);
        assert_eq!(m.get(&30).map(String::as_str), Some("H/keep.mp4"));
        assert!(!m.contains_key(&31));
    }

    /// 回归：walk_project 不把根目录算进遍历结果，重新扫描不能因此把根文件夹标成 missing。
    #[test]
    fn resync_keeps_root_folder_visible() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a").join("x.mp4"), vec![0u8; 10]).unwrap();

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        // 模拟历史误标：根文件夹被标成 missing=1
        conn.execute("UPDATE folders SET missing = 1 WHERE depth = 0", [])
            .unwrap();

        resync(&conn, pid, root).unwrap();

        let root_missing: i64 = conn
            .query_row("SELECT missing FROM folders WHERE depth = 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(root_missing, 0, "根文件夹不该被标为 missing");

        let a_missing: i64 = conn
            .query_row(
                "SELECT missing FROM folders WHERE path = ?1",
                params![root.join("a").to_string_lossy().to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(a_missing, 0);
    }

    /// 垃圾箱自动清理：超过 15 天的删文件+删行，未到期的保留。
    #[test]
    fn expire_trash_deletes_expired_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("old.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("fresh.mp4"), vec![0u8; 20]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = create_project(&conn, root).unwrap();
        initial_scan(&conn, pid, root).unwrap();

        let old_id = conn
            .query_row("SELECT id FROM videos WHERE file_name='old.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let fresh_id = conn
            .query_row("SELECT id FROM videos WHERE file_name='fresh.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();

        let now = crate::db::now_ms();
        let day = 24 * 60 * 60 * 1000i64;
        conn.execute("UPDATE videos SET trashed_at = ?1 WHERE id = ?2", params![now - 20 * day, old_id])
            .unwrap();
        conn.execute("UPDATE videos SET trashed_at = ?1 WHERE id = ?2", params![now - 1 * day, fresh_id])
            .unwrap();

        let n = expire_trash(&conn, pid).unwrap();
        assert_eq!(n, 1, "只有 20 天前的那个过期");
        assert!(!root.join("old.mp4").exists(), "过期文件应被删掉");
        assert!(root.join("fresh.mp4").exists(), "未到期文件应保留");

        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM videos", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "库里应只剩 fresh.mp4");
    }
}
