# 计划 2：搜索、标签、星级、排序、批量操作

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在计划 1 的三栏骨架上做出可用的检索与整理能力：名称搜索（文件夹命中则带出整棵子树）、标签筛选（AND/OR）、星级筛选、七种排序、单个与批量打标签/设星级，以及「清理已丢失项」。

**Architecture:** Rust 侧新增 `query` 模块（用递归 CTE 展开命中文件夹的子树，拼出搜索/筛选/排序 SQL）和 `tags` 模块（标签与星级的增删改、批量操作）。前端把顶栏的搜索框、标签筛选、星级筛选、排序选择收进 `SearchBar`，视频列表在搜索时分成「文件夹」「视频」两组，多选后出现批量操作条。

**Tech Stack:** 沿用计划 1（Rust + rusqlite + Tauri v2 + React 19 + TypeScript + `@tanstack/react-virtual`）。

**前置：** 计划 1 已完成并通过验收，数据库里 `tags` / `video_tags` 表已建好但为空。本计划不含 `git commit` 步骤（用户暂不初始化 git）。

---

## 文件结构

**Rust（`src-tauri/src/`）**
- `query.rs` — `SearchOpts`、`SortKey`、`TagMode`、`search_folders`、`search_videos`
- `tags.rs` — `list_tags`、`create_tag`、`delete_tag`、`set_rating`、`add_tags_to_videos`、`remove_tags_from_videos`、`set_rating_for_videos`
- `model.rs` — 新增 `TagRow`
- `lib.rs` — 注册新命令，`list_videos` 改为带标签

**前端（`src/`）**
- `api.ts` — 新增 `SearchOpts` / `SortKey` / `TagRow` 类型与 `search*`、`tag*` 方法
- `components/SearchBar.tsx` — 顶栏：搜索框、标签筛选、星级、排序、范围开关
- `components/VideoList.tsx` — 搜索时分组、多选、批量操作条
- `components/VideoDetail.tsx` — 右栏详情：星级、标签编辑、播放统计、播放记录
- `components/TagChips.tsx` — 标签 chip 与输入建议
- `styles.css` — 追加样式

---

## Task 1: 搜索的作用域与名称条件（递归 CTE 展开子树）

**Files:**
- Create: `src-tauri/src/query.rs`

- [ ] **Step 1: 写失败的测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Connection, i64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("电影/动作")).unwrap();
        std::fs::create_dir_all(root.join("电影/喜剧")).unwrap();
        std::fs::create_dir_all(root.join("纪录片")).unwrap();
        std::fs::write(root.join("电影/动作/a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("电影/喜剧/b.mp4"), vec![0u8; 20]).unwrap();
        std::fs::write(root.join("纪录片/c.mp4"), vec![0u8; 30]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();
        (dir, conn, pid)
    }

    fn opts(kw: &str) -> SearchOpts {
        SearchOpts {
            keywords: kw.split_whitespace().map(|s| s.to_lowercase()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn folder_name_match_brings_out_whole_subtree() {
        let (_d, conn, pid) = setup();
        let folders = search_folders(&conn, pid, &opts("动作")).unwrap();
        let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"动作"));
        assert!(!names.contains(&"喜剧"));
        assert!(!names.contains(&"电影"));

        let videos = search_videos(&conn, pid, &opts("动作")).unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].file_name, "a.mp4");
    }

    #[test]
    fn multiple_keywords_are_anded() {
        let (_d, conn, pid) = setup();
        assert_eq!(search_folders(&conn, pid, &opts("电影 动作")).unwrap().len(), 0);
        assert_eq!(search_folders(&conn, pid, &opts("电影")).unwrap().len(), 1);
    }

    #[test]
    fn no_keywords_means_no_folder_group() {
        let (_d, conn, pid) = setup();
        assert!(search_folders(&conn, pid, &opts("")).unwrap().is_empty());
        assert_eq!(search_videos(&conn, pid, &opts("")).unwrap().len(), 3);
    }
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test query::`
Expected: 编译失败，`cannot find function `search_folders``

- [ ] **Step 3: 实现 query.rs 骨架**

```rust
use rusqlite::Connection;

use crate::model::{FolderRow, VideoRow, i_to_bool};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagMode {
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Duration,
    LastOpened,
    OpenCount,
    TotalPlay,
    Rating,
}

#[derive(Debug, Clone)]
pub struct SearchOpts {
    pub keywords: Vec<String>,
    pub tag_ids: Vec<i64>,
    pub tag_mode: TagMode,
    pub min_rating: i32,
    pub unrated: bool,
    pub scope_folder_id: Option<i64>,
    pub sort: SortKey,
    pub sort_desc: bool,
}

impl Default for SearchOpts {
    fn default() -> Self {
        Self {
            keywords: Vec::new(),
            tag_ids: Vec::new(),
            tag_mode: TagMode::And,
            min_rating: 0,
            unrated: false,
            scope_folder_id: None,
            sort: SortKey::Name,
            sort_desc: false,
        }
    }
}

const FOLDER_COLS: &str = "id, project_id, parent_id, name, path, depth, size_bytes,
     total_size_bytes, video_count, total_video_count, mtime, missing";

pub fn folder_row(r: &rusqlite::Row) -> rusqlite::Result<FolderRow> {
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
}

/// 作用域 CTE：限定某个文件夹及其子孙；不限定则取项目内全部文件夹。
/// 返回的 SQL 里 `?1` 是「作用域 id 或 project_id」。
fn scope_cte(scope: Option<i64>) -> &'static str {
    match scope {
        Some(_) => {
            "scope(id) AS (
                SELECT id FROM folders WHERE id = ?1
                UNION ALL
                SELECT f.id FROM folders f JOIN scope s ON f.parent_id = s.id
             ),"
        }
        None => "scope(id) AS (SELECT id FROM folders WHERE project_id = ?1),",
    }
}

