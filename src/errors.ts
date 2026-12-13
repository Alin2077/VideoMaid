// 全局错误兜底：把「静默失败」变成用户看得见的提示。
// ErrorBoundary 只拦渲染期异常，事件回调里的 throw 和 Promise 拒绝它都拦不住，
// 那些异常现在会在这里被接住，走统一通知（notify）弹一个短暂提示而不是无声消失。

import { notify } from "./notify";

function messageOf(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === "string") return e;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/** 给用户看的操作失败提示（异步调用失败时用，替代 `.catch(() => undefined)`）。 */
export function reportError(label: string, e: unknown) {
  console.error(`[${label}]`, e);
  notify.error(`${label}：${messageOf(e)}`, "操作失败");
}

/** 注册全局兜底：任何没被 catch 的 Promise 拒绝 / 窗口异常都提示出来。 */
export function initGlobalErrorHandlers() {
  window.addEventListener("unhandledrejection", (ev) => {
    console.error("[unhandledrejection]", ev.reason);
    notify.error(`操作失败：${messageOf(ev.reason)}`, "操作失败");
  });

  window.addEventListener("error", (ev) => {
    // 资源加载失败（img/script 404）没有 error 对象，不是代码异常，别刷屏。
    if (!ev.error) return;
    console.error("[window-error]", ev.error);
    notify.error(`界面出错：${ev.error.message ?? String(ev.error)}`, "界面出错");
  });
}
