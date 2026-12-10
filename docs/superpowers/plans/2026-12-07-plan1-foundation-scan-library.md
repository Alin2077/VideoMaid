# 计划 1：工程骨架、SQLite、扫描与同步重认、启动页、目录树、视频列表

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把探针工程改造成真正的应用骨架：选根文件夹当项目、递归扫描结果存进 SQLite、文件改名/移动后靠指纹重认，并在三栏界面里看到目录树和视频列表。

**Architecture:** Tauri v2（Rust 后端 + React/TypeScript 前端）。Rust 侧分四个模块：`db`（建表迁移 + 索引库）、`model`（行结构）、`scanner`（遍历、同步、指纹重认、聚合重算）、`lib`（命令装配）。项目数据在 `<根文件夹>/.videomag/library.db`；「最近项目」列表放在 Tauri 的应用数据目录（`app.path().app_data_dir()`，Windows 上是 `%APPDATA%\com.videomag.app\index.db`），由 `lib.rs` 的 `index_db_path()` 解析（理由见 Task 2）。前端只通过 Tauri command 拿数据。

**Tech Stack:** Rust 2024、rusqlite（bundled）、walkdir、serde/serde_json、Tauri v2、React 19、TypeScript、Vite 8、`@tanstack/react-virtual`、`@tauri-apps/plugin-dialog`。

**两条前置说明**

1. 用户已决定**暂不初始化 git**，本计划不含 `git commit` 步骤，每步以「编译/测试通过」为完成标准。
2. `src-tauri/src/mpv.rs` 是探针阶段已实证通过的 mpv 桥接代码，**保留不动**，计划 3 在它之上扩展。本计划只替换 `src/App.tsx` 与 `src/App.css` 的探针界面。

---

## 文件结构

**Rust（`src-tauri/src/`）**
- `lib.rs` — 应用装配、`AppState`、全部 Tauri 命令
- `db.rs` — `PROJECT_SCHEMA` / `INDEX_SCHEMA`、`open_project_db`、`open_index_db`、`now_ms`
- `model.rs` — `ProjectRow`、`FolderRow`、`VideoRow`、`ScanStats`、`bool_to_i` / `i_to_bool`
- `scanner.rs` — `walk_project`、`create_project`、`initial_scan`、`resync`、`reidentify`、`recompute_aggregates`

**前端（`src/`）**
- `api.ts` — 所有 `invoke` 封装与 TS 类型
- `App.tsx` — 顶层：有项目渲染 `LibraryPage`，否则 `StartPage`
- `pages/StartPage.tsx`、`pages/LibraryPage.tsx`
- `components/FolderTree.tsx`、`components/VideoList.tsx`
- `styles.css`（替换 `App.css`）

**配置**
- `src-tauri/Cargo.toml`、`package.json`、`src-tauri/capabilities/default.json`

---

## Task 1: 加入依赖并确认编译通过

**Files:**
- Modify: `src-tauri/Cargo.toml`
- Modify: `package.json`

- [ ] **Step 1: 改 `[dependencies]` 段**

替换为：

```toml
[dependencies]
tauri = { version = "2", features = [] }
tauri-plugin-opener = "2"
tauri-plugin-dialog = "2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
rusqlite = { version = "0.32", features = ["bundled"] }
walkdir = "2"

[dev-dependencies]
tempfile = "3"
```

- [ ] **Step 2: 装前端依赖**

Run: `npm install @tauri-apps/plugin-dialog@2 @tanstack/react-virtual@3`
Expected: 退出码 0，`package.json` 的 `dependencies` 出现这两个包

- [ ] **Step 3: 确认 Rust 编译**

Run: `npm run tauri build -- --no-bundle`
Expected: `Finished`，无 error

---

## Task 2: 数据库建表与两个库

**Files:**
- Create: `src-tauri/src/db.rs`

- [ ] **Step 1: 写失败的测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;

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
            vec!["folders", "play_logs", "projects", "sqlite_sequence", "tags", "video_tags", "videos"]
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
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test db::`
Expected: 编译失败，`cannot find function `open_project_db``

- [ ] **Step 3: 实现 db.rs**

```rust
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

pub const SCHEMA_VERSION: i64 = 1;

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
  missing INTEGER NOT NULL DEFAULT 0,
  UNIQUE(project_id, path)
);

