#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "launcher/engine.rs"]
mod engine;
#[cfg(windows)]
#[path = "launcher/game.rs"]
mod game;
#[cfg(windows)]
#[path = "launcher/profile.rs"]
mod profile;
#[cfg(windows)]
#[path = "launcher/window.rs"]
mod window;

#[cfg(windows)]
fn main() {
    if let Err(error) = window::run() {
        window::report_error(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("fai-launcher is available for Windows. On other systems use fai-agent.");
    std::process::exit(1);
}
