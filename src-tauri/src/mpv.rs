use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, Once};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

type Hwnd = isize;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
const SW_SHOW: i32 = 5;
const SW_HIDE: i32 = 0;
const BLACK_BRUSH: i32 = 4;

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        instance: isize,
        param: *mut c_void,
    ) -> Hwnd;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn SetParent(hwnd_child: Hwnd, hwnd_new_parent: Hwnd) -> Hwnd;
    fn GetClientRect(hwnd: Hwnd, lp_rect: *mut Rect) -> i32;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn PeekNamedPipe(
        handle: *mut c_void,
        buffer: *mut c_void,
        buffer_size: u32,
        bytes_read: *mut u32,
        total_bytes_avail: *mut u32,
        bytes_left_this_message: *mut u32,
    ) -> i32;
    fn CreateJobObjectW(job_attributes: *mut c_void, name: *const u16) -> isize;
    fn SetInformationJobObject(job: isize, class: i32, info: *const c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetStockObject(object: i32) -> isize;
}

// —— Job Object：进程被强杀时由 OS 自动回收 mpv 子进程 ——
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const JOB_OBJECT_BASIC_LIMIT_INFORMATION_CLASS: i32 = 2;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_SET_QUOTA: u32 = 0x0100;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

/// 全局唯一的 Job Object：把 mpv 塞进去并设 KILL_ON_JOB_CLOSE，句柄故意不关闭，
/// 进程退出时 OS 会一并回收——这样即使软件崩溃/被强杀，mpv 也不会残留成孤儿进程。
fn mpv_job() -> isize {
    use std::sync::OnceLock;
    static JOB: OnceLock<isize> = OnceLock::new();
    *JOB.get_or_init(|| unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) })
}

/// 把已经 spawn 出来的 mpv 子进程纳入 Job Object。失败（已在别的 job 里等）就忽略。
fn assign_to_job(child: &Child) {
    let job = mpv_job();
    if job == 0 {
        return;
    }
    unsafe {
        let mut info = JobObjectBasicLimitInformation::default();
        info.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JOB_OBJECT_BASIC_LIMIT_INFORMATION_CLASS,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JobObjectBasicLimitInformation>() as u32,
        );
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SET_QUOTA, 0, child.id());
        if handle != 0 {
            AssignProcessToJobObject(job, handle);
            CloseHandle(handle);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 不阻塞地查询管道里有多少字节可读。
/// 必须避免在管道上挂起同步 ReadFile：Windows 会把同一底层文件对象上的
/// 其他同步操作（包括另一个线程的 WriteFile）一起卡住。
///
/// 返回 `None` 表示 Peek 失败（通常是管道已断），与「暂无数据」的 `Some(0)` 区分开，
/// 让调用方能在连续失败后退出线程，而不是 10ms 空转。
fn available_bytes(pipe: &File) -> Option<u32> {
    let mut avail: u32 = 0;
    let ok = unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle() as *mut c_void,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut avail,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        // 这是唯一保留的诊断：失败通常意味着管道已断（mpv 或应用退出）。
        // Once 保证只打一次，不刷屏。
        static PEEK_FAILED: Once = Once::new();
        PEEK_FAILED.call_once(|| {
            let err = unsafe { GetLastError() };
            log::warn!("PeekNamedPipe 失败，GetLastError={err}");
        });
        None
    } else {
        Some(avail)
    }
}

static REGISTER_CLASS: Once = Once::new();

unsafe fn create_host_window(parent: Hwnd) -> Result<Hwnd, String> {
    let class = wide("VideoMagMpvHost");
    let h_instance = unsafe { GetModuleHandleW(std::ptr::null()) };

    REGISTER_CLASS.call_once(|| {
        let wc = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfn_wnd_proc: Some(DefWindowProcW),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance,
            h_icon: 0,
            h_cursor: 0,
            hbr_background: unsafe { GetStockObject(BLACK_BRUSH) },
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class.as_ptr(),
            h_icon_sm: 0,
        };
        unsafe { RegisterClassExW(&wc) };
    });

    let title = wide("");
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            640,
            360,
            parent,
            0,
            h_instance,
            std::ptr::null_mut(),
        )
    };

    if hwnd == 0 {
        return Err("创建 mpv 宿主窗口失败".into());
    }
    Ok(hwnd)
}

