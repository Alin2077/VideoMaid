import { useCallback, useState } from "react";
import { api, updater } from "./api";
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
      // 先走系统代理，失败再直连；两条路都试一次。国内直连 GitHub 不稳，
      // 代理偶尔也会返回截断/错误页（表现为 「error decoding response body」），
      // 任何一条通就能拿到清单。
      const proxy = await api.systemProxy().catch(() => null);
      let u: Awaited<ReturnType<typeof updater.check>> | undefined;
      let lastErr: unknown;
      for (const p of proxy ? [proxy, undefined] : [undefined, proxy]) {
        try {
          u = await updater.check(p);
          lastErr = undefined;
          break;
        } catch (e) {
          lastErr = e;
        }
      }
      if (u === undefined && lastErr !== undefined) {
        if (opts.manual) opts.notify(`检查更新失败：${String(lastErr)}`);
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
