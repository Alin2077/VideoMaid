# 计划 3：mpv 播放控制、播放日志、时长累算、断点续播、播放记录

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把探针已验证的 mpv 嵌窗能力产品化：右栏出现真正的播放器和控制条，播放过程按「内容推进量」累加时长，每次播放落一条日志，关掉再打开能从断点继续，详情里能看到播放记录。

**Architecture:** `mpv.rs`（探针产物，已实证可用）负责启进程、建宿主子窗口、单线程读写命名管道；新增 `player.rs` 负责业务：一个 250ms 的采样循环读 `time-pos` / `pause`，用纯函数 `Accumulator` 判断哪些推进量计入时长，并按设计时机落库。前端 `PlayerPane` 只画占位 div 和自绘控制条，位置变化通过 `ResizeObserver` 上报给 Rust 调 `SetWindowPos`。

**Tech Stack:** 沿用计划 1/2，加 `std::time::Instant`、`tauri::Emitter`。mpv 用绿色版可执行文件，随应用打包。

**前置：** 计划 1、2 已完成并验收。本计划不含 `git commit` 步骤（用户暂不初始化 git）。

**探针已确立的两条硬约束（不要再踩）**

1. **IPC 指令必须包成 `{"command":[...],"request_id":N}` 对象形式。** 实测这个 mpv 构建会静默忽略裸数组指令（探针阶段踩过，表现为「指令发出去了但毫无反应」）。
2. **管道读写必须在同一个线程里。** Windows 会把同一底层文件对象上的同步 I/O 串起来：一个线程挂在 `ReadFile` 上，另一个线程的 `WriteFile` 就永远写不进去。探针里的解法是单线程 + `PeekNamedPipe` 轮询。

---

## 文件结构

**Rust（`src-tauri/src/`）**
- `mpv.rs` — 保留探针实现，去掉调试日志、加事件转发（`mpv-event`）、去掉探针专用命令
- `player.rs` — `Accumulator`、`Session`、`Player`：打开/暂停/seek/倍速/停止、采样循环、落库、续播位置
- `lib.rs` — 注册播放相关命令
- `tauri.conf.json` — 打包 mpv

**前端（`src/`）**
- `components/PlayerPane.tsx` — 占位 div + 自绘控制条 + 事件监听
- `components/VideoDetail.tsx` — 播放记录列表
- `components/VideoList.tsx` — 双击交给父组件播放
- `api.ts` — 播放相关方法

**文档**
- `.tools/mpv/VERSION.txt` — 固定的 mpv 版本、来源、SHA256

---

## Task 1: 固定 mpv 版本并记录来源

**Files:**
- Create: `.tools/mpv/VERSION.txt`
- Modify: `src-tauri/tauri.conf.json`

- [ ] **Step 1: 查当前用的是哪个构建**

Run: `.tools/mpv/mpv.exe --version | head -n 3`
Expected: 输出形如 `mpv v0.42.0-269-gafd386480`（git 构建号）

- [ ] **Step 2: 从 GitHub API 解析一个固定 release 的便携包地址**

Run:
```bash
curl -s https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest \
  | grep -o '"browser_download_url": *"[^"]*mpv-x86_64[^"]*\.7z"' | head -n 1
```
Expected: 打印一条 `https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/<tag>/mpv-x86_64-<tag>.7z`

- [ ] **Step 3: 下载并校验**

把上一步得到的 URL 记为 `$URL`，然后：
```bash
mkdir -p .tools/dl
curl -L "$URL" -o .tools/dl/mpv-x86_64.7z
certutil -hashfile .tools/dl/mpv-x86_64.7z SHA256
```
Expected: 打印 SHA256

- [ ] **Step 4: 解压替换并记录**

用项目内已有的 `7zip-bin` 解压（机器上没有独立的 7-Zip）：
```bash
node -e "const p=require('./.tools/node_modules/7zip-bin').path7za;console.log(p)"
```
用输出的路径解压到 `.tools/mpv/`（覆盖旧文件），然后写 `.tools/mpv/VERSION.txt`：

```
mpv 版本：<Step 1 的输出首行>
来源：<$URL>
SHA256（7z 压缩包）：<Step 3 的哈希>
打包日期：<今天日期>
```

- [ ] **Step 5: 配置打包资源**

在 `src-tauri/tauri.conf.json` 的 `bundle` 下加 `resources`：

```json
  "bundle": {
    "active": true,
    "targets": ["nsis"],
    "resources": ["../.tools/mpv/mpv.exe", "../.tools/mpv/mpv.com"]
  },
```

> 注意：`resources` 里的路径相对于 `src-tauri/`。mpv.exe 有 100MB+，安装包会变大，这是绿色版方案的已知代价。

---

## Task 2: 收尾 mpv.rs（去掉探针日志、统一事件）

**Files:**
- Modify: `src-tauri/src/mpv.rs`

- [ ] **Step 1: 删掉探针调试日志**

- 删除 `fn log`、`static SENT`、`static RECEIVED`、`const LOG_LIMIT`
- 删除 `command()` 里的 `log(&format!("发送#{id}…"))`
- 删除 `ipc_loop` 里的心跳、`首次 Peek`、`首次 read`、`收到#N` 日志
- `available_bytes` 里的 `PeekNamedPipe` 失败日志保留（这是唯一有价值的诊断），但改为失败即返回，不重复刷

