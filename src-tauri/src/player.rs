use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::db;
use crate::mpv::Mpv;

#[derive(Debug, Clone, Copy)]
pub struct Tick {
    pub time_pos: f64,
    pub paused: bool,
    pub eof: bool,
}

/// 按「内容推进量」累加播放时长：只计入 0 < delta <= 1.0s 的推进。
/// delta > 1.0 判定为拖动跳变，delta < 0 判定为往回拖，都不计。
pub struct Accumulator {
    last: Option<f64>,
    pub total: f64,
}

impl Accumulator {
    pub fn new() -> Self {
        Self {
            last: None,
            total: 0.0,
        }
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
    pub acc: Accumulator,
    pub last_pos: f64,
    /// 上次把累算量写进 play_logs / total_play_sec 的时刻（10s 一次）。
    pub last_flush: Instant,
    /// 上次写 videos.resume_pos_sec 的时刻（5s 一次）。
    pub last_resume: Instant,
    /// 已经写进 videos.total_play_sec 的累计量，避免重复累加。
    pub flushed: f64,
    /// 本次会话是否已自然播完（eof-reached）。
    /// 播完后 resume_pos_sec 应保持 0，结算时不能再写成最后位置。
    pub finished: bool,
    /// 时长是否已回填过。回填一次之后不再开库查询。
    pub duration_backfilled: bool,
    /// 采样循环最近一次看到的时长，用于判断 `live.duration` 是否真的变化了。
    pub duration_seen: f64,
}

#[derive(Debug, Default, Clone)]
pub struct LiveState {
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub eof: bool,
    pub speed: f64,
}

#[derive(Default)]
pub struct Player {
    pub mpv: Mpv,
    pub session: Mutex<Option<Session>>,
    pub live: Mutex<LiveState>,
    /// 最近一次 `stop` 针对的是哪个会话（log_id）。
    ///
    /// mpv 的 `idle` 事件是**异步**的：`stop` 之后发出的通知，可能在我们已经
    /// 打开下一个视频之后才到。不记着这一点，迟到的 idle 会把新会话清掉——
    /// 表现为进度条卡在 0 不动、播放/倍速/切集都像失灵（其实 mpv 还在播）。
    pub stopping_log: Mutex<Option<i64>>,
}

/// 迟到的 idle 通知是否该收尾当前会话：只有「当前会话正是那次 stop 针对的会话」才行。
fn idle_ends_session(session_log: Option<i64>, stopping_log: Option<i64>) -> bool {
    matches!((session_log, stopping_log), (Some(s), Some(l)) if s == l)
}

/// `player-progress` 事件的 payload。
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    #[serde(rename = "videoId")]
    pub video_id: i64,
    #[serde(rename = "timePos")]
    pub time_pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub speed: f64,
    /// 正在播放的文件名：独立窗口没有列表可查，控制条要自己显示。
    pub name: String,
    /// 画面当前在独立播放窗口里，还是嵌在主窗口里。
    ///
    /// 跟着进度事件一起广播，是为了让两个窗口不需要额外同步机制：
    /// 谁收到事件都知道现在该不该画自己那块占位矩形。
    pub detached: bool,
}

/// 采样间隔：250ms。
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
/// 落库间隔：10s，防止进程崩溃丢掉未落盘的累算时长。
const FLUSH_INTERVAL: Duration = Duration::from_secs(10);
/// 续播位置落库间隔：5s。
const RESUME_INTERVAL: Duration = Duration::from_secs(5);

/// 按当前打开的项目现开库连接（与 lib.rs 里各命令的做法一致：不长期持有 Connection）。
pub fn conn(app: &AppHandle) -> Result<Connection, String> {
    let root = app
        .state::<crate::AppState>()
        .root
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "尚未打开项目".to_string())?;
    db::open_project_db(crate::project_db_path(&root)).map_err(|e| e.to_string())
}

