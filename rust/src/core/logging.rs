//! 极简 stderr 日志。
//! MCP 模式下 stdout 是协议通道，所有日志只能写 stderr。

use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

static LEVEL: AtomicU8 = AtomicU8::new(20);

pub fn set_level(level: u8) {
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn enabled(level: u8) -> bool {
    level >= LEVEL.load(Ordering::Relaxed)
}

fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    // 本地时区偏移取不到时用 UTC（只用于日志）
    let secs = now / 1000;
    let ms = now % 1000;
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let (h, m, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    // civil from days（Howard Hinnant 算法）
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02},{:03}", y, mo, d, h, m, s, ms)
}

pub fn log(level: u8, name: &str, msg: &str) {
    if !enabled(level) {
        return;
    }
    let lv = match level {
        0..=10 => "DEBUG",
        11..=20 => "INFO",
        21..=30 => "WARNING",
        31..=40 => "ERROR",
        _ => "CRITICAL",
    };
    let line = format!("{} {} {} {}\n", timestamp(), name, lv, msg);
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

#[macro_export]
macro_rules! log_info { ($name:expr, $($t:tt)*) => { $crate::core::logging::log(20, $name, &format!($($t)*)) }; }
#[macro_export]
macro_rules! log_warn { ($name:expr, $($t:tt)*) => { $crate::core::logging::log(30, $name, &format!($($t)*)) }; }
#[macro_export]
macro_rules! log_error { ($name:expr, $($t:tt)*) => { $crate::core::logging::log(40, $name, &format!($($t)*)) }; }
#[macro_export]
macro_rules! log_debug { ($name:expr, $($t:tt)*) => { $crate::core::logging::log(10, $name, &format!($($t)*)) }; }
