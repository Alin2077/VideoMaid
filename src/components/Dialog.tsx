import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useState,
  type ReactNode,
} from "react";
import { api } from "../api";

// mpv 是原生子窗口，会画在网页之上并吃掉落在它区域内的点击——弹窗再高的
// z-index 也压不住它。所以任何弹窗打开期间先把播放器藏掉，全部关完再还原。
// 用计数而不是布尔：标签管理里套的确认框关闭时，外层弹窗还开着。
let openDialogs = 0;
const holdPlayer = () => {
  openDialogs += 1;
  if (openDialogs === 1) api.playerSetVisible(false).catch(() => undefined);
  return () => {
    openDialogs -= 1;
    if (openDialogs === 0) api.playerSetVisible(true).catch(() => undefined);
  };
};

/** 当前是否有弹窗开着：全局快捷键要避开弹窗（Esc 只服务弹窗）。 */
export const isDialogOpen = () => openDialogs > 0;

/**
 * 全软件共用的弹窗：样式全部来自 dialogs.css，行为统一为
 * 「Esc / 点遮罩关闭 + 右上角 ✕ + 内容不吞掉遮罩点击」。
 */
export function Dialog({
  title,
  size = "md",
  danger = false,
  fixedSize = false,
  onClose,
  children,
}: {
  title: string;
  size?: "sm" | "md" | "lg";
  /** 破坏性操作（删除 / 改名 / 移动文件）：边框与标题用危险色 */
  danger?: boolean;
  /**
   * 锁定高度：条目多少不推动弹窗尺寸（配合 .dialog-main / .tag-mgr 的内部滚动）。
   * 内容会增减的弹窗（标签筛选、批量操作、标签管理）都该开这个。
   */
  fixedSize?: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  // 依赖必须为空：onClose 是父组件的行内函数，每次渲染都换引用，
  // 跟着它重跑会让播放器在每次重渲染时闪一下。
  useEffect(() => holdPlayer(), []);

  const cls = [
    "dialog",
    size !== "md" && `dialog-${size}`,
    danger && "dialog-danger",
    fixedSize && "dialog-fixed",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className="overlay" onMouseDown={onClose}>
      <div
        className={cls}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="dialog-head">
          <b className="dialog-title">{title}</b>
          <button
            className="btn btn-icon btn-sm btn-ghost"
            onClick={onClose}
            title="关闭（Esc）"
          >
            ✕
          </button>
        </div>
        {children}
      </div>
    </div>
  );
}

export interface ConfirmOpts {
  title: string;
  /** 正文，支持 \n 换行 */
  body: string;
  okLabel?: string;
  cancelLabel?: string;
  /** 默认按危险操作处理：破坏性确认是主要使用场景 */
  danger?: boolean;
}

interface ConfirmRequest extends ConfirmOpts {
  resolve: (ok: boolean) => void;
}

// 没挂 Provider 时退回原生 confirm，宁可样式难看也不要静默失效。
const nativeConfirm = async (o: ConfirmOpts) => window.confirm(`${o.title}\n\n${o.body}`);

const ConfirmCtx = createContext<(o: ConfirmOpts) => Promise<boolean>>(nativeConfirm);

export function ConfirmProvider({ children }: { children: ReactNode }) {
  const [req, setReq] = useState<ConfirmRequest | null>(null);

  const confirm = useCallback(
    (o: ConfirmOpts) => new Promise<boolean>((resolve) => setReq({ ...o, resolve })),
    [],
  );

  const settle = (ok: boolean) => {
    req?.resolve(ok);
    setReq(null);
  };

  return (
    <ConfirmCtx.Provider value={confirm}>
      {children}
      {req && (
        <Dialog title={req.title} size="sm" danger={req.danger ?? true} onClose={() => settle(false)}>
          <div className="dialog-body">{req.body}</div>
          <div className="dialog-foot">
            <span className="muted">{(req.danger ?? true) ? "此操作不可撤销" : "确认后立即执行"}</span>
            <div className="dialog-ops">
              <button className="btn btn-sm btn-ghost" onClick={() => settle(false)}>
                {req.cancelLabel ?? "取消"}
              </button>
              <button
                className={`btn btn-sm ${req.danger ?? true ? "btn-danger" : "btn-primary"}`}
                onClick={() => settle(true)}
                autoFocus
              >
                {req.okLabel ?? "确认"}
              </button>
            </div>
          </div>
        </Dialog>
      )}
    </ConfirmCtx.Provider>
  );
}

/** 取代 window.confirm：返回是否确认，Esc / 点遮罩 / 取消都算 false。 */
export const useConfirm = () => useContext(ConfirmCtx);