fn name_conditions(keywords: &[String]) -> String {
    if keywords.is_empty() {
        return "1=1".to_string();
    }
    keywords
        .iter()
        .map(|_| "LOWER(f.name) LIKE ?")
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// 命中名称的文件夹 + 它们的全部子孙。
/// 没有关键词时返回空（搜索结果的「文件夹」一组不显示）。
pub fn search_folders(
    conn: &Connection,
    project_id: i64,
    o: &SearchOpts,
) -> rusqlite::Result<Vec<FolderRow>> {
    if o.keywords.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "WITH RECURSIVE {}
         matched(id) AS (
             SELECT f.id FROM folders f
             WHERE f.project_id = ?2 AND f.missing = 0
               AND f.id IN (SELECT id FROM scope)
               AND {}
         ),
         subtree(id) AS (
             SELECT id FROM matched
             UNION ALL
             SELECT f.id FROM folders f JOIN subtree s ON f.parent_id = s.id
         )
         SELECT {FOLDER_COLS} FROM folders
         WHERE id IN (SELECT id FROM subtree) AND missing = 0
         ORDER BY depth, name",
        scope_cte(o.scope_folder_id),
        name_conditions(&o.keywords)
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    match o.scope_folder_id {
        Some(id) => params_vec.push(Box::new(id)),
        None => params_vec.push(Box::new(project_id)),
    }
    params_vec.push(Box::new(project_id));
    for kw in &o.keywords {
        params_vec.push(Box::new(format!("%{kw}%")));
    }
    let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();
    let rows = stmt.query_map(refs.as_slice(), folder_row)?;
    rows.collect::<rusqlite::Result<_>>()
}
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test query::`
Expected: 3 个测试 PASS

---

## Task 2: 搜索视频（标签筛选 AND/OR、星级、作用域）

**Files:**
- Modify: `src-tauri/src/query.rs`

- [ ] **Step 1: 写失败的测试**

```rust
fn tag_id(conn: &Connection, pid: i64, name: &str) -> i64 {
    conn.query_row(
        "SELECT id FROM tags WHERE project_id=?1 AND name=?2",
        params![pid, name],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn tag_filter_and_vs_or() {
    let (_d, conn, pid) = setup();
    crate::tags::create_tag(&conn, pid, "爽片").unwrap();
    crate::tags::create_tag(&conn, pid, "高清").unwrap();
    let t1 = tag_id(&conn, pid, "爽片");
    let t2 = tag_id(&conn, pid, "高清");

    let a = conn.query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| r.get::<_, i64>(0)).unwrap();
    let b = conn.query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| r.get::<_, i64>(0)).unwrap();
    crate::tags::add_tags_to_videos(&conn, &[a], &[t1, t2]).unwrap();
    crate::tags::add_tags_to_videos(&conn, &[b], &[t1]).unwrap();

    let mut o = opts("");
    o.tag_ids = vec![t1, t2];
    o.tag_mode = TagMode::And;
    let v = search_videos(&conn, pid, &o).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].file_name, "a.mp4");

    o.tag_mode = TagMode::Or;
    assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 2);
}

#[test]
fn rating_filter_picks_unrated_or_min() {
    let (_d, conn, pid) = setup();
    let a = conn.query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| r.get::<_, i64>(0)).unwrap();
    crate::tags::set_rating(&conn, a, 4).unwrap();

    let mut o = opts("");
    o.min_rating = 3;
    assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 1);

    let mut o = opts("");
    o.unrated = true;
    assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 2);
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test query::`
Expected: 编译失败，`cannot find function `search_videos``

- [ ] **Step 3: 实现**

追加到 `query.rs`：

```rust
pub fn video_row(r: &rusqlite::Row) -> rusqlite::Result<VideoRow> {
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
        tag_ids: Vec::new(),
        tag_names: Vec::new(),
    })
}

fn sort_expr(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "v.file_name",
        SortKey::Size => "v.size_bytes",
        SortKey::Duration => "v.duration_sec",
        SortKey::LastOpened => "v.last_opened_at",
        SortKey::OpenCount => "v.open_count",
        SortKey::TotalPlay => "v.total_play_sec",
        SortKey::Rating => "v.rating",
    }
}

const VIDEO_COLS: &str =
    "v.id, v.project_id, v.folder_id, v.file_name, v.path, v.ext, v.size_bytes, v.mtime,
     v.duration_sec, v.rating, v.last_opened_at, v.open_count, v.total_play_sec,
     v.resume_pos_sec, v.missing";

