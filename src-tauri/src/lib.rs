mod about;
mod assets;
mod db;
mod folders;
mod highlights;
mod logging;
mod model;
mod mpv;
mod player;
mod query;
mod scanner;
mod subtitle;
mod subtitle_pipeline;
mod tags;
mod trash;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Listener, Manager, State};

use model::{
    CategoryRow, FolderRow, HighlightRow, PlayLogRow, ProjectRow, ScanStats, TagRow, VideoRow,
    i_to_bool,
};

/// 启动外部进程并隐藏控制台窗口（避免 Windows 上闪出 cmd）。
/// 用于 nvidia-smi / powershell / python / whisper / mpv 这类会被我们调用的程序。
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new(program);
        // CREATE_NO_WINDOW
        c.creation_flags(0x0800_0000);
        c
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(program)
    }
}

pub struct AppState {
    /// 当前打开的项目根文件夹。数据库每次用时按它现开，不把 Connection 长期挂在状态里。
    pub root: Mutex<Option<PathBuf>>,
    /// 当前项目在 projects 表里的 id。所有查询都必须按它过滤，
    /// 否则改名/移动根目录后产生的「第二个项目」会让文件夹和视频重复显示。
    pub project_id: Mutex<Option<i64>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            root: Mutex::new(None),
            project_id: Mutex::new(None),
        }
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

// 注意：这是 Tauri 的应用数据目录（Windows 上是 %APPDATA%\com.videomag.app\index.db），
// 全应用共用、与当前打开的视频文件夹无关，不要把索引库挪进视频文件夹内部。
fn index_db_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("index.db"))
}

pub fn project_db_path(root: &PathBuf) -> PathBuf {
    root.join(".videomag").join("library.db")
}

/// 读 Windows 系统代理（WinINET，注册表 HKCU Internet Settings）。
/// 供 updater 使用：reqwest 默认不读系统代理，直连 GitHub 失败时可借此走代理。
#[cfg(windows)]
pub(crate) fn windows_system_proxy() -> Option<String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    let enable: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enable == 0 {
        return None;
    }
    let server: String = key.get_value("ProxyServer").ok()?;
    // ProxyServer 可能是 "ip:port"、带协议、或分号分隔的多协议串，取第一个。
    let server = server.split(';').next().unwrap_or("").trim().to_string();
    if server.is_empty() {
        return None;
    }
    Some(if server.contains("://") {
        server
    } else {
        format!("http://{server}")
    })
}

/// 供前端读取系统代理：检查更新时作为 updater 的 proxy 传入，
/// 绕过 reqwest 默认不读 WinINET 系统代理的问题。
#[tauri::command]
fn system_proxy() -> Option<String> {
    #[cfg(windows)]
    {
        windows_system_proxy()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(crate) fn require_root(state: &State<AppState>) -> Result<PathBuf, String> {
    state
        .root
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "尚未打开项目".to_string())
}

/// 当前项目的 id。库里可能同时存在多个项目（例如根文件夹被改名后又以路径形式打开），
/// 查询一律按 project_id 过滤。
pub(crate) fn require_project_id(state: &State<AppState>) -> Result<i64, String> {
    state
        .project_id
        .lock()
        .unwrap()
        .ok_or_else(|| "尚未打开项目".to_string())
}

/// 规范化项目根路径：去掉末尾的分隔符，避免 `D:\V` 与 `D:\V\` 被当成两个不同项目
/// （projects.root_path 的 UNIQUE 与索引库条目都按字符串比较）。根盘符如 `C:\` 保持不变。
fn normalize_root(root: &str) -> String {
    let trimmed = root.trim_end_matches(['/', '\\']);
    // 根盘符如 `C:\` trim 后会变成 `C:`，这不是合法目录路径，保留原样。
    if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':')) {
        root.to_string()
    } else {
        trimmed.to_string()
    }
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
fn open_project(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    root: String,
) -> Result<ProjectRow, String> {
    let root = normalize_root(&root);
    // 切换 / 打开项目前收尾当前播放会话。必须在改 state.root 之前做，
    // 否则旧会话的 settle / save_resume 会落到新项目的库上（video_id 不存在，
    // UPDATE 0 行），白白丢掉播放数据。
    player::close_video(&app, &player);
    let root_path = PathBuf::from(&root);
    if !root_path.is_dir() {
        return Err("文件夹不存在或无法访问".into());
    }
    let conn = db::open_project_db(project_db_path(&root_path)).map_err(|e| e.to_string())?;

    // 崩溃自愈：上次进程被强杀时可能留下没结算（closed_at IS NULL）的播放记录，
    // 正常退出走 RunEvent::Exit 会结算，但崩溃不会，这里补上收尾。
    let _ = db::close_orphaned_play_logs(&conn);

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

    (if is_new {
        scanner::initial_scan(&conn, project_id, &root_path)
    } else {
        scanner::resync(&conn, project_id, &root_path)
    })
    .map_err(|e| e.to_string())?;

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

    let state = app.state::<AppState>();
    *state.root.lock().unwrap() = Some(root_path);
    *state.project_id.lock().unwrap() = Some(project_id);

    Ok(ProjectRow {
        id: project_id,
        root_path: root,
        name,
        created_at,
        last_opened_at: now,
    })
}

#[tauri::command(async)]
fn rescan(state: State<AppState>) -> Result<ScanStats, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let stats = match scanner::resync(&conn, project_id, &root) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("resync 失败：{e}");
            return Err(e.to_string());
        }
    };
    Ok(stats)
}

#[tauri::command]
fn remove_project(app: tauri::AppHandle, root: String) -> Result<(), String> {
    let idx = db::open_index_db(index_db_path(&app)?).map_err(|e| e.to_string())?;
    idx.execute("DELETE FROM recent_projects WHERE root_path = ?1", params![root])
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn query_folders(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<FolderRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, project_id, parent_id, name, path, depth, size_bytes, total_size_bytes,
                video_count, total_video_count, mtime, missing
         FROM folders WHERE missing = 0 AND project_id = ?1 ORDER BY depth, name",
    )?;
    let rows = stmt.query_map(params![project_id], |r| {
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
    })?;
    rows.collect()
}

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

