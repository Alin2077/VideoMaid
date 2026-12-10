use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::bad;
use crate::model::FolderRow;

/// 目录树的增删改：文件夹就是磁盘上的真实目录，所以这些操作会同时动文件系统
/// 和 folders / videos 两张表（视频没有自己的行改动，只是所在目录的路径前缀变了）。

/// 文件夹名的 Windows 规则。比文件名宽松一点（允许结尾是点以外的多数字符），
/// 但同样不能有分隔符和保留字符。
fn check_name(name: &str) -> Result<String, rusqlite::Error> {
    let name = name.trim();
    if name.is_empty() {
        return Err(bad("文件夹名不能为空"));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(bad("文件夹名不能包含 / 或 \\"));
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32)
    {
        return Err(bad("文件夹名含有 Windows 不允许的字符"));
    }
    if name == "." || name == ".." || name.trim_end_matches('.').is_empty() {
        return Err(bad("文件夹名无效"));
    }
    // Windows 会悄悄把结尾的空格和点去掉，等于改名后和你输入的不一样，直接拦掉。
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(bad("文件夹名不能以空格或点结尾"));
    }
    Ok(name.to_string())
}

/// 同一父目录下是否已有同名文件夹。Windows 文件系统不区分大小写，
/// 所以用 LOWER 比，否则 "ABC" 和 "abc" 会并存然后路径撞车。
fn name_taken(
    conn: &Connection,
    parent_id: Option<i64>,
    name: &str,
    exclude: Option<i64>,
) -> rusqlite::Result<bool> {
    // SQL 里就带上了排除自己的条件，两个分支共用一条语句。
    let sql = "SELECT 1 FROM folders WHERE parent_id IS ?1 AND LOWER(name) = LOWER(?2)
               AND id <> ?3 LIMIT 1";
    let mut stmt = conn.prepare(sql)?;
    // exclude 传 0：id 是 AUTOINCREMENT，不可能为 0，等于「不排除任何行」。
    let hit = stmt
        .query_row(params![parent_id, name, exclude.unwrap_or(0)], |_| Ok(()))
        .optional()?
        .is_some();
    Ok(hit)
}

/// 读一个文件夹行（只认本项目）。
fn folder_row(conn: &Connection, project_id: i64, id: i64) -> rusqlite::Result<FolderRow> {
    conn.query_row(
        "SELECT id, project_id, parent_id, name, path, depth, size_bytes, total_size_bytes,
                video_count, total_video_count, mtime, missing
         FROM folders WHERE id = ?1 AND project_id = ?2",
        params![id, project_id],
        |r| {
            Ok(FolderRow {
                id: r.get(0)?,
                project_id: r.get(1)?,
                parent_id: r.get(2)?,
                name: r.get(3)?,
                path: r.get(4)?,
                depth: r.get(5)?,
                size_bytes: r.get(6)?,
                total_size_bytes: r.get(7)?,
                video_count: r.get(8)?,
                total_video_count: r.get(9)?,
                mtime: r.get(10)?,
                missing: crate::model::i_to_bool(r.get(11)?),
            })
        },
    )
    .map_err(|_| bad("文件夹不存在"))
}

/// 目标路径必须落在项目根目录里面，否则一次性删/改就能动到别人的文件。
fn inside_root(root: &Path, target: &Path) -> bool {
    target.starts_with(root)
}

/// 建文件夹：parent_id = 建在它下面；None = 建在项目根目录下。
/// 空文件夹会被 walk_project 收进扫描结果，所以建完就一直留在树上。
pub fn create(
    conn: &Connection,
    project_id: i64,
    root: &Path,
    parent_id: Option<i64>,
    raw_name: &str,
) -> rusqlite::Result<FolderRow> {
    let name = check_name(raw_name)?;
    // 「建在根目录下」也要写成根文件夹那一行的 id：扫描出来的文件夹都是这么存的，
    // 这里存成 NULL 会让父子关系错位（同名检查、目录树分组都会跟着错）。
    let (parent_path, parent_depth, parent_key) = match parent_id {
        Some(id) => {
            let row = folder_row(conn, project_id, id)?;
            (PathBuf::from(row.path), row.depth, Some(id))
        }
        None => {
            let root_id = conn.query_row(
                "SELECT id FROM folders WHERE project_id = ?1 AND depth = 0",
                params![project_id],
                |r| r.get::<_, i64>(0),
            )?;
            (root.to_path_buf(), 0, Some(root_id))
        }
    };
    let target = parent_path.join(&name);
    if !inside_root(root, &target) {
        return Err(bad("文件夹不能建在项目目录之外"));
    }
    if name_taken(conn, parent_key, &name, None)? {
        return Err(bad("同名文件夹已存在"));
    }
    std::fs::create_dir(&target).map_err(|e| bad(format!("创建文件夹失败：{e}")))?;

    let mtime = mtime_of(&target);
    conn.execute(
        "INSERT INTO folders (project_id, parent_id, name, path, depth, size_bytes,
                              total_size_bytes, video_count, total_video_count, mtime, missing)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 0, 0, ?6, 0)",
        params![project_id, parent_key, name, target.to_string_lossy(), parent_depth + 1, mtime],
    )?;
    let id = conn.last_insert_rowid();
    // 新文件夹是空的，聚合不会变，但父文件夹的 total 口径在这里统一重算，避免以后改出口径时漏掉。
    crate::scanner::recompute_aggregates(conn, project_id)?;
    folder_row(conn, project_id, id)
}

