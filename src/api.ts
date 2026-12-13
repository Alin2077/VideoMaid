import { invoke } from "@tauri-apps/api/core";
import { check as checkUpdate, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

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

// 与 Rust 侧 tags::NOTE_MAX_CHARS 保持一致，超出部分由后端截断。
export const NOTE_MAX_CHARS = 4000;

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
  /** 用户手写的简介，空串表示没写。 */
  note: string;
  /** 放入垃圾箱的时刻（Unix 毫秒）；null = 不在垃圾箱。 */
  trashed_at: number | null;
  tagIds: number[];
  tagNames: string[];
}

export interface ScanStats {
  folders: number;
  videos: number;
  skipped_inaccessible: number;
  /** 本次扫描时因超过保留期自动删除的垃圾箱视频数。 */
  expired_trash: number;
}

export interface TagRow {
  id: number;
  name: string;
  count: number;
  /** 所属分类；null = 未分类。 */
  categoryId: number | null;
  categoryName: string | null;
}

/** 标签分类：项目级，每个项目各有一套。 */
export interface CategoryRow {
  id: number;
  name: string;
  /** 该分类下有多少个标签（不是视频数）。 */
  tagCount: number;
}

export interface HighlightRow {
  id: number;
  videoId: number;
  /** 时间点（秒），跳转用。 */
  timeSec: number;
  createdAt: number;
}

export interface DeleteFolderReport {
  /** 删掉的文件夹数（含子文件夹）。 */
  folders: number;
  /** 连带删掉的视频数。 */
  videos: number;
  /** 正在播放的视频在被删的目录里（后端已结算停播）。 */
  stoppedCurrent: boolean;
}

export interface SearchResults {
  videos: VideoRow[];
}

export interface PlayerState {
  videoId: number | null;
  timePos: number;
  duration: number;
  paused: boolean;
  speed: number;
  /** 正在播放的文件名（后端从会话路径取，独立窗口靠它显示）。 */
  name?: string;
  /** 画面当前在独立播放窗口里。 */
  detached: boolean;
}

export interface SubtitleSegment {
  seq: number;
  startMs: number;
  endMs: number;
  sourceText: string;
  translatedText: string;
}

/** 字幕生成任务状态。status: idle / running / done / failed。 */
export interface SubtitleJobStatus {
  videoId: number;
  status: "idle" | "running" | "done" | "failed";
  stage: string;
  progress: number;
  error: string;
  sourceLang: string;
  targetLang: string;
  model: string;
  hasSubtitles: boolean;
  count: number;
  updatedAt: number;
}

export interface AssetStatus {
  whisper: boolean;
  python: boolean;
  asrModel: boolean;
  translateModel: boolean;
  nvidia: boolean;
  cudaReady: boolean;
  asrModelPath: string;
  translateModelPath: string;
}

export interface AboutInfo {
  appName: string;
  appVersion: string;
  tauriVersion: string;
  osName: string;
  osVersion: string;
  arch: string;
  cpu: string;
  memory: string;
  gpus: string[];
  schemaVersion: number;
  projectDb: string;
  indexDb: string;
  logPath: string;
  videos: number | null;
  folders: number | null;
  asrEngine: string;
  asrModel: string;
  translateEngine: string;
  translateModel: string;
  python: string;
  mpv: string;
  subtitleReady: boolean;
  cudaReady: boolean;
  repo: string;
}

export interface PlayLogRow {
  id: number;
  opened_at: number;
  closed_at: number | null;
  play_sec: number;
  start_pos_sec: number;
  end_pos_sec: number;
}

export type SortKey =
  | "name"
  | "size"
  | "duration"
  | "mtime"
  | "last_opened"
  | "open_count"
  | "total_play"
  | "rating";

export interface SearchParams {
  keywords: string;
  tagIds: number[];
  tagMode: "and" | "or";
  /** 星级多选：命中的分数集合，0 = 未评分，空数组 = 不限。 */
  ratings: number[];
  scopeFolderId: number | null;
  sort: SortKey;
  sortDesc: boolean;
}

/** 是否处于搜索态：有关键词/标签/星级任一条件即走搜索，否则按文件夹浏览。 */
export const isSearching = (p: SearchParams) =>
  p.keywords.trim() !== "" || p.tagIds.length > 0 || p.ratings.length > 0;

