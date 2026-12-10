import { useMemo, useRef, useState } from "react";
import { formatSize, type FolderRow } from "../api";
import { initialOf, sortKey } from "../pinyin";

// 目录树里文件夹名固定显示前 12 个字符，超出的省略；完整名走原生 title 提示。
const NAME_LIMIT = 12;

function truncateName(name: string): string {
  return name.length > NAME_LIMIT ? `${name.slice(0, NAME_LIMIT)}…` : name;
}

/** 正在编辑中的那一行：parent = 建在它下面（null = 根目录）。 */
type Editing = { parent: number | null } | null;

export default function FolderTree({
  folders,
  activeId,
  trashActive,
  onSelectTrash,
  onSelect,
  onCreate,
  onRename,
  onDelete,
}: {
  folders: FolderRow[];
  activeId: number | null;
  /** 是否处于「只看垃圾箱」视图。 */
  trashActive: boolean;
  onSelectTrash: () => void;
  onSelect: (id: number | null) => void;
  /** 建子文件夹，名字由输入框收集。 */
  onCreate: (parentId: number | null, name: string) => Promise<void>;
  onRename: (folder: FolderRow, name: string) => Promise<void>;
  onDelete: (folder: FolderRow) => void;
}) {
  const [collapsed, setCollapsed] = useState<Set<number>>(new Set());
  const [editing, setEditing] = useState<Editing>(null);
  const [renamingId, setRenamingId] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  // Esc 取消后紧跟一次 blur，用一个标记避免「取消了又被 blur 提交」。
  const skipBlur = useRef(false);

  // 根文件夹自己那一行（depth=0）不单独显示，顶层直接是它下面的子文件夹。
  // 后端可能因为 missing 过滤不返回根行，所以顶层不能依赖「找到 depth=0 的那一行」，
  // 而是取「父节点为空、或父节点不在本次结果里」的节点。
  const visible = useMemo(() => folders.filter((f) => f.depth > 0), [folders]);
  const ids = useMemo(() => new Set(visible.map((f) => f.id)), [visible]);

  const byParent = useMemo(() => {
    const m = new Map<number | null, FolderRow[]>();
    for (const f of visible) {
      if (!m.has(f.parent_id)) m.set(f.parent_id, []);
      m.get(f.parent_id)!.push(f);
    }
    // 同层按拼音排序（中文全拼 / 英文原串 / 其它），否则中文按码点排看起来是乱的。
    for (const list of m.values()) {
      list.sort((a, b) => sortKey(a.name).localeCompare(sortKey(b.name)));
    }
    return m;
  }, [visible]);

  const isTop = (f: FolderRow) => f.parent_id == null || !ids.has(f.parent_id);

  const toggle = (id: number) =>
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const startCreate = (parent: number | null) => {
    // 建在它下面时顺手展开，不然新建中的那一行看不见。
    if (parent != null) {
      setCollapsed((prev) => {
        if (!prev.has(parent)) return prev;
        const next = new Set(prev);
        next.delete(parent);
        return next;
      });
    }
    setEditing({ parent });
    setDraft("");
    setError("");
  };

  const startRename = (f: FolderRow) => {
    setEditing({ parent: null });
    setRenamingId(f.id);
    setDraft(f.name);
    setError("");
  };

  const commitCreate = async () => {
    if (editing == null) return;
    const name = draft.trim();
    if (!name) {
      setEditing(null);
      return;
    }
    setBusy(true);
    setError("");
    try {
      await onCreate(editing.parent, name);
      setEditing(null);
      setDraft("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const commitRename = async (f: FolderRow) => {
    const name = draft.trim();
    if (!name || name === f.name) {
      setRenamingId(null);
      return;
    }
    setBusy(true);
    setError("");
    try {
      await onRename(f, name);
      setRenamingId(null);
      setDraft("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const cancelRename = () => {
    skipBlur.current = true;
    setRenamingId(null);
  };

  const cancelCreate = () => {
    skipBlur.current = true;
    setEditing(null);
  };

  // 输入行：新建和改名共用一套外观与按键行为。
  const renderEditor = (depth: number, key: string) => (
    <div className="tree-row editor" style={{ paddingLeft: depth * 14 + 6 }} key={key}>
      <span className="caret" />
      <input
        className="name-input"
        autoFocus
        value={draft}
        placeholder="文件夹名"
        disabled={busy}
        onChange={(e) => setDraft(e.currentTarget.value)}
        onFocus={(e) => e.currentTarget.select()}
        onKeyDown={(e) => {
          if (e.key === "Enter") void commitCreate();
          if (e.key === "Escape") cancelCreate();
        }}
        onBlur={() => {
          if (skipBlur.current) {
            skipBlur.current = false;
            return;
          }
          void commitCreate();
        }}
        onClick={(e) => e.stopPropagation()}
      />
    </div>
  );

  const renderRename = (f: FolderRow, depth: number) => (
    <div
      className={`tree-row${f.id === activeId ? " active" : ""}`}
      style={{ paddingLeft: depth * 14 + 6 }}
      data-initial={initialOf(f.name)}
      key={f.id}
    >
      <span className="caret" />
      <input
        className="name-input"
        autoFocus
        value={draft}
        disabled={busy}
        onChange={(e) => setDraft(e.currentTarget.value)}
        onFocus={(e) => e.currentTarget.select()}
        onKeyDown={(e) => {
          if (e.key === "Enter") void commitRename(f);
          if (e.key === "Escape") cancelRename();
        }}
        onBlur={() => {
          if (skipBlur.current) {
            skipBlur.current = false;
            return;
          }
          void commitRename(f);
        }}
        onClick={(e) => e.stopPropagation()}
      />
    </div>
  );

  const renderNodes = (parent: number | null, depth: number): React.ReactNode => {
    const list =
      parent === null
        ? visible
            .filter(isTop)
            .sort((a, b) => sortKey(a.name).localeCompare(sortKey(b.name)))
        : (byParent.get(parent) ?? []);
    return list.map((f) => {
      const kids = byParent.get(f.id) ?? [];
      const isCollapsed = collapsed.has(f.id);
      return (
        <div key={f.id}>
          {renamingId === f.id ? (
            renderRename(f, depth)
          ) : (
            <div
              className={`tree-row${f.id === activeId && !trashActive ? " active" : ""}`}
              style={{ paddingLeft: depth * 14 + 6 }}
              data-initial={initialOf(f.name)}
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
              <span className="name" title={f.name}>
                {truncateName(f.name)}
              </span>
              <span className="meta">
                {f.total_video_count} 个 · {formatSize(f.total_size_bytes)}
              </span>
              <span className="tree-ops">
                <button
                  className="btn btn-icon btn-xs"
                  title="在它下面新建子文件夹"
                  onClick={(e) => {
                    e.stopPropagation();
                    startCreate(f.id);
                  }}
                >
                  ＋
                </button>
                <button
                  className="btn btn-icon btn-xs"
                  title="重命名"
                  onClick={(e) => {
                    e.stopPropagation();
                    startRename(f);
                  }}
                >
                  ✎
                </button>
                <button
                  className="btn btn-icon btn-xs"
                  title="删除文件夹"
                  onClick={(e) => {
                    e.stopPropagation();
                    onDelete(f);
                  }}
                >
                  ✕
                </button>
              </span>
            </div>
          )}
          {editing?.parent === f.id && renderEditor(depth + 1, "new-" + f.id)}
          {!isCollapsed && renderNodes(f.id, depth + 1)}
        </div>
      );
    });
  };

  return (
    <div className="tree">
      {!trashActive && (
        <div className="tree-tools">
          <button
            className="btn btn-sm"
            onClick={() => startCreate(activeId)}
            title="建在左栏当前选中的文件夹下；选「全部」时建在项目根目录"
          >
            ＋ 新建文件夹
          </button>
        </div>
      )}
      <div
        className={`tree-row${activeId === null && !trashActive ? " active" : ""}`}
        style={{ paddingLeft: 6 }}
        onClick={() => onSelect(null)}
      >
        <span className="caret" />
        <span className="name">全部</span>
      </div>
      {!trashActive && (
        <>
          {editing?.parent === null && renderEditor(0, "new-root")}
          {renderNodes(null, 0)}
        </>
      )}
      <div
        className={`tree-row trash-node${trashActive ? " active" : ""}`}
        style={{ paddingLeft: 6 }}
        onClick={onSelectTrash}
      >
        <span className="caret" />
        <span className="name">🗑 垃圾箱</span>
      </div>
      {/* 常驻一行报错：出现/消失不改变树的高度 */}
      <div className="tree-msg">{error}</div>
    </div>
  );
}
