import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  isSearching,
  type FolderRow,
  type ProjectRow,
  type ScanStats,
  type SearchParams,
  type VideoRow,
} from "../api";
import { initialOf } from "../pinyin";
import { useCheckUpdate } from "../useUpdate";
import FolderTree from "../components/FolderTree";
import VideoList from "../components/VideoList";
import SearchBar from "../components/SearchBar";
import VideoDetail from "../components/VideoDetail";
import PlayerPane from "../components/PlayerPane";
import TagManager from "../components/TagManager";
import ScrollEdges from "../components/ScrollEdges";
import { useConfirm } from "../components/Dialog";
import { notify } from "../notify";
import { appInfo } from "../version";
import AboutDialog from "../components/AboutDialog";

export const emptyParams = (): SearchParams => ({
  keywords: "",
  tagIds: [],
  tagMode: "and",
  ratings: [],
  scopeFolderId: null,
  // 默认按文件时间倒序：越新的视频越靠前（用户 2026-12-08 要求）。
  sort: "mtime",
  sortDesc: true,
});

// 三栏宽度：左（目录树）与中（视频列表）初始等宽，右栏（播放+详情）吃掉剩余宽度。
const MIN_TREE = 160;
const MIN_LIST = 240;
const MIN_PLAYER = 320;
const INITIAL_TREE_W = 260;
const INITIAL_LIST_W = 260;

// 夹住两栏宽度，保证右栏始终不小于 MIN_PLAYER。
const clampWidths = (w: { tree: number; list: number }, total: number) => {
  const tree = Math.min(
    Math.max(w.tree, MIN_TREE),
    Math.max(MIN_TREE, total - MIN_LIST - MIN_PLAYER),
  );
  const list = Math.min(
    Math.max(w.list, MIN_LIST),
    Math.max(MIN_LIST, total - tree - MIN_PLAYER),
  );
  return { tree, list };
};