pub fn search_videos(
    conn: &Connection,
    project_id: i64,
    o: &SearchOpts,
) -> rusqlite::Result<Vec<VideoRow>> {
    let scope = scope_cte(o.scope_folder_id);
    let name_cond = name_conditions(&o.keywords);

    // 有名称关键词：视频必须落在「命中文件夹的子树」里；没有关键词：用整个作用域
    let (with_matched, folder_restrict) = if o.keywords.is_empty() {
        (String::new(), "v.folder_id IN (SELECT id FROM scope)".to_string())
    } else {
        (
            format!(
                "matched(id) AS (
                     SELECT f.id FROM folders f
                     WHERE f.project_id = ?2 AND f.missing = 0
                       AND f.id IN (SELECT id FROM scope)
                       AND {name_cond}
                 ),
                 subtree(id) AS (
                     SELECT id FROM matched
                     UNION ALL
                     SELECT f.id FROM folders f JOIN subtree s ON f.parent_id = s.id
                 ),"
            ),
            "v.folder_id IN (SELECT id FROM subtree)".to_string(),
        )
    };

    let mut conds = vec![folder_restrict];
    let mut extra: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    if !o.tag_ids.is_empty() {
        let list = o.tag_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        match o.tag_mode {
            TagMode::And => conds.push(format!(
                "(SELECT COUNT(DISTINCT vt.tag_id) FROM video_tags vt
                  WHERE vt.video_id = v.id AND vt.tag_id IN ({list})) = {}",
                o.tag_ids.len()
            )),
            TagMode::Or => conds.push(format!(
                "EXISTS (SELECT 1 FROM video_tags vt
                         WHERE vt.video_id = v.id AND vt.tag_id IN ({list}))"
            )),
        }
        for id in &o.tag_ids {
            extra.push(Box::new(*id));
        }
    }

    if o.unrated {
        conds.push("v.rating = 0".to_string());
    } else if o.min_rating > 0 {
        conds.push("v.rating >= ?".to_string());
        extra.push(Box::new(o.min_rating));
    }

    let dir = if o.sort_desc { "DESC" } else { "ASC" };
    let nulls_last = if o.sort == SortKey::Duration {
        "CASE WHEN v.duration_sec IS NULL THEN 1 ELSE 0 END ASC,"
    } else {
        ""
    };

    let sql = format!(
        "WITH RECURSIVE {scope}
         {with_matched}
         SELECT {VIDEO_COLS}
         FROM videos v
         WHERE v.project_id = ?2 AND v.missing = 0
           AND {}
         ORDER BY {nulls_last} {} {dir}, v.file_name ASC",
        conds.join(" AND "),
        sort_expr(o.sort),
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    match o.scope_folder_id {
        Some(id) => params_vec.push(Box::new(id)),
        None => params_vec.push(Box::new(project_id)),
    }
    params_vec.push(Box::new(project_id));
    for kw in &o.keywords {
        params_vec.push(Box::new(format!("%{kw}%")));
    }
    for e in &extra {
        params_vec.push(Box::new(e.as_ref()));
    }
    let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();
    let rows = stmt.query_map(refs.as_slice(), video_row)?;
    rows.collect::<rusqlite::Result<_>>()
}
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test query::`
Expected: 5 个测试 PASS

---

## Task 3: 标签与星级服务

**Files:**
- Create: `src-tauri/src/tags.rs`
- Modify: `src-tauri/src/model.rs`（加 `TagRow`）

- [ ] **Step 1: 给 model.rs 追加 TagRow**

```rust
#[derive(Debug, Clone, Serialize)]
pub struct TagRow {
    pub id: i64,
    pub name: String,
    pub count: i64,
}
```

- [ ] **Step 2: 写失败的测试**

创建 `src-tauri/src/tags.rs`：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Connection, i64, i64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("a.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();
        let vid = conn.query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0)).unwrap();
        (dir, conn, pid, vid)
    }

    #[test]
    fn create_tag_is_unique_per_project() {
        let (_d, conn, pid, _v) = setup();
        let id = create_tag(&conn, pid, "喜剧").unwrap();
        assert!(id > 0);
        let dup = create_tag(&conn, pid, "喜剧").unwrap();
        assert_eq!(dup, id, "重复创建应返回同一个 id");
    }

    #[test]
    fn add_and_remove_tags_update_video_tags() {
        let (_d, conn, pid, vid) = setup();
        let t = create_tag(&conn, pid, "蓝光").unwrap();
        add_tags_to_videos(&conn, &[vid], &[t]).unwrap();
        assert_eq!(video_tag_ids(&conn, vid).unwrap(), vec![t]);
        remove_tags_from_videos(&conn, &[vid], &[t]).unwrap();
        assert!(video_tag_ids(&conn, vid).unwrap().is_empty());
    }

    #[test]
    fn batch_add_tags_is_idempotent() {
        let (_d, conn, pid, vid) = setup();
        let t = create_tag(&conn, pid, "4K").unwrap();
        add_tags_to_videos(&conn, &[vid], &[t]).unwrap();
        add_tags_to_videos(&conn, &[vid], &[t]).unwrap();
        assert_eq!(video_tag_ids(&conn, vid).unwrap().len(), 1);
    }

    #[test]
    fn rating_is_clamped_to_zero_through_five() {
        let (_d, conn, _pid, vid) = setup();
        set_rating(&conn, vid, 9).unwrap();
        let r: i32 = conn.query_row("SELECT rating FROM videos WHERE id=?1", params![vid], |r| r.get(0)).unwrap();
        assert_eq!(r, 5);
        set_rating(&conn, vid, -1).unwrap();
        let r: i32 = conn.query_row("SELECT rating FROM videos WHERE id=?1", params![vid], |r| r.get(0)).unwrap();
        assert_eq!(r, 0);
    }
}
```

- [ ] **Step 3: 运行确认失败**

Run: `cd src-tauri && cargo test tags::`
Expected: 编译失败，`cannot find function `create_tag``

- [ ] **Step 4: 实现 tags.rs**

```rust
use rusqlite::{params, Connection};

use crate::model::TagRow;

pub fn create_tag(conn: &Connection, project_id: i64, name: &str) -> rusqlite::Result<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName("标签名不能为空".into()));
    }
    conn.execute(
        "INSERT OR IGNORE INTO tags (project_id, name) VALUES (?1, ?2)",
        params![project_id, name],
    )?;
    conn.query_row(
        "SELECT id FROM tags WHERE project_id = ?1 AND name = ?2",
        params![project_id, name],
        |r| r.get(0),
    )
}

pub fn list_tags(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<TagRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, COUNT(vt.video_id) AS cnt
         FROM tags t
         LEFT JOIN video_tags vt ON vt.tag_id = t.id
         WHERE t.project_id = ?1
         GROUP BY t.id
         ORDER BY cnt DESC, t.name",
    )?;
    let rows = stmt.query_map(params![project_id], |r| {
        Ok(TagRow { id: r.get(0)?, name: r.get(1)?, count: r.get(2)? })
    })?;
    rows.collect()
}

pub fn delete_tag(conn: &Connection, tag_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM tags WHERE id = ?1", params![tag_id])?;
    Ok(())
}

pub fn video_tag_ids(conn: &Connection, video_id: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt =
        conn.prepare("SELECT tag_id FROM video_tags WHERE video_id = ?1 ORDER BY tag_id")?;
    let rows = stmt.query_map(params![video_id], |r| r.get(0))?;
    rows.collect()
}

/// 批量给视频加标签，返回每个视频当前的标签名列表（供前端刷新）。
pub fn add_tags_to_videos(
    conn: &Connection,
    video_ids: &[i64],
    tag_ids: &[i64],
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        for t in tag_ids {
            tx.execute(
                "INSERT OR IGNORE INTO video_tags (video_id, tag_id) VALUES (?1, ?2)",
                params![v, t],
            )?;
        }
    }
    tx.commit()
}

pub fn remove_tags_from_videos(
    conn: &Connection,
    video_ids: &[i64],
    tag_ids: &[i64],
) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        for t in tag_ids {
            tx.execute(
                "DELETE FROM video_tags WHERE video_id = ?1 AND tag_id = ?2",
                params![v, t],
            )?;
        }
    }
    tx.commit()
}

pub fn set_rating(conn: &Connection, video_id: i64, rating: i32) -> rusqlite::Result<()> {
    let rating = rating.clamp(0, 5);
    conn.execute("UPDATE videos SET rating = ?1 WHERE id = ?2", params![rating, video_id])?;
    Ok(())
}

pub fn set_rating_for_videos(
    conn: &Connection,
    video_ids: &[i64],
    rating: i32,
) -> rusqlite::Result<()> {
    let rating = rating.clamp(0, 5);
    let tx = conn.unchecked_transaction()?;
    for v in video_ids {
        tx.execute("UPDATE videos SET rating = ?1 WHERE id = ?2", params![rating, v])?;
    }
    tx.commit()
}
```

