import { useEffect, useMemo, useState } from "react";
import { api, type CategoryRow, type TagRow } from "../api";
import { Dialog, useConfirm } from "./Dialog";

/** 「全部标签」是虚拟分类，用字符串区分开；null 是真正的「未分类」。 */
type Scope = "all" | number | null;

/**
 * 标签管理：唯一能建/改名/合并/删分类与标签的地方。
 * 视频侧的选择器（TagPicker）只能挑已有标签，新标签在这里或选择器的
 * 「零结果新建」入口产生，两者都要求显式归入某个分类。
 */
export default function TagManager({
  onClose,
  onChanged,
}: {
  onClose: () => void;
  /** 任何一次改动都要通知外面重拉标签列表（列表/搜索栏/详情都依赖它）。 */
  onChanged: () => void;
}) {
  const confirm = useConfirm();
  const [cats, setCats] = useState<CategoryRow[]>([]);
  const [tags, setTags] = useState<TagRow[]>([]);
  const [scope, setScope] = useState<Scope>("all");
  const [newCat, setNewCat] = useState("");
  // 新建标签：目标分类默认跟着当前选中的分类，手动改过就一直沿用（undefined = 跟随）。
  const [newTag, setNewTag] = useState("");
  const [newTagCat, setNewTagCat] = useState<number | null | undefined>(undefined);
  const [rename, setRename] = useState<{ kind: "cat" | "tag"; id: number; value: string } | null>(
    null,
  );
  const [mergeFrom, setMergeFrom] = useState<TagRow | null>(null);
  const [mergeQ, setMergeQ] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const reload = async () => {
    const [t, c] = await Promise.all([api.listTags(), api.listCategories()]);
    setTags(t);
    setCats(c);
  };

  useEffect(() => {
    reload().catch((e) => setErr(String(e)));
  }, []);

  const shown = useMemo(
    () => (scope === "all" ? tags : tags.filter((t) => t.categoryId === scope)),
    [tags, scope],
  );
  const unused = useMemo(() => tags.filter((t) => t.count === 0), [tags]);
  // 没手动选过就跟着当前视图的分类（视图是「全部/未分类」时落到未分类）。
  const newTagTarget =
    newTagCat === undefined ? (typeof scope === "number" ? scope : null) : newTagCat;

  // 每次改动后统一：刷新自己 + 通知外部 + 清掉本次的错误/草稿。
  const after = async () => {
    setErr("");
    await reload();
    onChanged();
  };

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setErr("");
    try {
      await fn();
      await after();
      return true;
    } catch (e) {
      setErr(String(e));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const addCategory = async () => {
    const name = newCat.trim();
    if (!name) return;
    if (await run(() => api.createCategory(name))) setNewCat("");
  };

  // 切分类时让新建标签的目标分类重新跟上（除非这个分类就是被删掉的那个）。
  const pickScope = (key: Scope) => {
    setScope(key);
    setNewTagCat(undefined);
  };

  const addTag = async () => {
    const name = newTag.trim();
    if (!name) return;
    const cat = newTagCat === undefined ? (typeof scope === "number" ? scope : null) : newTagCat;
    // 同名时后端不报错，而是复用已有标签，所以归入哪个分类要以返回值为准。
    // 结果装在对象里：闭包赋的值，TS 不会当成外层变量的窄化结果。
    const created = { row: null as TagRow | null };
    const ok = await run(async () => {
      created.row = await api.createTag(name, cat);
    });
    const row = created.row;
    if (!ok || !row) return;
    // 名字清空、分类保留：连着往同一类里补好几个标签是最常见的用法。
    setNewTag("");
    // 新标签落在当前视图看不见的分类里时（当前筛的是别的分类），把视图跟过去，
    // 否则用户会觉得「点了添加没反应」。
    if (scope !== "all" && row.categoryId !== scope) pickScope(row.categoryId);
  };

  const submitRename = async () => {
    if (!rename) return;
    const value = rename.value.trim();
    const kind = rename.kind;
    const id = rename.id;
    if (!value) {
      setRename(null);
      return;
    }
    const ok = await run(() =>
      kind === "cat" ? api.renameCategory(id, value) : api.renameTag(id, value),
    );
    if (ok) setRename(null);
  };

  const removeCategory = async (c: CategoryRow) => {
    const ok = await confirm({
      title: "删除分类",
      body: `删除分类「${c.name}」？\n\n它下面的 ${c.tagCount} 个标签不会丢，只会退回「未分类」。`,
      okLabel: "删除分类",
    });
    if (!ok) return;
    const wasScope = scope === c.id;
    if (await run(() => api.deleteCategory(c.id)) && wasScope) setScope("all");
  };

  const removeTag = async (t: TagRow) => {
    const ok = await confirm({
      title: "删除标签",
      body:
        t.count > 0
          ? `删除标签「${t.name}」？\n\n它会从 ${t.count} 个视频上摘掉，视频本身不受影响。`
          : `删除还没有任何视频使用的标签「${t.name}」？`,
      okLabel: "删除标签",
      danger: true,
    });
    if (!ok) return;
    await run(() => api.deleteTag(t.id));
  };

  const moveTo = (tagId: number, categoryId: number | null) =>
    run(() => api.setTagCategory(tagId, categoryId));

  const mergeInto = async (target: TagRow) => {
    if (!mergeFrom) return;
    const src = mergeFrom;
    const ok = await confirm({
      title: "合并标签",
      body: `把「${src.name}」合并进「${target.name}」？\n\n${src.count} 个视频会改用「${target.name}」，` +
        `已经打过目标标签的不重复计；「${src.name}」随后被删除，此操作不可撤销。`,
      okLabel: "合并",
      danger: true,
    });
    if (!ok) return;
    if (await run(() => api.mergeTags([src.id], target.id))) {
      setMergeFrom(null);
      setMergeQ("");
    }
  };

  const cleanupUnused = async () => {
    if (unused.length === 0) return;
    const ok = await confirm({
      title: "清理未使用标签",
      body: `删除 ${unused.length} 个没有任何视频使用的标签？\n\n${unused
        .slice(0, 12)
        .map((t) => t.name)
        .join("、")}${unused.length > 12 ? " …" : ""}`,
      okLabel: "清理",
      danger: true,
    });
    if (!ok) return;
    await run(() => api.deleteUnusedTags());
  };

  const mergeTargets = useMemo(() => {
    if (!mergeFrom) return [];
    const kw = mergeQ.trim().toLowerCase();
    return tags
      .filter((t) => t.id !== mergeFrom.id)
      .filter((t) => !kw || t.name.toLowerCase().includes(kw) || (t.categoryName?.toLowerCase().includes(kw) ?? false))
      .slice(0, 8);
  }, [mergeFrom, mergeQ, tags]);

  const catBtn = (key: Scope, label: string, n: number) => (
    <button
      key={String(key)}
      className={`tag-mgr-cat${scope === key ? " on" : ""}`}
      onClick={() => pickScope(key)}
    >
      <span className="name">{label}</span>
      <span className="muted cnt">{n}</span>
    </button>
  );

  return (
    <Dialog title="标签管理" size="lg" fixedSize onClose={onClose}>
      <div className="tag-mgr">
        <aside className="tag-mgr-cats">
          <div className="tag-mgr-sec">分类</div>
          {catBtn("all", "全部标签", tags.length)}
          {catBtn(null, "未分类", tags.filter((t) => t.categoryId == null).length)}
          {cats.map((c) =>
            rename?.kind === "cat" && rename.id === c.id ? (
              <div className="tag-mgr-rename" key={c.id}>
                <input
                  className="name-input"
                  value={rename.value}
                  autoFocus
                  onChange={(e) => setRename({ ...rename, value: e.currentTarget.value })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") submitRename();
                    if (e.key === "Escape") setRename(null);
                  }}
                />
                <div className="tag-mgr-rename-ops">
                  <button className="btn btn-primary btn-sm" onClick={submitRename} disabled={busy}>
                    确定
                  </button>
                  <button className="btn btn-sm" onClick={() => setRename(null)} disabled={busy}>
                    取消
                  </button>
                </div>
              </div>
            ) : (
              <div className="tag-mgr-catrow" key={c.id}>
                {catBtn(c.id, c.name, c.tagCount)}
                <span className="tag-mgr-ops">
                  <button
                    className="btn btn-sm btn-ghost"
                    title="改分类名"
                    onClick={() => setRename({ kind: "cat", id: c.id, value: c.name })}
                  >
                    改名
                  </button>
                  <button
                    className="btn btn-sm btn-ghost"
                    title="删掉分类，名下的标签退回未分类"
                    onClick={() => removeCategory(c)}
                    disabled={busy}
                  >
                    删除
                  </button>
                </span>
              </div>
            ),
          )}
          {cats.length === 0 && <div className="muted">还没有分类</div>}
          <div className="tag-mgr-newcat">
            <input
              className="name-input"
              value={newCat}
              placeholder="新分类名"
              onChange={(e) => setNewCat(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") addCategory();
              }}
            />
            <button className="btn btn-sm" onClick={addCategory} disabled={busy || !newCat.trim()}>
              添加
            </button>
          </div>
        </aside>

        <div className="tag-mgr-tags">
          <div className="tag-mgr-sec">
            {scope === "all" ? "全部标签" : scope == null ? "未分类" : cats.find((c) => c.id === scope)?.name}
            <span className="muted"> · {shown.length} 个</span>
          </div>

          {shown.map((t) => (
            <div className="tag-row" key={t.id}>
              {rename?.kind === "tag" && rename.id === t.id ? (
                <input
                  className="name-input"
                  value={rename.value}
                  autoFocus
                  onChange={(e) => setRename({ ...rename, value: e.currentTarget.value })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") submitRename();
                    if (e.key === "Escape") setRename(null);
                  }}
                />
              ) : (
                <b className="tag-name" title={t.categoryName ?? "未分类"}>
                  {t.name}
                </b>
              )}
              {rename?.kind === "tag" && rename.id === t.id ? (
                <span className="tag-mgr-ops">
                  <button className="btn btn-primary btn-sm" onClick={submitRename} disabled={busy}>
                    确定
                  </button>
                  <button className="btn btn-sm" onClick={() => setRename(null)} disabled={busy}>
                    取消
                  </button>
                </span>
              ) : (
                <>
                  <span className="muted tag-ref">{t.count} 个视频</span>
                  <select
                    value={t.categoryId ?? ""}
                    title="把这个标签挪到别的分类"
                    onChange={(e) => {
                      const v = e.currentTarget.value;
                      moveTo(t.id, v === "" ? null : Number(v));
                    }}
                  >
                    <option value="">未分类</option>
                    {cats.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.name}
                      </option>
                    ))}
                  </select>
                  <span className="tag-mgr-ops">
                    <button
                      className="btn btn-sm btn-ghost"
                      onClick={() => {
                        setMergeFrom(t);
                        setMergeQ("");
                      }}
                      disabled={busy || tags.length < 2}
                      title={tags.length < 2 ? "至少要有两个标签才能合并" : `把「${t.name}」合并进另一个标签`}
                    >
                      合并到…
                    </button>
                    <button
                      className="btn btn-sm btn-ghost"
                      onClick={() => setRename({ kind: "tag", id: t.id, value: t.name })}
                    >
                      改名
                    </button>
                    <button className="btn btn-sm btn-ghost" onClick={() => removeTag(t)} disabled={busy}>
                      删除
                    </button>
                  </span>
                </>
              )}
            </div>
          ))}
          {shown.length === 0 && <div className="muted">这一类下还没有标签</div>}

          {mergeFrom && (
            <div className="tag-merge">
              <div className="tag-mgr-sec">把「{mergeFrom.name}」合并到哪个标签？</div>
              <input
                className="tag-filter"
                value={mergeQ}
                autoFocus
                placeholder="搜目标标签名或分类名"
                onChange={(e) => setMergeQ(e.currentTarget.value)}
              />
              <div className="tag-grid">
                {mergeTargets.map((t) => (
                  <button key={t.id} className="btn-chip" onClick={() => mergeInto(t)} disabled={busy}>
                    {t.name}
                    <span className="cnt">{t.count}</span>
                  </button>
                ))}
                {mergeTargets.length === 0 && <span className="muted">没有可选的目标标签</span>}
              </div>
              <button className="btn btn-sm btn-ghost" onClick={() => setMergeFrom(null)}>
                取消合并
              </button>
            </div>
          )}

          {/* 新建标签：粘在列底始终可见。分类默认跟着当前视图，改过就一直沿用 */}
          <div className="tag-mgr-newtag">
            <input
              className="name-input"
              value={newTag}
              placeholder="新标签名"
              onChange={(e) => setNewTag(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") addTag();
              }}
            />
            <select
              value={newTagTarget ?? ""}
              title="新标签归入哪个分类"
              onChange={(e) => {
                // 先取值再 setState：更新函数延迟执行，那时 currentTarget 已被置空。
                const v = e.currentTarget.value;
                setNewTagCat(v === "" ? null : Number(v));
              }}
            >
              <option value="">未分类</option>
              {cats.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
            <button className="btn btn-sm" onClick={addTag} disabled={busy || !newTag.trim()}>
              添加
            </button>
          </div>
        </div>
      </div>

      {/* 常驻空槽：报错出现/消失都不能改变弹窗高度 */}
      <div className="error tag-mgr-msg">{err}</div>

      <div className="dialog-foot">
        <span className="muted">
          {cats.length} 个分类 · {tags.length} 个标签 · {unused.length} 个未使用
        </span>
        <div className="dialog-ops">
          <button
            className="btn btn-sm btn-ghost"
            onClick={cleanupUnused}
            disabled={busy || unused.length === 0}
            title="删掉没有任何视频使用的标签"
          >
            清理未使用标签
          </button>
          <button className="btn btn-primary btn-sm" onClick={onClose} disabled={busy}>
            完成
          </button>
        </div>
      </div>
    </Dialog>
  );
}