export default function LibraryPage({
  project,
  onClose,
}: {
  project: ProjectRow;
  onClose: () => void;
}) {
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const [activeFolder, setActiveFolder] = useState<number | null>(null);
  const [params, setParams] = useState<SearchParams>(emptyParams());
  const [scanning, setScanning] = useState(false);
  const [version, setVersion] = useState("");
  const [aboutOpen, setAboutOpen] = useState(false);
  // 垃圾箱视图：只看垃圾箱里的视频（目录树顶部「🗑 垃圾箱」节点）。
  const [trashMode, setTrashMode] = useState(false);
  // 自动更新（全局功能，启动页也有）：updating/progress 来自共享 hook。
  const { check: checkForUpdate, updating, progress: updateProgress } = useCheckUpdate();
  // 重新扫描后让视频列表重新拉取：列表的依赖只有 folderId，不主动刷就会显示旧数据。
  const [reloadTick, setReloadTick] = useState(0);
  const [detail, setDetail] = useState<VideoRow | null>(null);
  const [currentVideoId, setCurrentVideoId] = useState<number | null>(null);
  // 「标签管理」模态弹窗：唯一的建/改名/合并/删分类入口。
  const [tagMgrOpen, setTagMgrOpen] = useState(false);
  // 当前列表（由 VideoList 回传），用于计算「上一集 / 下一集」。
  const [currentList, setCurrentList] = useState<VideoRow[]>([]);
  // 应用内确认弹窗（替代原生 window.confirm，样式见 dialogs.css）。
  const confirm = useConfirm();

  // —— 三栏宽度与拖拽分隔条 ——
  const bodyRef = useRef<HTMLDivElement>(null);
  // 目录树的滚动容器，给「回到顶部 / 滚到底部」圆钮用。
  const treeScrollRef = useRef<HTMLDivElement>(null);
  const [widths, setWidths] = useState({ tree: INITIAL_TREE_W, list: INITIAL_LIST_W });
  // 0 = 没在拖；1 = 左/中之间的分隔条；2 = 中/右之间的分隔条。
  const [dragEdge, setDragEdge] = useState<0 | 1 | 2>(0);
  const dragInfo = useRef({ startX: 0, tree: INITIAL_TREE_W, list: INITIAL_LIST_W, total: 0 });
  // 右栏上下分隔条：播放器高度占右栏的百分比（CSS 变量 --player-h）。
  const colPlayerRef = useRef<HTMLElement>(null);
  const [playerPct, setPlayerPct] = useState(55);
  const [dragY, setDragY] = useState(false);
  const dragYInfo = useRef({ startY: 0, startPct: 55, height: 0 });

  const startDrag = (edge: 1 | 2) => (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    dragInfo.current = {
      startX: e.clientX,
      tree: widths.tree,
      list: widths.list,
      total: bodyRef.current?.clientWidth ?? 0,
    };
    document.body.classList.add("resizing");
    // mpv 是原生子窗口，不隐藏会吃掉指针消息，拖到右栏上就断。
    api.playerSetVisible(false).catch(() => undefined);
    setDragEdge(edge);
  };

  useEffect(() => {
    if (dragEdge === 0) return;
    const move = (e: MouseEvent) => {
      const dx = e.clientX - dragInfo.current.startX;
      const total = dragInfo.current.total;
      const next =
        dragEdge === 1
          ? { tree: dragInfo.current.tree + dx, list: dragInfo.current.list }
          : { tree: dragInfo.current.tree, list: dragInfo.current.list + dx };
      setWidths(clampWidths(next, total));
    };
    const up = () => setDragEdge(0);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      document.body.classList.remove("resizing");
      api.playerSetVisible(true).catch(() => undefined);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, [dragEdge]);

  // 右栏上下分隔条：拖着它改「播放器 / 详情」的高度比例。
  const startDragY = (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const rect = colPlayerRef.current?.getBoundingClientRect();
    dragYInfo.current = { startY: e.clientY, startPct: playerPct, height: rect?.height ?? 0 };
    document.body.classList.add("resizing-v");
    // mpv 是原生子窗口，不隐藏会吃掉指针消息，拖到右栏上就断。
    api.playerSetVisible(false).catch(() => undefined);
    setDragY(true);
  };

  useEffect(() => {
    if (!dragY) return;
    const move = (e: MouseEvent) => {
      const { startY, startPct, height } = dragYInfo.current;
      if (height <= 0) return;
      const pct = startPct + ((e.clientY - startY) / height) * 100;
      setPlayerPct(Math.min(80, Math.max(30, pct)));
    };
    const up = () => setDragY(false);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      document.body.classList.remove("resizing-v");
      api.playerSetVisible(true).catch(() => undefined);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, [dragY]);

  // 窗口变窄时右栏会被挤没，这里按比例收回左/中两栏。
  useEffect(() => {
    const onResize = () =>
      setWidths((w) => clampWidths(w, bodyRef.current?.clientWidth ?? 0));
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const load = async () => {
    const list = await api.listFolders();
    setFolders(list);
    return list;
  };

  useEffect(() => {
    load().catch((e) => notify.error(String(e), "读取项目失败"));
    appInfo()
      .then((i) => setVersion(i.version))
      .catch(() => undefined);
    checkForUpdate({ manual: false, notify: (m) => notify.info(m) });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // —— 目录树的增删改 ——
  // 名字由树里的输入框收集，这里只负责调接口 + 刷新。
  const createFolder = async (parentId: number | null, name: string) => {
    // 错误不在这里显示：树里的输入框上面有一行常驻报错，直接往那儿抛。
    await api.createFolder(parentId, name);
    await load();
  };

  const renameFolder = async (folder: FolderRow, name: string) => {
    await api.renameFolder(folder.id, name);
    await load();
    // 文件名没变、只是所在目录改了；正在看/正在播的那个视频仍在，刷新一下详情即可。
    await refreshDetail(detail?.id ?? null);
  };

  const deleteFolder = async (folder: FolderRow) => {
    const ok = await confirm({
      title: "删除文件夹",
      body:
        `删除「${folder.name}」？\n\n` +
        `整个文件夹会从磁盘删掉（含其中所有文件，不只是视频），` +
        `库里的 ${folder.total_video_count} 个视频记录、标签和播放记录也会一并删掉，不可恢复。`,
      okLabel: "删除",
    });
    if (!ok) return;
    const r = await api.deleteFolder(folder.id).catch((e) => {
      notify.error(String(e), "删除文件夹失败");
      return null;
    });
    if (!r) return;
    // 被删的正好是当前左栏选中的文件夹（或它的祖先）时，退回「全部」。
    const after = await load();
    if (activeFolder != null && !after.some((f) => f.id === activeFolder)) {
      setActiveFolder(null);
      setParams((p) => ({ ...p, scopeFolderId: null }));
    }
    if (r.stoppedCurrent) setCurrentVideoId(null);
    setReloadTick((t) => t + 1);
    await refreshDetail(detail?.id ?? null);
  };

  const rescan = async () => {
    setScanning(true);
    try {
      const s: ScanStats = await api.rescan();
      await load();
      setReloadTick((t) => t + 1);
      const parts: string[] = [];
      if (s.skipped_inaccessible > 0) {
        parts.push(`跳过 ${s.skipped_inaccessible} 个无法访问的文件夹`);
      }
      if (s.expired_trash > 0) {
        parts.push(`自动清理了 ${s.expired_trash} 个过期垃圾箱视频`);
      }
      if (parts.length > 0) notify.info(parts.join("；"), "重新扫描完成");
    } catch (e) {
      notify.error(String(e), "重新扫描失败");
    } finally {
      setScanning(false);
    }
  };

  const purge = async () => {
    const ok = await confirm({
      title: "清理已丢失项",
      body: "永久删除所有已丢失的视频及其标签和播放记录？",
      okLabel: "删除",
    });
    if (!ok) return;
    await api.purgeMissing().catch((e) => notify.error(String(e), "清理已丢失项失败"));
    // 被清理掉的视频可能正是右栏当前显示的那条，直接清空详情。
    setDetail(null);
    await rescan();
  };

  // 只让 VideoList 重新拉一次列表，不扫描磁盘。
  // 用 useCallback 保持引用稳定，避免 PlayerPane 重复订阅事件。
  const refreshListOnly = useCallback(() => setReloadTick((t) => t + 1), []);

  // 改名 / 上移是不可逆操作，执行期间用全局遮罩挡住整个窗口，防止并发操作。
  const [busy, setBusy] = useState(false);

  const handleRename = async (id: number, newName: string): Promise<string> => {
    const ok = await confirm({
      title: "确认改名",
      body: `把文件改名为「${newName}」？\n\n标签、星级、打开次数、续播位置、播放记录都会保留。`,
      okLabel: "改名",
    });
    if (!ok) {
      throw new Error("已取消");
    }
    setBusy(true);
    try {
      const finalName = await api.renameVideo(id, newName);
      await rescan(); // 刷新目录树 / 列表 / 聚合
      await refreshDetail(id); // 右栏详情也要换成新名字，否则一直显示旧的
      // 不停播放：mpv 不锁文件，改名后它照旧播，列表里的 ▶ 标记和续播位置都保留。
      return finalName;
    } finally {
      setBusy(false);
    }
  };

  const handleMoveUp = async (id: number): Promise<void> => {
    const v = detail;
    if (!v) return;
    const ok = await confirm({
      title: "确认上移一层",
      body: `把「${v.file_name}」移动到上一层文件夹？\n\n文件会被真正移动；标签、星级、打开次数、续播位置、播放记录都会保留。`,
      okLabel: "移动",
    });
    if (!ok) {
      throw new Error("已取消");
    }
    setBusy(true);
    try {
      await api.moveVideoToParent(id);
      await rescan();
      // 文件真的换文件夹了：若新位置已不在左栏选中范围内，把选中跟过去，
      // 否则这一行连绿框一起从列表里消失（用户 2026-12-09 反馈的现象）。
      const dest = parentOf(v.folder_id);
      const stays = dest != null && inScope(dest, activeFolder);
      if (!stays && dest != null) selectFolder(dest);
      await refreshDetail(id, stays ? undefined : dest);
    } finally {
      setBusy(false);
    }
  };

  // 当前视频所在目录是根、或上一层就是根时不允许上移。
  const canMoveUp = (depth: number | undefined) => (depth ?? 0) >= 2;

  // 移动到任意文件夹：逻辑与上移一致（确认 → 移动 → 重扫 → 跟随定位）。
  const handleMoveToFolder = async (id: number, folderId: number): Promise<void> => {
    const v =
      (detail && detail.id === id ? detail : undefined) ??
      currentList.find((x) => x.id === id);
    const dest = folders.find((f) => f.id === folderId);
    if (!v || !dest) return;
    const destName = dest.depth === 0 ? "项目根目录" : `「${dest.name}」`;
    const ok = await confirm({
      title: "确认移动",
      body: `把「${v.file_name}」移动到${destName}？\n\n文件会被真正移动；标签、星级、打开次数、续播位置、播放记录都会保留。`,
      okLabel: "移动",
    });
    if (!ok) {
      throw new Error("已取消");
    }
    setBusy(true);
    try {
      await api.moveVideoToFolder(id, folderId);
      await rescan();
      const stays = inScope(folderId, activeFolder);
      if (!stays) selectFolder(folderId);
      await refreshDetail(id, stays ? undefined : folderId);
    } finally {
      setBusy(false);
    }
  };

  // 放入垃圾箱：文件仍在原路径，正在播它的话后端会先结算停播。
  const handleTrash = async (id: number) => {
    const stopped = await api.trashVideo(id);
    if (stopped) setCurrentVideoId(null);
    setDetail(null);
    setReloadTick((t) => t + 1);
    await load();
    notify.success("已放入垃圾箱");
  };

  // 从垃圾箱还原。
  const handleRestore = async (id: number) => {
    await api.restoreVideo(id);
    setDetail(null);
    setReloadTick((t) => t + 1);
    await load();
    notify.success("已还原");
  };

  // 彻底删除（含二次确认）。正在播它的话后端会先结算停播。
  const handleDelete = async (id: number) => {
    const v = detail;
    if (!v) return;
    const ok = await confirm({
      title: "彻底删除视频",
      body: `把「${v.file_name}」从磁盘上永久删除？\n\n标签、星级、播放记录都会一并删除，不可恢复。`,
      okLabel: "彻底删除",
    });
    if (!ok) return;
    const stopped = await api.deleteVideo(id);
    if (stopped) setCurrentVideoId(null);
    setDetail(null);
    setReloadTick((t) => t + 1);
    await load();
    notify.success("已彻底删除");
  };

  // 详情里的「播放此视频」：先把正在播的结算掉（累计时长、续播位置落库）再停，
  // 然后换成这个视频。直接 loadfile 替换会让上一个视频的观看记录丢失。
  // 控制条上显示的「正在播放」文件名（优先当前列表，其次右栏详情）。
  const currentVideoName =
    currentList.find((v) => v.id === currentVideoId)?.file_name ??
    (detail && detail.id === currentVideoId ? detail.file_name : undefined);

  const playDetailVideo = async (id: number) => {
    if (currentVideoId != null && currentVideoId !== id) {
      await api.playerClose().catch((e) => notify.error(String(e), "停止播放失败"));
      setCurrentVideoId(null);
      // mpv 的 pause 属性跨 loadfile 保留：刚才是暂停的话先恢复成「不暂停」，
      // 否则新视频会一上来就是暂停状态。
      await api.playerPause(false).catch(() => undefined);
    }
    setCurrentVideoId(id);
  };

  // 轻量刷新右栏详情：按当前模式取一次列表，找到对应视频后替换。
  // scopeOverride 用于「视频刚被移动到别的文件夹」这类场景：此时 activeFolder
  // 这个 state 还是旧的，不传新范围就在新列表里找不到它，详情会莫名变空。
  const refreshDetail = async (id: number | null, scopeOverride?: number | null) => {
    if (id == null) {
      setDetail(null);
      return;
    }
    const scope = scopeOverride === undefined ? activeFolder : scopeOverride;
    try {
      let list;
      if (trashMode) {
        list = await api.listVideos(null, params.sort, params.sortDesc, true);
      } else if (isSearching(params)) {
        list = (await api.search({ ...params, scopeFolderId: scope })).videos;
      } else {
        list = await api.listVideos(scope, params.sort, params.sortDesc);
      }
      setDetail(list.find((v) => v.id === id) ?? null);
    } catch (e) {
      notify.error(String(e), "刷新详情失败");
    }
  };

  // 选文件夹 = 搜索范围限定到它；选「全部」即全项目。都会退出垃圾箱视图。
  const selectFolder = (id: number | null) => {
    setTrashMode(false);
    setActiveFolder(id);
    setParams((p) => ({ ...p, scopeFolderId: id }));
  };

  // 进入垃圾箱视图：只列垃圾箱视频，右栏详情也清空（等用户在列表里点）。
  const enterTrash = () => {
    setTrashMode(true);
    setActiveFolder(null);
    setDetail(null);
  };

  // 左栏拼音索引条：只列出真实有文件夹的字母（通讯录风格）。
  const treeInitials = useMemo(() => {
    const set = new Set<string>();
    for (const f of folders) if (f.depth > 0) set.add(initialOf(f.name));
    return [...set].sort();
  }, [folders]);

  // 点字母滚动到该字母的第一个可见文件夹（行上有 data-initial）。
  const jumpToInitial = (ch: string) => {
    const el = treeScrollRef.current?.querySelector(`[data-initial="${ch}"]`);
    el?.scrollIntoView({ block: "center", behavior: "smooth" });
  };

  const parentOf = (folderId: number | null) =>
    folderId == null ? null : (folders.find((f) => f.id === folderId)?.parent_id ?? null);

  // folderId 是否落在 scopeId 这棵子树内；scopeId = null 是「全部」，恒为真。
  const inScope = (folderId: number | null, scopeId: number | null) => {
    if (scopeId == null) return true;
    let cur = folderId;
    while (cur != null) {
      if (cur === scopeId) return true;
      cur = parentOf(cur);
    }
    return false;
  };

  // 当前列表里按当前排序的相邻视频，用于「上一集 / 下一集」。
  const idx =
    currentVideoId == null ? -1 : currentList.findIndex((v) => v.id === currentVideoId);
  const prevVideoId = idx > 0 ? currentList[idx - 1].id : null;
  const nextVideoId =
    idx >= 0 && idx < currentList.length - 1 ? currentList[idx + 1].id : null;

  // 视频列表每次更新后回传当前列表，这里存起来驱动相邻视频的重算。
  const handleLoaded = useCallback((videos: VideoRow[]) => {
    setCurrentList(videos);
  }, []);

  // 关闭项目：先让后端结算并停掉播放，再回到启动页。
  // 否则视频会在后台继续播，且旧会话的落库可能作用到之后打开的项目库上。
  const closeProject = async () => {
    await api.playerClose().catch(() => undefined);
    onClose();
  };

  return (
    <div className="library">
      <header>
        <b>{project.name}</b>
        <span className="muted">{project.root_path}</span>
        <span className="muted ver" title="当前软件版本">
          v{version}
        </span>
        <button
          className="btn btn-ghost btn-sm"
          onClick={() => setAboutOpen(true)}
          title="关于：版本、数据库、字幕组件等"
        >
          关于
        </button>
        <button className="btn" onClick={rescan} disabled={scanning}>
          {scanning ? "扫描中…" : "重新扫描"}
        </button>
        <button className="btn" onClick={() => setTagMgrOpen(true)}>标签管理</button>
        <button className="btn btn-danger" onClick={purge}>清理已丢失项</button>
        <button
          className="btn"
          onClick={() => checkForUpdate({ manual: true, notify: (m) => notify.info(m) })}
          disabled={updating}
          title="检查是否有新版本"
        >
          {updating ? updateProgress || "更新中…" : "检查更新"}
        </button>
        <button className="btn" onClick={closeProject}>关闭项目</button>
      </header>
      {trashMode ? (
        <div className="notice trash-banner">
          🗑 垃圾箱 · 这里只看被放入垃圾箱的视频，可还原或彻底删除；超过 15 天会自动删除
        </div>
      ) : (
        <SearchBar
          params={params}
          onChange={setParams}
          reloadTick={reloadTick}
        />
      )}
      <div className="body" ref={bodyRef}>
        <aside className="col-tree" style={{ width: widths.tree }}>
          <div className="col-tree-scroll" ref={treeScrollRef}>
            <FolderTree
              folders={folders}
              activeId={activeFolder}
              trashActive={trashMode}
              onSelectTrash={enterTrash}
              onSelect={selectFolder}
              onCreate={createFolder}
              onRename={renameFolder}
              onDelete={deleteFolder}
            />
          </div>
          {treeInitials.length > 1 && (
            <div className="tree-index">
              {treeInitials.map((ch) => (
                <button
                  key={ch}
                  className="tree-index-btn"
                  onClick={() => jumpToInitial(ch)}
                  title={`跳到 ${ch} 开头`}
                >
                  {ch}
                </button>
              ))}
            </div>
          )}
          <ScrollEdges target={treeScrollRef} />
        </aside>
        <div
          className="divider"
          onMouseDown={startDrag(1)}
          title="拖动调整左栏 / 中栏宽度"
        />
        <main className="col-list" style={{ width: widths.list }}>
          <VideoList
            key={trashMode ? "trash" : (activeFolder ?? "all")}
            folderId={activeFolder}
            params={params}
            reloadTick={reloadTick}
            onPick={setDetail}
            onLoaded={handleLoaded}
            currentVideoId={currentVideoId}
            detailId={detail?.id ?? null}
            onBatched={() => refreshDetail(detail?.id ?? null)}
            trash={trashMode}
          />
        </main>
        <div
          className="divider"
          onMouseDown={startDrag(2)}
          title="拖动调整中栏 / 右栏宽度"
        />
        <section
          className="col-player"
          ref={colPlayerRef}
          style={{ "--player-h": `${playerPct}%` } as React.CSSProperties}
        >
          <PlayerPane
            currentVideoId={currentVideoId}
            currentVideoName={currentVideoName}
            onEnded={() => setCurrentVideoId(null)}
            onChanged={refreshListOnly}
            prevVideoId={prevVideoId}
            nextVideoId={nextVideoId}
            onPlay={setCurrentVideoId}
          />
          <div
            className="divider-v"
            onMouseDown={startDragY}
            title="拖动调整播放器 / 详情的高度"
          />
          <VideoDetail
            video={detail}
            currentVideoId={currentVideoId}
            onPlayThis={playDetailVideo}
            onChanged={async (id) => {
              refreshListOnly();
              await refreshDetail(id);
            }}
            onRename={handleRename}
            onMoveUp={handleMoveUp}
            canMoveUp={canMoveUp(folders.find((f) => f.id === detail?.folder_id)?.depth)}
            onMoveToFolder={handleMoveToFolder}
            folders={folders}
            onTrash={handleTrash}
            onRestore={handleRestore}
            onDelete={handleDelete}
          />
        </section>
      </div>

      {tagMgrOpen && (
        <TagManager onClose={() => setTagMgrOpen(false)} onChanged={refreshListOnly} />
      )}

      {aboutOpen && <AboutDialog onClose={() => setAboutOpen(false)} />}

      {busy && (
        <div className="mask">
          <div className="mask-box">
            <div className="spinner" />
            正在处理，请稍候…
          </div>
        </div>
      )}
    </div>
  );
}