CREATE TABLE IF NOT EXISTS tags (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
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

CREATE INDEX IF NOT EXISTS idx_videos_folder ON videos(folder_id);
CREATE INDEX IF NOT EXISTS idx_videos_rating ON videos(rating);
CREATE INDEX IF NOT EXISTS idx_videos_last_opened ON videos(last_opened_at);
CREATE INDEX IF NOT EXISTS idx_videos_fingerprint ON videos(size_bytes, mtime);
CREATE INDEX IF NOT EXISTS idx_video_tags_tag ON video_tags(tag_id);
CREATE INDEX IF NOT EXISTS idx_play_logs_video ON play_logs(video_id, opened_at);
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

fn open_with(path: impl AsRef<Path>, schema: &str, version: i64) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.as_ref().parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current < version {
        conn.execute_batch(schema)?;
        conn.pragma_update(None, "user_version", version)?;
    }
    Ok(conn)
}

pub fn open_project_db(path: impl AsRef<Path>) -> rusqlite::Result<Connection> {
    open_with(path, PROJECT_SCHEMA, SCHEMA_VERSION)
}

pub fn open_index_db(path: impl AsRef<Path>) -> rusqlite::Result<Connection> {
    open_with(path, INDEX_SCHEMA, SCHEMA_VERSION)
}
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test db::`
Expected: 3 个测试 PASS

---

## Task 3: 数据模型

**Files:**
- Create: `src-tauri/src/model.rs`

- [ ] **Step 1: 写 model.rs**

```rust
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ProjectRow {
    pub id: i64,
    pub root_path: String,
    pub name: String,
    pub created_at: i64,
    pub last_opened_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderRow {
    pub id: i64,
    pub project_id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub path: String,
    pub depth: i32,
    pub size_bytes: i64,
    pub total_size_bytes: i64,
    pub video_count: i32,
    pub total_video_count: i32,
    pub mtime: i64,
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoRow {
    pub id: i64,
    pub project_id: i64,
    pub folder_id: i64,
    pub file_name: String,
    pub path: String,
    pub ext: String,
    pub size_bytes: i64,
    pub mtime: i64,
    pub duration_sec: Option<f64>,
    pub rating: i32,
    pub last_opened_at: Option<i64>,
    pub open_count: i32,
    pub total_play_sec: f64,
    pub resume_pos_sec: f64,
    pub missing: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct ScanStats {
    pub folders: i64,
    pub videos: i64,
    pub skipped_inaccessible: i64,
}

pub fn bool_to_i(b: bool) -> i64 {
    if b { 1 } else { 0 }
}

pub fn i_to_bool(i: i64) -> bool {
    i != 0
}
```

- [ ] **Step 2: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

---

## Task 4: 遍历磁盘（白名单、跳过 `.videomag`）

**Files:**
- Create: `src-tauri/src/scanner.rs`

- [ ] **Step 1: 写失败的测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;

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
                root.join("a/b").to_string_lossy().to_string(),
            ]
        );

        let mut video_paths: Vec<String> = found.videos.iter().map(|v| v.path.clone()).collect();
        video_paths.sort();
        assert_eq!(
            video_paths,
            vec![
                root.join("a/1.mp4").to_string_lossy().to_string(),
                root.join("a/b/2.mkv").to_string_lossy().to_string(),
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
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test scanner::`
Expected: 编译失败，`cannot find function `walk_project``

- [ ] **Step 3: 实现遍历**

```rust
use std::collections::BTreeMap;
use std::path::Path;

use walkdir::WalkDir;

pub const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "rmvb", "rm", "m4v", "mpg", "mpeg", "ts", "m2ts",
    "vob", "webm", "3gp", "asf", "f4v", "ogv", "divx", "mts", "m2v",
];

const SKIP_DIR: &str = ".videomag";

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

    for entry in WalkDir::new(root).follow_links(false).into_iter() {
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
            if name == SKIP_DIR {
                continue;
            }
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
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test scanner::`
Expected: 2 个测试 PASS

---

## Task 5: 首次扫描入库

**Files:**
- Modify: `src-tauri/src/scanner.rs`

- [ ] **Step 1: 写失败的测试**

```rust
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
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test scanner::`
Expected: 编译失败，`cannot find function `create_project``

- [ ] **Step 3: 实现**

在 `scanner.rs` 顶部补 `use rusqlite::{params, Connection};`，并追加：

```rust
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
    stats.folders += 1;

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
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test scanner::`
Expected: 3 个测试 PASS

---

## Task 6: 重新扫描 —— 新增与消失

**Files:**
- Modify: `src-tauri/src/scanner.rs`

- [ ] **Step 1: 写失败的测试**

```rust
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
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test scanner::`
Expected: 编译失败，`cannot find function `resync``

- [ ] **Step 3: 实现**

```rust
use std::collections::{HashMap, HashSet};

/// 重新扫描：新增 INSERT，消失的标记 missing=1，能靠指纹配对的按改名/移动处理。
pub fn resync(conn: &Connection, project_id: i64, root: &Path) -> rusqlite::Result<ScanStats> {
    let walked =
        walk_project(root).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let mut stats = ScanStats {
        folders: 0,
        videos: 0,
        skipped_inaccessible: walked.skipped_inaccessible,
    };

    let tx = conn.unchecked_transaction()?;

    // 1. 文件夹：磁盘上没了的标 missing
    let mut db_folders: Vec<(i64, String)> = tx
        .prepare("SELECT id, path FROM folders WHERE project_id = ?1")?
        .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let disk_folder_paths: HashSet<String> =
        walked.folders.iter().map(|f| f.path.clone()).collect();
    for (id, path) in &db_folders {
        if !disk_folder_paths.contains(path) {
            tx.execute("UPDATE folders SET missing = 1 WHERE id = ?1", params![id])?;
        }
    }

    // 2. 文件夹：新增插入
    let mut folder_id_by_path: BTreeMap<String, i64> = BTreeMap::new();
    let root_str = root.to_string_lossy().to_string();
    let root_id: i64 = tx.query_row(
        "SELECT id FROM folders WHERE project_id = ?1 AND depth = 0",
        params![project_id],
        |r| r.get(0),
    )?;
    folder_id_by_path.insert(root_str.clone(), root_id);
    for (id, path) in db_folders.drain(..) {
        folder_id_by_path.entry(path).or_insert(id);
    }
    let mut folders = walked.folders.clone();
    folders.sort_by_key(|f| f.depth);
    for f in &folders {
        if folder_id_by_path.contains_key(&f.path) {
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
    let db_videos: Vec<(i64, String, String, i64, i64)> = tx
        .prepare("SELECT id, path, file_name, size_bytes, mtime FROM videos WHERE project_id = ?1 AND missing = 0")?
        .query_map(params![project_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let disk_video_paths: HashSet<String> =
        walked.videos.iter().map(|v| v.path.clone()).collect();

    let mut vanished: Vec<(i64, String, i64, i64)> = Vec::new();
    for (id, path, name, size, mtime) in db_videos {
        if !disk_video_paths.contains(&path) {
            vanished.push((id, name, size, mtime));
        }
    }
    let newly: Vec<&DiskVideo> = walked.videos.iter().collect();

    // 4. 指纹重认
    let matched = reidentify(&vanished, &newly);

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
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test scanner::`
Expected: 4 个测试 PASS

---

## Task 7: 指纹重认（改名 / 移动）

**Files:**
- Modify: `src-tauri/src/scanner.rs`

- [ ] **Step 1: 写失败的测试**

```rust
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
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test scanner::`
Expected: 编译失败，`cannot find function `reidentify``

- [ ] **Step 3: 实现**

```rust
/// 用 `(size_bytes, mtime)` 在「消失」与「新增」之间配对。
/// 返回 `旧 video_id -> 新路径`。
/// 指纹组内有多个候选时，只有文件名唯一命中才配对，避免标签串到别的文件上。
pub fn reidentify(
    vanished: &[(i64, String, i64, i64)],
    newly: &[&DiskVideo],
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
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test scanner::`
Expected: 8 个测试 PASS

---

## Task 8: 聚合重算（自身大小 / 累计大小 / 数量）

**Files:**
- Modify: `src-tauri/src/scanner.rs`

- [ ] **Step 1: 写失败的测试**

```rust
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
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test scanner::`
Expected: 失败，`total_size_bytes` 为 0（尚未实现聚合）

- [ ] **Step 3: 实现**

```rust
pub fn recompute_aggregates(conn: &Connection, project_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE folders SET
            size_bytes = COALESCE((SELECT SUM(size_bytes) FROM videos WHERE folder_id = folders.id AND missing = 0), 0),
            video_count = COALESCE((SELECT COUNT(*) FROM videos WHERE folder_id = folders.id AND missing = 0), 0)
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
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test`
Expected: 9 个测试全部 PASS

---

## Task 9: Tauri 命令与装配

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Modify: `src-tauri/capabilities/default.json`

- [ ] **Step 1: 打开 dialog 权限**

把 `src-tauri/capabilities/default.json` 改为：

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "default",
  "description": "Capability for the main window",
  "windows": ["main"],
  "permissions": ["core:default", "opener:default", "dialog:default"]
}
```

- [ ] **Step 2: 重写 `src-tauri/src/lib.rs`**

```rust
mod db;
mod model;
mod scanner;

use std::path::PathBuf;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use model::{FolderRow, ProjectRow, ScanStats, VideoRow, i_to_bool};

pub struct AppState {
    /// 当前打开的项目根文件夹。数据库每次用时按它现开，不把 Connection 长期挂在状态里。
    pub root: Mutex<Option<PathBuf>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self { root: Mutex::new(None) }
    }
}

#[derive(Serialize)]
struct RecentProject {
    root_path: String,
    name: String,
    created_at: i64,
    last_opened_at: i64,
    video_count: i32,
    accessible: bool,
}

fn index_db_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("index.db"))
}