/// 按顺序解析 mpv.exe：环境变量 -> 打包资源目录 -> 开发期 .tools。
pub(crate) fn mpv_path(app: &AppHandle) -> Result<PathBuf, String> {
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

/// mpv 发来的每一行 JSON 都原样转发成 `mpv-event`，由 player.rs 自己挑选。
fn handle_line(line: &str, app: &AppHandle) {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return;
    };
    // 临时诊断：mpv 只对失败的命令回 error，打出来看指令有没有被拒。
    if let Some(err) = value.get("error").and_then(|v| v.as_str()) {
        if err != "success" {
            log::warn!("mpv 回错误：{line}");
        }
    }
    let _ = app.emit("mpv-event", value);
}

/// 单线程独占管道的读与写。指令从 channel 来，读取前先 Peek 一下，
/// 因此任何时刻都不会有挂起的同步读。
fn ipc_loop(mut pipe: File, commands: Receiver<String>, app: AppHandle) {
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    // 管道断开后 Peek 会持续失败；连续失败约 2s 就退出线程，避免 10ms 空转。
    const MAX_PEEK_FAILURES: u32 = 200;
    let mut peek_failures: u32 = 0;

    loop {
        while let Ok(line) = commands.try_recv() {
            if pipe
                .write_all(line.as_bytes())
                .and_then(|_| pipe.write_all(b"\n"))
                .and_then(|_| pipe.flush())
                .is_err()
            {
                return;
            }
        }

        match available_bytes(&pipe) {
            None => {
                peek_failures += 1;
                if peek_failures >= MAX_PEEK_FAILURES {
                    log::warn!("IPC 管道已连续 {peek_failures} 次不可读，退出读线程");
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Some(0) => {
                peek_failures = 0;
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Some(_) => {
                peek_failures = 0;
            }
        }

        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                pending.extend_from_slice(&chunk[..n]);
                while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
                    let raw: Vec<u8> = pending.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&raw).trim().to_string();
                    handle_line(&line, &app);
                }
            }
            Err(_) => break,
        }
    }
}

#[derive(Default)]
pub struct Mpv {
    host: Mutex<Option<Hwnd>>,
    child: Mutex<Option<Child>>,
    commands: Mutex<Option<Sender<String>>>,
    next_request_id: AtomicU64,
    /// 宿主窗口当前是否挂在独立播放窗口下（false = 嵌在软件主窗口里）。
    detached: AtomicBool,
}

impl Mpv {
    pub fn host_exists(&self) -> bool {
        self.host.lock().unwrap().is_some()
    }

    pub fn is_detached(&self) -> bool {
        self.detached.load(Ordering::Relaxed)
    }

