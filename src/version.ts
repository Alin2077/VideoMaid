import { getName, getVersion } from "@tauri-apps/api/app";

export interface AppInfo {
  name: string;
  version: string;
}

let cache: AppInfo | null = null;

/** 应用名与版本号（来自 tauri.conf.json）。缓存一次即可。 */
export async function appInfo(): Promise<AppInfo> {
  if (!cache) {
    cache = { name: await getName(), version: await getVersion() };
  }
  return cache;
}