fn project_db_path(root: &PathBuf) -> PathBuf {
    root.join(".videomag").join("library.db")
}

fn require_root(state: &State<AppState>) -> Result<PathBuf, String> {
    state
        .root
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "尚未打开项目".to_string())
}

#[tauri::command]
fn recent_projects(app: tauri::AppHandle) -> Result<Vec<RecentProject>, String> {
    let conn = db::open_index_db(index_db_path(&app)?).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT root_path, name, created_at, last_opened_at, video_count
             FROM recent_projects ORDER BY last_opened_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let root_path: String = r.get(0)?;
            Ok(RecentProject {
                accessible: PathBuf::from(&root_path).is_dir(),
                root_path,
                name: r.get(1)?,
                created_at: r.get(2)?,
                last_opened_at: r.get(3)?,
                video_count: r.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn open_project(app: tauri::AppHandle, root: String) -> Result<ProjectRow, String> {
    let root_path = PathBuf::from(&root);
    if !root_path.is_dir() {
        return Err("文件夹不存在或无法访问".into());
    }
    let conn = db::open_project_db(project_db_path(&root_path)).map_err(|e| e.to_string())?;

    let existing: Option<i64> = conn
        .query_row("SELECT id FROM projects WHERE root_path = ?1", params![root], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;

    let (project_id, is_new) = match existing {
        Some(id) => (id, false),
        None => (
            scanner::create_project(&conn, &root_path).map_err(|e| e.to_string())?,
            true,
        ),
    };

    let _ = app.emit("scan-start", ());

    let stats = if is_new {
        scanner::initial_scan(&conn, project_id, &root_path)
    } else {
        scanner::resync(&conn, project_id, &root_path)
    };
    let stats = stats.map_err(|e| e.to_string())?;

    let now = db::now_ms();
    conn.execute(
        "UPDATE projects SET last_opened_at = ?1 WHERE id = ?2",
        params![now, project_id],
    )
    .map_err(|e| e.to_string())?;

    let name: String = conn
        .query_row("SELECT name FROM projects WHERE id = ?1", params![project_id], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let created_at: i64 = conn
        .query_row(
            "SELECT created_at FROM projects WHERE id = ?1",
            params![project_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let video_count: i32 = conn
        .query_row(
            "SELECT COUNT(*) FROM videos WHERE project_id = ?1 AND missing = 0",
            params![project_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let idx = db::open_index_db(index_db_path(&app)?).map_err(|e| e.to_string())?;
    idx.execute(
        "INSERT INTO recent_projects (root_path, name, created_at, last_opened_at, video_count)
         VALUES (?1,?2,?3,?4,?5)
         ON CONFLICT(root_path) DO UPDATE SET name=?2, last_opened_at=?4, video_count=?5",
        params![root, name, created_at, now, video_count],
    )
    .map_err(|e| e.to_string())?;

    *app.state::<AppState>().root.lock().unwrap() = Some(root_path);

    let _ = app.emit(
        "scan-done",
        serde_json::json!({
            "folders": stats.folders,
            "videos": stats.videos,
            "skipped": stats.skipped_inaccessible
        }),
    );

    Ok(ProjectRow {
        id: project_id,
        root_path: root,
        name,
        created_at,
        last_opened_at: now,
    })
}

#[tauri::command(async)]
fn rescan(app: tauri::AppHandle, state: State<AppState>) -> Result<ScanStats, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let project_id: i64 = conn
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let _ = app.emit("scan-start", ());
    let stats = scanner::resync(&conn, project_id, &root).map_err(|e| e.to_string())?;
    let _ = app.emit(
        "scan-done",
        serde_json::json!({
            "folders": stats.folders,
            "videos": stats.videos,
            "skipped": stats.skipped_inaccessible
        }),
    );
    Ok(stats)
}

#[tauri::command]
fn remove_project(app: tauri::AppHandle, root: String) -> Result<(), String> {
    let idx = db::open_index_db(index_db_path(&app)?).map_err(|e| e.to_string())?;
    idx.execute("DELETE FROM recent_projects WHERE root_path = ?1", params![root])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn list_folders(state: State<AppState>) -> Result<Vec<FolderRow>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, project_id, parent_id, name, path, depth, size_bytes, total_size_bytes,
                    video_count, total_video_count, mtime, missing
             FROM folders WHERE missing = 0 ORDER BY depth, name",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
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
                missing: i_to_bool(r.get(11)?),
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}

fn video_row(r: &rusqlite::Row) -> rusqlite::Result<VideoRow> {
    Ok(VideoRow {
        id: r.get(0)?,
        project_id: r.get(1)?,
        folder_id: r.get(2)?,
        file_name: r.get(3)?,
        path: r.get(4)?,
        ext: r.get(5)?,
        size_bytes: r.get(6)?,
        mtime: r.get(7)?,
        duration_sec: r.get(8)?,
        rating: r.get(9)?,
        last_opened_at: r.get(10)?,
        open_count: r.get(11)?,
        total_play_sec: r.get(12)?,
        resume_pos_sec: r.get(13)?,
        missing: i_to_bool(r.get(14)?),
    })
}

const VIDEO_COLS: &str =
    "id, project_id, folder_id, file_name, path, ext, size_bytes, mtime, duration_sec,
     rating, last_opened_at, open_count, total_play_sec, resume_pos_sec, missing";

#[tauri::command]
fn list_videos(state: State<AppState>, folder_id: Option<i64>) -> Result<Vec<VideoRow>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    match folder_id {
        Some(id) => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {VIDEO_COLS} FROM videos WHERE missing = 0 AND folder_id = ?1 ORDER BY file_name"
                ))
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params![id], video_row).map_err(|e| e.to_string())?;
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
        }
        None => {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {VIDEO_COLS} FROM videos WHERE missing = 0 ORDER BY file_name"
                ))
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], video_row).map_err(|e| e.to_string())?;
            for r in rows {
                out.push(r.map_err(|e| e.to_string())?);
            }
        }
    }
    Ok(out)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            recent_projects,
            open_project,
            rescan,
            remove_project,
            list_folders,
            list_videos
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|_app_handle, _event| {});
}
```

- [ ] **Step 3: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

- [ ] **Step 4: 回归测试**

Run: `cd src-tauri && cargo test`
Expected: 9 个测试 PASS

---

## Task 10: 前端 API 封装

**Files:**
- Create: `src/api.ts`

- [ ] **Step 1: 写 api.ts**

```ts
import { invoke } from "@tauri-apps/api/core";

