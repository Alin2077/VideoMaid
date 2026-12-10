import { useCallback, useState } from "react";
import { updater } from "./api";
import { useConfirm } from "./components/Dialog";

/**
 * 全局「检查更新」：启动页和项目页共用。
 * `manual=false`（启动自动检查）时，无更新/失败都不打扰，只在有新版时弹确认；
 * `manual=true`（用户点了按钮）时，无更新也提示「已是最新版本」。
 */
export function useCheckUpdate() {
  const confirm = useConfirm();
  const [updating, setUpdating] = useState(false);
  const [progress, setProgress] = useState("");

  const check = useCallback(
    async (opts: { manual: boolean; notify: (msg: string) => void }) => {
      if (updating) return;
      let u;
      try {
        u = await updater.check();
      } catch (e) {
        if (opts.manual) opts.notify(`检查更新失败：${String(e)}`);
        return;
      }
      if (!u) {
        if (opts.manual) opts.notify("已是最新版本");
        return;
      }
      const ok = await confirm({
        title: "发现新版本",
        body:
          `新版本：${u.version}\n当前版本：${u.currentVersion}` +
          (u.body ? `\n\n${u.body}` : "") +
          `\n\n下载并安装后软件会自动重启。`,
        okLabel: "下载并安装",
        cancelLabel: "稍后",
      });
      if (!ok) return;
      setUpdating(true);
      setProgress("开始下载…");
      try {
        await updater.install(u, (done, total) => {
          const pct = total && total > 0 ? Math.round((done / total) * 100) : 0;
          setProgress(`下载中… ${pct}%`);
        });
        setProgress("安装完成，正在重启…");
      } catch (e) {
        setUpdating(false);
        opts.notify(`更新失败：${String(e)}`);
      }
    },
    [confirm, updating],
  );

  return { check, updating, progress };
}
