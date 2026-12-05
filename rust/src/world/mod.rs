//! L3 世界账本层（WorldStore）：单一事实源快照、空间租约、流率合同、电网预算、资产归属与计划执行模型。
pub mod ledgers;
pub mod journal;
pub mod migration;
pub mod plans;
pub mod spatial;
pub mod store;

pub use ledgers::*;
pub use plans::{DeferredHook, ExecUnit, Plan, PlanRecord, PlanStep};
pub use spatial::{CorridorLease, DistrictLease, ExternalPort, SpatialRegistry, SpatialRegistryState};
pub use store::{WorldSnapshot, WorldStore, WorldTransaction};