fn query_videos(
    conn: &Connection,
    project_id: i64,
    folder_id: Option<i64>,
    sort: query::SortKey,
    sort_desc: bool,
    trash: bool,
) -> rusqlite::Result<Vec<VideoRow>> {
    let tags = tag_map(conn)?;
    // 与搜索保持一致：duration 为 NULL 时排最后；末尾再按 file_name 做稳定兜底。
    let dir = if sort_desc { "DESC" } else { "ASC" };
    let order = format!(
        "ORDER BY {}{} {dir}, file_name ASC",
        query::sort_nulls_last(sort),
        query::sort_expr(sort)
    );

    let mut out: Vec<VideoRow> = if trash {
        // 垃圾箱视图：整个项目的垃圾箱视频，不按文件夹、不参与搜索。
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM videos
             WHERE missing = 0 AND trashed_at IS NOT NULL AND project_id = ?1 {order}",
            query::VIDEO_COLS
        ))?;
        stmt.query_map(params![project_id], query::video_row)?
            .collect::<rusqlite::Result<Vec<VideoRow>>>()?
    } else {
        match folder_id {
            Some(id) => {
                // 取该文件夹**及其所有子孙文件夹**：左侧选中 A 时，A 下面和它所有子文件夹
                // （含嵌套的）里的视频都要列出来，和搜索的作用域口径一致。
                let mut stmt = conn.prepare(&format!(
                    "WITH RECURSIVE sub(id) AS (
                        SELECT id FROM folders WHERE id = ?2
                        UNION ALL
                        SELECT f.id FROM folders f JOIN sub s ON f.parent_id = s.id
                     )
                     SELECT {} FROM videos
                     WHERE missing = 0 AND trashed_at IS NULL AND project_id = ?1
                       AND folder_id IN (SELECT id FROM sub)
                     {order}",
                    query::VIDEO_COLS
                ))?;
                stmt.query_map(params![project_id, id], query::video_row)?
                    .collect::<rusqlite::Result<Vec<VideoRow>>>()?
            }
            None => {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {} FROM videos
                     WHERE missing = 0 AND trashed_at IS NULL AND project_id = ?1 {order}",
                    query::VIDEO_COLS
                ))?;
                stmt.query_map(params![project_id], query::video_row)?
                    .collect::<rusqlite::Result<Vec<VideoRow>>>()?
            }
        }
    };
    fill_tags(&mut out, &tags);
    Ok(out)
}

#[tauri::command]
fn list_folders(state: State<AppState>) -> Result<Vec<FolderRow>, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    query_folders(&conn, project_id).map_err(|e| e.to_string())
}

/// 把预加载的「视频 -> 标签」映射填进每一行。
/// 行映射统一走 query::video_row（标签留空），标签在取完行后一次性补上，避免 N+1 查询。
fn fill_tags(videos: &mut [VideoRow], tags: &HashMap<i64, (Vec<i64>, Vec<String>)>) {
    for v in videos {
        let (ids, names) = tags.get(&v.id).cloned().unwrap_or_default();
        v.tag_ids = ids;
        v.tag_names = names;
    }
}

#[tauri::command]
fn list_videos(
    state: State<AppState>,
    folder_id: Option<i64>,
    sort: String,
    sort_desc: bool,
    trash: bool,
) -> Result<Vec<VideoRow>, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    query_videos(&conn, project_id, folder_id, parse_sort(&sort), sort_desc, trash)
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct SearchResults {
    videos: Vec<VideoRow>,
}

fn parse_sort(s: &str) -> query::SortKey {
    match s {
        "size" => query::SortKey::Size,
        "duration" => query::SortKey::Duration,
        "mtime" => query::SortKey::Mtime,
        "last_opened" => query::SortKey::LastOpened,
        "open_count" => query::SortKey::OpenCount,
        "total_play" => query::SortKey::TotalPlay,
        "rating" => query::SortKey::Rating,
        _ => query::SortKey::Name,
    }
}

#[tauri::command]
fn search(
    state: State<AppState>,
    keywords: String,
    tag_ids: Vec<i64>,
    tag_mode: String,
    ratings: Vec<i32>,
    scope_folder_id: Option<i64>,
    sort: String,
    sort_desc: bool,
) -> Result<SearchResults, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;

    let opts = query::SearchOpts {
        keywords: keywords.split_whitespace().map(|s| s.to_lowercase()).collect(),
        tag_ids,
        tag_mode: if tag_mode == "or" { query::TagMode::Or } else { query::TagMode::And },
        ratings,
        scope_folder_id,
        sort: parse_sort(&sort),
        sort_desc,
    };

    let mut videos = query::search_videos(&conn, project_id, &opts).map_err(|e| e.to_string())?;
    let tags = tag_map(&conn).map_err(|e| e.to_string())?;
    fill_tags(&mut videos, &tags);
    Ok(SearchResults { videos })
}

#[tauri::command]
fn list_tags(state: State<AppState>) -> Result<Vec<TagRow>, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::list_tags(&conn, project_id).map_err(|e| e.to_string())
}

