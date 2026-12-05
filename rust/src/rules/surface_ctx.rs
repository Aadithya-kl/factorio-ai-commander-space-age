//! 多星球 / 多表面上下文与行星档案。

use crate::core::utils::{Error, Result};
use indexmap::IndexMap;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const DEFAULT_SURFACE: &str = "nauvis";
pub const DEFAULT_BUS_ID: &str = "main";

#[derive(Debug, Clone, Serialize)]
pub struct PlanetProfile {
    pub name: String,
    pub display_name: String,
    pub fill_tile: Option<String>,
    pub overlay_tile: Option<String>,
    pub alt_fill_tiles: IndexMap<String, String>,
    pub offshore_fluid: Option<String>,
    pub hazards: Vec<String>,
    pub pollutant: Option<String>,
    pub power_order: Vec<String>,
    pub wall_safe: bool,
    pub requires_heat: bool,
    pub requires_lightning_rod: bool,
    pub supports_elevated_rail_over_ocean: bool,
    pub default_solar_mult: f64,
    pub default_build_mode: String,
    pub default_properties: IndexMap<String, f64>,
}

fn s(v: &str) -> String {
    v.to_string()
}
fn sv(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}
fn sm(v: &[(&str, &str)]) -> IndexMap<String, String> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}
fn props(g: f64, p: f64, m: f64, sp: f64) -> IndexMap<String, f64> {
    [("gravity", g), ("pressure", p), ("magnetic-field", m), ("solar-power", sp)].iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

pub fn planet_profiles() -> &'static IndexMap<String, PlanetProfile> {
    static P: OnceLock<IndexMap<String, PlanetProfile>> = OnceLock::new();
    P.get_or_init(|| {
        let list = vec![
            PlanetProfile {
                name: s("nauvis"),
                display_name: s("Nauvis"),
                fill_tile: Some(s("landfill")),
                overlay_tile: None,
                alt_fill_tiles: sm(&[("water", "landfill"), ("deepwater", "landfill"), ("water-green", "landfill"),
                    ("deepwater-green", "landfill"), ("water-shallow", "landfill"), ("water-mud", "landfill")]),
                offshore_fluid: Some(s("water")),
                hazards: sv(&["biters"]),
                pollutant: Some(s("pollution")),
                power_order: sv(&["steam", "solar", "nuclear", "fusion"]),
                wall_safe: true,
                requires_heat: false,
                requires_lightning_rod: false,
                supports_elevated_rail_over_ocean: true,
                default_solar_mult: 1.0,
                default_build_mode: s("character"),
                default_properties: props(10.0, 1000.0, 90.0, 100.0),
            },
            PlanetProfile {
                name: s("vulcanus"),
                display_name: s("Vulcanus"),
                fill_tile: Some(s("foundation")),
                overlay_tile: None,
                alt_fill_tiles: sm(&[("lava", "foundation"), ("lava-hot", "foundation")]),
                offshore_fluid: Some(s("lava")),
                hazards: sv(&["demolishers", "lava"]),
                pollutant: None,
                power_order: sv(&["acid-neutralisation", "solar", "nuclear", "fusion"]),
                wall_safe: true,
                requires_heat: false,
                requires_lightning_rod: false,
                supports_elevated_rail_over_ocean: true,
                default_solar_mult: 4.0,
                default_build_mode: s("ghost"),
                default_properties: props(40.0, 4000.0, 25.0, 400.0),
            },
            PlanetProfile {
                name: s("fulgora"),
                display_name: s("Fulgora"),
                fill_tile: Some(s("foundation")),
                overlay_tile: None,
                alt_fill_tiles: sm(&[("oil-ocean-shallow", "foundation"), ("oil-ocean-shallow-2", "foundation"), ("oil-ocean-deep", "foundation")]),
                offshore_fluid: Some(s("heavy-oil")),
                hazards: sv(&["lightning", "oil-ocean"]),
                pollutant: None,
                power_order: sv(&["lightning", "accumulator", "nuclear", "fusion"]),
                wall_safe: true,
                requires_heat: false,
                requires_lightning_rod: true,
                supports_elevated_rail_over_ocean: true,
                default_solar_mult: 0.2,
                default_build_mode: s("ghost"),
                default_properties: props(8.0, 800.0, 99.0, 20.0),
            },
            PlanetProfile {
                name: s("gleba"),
                display_name: s("Gleba"),
                fill_tile: Some(s("landfill")),
                overlay_tile: None,
                alt_fill_tiles: sm(&[
                    ("water", "landfill"), ("deepwater", "landfill"), ("gleba-deep-lake", "landfill"),
                    ("wetland-blue-slime", "landfill"), ("wetland-light-green-slime", "landfill"),
                    ("wetland-green-slime", "landfill"), ("wetland-light-dead-skin", "landfill"),
                    ("wetland-dead-skin", "landfill"), ("wetland-pink-tentacle", "landfill"),
                    ("wetland-red-tentacle", "landfill"), ("wetland-yumako", "artificial-yumako-soil"),
                    ("wetland-jellynut", "artificial-jellynut-soil"),
                ]),
                offshore_fluid: Some(s("water")),
                hazards: sv(&["pentapods", "spores", "spoilage"]),
                pollutant: Some(s("spores")),
                power_order: sv(&["heating-tower", "solar", "nuclear", "fusion"]),
                wall_safe: false,
                requires_heat: false,
                requires_lightning_rod: false,
                supports_elevated_rail_over_ocean: true,
                default_solar_mult: 0.5,
                default_build_mode: s("ghost"),
                default_properties: props(20.0, 2000.0, 25.0, 50.0),
            },
            PlanetProfile {
                name: s("aquilo"),
                display_name: s("Aquilo"),
                fill_tile: Some(s("ice-platform")),
                overlay_tile: Some(s("concrete")),
                alt_fill_tiles: sm(&[("ammoniacal-ocean", "ice-platform"), ("ammoniacal-ocean-2", "ice-platform"), ("brash-ice", "ice-platform")]),
                offshore_fluid: Some(s("ammoniacal-solution")),
                hazards: sv(&["freezing", "ammoniacal-ocean"]),
                pollutant: None,
                power_order: sv(&["heating-tower", "fusion", "nuclear"]),
                wall_safe: true,
                requires_heat: true,
                requires_lightning_rod: false,
                supports_elevated_rail_over_ocean: true,
                default_solar_mult: 0.01,
                default_build_mode: s("ghost"),
                default_properties: props(15.0, 300.0, 10.0, 1.0),
            },
            PlanetProfile {
                name: s("space-platform"),
                display_name: s("Space Platform"),
                fill_tile: Some(s("space-platform-foundation")),
                overlay_tile: None,
                alt_fill_tiles: sm(&[("empty-space", "space-platform-foundation")]),
                offshore_fluid: None,
                hazards: sv(&["asteroids"]),
                pollutant: None,
                power_order: sv(&["solar", "nuclear", "fusion"]),
                wall_safe: true,
                requires_heat: false,
                requires_lightning_rod: false,
                supports_elevated_rail_over_ocean: false,
                default_solar_mult: 3.0,
                default_build_mode: s("ghost"),
                default_properties: props(0.0, 0.0, 0.0, 300.0),
            },
        ];
        list.into_iter().map(|p| (p.name.clone(), p)).collect()
    })
}

