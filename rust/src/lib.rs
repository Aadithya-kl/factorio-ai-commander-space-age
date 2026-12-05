//! Factorio AI Commander —— Rust 版外部后端。
//!
//! 分层（严格单向依赖，箭头只向下）：
//! L0 core → L1 rules → L2 perception → L3 world → L4 geometry → L5 planning → L6 logistics →
//! L7 operations → L8 execution → L9 interface。
#![allow(clippy::too_many_arguments, clippy::type_complexity, clippy::large_enum_variant)]

pub mod core;
pub mod rules;
pub mod geometry;
pub mod perception;
pub mod world;
pub mod logistics;
pub mod execution;
pub mod interface;