/// 建标签。`category_id` 为空 = 未分类。返回带真实分类的那条（重名时不改原归属）。
#[tauri::command]
fn create_tag(
    state: State<AppState>,
    name: String,
    category_id: Option<i64>,
) -> Result<TagRow, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::create_tag(&conn, project_id, &name, category_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_tag(state: State<AppState>, tag_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::delete_tag(&conn, project_id, tag_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_categories(state: State<AppState>) -> Result<Vec<CategoryRow>, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::list_categories(&conn, project_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn create_category(state: State<AppState>, name: String) -> Result<CategoryRow, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::create_category(&conn, project_id, &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn rename_category(state: State<AppState>, category_id: i64, name: String) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::rename_category(&conn, project_id, category_id, &name).map_err(|e| e.to_string())
}

/// 删分类：名下的标签退回未分类，标签和已打的关联都不丢。
#[tauri::command]
fn delete_category(state: State<AppState>, category_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::delete_category(&conn, project_id, category_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_tag_category(
    state: State<AppState>,
    tag_id: i64,
    category_id: Option<i64>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_tag_category(&conn, project_id, tag_id, category_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn rename_tag(state: State<AppState>, tag_id: i64, name: String) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::rename_tag(&conn, project_id, tag_id, &name).map_err(|e| e.to_string())
}

/// 把 from_tag_ids 合并进 into_tag_id（关联去重搬运 + 删掉源标签）。
#[tauri::command]
fn merge_tags(
    state: State<AppState>,
    from_tag_ids: Vec<i64>,
    into_tag_id: i64,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::merge_tags(&conn, project_id, &from_tag_ids, into_tag_id).map_err(|e| e.to_string())
}

/// 清理没有一条视频引用的标签，返回删掉的个数。
#[tauri::command]
fn delete_unused_tags(state: State<AppState>) -> Result<i64, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::delete_unused_tags(&conn, project_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_rating(state: State<AppState>, video_id: i64, rating: i32) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_rating(&conn, project_id, video_id, rating).map_err(|e| e.to_string())
}

#[tauri::command]
fn add_tags_to_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    tag_ids: Vec<i64>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::add_tags_to_videos(&conn, project_id, &video_ids, &tag_ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_tags_from_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    tag_ids: Vec<i64>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::remove_tags_from_videos(&conn, project_id, &video_ids, &tag_ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_rating_for_videos(
    state: State<AppState>,
    video_ids: Vec<i64>,
    rating: i32,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_rating_for_videos(&conn, project_id, &video_ids, rating).map_err(|e| e.to_string())
}

/// 保存视频「简介」，返回真正落库的文本（已 trim / 截断），前端直接用它覆盖本地值。
#[tauri::command]
fn set_video_note(state: State<AppState>, video_id: i64, note: String) -> Result<String, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    tags::set_note(&conn, project_id, video_id, &note).map_err(|e| e.to_string())
}

/// 清理已丢失项：物理删除所有 missing=1 的视频及其标签、播放日志（文件夹一并清理）。
/// 前端需二次确认。
/// 清理已丢失项的核心逻辑（命令与测试共用）。
fn purge_missing_impl(conn: &Connection, project_id: i64) -> rusqlite::Result<ScanStats> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM video_tags WHERE video_id IN (SELECT id FROM videos WHERE project_id = ?1 AND missing = 1)",
        params![project_id],
    )?;
    tx.execute(
        "DELETE FROM play_logs WHERE video_id IN (SELECT id FROM videos WHERE project_id = ?1 AND missing = 1)",
        params![project_id],
    )?;
    tx.execute(
        "DELETE FROM videos WHERE project_id = ?1 AND missing = 1",
        params![project_id],
    )?;
    tx.execute("DELETE FROM folders WHERE project_id = ?1 AND missing = 1", params![project_id])?;
    tx.commit()?;
    // 删除后重算父文件夹的聚合，否则 total_size_bytes / total_video_count 还是旧值。
    scanner::recompute_aggregates(conn, project_id)?;
    Ok(ScanStats::default())
}

#[tauri::command]
fn purge_missing(state: State<AppState>) -> Result<ScanStats, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    purge_missing_impl(&conn, project_id).map_err(|e| e.to_string())
}

/// 独立播放窗口的 label。前端按 `getCurrentWindow().label` 决定渲染播放器页面。
const PLAYER_LABEL: &str = "player";

/// 记一个高能点：时间和视频都由后端定（mpv 的 time-pos + 当前会话），
/// 前端只发一个「记一下」——前端缓存的位置在切视频后可能是上一个视频的。
#[tauri::command]
fn add_highlight(
    player: State<'_, Arc<player::Player>>,
    state: State<AppState>,
) -> Result<HighlightRow, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    // 取锁顺序必须和采样循环一致（先 live 后 session），反过来会死锁。
    let time_sec = player.live.lock().unwrap().time_pos;
    let video_id = player
        .session
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.video_id)
        .ok_or_else(|| "还没在播放视频".to_string())?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    highlights::add(&conn, project_id, video_id, time_sec).map_err(|e| e.to_string())
}

/// 某个视频的全部高能点（按时间升序）。
#[tauri::command]
fn list_highlights(
    state: State<AppState>,
    video_id: i64,
) -> Result<Vec<HighlightRow>, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    highlights::list(&conn, project_id, video_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_highlight(state: State<AppState>, id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    highlights::delete(&conn, project_id, id).map_err(|e| e.to_string())
}

/// 建文件夹：parent_id = 建在它下面；null = 建在项目根目录下。
#[tauri::command]
fn create_folder(
    state: State<AppState>,
    parent_id: Option<i64>,
    name: String,
) -> Result<FolderRow, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    folders::create(
        &conn,
        project_id,
        std::path::Path::new(&root),
        parent_id,
        &name,
    )
    .map_err(|e| e.to_string())
}

/// 改文件夹名（磁盘目录一起改，后代路径同步）。
#[tauri::command]
fn rename_folder(
    state: State<AppState>,
    folder_id: i64,
    name: String,
) -> Result<FolderRow, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    folders::rename(
        &conn,
        project_id,
        std::path::Path::new(&root),
        folder_id,
        &name,
    )
    .map_err(|e| e.to_string())
}

/// 删文件夹（磁盘上整个目录 + 库里的子树记录）。要二次确认的是前端。
#[tauri::command]
fn delete_folder(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    state: State<AppState>,
    folder_id: i64,
) -> Result<folders::DeleteReport, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let current = player.session.lock().unwrap().as_ref().map(|s| s.video_id);
    let report = folders::delete(
        &conn,
        project_id,
        std::path::Path::new(&root),
        folder_id,
        current,
    )
    .map_err(|e| e.to_string())?;
    // 删掉的正好是正在播的那个视频：结算停播，否则它会继续在后台播、日志写不进已删的记录。
    if report.stopped_current {
        player::close_video(&app, &player);
    }
    Ok(report)
}

/// 打开一个视频：先按当前项目开库，再确保 mpv 已启动，最后交给 player 打开。
///
/// **必须是同步命令**：`Mpv::start` 会创建 mpv 的宿主子窗口，而 Windows 窗口有线程亲和性 ——
/// 窗口必须由主窗口所在的线程创建并泵消息，否则 mpv 渲染不进去（表现为「在播但没画面」），
/// 后续窗口操作还会连带卡死界面。探针阶段的 `spike_start` 是同步命令，一直正常。
#[tauri::command]
fn player_open(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<(), String> {
        let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    player::close_video(&app, &player);
    let window = app.get_webview_window("main").ok_or("找不到主窗口")?;
    player.mpv.start(&app, &window).map_err(|e| e.to_string())?;
    player::open(&app, &player, &conn, video_id)
}

#[tauri::command]
fn player_pause(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    paused: bool,
) -> Result<(), String> {
    player::pause(&app, &player, paused);
    Ok(())
}

#[tauri::command]
fn player_seek(player: State<'_, Arc<player::Player>>, seconds: f64) -> Result<(), String> {
    player::seek(&player, seconds);
    Ok(())
}

/// 进度条点击/拖动：绝对定位跳转。
#[tauri::command]
fn player_seek_to(player: State<'_, Arc<player::Player>>, seconds: f64) -> Result<(), String> {
    player::seek_to(&player, seconds);
    Ok(())
}

#[tauri::command]
fn player_speed(player: State<'_, Arc<player::Player>>, speed: f64) -> Result<(), String> {
    player::speed(&player, speed);
    Ok(())
}

// —— 字幕：生成（后台）、查询、删除、导出，以及播放时加载/关闭 ——

#[tauri::command]
fn subtitle_assets(app: tauri::AppHandle) -> assets::AssetStatus {
    assets::status(&app)
}

/// 「关于 / 详情」页数据：应用、系统、数据库、字幕组件、资产状态。
/// 异步执行：里面要跑 powershell / mpv / python 等外部进程，不能阻塞主线程。
#[tauri::command(async)]
fn about_info(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<about::AboutInfo, String> {
    about::collect(&app, &state)
}

#[tauri::command]
fn subtitle_job(
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<subtitle::JobStatus, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    subtitle::job_status(&conn, video_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn subtitle_list(
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<Vec<subtitle::Segment>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    subtitle::list_segments(&conn, video_id).map_err(|e| e.to_string())
}

/// 启动字幕生成。立刻返回，进度走 `subtitle-progress` 事件。
#[tauri::command]
fn subtitle_generate(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    video_id: i64,
    source_lang: Option<String>,
    target_lang: Option<String>,
    force_cpu: Option<bool>,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let st = subtitle::job_status(&conn, video_id).map_err(|e| e.to_string())?;
    if st.status == "running" {
        return Err("这个视频正在生成字幕".into());
    }
    let src = source_lang.unwrap_or_else(|| "ja".to_string());
    let tgt = target_lang.unwrap_or_else(|| "zh".to_string());
    subtitle_pipeline::spawn(app, video_id, src, tgt, force_cpu.unwrap_or(false));
    Ok(())
}

#[tauri::command]
fn subtitle_clear(state: State<'_, AppState>, video_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    subtitle::clear_video(&conn, video_id).map_err(|e| e.to_string())
}

/// 把库里的字幕写成 .ass 并返回路径，供播放时 sub-add。
#[tauri::command]
fn subtitle_export(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<String, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let segs = subtitle::list_segments(&conn, video_id).map_err(|e| e.to_string())?;
    if segs.is_empty() {
        return Err("这个视频还没有字幕".into());
    }
    let path = assets::subtitle_export_path(&app, video_id)?;
    subtitle_pipeline::write_ass(&path, &segs)?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn player_sub_add(
    player: State<'_, Arc<player::Player>>,
    path: String,
) -> Result<(), String> {
    player::sub_add(&player, &path)
}

#[tauri::command]
fn player_sub_disable(player: State<'_, Arc<player::Player>>) -> Result<(), String> {
    player::sub_disable(&player);
    Ok(())
}

#[tauri::command(async)]
fn player_close(app: tauri::AppHandle, player: State<'_, Arc<player::Player>>) -> Result<(), String> {
    player::close_video(&app, &player);
    announce_mode(&app, &player);
    Ok(())
}

/// 设置 mpv 宿主窗口的位置/尺寸。必须同步执行：窗口操作要在主线程做。
///
/// 上报矩形的是调用方窗口，因此只有「现在真正装着画面的那个窗口」的说法才算数：
/// 见 `Mpv::set_rect`。
#[tauri::command]
fn player_set_rect(
    window: tauri::WebviewWindow,
    player: State<'_, Arc<player::Player>>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    player
        .mpv
        .set_rect(x, y, width, height, scale, window.label() == PLAYER_LABEL);
    Ok(())
}

/// 显示/隐藏宿主窗口（弹窗遮挡、拖分隔条时用）。
/// 同样只接受「装着画面的那个窗口」的指令，否则主窗口开个弹窗就把独立窗口里的画面弄没了。
#[tauri::command]
fn player_set_visible(
    window: tauri::WebviewWindow,
    player: State<'_, Arc<player::Player>>,
    visible: bool,
) -> Result<(), String> {
    if (window.label() == PLAYER_LABEL) == player.mpv.is_detached() {
        player.mpv.set_visible(visible);
    }
    Ok(())
}

/// 把画面挪进独立窗口：建（或复用）第二个窗口，再把宿主子窗口挂到它下面。
///
/// **必须是异步命令**：`WebviewWindowBuilder::build()` 会把「创建 WebView」的消息
/// 丢给主线程后阻塞等回执（`Message::CreateWebview` + `rx.recv()`）。写成同步命令时
/// 命令本身就跑在主线程上，等于自己等自己 → 整个界面卡死，窗口壳子建出来了但
/// 页面永远不加载（白屏）。异步命令在后台线程里等，主线程照常把窗口建出来。
///
/// mpv 进程完全不动，所以切换过程不重载、进度不停。
#[tauri::command(async)]
fn player_detach(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
) -> Result<(), String> {
    if !player.mpv.host_exists() {
        return Err("还没有正在播放的视频".into());
    }
    let popup = match app.get_webview_window(PLAYER_LABEL) {
        Some(w) => {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            w
        }
        None => tauri::WebviewWindowBuilder::new(
            &app,
            PLAYER_LABEL,
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("videoMag 播放器")
        .inner_size(960.0, 540.0)
        .min_inner_size(320.0, 180.0)
        .build()
        .map_err(|e| e.to_string())?,
    };
    // 宿主窗口的操作走主线程：它和主窗口都是主线程建的，保持同一个窗口线程。
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let parent = popup.hwnd().map_err(|e| e.to_string())?.0 as isize;
    let mover: Arc<player::Player> = Arc::clone(&player);
    app.run_on_main_thread(move || {
        mover.mpv.move_to(parent, true);
        let _ = tx.send(());
    })
    .map_err(|e| e.to_string())?;
    let _ = rx.recv();
    announce_mode(&app, &player);
    Ok(())
}

/// 把画面收回主窗口并关掉独立窗口。也是「独立窗口 ×」的实际动作。
#[tauri::command]
fn player_attach(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
) -> Result<(), String> {
    merge_back(&app, &player);
    announce_mode(&app, &player);
    if let Some(popup) = app.get_webview_window(PLAYER_LABEL) {
        // 只是藏起来，下次分离直接复用：销毁再重建要重新加载页面，切换会明显一顿。
        let _ = popup.hide();
    }
    Ok(())
}

/// 把宿主窗口挂回主窗口。主窗口已经不在（用户先关了软件）时什么都不做，
/// 随应用退出统一结算。
fn merge_back(app: &tauri::AppHandle, player: &player::Player) {
    if let Some(main) = app.get_webview_window("main") {
        if let Ok(hwnd) = main.hwnd() {
            player.mpv.move_to(hwnd.0 as isize, false);
        }
    }
}

/// 告诉所有窗口「画面现在在哪个窗口、还有没有在播」。
///
/// 只在 停片 / 分离 / 收回 / 独立窗口被关掉 这几个时刻发。进度事件本身也带 detached，
/// 但没在播时采样循环不再发进度，两个窗口会各自卡在旧状态上，所以需要一个显式同步点。
/// 不能挂在 `close_video` 里：`player_open` 换片时也会先结算上一个视频。
fn announce_mode(app: &tauri::AppHandle, player: &player::Player) {
    let playing = player.session.lock().unwrap().is_some();
    let _ = app.emit(
        "player-mode",
        serde_json::json!({ "detached": player.mpv.is_detached(), "playing": playing }),
    );
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerState {
    video_id: Option<i64>,
    time_pos: f64,
    duration: f64,
    paused: bool,
    speed: f64,
    /// 正在播放的文件名（从会话路径取，独立窗口没有列表可查）。
    name: Option<String>,
    /// 画面现在在独立播放窗口里。
    detached: bool,
}

#[tauri::command]
fn player_state(player: State<'_, Arc<player::Player>>) -> Result<PlayerState, String> {
    let live = player.live.lock().unwrap().clone();
    // Session 没有 Clone，在锁里取出要用的两个值就放锁。
    let (vid, name) = {
        let guard = player.session.lock().unwrap();
        match guard.as_ref() {
            Some(s) => (Some(s.video_id), Some(player::file_name_of(&s.path))),
            None => (None, None),
        }
    };
    Ok(PlayerState {
        video_id: vid,
        name,
        time_pos: live.time_pos,
        duration: live.duration,
        paused: live.paused,
        speed: live.speed,
        detached: player.mpv.is_detached(),
    })
}

/// 校验用户输入的文件名（Windows 规则）。
fn validate_file_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("文件名不能为空".into());
    }
    if name.contains('/') || name.contains('\\') {
        return Err("文件名不能包含 / 或 \\".into());
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32)
    {
        return Err("文件名含有 Windows 不允许的字符".into());
    }
    if name == "." || name == ".." || name.trim_end_matches('.').is_empty() {
        return Err("文件名无效".into());
    }
    Ok(name.to_string())
}

/// 给视频改名。只改文件路径，`大小+修改时间` 指纹不变，
/// 所以标签、星级、打开次数、续播位置、播放记录全部保留。
///
/// **不停播放**：实测 mpv 在 Windows 上并不锁文件，播放中可以直接改名/移动，
/// 而且已打开的文件句柄在改名后依然有效 —— mpv 会继续播，用户完全无感。
#[tauri::command(async)]
fn rename_video(
    state: State<'_, AppState>,
    video_id: i64,
    new_name: String,
) -> Result<String, String> {
    let name = validate_file_name(&new_name)?;

    // 扩展名必须仍在视频白名单里，否则改名后重新扫描会把它当成非视频忽略掉。
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !scanner::VIDEO_EXTS.contains(&ext.as_str()) {
        return Err(format!("扩展名 .{ext} 不在支持的视频格式里"));
    }

    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let path: String = conn
        .query_row("SELECT path FROM videos WHERE id = ?1", params![video_id], |r| {
            r.get(0)
        })
        .map_err(|_| "找不到这个视频".to_string())?;

    let old = PathBuf::from(&path);
    let Some(dir) = old.parent() else {
        return Err("找不到所在目录".into());
    };
    let target = dir.join(&name);
    if target.exists() {
        return Err(format!("「{name}」在同目录下已存在"));
    }

    std::fs::rename(&old, &target).map_err(|e| format!("改名失败：{e}"))?;

    // 立即更新库（不依赖重新扫描），失败也不影响文件本身
    let _ = conn.execute(
        "UPDATE videos SET path = ?1, file_name = ?2, ext = ?3 WHERE id = ?4",
        params![target.to_string_lossy(), name, ext, video_id],
    );

    Ok(name)
}

/// 把视频移到指定文件夹（含项目根目录）：返回移动后的路径。
/// 抽成独立函数是为了能写回归测试。正在播放时不停：mpv 在 Windows 上不锁文件。
fn move_to_folder_impl(
    conn: &Connection,
    video_id: i64,
    dest_folder_id: i64,
) -> Result<std::path::PathBuf, String> {
    let (path, folder_id, project_id): (String, i64, i64) = conn
        .query_row(
            "SELECT path, folder_id, project_id FROM videos WHERE id = ?1",
            params![video_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| "找不到这个视频".to_string())?;

    if folder_id == dest_folder_id {
        return Err("已经在目标文件夹里".to_string());
    }

    let (dest_path, dest_project): (String, i64) = conn
        .query_row(
            "SELECT path, project_id FROM folders WHERE id = ?1",
            params![dest_folder_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| "找不到目标文件夹".to_string())?;
    if dest_project != project_id {
        return Err("目标文件夹不属于当前项目".to_string());
    }

    let old = PathBuf::from(&path);
    let file_name = old
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "路径异常".to_string())?;
    let target = PathBuf::from(&dest_path).join(&file_name);
    if target.exists() {
        return Err(format!("目标文件夹里已经有「{file_name}」"));
    }

    std::fs::rename(&old, &target).map_err(|e| format!("移动失败：{e}"))?;

    let _ = conn.execute(
        "UPDATE videos SET path = ?1, folder_id = ?2 WHERE id = ?3",
        params![target.to_string_lossy(), dest_folder_id, video_id],
    );

    Ok(target)
}

/// 把视频移到上一层目录：返回移动后的路径。
fn move_up_impl(conn: &Connection, video_id: i64) -> Result<std::path::PathBuf, String> {
    let folder_id: i64 = conn
        .query_row(
            "SELECT folder_id FROM videos WHERE id = ?1",
            params![video_id],
            |r| r.get(0),
        )
        .map_err(|_| "找不到这个视频".to_string())?;

    let (parent_id, depth): (Option<i64>, i32) = conn
        .query_row(
            "SELECT parent_id, depth FROM folders WHERE id = ?1",
            params![folder_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| "找不到所在文件夹".to_string())?;

    // depth=0 是根目录本身；depth=1 的上一层就是根，这两种情况都不给上移。
    if depth < 2 {
        return Err("该视频已经在最上层，不能再往上移".into());
    }
    let parent_id = parent_id.ok_or_else(|| "该文件夹没有上层目录".to_string())?;

    move_to_folder_impl(conn, video_id, parent_id)
}

/// 把视频移动到上一层目录。当前目录是根、或上一层就是根时不允许。
#[tauri::command(async)]
fn move_video_to_parent(
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    move_up_impl(&conn, video_id).map(|_| ())
}

/// 把视频移动到任意文件夹（含项目根目录）。标签、星级、播放记录都保留。
#[tauri::command(async)]
fn move_video_to_folder(
    state: State<'_, AppState>,
    video_id: i64,
    folder_id: i64,
) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    move_to_folder_impl(&conn, video_id, folder_id).map(|_| ())
}

/// 放入垃圾箱：只打 trashed_at 标记，文件仍在原路径。正在播放它的话先结算停播。
#[tauri::command]
fn trash_video(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<bool, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let current = player.session.lock().unwrap().as_ref().map(|s| s.video_id);
    trash::trash(&conn, project_id, video_id, db::now_ms()).map_err(|e| e.to_string())?;
    scanner::recompute_aggregates(&conn, project_id).map_err(|e| e.to_string())?;
    let stopped = current == Some(video_id);
    if stopped {
        player::close_video(&app, &player);
    }
    Ok(stopped)
}

/// 还原：清掉 trashed_at，回到正常可见。
#[tauri::command]
fn restore_video(state: State<'_, AppState>, video_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    trash::restore(&conn, project_id, video_id).map_err(|e| e.to_string())?;
    scanner::recompute_aggregates(&conn, project_id).map_err(|e| e.to_string())?;
    Ok(())
}

/// 彻底删除：删磁盘文件 + 库记录。正在播放它的话先结算停播。
#[tauri::command]
fn delete_video(
    app: tauri::AppHandle,
    player: State<'_, Arc<player::Player>>,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<bool, String> {
    let root = require_root(&state)?;
    let project_id = require_project_id(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let current = player.session.lock().unwrap().as_ref().map(|s| s.video_id);
    let path = trash::delete(&conn, project_id, std::path::Path::new(&root), video_id)
        .map_err(|e| e.to_string())?;
    log::info!("彻底删除视频：{path}");
    scanner::recompute_aggregates(&conn, project_id).map_err(|e| e.to_string())?;
    let stopped = current == Some(video_id);
    if stopped {
        player::close_video(&app, &player);
    }
    Ok(stopped)
}

#[tauri::command]
fn player_logs(
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<Vec<PlayLogRow>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, opened_at, closed_at, play_sec, start_pos_sec, end_pos_sec
             FROM play_logs WHERE video_id = ?1 ORDER BY opened_at DESC LIMIT 200",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![video_id], |r| {
            Ok(PlayLogRow {
                id: r.get(0)?,
                opened_at: r.get(1)?,
                closed_at: r.get(2)?,
                play_sec: r.get(3)?,
                start_pos_sec: r.get(4)?,
                end_pos_sec: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    logging::install_panic_hook();
    let player = Arc::new(player::Player::default());

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .manage(player.clone())
        .setup(|app| {
            if let Ok(dir) = app.path().app_data_dir() {
                logging::init(&dir);
            }
            #[cfg(desktop)]
            let _ = app
                .handle()
                .plugin(tauri_plugin_updater::Builder::new().build());

            // 资产状态里要跑 nvidia-smi 等外部进程，启动时在后台算好并缓存，
            // 这样点开视频详情时 subtitle_assets 是瞬时返回（不会卡界面）。
            let warm = app.handle().clone();
            std::thread::spawn(move || {
                let _ = assets::status(&warm);
            });
            Ok(())
        })
        // 独立播放窗口的关闭语义：× = 把画面收回主窗口继续播，不是停播。
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle().clone();
                if window.label() == PLAYER_LABEL {
                    let player = app.state::<Arc<player::Player>>();
                    if player.mpv.is_detached() {
                        api.prevent_close();
                        merge_back(&app, &player);
                        announce_mode(&app, &player);
                        // 收回后这个窗口就没用了：藏起来，等主窗口下一次分离时复用；
                        // 主窗口关掉时会被一并销毁，不会让应用退不出去。
                        let _ = window.hide();
                    }
                } else if window.label() == "main" {
                    // 软件主窗口被关掉时顺手销毁独立窗口（destroy 不再触发 CloseRequested），
                    // 否则应用会只剩它，既看不见也没法退出。
                    if let Some(popup) = app.get_webview_window(PLAYER_LABEL) {
                        let _ = popup.destroy();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            recent_projects,
            system_proxy,
            open_project,
            rescan,
            remove_project,
            list_folders,
            create_folder,
            rename_folder,
            delete_folder,
            add_highlight,
            list_highlights,
            delete_highlight,
            list_videos,
            search,
            list_tags,
            create_tag,
            delete_tag,
            list_categories,
            create_category,
            rename_category,
            delete_category,
            set_tag_category,
            rename_tag,
            merge_tags,
            delete_unused_tags,
            set_rating,
            add_tags_to_videos,
            remove_tags_from_videos,
            set_rating_for_videos,
            set_video_note,
            purge_missing,
            player_open,
            player_pause,
            player_seek,
            player_seek_to,
            rename_video,
            move_video_to_parent,
            move_video_to_folder,
            trash_video,
            restore_video,
            delete_video,
            player_speed,
            player_close,
            player_set_rect,
            player_set_visible,
            player_state,
            player_detach,
            player_attach,
            player_logs,
            subtitle_assets,
            about_info,
            subtitle_job,
            subtitle_list,
            subtitle_generate,
            subtitle_clear,
            subtitle_export,
            player_sub_add,
            player_sub_disable
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // 采样循环：累加播放时长、按间隔落库、发进度事件。
    player::spawn_sampler(app.handle().clone(), player.clone());

    // 把 mpv 转发来的事件交给 player 处理。guard 必须保持存活，否则监听会被取消。
    let event_player = player.clone();
    let event_app = app.handle().clone();
    let _mpv_listener = app.handle().listen("mpv-event", move |evt| {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(evt.payload()) {
            player::on_mpv_event(&event_app, &event_player, &value);
        }
    });

    app.run(move |app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            player::close_video(app_handle, &player);
            player.mpv.stop();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归（Minor 7）：`player_state` 返回的字段名必须和前端 `PlayerState` 一致
    /// （videoId / timePos），否则前端拿到的状态永远是 0/null。
    #[test]
    fn player_state_serializes_camel_case() {
        let s = PlayerState {
            video_id: Some(7),
            time_pos: 1.5,
            duration: 2.0,
            paused: true,
            speed: 2.0,
            name: Some("第3集.mp4".into()),
            detached: true,
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["videoId"], 7);
        assert_eq!(v["timePos"], 1.5);
        assert_eq!(v["duration"], 2.0);
        assert_eq!(v["paused"], true);
        assert_eq!(v["detached"], true);
        assert!(v.get("video_id").is_none(), "不应再出现下划线字段名");
        assert!(v.get("time_pos").is_none());
    }

    #[test]
    fn file_name_validation() {        assert!(validate_file_name("abc.mp4").is_ok());
        assert!(validate_file_name("   ").unwrap_err().contains("不能为空"));
        assert!(validate_file_name("a/b.mp4").unwrap_err().contains('/'));
        assert!(validate_file_name("a\\b.mp4").unwrap_err().contains('\\'));
        assert!(validate_file_name("a:b.mp4").is_err());
        assert!(validate_file_name("..").is_err());
    }

    /// 浏览态选中一个文件夹时，要列出它**及其所有子孙文件夹**下的视频。
    #[test]
    fn list_videos_folder_includes_subtree() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A/B")).unwrap();
        std::fs::write(root.join("A/a1.mp4"), vec![0u8; 1]).unwrap();
        std::fs::write(root.join("A/B/b1.mp4"), vec![0u8; 2]).unwrap();
        std::fs::write(root.join("c.mp4"), vec![0u8; 3]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let a = conn
            .query_row(
                "SELECT id FROM folders WHERE path = ?1",
                params![root.join("A").to_string_lossy().to_string()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();

        let v = query_videos(&conn, pid, Some(a), query::SortKey::Name, false, false).unwrap();
        let mut names: Vec<&str> = v.iter().map(|x| x.file_name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["a1.mp4", "b1.mp4"], "A 和它子文件夹 B 下的视频都要列出");
    }

    /// 上移一层：目标必须是「父文件夹」，不是自己所在的文件夹。
    /// 曾经的 bug：把 `SELECT parent_id, path, depth` 里的 path（自己的）当成了父目录的 path，
    /// 于是目标路径 == 视频自己，`exists()` 恒为真，永远报「已有同名」。
    #[test]
    fn move_up_goes_to_parent_not_self() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A/B")).unwrap();
        std::fs::write(root.join("A/B/v.mp4"), vec![0u8; 7]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let vid = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0))
            .unwrap();

        let target = move_up_impl(&conn, vid).unwrap();
        assert_eq!(
            target,
            root.join("A").join("v.mp4"),
            "应该移到父目录 A，而不是原地"
        );
        assert!(target.exists(), "文件应真的被移动过去");
        assert!(!root.join("A/B/v.mp4").exists());

        let folder_id: i64 = conn
            .query_row("SELECT folder_id FROM videos WHERE id = ?1", params![vid], |r| r.get(0))
            .unwrap();
        let folder_path: String = conn
            .query_row("SELECT path FROM folders WHERE id = ?1", params![folder_id], |r| r.get(0))
            .unwrap();
        assert_eq!(folder_path, root.join("A").to_string_lossy().to_string());
    }

    /// depth=1（上一层就是根）不允许上移。
    #[test]
    fn move_up_refuses_at_root_level() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A")).unwrap();
        std::fs::write(root.join("A/v.mp4"), vec![0u8; 7]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let vid = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0))
            .unwrap();
        assert!(move_up_impl(&conn, vid).unwrap_err().contains("最上层"));
    }

    /// 移到任意文件夹：可以移到项目根目录（depth=0），并同步 folder_id 与 path。
    #[test]
    fn move_to_folder_can_target_project_root() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A/B")).unwrap();
        std::fs::write(root.join("A/B/v.mp4"), vec![0u8; 7]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let vid = conn
            .query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0))
            .unwrap();
        let root_folder = conn
            .query_row(
                "SELECT id FROM folders WHERE depth = 0 AND project_id = ?1",
                params![pid],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();

        let target = move_to_folder_impl(&conn, vid, root_folder).unwrap();
        assert_eq!(target, root.join("v.mp4"));
        assert!(target.exists());
        assert!(!root.join("A/B/v.mp4").exists());

        let (folder_id, path): (i64, String) = conn
            .query_row(
                "SELECT folder_id, path FROM videos WHERE id = ?1",
                params![vid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(folder_id, root_folder);
        assert_eq!(path, root.join("v.mp4").to_string_lossy().to_string());
    }

    /// 移到同一个文件夹要明确报错，而不是静默成功。
    #[test]
    fn move_to_folder_refuses_same_folder() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A")).unwrap();
        std::fs::write(root.join("A/v.mp4"), vec![0u8; 7]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let (vid, folder_id): (i64, i64) = conn
            .query_row(
                "SELECT v.id, v.folder_id FROM videos v LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(
            move_to_folder_impl(&conn, vid, folder_id)
                .unwrap_err()
                .contains("已经在目标文件夹里")
        );
    }

    /// 目标文件夹里已有同名文件时要拦住，不能覆盖。
    #[test]
    fn move_to_folder_refuses_existing_name() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("A")).unwrap();
        std::fs::create_dir_all(root.join("B")).unwrap();
        std::fs::write(root.join("A/v.mp4"), vec![0u8; 7]).unwrap();
        std::fs::write(root.join("B/v.mp4"), vec![0u8; 8]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let vid = conn
            .query_row(
                "SELECT v.id FROM videos v JOIN folders f ON v.folder_id = f.id
                 WHERE f.path = ?1",
                params![root.join("A").to_string_lossy().to_string()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let b_id = conn
            .query_row(
                "SELECT id FROM folders WHERE path = ?1",
                params![root.join("B").to_string_lossy().to_string()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let err = move_to_folder_impl(&conn, vid, b_id).unwrap_err();
        assert!(err.contains("已经有"), "实际错误：{err}");
        assert!(root.join("A/v.mp4").exists(), "原文件不该被动");
    }

    /// 回归：根文件夹改名后会以「新路径」再建一个项目，同一个库文件里同时存在两个项目。
    /// 查询必须按 project_id 过滤，否则文件夹和视频会重复显示。
    #[test]
    fn queries_are_scoped_to_one_project() {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();

        let root_a = base.path().join("A");
        let root_b = base.path().join("B");
        std::fs::create_dir_all(root_a.join("sub")).unwrap();
        std::fs::create_dir_all(root_b.join("sub")).unwrap();
        std::fs::write(root_a.join("sub").join("a.mp4"), vec![0u8; 1]).unwrap();
        std::fs::write(root_b.join("sub").join("b.mp4"), vec![0u8; 1]).unwrap();

        let id_a = scanner::create_project(&conn, &root_a).unwrap();
        scanner::initial_scan(&conn, id_a, &root_a).unwrap();
        let id_b = scanner::create_project(&conn, &root_b).unwrap();
        scanner::initial_scan(&conn, id_b, &root_b).unwrap();

        let folders_a = query_folders(&conn, id_a).unwrap();
        let folders_b = query_folders(&conn, id_b).unwrap();
        assert_eq!(folders_a.len(), 2, "项目 A：根 + sub");
        assert_eq!(folders_b.len(), 2, "项目 B：根 + sub");
        assert!(folders_a.iter().all(|f| f.project_id == id_a));
        assert!(folders_b.iter().all(|f| f.project_id == id_b));

        let v_a = query_videos(&conn, id_a, None, query::SortKey::Name, false, false).unwrap();
        let v_b = query_videos(&conn, id_b, None, query::SortKey::Name, false, false).unwrap();
        assert_eq!(v_a.len(), 1);
        assert_eq!(v_b.len(), 1);
        assert_eq!(v_a[0].file_name, "a.mp4");
        assert_eq!(v_b[0].file_name, "b.mp4");
    }

    /// 视频行要带上标签。
    #[test]
    fn query_videos_fills_tags() {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("v.mp4"), vec![0u8; 5]).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();
        let t = tags::create_tag(&conn, pid, "蓝光", None).unwrap();
        let vid = conn.query_row("SELECT id FROM videos LIMIT 1", [], |r| r.get::<_, i64>(0)).unwrap();
        tags::add_tags_to_videos(&conn, pid, &[vid], &[t.id]).unwrap();

        let rows = query_videos(&conn, pid, None, query::SortKey::Name, false, false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tag_ids, vec![t.id]);
        assert_eq!(rows[0].tag_names, vec!["蓝光".to_string()]);
    }

    /// 回归：list_videos（浏览模式）也要响应排序，不再固定按 file_name。
    #[test]
    fn query_videos_honors_sort() {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("b.mp4"), vec![0u8; 30]).unwrap();
        std::fs::write(root.join("c.mp4"), vec![0u8; 20]).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        fn names(rows: &[VideoRow]) -> Vec<&str> {
            rows.iter().map(|v| v.file_name.as_str()).collect()
        }

        let by_size = query_videos(&conn, pid, None, query::SortKey::Size, true, false).unwrap();
        assert_eq!(names(&by_size), vec!["b.mp4", "c.mp4", "a.mp4"]);

        let by_name = query_videos(&conn, pid, None, query::SortKey::Name, false, false).unwrap();
        assert_eq!(names(&by_name), vec!["a.mp4", "b.mp4", "c.mp4"]);
    }

    /// 回归：浏览模式排序时 duration 为 NULL 也排最后（与搜索一致）。
    #[test]
    fn query_videos_duration_nulls_sort_last() {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("b.mp4"), vec![0u8; 10]).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();
        let b = conn
            .query_row("SELECT id FROM videos WHERE file_name='b.mp4'", [], |r| r.get::<_, i64>(0))
            .unwrap();
        conn.execute("UPDATE videos SET duration_sec = 5.0 WHERE id = ?1", params![b])
            .unwrap();

        let rows = query_videos(&conn, pid, None, query::SortKey::Duration, true, false).unwrap();
        let names: Vec<&str> = rows.iter().map(|v| v.file_name.as_str()).collect();
        assert_eq!(names, vec!["b.mp4", "a.mp4"]);
    }

    /// 垃圾箱视图只列 trashed_at 非空的视频；正常浏览自动排除垃圾箱。
    #[test]
    fn query_videos_trash_mode_filters_by_trashed() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("keep.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("gone.mp4"), vec![0u8; 20]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let gone = conn
            .query_row("SELECT id FROM videos WHERE file_name='gone.mp4'", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        trash::trash(&conn, pid, gone, db::now_ms()).unwrap();

        let normal = query_videos(&conn, pid, None, query::SortKey::Name, false, false).unwrap();
        assert_eq!(normal.len(), 1);
        assert_eq!(normal[0].file_name, "keep.mp4");

        let trash_list = query_videos(&conn, pid, None, query::SortKey::Name, false, true).unwrap();
        assert_eq!(trash_list.len(), 1);
        assert_eq!(trash_list[0].file_name, "gone.mp4");
        assert!(trash_list[0].trashed_at.is_some());
    }

    /// 构造两个项目 A/B，各自一个视频。返回 (临时目录, conn, id_a, id_b, v_a, v_b)。
    fn two_projects() -> (tempfile::TempDir, Connection, i64, i64, i64, i64) {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let root_a = base.path().join("A");
        let root_b = base.path().join("B");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root_b.join("b.mp4"), vec![0u8; 20]).unwrap();
        let id_a = scanner::create_project(&conn, &root_a).unwrap();
        scanner::initial_scan(&conn, id_a, &root_a).unwrap();
        let id_b = scanner::create_project(&conn, &root_b).unwrap();
        scanner::initial_scan(&conn, id_b, &root_b).unwrap();
        let v_a = conn
            .query_row("SELECT id FROM videos WHERE project_id=?1", params![id_a], |r| r.get(0))
            .unwrap();
        let v_b = conn
            .query_row("SELECT id FROM videos WHERE project_id=?1", params![id_b], |r| r.get(0))
            .unwrap();
        (base, conn, id_a, id_b, v_a, v_b)
    }

    /// 回归：delete_tag 命令按当前项目隔离，删不到别的项目的标签，也不级联删其关联。
    /// （命令需要 Tauri 的 State，无法在单测里直接调用；这里测的是命令委托的同一函数。）
    #[test]
    fn delete_tag_is_project_isolated() {
        let (_base, conn, id_a, id_b, _v_a, v_b) = two_projects();
        let t_b = tags::create_tag(&conn, id_b, "B标签", None).unwrap();
        tags::add_tags_to_videos(&conn, id_b, &[v_b], &[t_b.id]).unwrap();

        let err = tags::delete_tag(&conn, id_a, t_b.id).unwrap_err();
        assert!(err.to_string().contains("标签不存在"));

        let tag_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tags WHERE id=?1 AND project_id=?2",
                params![t_b.id, id_b],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tag_exists, 1, "B 的标签应还在");
        let links: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM video_tags WHERE video_id=?1 AND tag_id=?2",
                params![v_b, t_b.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(links, 1, "B 的标签关联应还在（没被级联删掉）");
    }

    /// 回归：set_rating / set_rating_for_videos 命令按当前项目隔离。
    #[test]
    fn set_rating_is_project_isolated() {
        let (_base, conn, id_a, _id_b, _v_a, v_b) = two_projects();
        tags::set_rating(&conn, id_a, v_b, 5).unwrap();
        let r: i32 = conn
            .query_row("SELECT rating FROM videos WHERE id=?1", params![v_b], |r| r.get(0))
            .unwrap();
        assert_eq!(r, 0, "别的项目的视频星级不该被改");

        tags::set_rating_for_videos(&conn, id_a, &[v_b], 4).unwrap();
        let r: i32 = conn
            .query_row("SELECT rating FROM videos WHERE id=?1", params![v_b], |r| r.get(0))
            .unwrap();
        assert_eq!(r, 0, "批量设置也不该改别的项目的视频");
    }

    /// 回归：add_tags_to_videos 命令只处理本项目的 video_id / tag_id，
    /// 跨项目 id 被忽略，不报错、不写入。
    #[test]
    fn add_tags_is_project_isolated() {
        let (_base, conn, id_a, _id_b, v_a, v_b) = two_projects();
        let t_a = tags::create_tag(&conn, id_a, "A标签", None).unwrap();
        let t_b = tags::create_tag(&conn, _id_b, "B标签", None).unwrap();

        // 混合批次：合法 (v_a, t_a) + 非法 (v_b, t_b)，只应写入合法那一对。
        tags::add_tags_to_videos(&conn, id_a, &[v_a, v_b], &[t_a.id, t_b.id]).unwrap();

        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM video_tags", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 1, "只应产生本项目的关联");
        assert_eq!(tags::video_tag_ids(&conn, v_a).unwrap(), vec![t_a.id]);
        assert!(tags::video_tag_ids(&conn, v_b).unwrap().is_empty());
    }

    /// 回归：purge_missing 后重算文件夹聚合，父文件夹的 total_* 不再保留已删项。
    #[test]
    fn purge_missing_recomputes_folder_aggregates() {
        let base = tempfile::tempdir().unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a").join("a.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("b.mp4"), vec![0u8; 20]).unwrap();
        let pid = scanner::create_project(&conn, &root).unwrap();
        scanner::initial_scan(&conn, pid, &root).unwrap();

        let a_path = root.join("a").to_string_lossy().to_string();
        let a_id: i64 = conn
            .query_row("SELECT id FROM folders WHERE path=?1", params![a_path], |r| r.get(0))
            .unwrap();
        // 直接标记丢失（绕开 resync 的重算），制造「聚合仍是旧值」的状态。
        conn.execute("UPDATE folders SET missing=1 WHERE id=?1", params![a_id])
            .unwrap();
        conn.execute("UPDATE videos SET missing=1 WHERE folder_id=?1", params![a_id])
            .unwrap();

        let before: (i64, i32) = conn
            .query_row(
                "SELECT total_size_bytes, total_video_count FROM folders WHERE depth=0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(before, (30, 2), "标记 missing 不改聚合，旧值应保留");

        purge_missing_impl(&conn, pid).unwrap();

        let after: (i64, i32) = conn
            .query_row(
                "SELECT total_size_bytes, total_video_count FROM folders WHERE depth=0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(after, (20, 1), "purge 后父文件夹聚合要重算");

        let folder_gone: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders WHERE id=?1", params![a_id], |r| r.get(0))
            .unwrap();
        assert_eq!(folder_gone, 0);
        let videos: i64 = conn
            .query_row("SELECT COUNT(*) FROM videos WHERE project_id=?1", params![pid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(videos, 1);
    }
}
