import { useMemo, useState, type ReactNode } from "react";
import { Dialog } from "./Dialog";
import { formatSize, type FolderRow } from "../api";
import { sortKey } from "../pinyin";

/**
 * 「移动到…」的目录选择弹窗：点一行选中目标文件夹，再点「移动到这里」确认。
 * 当前所在的文件夹不可选（移动到自己没有意义）。
 */
export default function FolderPickDialog({
  folders,
  currentFolderId,
  onPick,
  onClose,
}: {
  folders: FolderRow[];
  currentFolderId: number | null;
  onPick: (folderId: number) => void;
  onClose: () => void;
}) {
  const [sel, setSel] = useState<number | null>(null);

  const ids = useMemo(() => new Set(folders.map((f) => f.id)), [folders]);
  const byParent = useMemo(() => {
    const m = new Map<number | null, FolderRow[]>();
    for (const f of folders) {
      // 父节点不在本次结果里（例如被 missing 过滤）时当顶层处理，避免整棵子树消失。
      const key = f.parent_id != null && ids.has(f.parent_id) ? f.parent_id : null;
      if (!m.has(key)) m.set(key, []);
      m.get(key)!.push(f);
    }
    for (const list of m.values()) {
      // 与左栏目录树同一条排序口径（拼音），避免同一个目录在两处顺序不同。
      list.sort((a, b) => a.depth - b.depth || sortKey(a.name).localeCompare(sortKey(b.name)));
    }
    return m;
  }, [folders, ids]);

  const root = folders.find((f) => f.depth === 0) ?? null;

  const row = (f: FolderRow, depth: number, label?: string) => {
    const isCurrent = f.id === currentFolderId;
    return (
      <div
        key={f.id}
        className={`folder-pick-row${sel === f.id ? " on" : ""}${isCurrent ? " current" : ""}`}
        style={{ paddingLeft: depth * 14 + 8 }}
        onClick={() => !isCurrent && setSel(f.id)}
        title={f.path}
      >
        <span className="name">{label ?? f.name}</span>
        {label == null && (
          <span className="meta">
            {f.total_video_count} 个 · {formatSize(f.total_size_bytes)}
          </span>
        )}
        {isCurrent && <span className="tag">当前</span>}
      </div>
    );
  };

  const renderNodes = (parent: number | null, depth: number): ReactNode =>
    (byParent.get(parent) ?? [])
      .filter((f) => f.depth > 0)
      .map((f) => (
        <div key={f.id}>
          {row(f, depth)}
          {renderNodes(f.id, depth + 1)}
        </div>
      ));

  return (
    <Dialog title="移动到…" fixedSize onClose={onClose}>
      <div className="dialog-main folder-pick">
        {root && row(root, 0, "（项目根目录）")}
        {renderNodes(root?.id ?? null, 0)}
      </div>
      <div className="dialog-foot">
        <span className="muted">文件会被真正移动；标签、星级、播放记录都保留</span>
        <div className="dialog-ops">
          <button className="btn btn-sm btn-ghost" onClick={onClose}>
            取消
          </button>
          <button
            className="btn btn-sm btn-primary"
            disabled={sel == null || sel === currentFolderId}
            onClick={() => sel != null && onPick(sel)}
          >
            移动到这里
          </button>
        </div>
      </div>
    </Dialog>
  );
}