- [ ] **Step 5: 运行确认通过**

Run: `cd src-tauri && cargo test`
Expected: 13 个测试 PASS

---

## Task 4: 把标签带进视频行、注册新命令

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Modify: `src-tauri/src/model.rs`（`VideoRow` 加 `tag_ids` / `tag_names`）

- [ ] **Step 1: 给 VideoRow 加两个字段**

在 `model.rs` 的 `VideoRow` 末尾追加：

```rust
    #[serde(rename = "tagIds")]
    pub tag_ids: Vec<i64>,
    #[serde(rename = "tagNames")]
    pub tag_names: Vec<String>,
```

- [ ] **Step 2: 写一个查询标签的辅助函数**

在 `lib.rs` 顶部加：

```rust
/// 一次取出项目里「视频 -> 标签」的映射，避免 N+1 查询。
fn tag_map(conn: &Connection) -> rusqlite::Result<HashMap<i64, (Vec<i64>, Vec<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT vt.video_id, vt.tag_id, t.name
         FROM video_tags vt JOIN tags t ON t.id = vt.tag_id
         ORDER BY vt.video_id, t.name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut m: HashMap<i64, (Vec<i64>, Vec<String>)> = HashMap::new();
    for row in rows {
        let (vid, tid, name) = row?;
        let e = m.entry(vid).or_default();
        e.0.push(tid);
        e.1.push(name);
    }
    Ok(m)
}
```

- [ ] **Step 3: 改 `video_row` 与 `list_videos`**

把 `lib.rs` 里的 `video_row` 改为接受标签映射（简化做法：新增一个 `video_row_with_tags`）：

```rust
fn video_row_with_tags(
    r: &rusqlite::Row,
    tags: &HashMap<i64, (Vec<i64>, Vec<String>)>,
) -> rusqlite::Result<VideoRow> {
    let id: i64 = r.get(0)?;
    let (tag_ids, tag_names) = tags.get(&id).cloned().unwrap_or_default();
    Ok(VideoRow {
        id,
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
        tag_ids,
        tag_names,
    })
}
```

并把 `list_videos` 里两处 `stmt.query_map(..., video_row)` 改为先取 `tag_map(&conn)?` 再用 `video_row_with_tags`。

- [ ] **Step 4: 注册新命令**

在 `lib.rs` 追加：

```rust
#[tauri::command]
fn search(
    state: State<AppState>,
    keywords: String,
    tag_ids: Vec<i64>,
    tag_mode: String,
    min_rating: i32,
    unrated: bool,
    scope_folder_id: Option<i64>,
    sort: String,
    sort_desc: bool,
) -> Result<SearchResults, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let project_id: i64 = conn
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;

    let opts = query::SearchOpts {
        keywords: keywords.split_whitespace().map(|s| s.to_lowercase()).collect(),
        tag_ids,
        tag_mode: if tag_mode == "or" { query::TagMode::Or } else { query::TagMode::And },
        min_rating,
        unrated,
        scope_folder_id,
        sort: parse_sort(&sort),
        sort_desc,
    };

    let folders = query::search_folders(&conn, project_id, &opts).map_err(|e| e.to_string())?;
    let mut videos = query::search_videos(&conn, project_id, &opts).map_err(|e| e.to_string())?;
    let tags = tag_map(&conn).map_err(|e| e.to_string())?;
    for v in &mut videos {
        let (ids, names) = tags.get(&v.id).cloned().unwrap_or_default();
        v.tag_ids = ids;
        v.tag_names = names;
    }
    Ok(SearchResults { folders, videos })
}

fn parse_sort(s: &str) -> query::SortKey {
    match s {
        "size" => query::SortKey::Size,
        "duration" => query::SortKey::Duration,
        "last_opened" => query::SortKey::LastOpened,
        "open_count" => query::SortKey::OpenCount,
        "total_play" => query::SortKey::TotalPlay,
        "rating" => query::SortKey::Rating,
        _ => query::SortKey::Name,
    }
}

#[derive(Serialize)]
struct SearchResults {
    folders: Vec<FolderRow>,
    videos: Vec<VideoRow>,
}

#[tauri::command]
fn list_tags(state: State<AppState>) -> Result<Vec<TagRow>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let project_id: i64 = conn
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    tags::list_tags(&conn, project_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn create_tag(state: State<AppState>, name: String) -> Result<TagRow, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let project_id: i64 = conn
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let id = tags::create_tag(&conn, project_id, &name).map_err(|e| e.to_string())?;
    Ok(TagRow { id, name, count: 0 })
}

#[tauri::command]
fn delete_tag(state: State<AppState>, tag_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::delete_tag(&conn, tag_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_rating(state: State<AppState>, video_id: i64, rating: i32) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_rating(&conn, video_id, rating).map_err(|e| e.to_string())
}

#[tauri::command]
fn add_tags_to_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    tag_ids: Vec<i64>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::add_tags_to_videos(&conn, &video_ids, &tag_ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_tags_from_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    tag_ids: Vec<i64>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::remove_tags_from_videos(&conn, &video_ids, &tag_ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_rating_for_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    rating: i32,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_rating_for_videos(&conn, &video_ids, rating).map_err(|e| e.to_string())
}

/// 清理已丢失项：物理删除所有 missing=1 的视频及其标签、播放日志。需二次确认（前端弹框）。
#[tauri::command]
fn purge_missing(state: State<AppState>) -> Result<ScanStats, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let project_id: i64 = conn
        .query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM video_tags WHERE video_id IN (SELECT id FROM videos WHERE project_id = ?1 AND missing = 1)",
        params![project_id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM play_logs WHERE video_id IN (SELECT id FROM videos WHERE project_id = ?1 AND missing = 1)",
        params![project_id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM videos WHERE project_id = ?1 AND missing = 1",
        params![project_id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM folders WHERE project_id = ?1 AND missing = 1", params![project_id])
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(ScanStats::default())
}
```

