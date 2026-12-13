import { useCallback, useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type AboutInfo } from "../api";
import { Dialog } from "./Dialog";

/** 拼一份可一键复制的纯文本（反馈问题时直接粘到 issue 里）。 */
function buildText(i: AboutInfo): string {
  const lines = [
    `应用：${i.appName} v${i.appVersion}`,
    `Tauri：${i.tauriVersion}`,
    `系统：${i.osName} ${i.osVersion}（${i.arch}）`,
    `CPU：${i.cpu}`,
    i.memory ? `内存：${i.memory}` : "",
    i.gpus.length ? `显卡：${i.gpus.join("；")}` : "",
    `数据库版本：${i.schemaVersion}`,
    i.videos != null ? `项目：${i.videos} 个视频 / ${i.folders} 个文件夹` : "项目：未打开",
    `项目库：${i.projectDb}`,
    `索引库：${i.indexDb}`,
    `日志：${i.logPath}`,
    `字幕转写：${i.asrEngine}，模型 ${i.asrModel}`,
    `字幕翻译：${i.translateEngine}，模型 ${i.translateModel}`,
    `Python：${i.python}`,
    `mpv：${i.mpv}`,
    `仓库：${i.repo}`,
  ];
  return lines.filter(Boolean).join("\n");
}

function Row({
  label,
  value,
  mono = false,
  keyName,
  copiedKey,
  onCopy,
}: {
  label: string;
  value: string;
  mono?: boolean;
  keyName: string;
  copiedKey: string;
  onCopy: (key: string, text: string) => void;
}) {
  return (
    <div className="about-row">
      <span className="about-label">{label}</span>
      <span className={`about-value${mono ? " mono" : ""}`} title={value}>
        {value || "—"}
      </span>
      <button
        className="btn btn-icon btn-xs about-copy"
        disabled={!value}
        onClick={() => onCopy(keyName, value)}
        title="复制这一项"
      >
        {copiedKey === keyName ? "✓" : "⧉"}
      </button>
    </div>
  );
}

/**
 * 关于 / 详情：软件与依赖的版本、资产状态，逐项可复制，也可一键复制全部。
 * 目的：用户能快速了解「我装的这东西到底由什么组成」，反馈问题时直接贴文本。
 */
export default function AboutDialog({ onClose }: { onClose: () => void }) {
  const [info, setInfo] = useState<AboutInfo | null>(null);
  const [err, setErr] = useState("");
  const [copied, setCopied] = useState("");

  useEffect(() => {
    api.aboutInfo().then(setInfo).catch((e) => setErr(String(e)));
  }, []);

  const copy = useCallback(async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(key);
      window.setTimeout(() => setCopied(""), 1200);
    } catch {
      /* 剪贴板不可用就忽略 */
    }
  }, []);

  return (
    <Dialog title="关于 videoMag" size="lg" fixedSize onClose={onClose}>
      <div className="dialog-main about">
        {err && <div className="about-err">{err}</div>}
        {!info && !err && <div className="muted">读取中…</div>}

        {info && (
          <>
            <div className="about-sec">
              <div className="about-sec-title">基本</div>
              <Row copiedKey={copied} onCopy={copy} label="应用" keyName="app" value={`${info.appName} v${info.appVersion}`} />
              <Row copiedKey={copied} onCopy={copy} label="Tauri" keyName="tauri" value={info.tauriVersion} mono />
              <Row
                copiedKey={copied}
                onCopy={copy}
                label="系统"
                keyName="os"
                value={`${info.osName} ${info.osVersion}（${info.arch}）`.trim()}
              />
              <Row copiedKey={copied} onCopy={copy} label="CPU" keyName="cpu" value={info.cpu} />
              {info.memory && <Row copiedKey={copied} onCopy={copy} label="内存" keyName="mem" value={info.memory} />}
              {info.gpus.map((g, idx) => (
                <Row copiedKey={copied} onCopy={copy} key={idx} label={idx === 0 ? "显卡" : ""} keyName={`gpu${idx}`} value={g} />
              ))}
            </div>

            <div className="about-sec">
              <div className="about-sec-title">数据</div>
              <Row copiedKey={copied} onCopy={copy} label="数据库版本" keyName="schema" value={String(info.schemaVersion)} mono />
              {info.videos != null && (
                <Row
                  copiedKey={copied}
                  onCopy={copy}
                  label="项目内容"
                  keyName="count"
                  value={`${info.videos} 个视频 / ${info.folders} 个文件夹`}
                />
              )}
              <Row copiedKey={copied} onCopy={copy} label="项目库" keyName="pdb" value={info.projectDb} mono />
              <Row copiedKey={copied} onCopy={copy} label="索引库" keyName="idb" value={info.indexDb} mono />
              <Row copiedKey={copied} onCopy={copy} label="日志" keyName="log" value={info.logPath} mono />
            </div>

            <div className="about-sec">
              <div className="about-sec-title">字幕组件</div>
              <Row copiedKey={copied} onCopy={copy} label="转写引擎" keyName="asrEng" value={info.asrEngine} />
              <Row copiedKey={copied} onCopy={copy} label="转写模型" keyName="asrModel" value={info.asrModel} mono />
              <Row copiedKey={copied} onCopy={copy} label="翻译引擎" keyName="trEng" value={info.translateEngine} />
              <Row copiedKey={copied} onCopy={copy} label="翻译模型" keyName="trModel" value={info.translateModel} mono />
              <Row copiedKey={copied} onCopy={copy} label="Python" keyName="py" value={info.python} mono />
              <Row copiedKey={copied} onCopy={copy} label="mpv" keyName="mpv" value={info.mpv} mono />
              <div className="about-row">
                <span className="about-label">就绪状态</span>
                <span className="about-value">
                  {info.subtitleReady ? "✓ 字幕组件齐全" : "✗ 缺组件（首次生成会下载）"}
                  {"　"}
                  {info.cudaReady ? "✓ 已启用 GPU 加速" : "· 未装 GPU 加速（有 N 卡可启用）"}
                </span>
              </div>
            </div>

            <div className="about-ops">
              <button
                className="btn btn-sm"
                onClick={() => void copy("all", buildText(info))}
              >
                {copied === "all" ? "✓ 已复制全部" : "复制全部信息"}
              </button>
              <button
                className="btn btn-sm btn-ghost"
                onClick={() => void openUrl(info.repo)}
                title="在浏览器打开项目主页"
              >
                🌐 打开仓库
              </button>
            </div>
          </>
        )}
      </div>
      <div className="dialog-foot">
        <span className="muted">反馈问题时，把「复制全部信息」的内容贴上即可</span>
        <div className="dialog-ops">
          <button className="btn btn-sm btn-ghost" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </Dialog>
  );
}