/// 构造 `loadfile` 指令。
///
/// mpv 的签名是 `loadfile <url> [<flags> [<index> [<options>]]]`：第 4 个参数是
/// index，不是 options。带 `start=` 时必须补上 index（用 `-1` 表示「不指定」），
/// 否则 mpv 会报 `invalid parameter` 并且根本不加载文件。
fn loadfile_cmd(path: &str, resume: f64) -> Value {
    if resume > 1.0 {
        json!(["loadfile", path, "replace", "-1", format!("start={resume}")])
    } else {
        json!(["loadfile", path, "replace"])
    }
}

/// 从完整路径取出显示用的文件名（独立窗口没有列表可查，控制条要自己显示它）。
pub fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_string()
}

/// 复位实时播放状态，避免切文件后旧会话的 time_pos / duration / eof 污染新会话。
fn reset_live(player: &Player) {
    let mut live = player.live.lock().unwrap();
    live.time_pos = 0.0;
    live.duration = 0.0;
    live.eof = false;
    live.speed = 1.0;
}

/// 本次要写入的续播位置：已自然播完则清零，否则用最后采样位置。
fn resume_target(sess: &Session) -> f64 {
    if sess.finished {
        0.0
    } else {
        sess.last_pos
    }
}

/// 打开一个视频：累加打开次数、写一条播放日志、让 mpv 按续播位置加载文件。
pub fn open(
    app: &AppHandle,
    player: &Player,
    conn: &Connection,
    video_id: i64,
) -> Result<(), String> {
    let (path, resume, _duration): (String, f64, Option<f64>) = conn
        .query_row(
            "SELECT path, resume_pos_sec, duration_sec FROM videos WHERE id = ?1",
            params![video_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;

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

    player
        .mpv
        .command(loadfile_cmd(&path, resume))
        .map_err(|e| format!("mpv 加载失败：{e}"))?;

    let now = Instant::now();
    *player.session.lock().unwrap() = Some(Session {
        video_id,
        path,
        log_id,
        acc: Accumulator::new(),
        last_pos: resume,
        last_flush: now,
        last_resume: now,
        flushed: 0.0,
        finished: false,
        duration_backfilled: false,
        duration_seen: 0.0,
    });
    reset_live(player);

    // 新会话已就位，旧 stop 的 idle 通知不能再碰它。
    *player.stopping_log.lock().unwrap() = None;
    let _ = app;
    Ok(())
}

/// 每 250ms 采一次样：累加内容推进量、按 10s 落库、回填时长、发进度事件。
///
/// 注意：落库与回填都需要开库，因此拿到 session 锁后要尽快做完纯内存计算，
/// 开库失败只跳过本轮，不阻塞循环。
pub fn spawn_sampler(app: AppHandle, player: std::sync::Arc<Player>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(SAMPLE_INTERVAL);

        let live = { player.live.lock().unwrap().clone() };

        // 纯内存部分：推进量累加 + 记录最后位置。
        let (video_id, name, should_flush, should_resume, should_backfill) = {
            let mut guard = player.session.lock().unwrap();
            let Some(sess) = guard.as_mut() else {
                continue;
            };
            sess.acc.tick(&Tick {
                time_pos: live.time_pos,
                paused: live.paused,
                eof: live.eof,
            });
            sess.last_pos = live.time_pos;
            let flush = sess.last_flush.elapsed() >= FLUSH_INTERVAL;
            let resume = sess.last_resume.elapsed() >= RESUME_INTERVAL;
            // 时长回填：没回填过、且这次采样拿到的时长与上次不同才查库。
            let backfill = live.duration > 0.0
                && !sess.duration_backfilled
                && sess.duration_seen != live.duration;
            sess.duration_seen = live.duration;
            if flush {
                sess.last_flush = Instant::now();
            }
            if resume {
                sess.last_resume = Instant::now();
            }
            (
                sess.video_id,
                file_name_of(&sess.path),
                flush,
                resume,
                backfill,
            )
        };

        // 落库：先写 play_logs，再按「本次会话累计 - 已写入」的增量补 videos。
        if should_flush {
            if let Ok(c) = conn(&app) {
                flush_session(&c, &player);
            }
        }

        // 续播位置每 5s 存一次（崩溃后最多回退 5s）。
        if should_resume {
            save_resume(&app, &player);
        }

        // 时长回填：只在时长真的变化时查一次库，回填成功后本会话不再查。
        if should_backfill {
            backfill_duration(&app, &player, live.duration);
        }

        // live 里混进 NaN/Infinity 时 serde_json 序列化会失败，事件就发不出去
        // （前端表现为进度条彻底不动）。兜底成 0 并打一次日志，别静默丢事件。
        let finite = |v: f64| {
            if v.is_finite() {
                v
            } else {
                static BAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !BAD.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    log::warn!("采样拿到非有限值 {v}，已按 0 处理");
                }
                0.0
            }
        };
        let progress = Progress {
            video_id,
            name,
            time_pos: finite(live.time_pos),
            duration: finite(live.duration),
            paused: live.paused,
            speed: finite(live.speed),
            detached: player.mpv.is_detached(),
        };
        if let Err(e) = app.emit("player-progress", progress) {
            log::warn!("发 player-progress 失败：{e}");
        }
    });
}

