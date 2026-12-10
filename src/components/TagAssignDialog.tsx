import { useEffect, useMemo, useState } from "react";
import { api, type TagRow } from "../api";
import { Dialog } from "./Dialog";
import TagPicker from "./TagPicker";

/** 弹窗交回调用方的最终计划：要加哪些、要摘哪些、星级（null = 不改）。 */
export interface TagAssignPlan {
  addIds: number[];
  removeIds: number[];
  rating: number | null;
}

const RATING_OPTIONS: { value: number | null; label: string; hint: string }[] = [
  { value: null, label: "不改", hint: "保持各视频现有星级" },
  { value: 0, label: "☆", hint: "清空星级（当作未评分）" },
  { value: 1, label: "1★", hint: "统一设为 1 星" },
  { value: 2, label: "2★", hint: "统一设为 2 星" },
  { value: 3, label: "3★", hint: "统一设为 3 星" },
  { value: 4, label: "4★", hint: "统一设为 4 星" },
  { value: 5, label: "5★", hint: "统一设为 5 星" },
];

/**
 * 给视频加标签的唯一弹窗：详情面板（单个视频）与列表批量操作用同一个组件、
 * 同一套「草稿 → 应用」交互，以后要优化只改这一处。
 * 单个视频是「全量替换」语义（草稿初始化为它现有的标签，差集即改动）；
 * 批量不知道每个视频现在有什么，所以给你「追加 / 移除」二选一。
 * 标签库由弹窗自己拉，外部不再透传，也没有「谁记得刷新标签列表」这个问题。
 */
export default function TagAssignDialog({
  mode,
  videoCount,
  initialTagIds,
  showRating = false,
  onApply,
  onClose,
}: {
  /** single = 全量替换这个视频的标签；batch = 按「追加/移除」作用于多个。 */
  mode: "single" | "batch";
  videoCount: number;
  /** 打开时已在这些视频上的标签；批量态传空数组。 */
  initialTagIds: number[];
  /** 批量操作带星级，单个视频的星级在详情面板里已经能直接点。 */
  showRating?: boolean;
  onApply: (plan: TagAssignPlan) => Promise<void>;
  onClose: () => void;
}) {
  const single = mode === "single";
  const [tags, setTags] = useState<TagRow[]>([]);
  const [draft, setDraft] = useState<number[]>(initialTagIds);
  const [action, setAction] = useState<"add" | "remove">("add");
  const [rating, setRating] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    api.listTags().then(setTags).catch(() => setTags([]));
  }, []);

  const byId = useMemo(() => new Map(tags.map((t) => [t.id, t])), [tags]);

  const toggleTag = (id: number) =>
    setDraft((prev) => (prev.includes(id) ? prev.filter((t) => t !== id) : [...prev, id]));

  // 新建即选中：批量场景里「建完还要去找它」是最烦的。
  const createAndSelect = async (name: string, categoryId: number | null) => {
    await api.createTag(name, categoryId);
    const all = await api.listTags();
    setTags(all);
    const t = all.find((x) => x.name === name.trim());
    if (t) setDraft((prev) => (prev.includes(t.id) ? prev : [...prev, t.id]));
  };

  const plan: TagAssignPlan = single
    ? {
        addIds: draft.filter((i) => !initialTagIds.includes(i)),
        removeIds: initialTagIds.filter((i) => !draft.includes(i)),
        rating: null,
      }
    : {
        addIds: action === "add" ? draft : [],
        removeIds: action === "remove" ? draft : [],
        rating,
      };

  const dirty = plan.addIds.length > 0 || plan.removeIds.length > 0 || plan.rating !== null;

  const summary = single
    ? dirty
      ? `将为该视频新增 ${plan.addIds.length} 个、移除 ${plan.removeIds.length} 个标签`
      : "还没改动：勾上=加上，点已选芯片=摘掉"
    : (() => {
        const parts: string[] = [];
        if (plan.addIds.length > 0) parts.push(`追加 ${plan.addIds.length} 个标签`);
        if (plan.removeIds.length > 0) parts.push(`移除 ${plan.removeIds.length} 个标签`);
        if (rating !== null) parts.push(rating === 0 ? "清空星级" : `星级设为 ${rating}`);
        return parts.length
          ? `将作用于 ${videoCount} 个视频：${parts.join("，")}`
          : `已选 ${videoCount} 个视频`;
      })();

  const apply = async () => {
    setBusy(true);
    setError("");
    try {
      await onApply(plan);
    } catch (e) {
      // 事件回调里的异常 ErrorBoundary 拦不住，这里自己接住并显示。
      setError(String(e));
      setBusy(false);
    }
  };

  return (
    <Dialog title={single ? "设置标签" : "批量设置标签与星级"} fixedSize onClose={onClose}>
      <div className="dialog-main">
        {/* 草稿一目了然：筛关键词时网格里的选中态会被过滤掉，这里始终看得见 */}
        <div className="tag-assign-draft">
          {draft.length === 0 ? (
            <span className="muted">未选标签</span>
          ) : (
            draft.map((id) => (
              <button
                key={id}
                className="btn-chip on"
                onClick={() => toggleTag(id)}
                title={`从待处理清单里去掉「${byId.get(id)?.name ?? id}」`}
              >
                {byId.get(id)?.name ?? "?"} ×
              </button>
            ))
          )}
        </div>

        <div className="tag-assign-sec">
          <b>标签</b>
          <span className="muted">
            {single ? "勾上即加上，点上面的芯片摘掉" : "先勾选标签，再定是加还是删"}
          </span>
        </div>

        <TagPicker
          tags={tags}
          selected={draft}
          onToggle={toggleTag}
          onCreate={createAndSelect}
          showCount
          autoFocus
          createLabel="创建并选中"
        />

        {!single && (
          <div className="tag-assign-ops">
            <div className="btn-seg" role="group" aria-label="标签动作">
              <button className={action === "add" ? "on" : ""} onClick={() => setAction("add")}>
                追加到所选
              </button>
              <button
                className={action === "remove" ? "on" : ""}
                onClick={() => setAction("remove")}
              >
                从所选移除
              </button>
            </div>
            {draft.length === 0 && <span className="muted">未选标签则不动标签</span>}
          </div>
        )}

        {showRating && (
          <>
            <div className="tag-assign-sec">
              <b>星级</b>
              <span className="muted">统一改成所选值，「不改」保留各自星级</span>
            </div>
            <div className="btn-seg" role="group" aria-label="批量星级">
              {RATING_OPTIONS.map((o) => (
                <button
                  key={String(o.value)}
                  className={rating === o.value ? "on" : ""}
                  title={o.hint}
                  onClick={() => setRating(o.value)}
                >
                  {o.label}
                </button>
              ))}
            </div>
          </>
        )}

        {error && <div className="error">{error}</div>}
      </div>

      <div className="dialog-foot">
        <span className="muted">{summary}</span>
        <div className="dialog-ops">
          <button className="btn btn-sm btn-ghost" onClick={onClose} disabled={busy}>
            取消
          </button>
          <button className="btn btn-primary btn-sm" onClick={apply} disabled={!dirty || busy}>
            {busy ? "提交中…" : single ? "应用" : `应用到 ${videoCount} 个`}
          </button>
        </div>
      </div>
    </Dialog>
  );
}
