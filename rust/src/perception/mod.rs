//! L2 感知层：实时世界扫描、不可变能力档案、低开销事件监听、低 Token 仪表盘压缩与车道实测。
pub mod capability;
pub mod scanner;
pub mod watcher;

pub use capability::{build_capability_profile, CapabilityProfile};
pub use scanner::{Grid, PerceptionEngine};
pub use watcher::EventWatcher;
