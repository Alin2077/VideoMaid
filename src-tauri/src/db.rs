use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

pub const SCHEMA_VERSION: i64 = 6;

/// 项目库：放在 `<根文件夹>/.videomag/library.db`，跟着视频文件夹走。
pub const PROJECT_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
  id INTEGER PRIMARY KEY,
  root_path TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_opened_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS folders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  parent_id INTEGER REFERENCES folders(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  path TEXT NOT NULL,
  depth INTEGER NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  total_size_bytes INTEGER NOT NULL DEFAULT 0,
  video_count INTEGER NOT NULL DEFAULT 0,
  total_video_count INTEGER NOT NULL DEFAULT 0,
  mtime INTEGER NOT NULL,
  missing INTEGER NOT NULL DEFAULT 0,
  UNIQUE(project_id, path)
);

CREATE TABLE IF NOT EXISTS videos (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  file_name TEXT NOT NULL,
  path TEXT NOT NULL,
  ext TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  mtime INTEGER NOT NULL,
  duration_sec REAL,
  rating INTEGER NOT NULL DEFAULT 0,
  last_opened_at INTEGER,
  open_count INTEGER NOT NULL DEFAULT 0,
  total_play_sec REAL NOT NULL DEFAULT 0,
  resume_pos_sec REAL NOT NULL DEFAULT 0,
  note TEXT NOT NULL DEFAULT '',
  trashed_at INTEGER,
  missing INTEGER NOT NULL DEFAULT 0,
  UNIQUE(project_id, path)
);

CREATE TABLE IF NOT EXISTS categories (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  UNIQUE(project_id, name)
);

CREATE TABLE IF NOT EXISTS tags (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  -- 单分类归属：一个标签只属于一个分类，NULL = 未分类。
  -- 分类被删时标签不跟着删，只是退回未分类（ON DELETE SET NULL）。
  category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
  UNIQUE(project_id, name)
);

CREATE TABLE IF NOT EXISTS video_tags (
  video_id INTEGER NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
  tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (video_id, tag_id)
);

CREATE TABLE IF NOT EXISTS play_logs (
  id INTEGER PRIMARY KEY,
  video_id INTEGER NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
  opened_at INTEGER NOT NULL,
  closed_at INTEGER,
  play_sec REAL NOT NULL DEFAULT 0,
  start_pos_sec REAL NOT NULL DEFAULT 0,
  end_pos_sec REAL NOT NULL DEFAULT 0
);

-- 高能点：某个视频的一个时间点。time_key = round(time_sec)，用来拦「1 秒内连点记好几次」
CREATE TABLE IF NOT EXISTS highlights (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  video_id INTEGER NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
  time_sec REAL NOT NULL,
  time_key INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE(video_id, time_key)
);

-- 字幕：一次生成产出一组带时间轴的句子。seq 保证顺序，播放时按 start/end 匹配当前时间。
CREATE TABLE IF NOT EXISTS subtitles (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  video_id INTEGER NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  source_text TEXT NOT NULL,
  translated_text TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  UNIQUE(video_id, seq)
);