export interface ProjectRow {
  id: number;
  root_path: string;
  name: string;
  created_at: number;
  last_opened_at: number;
}

export interface RecentProject {
  root_path: string;
  name: string;
  created_at: number;
  last_opened_at: number;
  video_count: number;
  accessible: boolean;
}

export interface FolderRow {
  id: number;
  project_id: number;
  parent_id: number | null;
  name: string;
  path: string;
  depth: number;
  size_bytes: number;
  total_size_bytes: number;
  video_count: number;
  total_video_count: number;
  mtime: number;
  missing: boolean;
}

export interface VideoRow {
  id: number;
  project_id: number;
  folder_id: number;
  file_name: string;
  path: string;
  ext: string;
  size_bytes: number;
  mtime: number;
  duration_sec: number | null;
  rating: number;
  last_opened_at: number | null;
  open_count: number;
  total_play_sec: number;
  resume_pos_sec: number;
  missing: boolean;
}

export interface ScanStats {
  folders: number;
  videos: number;
  skipped_inaccessible: number;
}

export const api = {
  recentProjects: () => invoke<RecentProject[]>("recent_projects"),
  openProject: (root: string) => invoke<ProjectRow>("open_project", { root }),
  rescan: () => invoke<ScanStats>("rescan"),
  removeProject: (root: string) => invoke<void>("remove_project", { root }),
  listFolders: () => invoke<FolderRow[]>("list_folders"),
  listVideos: (folderId: number | null) =>
    invoke<VideoRow[]>("list_videos", { folderId }),
};

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

