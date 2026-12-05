//! L0 基础层：配置加载、RCON 通信桥接、基础 CLI 运维与共享类型。
pub mod argparse;
pub mod cli;
pub mod config;
pub mod logging;
mod lua_guard;
pub mod rcon;
mod release;
pub mod timing;
pub(crate) mod taskctl;
pub mod utils;

pub use config::{load_settings, AgentSettings, BuildMode, RconSettings, Settings, Transport};
pub use rcon::{Bridge, FactorioBridge};
pub use utils::{BoxI, Error, Json, JsonExt, Map, Result, Tile};
