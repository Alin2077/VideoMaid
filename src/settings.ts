// 全局播放偏好：快进/快退步长（秒）。存 localStorage，主窗口与独立播放窗口同源共享。
const KEY = "videomag.seekStepSec";
export const SEEK_STEP_OPTIONS = [5, 10, 15, 30, 60];
export const DEFAULT_SEEK_STEP = 10;
const MIN_STEP = 1;
const MAX_STEP = 3600;

export function getSeekStep(): number {
  const raw = Number(localStorage.getItem(KEY));
  return Number.isFinite(raw) && raw >= MIN_STEP ? Math.floor(raw) : DEFAULT_SEEK_STEP;
}

export function setSeekStep(sec: number) {
  if (!Number.isFinite(sec)) return;
  const v = Math.min(MAX_STEP, Math.max(MIN_STEP, Math.floor(sec)));
  localStorage.setItem(KEY, String(v));
}
