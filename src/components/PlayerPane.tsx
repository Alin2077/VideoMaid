import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { currentMonitor, getCurrentWindow } from "@tauri-apps/api/window";
import { api, formatTime, type HighlightRow, type PlayerState } from "../api";
import { reportError } from "../errors";
import { getSeekStep, setSeekStep, SEEK_STEP_OPTIONS } from "../settings";
import { Dialog, isDialogOpen } from "./Dialog";

export default function PlayerPane({
  currentVideoId,
  currentVideoName,
  onEnded,
  onChanged,
  prevVideoId = null,
  nextVideoId = null,
  onPlay,
  mode = "embedded",
}: {
  /** 非空表示正在播放这个视频。 */
  currentVideoId: number | null;
  /** 正在播放的文件名，显示在控制条上；拿不到就不显示。 */
  currentVideoName?: string;
  /** 播放结束/关闭，通知父组件清空。 */
  onEnded: () => void;
  /** 播放统计可能变了，让父组件刷新列表/详情。 */
  onChanged?: () => void;
  /** 当前列表里按当前排序的上一个视频；null 表示没有。 */
  prevVideoId?: number | null;
  /** 当前列表里按当前排序的下一个视频；null 表示没有。 */
  nextVideoId?: number | null;
  /** 切换播放另一个视频（上一集/下一集，或播放键指定右栏那个）。 */
  onPlay?: (id: number) => void;
  /**
   * embedded = 主窗口右栏那块；popup = 独立播放窗口里的整页。
   * 两者控制的是同一个 mpv，区别只在于：popup 不负责开片（开片仍在主窗口），
   * 也没有「上一集/下一集」这类依赖主窗口列表顺序的动作。
   */
  mode?: "embedded" | "popup";
}) {
  const holderRef = useRef<HTMLDivElement>(null);
  const seekRef = useRef<HTMLInputElement>(null);
  const [state, setState] = useState<PlayerState>({
    videoId: null,
    timePos: 0,
    duration: 0,
    paused: true,
    speed: 1,
    detached: false,
  });
  const [error, setError] = useState("");
  // 系统级全屏（窗口内最大化已按用户要求去掉）
  const [fullscreen, setFullscreen] = useState(false);
  // 进度条的「本地覆盖值」：点击/拖动后先显示目标位置，等后端实时位置追上再交还控制权。
  // null = 无覆盖，跟随 state.timePos。
  const [scrub, setScrub] = useState<number | null>(null);
  // 是否有一次「已提交的跳转」正在等后端追上（用来区分「提交后」与「正在拖动」）。
  const seekPending = useRef(false);
  // 高能点（只属于当前正在播的这个视频）+ 刚记录时的短暂提示
  const [marks, setMarks] = useState<HighlightRow[]>([]);
  const [markMsg, setMarkMsg] = useState("");
  const markTimer = useRef<number | undefined>(undefined);
  // 快进/快退步长（秒）：全局偏好，存 localStorage，按钮与键盘共用。
  const [seekStep, setSeekStepState] = useState(() => getSeekStep());
  const [stepOpen, setStepOpen] = useState(false);
  const [stepDraft, setStepDraft] = useState("");
  // 窗口级焦点：主窗口与独立窗口都注册键盘监听，只有焦点窗口响应，
  // 否则两个窗口会同时收到空格/方向键（相对快进会叠加成两倍）。
  const [focused, setFocused] = useState(true);

  // 把占位 div 的屏幕矩形同步给 mpv 宿主子窗口。
  // 放在组件作用域（而不是 effect 里），这样「打开视频后」「全屏/换窗口后」也能再同步一次。
  const report = useCallback(() => {
    const el = holderRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    api.playerSetRect(r.left, r.top, r.width, r.height).catch(() => undefined);
  }, []);

  useEffect(() => {
    report();
    const observer = new ResizeObserver(report);
    if (holderRef.current) observer.observe(holderRef.current);
    window.addEventListener("resize", report);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", report);
    };
  }, [report]);

  // 全屏状态变化时，mpv 窗口跟着占位 div 走（ResizeObserver 也会触发，这里再兜一次）。
  useEffect(() => {
    report();
  }, [fullscreen, state.detached, report]);

  useEffect(() => {
    api.playerSetVisible(true).catch(() => undefined);
  }, []);

  useEffect(() => {
    return () => window.clearTimeout(markTimer.current);
  }, []);

  // 步长被别的窗口（或本窗口）改掉时同步显示。storage 事件只在「其它窗口」触发，
  // 本窗口改完自己 setState，两条路径合起来保证两个窗口看到同一挡位。
  useEffect(() => {
    const sync = () => setSeekStepState(getSeekStep());
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, []);

  useEffect(() => {
    const un = getCurrentWindow().onFocusChanged((e) => setFocused(e.payload));
    return () => {
      un.then((f) => f()).catch(() => undefined);
    };
  }, []);

  // 键盘操控：空格播放/暂停，←/→ 快退/快进（用当前挡位），F 全屏，Esc 关闭播放。
  // 输入框聚焦、弹窗开着、窗口没焦点时都不响应。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (
        t &&
        (t.tagName === "INPUT" ||
          t.tagName === "TEXTAREA" ||
          t.tagName === "SELECT" ||
          t.isContentEditable)
      ) {
        return;
      }
      if (isDialogOpen() || !focused || currentVideoId == null) return;
      switch (e.key) {
        case " ":
          e.preventDefault();
          api.playerPause(!state.paused).catch((err) => reportError("播放/暂停失败", err));
          break;
        case "ArrowLeft":
          e.preventDefault();
          api.playerSeek(-seekStep).catch((err) => reportError("快退失败", err));
          break;
        case "ArrowRight":
          e.preventDefault();
          api.playerSeek(seekStep).catch((err) => reportError("快进失败", err));
          break;
        case "f":
        case "F":
          e.preventDefault();
          void toggleFullscreen();
          break;
        case "Escape":
          // 全屏时 Esc 交给系统退出全屏，别顺手把播放也关了。
          if (!fullscreen) {
            e.preventDefault();
            void handleClose();
          }
          break;
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [state.paused, seekStep, fullscreen, currentVideoId, focused]);

  // 换视频就换成那个视频的高能点（后端按视频存，两个窗口看到的是同一份）。
  useEffect(() => {
    if (currentVideoId == null) {
      setMarks([]);
      return;
    }
    api
      .listHighlights(currentVideoId)
      .then(setMarks)
      .catch(() => setMarks([]));
  }, [currentVideoId]);

  // 记高能点：只发一个信号，具体秒数由后端从 mpv 读（见 add_highlight 命令）。
  const markHere = async () => {
    try {
      const row = await api.addHighlight();
      setMarks((prev) => [...prev, row].sort((a, b) => a.timeSec - b.timeSec));
      setMarkMsg(`已标记 ${formatTime(row.timeSec)}`);
    } catch (e) {
      setMarkMsg(String(e));
    }
    window.clearTimeout(markTimer.current);
    markTimer.current = window.setTimeout(() => setMarkMsg(""), 1600);
  };

  const removeMark = async (id: number) => {
    try {
      await api.deleteHighlight(id);
      setMarks((prev) => prev.filter((m) => m.id !== id));
    } catch (e) {
      setMarkMsg(String(e));
    }
  };

  // 系统全屏时窗口尺寸会变化，据此同步按钮状态（用户也可能按 Esc 退出）。
  useEffect(() => {
    const win = getCurrentWindow();
    let alive = true;
    const un = win.onResized(async () => {
      try {
        const size = await win.outerSize();
        const mon = await currentMonitor();
        if (!alive || !mon) return;
        const fs =
          size.width >= mon.size.width - 8 && size.height >= mon.size.height - 8;
        setFullscreen(fs);
      } catch {
        /* 拿不到显示器信息就忽略 */
      }
    });
    return () => {
      alive = false;
      un.then((f) => f()).catch(() => undefined);
    };
  }, []);

  useEffect(() => {
    const un1 = listen<PlayerState>("player-progress", (e) => setState(e.payload));
    const un2 = listen<{ reason?: string }>("player-error", () => {
      setError("无法播放该文件");
      onEnded();
      onChanged?.();
    });
    // 分离/收回的同步点：进度事件也带 detached，但停播时采样循环不再发进度，
    // 两个窗口会各自卡在旧状态上，所以后端在这四个动作后显式广播一次。
    const un3 = listen<{ detached: boolean }>("player-mode", (e) =>
      setState((prev) => ({ ...prev, detached: e.payload.detached })),
    );
    return () => {
      un1.then((f) => f());
      un2.then((f) => f());
      un3.then((f) => f());
    };
  }, [onEnded, onChanged]);

  // 播放键指定右栏视频 / 上一集下一集 → 打开播放
  useEffect(() => {
    if (currentVideoId == null) return;
    setError("");
    setScrub(null);
    seekPending.current = false;
    if (mode === "popup") {
      // 独立窗口只跟随后端，不负责开片：开片动作留在主窗口的详情面板，
      // 这里再调一次 playerOpen 会把正在播的片重新加载、进度丢掉。
      api.playerState().then(setState).catch(() => undefined);
      return;
    }
    // 立刻复位控制条：切换视频后 mpv 的属性事件要等加载完才来，
    // 这期间若沿用上一个视频的位置/暂停态去算快进，会跳回旧进度。
    setState({
      videoId: currentVideoId,
      timePos: 0,
      duration: 0,
      paused: false,
      speed: 1,
      detached: false,
    });
    api.playerOpen(currentVideoId)
      .then(report) // 宿主窗口是这一步才创建的，创建后要立刻同步一次位置
      .catch((e) => {
        setError(`无法播放该文件：${String(e)}\n浏览、搜索、打标签不受影响`);
      })
      .finally(() => {
        // 切换视频会改动打开次数/累计时长，刷新列表与右栏详情。
        onChanged?.();
        // 再拉一次真实状态，覆盖 mpv 的初始值。
        api.playerState().then(setState).catch(() => undefined);
      });
  }, [currentVideoId, mode, report, onChanged]);

  // 有字幕的视频：把生成的 .ass 加载进 mpv 叠在画面上；没有则关掉上一条视频的字幕。
  useEffect(() => {
    if (currentVideoId == null) return;
    let alive = true;
    api
      .subtitleJob(currentVideoId)
      .then((st) => {
        if (!alive) return;
        if (st.hasSubtitles) {
          api
            .subtitleExport(currentVideoId)
            .then((p) => api.playerSubAdd(p))
            .catch((e) => reportError("加载字幕失败", e));
        } else {
          api.playerSubDisable().catch(() => undefined);
        }
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [currentVideoId]);

  // 画面换窗口时重新对一次齐。独立窗口是「藏起来复用」的，重新显示时尺寸没变，
  // 不会有 resize 事件来触发 report，所以必须在这里主动补一次，
  // 否则画面会铺满整窗、盖住控制条。
  const wasDetached = useRef(false);
  useEffect(() => {
    const flipped = wasDetached.current !== state.detached;
    wasDetached.current = state.detached;
    if (!flipped) return;
    report();
    if (mode !== "embedded" || state.detached) return;
    // 回到主窗口时状态可能是旧的：分离期间本窗口收不到可信的进度，
    // 独立窗口那边可能已经播完或关掉了。
    api
      .playerState()
      .then((s) => {
        setState(s);
        if (s.videoId == null) onEnded();
      })
      .catch(() => undefined);
  }, [state.detached, mode, onEnded, report]);

  // 快进/快退用「相对」：由 mpv 基于自己当前的位置计算，不依赖前端缓存。
  const seek = (delta: number) =>
    api.playerSeek(delta).catch((e) => reportError("快进/快退失败", e));

  // 播放/暂停键只控制「当前正在播放的这个视频」；切换视频走详情面板的按钮。
  const handlePlay = () => {
    if (currentVideoId == null) return;
    api.playerPause(!state.paused).catch((e) => reportError("播放/暂停失败", e));
  };

  // 进度条跳转：监听原生 change（值真正提交后才触发）。
  // 不能用 onPointerUp —— 单击进度条时，浏览器是在 pointerup 之后才提交值的，
  // 那时读到的是旧位置，会跳回原处，看起来像「单击没反应」。
  useEffect(() => {
    const el = seekRef.current;
    if (!el) return;
    const onChange = () => {
      const v = Number(el.value);
      // 先本地覆盖成目标位置（optimistic），**不要在这里清 scrub**：
      // 后端 time-pos 要等下一次 player-progress（≤250ms）才更新，
      // 立刻清会让 thumb 先弹回旧位置再跳过去，看起来就是「第一次点不动、第二次才动」。
      seekPending.current = true;
      setScrub(v);
      api.playerSeekTo(v).catch((e) => reportError("跳转失败", e));
    };
    el.addEventListener("change", onChange);
    return () => el.removeEventListener("change", onChange);
  }, []);

  // 提交跳转后：后端实时位置追上目标就解除本地覆盖，恢复跟随实时进度；
  // 追不上（跳转失败等）最多 1.5s 也解除，避免 thumb 卡死在点击位置。
  // 用 seekPending 区分「已提交跳转」与「正在拖动」——拖动中不清 scrub，
  // 否则 thumb 经过当前播放位置附近时会瞬时弹回实时位置，造成拖动抖动。
  useEffect(() => {
    if (scrub == null || !seekPending.current) return;
    if (Math.abs(state.timePos - scrub) < 1.0) {
      seekPending.current = false;
      setScrub(null);
      return;
    }
    const t = window.setTimeout(() => {
      seekPending.current = false;
      setScrub(null);
    }, 1500);
    return () => window.clearTimeout(t);
  }, [scrub, state.timePos]);

  const toggleFullscreen = async () => {
    const next = !fullscreen;
    try {
      await getCurrentWindow().setFullscreen(next);
    } catch {
      /* 有些平台不支持，忽略 */
    }
    setFullscreen(next);
  };

  // 关闭：必须通知后端结算（settle + 停 mpv），否则视频会继续后台播放、
  // 日志永远不会写 closed_at。后端失败也要清空前端状态。
  const handleClose = async () => {
    api.playerSubDisable().catch(() => undefined);
    await api.playerClose().catch(() => undefined);
    onEnded();
    onChanged?.();
  };

  const expanded = fullscreen;
  // 在独立窗口和主窗口之间来回搬画面。后端只改宿主窗口的父子关系，
  // 所以 mpv 不重载、进度不停；独立窗口是被藏起来复用，切换不会一顿。
  const toggleDetach = async () => {
    const next = !state.detached;
    try {
      if (next) await api.playerDetach();
      else await api.playerAttach();
      setState(await api.playerState());
      report();
      onChanged?.();
    } catch (e) {
      setError(String(e));
    }
  };
  // 「视频已不在本窗口里显示」只可能对主窗口成立。
  const movedOut = mode === "embedded" && state.detached;
  const shownPos = scrub ?? (state.duration > 0 ? Math.min(state.timePos, state.duration) : state.timePos);
  // 进度条「已播放」填充的百分比，喂给 CSS 变量 --seek-p（和 thumb 位置同源）。
  const seekPct = state.duration > 0 ? (shownPos / state.duration) * 100 : 0;

  return (
    <div className={`player${expanded ? " expanded" : ""}`}>
      <div ref={holderRef} className="mpv-holder" />
      {movedOut && (
        <div className="player-moved">
          <span>画面已在独立窗口里播放</span>
          <button className="btn btn-sm" onClick={toggleDetach}>
            ⤓ 收回主窗口
          </button>
        </div>
      )}
      {!movedOut && currentVideoId == null && (
        <div className="player-idle">
          {mode === "popup"
            ? "回软件里点「▶ 播放此视频」，画面会自动跳到这个窗口"
            : "单击视频查看详情，在详情里点「▶ 播放此视频」"}
        </div>
      )}
      {error && <div className="player-error">{error}</div>}

      {!movedOut && (
      <div className="controls">
        {currentVideoName && (
          <div className="now-playing" title={currentVideoName}>
            正在播放：{currentVideoName}
          </div>
        )}
        <div className="seek-row">
          <span className="time">{formatTime(shownPos)}</span>
          <input
            ref={seekRef}
            className="seek"
            type="range"
            min={0}
            max={state.duration > 0 ? state.duration : 1}
            step={0.1}
            value={shownPos}
            disabled={!(state.duration > 0)}
            title="点击或拖动跳转"
            style={{ "--seek-p": `${seekPct}%` } as React.CSSProperties}
            onChange={(e) => setScrub(Number(e.currentTarget.value))}
          />
          <span className="time">{formatTime(state.duration)}</span>
        </div>

        {/* 高能点：一行胶囊，点击直接跳转。常驻一行（空态给引导文案），
            有标记时高度也不变，避免控制条忽然长高一截。 */}
        <div className="mark-row">
          {marks.length === 0 ? (
            <span className="muted">点「🔥 高能」记下这个视频的精彩瞬间</span>
          ) : (
            marks.map((m) => (
              <span className="mark-wrap" key={m.id}>
                <button
                  className="btn btn-sm mark"
                  onClick={() =>
                    api.playerSeekTo(m.timeSec).catch((e) => reportError("跳转失败", e))
                  }
                  title={`跳到 ${formatTime(m.timeSec)}`}
                >
                  🔥 {formatTime(m.timeSec)}
                </button>
                <button
                  className="btn btn-icon btn-xs mark-del"
                  onClick={() => removeMark(m.id)}
                  title="删掉这个高能点"
                >
                  ×
                </button>
              </span>
            ))
          )}
          {markMsg && <span className="mark-msg">{markMsg}</span>}
        </div>

        <div className="transport">
          {/* 上一集/下一集依赖主窗口的当前列表顺序，独立窗口拿不到，直接不显示 */}
          {mode === "embedded" && (
            <button
              className="btn btn-icon"
              onClick={() => prevVideoId != null && onPlay?.(prevVideoId)}
              disabled={prevVideoId == null}
              title={prevVideoId == null ? "当前列表里没有上一集" : "上一集"}
            >
              ⏮
            </button>
          )}
          <button
            className="btn btn-primary btn-lg"
            onClick={handlePlay}
            disabled={currentVideoId == null}
            title={
              currentVideoId == null
                ? "先在列表里单击一个视频，到详情里点「播放此视频」"
                : state.paused
                  ? "播放"
                  : "暂停"
            }
          >
            {state.paused ? "▶" : "⏸"}
          </button>
          {mode === "embedded" && (
            <button
              className="btn btn-icon"
              onClick={() => nextVideoId != null && onPlay?.(nextVideoId)}
              disabled={nextVideoId == null}
              title={nextVideoId == null ? "当前列表里没有下一集" : "下一集"}
            >
              ⏭
            </button>
          )}
          <span className="grp-sep" />
          <button className="btn" onClick={() => seek(-seekStep)} title={`后退 ${seekStep} 秒`}>
            «
          </button>
          <select
            className="seek-step"
            value={SEEK_STEP_OPTIONS.includes(seekStep) ? String(seekStep) : "custom"}
            onChange={(e) => {
              const v = e.currentTarget.value;
              if (v === "custom") {
                setStepDraft(String(seekStep));
                setStepOpen(true);
                return;
              }
              const n = Number(v);
              setSeekStepState(n);
              setSeekStep(n);
            }}
            title="快进/快退秒数（可选挡位或自定义）"
          >
            {SEEK_STEP_OPTIONS.map((s) => (
              <option key={s} value={s}>
                {s}s
              </option>
            ))}
            <option value="custom">自定义…</option>
          </select>
          <button className="btn" onClick={() => seek(seekStep)} title={`前进 ${seekStep} 秒`}>
            »
          </button>
        </div>

        <div className="secondary">
          <div className="btn-seg">
            {[1, 1.5, 2].map((s) => {
              // 当前生效的倍速高亮（读 mpv 的 speed 属性，而不是本地记录）
              const on = Math.abs(state.speed - s) < 0.01;
              return (
                <button
                  key={s}
                  className={on ? "on" : ""}
                  title={on ? `当前倍速 ${s}x` : `切到 ${s}x`}
                  onClick={() => api.playerSpeed(s).catch((e) => reportError("切倍速失败", e))}
                >
                  {s}x
                </button>
              );
            })}
          </div>
          <div className="win-ops">
            {currentVideoId != null && (
              <button
                className="btn"
                onClick={markHere}
                title="把当前播放位置记成高能点（1 秒内重复点只记一个）"
              >
                🔥 高能
              </button>
            )}
            {currentVideoId != null && (
              <button
                className={state.detached ? "btn on" : "btn"}
                onClick={toggleDetach}
                title={
                  state.detached
                    ? "把画面收回软件窗口里播放（不会停播）"
                    : "在新窗口里播放，软件窗口继续浏览"
                }
              >
                {state.detached ? (mode === "popup" ? "⤓ 收回主窗口" : "⤓ 收回") : "⧉ 独立窗口"}
              </button>
            )}
            <button
              className={fullscreen ? "btn on" : "btn"}
              onClick={toggleFullscreen}
              title={fullscreen ? "退出全屏（Esc 也可以）" : "占满整个屏幕"}
            >
              {fullscreen ? "退出全屏" : "⛶ 全屏"}
            </button>
            {currentVideoId != null && (
              <button className="btn btn-icon" onClick={handleClose} title="关闭播放（结算本次观看）">
                ✕
              </button>
            )}
          </div>
        </div>
      </div>
      )}

      {stepOpen && (
        <Dialog title="自定义快进秒数" size="sm" onClose={() => setStepOpen(false)}>
          <div className="dialog-body">
            <input
              className="name-input"
              type="number"
              min={1}
              max={3600}
              autoFocus
              value={stepDraft}
              onChange={(e) => setStepDraft(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  const n = Number(stepDraft);
                  if (Number.isFinite(n) && n > 0) {
                    const v = Math.min(3600, Math.max(1, Math.floor(n)));
                    setSeekStepState(v);
                    setSeekStep(v);
                    setStepOpen(false);
                  }
                }
                if (e.key === "Escape") setStepOpen(false);
              }}
            />
            <p className="muted">单位：秒（1–3600），回车确定</p>
          </div>
          <div className="dialog-foot">
            <span className="muted">快进/快退按钮与键盘 ←/→ 都会用这个秒数</span>
            <div className="dialog-ops">
              <button className="btn btn-sm btn-ghost" onClick={() => setStepOpen(false)}>
                取消
              </button>
              <button
                className="btn btn-sm btn-primary"
                onClick={() => {
                  const n = Number(stepDraft);
                  if (!Number.isFinite(n) || n <= 0) return;
                  const v = Math.min(3600, Math.max(1, Math.floor(n)));
                  setSeekStepState(v);
                  setSeekStep(v);
                  setStepOpen(false);
                }}
              >
                确定
              </button>
            </div>
          </div>
        </Dialog>
      )}
    </div>
  );
}
