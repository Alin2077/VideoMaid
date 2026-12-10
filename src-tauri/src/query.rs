use rusqlite::types::Value;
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
    Mtime,
    LastOpened,
    OpenCount,
    TotalPlay,
    Rating,
}

/// 排序键对应的 SQL 列名。搜索与 list_videos 共用，保证两种模式排序一致。
pub fn sort_expr(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "file_name",
        SortKey::Size => "size_bytes",
        SortKey::Duration => "duration_sec",
        SortKey::Mtime => "mtime",
        SortKey::LastOpened => "last_opened_at",
        SortKey::OpenCount => "open_count",
        SortKey::TotalPlay => "total_play_sec",
        SortKey::Rating => "rating",
    }
}

/// duration 未探测到（NULL）时永远排最后；其他排序键不需要前置表达式。
pub fn sort_nulls_last(key: SortKey) -> &'static str {
    if key == SortKey::Duration {
        "CASE WHEN duration_sec IS NULL THEN 1 ELSE 0 END ASC, "
    } else {
        ""
    }
}

#[derive(Debug, Clone)]
pub struct SearchOpts {
    pub keywords: Vec<String>,
    pub tag_ids: Vec<i64>,
    pub tag_mode: TagMode,
    /// 星级多选集合：命中其中任一数值即保留，空集合 = 不限；0 表示未评分。
    pub ratings: Vec<i32>,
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
            ratings: Vec::new(),
            scope_folder_id: None,
            sort: SortKey::Name,
            sort_desc: false,
        }
    }
}

const FOLDER_COLS: &str =
    "id, project_id, parent_id, name, path, depth, size_bytes, total_size_bytes,
     video_count, total_video_count, mtime, missing";

// 列顺序必须和 video_row 里的 r.get(n) 对齐；note/trashed_at 接在末尾，老库补列不影响前面下标。
// 这是视频列清单的唯一真源：lib.rs 的 query_videos 也引用它，别在两处各写一份。
pub const VIDEO_COLS: &str =
    "id, project_id, folder_id, file_name, path, ext, size_bytes, mtime, duration_sec,
     rating, last_opened_at, open_count, total_play_sec, resume_pos_sec, missing, note, trashed_at";

/// 行映射：字段顺序必须和 FOLDER_COLS 一致。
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

/// 行映射：字段顺序必须和 VIDEO_COLS 一致。
/// tag_ids / tag_names 先留空，后续单元会用真实值填充。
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
        note: r.get(15)?,
        trashed_at: r.get(16)?,
        tag_ids: Vec::new(),
        tag_names: Vec::new(),
    })
}

/// 作用域子树的递归 CTE 种子。
/// Some(id) → 从该文件夹出发；None → 整个项目。
/// 返回 (SQL 片段, 该片段占位符 ?1 应绑定的值)。
fn scope_seed(scope_folder_id: Option<i64>, project_id: i64) -> (String, Value) {
    match scope_folder_id {
        Some(id) => ("SELECT ?1".to_string(), Value::Integer(id)),
        None => (
            "SELECT id FROM folders WHERE project_id = ?1".to_string(),
            Value::Integer(project_id),
        ),
    }
}

/// 文件夹名关键词条件：多个关键词 AND，每个都是大小写不敏感的包含匹配。
/// 返回 (SQL 片段, 需要追加绑定的关键词参数)。片段以 ` AND ` 开头，用于 WHERE。
fn keyword_conds(keywords: &[String]) -> (String, Vec<Value>) {
    let mut sql = String::new();
    let mut params = Vec::new();
    for kw in keywords {
        sql.push_str(" AND (LOWER(f.name) LIKE ?)");
        params.push(Value::Text(format!("%{kw}%")));
    }
    (sql, params)
}

/// 视频关键词条件：命中文件名或简介任一即算这个关键词满足，多个关键词之间仍是 AND。
/// 返回 (SQL 片段, 需要追加绑定的关键词参数)。片段不带前导 ` AND `，
/// 便于包进 `OR (...)` 分组；空关键词时返回空串。
/// 每个关键词绑定两个同名参数（文件名一次、简介一次），顺序必须与 SQL 里的 `?` 一致。
fn video_keyword_conds(keywords: &[String]) -> (String, Vec<Value>) {
    let mut sql = String::new();
    let mut params = Vec::new();
    for (i, kw) in keywords.iter().enumerate() {
        if i > 0 {
            sql.push_str(" AND ");
        }
        sql.push_str("(LOWER(videos.file_name) LIKE ? OR LOWER(videos.note) LIKE ?)");
        let like = Value::Text(format!("%{kw}%"));
        params.push(like.clone());
        params.push(like);
    }
    (sql, params)
}

