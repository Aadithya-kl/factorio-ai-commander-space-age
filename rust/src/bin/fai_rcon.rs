//! `fai-rcon`：RCON 自测。
//!   fai-rcon ping | call <cmd> [JSON 参数] | raw <控制台命令>
use fai::core::rcon::{Bridge, FactorioBridge};
use fai::core::utils::dumps_indent;
use std::time::Instant;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&argv));
}

fn run(argv: &[String]) -> i32 {
    if argv.is_empty() || argv[0] == "-h" || argv[0] == "--help" {
        println!("用法: fai-rcon ping | call <cmd> [JSON 参数] | raw <控制台命令>");
        return 2;
    }
    let settings = match fai::core::load_settings(None, None) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{}: {}", e.type_name(), e);
            return 1;
        }
    };
    let bridge = FactorioBridge::new(settings.rcon.clone());
    let r = (|| -> fai::core::Result<i32> {
        bridge.connect()?;
        match argv[0].as_str() {
            "ping" => {
                let t0 = Instant::now();
                let d = bridge.ping()?;
                println!("{}", serde_json::to_string(&d).unwrap_or_default());
                println!(
                    "往返 {:.1} ms，空响应重试 {} 次",
                    t0.elapsed().as_secs_f64() * 1000.0,
                    bridge.stats().empty_retries
                );
            }
            "call" => {
                let cmd = argv.get(1).cloned().unwrap_or_default();
                let args: serde_json::Value = match argv.get(2) {
                    Some(s) => serde_json::from_str(s)?,
                    None => serde_json::json!({}),
                };
                println!("{}", dumps_indent(&bridge.call(&cmd, args)?, 1));
            }
            "raw" => println!("{}", bridge.raw(&argv[1..].join(" "))?),
            other => {
                println!("未知子命令 {}", other);
                return Ok(2);
            }
        }
        Ok(0)
    })();
    bridge.close();
    match r {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}: {}", e.type_name(), e);
            1
        }
    }
}
