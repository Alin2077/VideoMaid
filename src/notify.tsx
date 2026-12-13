import { useEffect, useState } from "react";

// 全局通知（toast）。所有「操作结果 / 反馈」都走这里，不再散落在页面上。
// 变体集中在下面 TITLES / TIMEOUTS 里，各处按需要调用 notify.success(...) / notify.error(...)。
// 内容过长自动折叠成「显示全文」，并带「复制内容」。
//
// 需要「持续更新的同一条通知」（比如字幕生成进度）用 notify.progress(msg, key)：
// 同一个 key 会就地更新，不会堆叠；完成时用 notify.progressDone(...) 转成自动消失的普通通知。

export type NotifyVariant = "info" | "success" | "warn" | "error";

export interface NotifyOpts {
  title?: string;
  variant?: NotifyVariant;
  /** 自动关闭毫秒；默认按变体取（error 久一点）。0 = 不自动关闭（粘性）。 */
  timeout?: number;
  /** 同 key 的通知就地更新（用于进度）。 */
  key?: string;
}

interface ToastItem {
  id: number;
  title: string;
  message: string;
  variant: NotifyVariant;
  timeout: number;
  key?: string;
}

const TITLES: Record<NotifyVariant, string> = {
  info: "提示",
  success: "完成",
  warn: "注意",
  error: "出错",
};

const TIMEOUTS: Record<NotifyVariant, number> = {
  info: 5000,
  success: 4200,
  warn: 6500,
  error: 9000,
};

/** 折叠阈值：超过这个字数（或超过 4 行）就只显示开头，给「显示全文」。 */
const TRUNCATE_CHARS = 200;
const TRUNCATE_LINES = 4;

let seq = 0;
let pushFn: ((t: Omit<ToastItem, "id">, key?: string) => void) | null = null;
let pending: Omit<ToastItem, "id">[] = [];

function emit(message: string, opts: NotifyOpts) {
  const variant = opts.variant ?? "info";
  const item: Omit<ToastItem, "id"> = {
    message,
    title: opts.title ?? TITLES[variant],
    variant,
    timeout: opts.timeout ?? TIMEOUTS[variant],
    key: opts.key,
  };
  // React 还没挂好（启动最早期的错误）时先排队，ToastHost 挂载后补发。
  if (pushFn) pushFn(item, opts.key);
  else pending.push(item);
}

export interface Notify {
  (message: string, opts?: NotifyOpts): void;
  info(message: string, title?: string): void;
  success(message: string, title?: string): void;
  warn(message: string, title?: string): void;
  error(message: string, title?: string): void;
  /** 粘性进度通知：同 key 就地更新，不自动消失。 */
  progress(message: string, key: string, title?: string): void;
  /** 把某个进度通知转成会自动消失的普通通知。 */
  progressDone(
    message: string,
    key: string,
    variant?: NotifyVariant,
    title?: string,
  ): void;
}

export const notify: Notify = Object.assign(
  (message: string, opts: NotifyOpts = {}) => emit(message, opts),
  {
    info: (m: string, title?: string) => emit(m, { variant: "info", title }),
    success: (m: string, title?: string) => emit(m, { variant: "success", title }),
    warn: (m: string, title?: string) => emit(m, { variant: "warn", title }),
    error: (m: string, title?: string) => emit(m, { variant: "error", title }),
    progress: (m: string, key: string, title?: string) =>
      emit(m, { variant: "info", title, timeout: 0, key }),
    progressDone: (m: string, key: string, variant: NotifyVariant = "success", title?: string) =>
      emit(m, { variant, title, key }),
  },
);

function ToastView({ t, onClose }: { t: ToastItem; onClose: (id: number) => void }) {
  const long =
    t.message.length > TRUNCATE_CHARS || t.message.split("\n").length > TRUNCATE_LINES;
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (t.timeout <= 0) return; // 粘性通知不自动关闭
    const id = window.setTimeout(() => onClose(t.id), t.timeout);
    return () => window.clearTimeout(id);
  }, [t.id, t.timeout, onClose]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(t.message);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      /* 剪贴板不可用就忽略 */
    }
  };

  const shown = !long || expanded ? t.message : `${t.message.slice(0, TRUNCATE_CHARS)}…`;

  return (
    <div className={`toast toast-${t.variant}`} role="alert">
      <div className="toast-head">
        <b className="toast-title">{t.title}</b>
        <button className="toast-x" onClick={() => onClose(t.id)} title="关闭">
          ×
        </button>
      </div>
      <div className="toast-body">{shown}</div>
      <div className="toast-ops">
        {long && (
          <button className="toast-btn" onClick={() => setExpanded((v) => !v)}>
            {expanded ? "收起" : "显示全文"}
          </button>
        )}
        <button className="toast-btn" onClick={() => void copy()}>
          {copied ? "已复制" : "复制内容"}
        </button>
      </div>
    </div>
  );
}

/** 挂在应用根部，接收 notify 发出的所有通知。 */
export function ToastHost() {
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  useEffect(() => {
    pushFn = (t, key) =>
      setToasts((prev) => {
        if (key) {
          const idx = prev.findIndex((x) => x.key === key);
          if (idx >= 0) {
            const next = [...prev];
            next[idx] = { ...t, id: prev[idx].id };
            return next;
          }
          return [...prev.slice(-4), { ...t, id: ++seq }];
        }
        return [...prev.slice(-4), { ...t, id: ++seq }];
      });
    if (pending.length > 0) {
      const queued = pending;
      pending = [];
      setToasts((prev) => [...prev, ...queued.map((t) => ({ ...t, id: ++seq }))]);
    }
    return () => {
      pushFn = null;
    };
  }, []);

  const close = (id: number) => setToasts((prev) => prev.filter((t) => t.id !== id));

  return (
    <div className="toast-stack">
      {toasts.map((t) => (
        <ToastView key={t.id} t={t} onClose={close} />
      ))}
    </div>
  );
}