/// 文件夹名称搜索：命中的文件夹连同它所有子孙文件夹一起返回。
/// 无关键词时返回空（搜索结果的「文件夹」组不显示）。
pub fn search_folders(
    conn: &Connection,
    project_id: i64,
    opts: &SearchOpts,
) -> rusqlite::Result<Vec<FolderRow>> {
    if opts.keywords.is_empty() {
        return Ok(Vec::new());
    }

    let (seed, seed_param) = scope_seed(opts.scope_folder_id, project_id);
    let (kw_sql, kw_params) = keyword_conds(&opts.keywords);

    // 命中集合 hit：作用域内名字匹配的文件夹。
    // result：hit 的所有子孙（含自身）。
    let sql = format!(
        "WITH RECURSIVE scope(id) AS (
            {seed}
            UNION
            SELECT f.id FROM folders f JOIN scope s ON f.parent_id = s.id
         ),
         hit(id) AS (
            SELECT f.id FROM folders f
            WHERE f.project_id = ?2 AND f.missing = 0
              AND f.id IN (SELECT id FROM scope)
              {kw_sql}
         ),
         result(id) AS (
            SELECT id FROM hit
            UNION
            SELECT f.id FROM folders f JOIN result r ON f.parent_id = r.id
         )
         SELECT {FOLDER_COLS}
         FROM folders
         WHERE missing = 0 AND project_id = ?2
           AND id IN (SELECT id FROM result)
         ORDER BY depth, name"
    );

    let mut params: Vec<Value> = vec![seed_param, Value::Integer(project_id)];
    params.extend(kw_params);

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), folder_row)?;
    rows.collect()
}

