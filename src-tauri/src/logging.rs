use std::fs;
use std::path::Path;

use log::LevelFilter;
use simplelog::{Config, WriteLogger};
#[cfg(debug_assertions)]
use simplelog::{ColorChoice, TermLogger, TerminalMode};

/// 初始化日志：写文件到应用数据目录（Windows 下 release 版没有控制台，
/// stderr 会被丢弃，没有文件日志就等于没有任何日志）。
/// 开发期（有控制台）额外打到终端，release 只写文件。
pub fn init(app_data_dir: &Path) {
    let dir = app_data_dir.join("logs");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let file = match fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("videomag.log"))
    {
        Ok(f) => f,
        Err(_) => return,
    };

    // simplelog 的 new 已经返回 Box<WriteLogger/TermLogger>，直接 coerce 成 Box<dyn SharedLogger>。
    let file_logger: Box<dyn simplelog::SharedLogger> =
        WriteLogger::new(LevelFilter::Info, Config::default(), file);
    #[cfg(debug_assertions)]
    let term_logger: Box<dyn simplelog::SharedLogger> = TermLogger::new(
        LevelFilter::Info,
        Config::default(),
        TerminalMode::Mixed,
        ColorChoice::Auto,
    );
    #[cfg(debug_assertions)]
    let loggers = vec![file_logger, term_logger];
    #[cfg(not(debug_assertions))]
    let loggers = vec![file_logger];
    let _ = simplelog::CombinedLogger::init(loggers);
}

/// 让 panic 也落进日志文件。release 用 panic=abort，但 panic hook 仍会先执行、
/// 随后才中止，所以这里能抢在进程退出前把现场写下来。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        log::error!("panic: {info}");
        eprintln!("panic: {info}");
    }));
}