/// 改文件夹名 = 改磁盘上的目录名：它和后代的路径前缀、以及这些目录里视频的路径都要跟着改。
pub fn rename(
    conn: &Connection,
    project_id: i64,
    root: &Path,
    folder_id: i64,
    raw_name: &str,
) -> rusqlite::Result<FolderRow> {
    let name = check_name(raw_name)?;
    let row = folder_row(conn, project_id, folder_id)?;
    if row.depth == 0 {
        return Err(bad("根目录不能改名"));
    }
    let old_path = PathBuf::from(&row.path);
    let parent = old_path
        .parent()
        .ok_or_else(|| bad("文件夹没有父目录"))?
        .to_path_buf();
    let new_path = parent.join(&name);
    if !inside_root(root, &new_path) {
        return Err(bad("文件夹不能改到项目目录之外"));
    }
    if new_path == old_path {
        return Ok(row);
    }
    if name_taken(conn, row.parent_id, &name, Some(folder_id))? {
        return Err(bad("同名文件夹已存在"));
    }
    std::fs::rename(&old_path, &new_path).map_err(|e| bad(format!("重命名失败：{e}")))?;

    // 路径前缀替换：文件夹自己和所有后代，以及这些目录里的视频。
    // 用 substr 精确比前缀而不是 LIKE —— 文件夹名里出现 % 或 _ 会让 LIKE 误匹配。
    let old_prefix = format!("{}\\", old_path.to_string_lossy());
    let new_prefix = format!("{}\\", new_path.to_string_lossy());
    let len = old_prefix.len() as i64;
    let mtime = mtime_of(&new_path);
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE folders
            SET path = ?1 || substr(path, ?2), name = ?3, mtime = ?4
          WHERE path = ?5 OR substr(path, 1, ?6) = ?7",
        params![
            new_prefix,
            len + 1,
            name,
            mtime,
            old_path.to_string_lossy(),
            len,
            old_prefix
        ],
    )?;
    tx.execute(
        "UPDATE videos SET path = ?1 || substr(path, ?2)
          WHERE substr(path, 1, ?3) = ?4",
        params![new_prefix, len + 1, len, old_prefix],
    )?;
    tx.commit()?;
    crate::scanner::recompute_aggregates(conn, project_id)?;
    folder_row(conn, project_id, folder_id)
}

/// 删除结果：前端要拿它决定刷新范围、以及要不要清空「正在播放」。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteReport {
    pub folders: i64,
    pub videos: i64,
    /// 正在播放的视频在被删的目录里，调用方需要先结算停播。
    pub stopped_current: bool,
}

