import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type PlayerState } from "../api";
import PlayerPane from "../components/PlayerPane";

/**
 * 独立播放窗口（label="player"，由后端 `player_detach` 建出来）。
 *
 * 它和主窗口控制的是同一个 mpv：进度、暂停、倍速全部来自后端的 `player-progress`，
 * 所以两个窗口之间不需要互相通信，谁在操作都不会让对方显示错状态。
 * 这里只负责「跟着后端画控制条」，选片/换片仍然在软件主窗口里做。
 */
export default function PlayerWindow() {
  const [state, setState] = useState<PlayerState>({
    videoId: null,
    timePos: 0,
    duration: 0,
    paused: true,
    speed: 1,
    detached: true,
  });
  // 收回动作只许触发一次：player_attach 自己也会广播 player-mode，
  // 不挡一下就会「收到广播 → 收回 → 广播 → 收回」一直转下去。
  const closing = useRef(false);

  useEffect(() => {
    api.playerState().then(setState).catch(() => undefined);
    const offs: Array<() => void> = [];
    listen<PlayerState>("player-progress", (e) => setState(e.payload)).then((f) =>
      offs.push(f),
    );
    // 画面回到主窗口、或者已经没在播了：这个窗口留着只是一块黑板
    // （它没有选片入口），所以走收回把自己关掉。
    listen<{ detached: boolean; playing: boolean }>("player-mode", (e) => {
      if (e.payload.detached && e.payload.playing) {
        closing.current = false; // 又被分离出来了，允许下次再关
        return;
      }
      if (closing.current) return;
      closing.current = true;
      api.playerAttach().catch(() => undefined);
    }).then((f) => offs.push(f));
    return () => offs.forEach((f) => f());
  }, []);

  return (
    <div className="player-window">
      <PlayerPane
        mode="popup"
        currentVideoId={state.videoId}
        currentVideoName={state.name}
        onEnded={() => api.playerAttach().catch(() => undefined)}
      />
    </div>
  );
}