-- 生成任务状态：让用户看到「生成中 x% / 完成 / 失败」并防止同一视频并发跑。
CREATE TABLE IF NOT EXISTS subtitle_jobs (
  video_id INTEGER PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
  status TEXT NOT NULL DEFAULT 'idle',
  stage TEXT NOT NULL DEFAULT '',
  progress INTEGER NOT NULL DEFAULT 0,
  error TEXT NOT NULL DEFAULT '',
  source_lang TEXT NOT NULL DEFAULT 'ja',
  target_lang TEXT NOT NULL DEFAULT 'zh',
  model TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_videos_folder ON videos(folder_id);
CREATE INDEX IF NOT EXISTS idx_videos_rating ON videos(rating);
CREATE INDEX IF NOT EXISTS idx_videos_last_opened ON videos(last_opened_at);
CREATE INDEX IF NOT EXISTS idx_videos_fingerprint ON videos(size_bytes, mtime);
CREATE INDEX IF NOT EXISTS idx_video_tags_tag ON video_tags(tag_id);
CREATE INDEX IF NOT EXISTS idx_play_logs_video ON play_logs(video_id, opened_at);
CREATE INDEX IF NOT EXISTS idx_highlights_video ON highlights(video_id, time_sec);
"#;

/// 索引库：固定在应用数据目录，只存最近项目列表，供启动页使用。
/// 为什么不放进项目库：项目库在根文件夹里，而启动页需要在「还没选项目」时就能列出历史。
pub const INDEX_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS recent_projects (
  root_path TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  last_opened_at INTEGER NOT NULL,
  video_count INTEGER NOT NULL DEFAULT 0
);
"#;

/// 所有时间字段统一存 Unix 毫秒，前端用 `new Date(ms)` 显示。
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

/// 业务校验失败的统一错误：folders / tags / highlights / trash 各模块共用，
/// 用 InvalidParameterName 表达「输入不合法 / 对象不存在」这类可预期的失败。
pub fn bad(msg: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::InvalidParameterName(msg.into())
}

fn open_with(path: impl AsRef<Path>, schema: &str, version: i64) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.as_ref().parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    // 多线程/多连接（采样落库 + 前端查询 + 扫描）会争用同一个库，
    // 没 busy_timeout 时后到的写会立刻 SQLITE_BUSY 失败。
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;

    // 只在「版本低」或「表缺失」时才建表。
    // 不能每次打开都跑全量建表：播放时采样线程、命令线程会同时开库，
    // 两个 schema 写事务互相抢锁，会把主线程拖住几秒（表现为切换视频后操作失灵）。
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let tables_ok: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN
         ('projects','folders','videos','tags','video_tags','play_logs','highlights',
          'subtitles','subtitle_jobs')",
        [],
        |r| r.get(0),
    )?;
    if current < version || tables_ok < 9 {
        // 建表必须包在事务里：否则进程被中断时会留下「建了一半」的库。
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(schema)?;
        tx.commit()?;
        // 老库补列：CREATE TABLE IF NOT EXISTS 对已存在的表不做任何事，
        // 新加的列必须显式 ALTER。全新库跳过（schema 里已含最新列）。
        if tables_ok >= 6 {
            ensure_video_note_column(&conn)?;
            ensure_tag_category_column(&conn)?;
            ensure_video_trashed_column(&conn)?;
        }
        if current < version {
            conn.pragma_update(None, "user_version", version)?;
        }
    }
    Ok(conn)
}

/// 只读地确认 videos 有 note 列，缺了才补一次。
/// 检查放在每次开库都跑很便宜（一条 pragma 查询，不加写锁），
/// 而 ALTER 只会在老库升级那一次真正发生。
fn ensure_video_note_column(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('videos') WHERE name = 'note'",
        [],
        |r| r.get(0),
    )?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE videos ADD COLUMN note TEXT NOT NULL DEFAULT ''")?;
    }
    Ok(())
}

/// v2 → v3：给已存在的 tags 表补 category_id。
/// 必须在建表 batch **之后**调用：这个列带外键，指向 batch 里才创建的 categories。
fn ensure_tag_category_column(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('tags') WHERE name = 'category_id'",
        [],
        |r| r.get(0),
    )?;
    if has == 0 {
        conn.execute_batch(
            "ALTER TABLE tags ADD COLUMN category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL",
        )?;
    }
    Ok(())
}

/// v4 → v5：给已存在的 videos 表补 trashed_at（NULL = 不在垃圾箱）。
fn ensure_video_trashed_column(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('videos') WHERE name = 'trashed_at'",
        [],
        |r| r.get(0),
    )?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE videos ADD COLUMN trashed_at INTEGER")?;
    }
    Ok(())
}

pub fn open_project_db(path: impl AsRef<Path>) -> rusqlite::Result<Connection> {
    open_with(path, PROJECT_SCHEMA, SCHEMA_VERSION)
}

pub fn open_index_db(path: impl AsRef<Path>) -> rusqlite::Result<Connection> {
    open_with(path, INDEX_SCHEMA, SCHEMA_VERSION)
}