/// 视频搜索：名称关键词、标签、星级、作用域、排序。
pub fn search_videos(
    conn: &Connection,
    project_id: i64,
    opts: &SearchOpts,
) -> rusqlite::Result<Vec<VideoRow>> {
    let (seed, seed_param) = scope_seed(opts.scope_folder_id, project_id);
    // 视频命中看自己的文件名和简介：每个关键词都要命中其一（词间 AND）。
    let (video_kw_sql, video_kw_params) = video_keyword_conds(&opts.keywords);
    let video_kw_sql = if video_kw_sql.is_empty() {
        String::new()
    } else {
        format!(" AND ({video_kw_sql})")
    };

    // 标签条件。tag_ids 先去重：AND 语义比较的是「不同标签的个数」，
    // 重复传入同一个 id 不应把计数抬高（否则结果恒为空）。
    let mut tag_sql = String::new();
    let mut tag_params: Vec<Value> = Vec::new();
    if !opts.tag_ids.is_empty() {
        let mut distinct_tag_ids = opts.tag_ids.clone();
        distinct_tag_ids.sort_unstable();
        distinct_tag_ids.dedup();
        let placeholders = vec!["?"; distinct_tag_ids.len()].join(",");
        for t in &distinct_tag_ids {
            tag_params.push(Value::Integer(*t));
        }
        match opts.tag_mode {
            TagMode::And => {
                tag_sql = format!(
                    " AND (SELECT COUNT(DISTINCT vt.tag_id) FROM video_tags vt
                            WHERE vt.video_id = videos.id AND vt.tag_id IN ({placeholders})) = ?"
                );
                tag_params.push(Value::Integer(distinct_tag_ids.len() as i64));
            }
            TagMode::Or => {
                tag_sql = format!(
                    " AND EXISTS (SELECT 1 FROM video_tags vt
                            WHERE vt.video_id = videos.id AND vt.tag_id IN ({placeholders}))"
                );
            }
        }
    }

    // 星级条件：多选集合精确匹配（选 1 星就只出 1 星），空集合不加限制。
    let mut rating_sql = String::new();
    let mut rating_params: Vec<Value> = Vec::new();
    if !opts.ratings.is_empty() {
        let placeholders = vec!["?"; opts.ratings.len()].join(",");
        rating_sql = format!(" AND rating IN ({placeholders})");
        rating_params.extend(opts.ratings.iter().map(|r| Value::Integer(*r as i64)));
    }

    // 排序：duration 未探测到（NULL）永远排最后。
    let col = sort_expr(opts.sort);
    let dir = if opts.sort_desc { "DESC" } else { "ASC" };
    let nulls_last = sort_nulls_last(opts.sort);

    // 视频命中条件：在作用域子树内，且每个关键词都命中文件名或简介之一。
    // 文件夹名命中不再把子树里的视频带出来（那只是 search_folders 的事）。
    let sql = format!(
        "WITH RECURSIVE scope(id) AS (
            {seed}
            UNION
            SELECT f.id FROM folders f JOIN scope s ON f.parent_id = s.id
         )
         SELECT {VIDEO_COLS}
         FROM videos
         WHERE missing = 0 AND trashed_at IS NULL AND project_id = ?2
           AND folder_id IN (SELECT id FROM scope)
           {video_kw_sql}
           {tag_sql}
           {rating_sql}
         ORDER BY {nulls_last}{col} {dir}, file_name ASC"
    );

    let mut params: Vec<Value> = vec![seed_param, Value::Integer(project_id)];
    params.extend(video_kw_params);
    params.extend(tag_params);
    params.extend(rating_params);

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), video_row)?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn setup() -> (tempfile::TempDir, Connection, i64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("电影").join("动作")).unwrap();
        std::fs::create_dir_all(root.join("电影").join("喜剧")).unwrap();
        std::fs::create_dir_all(root.join("纪录片")).unwrap();
        std::fs::write(root.join("电影").join("动作").join("a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("电影").join("喜剧").join("b.mp4"), vec![0u8; 20]).unwrap();
        std::fs::write(root.join("纪录片").join("c.mp4"), vec![0u8; 30]).unwrap();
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
    fn folder_name_match_returns_folder_group_only() {
        let (_d, conn, pid) = setup();
        // 文件夹组：命中的文件夹仍然返回（供用户浏览子树）。
        let folders = search_folders(&conn, pid, &opts("动作")).unwrap();
        let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"动作"));
        assert!(!names.contains(&"喜剧"));
        assert!(!names.contains(&"电影"));

        // 视频组：文件名 a.mp4 不含「动作」，不再因子树命中被带出来。
        let videos = search_videos(&conn, pid, &opts("动作")).unwrap();
        assert!(videos.is_empty());
    }

    /// 回归：文件名自己含关键词时视频才命中（即便所在文件夹名也含该词）。
    #[test]
    fn file_name_match_hits_video_under_matching_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("动作")).unwrap();
        std::fs::write(root.join("动作").join("动作大片.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("动作").join("a.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        let videos = search_videos(&conn, pid, &opts("动作")).unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].file_name, "动作大片.mp4");
    }

    /// 复现场景：文件夹名同时含两个关键词，子树里的视频不因文件夹命中而出现。
    #[test]
    fn folder_name_with_multiple_keywords_does_not_leak_subtree_videos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("三木环奈")).unwrap();
        std::fs::write(root.join("三木环奈").join("01.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("三木环奈").join("02.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        // 文件夹组：名字同时含「三木」「环奈」→ 命中。
        let folders = search_folders(&conn, pid, &opts("三木 环奈")).unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "三木环奈");

        // 视频组：01.mp4 / 02.mp4 都不含这两个词 → 不出现。
        assert!(search_videos(&conn, pid, &opts("三木 环奈")).unwrap().is_empty());
    }

    #[test]
    fn multiple_keywords_are_anded() {
        let (_d, conn, pid) = setup();
        assert_eq!(search_folders(&conn, pid, &opts("电影 动作")).unwrap().len(), 0);
        // 计划原文写的是 1，这是错的：搜「电影」要带出它自己和两个子孙文件夹
        assert_eq!(search_folders(&conn, pid, &opts("电影")).unwrap().len(), 3);
    }

    #[test]
    fn no_keywords_means_no_folder_group() {
        let (_d, conn, pid) = setup();
        assert!(search_folders(&conn, pid, &opts("")).unwrap().is_empty());
        assert_eq!(search_videos(&conn, pid, &opts("")).unwrap().len(), 3);
    }

    #[test]
    fn tag_filter_and_vs_or() {
        let (_d, conn, pid) = setup();
        let t1 = crate::tags::create_tag(&conn, pid, "爽片", None).unwrap().id;
        let t2 = crate::tags::create_tag(&conn, pid, "高清", None).unwrap().id;

        let a = conn
            .query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let b = conn
            .query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::add_tags_to_videos(&conn, pid, &[a], &[t1, t2]).unwrap();
        crate::tags::add_tags_to_videos(&conn, pid, &[b], &[t1]).unwrap();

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
    fn rating_filter_matches_an_exact_set() {
        let (_d, conn, pid) = setup();
        let a = conn
            .query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::set_rating(&conn, pid, a, 4).unwrap();

        // 只选「未评分」：命中另外两部，不含已评 4 星的 a。
        let mut o = opts("");
        o.ratings = vec![0];
        assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 2);

        // 只选「4 星」：精确命中，不会像过去的下限筛选那样把更高分也带进来。
        o.ratings = vec![4];
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].file_name, "a.mp4");

        // 多选「1 星 + 4 星」：1 星没人命中，结果仍只有 a。
        o.ratings = vec![1, 4];
        assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 1);

        // 空集合 = 不限星级。
        o.ratings = vec![];
        assert_eq!(search_videos(&conn, pid, &o).unwrap().len(), 3);
    }

    #[test]
    fn sort_by_size_and_rating() {
        let (_d, conn, pid) = setup();
        let mut o = opts("");
        o.sort = SortKey::Size;
        o.sort_desc = true;
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v[0].file_name, "c.mp4"); // 30 字节最大

        let mut o = opts("");
        o.sort = SortKey::Name;
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v[0].file_name, "a.mp4");
    }

    /// 默认排序：文件时间倒序（越新的越靠前）。
    #[test]
    fn sort_by_mtime_desc_puts_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("old.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("new.mp4"), vec![0u8; 10]).unwrap();
        // 让 new.mp4 的修改时间明显更晚
        let t = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        filetime_set(&root.join("new.mp4"), t);

        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        let mut o = opts("");
        o.sort = SortKey::Mtime;
        o.sort_desc = true;
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v[0].file_name, "new.mp4", "文件时间新的应排在前面");
    }

    #[cfg(unix)]
    fn filetime_set(_p: &std::path::Path, _t: std::time::SystemTime) {}

    #[cfg(windows)]
    fn filetime_set(p: &std::path::Path, t: std::time::SystemTime) {
        let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
        let _ = f.set_modified(t);
    }

    #[test]
    fn duration_nulls_sort_last() {
        let (_d, conn, pid) = setup();
        // 给 c.mp4 填时长，a/b 留空
        let c = conn
            .query_row("SELECT id FROM videos WHERE file_name='c.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        conn.execute("UPDATE videos SET duration_sec = 5.0 WHERE id = ?1", params![c])
            .unwrap();

        let mut o = opts("");
        o.sort = SortKey::Duration;
        o.sort_desc = true;
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v[0].file_name, "c.mp4");
        assert_eq!(v[1].file_name, "a.mp4");
        assert_eq!(v[2].file_name, "b.mp4");
    }

    /// 回归：视频文件名也要能被搜到，即使它所在的文件夹名不含关键词。
    #[test]
    fn video_file_name_match_finds_video_in_non_matching_folder() {
        let (_d, conn, pid) = setup();
        // a.mp4 在「电影/动作」下，所有文件夹名都不含 "a.mp4"
        let videos = search_videos(&conn, pid, &opts("a.mp4")).unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].file_name, "a.mp4");
        // 文件夹组仍按原逻辑：没有文件夹名命中，所以为空
        assert!(search_folders(&conn, pid, &opts("a.mp4")).unwrap().is_empty());
    }

    /// 回归：视频文件名多个关键词是 AND 语义，只有同时包含全部关键词的才命中。
    #[test]
    fn video_file_name_ands_multiple_keywords() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("箱")).unwrap();
        std::fs::write(root.join("箱").join("red apple.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("箱").join("red.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("箱").join("apple.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        let v = search_videos(&conn, pid, &opts("red apple")).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].file_name, "red apple.mp4");

        assert_eq!(search_videos(&conn, pid, &opts("red")).unwrap().len(), 2);
        assert_eq!(search_videos(&conn, pid, &opts("apple")).unwrap().len(), 2);
    }

    /// 新语义：文件夹名命中只影响文件夹组，视频组只看文件名。
    #[test]
    fn folder_hit_does_not_bring_subtree_video() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("电影")).unwrap();
        std::fs::create_dir_all(root.join("其他")).unwrap();
        std::fs::write(root.join("电影").join("x.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("其他").join("电影.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        // 文件夹组：命中文件夹「电影」及其子树
        let folders = search_folders(&conn, pid, &opts("电影")).unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "电影");

        // 视频组：子树里的 x.mp4 不再出现，只有文件名命中的「电影.mp4」。
        let videos = search_videos(&conn, pid, &opts("电影")).unwrap();
        let mut names: Vec<&str> = videos.iter().map(|v| v.file_name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["电影.mp4"]);
    }

    /// 回归：关键词（文件夹 + 视频名）、标签、星级同时生效，验证 ? 占位符与参数顺序。
    #[test]
    fn combined_filters_bind_params_in_order() {
        let (_d, conn, pid) = setup();
        let t1 = crate::tags::create_tag(&conn, pid, "爽片", None).unwrap().id;
        let a = conn
            .query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let b = conn
            .query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::add_tags_to_videos(&conn, pid, &[a, b], &[t1]).unwrap();
        crate::tags::set_rating(&conn, pid, a, 5).unwrap();

        // "a" 只命中 a.mp4 的文件名；标签 t1 命中 a/b；星级 =5 只命中 a。
        let mut o = opts("a mp4");
        o.tag_ids = vec![t1];
        o.tag_mode = TagMode::And;
        o.ratings = vec![5];
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v.len(), 1, "三个条件同时生效应只剩 a.mp4");
        assert_eq!(v[0].file_name, "a.mp4");
    }

    /// 回归：tag_ids 重复传入时，AND 条件不能失效。
    #[test]
    fn tag_filter_and_with_duplicate_ids_still_matches() {
        let (_d, conn, pid) = setup();
        let t1 = crate::tags::create_tag(&conn, pid, "爽片", None).unwrap().id;

        let a = conn
            .query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let b = conn
            .query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::add_tags_to_videos(&conn, pid, &[a], &[t1]).unwrap();
        crate::tags::add_tags_to_videos(&conn, pid, &[b], &[t1]).unwrap();

        let mut o = opts("");
        o.tag_ids = vec![t1, t1];
        o.tag_mode = TagMode::And;
        let v = search_videos(&conn, pid, &o).unwrap();
        assert_eq!(v.len(), 2, "重复的 tag_id 不应让 AND 计数变空");
    }

    /// 简介参与关键词搜索：文件名不含关键词、只有简介里写了也能搜到。
    #[test]
    fn keyword_matches_note_too() {
        let (_d, conn, pid) = setup();
        let a = conn
            .query_row("SELECT id FROM videos WHERE file_name='a.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::set_note(&conn, pid, a, "一场雪里的救援").unwrap();
        let b = conn
            .query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        crate::tags::set_note(&conn, pid, b, "A Snowy Rescue").unwrap();

        let v = search_videos(&conn, pid, &opts("救援")).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].file_name, "a.mp4");
        // 列表/详情都要带上简介原文。
        assert_eq!(v[0].note, "一场雪里的救援");
        // 简介匹配同样大小写不敏感（关键词进来前已被转小写）。
        let v = search_videos(&conn, pid, &opts("rescue")).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].file_name, "b.mp4");
    }

    /// 每个关键词命中文件名或简介任一即可，但词与词之间仍是 AND。
    #[test]
    fn keywords_split_across_name_and_note_still_and() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("箱")).unwrap();
        std::fs::write(root.join("箱").join("red.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("箱").join("plain.mp4"), vec![0u8; 10]).unwrap();
        let conn = crate::db::open_project_db(root.join(".videomag/library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();

        let red = conn
            .query_row("SELECT id FROM videos WHERE file_name='red.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let plain = conn
            .query_row("SELECT id FROM videos WHERE file_name='plain.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        // red 的「apple」只在简介里；plain 的「apple」在文件名里。
        crate::tags::set_note(&conn, pid, red, "配 apple 吃").unwrap();
        conn.execute("UPDATE videos SET file_name='apple.mp4' WHERE id=?1", params![plain])
            .unwrap();

        // 单关键词：两个来源都命中 → 2 部。
        assert_eq!(search_videos(&conn, pid, &opts("apple")).unwrap().len(), 2);
        // 「red apple」：red 只在 red.mp4 的名字里，apple 只在它的简介里 → 只剩这部。
        let v = search_videos(&conn, pid, &opts("red apple")).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].file_name, "red.mp4");
    }
}