export function formatTime(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  return h > 0
    ? `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`
    : `${m}:${String(r).padStart(2, "0")}`;
}
```

- [ ] **Step 2: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

---

## Task 11: 启动页

**Files:**
- Create: `src/pages/StartPage.tsx`
- Modify: `src/App.tsx`
- Create: `src/pages/LibraryPage.tsx`（占位）

- [ ] **Step 1: 写 StartPage.tsx**

```tsx
import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type ProjectRow, type RecentProject } from "../api";

export default function StartPage({ onOpen }: { onOpen: (p: ProjectRow) => void }) {
  const [recent, setRecent] = useState<RecentProject[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const refresh = async () => setRecent(await api.recentProjects());

  useEffect(() => {
    refresh().catch((e) => setError(String(e)));
  }, []);

  const pick = async () => {
    setError("");
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected !== "string") return;
    setBusy(true);
    try {
      onOpen(await api.openProject(selected));
    } catch (e) {
      setError(String(e));
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  const reopen = async (root: string) => {
    setError("");
    setBusy(true);
    try {
      onOpen(await api.openProject(root));
    } catch (e) {
      setError(String(e));
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  const remove = async (root: string) => {
    await api.removeProject(root).catch(() => undefined);
    await refresh();
  };

  return (
    <div className="start">
      <h1>videoMag</h1>
      <p className="muted">选择一个装满视频的文件夹作为项目。</p>
      <button className="primary" onClick={pick} disabled={busy}>
        {busy ? "扫描中…" : "选择文件夹"}
      </button>
      {error && <p className="error">{error}</p>}

      <h2>最近项目</h2>
      <ul className="recent">
        {recent.map((r) => (
          <li key={r.root_path} className={r.accessible ? "" : "dead"}>
            <button className="link" onClick={() => reopen(r.root_path)} disabled={busy}>
              <b>{r.name}</b>
              <span>{r.root_path}</span>
              <span className="muted">
                {r.video_count} 个视频
                {r.accessible ? "" : " · 文件夹不可访问"}
              </span>
            </button>
            <button className="x" title="从列表移除" onClick={() => remove(r.root_path)}>
              ×
            </button>
          </li>
        ))}
        {recent.length === 0 && <li className="muted">还没有项目</li>}
      </ul>
    </div>
  );
}
```

- [ ] **Step 2: 改 App.tsx 为顶层路由**

```tsx
import { useState } from "react";
import StartPage from "./pages/StartPage";
import LibraryPage from "./pages/LibraryPage";
import type { ProjectRow } from "./api";
import "./styles.css";

export default function App() {
  const [project, setProject] = useState<ProjectRow | null>(null);

  if (!project) {
    return <StartPage onOpen={setProject} />;
  }
  return <LibraryPage project={project} onClose={() => setProject(null)} />;
}
```

- [ ] **Step 3: 先放一个能编译的 LibraryPage 占位**

`src/pages/LibraryPage.tsx`：

```tsx
import type { ProjectRow } from "../api";

export default function LibraryPage({
  project,
  onClose,
}: {
  project: ProjectRow;
  onClose: () => void;
}) {
  return (
    <div className="library">
      <header>
        <b>{project.name}</b>
        <button onClick={onClose}>关闭项目</button>
      </header>
      <div className="placeholder">目录树与视频列表将在后续 Task 接入</div>
    </div>
  );
}
```

- [ ] **Step 4: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

- [ ] **Step 5: 手动验证启动页**

Run: `npm run tauri dev`，等窗口出现
操作：点「选择文件夹」→ 选一个含少量视频的目录
Expected: 扫描完成后跳到主界面，标题显示项目名；点「关闭项目」回到启动页，「最近项目」里出现该项目并显示视频数

---

## Task 12: 目录树

**Files:**
- Create: `src/components/FolderTree.tsx`
- Modify: `src/pages/LibraryPage.tsx`
- Create: `src/styles.css`

- [ ] **Step 1: 写 FolderTree.tsx**

```tsx
import { useMemo, useState } from "react";
import { formatSize, type FolderRow } from "../api";

export default function FolderTree({
  folders,
  activeId,
  onSelect,
}: {
  folders: FolderRow[];
  activeId: number | null;
  onSelect: (id: number | null) => void;
}) {
  const [collapsed, setCollapsed] = useState<Set<number>>(new Set());

  const byParent = useMemo(() => {
    const m = new Map<number | null, FolderRow[]>();
    for (const f of folders) {
      const key = f.parent_id;
      if (!m.has(key)) m.set(key, []);
      m.get(key)!.push(f);
    }
    return m;
  }, [folders]);

  const toggle = (id: number) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const renderNodes = (parent: number | null, depth: number): React.ReactNode =>
    (byParent.get(parent) ?? []).map((f) => {
      const kids = byParent.get(f.id) ?? [];
      const isCollapsed = collapsed.has(f.id);
      return (
        <div key={f.id}>
          <div
            className={`tree-row${f.id === activeId ? " active" : ""}`}
            style={{ paddingLeft: depth * 14 + 6 }}
            onClick={() => onSelect(f.id)}
          >
            {kids.length > 0 ? (
              <button
                className="caret"
                onClick={(e) => {
                  e.stopPropagation();
                  toggle(f.id);
                }}
              >
                {isCollapsed ? "▸" : "▾"}
              </button>
            ) : (
              <span className="caret" />
            )}
            <span className="name">{f.name}</span>
            <span className="meta">
              {f.total_video_count} 个 · {formatSize(f.total_size_bytes)}
            </span>
          </div>
          {!isCollapsed && renderNodes(f.id, depth + 1)}
        </div>
      );
    });

  return (
    <div className="tree">
      <div
        className={`tree-row${activeId === null ? " active" : ""}`}
        style={{ paddingLeft: 6 }}
        onClick={() => onSelect(null)}
      >
        <span className="caret" />
        <span className="name">全部</span>
      </div>
      {renderNodes(null, 1)}
    </div>
  );
}
```

- [ ] **Step 2: 用下面的内容替换 `src/pages/LibraryPage.tsx`**

```tsx
import { useEffect, useState } from "react";
import { api, type FolderRow, type ProjectRow, type ScanStats } from "../api";
import FolderTree from "../components/FolderTree";
import VideoList from "../components/VideoList";

export default function LibraryPage({
  project,
  onClose,
}: {
  project: ProjectRow;
  onClose: () => void;
}) {
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const [activeFolder, setActiveFolder] = useState<number | null>(null);
  const [scanning, setScanning] = useState(false);
  const [notice, setNotice] = useState("");

  const load = async () => setFolders(await api.listFolders());

  useEffect(() => {
    load().catch((e) => setNotice(String(e)));
  }, []);

  const rescan = async () => {
    setScanning(true);
    setNotice("");
    try {
      const s: ScanStats = await api.rescan();
      await load();
      if (s.skipped_inaccessible > 0) {
        setNotice(`跳过 ${s.skipped_inaccessible} 个无法访问的文件夹`);
      }
    } catch (e) {
      setNotice(String(e));
    } finally {
      setScanning(false);
    }
  };

  return (
    <div className="library">
      <header>
        <b>{project.name}</b>
        <span className="muted">{project.root_path}</span>
        <button onClick={rescan} disabled={scanning}>
          {scanning ? "扫描中…" : "重新扫描"}
        </button>
        <button onClick={onClose}>关闭项目</button>
      </header>
      {notice && <div className="notice">{notice}</div>}
      <div className="body">
        <aside className="col-tree">
          <FolderTree folders={folders} activeId={activeFolder} onSelect={setActiveFolder} />
        </aside>
        <main className="col-list">
          <VideoList folderId={activeFolder} />
        </main>
        <section className="col-player">播放器区在计划 3 接入</section>
      </div>
    </div>
  );
}
```

- [ ] **Step 3: 写 styles.css**

```css
* { box-sizing: border-box; }
html, body, #root { height: 100%; margin: 0; }
body { font: 14px/1.5 "Segoe UI", system-ui, sans-serif; color: #e6e6e6; background: #1b1b1f; }
button { font: inherit; cursor: pointer; }
.muted { color: #8a8a93; font-size: 12px; }
.error { color: #ff6b6b; }
.notice { padding: 6px 12px; background: #2a2a30; font-size: 12px; }

.start { max-width: 720px; margin: 8vh auto; padding: 24px; }
.start h1 { margin: 0 0 4px; }
.start .primary { margin: 16px 0; padding: 10px 18px; }
.recent { list-style: none; padding: 0; }
.recent li { display: flex; align-items: center; gap: 8px; border-bottom: 1px solid #2a2a30; }
.recent li.dead b { color: #ff6b6b; }
.recent .link { flex: 1; display: grid; gap: 2px; background: none; border: 0; color: inherit; text-align: left; padding: 10px 4px; }
.recent .link span { color: #8a8a93; font-size: 12px; }
.recent .x { background: none; border: 0; color: #8a8a93; font-size: 16px; }

.library { display: flex; flex-direction: column; height: 100%; }
.library > header { display: flex; align-items: center; gap: 12px; padding: 8px 12px; background: #232329; }
.library .body { flex: 1; display: grid; grid-template-columns: 260px 1fr 420px; min-height: 0; }
.col-tree { overflow: auto; border-right: 1px solid #2a2a30; padding: 6px 0; }
.col-list { overflow: hidden; display: flex; flex-direction: column; }
.col-player { border-left: 1px solid #2a2a30; background: #101013; }

.tree-row { display: flex; align-items: center; gap: 4px; padding: 3px 6px; cursor: pointer; white-space: nowrap; }
.tree-row:hover { background: #26262c; }
.tree-row.active { background: #34343c; }
.tree-row .caret { width: 16px; background: none; border: 0; color: #8a8a93; padding: 0; }
.tree-row .name { flex: 0 0 auto; }
.tree-row .meta { color: #8a8a93; font-size: 12px; }

.list { display: flex; flex-direction: column; height: 100%; }
.list-head { display: flex; gap: 12px; padding: 6px 10px; background: #232329; font-size: 12px; }
.list-rows { flex: 1; overflow: auto; }
.v-row { display: grid; grid-template-columns: 60px 1fr 60px 90px 56px; gap: 8px; align-items: center; padding: 0 10px; cursor: pointer; }
.v-row:hover { background: #26262c; }
.v-row.sel { background: #2f3a4d; }
.v-row .star { color: #e8b93f; }
```

- [ ] **Step 4: 手动验证目录树**

操作：选中左侧某个文件夹
Expected: 该文件夹高亮，右侧视频列表只剩该文件夹下的视频；点「全部」恢复

---

## Task 13: 视频列表（虚拟滚动）

**Files:**
- Create: `src/components/VideoList.tsx`

- [ ] **Step 1: 写 VideoList.tsx**

```tsx
import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { api, formatSize, formatTime, type VideoRow } from "../api";

export default function VideoList({ folderId }: { folderId: number | null }) {
  const [videos, setVideos] = useState<VideoRow[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const parentRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api
      .listVideos(folderId)
      .then(setVideos)
      .catch(() => setVideos([]));
  }, [folderId]);

  const rowVirtualizer = useVirtualizer({
    count: videos.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 30,
    overscan: 20,
  });

  const toggle = (id: number) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  return (
    <div className="list">
      <div className="list-head">
        <span>{videos.length} 个视频</span>
        {selected.size > 0 && <span className="muted">已选 {selected.size} 个</span>}
      </div>
      <div className="list-rows" ref={parentRef}>
        <div style={{ height: rowVirtualizer.getTotalSize(), position: "relative" }}>
          {rowVirtualizer.getVirtualItems().map((vi) => {
            const v = videos[vi.index];
            return (
              <div
                key={v.id}
                className={`v-row${selected.has(v.id) ? " sel" : ""}`}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: vi.size,
                  transform: `translateY(${vi.start}px)`,
                }}
                onClick={() => toggle(v.id)}
              >
                <span className="star">{"★".repeat(v.rating) || "—"}</span>
                <span className="fname">{v.file_name}</span>
                <span className="muted">
                  {v.duration_sec != null ? formatTime(v.duration_sec) : "--:--"}
                </span>
                <span className="muted">{formatSize(v.size_bytes)}</span>
                <span className="muted">{v.open_count} 次</span>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
```

- [ ] **Step 2: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

- [ ] **Step 3: 手动验证列表**

操作：打开一个视频较多的项目，滚动列表；点几行
Expected: 滚动流畅；行选中高亮；顶栏显示「已选 N 个」；点「重新扫描」后列表刷新

---

## Task 14: 计划 1 手动验收

- [ ] **逐条操作并记录结果**

1. 启动 → 点「选择文件夹」→ 选一个含子文件夹和若干视频的目录 → 扫描完成后目录树出现层级、每行显示「N 个 · 大小」，视频列表出现文件
2. 在资源管理器里把某个视频改个文件名 → 回软件点「重新扫描」→ 该视频的路径更新（数据库里 path 变了），文件夹大小合计不变
3. 在资源管理器里把某个视频移动到另一个子文件夹 → 重新扫描 → 视频出现在新文件夹下
4. 在资源管理器里把某个视频删掉 → 重新扫描 → 该视频从列表消失（`missing=1`），但数据库里仍能查到：`sqlite3 <root>/.videomag/library.db "SELECT file_name,missing FROM videos WHERE missing=1;"`
5. 点「关闭项目」→ 启动页「最近项目」显示该项目；删掉整个项目文件夹 → 再打开启动页，该项目标红并显示「文件夹不可访问」
6. 把 `.videomag` 目录改名 → 重新扫描 → 数据库被重建（这是预期行为，`.videomag` 是软件自己的目录）

- [ ] **全部通过后**，计划 1 完成，进入计划 2

---

## 交给计划 2 的东西

- 数据库表结构已就绪（`tags`、`video_tags` 已建好，暂无数据）
- `VideoRow` 目前不带标签，计划 2 的 `list_videos` 需要补一条关联查询
- 列表的「已选 N 个」已预留，计划 2 接批量操作条
- 搜索、标签筛选、星级筛选、排序都还没做