export const api = {
  recentProjects: () => invoke<RecentProject[]>("recent_projects"),
  /** 读 Windows 系统代理（检查更新时用；非 Windows 返回 null）。 */
  systemProxy: () => invoke<string | null>("system_proxy"),
  openProject: (root: string) => invoke<ProjectRow>("open_project", { root }),
  rescan: () => invoke<ScanStats>("rescan"),
  removeProject: (root: string) => invoke<void>("remove_project", { root }),
  listFolders: () => invoke<FolderRow[]>("list_folders"),
  /** 建文件夹：parentId = 建在它下面；null = 建在项目根目录下。 */
  createFolder: (parentId: number | null, name: string) =>
    invoke<FolderRow>("create_folder", { parentId, name }),
  renameFolder: (folderId: number, name: string) =>
    invoke<FolderRow>("rename_folder", { folderId, name }),
  deleteFolder: (folderId: number) =>
    invoke<DeleteFolderReport>("delete_folder", { folderId }),
  listVideos: (folderId: number | null, sort: SortKey, sortDesc: boolean, trash = false) =>
    invoke<VideoRow[]>("list_videos", { folderId, sort, sortDesc, trash }),
  search: (p: SearchParams) =>
    invoke<SearchResults>("search", {
      keywords: p.keywords,
      tagIds: p.tagIds,
      tagMode: p.tagMode,
      ratings: p.ratings,
      scopeFolderId: p.scopeFolderId,
      sort: p.sort,
      sortDesc: p.sortDesc,
    }),
  listTags: () => invoke<TagRow[]>("list_tags"),
  /** 建标签；categoryId 传 null = 未分类。重名时返回既有那条（分类不会被改动）。 */
  createTag: (name: string, categoryId: number | null = null) =>
    invoke<TagRow>("create_tag", { name, categoryId }),
  deleteTag: (tagId: number) => invoke<void>("delete_tag", { tagId }),
  listCategories: () => invoke<CategoryRow[]>("list_categories"),
  createCategory: (name: string) => invoke<CategoryRow>("create_category", { name }),
  renameCategory: (categoryId: number, name: string) =>
    invoke<void>("rename_category", { categoryId, name }),
  /** 删分类：名下的标签退回未分类，标签本身与关联都保留。 */
  deleteCategory: (categoryId: number) => invoke<void>("delete_category", { categoryId }),
  setTagCategory: (tagId: number, categoryId: number | null) =>
    invoke<void>("set_tag_category", { tagId, categoryId }),
  renameTag: (tagId: number, name: string) => invoke<void>("rename_tag", { tagId, name }),
  /** 把 fromTagIds 合并进 intoTagId（关联去重搬运后删掉源标签）。 */
  mergeTags: (fromTagIds: number[], intoTagId: number) =>
    invoke<void>("merge_tags", { fromTagIds, intoTagId }),
  deleteUnusedTags: () => invoke<number>("delete_unused_tags"),
  setRating: (videoId: number, rating: number) =>
    invoke<void>("set_rating", { videoId, rating }),
  addTagsToVideos: (videoIds: number[], tagIds: number[]) =>
    invoke<void>("add_tags_to_videos", { videoIds, tagIds }),
  removeTagsFromVideos: (videoIds: number[], tagIds: number[]) =>
    invoke<void>("remove_tags_from_videos", { videoIds, tagIds }),
  setRatingForVideos: (videoIds: number[], rating: number) =>
    invoke<void>("set_rating_for_videos", { videoIds, rating }),
  /** 保存简介；返回后端真正落库的文本（已 trim、超长已截断），用它覆盖本地值。 */
  setNote: (videoId: number, note: string) =>
    invoke<string>("set_video_note", { videoId, note }),
  purgeMissing: () => invoke<void>("purge_missing"),
  renameVideo: (videoId: number, newName: string) =>
    invoke<string>("rename_video", { videoId, newName }),
  moveVideoToParent: (videoId: number) =>
    invoke<void>("move_video_to_parent", { videoId }),
  /** 移动到任意文件夹（含项目根目录）。 */
  moveVideoToFolder: (videoId: number, folderId: number) =>
    invoke<void>("move_video_to_folder", { videoId, folderId }),
  /** 放入垃圾箱（文件仍在原路径）。返回是否因此停掉了正在播放的视频。 */
  trashVideo: (videoId: number) => invoke<boolean>("trash_video", { videoId }),
  /** 从垃圾箱还原。 */
  restoreVideo: (videoId: number) => invoke<void>("restore_video", { videoId }),
  /** 彻底删除（磁盘文件 + 库记录）。返回是否停掉了正在播放的视频。 */
  deleteVideo: (videoId: number) => invoke<boolean>("delete_video", { videoId }),
  playerOpen: (videoId: number) => invoke<void>("player_open", { videoId }),
  playerPause: (paused: boolean) => invoke<void>("player_pause", { paused }),
  playerSeek: (seconds: number) => invoke<void>("player_seek", { seconds }),
  playerSeekTo: (seconds: number) => invoke<void>("player_seek_to", { seconds }),
  playerSpeed: (speed: number) => invoke<void>("player_speed", { speed }),
  playerClose: () => invoke<void>("player_close"),
  playerSetRect: (x: number, y: number, width: number, height: number) =>
    invoke<void>("player_set_rect", { x, y, width, height }),
  playerSetVisible: (visible: boolean) => invoke<void>("player_set_visible", { visible }),
  playerState: () => invoke<PlayerState>("player_state"),
  /** 把画面挪进独立窗口（没有正在播放的视频时后端会报错）。 */
  playerDetach: () => invoke<void>("player_detach"),
  /** 把当前播放位置记成高能点（时间由后端从 mpv 读）。 */
  addHighlight: () => invoke<HighlightRow>("add_highlight"),
  listHighlights: (videoId: number) => invoke<HighlightRow[]>("list_highlights", { videoId }),
  deleteHighlight: (id: number) => invoke<void>("delete_highlight", { id }),
  /** 把画面收回主窗口，并关掉独立窗口。 */
  playerAttach: () => invoke<void>("player_attach"),
  playerLogs: (videoId: number) => invoke<PlayLogRow[]>("player_logs", { videoId }),
  // —— 字幕 ——
  subtitleAssets: () => invoke<AssetStatus>("subtitle_assets"),
  aboutInfo: () => invoke<AboutInfo>("about_info"),
  subtitleJob: (videoId: number) =>
    invoke<SubtitleJobStatus>("subtitle_job", { videoId }),
  subtitleList: (videoId: number) =>
    invoke<SubtitleSegment[]>("subtitle_list", { videoId }),
  /** 启动生成（后台跑，进度走 subtitle-progress 事件）。forceCpu=true 时不下载 GPU 加速。 */
  subtitleGenerate: (
    videoId: number,
    sourceLang?: string,
    targetLang?: string,
    forceCpu?: boolean,
  ) => invoke<void>("subtitle_generate", { videoId, sourceLang, targetLang, forceCpu }),
  subtitleClear: (videoId: number) => invoke<void>("subtitle_clear", { videoId }),
  /** 把库里的字幕写成 .ass 并返回路径。 */
  subtitleExport: (videoId: number) =>
    invoke<string>("subtitle_export", { videoId }),
  playerSubAdd: (path: string) => invoke<void>("player_sub_add", { path }),
  playerSubDisable: () => invoke<void>("player_sub_disable"),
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
  // 字段没对上/后端还没报上来时可能是 undefined 或 NaN，别把 "NaN:NaN" 甩给用户。
  if (!Number.isFinite(sec)) return "--:--";
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  return h > 0
    ? `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`
    : `${m}:${String(r).padStart(2, "0")}`;
}

/** 自动更新（Tauri updater 插件）。 */
export const updater = {
  check: (proxy?: string | null) => (proxy ? checkUpdate({ proxy }) : checkUpdate()),
  /** 下载并安装，完成后重启。onProgress 收「已下载 / 总大小」字节数。 */
  async install(
    update: Update,
    onProgress?: (downloaded: number, total: number | undefined) => void,
  ) {
    let downloaded = 0;
    let total: number | undefined;
    await update.downloadAndInstall((evt) => {
      if (evt.event === "Started") {
        total = evt.data.contentLength;
      } else if (evt.event === "Progress") {
        downloaded += evt.data.chunkLength;
        onProgress?.(downloaded, total);
      }
    });
    await relaunch();
  },
};
