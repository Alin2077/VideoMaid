import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, type ProjectRow, type RecentProject } from "../api";
import { useCheckUpdate } from "../useUpdate";
import { notify } from "../notify";
import { appInfo } from "../version";
import AboutDialog from "../components/AboutDialog";

export default function StartPage({ onOpen }: { onOpen: (p: ProjectRow) => void }) {
  const [recent, setRecent] = useState<RecentProject[]>([]);
  const [busy, setBusy] = useState(false);
  const [version, setVersion] = useState("");
  const [aboutOpen, setAboutOpen] = useState(false);
  const { check, updating, progress } = useCheckUpdate();

  const refresh = async () => {
    try {
      setRecent(await api.recentProjects());
    } catch (e) {
      notify.error(String(e), "读取项目失败");
    }
  };

  useEffect(() => {
    void refresh();
    appInfo()
      .then((i) => setVersion(i.version))
      .catch(() => undefined);
    check({ manual: false, notify: (m) => notify.info(m) });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openRoot = async (root: string) => {
    setBusy(true);
    try {
      onOpen(await api.openProject(root));
    } catch (e) {
      notify.error(String(e), "打开项目失败");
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
    await api.removeProject(root).catch((e) => notify.error(String(e), "移除失败"));
    await refresh();
  };

  return (
    <div className="start">
      <div className="start-hero">
        <div className="start-logo">🎬</div>
        <h1>videoMag</h1>
        <p className="muted tagline">本地视频库 —— 找片、整理、看片</p>
        <div className="start-actions">
          <button className="btn btn-primary" onClick={pick} disabled={busy}>
            {busy ? "扫描中…" : "选择文件夹"}
          </button>
          <button
            className="btn"
            onClick={() => check({ manual: true, notify: (m) => notify.info(m) })}
            disabled={updating}
            title="检查是否有新版本"
          >
            {updating ? progress || "更新中…" : "检查更新"}
          </button>
          <button
            className="btn btn-ghost"
            onClick={() => setAboutOpen(true)}
            title="版本、数据库与字幕组件等信息"
          >
            关于
          </button>
        </div>
      </div>

      {aboutOpen && <AboutDialog onClose={() => setAboutOpen(false)} />}

      <h2>最近项目</h2>
      <ul className="recent">
        {recent.map((r) => (
          <li key={r.root_path} className={r.accessible ? "" : "dead"}>
            <button
              className="btn-link"
              onClick={() => openRoot(r.root_path)}
              disabled={busy}
            >
              <b>{r.name}</b>
              <span>{r.root_path}</span>
              <span>
                {r.video_count} 个视频
                {r.accessible ? "" : " · 文件夹不可访问"}
              </span>
            </button>
            <button
              className="btn btn-icon btn-sm btn-ghost"
              title="从列表移除"
              onClick={() => remove(r.root_path)}
            >
              ×
            </button>
          </li>
        ))}
        {recent.length === 0 && (
          <li className="muted">还没有项目，点上面「选择文件夹」开始。</li>
        )}
      </ul>

      <div className="start-footer muted">videoMag v{version}</div>
    </div>
  );
}