- [ ] **Step 5: 把新命令加进 generate_handler**

在 `run()` 的 `generate_handler![...]` 列表末尾追加：

```rust
            search,
            list_tags,
            create_tag,
            delete_tag,
            set_rating,
            add_tags_to_videos,
            remove_tags_from_videos,
            set_rating_for_videos,
            purge_missing
```

- [ ] **Step 6: 编译 + 回归测试**

Run: `cd src-tauri && cargo check && cargo test`
Expected: `Finished`，13 个测试 PASS

---

## Task 5: 前端 API 扩展

**Files:**
- Modify: `src/api.ts`

- [ ] **Step 1: 追加类型与方法**

在 `src/api.ts` 末尾追加：

```ts
export interface TagRow {
  id: number;
  name: string;
  count: number;
}

export interface SearchResults {
  folders: FolderRow[];
  videos: VideoRow[];
}

export type SortKey =
  | "name"
  | "size"
  | "duration"
  | "last_opened"
  | "open_count"
  | "total_play"
  | "rating";

export interface SearchParams {
  keywords: string;
  tagIds: number[];
  tagMode: "and" | "or";
  minRating: number;
  unrated: boolean;
  scopeFolderId: number | null;
  sort: SortKey;
  sortDesc: boolean;
}

export const api = {
  // ……计划 1 已有的方法保持不变……
  search: (p: SearchParams) =>
    invoke<SearchResults>("search", {
      keywords: p.keywords,
      tagIds: p.tagIds,
      tagMode: p.tagMode,
      minRating: p.minRating,
      unrated: p.unrated,
      scopeFolderId: p.scopeFolderId,
      sort: p.sort,
      sortDesc: p.sortDesc,
    }),
  listTags: () => invoke<TagRow[]>("list_tags"),
  createTag: (name: string) => invoke<TagRow>("create_tag", { name }),
  deleteTag: (tagId: number) => invoke<void>("delete_tag", { tagId }),
  setRating: (videoId: number, rating: number) =>
    invoke<void>("set_rating", { videoId, rating }),
  addTagsToVideos: (videoIds: number[], tagIds: number[]) =>
    invoke<void>("add_tags_to_videos", { videoIds, tagIds }),
  removeTagsFromVideos: (videoIds: number[], tagIds: number[]) =>
    invoke<void>("remove_tags_from_videos", { videoIds, tagIds }),
  setRatingForVideos: (videoIds: number[], rating: number) =>
    invoke<void>("set_rating_for_videos", { videoIds, rating }),
  purgeMissing: () => invoke<void>("purge_missing"),
};
```

> 注意：原来 `export const api = { ... }` 已经存在，这里改成**在同一个对象里追加**这些键，不要重复声明 `api`。

- [ ] **Step 2: VideoRow 类型补两个字段**

在 `VideoRow` 接口末尾追加：

```ts
  tagIds: number[];
  tagNames: string[];
```

- [ ] **Step 3: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

---

## Task 6: 顶栏 SearchBar

**Files:**
- Create: `src/components/SearchBar.tsx`
- Modify: `src/pages/LibraryPage.tsx`

- [ ] **Step 1: 写 SearchBar.tsx**

```tsx
import { useEffect, useState } from "react";
import { api, type SearchParams, type SortKey, type TagRow } from "../api";

const SORTS: { key: SortKey; label: string }[] = [
  { key: "name", label: "名称" },
  { key: "size", label: "大小" },
  { key: "duration", label: "时长" },
  { key: "last_opened", label: "最后打开" },
  { key: "open_count", label: "打开次数" },
  { key: "total_play", label: "累计播放" },
  { key: "rating", label: "星级" },
];

export default function SearchBar({
  params,
  onChange,
  scopeFolderId,
}: {
  params: SearchParams;
  onChange: (p: SearchParams) => void;
  scopeFolderId: number | null;
}) {
  const [tags, setTags] = useState<TagRow[]>([]);

  useEffect(() => {
    api.listTags().then(setTags).catch(() => setTags([]));
  }, [params.tagIds]);

  const toggleTag = (id: number) => {
    const next = params.tagIds.includes(id)
      ? params.tagIds.filter((t) => t !== id)
      : [...params.tagIds, id];
    onChange({ ...params, tagIds: next });
  };

  return (
    <div className="searchbar">
      <input
        className="kw"
        value={params.keywords}
        placeholder="搜索文件夹或视频名，多个词用空格"
        onChange={(e) => onChange({ ...params, keywords: e.currentTarget.value })}
      />

      <div className="tags">
        {tags.map((t) => (
          <button
            key={t.id}
            className={`chip${params.tagIds.includes(t.id) ? " on" : ""}`}
            onClick={() => toggleTag(t.id)}
            title={`${t.count} 个视频`}
          >
            {t.name}
          </button>
        ))}
        {tags.length === 0 && <span className="muted">暂无标签</span>}
      </div>

      <label className="muted">
        <input
          type="checkbox"
          checked={params.tagMode === "or"}
          onChange={(e) => onChange({ ...params, tagMode: e.currentTarget.checked ? "or" : "and" })}
        />
        任一标签
      </label>

      <select
        value={params.unrated ? "unrated" : String(params.minRating)}
        onChange={(e) => {
          const v = e.currentTarget.value;
          if (v === "unrated") onChange({ ...params, unrated: true });
          else onChange({ ...params, unrated: false, minRating: Number(v) });
        }}
      >
        <option value="0">全部星级</option>
        <option value="1">≥ 1 星</option>
        <option value="2">≥ 2 星</option>
        <option value="3">≥ 3 星</option>
        <option value="4">≥ 4 星</option>
        <option value="5">5 星</option>
        <option value="unrated">未评分</option>
      </select>

      <select
        value={params.sort}
        onChange={(e) => onChange({ ...params, sort: e.currentTarget.value as SortKey })}
      >
        {SORTS.map((s) => (
          <option key={s.key} value={s.key}>
            {s.label}
          </option>
        ))}
      </select>
      <button
        onClick={() => onChange({ ...params, sortDesc: !params.sortDesc })}
        title="切换升序/降序"
      >
        {params.sortDesc ? "↓" : "↑"}
      </button>

      <label className="muted">
        <input
          type="checkbox"
          checked={scopeFolderId !== null}
          onChange={(e) =>
            onChange({ ...params, scopeFolderId: e.currentTarget.checked ? scopeFolderId : null })
          }
        />
        只在当前文件夹内搜
      </label>
    </div>
  );
}
```