/// 把当前 session 的累算量落进 play_logs / videos，并推进 `flushed`。
/// 增量口径：`acc.total - flushed`，因此反复调用不会重复累加。
fn flush_session(c: &Connection, player: &Player) {
    let mut guard = player.session.lock().unwrap();
    let Some(sess) = guard.as_mut() else {
        return;
    };
    let _ = c.execute(
        "UPDATE play_logs SET play_sec = ?1, end_pos_sec = ?2 WHERE id = ?3",
        params![sess.acc.total, sess.last_pos, sess.log_id],
    );
    let _ = c.execute(
        "UPDATE videos SET total_play_sec = total_play_sec + ?1 WHERE id = ?2",
        params![sess.acc.total - sess.flushed, sess.video_id],
    );
    sess.flushed = sess.acc.total;
}

/// 把 session 的最后位置写进 videos.resume_pos_sec。没有 session 时不动库。
pub fn save_resume(app: &AppHandle, player: &Player) {
    let (video_id, pos) = {
        let mut guard = player.session.lock().unwrap();
        match guard.as_mut() {
            Some(sess) => {
                sess.last_resume = Instant::now();
                (sess.video_id, resume_target(sess))
            }
            None => return,
        }
    };
    if let Ok(c) = conn(app) {
        write_resume(&c, video_id, pos);
    }
}

/// 续播位置写库本体（`save_resume` 与单测共用）。
fn write_resume(c: &Connection, video_id: i64, pos: f64) {
    let _ = c.execute(
        "UPDATE videos SET resume_pos_sec = ?1 WHERE id = ?2",
        params![pos, video_id],
    );
}

/// 时长回填：duration 已知且库里还是 NULL 时写一次。回填过（或库里已有值）后
/// 把 `duration_backfilled` 置真，本会话不再查库。
fn backfill_duration(app: &AppHandle, player: &Player, duration: f64) {
    let mut guard = player.session.lock().unwrap();
    let Some(sess) = guard.as_mut() else {
        return;
    };
    if sess.duration_backfilled {
        return;
    }
    let Ok(c) = conn(app) else { return };
    let existing: Option<Option<f64>> = c
        .query_row(
            "SELECT duration_sec FROM videos WHERE id = ?1",
            params![sess.video_id],
            |r| r.get(0),
        )
        .ok();
    match existing {
        Some(None) => {
            let _ = c.execute(
                "UPDATE videos SET duration_sec = ?1 WHERE id = ?2",
                params![duration, sess.video_id],
            );
            sess.duration_backfilled = true;
        }
        Some(Some(_)) => {
            // 库里已经有值，不需要再回填，之后也不再查。
            sess.duration_backfilled = true;
        }
        None => {}
    }
}

/// 结算当前会话：写 closed_at / play_sec / end_pos_sec，补 total_play_sec 增量，存续播位置。
///
/// **不清空 session**：是否结束会话由调用方决定，避免同一个会话被结算两次。
/// 因为增量按 `acc.total - flushed` 计算，重复调用第二次时差值为 0，
/// total_play_sec 不会被重复累加（但 play_logs 会被再写一次相同值，幂等）。
pub fn settle(app: &AppHandle, player: &Player) {
    let mut guard = player.session.lock().unwrap();
    let Some(sess) = guard.as_mut() else {
        return;
    };
    let c = match conn(app) {
        Ok(c) => c,
        Err(_) => return,
    };
    settle_conn(&c, sess, db::now_ms());
}

