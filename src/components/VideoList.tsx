import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  api,
  formatSize,
  formatTime,
  isSearching,
  type FolderRow,
  type SearchParams,
  type VideoRow,
} from "../api";
import TagAssignDialog, { type TagAssignPlan } from "./TagAssignDialog";
import ScrollEdges from "./ScrollEdges";

/** 悬停提示是原生 title，长篇简介会撑满屏幕，所以只给前 4 行 / 120 字。 */
const NOTE_HINT_LINES = 4;
const NOTE_HINT_CHARS = 120;

function noteHint(note: string): string {
  const lines = note.trim().split("\n").filter((l) => l.trim() !== "");
  if (lines.length === 0) return "";
  let cut = lines.length > NOTE_HINT_LINES;
  let out = lines.slice(0, NOTE_HINT_LINES).join("\n");
  if (out.length > NOTE_HINT_CHARS) {
    out = out.slice(0, NOTE_HINT_CHARS).trimEnd();
    cut = true;
  }
  return cut ? `${out}…` : out;
}

export default function VideoList({
  folderId,
  params,
  reloadTick,
  onPick,
  onLoaded,
  currentVideoId,
  detailId,
  onBatched,
  trash = false,
}: {
  folderId: number | null;
  params: SearchParams;
  reloadTick?: number;
  onPick?: (v: VideoRow) => void;
  /** 每次列表更新后回传当前列表，供父组件计算上一集/下一集。 */
  onLoaded?: (videos: VideoRow[]) => void;
  /** 正在播放的视频 id，用来在列表里高亮。 */
  currentVideoId?: number | null;
  /** 右栏详情当前展示的视频 id，用来在列表里标记。 */
  detailId?: number | null;
  /** 批量操作完成后通知父组件刷新右栏详情，否则详情还挂着旧的标签/星级。 */
  onBatched?: () => void;
  /** 垃圾箱视图：只列垃圾箱视频，不参与搜索、不提供批量。 */
  trash?: boolean;
}) {
  const [videos, setVideos] = useState<VideoRow[]>([]);
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  // 批量标签会随标签库一直涨，所以不在批量条上铺开，改走弹窗（同标签筛选）。
  const [batchOpen, setBatchOpen] = useState(false);
  const parentRef = useRef<HTMLDivElement>(null);
  const allRef = useRef<HTMLInputElement>(null);

  // 部分选中时复选框要走原生 indeterminate（半选）：它不是受控属性，只能命令式设。
  useEffect(() => {
    if (allRef.current) {
      allRef.current.indeterminate = selected.size > 0 && selected.size < videos.length;
    }
  }, [selected, videos]);

  // 全选覆盖的是「当前列表」全部视频（含虚拟滚动没渲染出来的行）；
  // 已有任何选中时点一下即清空，等于原来的「取消选择」。
  const toggleAll = () =>
    setSelected((prev) =>
      prev.size > 0 ? new Set<number>() : new Set(videos.map((v) => v.id)),
    );

  const searching = isSearching(params);

  useEffect(() => {
    let alive = true;
    const load = async () => {
      try {
        if (trash) {
          const v = await api.listVideos(null, params.sort, params.sortDesc, true);
          if (!alive) return;
          setFolders([]);
          setVideos(v);
        } else if (searching) {
          const r = await api.search(params);
          if (!alive) return;
          setFolders(r.folders);
          setVideos(r.videos);
        } else {
          const v = await api.listVideos(folderId, params.sort, params.sortDesc);
          if (!alive) return;
          setFolders([]);
          setVideos(v);
        }
      } catch {
        if (alive) {
          setFolders([]);
          setVideos([]);
        }
      }
    };
    load();
    return () => {
      alive = false;
    };
  }, [folderId, params, reloadTick, trash, searching]);

  // 回传当前列表（含空列表/出错后的清空），只在 videos 真的变化时通知，避免死循环。
  useEffect(() => {
    onLoaded?.(videos);
  }, [videos, onLoaded]);

  const rowVirtualizer = useVirtualizer({
    count: videos.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 30,
    overscan: 20,
  });

  // 列表重载后把「详情中」那一行拉回视野（移动文件后它会换到别的文件夹）。
  // align:"auto" 表示只在它真的看不见时才滚动，所以单击选行不会让列表跳动。
  useEffect(() => {
    if (detailId == null) return;
    const i = videos.findIndex((v) => v.id === detailId);
    if (i >= 0) rowVirtualizer.scrollToIndex(i, { align: "auto" });
  }, [videos, detailId, rowVirtualizer]);

  const toggle = (id: number) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const refresh = async () => {
    try {
      const v = trash
        ? await api.listVideos(null, params.sort, params.sortDesc, true)
        : searching
          ? (await api.search(params)).videos
          : await api.listVideos(folderId, params.sort, params.sortDesc);
      setVideos(v);
    } catch {
      setVideos([]);
    }
  };

  const batchApply = async (plan: TagAssignPlan) => {
    const ids = [...selected];
    if (plan.addIds.length > 0) await api.addTagsToVideos(ids, plan.addIds);
    if (plan.removeIds.length > 0) await api.removeTagsFromVideos(ids, plan.removeIds);
    if (plan.rating !== null) await api.setRatingForVideos(ids, plan.rating);
    setSelected(new Set());
    setBatchOpen(false);
    await refresh();
    onBatched?.();
  };

  return (
    <div className="list">
      {!trash && (
        <div className="list-head">
          <label className="head-all" title="全选 / 取消选择当前列表的全部视频">
            <input
              type="checkbox"
              ref={allRef}
              checked={videos.length > 0 && selected.size === videos.length}
              disabled={videos.length === 0}
              onChange={toggleAll}
            />
            <span>全选</span>
          </label>
          <span className="muted head-count" title="已选 / 总数">
            {selected.size}/{videos.length}
          </span>
          <div className="head-ops">
            <button
              className="btn btn-primary btn-sm"
              disabled={selected.size === 0}
              onClick={() => setBatchOpen(true)}
              title={selected.size === 0 ? "先勾选左侧复选框" : "批量加标签 / 评星级"}
            >
              批量操作
            </button>
          </div>
        </div>
      )}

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

      {batchOpen && (
        <TagAssignDialog
          mode="batch"
          videoCount={selected.size}
          initialTagIds={[]}
          showRating
          onApply={batchApply}
          onClose={() => setBatchOpen(false)}
        />
      )}

      <div className="list-body">
        <div className="list-rows" ref={parentRef}>
          <div style={{ height: rowVirtualizer.getTotalSize(), position: "relative" }}>
            {rowVirtualizer.getVirtualItems().map((vi) => {
              const v = videos[vi.index];
              // 时长/大小不再占列表列，收进悬停提示（完整信息在右栏详情）。
              const stat = `${v.duration_sec != null ? formatTime(v.duration_sec) : "--:--"} · ${formatSize(v.size_bytes)} · ${v.open_count} 次`;
              const hint = noteHint(v.note);
              const trashInfo =
                trash && v.trashed_at != null
                  ? `\n放入垃圾箱：${new Date(v.trashed_at).toLocaleString()}（超过 15 天自动删除）`
                  : "";
              return (
                <div
                  key={v.id}
                  className={`v-row${selected.has(v.id) ? " sel" : ""}${
                    currentVideoId === v.id ? " now" : ""
                  }${detailId === v.id ? " detail-row" : ""}`}
                  title={`${v.file_name}\n${stat}${
                    hint ? `\n简介：${hint}` : ""
                  }${trashInfo}${trash ? "" : "\n单击查看详情 · 左侧勾选加入批量"}`}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    height: vi.size,
                    transform: `translateY(${vi.start}px)`,
                  }}
                  onClick={() => onPick?.(v)}
                >
                  {/* 整格都是复选热区，避免「想勾选却点成开详情」；垃圾箱视图无批量，不渲染复选框 */}
                  {!trash ? (
                    <label className="cell-check" onClick={(e) => e.stopPropagation()}>
                      <input
                        type="checkbox"
                        checked={selected.has(v.id)}
                        onChange={() => toggle(v.id)}
                      />
                    </label>
                  ) : (
                    <span className="cell-check" />
                  )}
                  <span className="star" title={`${v.rating} 星`}>
                    {"★".repeat(v.rating) || "—"}
                  </span>
                  <span className="fname">{v.file_name}</span>
                  <span className="muted tags-cell">{v.tagNames.join("、")}</span>
                  <span className="muted open-cell">{v.open_count} 次</span>
                </div>
              );
            })}
          </div>
        </div>
        <ScrollEdges target={parentRef} />
      </div>
    </div>
  );
}
