//! L1 规则层：行星物理档案、静动态游戏原型数据与科技树真值。
pub mod gamedata;
pub mod surface_ctx;
pub mod tech;

pub use gamedata::{bundled, bundled_space_age, GameData};
pub use surface_ctx::{canonical_planet, planet_profile, PlanetProfile, DEFAULT_BUS_ID, DEFAULT_SURFACE};
pub use tech::{TechState, TIERS};