/// 结算的库操作本体：写 closed_at / play_sec / end_pos_sec，补 total_play_sec 增量，
/// 存续播位置，并推进 `flushed`。`settle` 与单测共用，避免逻辑分叉。
///
/// 续播位置：已自然播完（finished）时写 0，否则写最后采样位置。
fn settle_conn(c: &Connection, sess: &mut Session, now_ms: i64) {
    let _ = c.execute(
        "UPDATE play_logs SET closed_at = ?1, play_sec = ?2, end_pos_sec = ?3 WHERE id = ?4",
        params![now_ms, sess.acc.total, sess.last_pos, sess.log_id],
    );
    let _ = c.execute(
        "UPDATE videos SET total_play_sec = total_play_sec + ?1 WHERE id = ?2",
        params![sess.acc.total - sess.flushed, sess.video_id],
    );
    sess.flushed = sess.acc.total;
    // 播完就清零（与 eof-reached 时的清零保持一致），否则以最后采样到的位置为准。
    let resume = if sess.finished { 0.0 } else { sess.last_pos };
    let _ = c.execute(
        "UPDATE videos SET resume_pos_sec = ?1 WHERE id = ?2",
        params![resume, sess.video_id],
    );
}

/// 处理 mpv 转发过来的事件（`mpv-event` 的 payload）。
pub fn on_mpv_event(app: &AppHandle, player: &Player, value: &Value) {
    let Some(event) = value.get("event").and_then(|v| v.as_str()) else {
        return;
    };

    match event {
        "property-change" => {
            let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let data = value.get("data").cloned().unwrap_or(Value::Null);
            match name {
                "time-pos" => {
                    if let Some(n) = data.as_f64() {
                        player.live.lock().unwrap().time_pos = n;
                    }
                }
                "duration" => {
                    if let Some(n) = data.as_f64() {
                        player.live.lock().unwrap().duration = n;
                    }
                }
                "pause" => {
                    if let Some(b) = data.as_bool() {
                        player.live.lock().unwrap().paused = b;
                    }
                }
                "speed" => {
                    if let Some(n) = data.as_f64() {
                        player.live.lock().unwrap().speed = n;
                    }
                }
                "eof-reached" => {
                    if let Some(b) = data.as_bool() {
                        player.live.lock().unwrap().eof = b;
                        if b {
                            // 看完了：标记 finished（结算时 resume 写 0），并立刻把
                            // resume_pos_sec 清零，这样即使结算失败也不会残留旧位置。
                            let video_id =
                                match player.session.lock().unwrap().as_mut() {
                                    Some(sess) => {
                                        sess.finished = true;
                                        Some(sess.video_id)
                                    }
                                    None => None,
                                };
                            if let Some(video_id) = video_id {
                                if let Ok(c) = conn(app) {
                                    let _ = c.execute(
                                        "UPDATE videos SET resume_pos_sec = 0 WHERE id = ?1",
                                        params![video_id],
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        "end-file" => {
            let reason = value.get("reason").and_then(|v| v.as_str()).unwrap_or("");
            if reason == "error" {
                // 文件损坏 / 编码不支持：结算（通常几乎没时长）后收尾并上报。
                settle(app, player);
                *player.session.lock().unwrap() = None;
                let _ = app.emit("player-error", json!({ "reason": reason }));
            }
        }
        // mpv 没有可播内容了（idle=yes 下的收尾），收尾当前会话。
        // 但先确认这个 idle 通知属于当前会话：stop 之后才发出的通知可能迟到，
        // 那时我们已经开了新视频，不能把它当成「当前视频没了」。
        "idle" => {
            let same = {
                let stopping = *player.stopping_log.lock().unwrap();
                let current = player.session.lock().unwrap().as_ref().map(|s| s.log_id);
                idle_ends_session(current, stopping)
            };
            if same {
                settle(app, player);
                *player.session.lock().unwrap() = None;
            }
        }
        // 开始加载新文件：清掉上一个文件留下的实时状态，避免旧值污染新会话。
        "start-file" => reset_live(player),
        _ => {}
    }
}

/// 暂停 / 恢复播放。
///
/// 暂停时除了通知 mpv，还要：
/// - 保存续播位置（`resume_pos_sec`）；
/// - 把已累加的时长增量落库（`play_logs.play_sec` 与 `videos.total_play_sec`）。
///
/// 但**不写 `closed_at`、不清空 session**：暂停不是结束，一次观看仍只能有一条
/// 播放记录（见设计文档验收清单第 6 条）。恢复播放时不需要额外收尾。
pub fn pause(app: &AppHandle, player: &Player, paused: bool) {
    let _ = player.mpv.command(json!(["set_property", "pause", paused]));
    if !paused {
        return;
    }
    save_resume(app, player);
    if let Ok(c) = conn(app) {
        flush_session(&c, player);
    }
}

/// 相对快进/快退。用 mpv 的 relative seek，基于 mpv 自己当前的位置计算 ——
/// 前端缓存的位置在切换视频后是旧的，用 absolute 会跳回上一个视频的进度。
pub fn seek(player: &Player, delta: f64) {
    let _ = player.mpv.command(json!(["seek", delta, "relative"]));
}

/// 绝对定位跳转（进度条用）。
pub fn seek_to(player: &Player, seconds: f64) {
    let _ = player.mpv.command(json!(["seek", seconds, "absolute"]));
}

pub fn speed(player: &Player, s: f64) {
    let _ = player.mpv.command(json!(["set_property", "speed", s]));
}

/// 加载外部字幕（.ass/.srt）并立即选中。字幕由 subtitle_pipeline 生成。
pub fn sub_add(player: &Player, path: &str) -> Result<(), String> {
    player.mpv.command(json!(["sub-add", path, "select"]))
}

/// 关闭字幕显示（切视频时清掉上一条视频生成的字幕）。
/// 用 sid=no 而不是 sub-remove：拿不到 track id 时这是最稳的关闭方式。
pub fn sub_disable(player: &Player) {
    let _ = player.mpv.command(json!(["set_property", "sid", "no"]));
}

/// 关闭当前视频：先结算，再让 mpv 停止，最后清空 session。
pub fn close_video(app: &AppHandle, player: &Player) {
    settle(app, player);
    // 只记 log_id，不清锁外的东西：迟到的 idle 用它判断「这个 stop 是不是已经过期了」。
    let stopped = player.session.lock().unwrap().as_ref().map(|s| s.log_id);
    *player.stopping_log.lock().unwrap() = stopped;
    let _ = player.mpv.command(json!(["stop"]));
    *player.session.lock().unwrap() = None;
    reset_live(player);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 迟到的 idle 通知只在「当前会话就是那次 stop 针对的会话」时才该收尾。
    /// 这条判断出错会让切换视频后进度条永远卡在 0（mpv 还在播，但前端再也收不到进度）。
    #[test]
    fn idle_只收尾它针对的那个会话() {
        assert!(idle_ends_session(Some(7), Some(7)), "stop 之后会话没变，该收尾");
        assert!(!idle_ends_session(Some(8), Some(7)), "已经开了新视频，旧 idle 不许碰它");
        assert!(!idle_ends_session(None, Some(7)), "没有会话，没什么可收尾");
        assert!(!idle_ends_session(Some(7), None), "没有 stop 记录，idle 不主动清会话");
    }

    /// 在临时目录里建一个项目库 + 一个视频 + 一条播放日志，返回 (临时目录, conn, video_id, log_id)。
    fn setup() -> (tempfile::TempDir, Connection, i64, i64) {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("R");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("v.mp4"), vec![0u8; 10]).unwrap();
        let conn = db::open_project_db(base.path().join("library.db")).unwrap();
        let pid = crate::scanner::create_project(&conn, &root).unwrap();
        crate::scanner::initial_scan(&conn, pid, &root).unwrap();
        let video_id = conn
            .query_row(
                "SELECT id FROM videos WHERE project_id=?1",
                params![pid],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let now = db::now_ms();
        conn.execute(
            "INSERT INTO play_logs (video_id, opened_at, start_pos_sec) VALUES (?1, ?2, ?3)",
            params![video_id, now, 0.0f64],
        )
        .unwrap();
        let log_id = conn.last_insert_rowid();
        (base, conn, video_id, log_id)
    }

    /// 构造一个「已经播到 42.5s、累算 30s、其中 12s 已落库」的 session。
    fn session_at(video_id: i64, log_id: i64, last_pos: f64, total: f64, flushed: f64) -> Session {
        let mut acc = Accumulator::new();
        acc.total = total;
        Session {
            video_id,
            path: "v.mp4".into(),
            log_id,
            acc,
            last_pos,
            last_flush: Instant::now(),
            last_resume: Instant::now(),
            flushed,
            finished: false,
            duration_backfilled: false,
            duration_seen: 0.0,
        }
    }

    fn log_row(conn: &Connection, log_id: i64) -> (Option<i64>, f64, f64) {
        conn.query_row(
            "SELECT closed_at, play_sec, end_pos_sec FROM play_logs WHERE id=?1",
            params![log_id],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, f64>(2)?,
                ))
            },
        )
        .unwrap()
    }

    fn video_row(conn: &Connection, video_id: i64) -> (f64, f64) {
        conn.query_row(
            "SELECT total_play_sec, resume_pos_sec FROM videos WHERE id=?1",
            params![video_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn settle_writes_log_and_accumulates_total_play() {
        let (_base, conn, video_id, log_id) = setup();
        let mut sess = session_at(video_id, log_id, 42.5, 30.0, 12.0);
        let before: f64 = conn
            .query_row(
                "SELECT total_play_sec FROM videos WHERE id=?1",
                params![video_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(before, 0.0);

        settle_conn(&conn, &mut sess, 1234567890);

        let (closed_at, play_sec, end_pos) = log_row(&conn, log_id);
        assert_eq!(closed_at, Some(1234567890), "closed_at 应写入结算时刻");
        assert!((play_sec - 30.0).abs() < 1e-6, "play_sec 应为累算总量");
        assert!((end_pos - 42.5).abs() < 1e-6, "end_pos_sec 应为最后位置");

        let (total, resume) = video_row(&conn, video_id);
        assert!(
            (total - 18.0).abs() < 1e-6,
            "只应累加「本次会话累计 - 已写入」= 30 - 12 = 18，实际 {total}"
        );
        assert!((resume - 42.5).abs() < 1e-6, "续播位置应为最后位置");
        assert!(
            (sess.flushed - 30.0).abs() < 1e-6,
            "flushed 要推进到 acc.total"
        );
    }

    #[test]
    fn settle_is_idempotent_for_total_play() {
        let (_base, conn, video_id, log_id) = setup();
        let mut sess = session_at(video_id, log_id, 20.0, 20.0, 0.0);

        settle_conn(&conn, &mut sess, 1000);
        let (first, _) = video_row(&conn, video_id);
        assert!((first - 20.0).abs() < 1e-6);

        // 再结算一次（不改动 session）：增量应为 0，total 不重复累加。
        settle_conn(&conn, &mut sess, 2000);
        let (second, _) = video_row(&conn, video_id);
        assert!(
            (second - first).abs() < 1e-6,
            "第二次结算不应再累加，第一次 {first} 第二次 {second}"
        );
        assert_eq!(sess.flushed, 20.0);

        // 期间又有新播放：只补差额。
        sess.acc.total = 27.5;
        sess.last_pos = 28.0;
        settle_conn(&conn, &mut sess, 3000);
        let (third, resume) = video_row(&conn, video_id);
        assert!((third - 27.5).abs() < 1e-6, "应只补 7.5s 增量，实际 {third}");
        assert!((resume - 28.0).abs() < 1e-6);
    }

    /// 自然播完（eof-reached）后结算，续播位置必须是 0，不能被 end_pos 覆盖。
    #[test]
    fn settle_after_finished_clears_resume() {
        let (_base, conn, video_id, log_id) = setup();
        let mut sess = session_at(video_id, log_id, 600.0, 580.0, 0.0);
        sess.finished = true;

        settle_conn(&conn, &mut sess, 5000);

        let (_total, resume) = video_row(&conn, video_id);
        assert!((resume).abs() < 1e-6, "播完后 resume_pos_sec 应为 0，实际 {resume}");
        // 但日志的 end_pos 仍应记录真实结束位置。
        let (_closed, _play, end_pos) = log_row(&conn, log_id);
        assert!((end_pos - 600.0).abs() < 1e-6, "end_pos_sec 应保留真实结束位置");
    }

    #[test]
    fn save_resume_writes_last_position() {
        let (_base, conn, video_id, log_id) = setup();
        let sess = session_at(video_id, log_id, 77.25, 10.0, 0.0);
        write_resume(&conn, video_id, sess.last_pos);

        let (_, resume) = video_row(&conn, video_id);
        assert!((resume - 77.25).abs() < 1e-6, "resume_pos_sec 应为最后位置");
    }

    /// 回归（Critical 1）：`loadfile` 的第 4 个参数是 index，不是 options。
    /// 带 `start=` 时必须补 `-1`，否则 mpv 直接报 invalid parameter、文件不加载。
    #[test]
    fn loadfile_cmd_with_resume_puts_index_before_options() {
        let cmd = loadfile_cmd("v.mp4", 30.0);
        assert_eq!(
            cmd,
            json!(["loadfile", "v.mp4", "replace", "-1", "start=30"]),
            "resume > 1 时应补 index 参数 -1"
        );
    }

    #[test]
    fn loadfile_cmd_without_resume_has_no_index() {
        let cmd = loadfile_cmd("v.mp4", 1.0);
        assert_eq!(
            cmd,
            json!(["loadfile", "v.mp4", "replace"]),
            "resume <= 1 时不应带 start 选项"
        );
    }

    /// 回归（Minor 5）：自然播完后保存续播位置必须写 0，不能把结尾写回去。
    #[test]
    fn resume_target_is_zero_after_finished() {
        let (_base, _conn, video_id, log_id) = setup();
        let mut sess = session_at(video_id, log_id, 600.0, 580.0, 0.0);
        assert!((resume_target(&sess) - 600.0).abs() < 1e-6);
        sess.finished = true;
        assert!(
            resume_target(&sess).abs() < 1e-6,
            "播完后 resume 目标必须为 0"
        );
    }

    /// 回归（Important 3）：暂停时落库要更新 play_sec / total_play_sec，
    /// 但**不能**写 closed_at（否则一次观看会变成两条记录）。
    #[test]
    fn flush_session_updates_play_sec_without_closed_at() {
        let (_base, conn, video_id, log_id) = setup();
        let player = Player::default();
        *player.session.lock().unwrap() = Some(session_at(video_id, log_id, 30.0, 30.0, 0.0));

        flush_session(&conn, &player);

        let (closed_at, play_sec, end_pos) = log_row(&conn, log_id);
        assert_eq!(closed_at, None, "暂停落库不能写 closed_at");
        assert!((play_sec - 30.0).abs() < 1e-6, "play_sec 应为累算总量");
        assert!((end_pos - 30.0).abs() < 1e-6, "end_pos_sec 应为最后位置");
        let (total, _) = video_row(&conn, video_id);
        assert!((total - 30.0).abs() < 1e-6, "total_play_sec 应累加 30");

        // 再 flush 一次：增量 0，不重复累加。
        flush_session(&conn, &player);
        let (total2, _) = video_row(&conn, video_id);
        assert!((total2 - 30.0).abs() < 1e-6, "重复 flush 不应重复累加");
    }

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

    #[test]
    fn eof_stops_accumulating() {
        let mut a = Accumulator::new();
        a.tick(&Tick { time_pos: 0.0, paused: false, eof: false });
        a.tick(&Tick { time_pos: 0.5, paused: false, eof: false });
        a.tick(&Tick { time_pos: 1.0, paused: false, eof: true });
        a.tick(&Tick { time_pos: 1.5, paused: false, eof: true });
        assert!((a.total - 0.5).abs() < 1e-6, "eof 之后不应再累加");
    }
}
