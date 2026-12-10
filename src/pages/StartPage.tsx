import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type ProjectRow, type RecentProject } from "../api";
import { useCheckUpdate } from "../useUpdate";

export default function StartPage({ onOpen }: { onOpen: (p: ProjectRow) => void }) {
  const [recent, setRecent] = useState<RecentProject[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [updateMsg, setUpdateMsg] = useState("");
  const { check, updating, progress } = useCheckUpdate();

  const refresh = async () => setRecent(await api.recentProjects());

  useEffect(() => {
    refresh().catch((e) => setError(String(e)));
    check({ manual: false, notify: setUpdateMsg });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openRoot = async (root: string) => {
    setError("");
    setBusy(true);
    try {
      onOpen(await api.openProject(root));
    } catch (e) {
      setError(String(e));
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  const pick = async () => {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected !== "string") return;
    await openRoot(selected);
  };

  const remove = async (root: string) => {
    await api.removeProject(root).catch(() => undefined);
    await refresh();
  };

  return (
    <div className="start">
      <h1>videoMag</h1>
      <p className="muted">选择一个装满视频的文件夹作为项目。</p>
      <button className="btn btn-primary" onClick={pick} disabled={busy}>
        {busy ? "扫描中…" : "选择文件夹"}
      </button>
      <button
        className="btn"
        onClick={() => check({ manual: true, notify: setUpdateMsg })}
        disabled={updating}
        title="检查是否有新版本"
      >
        {updating ? progress || "更新中…" : "检查更新"}
      </button>
      {error && <p className="error">{error}</p>}
      {updateMsg && <p className="muted">{updateMsg}</p>}

      <h2>最近项目</h2>
      <ul className="recent">
        {recent.map((r) => (
          <li key={r.root_path} className={r.accessible ? "" : "dead"}>
            <button className="btn-link" onClick={() => openRoot(r.root_path)} disabled={busy}>
              <b>{r.name}</b>
              <span>{r.root_path}</span>
              <span className="muted">
                {r.video_count} 个视频
                {r.accessible ? "" : " · 文件夹不可访问"}
              </span>
            </button>
            <button className="btn btn-icon btn-sm btn-ghost" title="从列表移除" onClick={() => remove(r.root_path)}>
              ×
            </button>
          </li>
        ))}
        {recent.length === 0 && <li className="muted">还没有项目</li>}
      </ul>
    </div>
  );
}