/// 删文件夹 = 磁盘上整个目录（含里面所有文件）+ 库里这个子树的文件夹与视频记录。
/// 视频行靠外键 ON DELETE CASCADE 连带删掉标签和播放记录。
pub fn delete(
    conn: &Connection,
    project_id: i64,
    root: &Path,
    folder_id: i64,
    current_video_id: Option<i64>,
) -> rusqlite::Result<DeleteReport> {
    let row = folder_row(conn, project_id, folder_id)?;
    if row.depth == 0 {
        return Err(bad("根目录不能删除"));
    }
    let path = PathBuf::from(&row.path);
    if !inside_root(root, &path) {
        return Err(bad("文件夹不在项目目录内，拒绝删除"));
    }
    let prefix = format!("{}\\", path.to_string_lossy());
    let len = prefix.len() as i64;

    // 子树：自己 + 所有后代。
    let mut stmt = conn.prepare("SELECT id FROM folders WHERE path = ?1 OR substr(path, 1, ?2) = ?3")?;
    let ids: Vec<i64> = stmt
        .query_map(params![path.to_string_lossy(), len, prefix], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let videos: i64 = conn.query_row(
        "SELECT COUNT(*) FROM videos WHERE folder_id IN (SELECT id FROM folders WHERE path = ?1 OR substr(path, 1, ?2) = ?3)",
        params![path.to_string_lossy(), len, prefix],
        |r| r.get(0),
    )?;
    let stopped_current = match current_video_id {
        Some(vid) => {
            let hit: i64 = conn.query_row(
                "SELECT COUNT(*) FROM videos WHERE id = ?1 AND folder_id IN (SELECT id FROM folders WHERE path = ?2 OR substr(path, 1, ?3) = ?4)",
                params![vid, path.to_string_lossy(), len, prefix],
                |r| r.get(0),
            )?;
            hit > 0
        }
        None => false,
    };

    // 先动磁盘：失败就直接返回，库一行不改。目录里混的非视频文件也会被删掉，
    // 确认文案里必须写清楚。
    if path.is_dir() {
        std::fs::remove_dir_all(&path).map_err(|e| bad(format!("删除文件夹失败：{e}")))?;
    }

    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM folders WHERE path = ?1 OR substr(path, 1, ?2) = ?3",
        params![path.to_string_lossy(), len, prefix],
    )?;
    tx.commit()?;
    crate::scanner::recompute_aggregates(conn, project_id)?;

    Ok(DeleteReport {
        folders: ids.len() as i64,
        videos,
        stopped_current,
    })
}