- [ ] **Step 2: 事件统一成一个名字**

把 `handle_line` 改为转发所有 mpv 事件，让 `player.rs` 自己挑：

```rust
fn handle_line(line: &str, app: &AppHandle) {
    let Ok(value) = serde_json::from_str::<Value>(line) else { return };
    let _ = app.emit("mpv-event", value);
}
```

- [ ] **Step 3: 去掉探针专用的启动参数**

`start()` 里的 `.args([...])` 保留探针验证过的那一组（`--wid`、`--idle=yes`、`--no-terminal`、`--config=no`、`--no-osc`、`--no-input-default-bindings`、`--keep-open=yes`、`--vo=gpu`、`--hwdec=auto`、`--input-ipc-server`），额外补两条：`--save-position-on-quit=no`（我们自己管续播，别让 mpv 写它的状态文件）、`--force-window=no`。

- [ ] **Step 4: mpv 可执行文件路径解析**

把 `mpv_path()` 改为按顺序找：

```rust
fn mpv_path(app: &AppHandle) -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("VIDEOMAG_MPV") {
        return Ok(PathBuf::from(p));
    }
    // 打包后的资源目录
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("mpv").join("mpv.exe");
        if bundled.is_file() {
            return Ok(bundled);
        }
    }
    // 开发期：项目内 .tools
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.tools/mpv/mpv.exe");
    if dev.is_file() {
        return Ok(dev);
    }
    Err("找不到 mpv.exe（应随应用打包在 mpv/ 目录下）".into())
}
```

`start()` 签名相应改为 `start(&self, app: &AppHandle, window: &WebviewWindow)` 内部调用 `mpv_path(app)`。

- [ ] **Step 5: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

---

## Task 3: 播放会话与打开视频

**Files:**
- Create: `src-tauri/src/player.rs`

- [ ] **Step 1: 写失败的测试（纯逻辑部分）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_only_forward_progress() {
        let mut a = Accumulator::new();
        for t in [0.0_f64, 0.25, 0.5, 0.75] {
            a.tick(&Tick { time_pos: t, paused: false, eof: false });
        }
        assert!((a.total - 0.75).abs() < 1e-6);
    }

    #[test]
    fn paused_does_not_accumulate() {
        let mut a = Accumulator::new();
        a.tick(&Tick { time_pos: 1.0, paused: true, eof: false });
        a.tick(&Tick { time_pos: 1.0, paused: true, eof: false });
        assert_eq!(a.total, 0.0);
    }

    #[test]
    fn forward_seek_is_ignored() {
        let mut a = Accumulator::new();
        a.tick(&Tick { time_pos: 10.0, paused: false, eof: false });
        a.tick(&Tick { time_pos: 40.0, paused: false, eof: false });
        assert_eq!(a.total, 0.0);
    }

    #[test]
    fn backward_drag_is_ignored() {
        let mut a = Accumulator::new();
        a.tick(&Tick { time_pos: 30.0, paused: false, eof: false });
        a.tick(&Tick { time_pos: 5.0, paused: false, eof: false });
        assert_eq!(a.total, 0.0);
    }

    #[test]
    fn double_speed_counts_content_not_wallclock() {
        // 2 倍速：250ms 采样间隔对应 0.5s 内容
        let mut a = Accumulator::new();
        for t in [0.0_f64, 0.5, 1.0] {
            a.tick(&Tick { time_pos: t, paused: false, eof: false });
        }
        assert!((a.total - 1.0).abs() < 1e-6);
    }
}
```

- [ ] **Step 2: 运行确认失败**

Run: `cd src-tauri && cargo test player::`
Expected: 编译失败，`cannot find struct `Accumulator``

- [ ] **Step 3: 实现 Accumulator 与 Session**

```rust
use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Tick {
    pub time_pos: f64,
    pub paused: bool,
    pub eof: bool,
}

/// 按「内容推进量」累加播放时长：只计入 0 < delta <= 1.0s 的推进。
pub struct Accumulator {
    last: Option<f64>,
    pub total: f64,
}

impl Accumulator {
    pub fn new() -> Self {
        Self { last: None, total: 0.0 }
    }

    pub fn tick(&mut self, t: &Tick) {
        if let Some(last) = self.last {
            if !t.paused && !t.eof {
                let delta = t.time_pos - last;
                if delta > 0.0 && delta <= 1.0 {
                    self.total += delta;
                }
            }
        }
        self.last = Some(t.time_pos);
    }
}

pub struct Session {
    pub video_id: i64,
    pub path: String,
    pub log_id: i64,
    pub start_pos: f64,
    pub acc: Accumulator,
    pub last_pos: f64,
    pub last_save: Instant,
    pub last_flush: Instant,
}
```

- [ ] **Step 4: 运行确认通过**

Run: `cd src-tauri && cargo test player::`
Expected: 5 个测试 PASS

---

## Task 4: 打开视频（写日志、计数、回填时长、断点续播）

**Files:**
- Modify: `src-tauri/src/player.rs`

- [ ] **Step 1: 实现 Player 结构与 open**

```rust
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::db;
use crate::mpv::Mpv;