- [ ] **Step 2: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

---

## Task 7: LibraryPage 接入搜索状态

**Files:**
- Modify: `src/pages/LibraryPage.tsx`

- [ ] **Step 1: 用下面的内容替换 LibraryPage.tsx**

```tsx
import { useEffect, useState } from "react";
import { api, type FolderRow, type ProjectRow, type ScanStats, type SearchParams, type VideoRow } from "../api";
import FolderTree from "../components/FolderTree";
import VideoList from "../components/VideoList";
import SearchBar from "../components/SearchBar";
import VideoDetail from "../components/VideoDetail";

export const emptyParams = (): SearchParams => ({
  keywords: "",
  tagIds: [],
  tagMode: "and",
  minRating: 0,
  unrated: false,
  scopeFolderId: null,
  sort: "name",
  sortDesc: false,
});

export default function LibraryPage({
  project,
  onClose,
}: {
  project: ProjectRow;
  onClose: () => void;
}) {
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const [activeFolder, setActiveFolder] = useState<number | null>(null);
  const [params, setParams] = useState<SearchParams>(emptyParams());
  const [scanning, setScanning] = useState(false);
  const [notice, setNotice] = useState("");

  useEffect(() => {
    api.listFolders().then(setFolders).catch((e) => setNotice(String(e)));
  }, []);

  const rescan = async () => {
    setScanning(true);
    setNotice("");
    try {
      const s: ScanStats = await api.rescan();
      const f = await api.listFolders();
      setFolders(f);
      if (s.skipped_inaccessible > 0) {
        setNotice(`跳过 ${s.skipped_inaccessible} 个无法访问的文件夹`);
      }
    } catch (e) {
      setNotice(String(e));
    } finally {
      setScanning(false);
    }
  };

  const selectFolder = (id: number | null) => {
    setActiveFolder(id);
    setParams((p) => ({ ...p, scopeFolderId: id }));
  };

  const purge = async () => {
    if (!window.confirm("永久删除所有已丢失的视频及其标签和播放记录？此操作不可撤销。")) return;
    await api.purgeMissing().catch((e) => setNotice(String(e)));
    await rescan();
  };

  return (
    <div className="library">
      <header>
        <b>{project.name}</b>
        <span className="muted">{project.root_path}</span>
        <button onClick={rescan} disabled={scanning}>
          {scanning ? "扫描中…" : "重新扫描"}
        </button>
        <button onClick={purge}>清理已丢失项</button>
        <button onClick={onClose}>关闭项目</button>
      </header>
      <SearchBar params={params} onChange={setParams} scopeFolderId={activeFolder} />
      {notice && <div className="notice">{notice}</div>}
      <div className="body">
        <aside className="col-tree">
          <FolderTree folders={folders} activeId={activeFolder} onSelect={selectFolder} />
        </aside>
        <main className="col-list">
          <VideoList
            key={activeFolder ?? "all"}
            folderId={activeFolder}
            params={params}
          />
        </main>
        <section className="col-player">
          <VideoDetail
            video={null}
            onChanged={async () => {
              await rescan();
            }}
          />
        </section>
      </div>
    </div>
  );
}
```

- [ ] **Step 2: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

---

## Task 8: 视频列表（搜索分组、多选、批量操作条）

**Files:**
- Modify: `src/components/VideoList.tsx`

- [ ] **Step 1: 用下面的内容替换 VideoList.tsx**