pub fn is_platform_surface(surface: &str) -> bool {
    let s = surface.trim().to_lowercase();
    s == "space-platform" || s.starts_with("platform-")
}

pub fn canonical_planet(surface: &str) -> String {
    let s = surface.trim().to_lowercase();
    if s.is_empty() {
        return DEFAULT_SURFACE.into();
    }
    if is_platform_surface(&s) {
        return "space-platform".into();
    }
    s
}

pub fn planet_profile(surface: &str) -> PlanetProfile {
    let key = canonical_planet(surface);
    if let Some(p) = planet_profiles().get(&key) {
        return p.clone();
    }
    let mut p = planet_profiles()[DEFAULT_SURFACE].clone();
    p.name = key;
    p.display_name = surface.to_string();
    p
}

fn safe_sub(s: &str) -> String {
    // re.sub(r"[^a-zA-Z0-9._-]+", "_", s)
    let mut out = String::new();
    let mut in_bad = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            out.push(ch);
            in_bad = false;
        } else if !in_bad {
            out.push('_');
            in_bad = true;
        }
    }
    out
}

pub fn sanitize_surface_name(surface: &str) -> String {
    let s = surface.trim();
    if s.is_empty() {
        return DEFAULT_SURFACE.into();
    }
    let cleaned = safe_sub(s).trim_matches(|c| c == '.' || c == '_').to_string();
    if cleaned.is_empty() {
        DEFAULT_SURFACE.into()
    } else {
        cleaned
    }
}