pub struct Player {
    pub mpv: Mpv,
    pub session: Mutex<Option<Session>>,
}

#[derive(Serialize)]
pub struct PlayState {
    pub video_id: i64,
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
}

fn project_id(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT id FROM projects LIMIT 1", [], |r| r.get(0))
}

/// 打开一个视频：写日志、累加打开次数、回填时长、按续播位置跳转。
pub fn open(
    app: &AppHandle,
    player: &Player,
    conn: &Connection,
    video_id: i64,
) -> Result<(), String> {
    let (path, resume, duration): (String, f64, Option<f64>) = conn
        .query_row(
            "SELECT path, resume_pos_sec, duration_sec FROM videos WHERE id = ?1",
            params![video_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;

    let pid = project_id(conn).map_err(|e| e.to_string())?;
    let now = db::now_ms();

    conn.execute(
        "UPDATE videos SET open_count = open_count + 1, last_opened_at = ?1 WHERE id = ?2",
        params![now, video_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO play_logs (video_id, opened_at, start_pos_sec) VALUES (?1, ?2, ?3)",
        params![video_id, now, resume],
    )
    .map_err(|e| e.to_string())?;
    let log_id = conn.last_insert_rowid();

    let mut args = vec![format!("--video-id={video_id}")];
    if resume > 1.0 {
        args.push(format!("start={resume}"));
    }
    args.push("replace".to_string());
    args.push(path.clone());
    player.mpv.command(serde_json::json!(["loadfile", args[3..].join(" ")])).ok();

    // 上面的拼参数写法不稳妥，改成显式构造：
    let mut cmd = serde_json::json!(["loadfile", path, "replace"]);
    if resume > 1.0 {
        cmd = serde_json::json!(["loadfile", path, "replace", format!("start={resume}")]);
    }
    player
        .mpv
        .command(cmd)
        .map_err(|e| format!("mpv 加载失败：{e}"))?;

    // 回填时长（若为空）
    if duration.is_none() {
        if let Ok(d) = player.mpv.query_duration() {
            if d > 0.0 {
                conn.execute(
                    "UPDATE videos SET duration_sec = ?1 WHERE id = ?2",
                    params![d, video_id],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }

    *player.session.lock().unwrap() = Some(Session {
        video_id,
        path,
        log_id,
        start_pos: resume,
        acc: Accumulator::new(),
        last_pos: 0.0,
        last_save: Instant::now(),
        last_flush: Instant::now(),
    });

    let _ = pid;
    Ok(())
}
```

> 上面 `args` 那段是多余的中间产物，实现时**只保留 `cmd` 那段**，把 `args` 相关行删掉。

- [ ] **Step 2: 给 Mpv 加 query_duration**

在 `mpv.rs` 的 `impl Mpv` 里加：

```rust
    /// 主动查询一次时长。用 observe_property 的回复拿不到（回复里没有 data），
    /// 所以用 get_property 并等回复。
    pub fn query_duration(&self) -> Result<f64, String> {
        self.command(json!(["get_property", "duration"]))?;
        // 由调用方在事件里取；这里给一个简单实现：返回 0 表示拿不到
        Ok(0.0)
    }
```

> 更稳妥的做法：让 `player.rs` 从 `mpv-event` 的 `duration` 属性变化里取时长。**采用后者**：删掉上面的 `query_duration`，在采样循环里把 mpv 报的 `duration` 写回数据库（Task 5 里做）。这样不依赖请求-响应配对。

- [ ] **Step 3: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

---

## Task 5: 采样循环（时长累算、时长回填、进度事件）

**Files:**
- Modify: `src-tauri/src/player.rs`

- [ ] **Step 1: 加一个共享的实时状态**

```rust
pub struct LiveState {
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub eof: bool,
}

// 在 Player 里加字段
pub struct Player {
    pub mpv: Mpv,
    pub session: Mutex<Option<Session>>,
    pub live: Mutex<LiveState>,
}
```

- [ ] **Step 2: 写采样循环**

```rust
/// 每 250ms 采一次样：累加时长、回填时长、发进度事件。
pub fn spawn_sampler(app: AppHandle, player: std::sync::Arc<Player>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(250));

        let live = { player.live.lock().unwrap().clone() };
        let mut session_guard = player.session.lock().unwrap();
        let Some(mut sess) = session_guard.as_mut() else {
            continue;
        };

        sess.acc.tick(&Tick {
            time_pos: live.time_pos,
            paused: live.paused,
            eof: live.eof,
        });
        sess.last_pos = live.time_pos;

        // 每 10 秒落一次库，防止崩溃丢数据
        if sess.last_flush.elapsed().as_secs() >= 10 {
            let conn = match open_conn(&app) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let _ = conn.execute(
                "UPDATE play_logs SET play_sec = ?1, end_pos_sec = ?2 WHERE id = ?3",
                params![sess.acc.total, sess.last_pos, sess.log_id],
            );
            let _ = conn.execute(
                "UPDATE videos SET total_play_sec = total_play_sec + 0 WHERE id = ?1",
                params![sess.video_id],
            );
            sess.last_flush = Instant::now();
            // 把累计值写回 videos（用本次会话增量）
            let _ = conn.execute(
                "UPDATE videos SET total_play_sec = total_play_sec + ?1 WHERE id = ?2",
                params![sess.acc.total - sess.flushed, sess.video_id],
            );
            sess.flushed = sess.acc.total;
        }

        // 首次拿到时长就回填
        if live.duration > 0.0 {
            if let Ok(conn) = open_conn(&app) {
                let _: Option<f64> = conn
                    .query_row(
                        "SELECT duration_sec FROM videos WHERE id = ?1",
                        params![sess.video_id],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten();
                let current: Option<f64> = conn
                    .query_row(
                        "SELECT duration_sec FROM videos WHERE id = ?1",
                        params![sess.video_id],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten();
                if current.is_none() {
                    let _ = conn.execute(
                        "UPDATE videos SET duration_sec = ?1 WHERE id = ?2",
                        params![live.duration, sess.video_id],
                    );
                }
            }
        }

        let _ = app.emit(
            "player-progress",
            PlayState {
                video_id: sess.video_id,
                time_pos: live.time_pos,
                duration: live.duration,
                paused: live.paused,
            },
        );
    });
}
```

- [ ] **Step 3: 加 `flushed` 字段**

`Session` 里加 `pub flushed: f64`，初始 0.0；用来记录「已经写进 total_play_sec 的累计量」，避免重复累加。

- [ ] **Step 4: 加 open_conn 辅助**

```rust
fn open_conn(app: &AppHandle) -> Result<Connection, String> {
    let root = app
        .state::<crate::AppState>()
        .root
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "尚未打开项目".to_string())?;
    db::open_project_db(crate::project_db_path(&root)).map_err(|e| e.to_string())
}
```

需要把 `lib.rs` 里的 `project_db_path` 改成 `pub`。

- [ ] **Step 5: 编译 + 测试**

Run: `cd src-tauri && cargo check && cargo test`
Expected: `Finished`，5 个测试 PASS

---

## Task 6: 断点续播与结算

**Files:**
- Modify: `src-tauri/src/player.rs`

- [ ] **Step 1: 加保存与结算函数**

```rust
/// 保存续播位置（每 5 秒、暂停时、关闭时调用）
pub fn save_resume(app: &AppHandle, player: &Player) {
    let (video_id, pos) = {
        let guard = player.session.lock().unwrap();
        match guard.as_ref() {
            Some(s) => (s.video_id, s.last_pos),
            None => return,
        }
    };
    if let Ok(conn) = open_conn(app) {
        let _ = conn.execute(
            "UPDATE videos SET resume_pos_sec = ?1 WHERE id = ?2",
            params![pos, video_id],
        );
    }
}

/// 结算当前日志：写 closed_at / play_sec / end_pos_sec，并把增量累加到 total_play_sec
pub fn settle(app: &AppHandle, player: &Player) {
    let mut guard = player.session.lock().unwrap();
    let Some(sess) = guard.as_mut() else { return };
    let conn = match open_conn(app) {
        Ok(c) => c,
        Err(_) => return,
    };
    let now = db::now_ms();
    let _ = conn.execute(
        "UPDATE play_logs SET closed_at = ?1, play_sec = ?2, end_pos_sec = ?3 WHERE id = ?4",
        params![now, sess.acc.total, sess.last_pos, sess.log_id],
    );
    let _ = conn.execute(
        "UPDATE videos SET total_play_sec = total_play_sec + ?1 WHERE id = ?2",
        params![sess.acc.total - sess.flushed, sess.video_id],
    );
    sess.flushed = sess.acc.total;
    let _ = conn.execute(
        "UPDATE videos SET resume_pos_sec = ?1 WHERE id = ?2",
        params![sess.last_pos, sess.video_id],
    );
}
```

- [ ] **Step 2: 采样循环里加「每 5 秒保存续播位置」**

在 Task 5 的循环里加：

```rust
        if sess.last_save.elapsed().as_secs() >= 5 {
            if let Ok(conn) = open_conn(&app) {
                let _ = conn.execute(
                    "UPDATE videos SET resume_pos_sec = ?1 WHERE id = ?2",
                    params![sess.last_pos, sess.video_id],
                );
            }
            sess.last_save = Instant::now();
        }
```

- [ ] **Step 3: 收到 eof-reached 时清零续播位置**

在 `player.rs` 加一个事件处理入口，由 `lib.rs` 转发：

```rust
pub fn on_mpv_event(app: &AppHandle, player: &Player, value: &serde_json::Value) {
    let Some(event) = value.get("event").and_then(|v| v.as_str()) else { return };

    if event == "property-change" {
        let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let data = value.get("data").cloned().unwrap_or(serde_json::Value::Null);
        let mut live = player.live.lock().unwrap();
        match name {
            "time-pos" => {
                if let Some(n) = data.as_f64() {
                    live.time_pos = n;
                }
            }
            "duration" => {
                if let Some(n) = data.as_f64() {
                    live.duration = n;
                }
            }
            "pause" => {
                if let Some(b) = data.as_bool() {
                    live.paused = b;
                }
            }
            "eof-reached" => {
                if let Some(b) = data.as_bool() {
                    live.eof = b;
                    if b {
                        if let Ok(conn) = open_conn(app) {
                            let vid = player.session.lock().unwrap().as_ref().map(|s| s.video_id);
                            if let Some(vid) = vid {
                                let _ = conn.execute(
                                    "UPDATE videos SET resume_pos_sec = 0 WHERE id = ?1",
                                    params![vid],
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        return;
    }

    if event == "end-file" {
        let reason = value.get("reason").and_then(|v| v.as_str()).unwrap_or("");
        if reason == "error" {
            // 文件损坏或编码不支持：结算并记 0 时长
            settle(app, player);
            *player.session.lock().unwrap() = None;
            let _ = app.emit("player-error", serde_json::json!({ "reason": reason }));
        }
    }

    if event == "idle" {
        // 没有可播内容了，收尾
        settle(app, player);
        *player.session.lock().unwrap() = None;
    }
}
```

- [ ] **Step 4: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

---

## Task 7: 暂停 / 切换 / 关闭 / 退出

**Files:**
- Modify: `src-tauri/src/player.rs`

- [ ] **Step 1: 加控制函数**

```rust
pub fn pause(player: &Player, paused: bool) {
    let _ = player.mpv.command(serde_json::json!(["set_property", "pause", paused]));
}

pub fn seek(player: &Player, seconds: f64) {
    let _ = player
        .mpv
        .command(serde_json::json!(["seek", seconds, "absolute"]));
}

pub fn speed(player: &Player, s: f64) {
    let _ = player
        .mpv
        .command(serde_json::json!(["set_property", "speed", s]));
}

/// 切到下一个视频前先结算当前日志
pub fn close_video(app: &AppHandle, player: &Player) {
    settle(app, player);
    let _ = player.mpv.command(serde_json::json!(["stop"]));
    *player.session.lock().unwrap() = None;
    let _ = player.mpv.command(serde_json::json!(["set_property", "pause", true]));
}
```

- [ ] **Step 2: 编译确认**

Run: `cd src-tauri && cargo check`
Expected: `Finished`，无 error

---

## Task 8: 命令接入与播放日志查询

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Modify: `src-tauri/src/model.rs`（加 `PlayLogRow`）

- [ ] **Step 1: 加 PlayLogRow**

```rust
#[derive(Debug, Clone, Serialize)]
pub struct PlayLogRow {
    pub id: i64,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
    pub play_sec: f64,
    pub start_pos_sec: f64,
    pub end_pos_sec: f64,
}
```

- [ ] **Step 2: lib.rs 装配**

顶部加：

```rust
mod player;
use player::Player;
use std::sync::Arc;
```

`run()` 里：

```rust
    let player = Arc::new(Player {
        mpv: Mpv::default(),
        session: Mutex::new(None),
        live: Mutex::new(player::LiveState {
            time_pos: 0.0,
            duration: 0.0,
            paused: true,
            eof: false,
        }),
    });

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .manage(player.clone())
        .invoke_handler(tauri::generate_handler![
            // ……前面所有命令……
            player_open,
            player_pause,
            player_seek,
            player_speed,
            player_close,
            player_set_rect,
            player_set_visible,
            player_state,
            player_logs
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    player::spawn_sampler(app.handle().clone(), player.clone());

    app.run(move |app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            player::close_video(app_handle, &player);
            player.mpv.stop();
        }
    });
```

- [ ] **Step 3: 加命令函数**

```rust
#[tauri::command(async)]
fn player_open(app: tauri::AppHandle, player: State<'_, Arc<Player>>, state: State<'_, AppState>, video_id: i64) -> Result<(), String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;

    // 切换视频：先结算上一个
    player::close_video(&app, &player);

    let window = app.get_webview_window("main").ok_or("找不到主窗口")?;
    player.mpv.start(&app, &window).map_err(|e| e.to_string())?;
    player::open(&app, &player, &conn, video_id)
}

#[tauri::command]
fn player_pause(player: State<'_, Arc<Player>>, paused: bool) -> Result<(), String> {
    player::pause(&player, paused);
    Ok(())
}

#[tauri::command]
fn player_seek(player: State<'_, Arc<Player>>, seconds: f64) -> Result<(), String> {
    player::seek(&player, seconds);
    Ok(())
}

#[tauri::command]
fn player_speed(player: State<'_, Arc<Player>>, speed: f64) -> Result<(), String> {
    player::speed(&player, speed);
    Ok(())
}

#[tauri::command(async)]
fn player_close(app: tauri::AppHandle, player: State<'_, Arc<Player>>) -> Result<(), String> {
    player::close_video(&app, &player);
    Ok(())
}

#[tauri::command]
fn player_set_rect(
    window: tauri::WebviewWindow,
    player: State<'_, Arc<Player>>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    player.mpv.set_rect(x, y, width, height, scale);
    Ok(())
}

#[tauri::command]
fn player_set_visible(player: State<'_, Arc<Player>>, visible: bool) -> Result<(), String> {
    player.mpv.set_visible(visible);
    Ok(())
}

#[derive(Serialize)]
struct PlayerState {
    video_id: Option<i64>,
    time_pos: f64,
    duration: f64,
    paused: bool,
}

#[tauri::command]
fn player_state(player: State<'_, Arc<Player>>) -> Result<PlayerState, String> {
    let live = player.live.lock().unwrap().clone();
    let vid = player.session.lock().unwrap().as_ref().map(|s| s.video_id);
    Ok(PlayerState {
        video_id: vid,
        time_pos: live.time_pos,
        duration: live.duration,
        paused: live.paused,
    })
}

#[tauri::command]
fn player_logs(state: State<'_, AppState>, video_id: i64) -> Result<Vec<PlayLogRow>, String> {
    let root = require_root(&state)?;
    let conn = db::open_project_db(project_db_path(&root)).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, opened_at, closed_at, play_sec, start_pos_sec, end_pos_sec
             FROM play_logs WHERE video_id = ?1 ORDER BY opened_at DESC LIMIT 200",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![video_id], |r| {
            Ok(PlayLogRow {
                id: r.get(0)?,
                opened_at: r.get(1)?,
                closed_at: r.get(2)?,
                play_sec: r.get(3)?,
                start_pos_sec: r.get(4)?,
                end_pos_sec: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}
```

- [ ] **Step 4: 把 mpv 事件转发给 player**

在 `run()` 的 `app.run` 闭包之前，加一个监听：

```rust
    app.handle().listen_any("mpv-event", |evt| {
        let value: serde_json::Value = evt.payload().parse().unwrap_or(serde_json::Value::Null);
        // 需要 player 与 app handle；用 tauri::Manager 取
    });
```

更简单的做法：在 `Mpv::start` 里把 `AppHandle` 存进 `Mpv`，`handle_line` 时直接调用一个注册好的回调。**采用更简单的方案**：在 `lib.rs` 里给 `mpv-event` 加监听，通过 `app_handle.state::<Arc<Player>>()` 拿 player：

```rust
    let handle = app.handle().clone();
    let player_for_events = player.clone();
    app.handle().listen("mpv-event", move |evt| {
        if let Ok(value) = evt.payload::<serde_json::Value>() {
            player::on_mpv_event(&handle, &player_for_events, &value);
        }
    });
```

> Tauri v2 的 `listen` 返回一个 `EventId`，需要保持存活；把它存进一个 `let _guard = ...` 即可（`_guard` 不能带下划线前缀，否则立即析构）。写成 `let _listener = app.handle().listen(...)`。

- [ ] **Step 5: 编译 + 全量测试**

Run: `cd src-tauri && cargo check && cargo test`
Expected: `Finished`，全部测试 PASS

---

## Task 9: 前端播放器面板

**Files:**
- Create: `src/components/PlayerPane.tsx`
- Modify: `src/pages/LibraryPage.tsx`
- Modify: `src/api.ts`

- [ ] **Step 1: api.ts 追加**

```ts
export interface PlayerState {
  videoId: number | null;
  timePos: number;
  duration: number;
  paused: boolean;
}

export interface PlayLogRow {
  id: number;
  opened_at: number;
  closed_at: number | null;
  play_sec: number;
  start_pos_sec: number;
  end_pos_sec: number;
}

export const api = {
  // ……已有方法……
  playerOpen: (videoId: number) => invoke<void>("player_open", { videoId }),
  playerPause: (paused: boolean) => invoke<void>("player_pause", { paused }),
  playerSeek: (seconds: number) => invoke<void>("player_seek", { seconds }),
  playerSpeed: (speed: number) => invoke<void>("player_speed", { speed }),
  playerClose: () => invoke<void>("player_close"),
  playerSetRect: (x: number, y: number, width: number, height: number) =>
    invoke<void>("player_set_rect", { x, y, width, height }),
  playerSetVisible: (visible: boolean) => invoke<void>("player_set_visible", { visible }),
  playerState: () => invoke<PlayerState>("player_state"),
  playerLogs: (videoId: number) => invoke<PlayLogRow[]>("player_logs", { videoId }),
};
```

- [ ] **Step 2: 写 PlayerPane.tsx**

```tsx
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, formatTime, type PlayerState } from "../api";

export default function PlayerPane({
  currentVideoId,
  onEnded,
}: {
  currentVideoId: number | null;
  onEnded: () => void;
}) {
  const holderRef = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<PlayerState>({
    videoId: null,
    timePos: 0,
    duration: 0,
    paused: true,
  });
  const [error, setError] = useState("");

  // 位置同步：占位 div 的屏幕矩形 -> mpv 宿主子窗口
  useEffect(() => {
    const report = () => {
      const el = holderRef.current;
      if (!el) return;
      const r = el.getBoundingClientRect();
      api.playerSetRect(r.left, r.top, r.width, r.height).catch(() => undefined);
    };
    report();
    const observer = new ResizeObserver(report);
    if (holderRef.current) observer.observe(holderRef.current);
    window.addEventListener("resize", report);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", report);
    };
  }, []);

  useEffect(() => {
    api.playerSetVisible(true).catch(() => undefined);
  }, []);

  // 事件
  useEffect(() => {
    const un1 = listen<PlayerState>("player-progress", (e) => setState(e.payload));
    const un2 = listen<{ reason?: string }>("player-error", (e) => {
      setError(e.payload.reason === "error" ? "无法播放该文件" : "");
      onEnded();
    });
    return () => {
      un1.then((f) => f());
      un2.then((f) => f());
    };
  }, [onEnded]);

  // 打开视频
  useEffect(() => {
    if (currentVideoId == null) return;
    setError("");
    api.playerOpen(currentVideoId).catch((e) => setError(String(e)));
  }, [currentVideoId]);

  const seek = (sec: number) => api.playerSeek(sec).catch(() => undefined);

  return (
    <div className="player">
      <div ref={holderRef} className="mpv-holder" />
      {error && <div className="player-error">{error}</div>}

      <div className="controls">
        <button onClick={() => api.playerPause(!state.paused)}>
          {state.paused ? "▶ 播放" : "⏸ 暂停"}
        </button>
        <button onClick={() => seek(state.timePos - 10)}>« 10s</button>
        <span className="time">
          {formatTime(state.timePos)} / {formatTime(state.duration)}
        </span>
        <button onClick={() => seek(state.timePos + 10)}>10s »</button>
        {[1, 1.5, 2].map((s) => (
          <button key={s} onClick={() => api.playerSpeed(s)}>
            {s}x
          </button>
        ))}
        {currentVideoId != null && (
          <button onClick={onEnded}>关闭</button>
        )}
      </div>
    </div>
  );
}
```

- [ ] **Step 3: 接进 LibraryPage**

把右栏占位换成 `<PlayerPane>`，并让 `VideoList` 的双击把视频 id 传上来：

```tsx
const [currentVideoId, setCurrentVideoId] = useState<number | null>(null);

// ……
<main className="col-list">
  <VideoList
    key={activeFolder ?? "all"}
    folderId={activeFolder}
    params={params}
    onPlay={setCurrentVideoId}
  />
</main>
<section className="col-player">
  <PlayerPane currentVideoId={currentVideoId} onEnded={() => setCurrentVideoId(null)} />
  <VideoDetail video={detail} onChanged={rescan} />
</section>
```

`VideoList` 里把 `onDoubleClick={() => setActive(v)}` 改成 `onDoubleClick={() => onPlay?.(v.id)}`，并加属性 `onPlay?: (id: number) => void`。

- [ ] **Step 4: 追加样式**

```css
.player { display: flex; flex-direction: column; height: 55%; min-height: 0; border-bottom: 1px solid #2a2a30; }
.mpv-holder { flex: 1; background: #000; min-height: 0; }
.player-error { padding: 6px 10px; color: #ff6b6b; font-size: 12px; }
.controls { display: flex; align-items: center; gap: 6px; padding: 6px 10px; background: #202027; }
.controls .time { font-variant-numeric: tabular-nums; color: #cfcfd6; font-size: 12px; }
.col-player { display: flex; flex-direction: column; min-height: 0; }
.col-player .detail { flex: 1; }
```

- [ ] **Step 5: 类型检查 + 手动验证**

Run: `npx tsc --noEmit`，然后 `npm run tauri dev`
操作：双击一个视频
Expected: 右侧出现画面并开始播放；控制条数字走动；暂停/快进/倍速有效；窗口缩放时画面对齐

---

## Task 10: 播放记录与统计展示

**Files:**
- Modify: `src/components/VideoDetail.tsx`

- [ ] **Step 1: 拉取并展示日志**

把 `VideoDetail.tsx` 里的 `logs` 状态与 `useEffect` 换成：

```tsx
const [logs, setLogs] = useState<PlayLogRow[]>([]);

useEffect(() => {
  if (!video) {
    setLogs([]);
    return;
  }
  api.playerLogs(video.id).then(setLogs).catch(() => setLogs([]));
}, [video?.id, tick]);
```

并把 `logs.length === 0 && <div className="muted">计划 3 接入</div>` 换成真实列表：

```tsx
<div className="logs">
  <div className="muted">播放记录（最近 {logs.length} 条）</div>
  {logs.length === 0 && <div className="muted">还没有播放记录</div>}
  {logs.map((l) => (
    <div key={l.id} className="log-row">
      <span>{new Date(l.opened_at).toLocaleString()}</span>
      <span>{formatTime(l.play_sec)}</span>
      <span className="muted">
        {formatTime(l.start_pos_sec)} → {formatTime(l.end_pos_sec)}
      </span>
    </div>
  ))}
</div>
```

- [ ] **Step 2: 样式**

```css
.log-row { display: grid; grid-template-columns: 1fr auto auto; gap: 8px; font-size: 12px; padding: 3px 0; border-bottom: 1px solid #232329; }
```

- [ ] **Step 3: 手动验证**

操作：播放一个视频约 30 秒 → 暂停 → 关掉 → 打开该视频详情
Expected: 播放记录里出现一条，时长约 30 秒；「累计观看」增加

---

## Task 11: 上一集 / 下一集

**Files:**
- Modify: `src/components/PlayerPane.tsx`
- Modify: `src/pages/LibraryPage.tsx`

- [ ] **Step 1: 由前端算相邻视频**

「上一集 / 下一集」定义为**当前列表里按当前排序的相邻视频**，所以前端算最简单。给 `PlayerPane` 加两个属性：

```tsx
prevVideoId: number | null;
nextVideoId: number | null;
onPlay: (id: number) => void;
```

控制条里加：

```tsx
<button disabled={prevVideoId == null} onClick={() => prevVideoId != null && onPlay(prevVideoId)}>
  ⏮ 上一集
</button>
<button disabled={nextVideoId == null} onClick={() => nextVideoId != null && onPlay(nextVideoId)}>
  下一集 ⏭
</button>
```

- [ ] **Step 2: LibraryPage 计算相邻**

```tsx
const currentListRef = useRef<VideoRow[]>([]);
const currentIndex = currentVideoId == null ? -1 : currentListRef.current.findIndex((v) => v.id === currentVideoId);

// VideoList 加 onLoaded={setList}，把当前结果集回传给父组件
const prevVideoId = currentIndex > 0 ? currentListRef.current[currentIndex - 1].id : null;
const nextVideoId =
  currentIndex >= 0 && currentIndex < currentListRef.current.length - 1
    ? currentListRef.current[currentIndex + 1].id
    : null;
```

传给 `<PlayerPane prevVideoId={prevVideoId} nextVideoId={nextVideoId} onPlay={setCurrentVideoId} />`。

- [ ] **Step 3: 跳过 missing 的相邻项**

计划 1 的 `list_videos` / `search` 已经只返回 `missing = 0` 的视频，所以结果集里天然没有 missing 项，无需额外跳过。

- [ ] **Step 4: 手动验证**

操作：在某个文件夹里双击第 2 个视频 → 点「下一集」
Expected: 切到第 3 个；在第 1 个时「上一集」禁用；在最后一个时「下一集」禁用

---

## Task 12: 错误处理

**Files:**
- Modify: `src-tauri/src/player.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: mpv 缺失或启动失败**

`Mpv::start` 已经会返回 `Err`。`player_open` 把它透传给前端，`PlayerPane` 显示 `player-error`。确认前端在 `currentVideoId != null` 但 `state.videoId == null` 时显示「播放器不可用，浏览与打标签不受影响」。

- [ ] **Step 2: 文件损坏或编码不支持**

`on_mpv_event` 里已处理 `end-file` 且 `reason == "error"`：结算日志（`play_sec` 会是已累计的部分）、清空会话、发 `player-error`。补一条测试级别的确认：

Run: 用 `mpv.exe --vo=null --ao=null "不存在的路径.mkv"` 观察是否出现 `end-file reason=error`
Expected: 出现

- [ ] **Step 3: 播放中文件被删或改名**

在 `on_mpv_event` 的 `end-file` 分支里，除了结算，再发一次 `scan-done` 之外的信号让前端刷新列表。做法：`player_close` 之后由前端调用 `rescan()`。在 `PlayerPane` 的 `player-error` 处理里加：

```tsx
const un2 = listen("player-error", () => {
  setError("无法播放该文件");
  onEnded();
  onChanged();   // 刷新列表与统计
});
```

- [ ] **Step 4: 退出时收尾**

`run()` 已经监听 `RunEvent::Exit`，调用 `player::close_video`（结算日志 + 存续播位置）再 `mpv.stop()`。确认这发生在窗口关闭时。

- [ ] **Step 5: 编译 + 全量测试**

Run: `cd src-tauri && cargo check && cargo test`
Expected: `Finished`，全部测试 PASS

---

## Task 13: 计划 3 手动验收（对应设计文档的 7 条清单）

- [ ] **逐条操作并记录结果**

1. 启动 → 选根文件夹 → 扫描完成，目录树和视频数正确
2. 在资源管理器里改一个视频的文件名 → 重新扫描 → 标签和播放记录仍在（计划 1、2 已保证，这里复验）
3. 搜文件夹名 → 该文件夹及其下所有视频都出现（计划 2 已保证）
4. 点一个标签 → 跨文件夹列出所有带该标签的视频（计划 2 已保证）
5. 批量选中十几个视频 → 一次性打标签（计划 2 已保证）
6. **播放一个视频 30 秒后暂停再关闭** → 详情的播放记录里有一条，时长约 30 秒；「累计观看」约 30 秒
7. **关掉软件再打开同一个项目** → 该视频的续播位置和累计时长还在；再次打开时从断点继续
8. 用 2 倍速看 10 分钟 → 累计观看约 20 分钟
9. 拖动进度条跳过 10 分钟 → 累计观看不增加
10. 暂停 1 分钟 → 累计观看不增加
11. 播到文件结尾 → 续播位置清零；再打开从头开始
12. 关闭窗口 → 任务管理器里 `mpv.exe` 随之退出，不残留
13. 播放一个损坏/不存在的文件 → 提示「无法播放」，播放记录里留下 0 时长的一条，列表自动刷新

- [ ] **全部通过后**，三个阶段计划全部完成，软件进入可日常使用状态

---

## 全部完成后的收尾（可选，需与用户确认）

- 固定 mpv 版本后重新跑一遍验收（不同 mpv 版本行为可能有差异）
- 用 `npm run tauri build` 出正式安装包，确认安装后 mpv 随包可用
- 数据库升级路径：`user_version` 从 1 起，后续改版本时按 `db.rs` 的 `open_with` 加迁移分支