fn mtime_of(path: &Path) -> i64 {
    crate::scanner::to_millis(
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::scanner;

    /// 临时项目：根下有一个 a 文件夹，里面一个视频。
    struct Tmp {
        _dir: tempfile::TempDir,
        root: PathBuf,
        conn: Connection,
        pid: i64,
    }

    fn setup() -> Tmp {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a").join("v.mp4"), vec![0u8; 10]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();
        Tmp { _dir: base, root, conn, pid }
    }

    fn folder_id(conn: &Connection, pid: i64, name: &str) -> i64 {
        conn.query_row(
            "SELECT id FROM folders WHERE project_id = ?1 AND name = ?2",
            params![pid, name],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn 新建文件夹落在指定父级下且路径正确() {
        let t = setup();
        let a = folder_id(&t.conn, t.pid, "a");
        let row = create(&t.conn, t.pid, &t.root, Some(a), "新子").unwrap();
        assert_eq!(row.name, "新子");
        assert_eq!(row.parent_id, Some(a));
        assert_eq!(row.depth, 2);
        assert_eq!(
            row.path,
            t.root.join("a").join("新子").to_string_lossy().to_string()
        );
        assert!(t.root.join("a").join("新子").is_dir());
        // 空文件夹也要能被列出来（walk_project 本来就收空目录）。
        let listed = crate::query_folders(&t.conn, t.pid).unwrap();
        assert!(listed.iter().any(|f| f.id == row.id));
    }

    #[test]
    fn 建在根目录下时父级是根文件夹那一行() {
        let t = setup();
        let row = create(&t.conn, t.pid, &t.root, None, "顶层").unwrap();
        let root_id = folder_id(&t.conn, t.pid, "R");
        assert_eq!(row.parent_id, Some(root_id));
        assert_eq!(row.depth, 1);
    }

    #[test]
    fn 同名文件夹被拒_且不区分大小写() {
        let t = setup();
        create(&t.conn, t.pid, &t.root, None, "ABC").unwrap();
        let err = create(&t.conn, t.pid, &t.root, None, "abc").unwrap_err().to_string();
        assert!(err.contains("同名"), "{err}");
        // 子文件夹之间互不干扰。
        let a = folder_id(&t.conn, t.pid, "a");
        create(&t.conn, t.pid, &t.root, Some(a), "abc").unwrap();
    }

    #[test]
    fn 非法文件夹名被拒_结尾空格会被裁掉() {
        let t = setup();
        for bad in ["", "   ", "a/b", "a\\b", ".", "..", "...", "x.", "a:b"] {
            assert!(
                create(&t.conn, t.pid, &t.root, None, bad).is_err(),
                "{bad:?} 应该被拒"
            );
        }
        // 和标签/分类一样先 trim：结尾空格不会变成名字的一部分。
        let row = create(&t.conn, t.pid, &t.root, None, " 带空格 ").unwrap();
        assert_eq!(row.name, "带空格");
    }

    #[test]
    fn 改名会带上所有后代的路径() {
        let t = setup();
        let a = folder_id(&t.conn, t.pid, "a");
        let b = create(&t.conn, t.pid, &t.root, Some(a), "b").unwrap().id;
        let row = rename(&t.conn, t.pid, &t.root, a, "A2").unwrap();
        assert_eq!(row.name, "A2");
        assert_eq!(row.depth, 1);

        let b_path: String = t
            .conn
            .query_row("SELECT path FROM folders WHERE id = ?1", params![b], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            b_path,
            t.root.join("A2").join("b").to_string_lossy().to_string()
        );
        // 视频本身没改名，但所在目录的路径前缀必须跟着换，否则重新扫描会认成新文件。
        let vpath: String = t
            .conn
            .query_row("SELECT path FROM videos WHERE folder_id = ?1", params![a], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            vpath,
            t.root.join("A2").join("v.mp4").to_string_lossy().to_string()
        );
        assert!(t.root.join("A2").is_dir());
        assert!(!t.root.join("a").exists());
    }

    #[test]
    fn 改名撞名被拒_根目录不能改名() {
        let t = setup();
        create(&t.conn, t.pid, &t.root, None, "abc").unwrap();
        let a = folder_id(&t.conn, t.pid, "a");
        let err = rename(&t.conn, t.pid, &t.root, a, "ABC").unwrap_err().to_string();
        assert!(err.contains("同名"), "{err}");

        let root_id = folder_id(&t.conn, t.pid, "R");
        assert!(rename(&t.conn, t.pid, &t.root, root_id, "X").is_err());
    }

    #[test]
    fn 改名成自己名不算撞名() {
        let t = setup();
        let a = folder_id(&t.conn, t.pid, "a");
        let row = rename(&t.conn, t.pid, &t.root, a, "a").unwrap();
        assert_eq!(row.name, "a");
    }

    #[test]
    fn 删空文件夹_磁盘和库里一起没() {
        let t = setup();
        let f = create(&t.conn, t.pid, &t.root, None, "空").unwrap();
        let r = delete(&t.conn, t.pid, &t.root, f.id, None).unwrap();
        assert_eq!((r.folders, r.videos), (1, 0));
        assert!(!t.root.join("空").exists());
        assert_eq!(
            count(&t.conn, "SELECT COUNT(*) FROM folders WHERE name = '空'"),
            0
        );
    }

    #[test]
    fn 删文件夹会连带子树和视频记录() {
        let t = setup();
        let a = folder_id(&t.conn, t.pid, "a");
        create(&t.conn, t.pid, &t.root, Some(a), "b").unwrap();
        std::fs::write(t.root.join("a").join("b").join("w.mp4"), vec![0u8; 5]).unwrap();
        scanner::resync(&t.conn, t.pid, &t.root).unwrap();
        let before = count(&t.conn, "SELECT COUNT(*) FROM videos");
        assert!(before >= 2, "扫描后应该至少两个视频");

        let r = delete(&t.conn, t.pid, &t.root, a, None).unwrap();
        assert_eq!(r.folders, 2);
        assert_eq!(r.videos, before);
        assert!(!t.root.join("a").exists());
        assert_eq!(count(&t.conn, "SELECT COUNT(*) FROM videos"), 0);
        // 级联：标签关联和播放记录也跟着清掉。
        assert_eq!(count(&t.conn, "SELECT COUNT(*) FROM video_tags"), 0);
        assert_eq!(count(&t.conn, "SELECT COUNT(*) FROM play_logs"), 0);
    }

    #[test]
    fn 删除时能识别正在播放的视频() {
        let t = setup();
        let a = folder_id(&t.conn, t.pid, "a");
        let vid: i64 = t
            .conn
            .query_row("SELECT id FROM videos WHERE folder_id = ?1", params![a], |r| {
                r.get(0)
            })
            .unwrap();
        let r = delete(&t.conn, t.pid, &t.root, a, Some(vid)).unwrap();
        assert!(r.stopped_current);
        // 别的文件夹里的视频不算。
        let t2 = setup();
        let x = create(&t2.conn, t2.pid, &t2.root, None, "x").unwrap();
        let vid2: i64 = t2
            .conn
            .query_row("SELECT id FROM videos", [], |r| r.get(0))
            .unwrap();
        let r2 = delete(&t2.conn, t2.pid, &t2.root, x.id, Some(vid2)).unwrap();
        assert!(!r2.stopped_current);
    }

    #[test]
    fn 根目录不能删() {
        let t = setup();
        let root_id = folder_id(&t.conn, t.pid, "R");
        assert!(delete(&t.conn, t.pid, &t.root, root_id, None).is_err());
    }
}
