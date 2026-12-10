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
#[serde(rename_all = "camelCase")]
pub struct HighlightRow {
    pub id: i64,
    pub video_id: i64,
    /// 精确时间（秒），跳转用。
    pub time_sec: f64,
    pub created_at: i64,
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
    /// 用户手写的「简介」，空串表示没写。
    pub note: String,
    /// 放入垃圾箱的时刻（Unix 毫秒）；NULL = 不在垃圾箱。
    pub trashed_at: Option<i64>,
    #[serde(rename = "tagIds")]
    pub tag_ids: Vec<i64>,
    #[serde(rename = "tagNames")]
    pub tag_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagRow {
    pub id: i64,
    pub name: String,
    pub count: i64,
    /// 所属分类；None = 未分类。前端按分类分组展示。
    #[serde(rename = "categoryId")]
    pub category_id: Option<i64>,
    #[serde(rename = "categoryName")]
    pub category_name: Option<String>,
}

/// 标签分类：项目级，不同项目各有一套。
#[derive(Debug, Clone, Serialize)]
pub struct CategoryRow {
    pub id: i64,
    pub name: String,
    /// 该分类下的标签个数（不是视频数）。
    #[serde(rename = "tagCount")]
    pub tag_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayLogRow {
    pub id: i64,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
    pub play_sec: f64,
    pub start_pos_sec: f64,
    pub end_pos_sec: f64,
}

#[derive(Debug, Default, Serialize)]
pub struct ScanStats {
    pub folders: i64,
    pub videos: i64,
    pub skipped_inaccessible: i64,
    /// 本次扫描时因超过保留期自动删除的垃圾箱视频数。
    pub expired_trash: i64,
}

pub fn i_to_bool(i: i64) -> bool {
    i != 0
}
