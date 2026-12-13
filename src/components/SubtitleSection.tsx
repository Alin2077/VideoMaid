import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type AssetStatus, type SubtitleJobStatus } from "../api";
import { useConfirm } from "./Dialog";
import { notify } from "../notify";

/**
 * 详情页里的「字幕」区：生成（后台）、看进度、删除。
 * 原文日语 + 中文翻译，生成后由播放页用 mpv 的外部字幕轨叠在画面上。
 */
export default function SubtitleSection({
  videoId,
  currentVideoId,
}: {
  videoId: number;
  /** 正在播放的视频 id；生成完成后若就是它，顺手把字幕加载进播放器。 */
  currentVideoId?: number | null;
}) {
  const [st, setSt] = useState<SubtitleJobStatus | null>(null);
  const [assets, setAssets] = useState<AssetStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState("");
  const confirm = useConfirm();
  // 进度通知限流：转写每秒都有进度，别把通知刷爆。
  const lastToast = useRef(0);
  const lastStage = useRef("");

  const STAGE_LABEL: Record<string, string> = {
    assets: "准备组件与模型",
    extract: "提取音频",
    transcribe: "语音转写",
    translate: "翻译字幕",
    export: "生成字幕文件",
  };

  const refresh = async () => {
    try {
      setSt(await api.subtitleJob(videoId));
    } catch {
      /* 忽略：还没打开项目之类 */
    }
  };

  useEffect(() => {
    setSt(null);
    void refresh();
    api.subtitleAssets().then(setAssets).catch(() => undefined);
  }, [videoId]);

  // 生成进度事件（只认本视频的）。
  useEffect(() => {
    const un = listen<{ videoId: number; stage: string; progress: number; message: string }>(
      "subtitle-progress",
      (e) => {
        if (e.payload.videoId !== videoId) return;
        const { stage, progress, message } = e.payload;
        const key = `subtitle:${videoId}`;
        if (stage === "done" || stage === "failed") {
          void refresh();
          if (stage === "failed") {
            notify.progressDone(message, key, "error", "字幕生成失败");
          } else {
            notify.progressDone("字幕生成完成", key, "success");
          }
          if (stage === "done" && currentVideoId === videoId) {
            api
              .subtitleExport(videoId)
              .then((p) => api.playerSubAdd(p))
              .catch(() => undefined);
          }
        } else {
          setSt((prev) =>
            prev
              ? { ...prev, status: "running", stage, progress, error: "" }
              : {
                  videoId,
                  status: "running",
                  stage,
                  progress,
                  error: "",
                  sourceLang: "ja",
                  targetLang: "zh",
                  model: "",
                  hasSubtitles: false,
                  count: 0,
                  updatedAt: 0,
                },
          );
          const now = Date.now();
          if (now - lastToast.current > 1500 || stage !== lastStage.current) {
            lastToast.current = now;
            lastStage.current = stage;
            notify.progress(
              `${STAGE_LABEL[stage] ?? "处理中"} ${progress}%`,
              key,
              "字幕生成中",
            );
          }
          setMsg(message);
        }
      },
    );
    return () => {
      un.then((f) => f()).catch(() => undefined);
    };
  }, [videoId, currentVideoId]);

  const running = st?.status === "running";
  const missing: string[] = [];
  if (assets) {
    if (!assets.whisper && !assets.nvidia) missing.push("转写器");
    if (!assets.python) missing.push("翻译运行时");
    if (!assets.asrModel) missing.push("转写模型");
    if (!assets.translateModel) missing.push("翻译模型");
  }

  const generate = async () => {
    setBusy(true);
    // 有 N 卡但还没装 GPU 加速：先问用户要不要下（735MB，约 5 倍速）。
    let forceCpu = false;
    if (assets?.nvidia && !assets?.cudaReady) {
      const ok = await confirm({
        title: "启用 GPU 加速？",
        body:
          "检测到 NVIDIA 显卡。下载 GPU 加速组件（约 735MB）后，转写约快 5 倍。\n\n" +
          "「下载并启用」会先下载再开始；「先用 CPU」则本次不用 GPU。",
        okLabel: "下载并启用",
        cancelLabel: "先用 CPU",
      });
      forceCpu = !ok;
    }
    try {
      await api.subtitleGenerate(videoId, "ja", "zh", forceCpu);
      notify.info("已开始生成，进度见下方");
    } catch (e) {
      notify.error(String(e), "无法开始生成");
    } finally {
      setBusy(false);
      void refresh();
    }
  };

  const remove = async () => {
    setBusy(true);
    try {
      await api.subtitleClear(videoId);
      notify.success("已删除字幕");
    } catch (e) {
      notify.error(String(e), "删除字幕失败");
    } finally {
      setBusy(false);
      void refresh();
    }
  };

  return (
    <div className="row subtitle-row">
      <span>字幕</span>
      <div className="subtitle-box">
        {st == null ? (
          <span className="muted">读取中…</span>
        ) : running ? (
          <div className="subtitle-progress">
            <div className="subtitle-bar">
              <div className="subtitle-bar-fill" style={{ width: `${st.progress}%` }} />
            </div>
            <span className="muted">
              {st.progress}%{msg ? ` · ${msg}` : ""}
            </span>
            <span className="muted">转写较慢，长视频可能要几十分钟，期间可继续浏览</span>
          </div>
        ) : (
          <>
            <span className="muted">
              {st.hasSubtitles
                ? `已有 ${st.count} 条字幕（日/中）`
                : "还没生成字幕（日语原文 + 中文）"}
            </span>
            <div className="subtitle-ops">
              <button className="btn btn-sm" disabled={busy} onClick={() => void generate()}>
                {st.hasSubtitles ? "重新生成" : "生成字幕"}
              </button>
              {st.hasSubtitles && (
                <button
                  className="btn btn-sm btn-ghost"
                  disabled={busy}
                  onClick={() => void remove()}
                >
                  删除
                </button>
              )}
            </div>
          </>
        )}
        {missing.length > 0 && !running && (
          <span className="muted">
            首次生成会准备：{missing.join("、")}
            {missing.some((m) => m.includes("模型")) ? "（需下载，约 550MB）" : ""}
          </span>
        )}
        {assets?.nvidia && !running && (
          <span className="muted">
            {assets.cudaReady
              ? "已启用 NVIDIA GPU 加速"
              : "检测到 NVIDIA 显卡，可启用 GPU 加速（约 5 倍速）"}
          </span>
        )}
      </div>
    </div>
  );
}