pub fn surface_state_dir(root_state_file: &Path, surface: &str) -> PathBuf {
    let s = surface.trim();
    let parent = state_root_from_file(root_state_file);
    if s.is_empty() || s.eq_ignore_ascii_case(DEFAULT_SURFACE) {
        return parent;
    }
    parent.join("planets").join(sanitize_surface_name(s))
}

pub fn surface_state_file(root_state_file: &Path, surface: &str) -> PathBuf {
    surface_state_dir(root_state_file, surface).join(root_state_file.file_name().unwrap_or_default())
}

pub fn sanitize_bus_id(bus_id: &str) -> Result<String> {
    let s = bus_id.trim();
    if s.is_empty() || s.eq_ignore_ascii_case(DEFAULT_BUS_ID) {
        return Ok(DEFAULT_BUS_ID.into());
    }
    let cleaned = safe_sub(s).trim_matches(|c| c == '.' || c == '_').to_string();
    if cleaned.is_empty() {
        return Err(Error::Value(format!("无效的总线名称：'{}'", bus_id)));
    }
    if cleaned.eq_ignore_ascii_case(DEFAULT_BUS_ID) {
        return Ok(DEFAULT_BUS_ID.into());
    }
    Ok(cleaned)
}

pub fn bus_state_dir(root_state_file: &Path, surface: &str, bus_id: &str) -> Result<PathBuf> {
    let base = surface_state_dir(root_state_file, surface);
    let bid = sanitize_bus_id(bus_id)?;
    if bid == DEFAULT_BUS_ID {
        return Ok(base);
    }
    Ok(base.join("buses").join(bid))
}

pub fn bus_state_file(root_state_file: &Path, surface: &str, bus_id: &str) -> Result<PathBuf> {
    Ok(bus_state_dir(root_state_file, surface, bus_id)?.join(root_state_file.file_name().unwrap_or_default()))
}

pub fn discover_buses(root_state_file: &Path, surface: &str) -> Vec<String> {
    let base = surface_state_dir(root_state_file, surface);
    let fname = root_state_file.file_name().unwrap_or_default();
    let mut found = Vec::new();
    if base.join(fname).exists() {
        found.push(DEFAULT_BUS_ID.to_string());
    }
    let bd = base.join("buses");
    if bd.is_dir() {
        let mut subs: Vec<PathBuf> = std::fs::read_dir(&bd).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        subs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        for sub in subs {
            let name = sub.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if sub.is_dir() && sub.join(fname).exists() && !name.eq_ignore_ascii_case(DEFAULT_BUS_ID) && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

pub fn state_root_from_file(state_file: &Path) -> PathBuf {
    if state_file.is_dir() {
        return state_file.to_path_buf();
    }
    let name = state_file.file_name().unwrap_or_default().to_string_lossy();
    if name.eq_ignore_ascii_case("base_state.json") {
        return state_file.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
    }
    state_file.with_file_name(format!("{name}.state"))
}

pub fn world_snapshot_path(state_root: &Path, surface: &str) -> PathBuf {
    state_root.join("worlds").join(format!("{}.world.json", sanitize_surface_name(surface).to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(sanitize_surface_name("platform 1/x"), "platform_1_x");
        assert_eq!(sanitize_bus_id("Main").unwrap(), "main");
        assert_eq!(canonical_planet("platform-3"), "space-platform");
        let root = Path::new("/s/base_state.json");
        assert_eq!(surface_state_file(root, "nauvis"), PathBuf::from("/s/base_state.json"));
        assert_eq!(surface_state_file(root, "vulcanus"), PathBuf::from("/s/planets/vulcanus/base_state.json"));
        assert_eq!(bus_state_file(root, "nauvis", "bus-2").unwrap(), PathBuf::from("/s/buses/bus-2/base_state.json"));
    }
}