    /// 把宿主窗口整体挪到另一个父窗口下面（软件主窗口 ↔ 独立播放窗口）。
    ///
    /// 只改 Win32 父子关系：mpv 进程、已加载的文件、播放进度、IPC 管道全都原样不动，
    /// 所以切换是瞬间的，不会出现「重新加载」或进度回退。
    pub fn move_to(&self, parent: Hwnd, detached: bool) {
        let Some(host) = *self.host.lock().unwrap() else {
            return;
        };
        unsafe {
            SetParent(host, parent);
            // 先铺满新父窗口的客户区：前端随后会上报真实占位矩形再精确对齐。
            // 不这么做的话，切过去的瞬间画面还保持上一个窗口的尺寸（偏在一角）。
            let mut rc = Rect::default();
            if GetClientRect(parent, &mut rc) != 0 {
                SetWindowPos(
                    host,
                    0,
                    0,
                    0,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
            ShowWindow(host, SW_SHOW);
        }
        self.detached.store(detached, Ordering::Relaxed);
    }

    pub fn start(&self, app: &AppHandle, window: &WebviewWindow) -> Result<(), String> {
        if self.host.lock().unwrap().is_some() {
            return Ok(());
        }

        let parent = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let host = unsafe { create_host_window(parent)? };

        let pipe_name = format!(r"\\.\pipe\videomag-mpv-{}", std::process::id());
        let exe = mpv_path(app)?;
        let child = Command::new(&exe)
            .args([
                format!("--wid={host}"),
                "--idle=yes".to_string(),
                "--no-terminal".to_string(),
                "--config=no".to_string(),
                "--no-osc".to_string(),
                "--no-input-default-bindings".to_string(),
                "--keep-open=yes".to_string(),
                "--save-position-on-quit=no".to_string(),
                "--force-window=no".to_string(),
                "--vo=gpu".to_string(),
                "--hwdec=auto".to_string(),
                format!("--input-ipc-server={pipe_name}"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 mpv 失败（{}）：{e}", exe.display()))?;
        assign_to_job(&child);

        let mut pipe = None;
        for _ in 0..100 {
            if let Ok(f) = OpenOptions::new().read(true).write(true).open(&pipe_name) {
                pipe = Some(f);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let pipe = pipe.ok_or("无法连接 mpv 的 IPC 管道")?;

        let (tx, rx) = mpsc::channel::<String>();
        let app_handle = app.clone();
        std::thread::spawn(move || ipc_loop(pipe, rx, app_handle));

        *self.host.lock().unwrap() = Some(host);
        *self.commands.lock().unwrap() = Some(tx);
        *self.child.lock().unwrap() = Some(child);
        // 宿主窗口是新建在主窗口下的，分离标记必须跟着复位，
        // 否则「独立窗口 + 主窗口都开过」之后矩形会一直发给错的窗口。
        self.detached.store(false, Ordering::Relaxed);

        for (id, name) in [
            (1, "time-pos"),
            (2, "duration"),
            (3, "pause"),
            (4, "core-idle"),
            (5, "eof-reached"),
            (6, "speed"),
        ] {
            self.command(json!(["observe_property", id, name]))?;
        }

        Ok(())
    }

    pub fn command(&self, cmd: Value) -> Result<(), String> {
        let guard = self.commands.lock().unwrap();
        let tx = guard.as_ref().ok_or("mpv 尚未启动")?;
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed) + 1;
        // 必须包成 {"command":[...]}：实测这个 mpv 构建会静默忽略裸数组形式的指令。
        let payload = json!({ "command": cmd, "request_id": id });
        tx.send(payload.to_string()).map_err(|e| e.to_string())
    }

    /// 设置宿主窗口矩形。`from_detached` = 上报这个矩形的是不是独立播放窗口。
    ///
    /// 只有当前真正装着画面的那个窗口的矩形才有效：分离期间主窗口的占位 div 里
    /// 已经没有视频了，跟着它挪会把画面挤到独立窗口的错误位置。
    pub fn set_rect(&self, x: f64, y: f64, width: f64, height: f64, scale: f64, from_detached: bool) {
        if from_detached != self.is_detached() {
            return;
        }
        let Some(hwnd) = *self.host.lock().unwrap() else {
            return;
        };
        unsafe {
            SetWindowPos(
                hwnd,
                0,
                (x * scale) as i32,
                (y * scale) as i32,
                (width * scale) as i32,
                (height * scale) as i32,
                SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }

    pub fn set_visible(&self, visible: bool) {
        let Some(hwnd) = *self.host.lock().unwrap() else {
            return;
        };
        unsafe {
            ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }

    pub fn stop(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        *self.commands.lock().unwrap() = None;
        *self.host.lock().unwrap() = None;
        self.detached.store(false, Ordering::Relaxed);
    }
}
