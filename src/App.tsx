import { useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import StartPage from "./pages/StartPage";
import LibraryPage from "./pages/LibraryPage";
import PlayerWindow from "./pages/PlayerWindow";
import { ConfirmProvider } from "./components/Dialog";
import { ToastHost } from "./notify";
import type { ProjectRow } from "./api";
import "./buttons.css";
import "./dialogs.css";
import "./styles.css";

// 后端 `player_detach` 建出来的独立播放窗口（label="player"）只放播放器，
// 不跟着主窗口一起加载项目界面。
const isPlayerWindow = getCurrentWindow().label === "player";

export default function App() {
  const [project, setProject] = useState<ProjectRow | null>(null);

  if (isPlayerWindow) {
    return (
      <>
        <ToastHost />
        <PlayerWindow />
      </>
    );
  }

  return (
    <ConfirmProvider>
      <ToastHost />
      {project ? (
        <LibraryPage project={project} onClose={() => setProject(null)} />
      ) : (
        <StartPage onOpen={setProject} />
      )}
    </ConfirmProvider>
  );
}
