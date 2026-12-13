import { useEffect, useState } from "react";
import {
  api,
  formatSize,
  formatTime,
  NOTE_MAX_CHARS,
  type FolderRow,
  type VideoRow,
} from "../api";
import TagAssignDialog, { type TagAssignPlan } from "./TagAssignDialog";
import FolderPickDialog from "./FolderPickDialog";
import SubtitleSection from "./SubtitleSection";
import { reportError } from "../errors";

export default function VideoDetail({
  video,
  currentVideoId,
  onPlayThis,
  onChanged,
  onRename,
  onMoveUp,
  canMoveUp,
  onMoveToFolder,
  folders,
  onTrash,
  onRestore,
  onDelete,
}: {
  video: VideoRow | null;
  /** 正在播放的视频 id；与当前详情一致时「播放此视频」禁用。 */
  currentVideoId?: number | null;
  /** 播放这个视频（已含结算并停掉正在播的那个）。 */
  onPlayThis: (id: number) => Promise<void>;
  onChanged: (id: number) => Promise<void>;
  /** 改名（已含确认与失败提示），返回新的文件名。 */
  onRename: (id: number, newName: string) => Promise<string>;
  /** 上移到上一层（已含确认与失败提示）。 */
  onMoveUp: (id: number) => Promise<void>;
  /** 当前目录是根、或上一层就是根时为 false，此时按钮禁用。 */
  canMoveUp: boolean;
  /** 移动到指定文件夹（已含确认与失败提示）。 */
  onMoveToFolder: (id: number, folderId: number) => Promise<void>;
  /** 目录树数据，给「移动到…」弹窗用。 */
  folders: FolderRow[];
  /** 放入垃圾箱（文件仍在原路径）。 */
  onTrash: (id: number) => Promise<void>;
  /** 从垃圾箱还原。 */
  onRestore: (id: number) => Promise<void>;
  /** 彻底删除（含二次确认）。 */
  onDelete: (id: number) => Promise<void>;
}) {
  const [tick, setTick] = useState(0);
  const [editing, setEditing] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [noteEditing, setNoteEditing] = useState(false);
  const [noteDraft, setNoteDraft] = useState("");
  // 加标签走全软件统一的 TagAssignDialog（与批量操作同一个组件）。
  const [tagOpen, setTagOpen] = useState(false);
  // 「移动到…」的目录选择弹窗。
  const [moveOpen, setMoveOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState("");
  const [switching, setSwitching] = useState(false);
  // 高能点只显示个数（完整列表在播放页）。null = 还没查到。
  const [markCount, setMarkCount] = useState<number | null>(null);

  useEffect(() => {
    setEditing(false);
    setNoteEditing(false);
    setMoveOpen(false);
    setMsg("");
  }, [video?.id]);

  useEffect(() => {
    if (video == null) {
      setMarkCount(null);
      return;
    }
    api
      .listHighlights(video.id)
      .then((rows) => setMarkCount(rows.length))
      .catch(() => setMarkCount(null));
  }, [video?.id]);

  if (!video) {
    return <div className="muted video-detail-empty">单击视频查看详情</div>;
  }

  const trashed = video.trashed_at != null;
  const trashDaysAgo =
    video.trashed_at != null
      ? Math.max(1, Math.ceil((Date.now() - video.trashed_at) / 86_400_000))
      : 0;

  const run = async (fn: () => Promise<void>, okMsg: string) => {
    setBusy(true);
    setMsg("");
    try {
      await fn();
      setMsg(okMsg);
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
      setTick((t) => t + 1);
    }
  };

  const setRating = async (r: number) => {
    await api.setRating(video.id, r).catch((e) => reportError("设置星级失败", e));
    await onChanged(video.id);
    setTick((t) => t + 1);
  };

  // 弹窗交回的是差集，所以这里只管执行，不需要知道原来有什么。
  const applyTags = async (plan: TagAssignPlan) => {
    if (plan.addIds.length > 0) await api.addTagsToVideos([video.id], plan.addIds);
    if (plan.removeIds.length > 0) await api.removeTagsFromVideos([video.id], plan.removeIds);
    setTagOpen(false);
    await onChanged(video.id);
    setTick((t) => t + 1);
  };

  const playThis = async () => {
    if (switching || video.id === currentVideoId) return;
    setSwitching(true);
    setMsg("");
    try {
      await onPlayThis(video.id);
    } catch (e) {
      setMsg(String(e));
    } finally {
      setSwitching(false);
      setTick((t) => t + 1);
    }
  };

  const submitRename = async () => {
    const v = nameDraft.trim();
    if (!v || v === video.file_name) {
      setEditing(false);
      return;
    }
    setBusy(true);
    setMsg("");
    try {
      const finalName = await onRename(video.id, v);
      setEditing(false);
      setMsg(`已改名为「${finalName}」`);
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
      setTick((t) => t + 1);
    }
  };

  const startNoteEdit = () => {
    setNoteDraft(video.note);
    setMsg("");
    setNoteEditing(true);
  };

  const noteDirty = noteDraft !== video.note;

  const saveNote = async () => {
    setBusy(true);
    setMsg("");
    try {
      // 后端会 trim/截断，返回的才是落库文本；仍走 onChanged 让父组件刷新详情。
      await api.setNote(video.id, noteDraft);
      setNoteEditing(false);
      await onChanged(video.id);
      setMsg("简介已保存");
    } catch (e) {
      // 失败时保持编辑态，草稿还在，用户不用重打。
      setMsg(String(e));
    } finally {
      setBusy(false);
      setTick((t) => t + 1);
    }
  };

  return (
    <div className="video-detail" key={`${video.id}-${tick}`}>
      <button
        className="btn btn-primary btn-block video-detail-play"
        disabled={video.id === currentVideoId || switching}
        onClick={playThis}
        title={
          video.id === currentVideoId
            ? "这个视频正在播放"
            : "结算并停掉正在播放的视频，然后播放这个视频"
        }
      >
        {video.id === currentVideoId ? "✓ 正在播放" : switching ? "切换中…" : "▶ 播放此视频"}
      </button>

      <div className="row name-row">
        <span>文件名</span>
        {editing ? (
          <>
            <input
              className="name-input"
              value={nameDraft}
              autoFocus
              onChange={(e) => setNameDraft(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") submitRename();
                if (e.key === "Escape") setEditing(false);
              }}
            />
            <button className="btn btn-primary btn-sm" onClick={submitRename} disabled={busy}>
              确定
            </button>
            <button className="btn btn-sm" onClick={() => setEditing(false)} disabled={busy}>
              取消
            </button>
          </>
        ) : (
          <>
            <span className="fname" title={video.file_name}>
              {video.file_name}
            </span>
            {!trashed && (
              <button
                className="btn btn-sm"
                onClick={() => {
                  setNameDraft(video.file_name);
                  setMsg("");
                  setEditing(true);
                }}
              >
                改名
              </button>
            )}
          </>
        )}
      </div>
      <div className="muted path">{video.path}</div>

      {!trashed && (
        <>
          <div className="row note-row">
        <span>简介</span>
        {noteEditing ? (
          <div className="note-edit">
            <textarea
              className="note-input"
              rows={5}
              maxLength={NOTE_MAX_CHARS}
              value={noteDraft}
              autoFocus
              placeholder="这片子讲了什么、在第几集、适合什么时候看…"
              onChange={(e) => setNoteDraft(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
                  e.preventDefault();
                  saveNote();
                }
                if (e.key === "Escape") {
                  e.preventDefault();
                  setNoteEditing(false);
                }
              }}
            />
            <div className="note-ops">
              <span className="muted note-count">
                {noteDraft.length}/{NOTE_MAX_CHARS}
                {noteDirty && <span className="note-dirty"> · 未保存</span>}
              </span>
              <button className="btn btn-primary btn-sm" onClick={saveNote} disabled={busy || !noteDirty}>
                保存
              </button>
              <button className="btn btn-sm" onClick={() => setNoteEditing(false)} disabled={busy}>
                取消
              </button>
            </div>
          </div>
        ) : (
          <>
            {/* 整块可点：点文字就进编辑，不用先找那个小按钮 */}
            <div
              className={video.note ? "note-text" : "note-text note-empty"}
              title="点击编辑简介"
              onClick={startNoteEdit}
            >
              {video.note || "还没写简介"}
            </div>
            <button className="btn btn-sm note-edit-btn" onClick={startNoteEdit}>
              编辑
            </button>
          </>
        )}
      </div>

      <div className="row">
        <span>星级</span>
        <div className="btn-seg">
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
      </div>

      <div className="row">
        <span>标签</span>
        <div className="tagchips">
          {video.tagNames.length === 0 ? (
            <span className="muted">还没打标签</span>
          ) : (
            video.tagNames.map((n) => (
              <button
                key={n}
                className="btn-chip on"
                onClick={() => setTagOpen(true)}
                title="点开编辑标签"
              >
                {n}
              </button>
            ))
          )}
          <button className="btn btn-sm btn-ghost" onClick={() => setTagOpen(true)}>
            编辑标签
          </button>
        </div>
      </div>

      {tagOpen && (
        <TagAssignDialog
          mode="single"
          videoCount={1}
          initialTagIds={video.tagIds}
          onApply={applyTags}
          onClose={() => setTagOpen(false)}
        />
      )}
        </>
      )}

      {moveOpen && (
        <FolderPickDialog
          folders={folders}
          currentFolderId={video.folder_id}
          onPick={async (folderId) => {
            setMoveOpen(false);
            setBusy(true);
            setMsg("");
            try {
              await onMoveToFolder(video.id, folderId);
              setMsg("已移动");
            } catch (e) {
              setMsg(String(e));
            } finally {
              setBusy(false);
              setTick((t) => t + 1);
            }
          }}
          onClose={() => setMoveOpen(false)}
        />
      )}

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
        <dt>高能点</dt>
        <dd title="在播放页点「🔥 高能」记录，点胶囊即可跳转">
          {markCount == null ? "…" : markCount > 0 ? `🔥 ${markCount} 个` : "—"}
        </dd>
      </dl>

      {!trashed && (
        <div className="row">
          <span>移动</span>
          <button
            className="btn btn-sm"
            disabled={!canMoveUp}
            title={
              canMoveUp
                ? "把这个视频剪切到上一层文件夹"
                : "该视频已经在最上层（当前目录是根，或上一层就是根）"
            }
            onClick={async () => {
              setBusy(true);
              setMsg("");
              try {
                await onMoveUp(video.id);
                setMsg("已移动到上一层");
              } catch (e) {
                setMsg(String(e));
              } finally {
                setBusy(false);
                setTick((t) => t + 1);
              }
            }}
          >
            ⬆ 上移一层
          </button>
          <button
            className="btn btn-sm"
            disabled={busy}
            title="把这个视频移动到任意文件夹"
            onClick={() => {
              setMsg("");
              setMoveOpen(true);
            }}
          >
            📁 移动到…
          </button>
        </div>
      )}

      {!trashed && <SubtitleSection videoId={video.id} currentVideoId={currentVideoId} />}

      <div className="row">
        <span>垃圾箱</span>
        {trashed ? (
          <>
            <button
              className="btn btn-sm"
              disabled={busy}
              onClick={() => run(() => onRestore(video.id), "已还原")}
              title="把视频移出垃圾箱，恢复正常可见"
            >
              ⤴ 还原
            </button>
            <button
              className="btn btn-sm btn-danger"
              disabled={busy}
              onClick={() => run(() => onDelete(video.id), "")}
              title="把文件从磁盘上永久删除，不可恢复"
            >
              🗑 彻底删除
            </button>
          </>
        ) : (
          <button
            className="btn btn-sm"
            disabled={busy}
            onClick={() => run(() => onTrash(video.id), "已放入垃圾箱")}
            title="放入垃圾箱（文件仍在原路径，可从垃圾箱还原）"
          >
            🗑 放入垃圾箱
          </button>
        )}
      </div>

      {trashed && (
        <div className="muted trash-hint">
          已放入垃圾箱{trashDaysAgo > 0 ? ` ${trashDaysAgo} 天` : ""}，超过 15 天未还原会自动删除
        </div>
      )}

      {msg && <div className="video-detail-msg">{msg}</div>}
    </div>
  );
}