```tsx
import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  api,
  formatSize,
  formatTime,
  type FolderRow,
  type SearchParams,
  type TagRow,
  type VideoRow,
} from "../api";

export default function VideoList({
  folderId,
  params,
}: {
  folderId: number | null;
  params: SearchParams;
}) {
  const [videos, setVideos] = useState<VideoRow[]>([]);
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [tags, setTags] = useState<TagRow[]>([]);
  const [active, setActive] = useState<VideoRow | null>(null);
  const parentRef = useRef<HTMLDivElement>(null);

  const searching =
    params.keywords.trim() !== "" || params.tagIds.length > 0 || params.minRating > 0 || params.unrated;

  useEffect(() => {
    let alive = true;
    const load = async () => {
      if (searching) {
        const r = await api.search(params);
        if (!alive) return;
        setFolders(r.folders);
        setVideos(r.videos);
      } else {
        const v = await api.listVideos(folderId);
        if (!alive) return;
        setFolders([]);
        setVideos(v);
      }
    };
    load().catch(() => {
      if (alive) {
        setFolders([]);
        setVideos([]);
      }
    });
    api.listTags().then(setTags).catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [folderId, params]);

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

  const batchAdd = async (tagIds: number[]) => {
    await api.addTagsToVideos([...selected], tagIds);
    const v = searching ? (await api.search(params)).videos : await api.listVideos(folderId);
    setVideos(v);
    setSelected(new Set());
  };

  const batchRemove = async (tagIds: number[]) => {
    await api.removeTagsFromVideos([...selected], tagIds);
    const v = searching ? (await api.search(params)).videos : await api.listVideos(folderId);
    setVideos(v);
    setSelected(new Set());
  };

  const batchRate = async (rating: number) => {
    await api.setRatingForVideos([...selected], rating);
    const v = searching ? (await api.search(params)).videos : await api.listVideos(folderId);
    setVideos(v);
  };

  const refreshActive = async () => {
    if (!active) return;
    const v = (await api.listVideos(active.folder_id)).find((x) => x.id === active.id);
    setActive(v ?? null);
  };

  return (
    <div className="list">
      <div className="list-head">
        <span>{videos.length} 个视频</span>
        {selected.size > 0 && <span className="muted">已选 {selected.size} 个</span>}
      </div>

      {folders.length > 0 && (
        <div className="group">
          <div className="group-title">文件夹</div>
          {folders.map((f) => (
            <div key={f.id} className="folder-hit">
              <span className="name">{f.name}</span>
              <span className="muted">
                {f.path} · {f.total_video_count} 个 · {formatSize(f.total_size_bytes)}
              </span>
            </div>
          ))}
        </div>
      )}

      {selected.size > 0 && (
        <div className="batchbar">
          <span>批量：</span>
          {tags.map((t) => (
            <button key={t.id} className="chip" onClick={() => batchAdd([t.id])}>
              + {t.name}
            </button>
          ))}
          {[1, 2, 3, 4, 5].map((r) => (
            <button key={r} onClick={() => batchRate(r)}>
              {r} 星
            </button>
          ))}
          <button onClick={() => batchRate(0)}>清空星级</button>
          <button onClick={() => setSelected(new Set())}>取消选择</button>
        </div>
      )}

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
                onDoubleClick={() => setActive(v)}
              >
                <input
                  type="checkbox"
                  checked={selected.has(v.id)}
                  onClick={(e) => e.stopPropagation()}
                  onChange={() => toggle(v.id)}
                />
                <span className="star" title={`${v.rating} 星`}>
                  {"★".repeat(v.rating) || "—"}
                </span>
                <span className="fname">{v.file_name}</span>
                <span className="muted">
                  {v.duration_sec != null ? formatTime(v.duration_sec) : "--:--"}
                </span>
                <span className="muted">{formatSize(v.size_bytes)}</span>
                <span className="muted tags-cell">{v.tagNames.join("、")}</span>
                <span className="muted">{v.open_count} 次</span>
              </div>
            );
          })}
        </div>
      </div>

      {active && (
        <div className="detail-drawer">
          <div className="detail-head">
            <b>{active.file_name}</b>
            <button onClick={() => setActive(null)}>×</button>
          </div>
          <div className="muted" style={{ padding: "0 10px 6px" }}>
            {active.path}
          </div>
          <div style={{ padding: "0 10px" }}>
            <button onClick={() => setActive(null)}>关闭详情</button>
            <span className="muted">
              {" "}
              打开 {active.open_count} 次 · 累计观看 {formatTime(active.total_play_sec)}
            </span>
          </div>
        </div>
      )}
    </div>
  );
}
```

- [ ] **Step 2: 追加样式**

在 `src/styles.css` 末尾追加：

```css
.searchbar { display: flex; align-items: center; gap: 8px; padding: 6px 12px; background: #202027; border-bottom: 1px solid #2a2a30; flex-wrap: wrap; }
.searchbar .kw { flex: 1; min-width: 220px; padding: 5px 8px; background: #141418; color: #e6e6e6; border: 1px solid #34343c; }
.searchbar .tags { display: flex; gap: 4px; flex-wrap: wrap; }
.chip { padding: 2px 8px; border-radius: 10px; border: 1px solid #3a3a44; background: #232329; color: #cfcfd6; font-size: 12px; }
.chip.on { background: #2f4a6d; border-color: #4a7bb5; color: #fff; }
.group { border-bottom: 1px solid #2a2a30; }
.group-title { padding: 4px 10px; font-size: 12px; color: #8a8a93; background: #202027; }
.folder-hit { display: grid; padding: 4px 10px; gap: 2px; }
.batchbar { display: flex; align-items: center; gap: 4px; padding: 6px 10px; background: #2f3a4d; flex-wrap: wrap; }
.v-row { grid-template-columns: 20px 50px 1fr 60px 90px 1fr 56px; }
.v-row .tags-cell { overflow: hidden; text-overflow: ellipsis; }
.detail-drawer { border-top: 1px solid #2a2a30; background: #202027; padding: 8px 0; }
.detail-head { display: flex; justify-content: space-between; align-items: center; padding: 0 10px 6px; }
```

- [ ] **Step 3: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

---

## Task 9: 右栏详情（星级、标签编辑、播放记录）

**Files:**
- Create: `src/components/TagChips.tsx`
- Create: `src/components/VideoDetail.tsx`

- [ ] **Step 1: 写 TagChips.tsx**

```tsx
import { useEffect, useState } from "react";
import { api, type TagRow } from "../api";

export default function TagChips({
  videoId,
  selected,
  onChanged,
}: {
  videoId: number;
  selected: number[];
  onChanged: () => void;
}) {
  const [tags, setTags] = useState<TagRow[]>([]);
  const [input, setInput] = useState("");

  const reload = () => api.listTags().then(setTags).catch(() => undefined);

  useEffect(() => {
    reload();
  }, [videoId]);

  const addByName = async (name: string) => {
    const t = await api.createTag(name);
    await api.addTagsToVideos([videoId], [t.id]);
    setInput("");
    reload();
    onChanged();
  };

  const remove = async (tagId: number) => {
    await api.removeTagsFromVideos([videoId], [tagId]);
    reload();
    onChanged();
  };

  const suggestions = tags.filter(
    (t) => !selected.includes(t.id) && input && t.name.toLowerCase().includes(input.toLowerCase()),
  );

  return (
    <div className="tagchips">
      {tags
        .filter((t) => selected.includes(t.id))
        .map((t) => (
          <button key={t.id} className="chip on" onClick={() => remove(t.id)}>
            {t.name} ×
          </button>
        ))}

      <input
        value={input}
        placeholder="加标签"
        onChange={(e) => setInput(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && input.trim()) addByName(input.trim());
        }}
      />
      {suggestions.length > 0 && (
        <div className="suggest">
          {suggestions.slice(0, 6).map((t) => (
            <button key={t.id} onClick={() => addByName(t.name)}>
              {t.name}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
```

