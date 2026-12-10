import { useMemo, useState } from "react";
import { api, type CategoryRow, type TagRow } from "../api";

/**
 * 标签选择器（三处入口共用：详情加标签、搜索栏筛选、批量操作）。
 * 只能选已有标签；想新建时必须在结果为零时显式点「新建」并归入某个分类，
 * 避免回到「随手敲出一个近义标签」的老路。
 * 芯片样式来自 buttons.css 的 .btn-chip，弹窗外壳由调用方用 <Dialog> 负责。
 */
export default function TagPicker({
  tags,
  selected,
  onToggle,
  onCreate,
  showCount,
  autoFocus,
  createLabel = "创建并选中",
}: {
  tags: TagRow[];
  selected: number[];
  onToggle: (id: number) => void;
  /** 提供它才允许新建；建完是否立刻选中由调用方决定（调用方拿到自己需要的 id）。 */
  onCreate?: (name: string, categoryId: number | null) => Promise<void>;
  /** 显示每个标签被多少视频引用。 */
  showCount?: boolean;
  autoFocus?: boolean;
  createLabel?: string;
}) {
  const [q, setQ] = useState("");
  const [creating, setCreating] = useState(false);
  // 分类只在要新建时才拉，平时选择器不需要它。
  const [cats, setCats] = useState<CategoryRow[] | null>(null);
  const [newCat, setNewCat] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const kw = q.trim().toLowerCase();
  // 也匹配分类名：输入「画质」就能定位到那一组，省得翻。
  const hits = useMemo(
    () =>
      kw
        ? tags.filter(
            (t) =>
              t.name.toLowerCase().includes(kw) ||
              (t.categoryName?.toLowerCase().includes(kw) ?? false),
          )
        : tags,
    [tags, kw],
  );

  // 后端已按「分类顺序 → 标签名」排好、未分类垫底，这里按首次出现切组即可。
  const groups = useMemo(() => {
    const out: { key: string; title: string; items: TagRow[] }[] = [];
    for (const t of hits) {
      const key = t.categoryId == null ? "none" : String(t.categoryId);
      const last = out[out.length - 1];
      if (last && last.key === key) last.items.push(t);
      else out.push({ key, title: t.categoryName ?? "未分类", items: [t] });
    }
    return out;
  }, [hits]);

  const showCreate = onCreate != null && kw !== "" && hits.length === 0;

  const startCreate = async () => {
    setCreating(true);
    setErr("");
    if (cats === null) {
      try {
        setCats(await api.listCategories());
      } catch {
        setCats([]);
      }
    }
  };

  const doCreate = async () => {
    if (!onCreate) return;
    setBusy(true);
    setErr("");
    try {
      await onCreate(q.trim(), newCat);
      setQ("");
      setCreating(false);
      setNewCat(null);
    } catch (e) {
      // 建失败要留着草稿，别让用户重打一遍。
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  const chips = (items: TagRow[]) => (
    <div className="tag-grid">
      {items.map((t) => (
        <button
          key={t.id}
          className={`btn-chip${selected.includes(t.id) ? " on" : ""}`}
          onClick={() => onToggle(t.id)}
          title={showCount ? `${t.count} 个视频` : t.categoryName ?? "未分类"}
        >
          {t.name}
          {showCount && <span className="cnt">{t.count}</span>}
        </button>
      ))}
    </div>
  );

  return (
    <div className="tag-pick">
      <input
        className="tag-filter"
        value={q}
        autoFocus={autoFocus}
        placeholder="找标签（可输标签名或分类名）"
        onChange={(e) => setQ(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && hits.length > 0) {
            e.preventDefault();
            onToggle(hits[0].id);
            setQ("");
          }
          if (e.key === "Escape" && creating) {
            e.preventDefault();
            setCreating(false);
          }
        }}
      />

      {groups.length > 1
        ? groups.map((g) => (
            <div className="tag-pick-group" key={g.key}>
              <div className="tag-pick-title">{g.title}</div>
              {chips(g.items)}
            </div>
          ))
        : groups.length === 1
          ? chips(groups[0].items)
          : !showCreate && (
              <span className="muted">
                {tags.length === 0 ? "还没有标签" : "没有匹配的标签"}
              </span>
            )}

      {showCreate && !creating && (
        <button className="btn btn-sm btn-ghost tag-new-btn" onClick={startCreate}>
          ＋ 新建标签「{q.trim()}」
        </button>
      )}

      {creating && onCreate && (
        <div className="tag-new">
          <label className="tag-new-row">
            <span className="muted">归入分类</span>
            <select
              value={newCat ?? ""}
              onChange={(e) => {
                // 先取值再 setState：更新函数延迟执行，那时 currentTarget 已被置空。
                const v = e.currentTarget.value;
                setNewCat(v === "" ? null : Number(v));
              }}
            >
              <option value="">未分类</option>
              {(cats ?? []).map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
          </label>
          {cats !== null && cats.length === 0 && (
            <div className="muted">还没有分类，可先到「标签管理」里建一个</div>
          )}
          <div className="tag-new-ops">
            <button className="btn btn-primary btn-sm" onClick={doCreate} disabled={busy}>
              {busy ? "创建中…" : createLabel}
            </button>
            <button className="btn btn-sm" onClick={() => setCreating(false)} disabled={busy}>
              取消
            </button>
          </div>
          {err && <div className="error">{err}</div>}
        </div>
      )}
    </div>
  );
}