/// 崩溃自愈：把上次进程被强杀时遗留的「没结算」播放记录收尾（closed_at IS NULL）。
///
/// 正常退出走 RunEvent::Exit 会结算并停 mpv，但崩溃（panic=abort / 任务管理器杀进程）
/// 不会，于是 play_logs 里留下一条永远没有 closed_at 的记录。下次打开项目时补上：
/// 以 `opened_at + play_sec*1000` 近似真实结束时刻，保持「时长 ≈ 结束-开始」自洽。
/// 不按 project_id 过滤——一条 NULL closed_at 的记录无论属于哪个项目，都只可能是中断的会话。
pub fn close_orphaned_play_logs(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE play_logs SET closed_at = opened_at + CAST(play_sec * 1000 AS INTEGER)
         WHERE closed_at IS NULL",
        [],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn project_db_has_full_schema_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_project_db(dir.path().join("library.db")).unwrap();

        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(),
            SCHEMA_VERSION
        );

        let mut names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["categories", "folders", "highlights", "play_logs", "projects", "sqlite_sequence", "subtitle_jobs", "subtitles", "tags", "video_tags", "videos"]
        );
    }

    #[test]
    fn index_db_has_recent_projects_table() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_index_db(dir.path().join("index.db")).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='recent_projects'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn open_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        open_project_db(p.clone()).unwrap();
        open_project_db(p).unwrap();
    }

    /// 回归（Minor 10）：打开库时必须设置 busy_timeout，否则并发写会直接 SQLITE_BUSY。
    #[test]
    fn open_sets_busy_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_project_db(dir.path().join("library.db")).unwrap();
        let ms: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(ms >= 5000, "busy_timeout 应至少 5s，实际 {ms}ms");
    }

    /// 进程被中断可能留下「有库文件、没表」的空壳库，再次打开应自愈。
    #[test]
    fn open_repairs_db_that_has_no_tables() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        open_project_db(&p).unwrap();

        let conn = Connection::open(&p).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(!tables.is_empty());
        for t in tables {
            conn.execute(&format!("DROP TABLE {t}"), []).unwrap();
        }
        drop(conn);

        let healed = open_project_db(&p).unwrap();
        let videos: i64 = healed
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='videos'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(videos, 1, "空壳库应在重新打开时补建表");
    }

    /// 回归：老库（user_version 低、表已存在但缺新列）重新打开时必须补列。
    /// CREATE TABLE IF NOT EXISTS 对已存在的表不做任何事，光靠建表 batch 补不上 note。
    #[test]
    fn open_adds_note_column_to_old_project_db() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        open_project_db(&p).unwrap();

        // 模拟 v1 老库：删掉 note 列并把版本号退回 1。
        let conn = Connection::open(&p).unwrap();
        conn.execute_batch("ALTER TABLE videos DROP COLUMN note; PRAGMA user_version = 1;")
            .unwrap();
        drop(conn);

        let upgraded = open_project_db(&p).unwrap();
        let has: i64 = upgraded
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('videos') WHERE name = 'note'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has, 1, "老库重新打开后应补上 note 列");
        assert_eq!(
            upgraded.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(),
            SCHEMA_VERSION
        );
    }

    /// 补列必须是有内容的老库也能跑通：老行默认空串，不能让 NOT NULL 卡住。
    #[test]
    fn old_rows_get_empty_note_after_migration() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        let conn = open_project_db(&p).unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (id, root_path, name, created_at, last_opened_at) VALUES (1, 'r', 'r', ?1, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folders (id, project_id, parent_id, name, path, depth, mtime) VALUES (1, 1, NULL, 'r', 'r', 0, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO videos (id, project_id, folder_id, file_name, path, ext, size_bytes, mtime)
             VALUES (1, 1, 1, 'a.mp4', 'r/a.mp4', 'mp4', 10, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute_batch("ALTER TABLE videos DROP COLUMN note; PRAGMA user_version = 1;")
            .unwrap();
        drop(conn);

        let upgraded = open_project_db(&p).unwrap();
        let note: String = upgraded
            .query_row("SELECT note FROM videos WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(note, "", "迁移前已有的视频简介应为空串");
    }

    /// v2 老库（没有 categories 表、tags 缺 category_id）重新打开后两者都要补齐。
    /// 老库形状是手工重建出来的：category_id 带外键，SQLite 不允许 DROP COLUMN 删它，
    /// 只能按 v2 的建表语句重做一张 tags 表。
    #[test]
    fn open_adds_categories_and_tag_category_column_to_v2_db() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        let conn = open_project_db(&p).unwrap();
        conn.execute(
            "INSERT INTO projects (id, root_path, name, created_at, last_opened_at) VALUES (1, 'r', 'r', ?1, ?1)",
            params![now_ms()],
        )
        .unwrap();
        conn.execute("INSERT INTO tags (id, project_id, name) VALUES (7, 1, '蓝光')", [])
            .unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             CREATE TABLE tags_v2 (id INTEGER PRIMARY KEY, project_id INTEGER NOT NULL,
                                   name TEXT NOT NULL, UNIQUE(project_id, name));
             INSERT INTO tags_v2 (id, project_id, name) SELECT id, project_id, name FROM tags;
             DROP TABLE tags;
             ALTER TABLE tags_v2 RENAME TO tags;
             DROP TABLE categories;
             PRAGMA user_version = 2;",
        )
        .unwrap();
        drop(conn);

        let upgraded = open_project_db(&p).unwrap();
        let has_col: i64 = upgraded
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tags') WHERE name = 'category_id'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_col, 1, "老库 tags 应补上 category_id 列");
        let has_tbl: i64 = upgraded
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='categories'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_tbl, 1, "老库应补建 categories 表");
        let cat: Option<i64> = upgraded
            .query_row("SELECT category_id FROM tags WHERE id = 7", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cat, None, "已有标签迁移后应落在未分类");
        // 迁移不该丢数据。
        let name: String = upgraded
            .query_row("SELECT name FROM tags WHERE id = 7", [], |r| r.get(0))
            .unwrap();
        assert_eq!(name, "蓝光");
    }

    /// 崩溃自愈：closed_at IS NULL 的播放记录（进程被强杀遗留）在重开库时被补上收尾。
    #[test]
    fn close_orphaned_play_logs_fills_closed_at() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_project_db(dir.path().join("library.db")).unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (id, root_path, name, created_at, last_opened_at) VALUES (1, 'r', 'r', ?1, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folders (id, project_id, parent_id, name, path, depth, mtime) VALUES (1, 1, NULL, 'r', 'r', 0, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO videos (id, project_id, folder_id, file_name, path, ext, size_bytes, mtime)
             VALUES (1, 1, 1, 'a.mp4', 'r/a.mp4', 'mp4', 10, ?1)",
            params![now],
        )
        .unwrap();
        // 模拟崩溃遗留：一条播放了 30 秒、但没有 closed_at 的记录。
        conn.execute(
            "INSERT INTO play_logs (id, video_id, opened_at, play_sec, end_pos_sec)
             VALUES (1, 1, ?1, 30.0, 30.0)",
            params![now],
        )
        .unwrap();

        let fixed = close_orphaned_play_logs(&conn).unwrap();
        assert_eq!(fixed, 1);

        let closed_at: i64 = conn
            .query_row("SELECT closed_at FROM play_logs WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(closed_at, now + 30_000, "收尾时刻应为 opened_at + play_sec*1000");

        // 再次调用应无事可做。
        assert_eq!(close_orphaned_play_logs(&conn).unwrap(), 0);
    }

    /// v4 老库（有 videos 表但缺 trashed_at）重新打开后应补上，且老行默认不在垃圾箱。
    #[test]
    fn open_adds_trashed_at_column_to_v4_db() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        let conn = open_project_db(&p).unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO projects (id, root_path, name, created_at, last_opened_at) VALUES (1, 'r', 'r', ?1, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folders (id, project_id, parent_id, name, path, depth, mtime) VALUES (1, 1, NULL, 'r', 'r', 0, ?1)",
            params![now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO videos (id, project_id, folder_id, file_name, path, ext, size_bytes, mtime)
             VALUES (1, 1, 1, 'a.mp4', 'r/a.mp4', 'mp4', 10, ?1)",
            params![now],
        )
        .unwrap();
        // 模拟 v4 老库：删掉 trashed_at 列并把版本号退回 4。
        conn.execute_batch("ALTER TABLE videos DROP COLUMN trashed_at; PRAGMA user_version = 4;")
            .unwrap();
        drop(conn);

        let upgraded = open_project_db(&p).unwrap();
        let has: i64 = upgraded
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('videos') WHERE name = 'trashed_at'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has, 1, "老库重新打开后应补上 trashed_at 列");
        let trashed: Option<i64> = upgraded
            .query_row("SELECT trashed_at FROM videos WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(trashed, None, "迁移前已有的视频默认不在垃圾箱");
        assert_eq!(
            upgraded.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(),
            SCHEMA_VERSION
        );
    }
}
