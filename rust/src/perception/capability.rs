//! L2 能力档案。

use crate::core::config::BuildMode;
use crate::rules::gamedata::GameData;
use crate::rules::surface_ctx::{canonical_planet, planet_profile, PlanetProfile};
use crate::rules::tech::TechState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapabilityProfile {
    pub surface: String,
    pub planet: String,
    pub build_mode: String,
    pub can_use_underground_belt: bool,
    pub can_use_circuit_meters: bool,
    pub can_use_construction_bots: bool,
    pub can_spawn_rolling_stock_directly: bool,
    pub requires_walkable_corridor: bool,
    pub requires_step_sync_barrier: bool,
    pub requires_manual_power_kickstart: bool,
    pub allow_walls: bool,
    pub requires_thermal_piping: bool,
    pub requires_lightning_protection: bool,
}

pub fn build_capability_profile(
    surface: &str,
    build_mode: BuildMode,
    tech: &TechState,
    data: Option<&GameData>,
    profile: Option<&PlanetProfile>,
    has_construction_network: Option<bool>,
) -> CapabilityProfile {
    let planet = canonical_planet(surface);
    let owned;
    let prof = match profile {
        Some(p) => p,
        None => {
            owned = planet_profile(surface);
            &owned
        }
    };
    let is_instant = build_mode == BuildMode::Instant;
    let is_character = build_mode == BuildMode::Character;
    let is_ghost = build_mode == BuildMode::Ghost;
    let can_ug = tech.recipe_enabled("underground-belt")
        || tech.recipe_enabled("fast-underground-belt")
        || data.map(|d| d.undergrounds.keys().any(|u| tech.recipe_enabled(u))).unwrap_or(false);
    let can_circuit = tech.recipe_enabled("decider-combinator") && tech.recipe_enabled("arithmetic-combinator");
    let bots_unlocked = tech.recipe_enabled("construction-robot") || tech.researched("construction-robotics");
    let can_bots = match has_construction_network {
        Some(h) => h && (is_ghost || bots_unlocked),
        None => is_ghost || (bots_unlocked && !is_character),
    };
    CapabilityProfile {
        surface: surface.to_string(),
        planet,
        build_mode: build_mode.as_str().to_string(),
        can_use_underground_belt: can_ug,
        can_use_circuit_meters: can_circuit,
        can_use_construction_bots: can_bots,
        can_spawn_rolling_stock_directly: is_instant,
        requires_walkable_corridor: is_character,
        requires_step_sync_barrier: !is_instant,
        requires_manual_power_kickstart: !is_instant,
        allow_walls: prof.wall_safe,
        requires_thermal_piping: prof.requires_heat,
        requires_lightning_protection: prof.requires_lightning_rod,
    }
}