- [ ] **Step 2: 写 VideoDetail.tsx**

```tsx
import { useEffect, useState } from "react";
import { api, formatSize, formatTime, type VideoRow } from "../api";
import TagChips from "./TagChips";

interface PlayLog {
  id: number;
  opened_at: number;
  closed_at: number | null;
  play_sec: number;
  start_pos_sec: number;
  end_pos_sec: number;
}

export default function VideoDetail({
  video,
  onChanged,
}: {
  video: VideoRow | null;
  onChanged: () => Promise<void>;
}) {
  const [logs, setLogs] = useState<PlayLog[]>([]);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    setLogs([]);
    setTick((t) => t + 1);
  }, [video?.id]);

  if (!video) {
    return <div className="muted detail-empty">双击视频查看详情</div>;
  }

  const setRating = async (r: number) => {
    await api.setRating(video.id, r);
    await onChanged();
    setTick((t) => t + 1);
  };

  return (
    <div className="detail">
      <div className="detail-title">{video.file_name}</div>
      <div className="muted">{video.path}</div>

      <div className="row">
        <span>星级</span>
        {[0, 1, 2, 3, 4, 5].map((r) => (
          <button
            key={r}
            className={video.rating === r ? "on" : ""}
            onClick={() => setRating(r)}
            title={r === 0 ? "清除评分" : `${r} 星`}
          >
            {r === 0 ? "—" : "★".repeat(r)}
          </button>
        ))}
      </div>

      <div className="row">
        <span>标签</span>
        <TagChips
          key={`${video.id}-${tick}`}
          videoId={video.id}
          selected={video.tagIds}
          onChanged={async () => {
            await onChanged();
            setTick((t) => t + 1);
          }}
        />
      </div>

      <dl className="stats">
        <dt>大小</dt>
        <dd>{formatSize(video.size_bytes)}</dd>
        <dt>时长</dt>
        <dd>{video.duration_sec != null ? formatTime(video.duration_sec) : "未探测"}</dd>
        <dt>打开次数</dt>
        <dd>{video.open_count}</dd>
        <dt>累计观看</dt>
        <dd>{formatTime(video.total_play_sec)}</dd>
        <dt>续播位置</dt>
        <dd>{formatTime(video.resume_pos_sec)}</dd>
      </dl>

      <div className="logs">
        <div className="muted">播放记录</div>
        {logs.length === 0 && <div className="muted">计划 3 接入</div>}
      </div>
    </div>
  );
}
```

- [ ] **Step 3: 追加样式**

```css
.detail { padding: 10px; overflow: auto; height: 100%; }
.detail-empty { padding: 16px; }
.detail-title { font-weight: 600; margin-bottom: 4px; }
.detail .row { display: flex; align-items: center; gap: 6px; margin: 10px 0; flex-wrap: wrap; }
.detail .row > span { width: 40px; color: #8a8a93; font-size: 12px; }
.detail .row button { background: #232329; border: 1px solid #34343c; color: #cfcfd6; padding: 2px 8px; }
.detail .row button.on { background: #2f4a6d; color: #fff; }
.stats { display: grid; grid-template-columns: 70px 1fr; gap: 4px 8px; margin: 12px 0; font-size: 13px; }
.stats dt { color: #8a8a93; }
.logs { margin-top: 12px; display: grid; gap: 4px; }
.tagchips { display: flex; gap: 4px; flex-wrap: wrap; align-items: center; position: relative; }
.tagchips input { background: #141418; color: #e6e6e6; border: 1px solid #34343c; padding: 2px 6px; width: 90px; }
.tagchips .suggest { position: absolute; top: 100%; left: 0; background: #232329; border: 1px solid #34343c; display: grid; z-index: 5; }
.tagchips .suggest button { text-align: left; background: none; border: 0; color: inherit; padding: 4px 8px; }
```

- [ ] **Step 4: 类型检查**

Run: `npx tsc --noEmit`
Expected: 退出码 0

- [ ] **Step 5: 把详情接回 LibraryPage**

把 `LibraryPage.tsx` 右栏的 `<VideoDetail video={null} .../>` 改为由列表选中驱动。做法：在 `LibraryPage` 里加 `const [detail, setDetail] = useState<VideoRow | null>(null)`，给 `VideoList` 增加 `onPick={setDetail}` 属性（`VideoList` 里 `onDoubleClick` 时同时调用 `onPick?.(v)`），右栏渲染 `<VideoDetail video={detail} onChanged={rescan} />`。

---

## Task 10: 计划 2 手动验收

- [ ] **逐条操作并记录结果**

1. 搜一个文件夹名 → 结果分「文件夹」「视频」两组，该文件夹及其所有子孙文件夹、子孙视频都出现
2. 搜一个视频文件名 → 视频出现在「视频」组
3. 输入两个关键词（空格分隔）→ 只显示同时包含两者的
4. 给两个视频打同一个标签 → 点该标签 → 跨文件夹列出这两个视频
5. 打两个标签，分别点在两个视频上 → 筛选切到「任一标签」应列出 2 个；切回「同时带有」应为 0 个
6. 设一个视频 4 星 → 星级筛选选「≥ 4 星」只剩它；选「未评分」列出其余
7. 排序切到「大小」并切方向 → 顺序随之变化；切到「时长」→ 未探测到时长的排在最后
8. 左侧选中一个文件夹 → 打开「只在当前文件夹内搜」→ 搜父文件夹名应无结果
9. 选中 3 个视频 → 批量操作条出现 → 批量加一个标签 → 三个视频都带上
10. 右栏详情里点星星、加标签、删标签 → 中栏列表的星级与标签列同步刷新
11. 删除一个视频文件 → 重新扫描 → 点「清理已丢失项」→ 数据库里该视频与它的标签、播放记录一起消失

- [ ] **全部通过后**，计划 2 完成，进入计划 3

---

## 交给计划 3 的东西

- `VideoDetail` 里「播放记录」仍是占位，计划 3 接真实数据
- `duration_sec` / `total_play_sec` / `resume_pos_sec` 都还是初始值，计划 3 回填
- 播放器区仍是占位，计划 3 接入 mpv
- 上一集 / 下一集还没做（计划 3）
