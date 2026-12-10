import { useEffect, useRef, useState } from "react";
import { api, type SearchParams, type SortKey, type TagRow } from "../api";
import { Dialog } from "./Dialog";
import TagPicker from "./TagPicker";

const SORTS: { key: SortKey; label: string }[] = [
  { key: "mtime", label: "文件时间" },
  { key: "name", label: "名称" },
  { key: "size", label: "大小" },
  { key: "duration", label: "时长" },
  { key: "last_opened", label: "最后打开" },
  { key: "open_count", label: "打开次数" },
  { key: "total_play", label: "累计播放" },
  { key: "rating", label: "星级" },
];

const RATINGS = [0, 1, 2, 3, 4, 5];

export default function SearchBar({
  params,
  onChange,
  reloadTick,
}: {
  params: SearchParams;
  onChange: (p: SearchParams) => void;
  reloadTick?: number;
}) {
  const [tags, setTags] = useState<TagRow[]>([]);
  const [kw, setKw] = useState(params.keywords);
  // 标签可能越来越多，收进独立面板，不占搜索栏的位置、也不挤压关键词框。
  const [tagOpen, setTagOpen] = useState(false);
  // 弹窗里的选择先存草稿，点「完成」才真正应用（关闭 = 放弃本次改动）。
  const [draft, setDraft] = useState<{ ids: number[]; mode: "and" | "or" } | null>(null);
  // 防抖回调里读最新 params，避免用旧闭包覆盖掉期间的其他修改（如标签选择）。
  const paramsRef = useRef(params);
  paramsRef.current = params;

  useEffect(() => {
    api.listTags().then(setTags).catch(() => setTags([]));
  }, [params.tagIds, reloadTick]);

  // 外部改动关键词时同步输入框。
  useEffect(() => {
    setKw(params.keywords);
  }, [params.keywords]);

  // 输入防抖：停下敲击 250ms 后才真正发起搜索。
  useEffect(() => {
    const t = window.setTimeout(() => {
      const p = paramsRef.current;
      if (kw !== p.keywords) onChange({ ...p, keywords: kw });
    }, 250);
    return () => window.clearTimeout(t);
  }, [kw, onChange]);

  const openPicker = () => {
    setDraft({ ids: params.tagIds, mode: params.tagMode });
    setTagOpen(true);
  };

  const toggleTag = (id: number) => {
    if (!draft) return;
    const next = draft.ids.includes(id)
      ? draft.ids.filter((t) => t !== id)
      : [...draft.ids, id];
    setDraft({ ...draft, ids: next });
  };

  const clearTags = () => setDraft((d) => (d ? { ...d, ids: [] } : d));

  const applyTags = () => {
    if (draft) onChange({ ...paramsRef.current, tagIds: draft.ids, tagMode: draft.mode });
    setTagOpen(false);
  };

  return (
    <div className="searchbar">
      <input
        className="kw"
        value={kw}
        placeholder="搜索文件夹、视频名或简介，多个词用空格"
        onChange={(e) => setKw(e.currentTarget.value)}
      />

      <button
        className={params.tagIds.length > 0 ? "btn btn-sm on" : "btn btn-sm"}
        onClick={openPicker}
        title="按标签筛选"
      >
        标签
        {params.tagIds.length > 0 && <span className="badge">{params.tagIds.length}</span>}
      </button>

      {tagOpen && (
        <Dialog title="按标签筛选" fixedSize onClose={() => setTagOpen(false)}>
          {/* 正文放进 .dialog-main：弹窗尺寸固定，标签多少只在里面滚动 */}
          <div className="dialog-main">
            {/* 筛选态不传 onCreate：刚建的标签一个视频都没挂，筛出来必然为空。 */}
            <TagPicker
              tags={tags}
              selected={draft?.ids ?? []}
              onToggle={toggleTag}
              showCount
              autoFocus
            />

            {(draft?.ids.length ?? 0) >= 2 && (
              <label
                className="muted tag-or"
                title="不勾 = 同时满足全部所选标签；勾上 = 有其中任一即可"
              >
                <input
                  type="checkbox"
                  checked={draft?.mode === "or"}
                  onChange={(e) => {
                    // 先取出值：setDraft 的更新函数是延迟执行的，
                    // 那时 e.currentTarget 已被 React 置空，再读会抛异常。
                    const mode = e.currentTarget.checked ? "or" : "and";
                    setDraft((d) => (d ? { ...d, mode } : d));
                  }}
                />
                任一标签
              </label>
            )}
          </div>

          <div className="dialog-foot">
            <span className="muted">已选 {draft?.ids.length ?? 0} 个</span>
            <div className="dialog-ops">
              <button
                className="btn btn-sm btn-ghost"
                disabled={!(draft?.ids.length)}
                onClick={clearTags}
              >
                清空
              </button>
              <button className="btn btn-primary btn-sm" onClick={applyTags}>
                完成
              </button>
            </div>
          </div>
        </Dialog>
      )}

      {/* 星级：多选，勾选的分数任一命中即保留；全不选 = 不限。0 = 未评分 */}
      <div className="btn-seg rating-seg" title="按星级筛选，可多选；全不选 = 不限星级">
        {RATINGS.map((r) => (
          <button
            key={r}
            className={params.ratings.includes(r) ? "on" : ""}
            title={r === 0 ? "未评分" : `${r} 星`}
            onClick={() =>
              onChange({
                ...params,
                ratings: params.ratings.includes(r)
                  ? params.ratings.filter((x) => x !== r)
                  : [...params.ratings, r].sort((a, b) => a - b),
              })
            }
          >
            {r === 0 ? "☆" : `${r}★`}
          </button>
        ))}
      </div>
      {/* 常驻 + 置灰：条件渲染会让后面的排序控件横向跳动 */}
      <button
        className="btn btn-icon btn-sm btn-ghost"
        disabled={params.ratings.length === 0}
        onClick={() => onChange({ ...params, ratings: [] })}
        title="清空星级筛选"
      >
        ✕
      </button>

      <select
        value={params.sort}
        onChange={(e) => onChange({ ...params, sort: e.currentTarget.value as SortKey })}
      >
        {SORTS.map((s) => (
          <option key={s.key} value={s.key}>
            {s.label}
          </option>
        ))}
      </select>
      <button
        className="btn btn-icon btn-sm"
        onClick={() => onChange({ ...params, sortDesc: !params.sortDesc })}
        title="切换升序/降序"
      >
        {params.sortDesc ? "↓" : "↑"}
      </button>
    </div>
  );
}
