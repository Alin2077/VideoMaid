// 全局错误兜底：把「静默失败」变成用户看得见的提示。
// ErrorBoundary 只拦渲染期异常，事件回调里的 throw 和 Promise 拒绝它都拦不住，
// 那些异常现在会在这里被接住，弹一个短暂提示而不是无声消失。

let toastTimer: number | undefined;

function showToast(text: string) {
  let el = document.getElementById("app-toast");
  if (!el) {
    el = document.createElement("div");
    el.id = "app-toast";
    el.setAttribute("role", "alert");
    document.body.appendChild(el);
  }
  el.textContent = text;
  el.classList.add("show");
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => el.classList.remove("show"), 4000);
}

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
  showToast(`${label}：${messageOf(e)}`);
}

/** 注册全局兜底：任何没被 catch 的 Promise 拒绝 / 窗口异常都提示出来。 */
export function initGlobalErrorHandlers() {
  window.addEventListener("unhandledrejection", (ev) => {
    console.error("[unhandledrejection]", ev.reason);
    showToast(`操作失败：${messageOf(ev.reason)}`);
  });

  window.addEventListener("error", (ev) => {
    // 资源加载失败（img/script 404）没有 error 对象，不是代码异常，别刷屏。
    if (!ev.error) return;
    console.error("[window-error]", ev.error);
    showToast(`界面出错：${ev.error.message ?? String(ev.error)}`);
  });
}
