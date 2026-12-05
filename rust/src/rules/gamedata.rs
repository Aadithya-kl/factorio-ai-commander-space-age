//! 游戏数据：配方、机器、物流参数。
//!
//! 默认读取随包内嵌的 base 2.1.24 导出（rust/assets/base_2_1.json）；FAI_GAME_DATA 环境变量可指定别的导出。

use crate::core::utils::{as_f64, as_i64, lua_list, truthy, Error, Json, JsonExt, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

pub const BUNDLED_JSON: &str = include_str!("../../assets/base_2_1.json");
pub const BUNDLED_SA_JSON: &str = include_str!("../../assets/space_age_2_1.json");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Amount {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub amount: f64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
    #[serde(default)]
    pub name: String,
    pub time: f64,
    pub ingredients: Vec<Amount>,
    pub products: Vec<Amount>,
    pub categories: Vec<String>,
    #[serde(default = "default_true")]
    pub prod_ok: bool,
    #[serde(default)]
    pub surface_conditions: Vec<Json>,
    #[serde(default)]
    pub catalyst_out: IndexMap<String, f64>,
    #[serde(default)]
    pub max_productivity: Option<f64>,
    #[serde(default)]
    pub prod_bonus: f64,
}

impl Recipe {
    /// 每次合成的总产出（不含原料扣除）。prod 是产能加成（非催化产物 ×(1+prod)，受 max_productivity 封顶）。
    pub fn gross(&self, prod: f64) -> IndexMap<String, f64> {
        let mut eff = prod.max(0.0);
        if let Some(m) = self.max_productivity {
            eff = eff.min(m);
        }
        let mut out: IndexMap<String, f64> = IndexMap::new();
        let mut rem: IndexMap<String, f64> = self.catalyst_out.clone();
        for p in &self.products {
            let cat = p.amount.min(*rem.get(&p.name).unwrap_or(&0.0));
            if cat > 0.0 {
                *rem.entry(p.name.clone()).or_insert(0.0) -= cat;
            }
            let g = cat + (p.amount - cat) * (1.0 + eff);
            *out.entry(p.name.clone()).or_insert(0.0) += g;
        }
        out
    }

    /// 每次合成的净产出（产物减原料），同名物品会抵消。
    pub fn net(&self, prod: f64) -> IndexMap<String, f64> {
        let mut out = self.gross(prod);
        for i in &self.ingredients {
            *out.entry(i.name.clone()).or_insert(0.0) -= i.amount;
        }
        out
    }
}

fn default_electric() -> String {
    "electric".into()
}
fn default_one() -> f64 {
    1.0
}
fn default_basic_solid() -> Vec<String> {
    vec!["basic-solid".into()]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Machine {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub speed: f64,
    #[serde(default)]
    pub categories: Vec<String>,
    pub size: (i64, i64),
    #[serde(default)]
    pub power_w: Option<f64>,
    #[serde(default = "default_electric")]
    pub energy: String,
    #[serde(default)]
    pub mining_radius: Option<f64>,
    #[serde(default)]
    pub module_slots: i64,
    #[serde(default)]
    pub allowed: Option<Vec<String>>,
    #[serde(default)]
    pub rocket_parts_required: i64,
    #[serde(default)]
    pub base_productivity: f64,
    #[serde(default)]
    pub surface_conditions: Vec<Json>,
    #[serde(default)]
    pub heating_energy_w: f64,
    #[serde(default)]
    pub fuel_categories: Vec<String>,
    #[serde(default = "default_one")]
    pub resource_drain: f64,
    #[serde(default = "default_one")]
    pub science_drain: f64,
    #[serde(default = "default_basic_solid")]
    pub resource_categories: Vec<String>,
}

impl Machine {
    fn blank(name: &str, kind: &str, speed: f64, size: (i64, i64)) -> Machine {
        Machine {
            name: name.into(),
            kind: kind.into(),
            speed,
            categories: vec![],
            size,
            power_w: None,
            energy: "electric".into(),
            mining_radius: None,
            module_slots: 0,
            allowed: None,
            rocket_parts_required: 0,
            base_productivity: 0.0,
            surface_conditions: vec![],
            heating_energy_w: 0.0,
            fuel_categories: vec![],
            resource_drain: 1.0,
            science_drain: 1.0,
            resource_categories: default_basic_solid(),
        }
    }
}

pub const EFFECTS: [&str; 4] = ["speed", "productivity", "consumption", "pollution"];
pub const EFFECT_FLOOR: f64 = -0.8;
pub const BEACON: &str = "beacon";
pub const BEACON_SLOTS: usize = 2;
pub const BEACON_DIST_EFF: f64 = 1.5;
pub const BEACON_REACH: i64 = 3;
pub const BEACON_KW: f64 = 480.0;
#[allow(clippy::approx_constant)]
pub const BEACON_PROFILE: [f64; 100] = [
    1.0, 0.7071, 0.5773, 0.5, 0.4472, 0.4082, 0.3779, 0.3535, 0.3333, 0.3162, 0.3015, 0.2886, 0.2773, 0.2672, 0.2581,
    0.25, 0.2425, 0.2357, 0.2294, 0.2236, 0.2182, 0.2132, 0.2085, 0.2041, 0.2, 0.1961, 0.1924, 0.1889, 0.1856, 0.1825,
    0.1796, 0.1767, 0.174, 0.1714, 0.169, 0.1666, 0.1643, 0.1622, 0.1601, 0.1581, 0.1561, 0.1543, 0.1524, 0.1507,
    0.149, 0.1474, 0.1458, 0.1443, 0.1428, 0.1414, 0.14, 0.1386, 0.1373, 0.136, 0.1348, 0.1336, 0.1324, 0.1313,
    0.1301, 0.129, 0.128, 0.127, 0.1259, 0.125, 0.124, 0.123, 0.1221, 0.1212, 0.1203, 0.1195, 0.1186, 0.1178, 0.117,
    0.1162, 0.1154, 0.1147, 0.1139, 0.1132, 0.1125, 0.1118, 0.1111, 0.1104, 0.1097, 0.1091, 0.1084, 0.1078, 0.1072,
    0.1066, 0.1059, 0.1054, 0.1048, 0.1042, 0.1036, 0.1031, 0.1025, 0.102, 0.1015, 0.101, 0.1005, 0.1,
];
pub const BEACON_ALLOWED: [&str; 3] = ["speed", "consumption", "pollution"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleSpec {
    pub category: String,
    pub tier: i64,
    #[serde(default)]
    pub speed: f64,
    #[serde(default)]
    pub productivity: f64,
    #[serde(default)]
    pub consumption: f64,
    #[serde(default)]
    pub pollution: f64,
}

impl ModuleSpec {
    pub fn get(&self, k: &str) -> f64 {
        match k {
            "speed" => self.speed,
            "productivity" => self.productivity,
            "consumption" => self.consumption,
            "pollution" => self.pollution,
            _ => 0.0,
        }
    }
    pub fn nonzero(&self) -> Vec<&'static str> {
        EFFECTS.iter().copied().filter(|k| self.get(k).abs() > 1e-12).collect()
    }
}

/// 插件合计效果（已按下限截断）。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Effect {
    pub speed: f64,
    pub productivity: f64,
    pub consumption: f64,
    pub pollution: f64,
}

impl Effect {
    pub fn speed_mult(&self) -> f64 {
        1.0 + self.speed
    }
    pub fn out_mult(&self) -> f64 {
        1.0 + self.productivity
    }
    pub fn power_mult(&self) -> f64 {
        1.0 + self.consumption
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Belt {
    pub items_per_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Underground {
    pub max_distance: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InserterSpec {
    pub rotation_speed: f64,
    pub extension_speed: f64,
    pub reach: i64,
    pub electric: bool,
    #[serde(default)]
    pub belt_stack_size_bonus: i64,
    #[serde(default)]
    pub filter_count: i64,
    #[serde(default)]
    pub heating_energy_w: f64,
}

impl InserterSpec {
    pub fn items_per_s(&self, stack: i64) -> f64 {
        self.rotation_speed * 60.0 * stack as f64
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pole {
    pub supply_distance: f64,
    pub wire_distance: f64,
    pub size: (i64, i64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoilerSpec {
    pub consumption_w: f64,
    pub target_temperature: f64,
    pub water_connections: Vec<(f64, f64)>,
    pub steam_output: (f64, f64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSpec {
    pub max_power_w: f64,
    pub steam_per_s: f64,
    pub connections: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PumpSpec {
    pub water_per_s: f64,
    pub output: (f64, f64),
    pub output_direction: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerData {
    pub boiler: BoilerSpec,
    #[serde(rename = "steam-engine", alias = "steam_engine")]
    pub steam_engine: EngineSpec,
    #[serde(rename = "offshore-pump", alias = "offshore_pump")]
    pub offshore_pump: PumpSpec,
    pub steam_heat_capacity_j: f64,
    pub water_temperature: f64,
}

impl PowerData {
    pub fn steam_per_boiler(&self) -> f64 {
        let dt = self.boiler.target_temperature - self.water_temperature;
        self.boiler.consumption_w / (dt * self.steam_heat_capacity_j)
    }
}

fn default_ten() -> f64 {
    10.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resource {
    pub time: f64,
    pub category: String,
    pub products: Vec<(String, String, f64)>,
    #[serde(default)]
    pub fluid: Option<String>,
    #[serde(default = "default_ten")]
    pub fluid_amount: f64,
    #[serde(default)]
    pub infinite: bool,
}

fn d_grav() -> f64 {
    10.0
}
fn d_press() -> f64 {
    1000.0
}
fn d_mag() -> f64 {
    90.0
}
fn d_solar() -> f64 {
    100.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceProto {
    #[serde(default)]
    pub name: String,
    #[serde(default = "d_grav")]
    pub gravity: f64,
    #[serde(default = "d_press")]
    pub pressure: f64,
    #[serde(default = "d_mag")]
    pub magnetic_field: f64,
    #[serde(default = "d_solar")]
    pub solar_power: f64,
    #[serde(default)]
    pub pollutant: Option<String>,
    #[serde(default)]
    pub daytime_ticks: Option<i64>,
    #[serde(default)]
    pub properties: IndexMap<String, f64>,
}

impl SurfaceProto {
    pub fn all_properties(&self) -> IndexMap<String, f64> {
        let mut out = IndexMap::new();
        out.insert("gravity".to_string(), self.gravity);
        out.insert("pressure".to_string(), self.pressure);
        out.insert("magnetic-field".to_string(), self.magnetic_field);
        out.insert("solar-power".to_string(), self.solar_power);
        for (k, v) in &self.properties {
            out.insert(k.clone(), *v);
        }
        out
    }
}

fn d_stack() -> i64 {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemProto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub spoil_ticks: i64,
    #[serde(default)]
    pub spoil_result: Option<String>,
    #[serde(default)]
    pub fuel_category: Option<String>,
    #[serde(default)]
    pub fuel_value_j: f64,
    #[serde(default)]
    pub rocket_lift_weight: Option<f64>,
    #[serde(default = "d_stack")]
    pub stack_size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TileProto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub fluid: Option<String>,
    #[serde(default)]
    pub collision_layers: Vec<String>,
    #[serde(default)]
    pub fill_item: Option<String>,
    #[serde(default)]
    pub overlay_item: Option<String>,
    #[serde(default)]
    pub supports_rail_support: bool,
}

fn d_size22() -> (i64, i64) {
    (2, 2)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurretProto {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default = "d_size22")]
    pub size: (i64, i64),
    #[serde(default)]
    pub range: f64,
    #[serde(default)]
    pub min_range: f64,
    #[serde(default)]
    pub power_w: Option<f64>,
    #[serde(default)]
    pub ammo_categories: Vec<String>,
    #[serde(default)]
    pub heating_energy_w: f64,
    #[serde(default)]
    pub surface_conditions: Vec<Json>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameData {
    pub game_version: String,
    pub mods: Vec<String>,
    pub recipes: IndexMap<String, Recipe>,
    pub machines: IndexMap<String, Machine>,
    pub resources: IndexMap<String, Resource>,
    pub belts: IndexMap<String, Belt>,
    pub undergrounds: IndexMap<String, Underground>,
    pub inserters: IndexMap<String, InserterSpec>,
    pub poles: IndexMap<String, Pole>,
    pub sizes: IndexMap<String, (i64, i64)>,
    pub fuel_values: IndexMap<String, f64>,
    pub power: PowerData,
    pub lab_inputs: Vec<String>,
    pub electric_entities: Vec<String>,
    #[serde(default)]
    pub modules: IndexMap<String, ModuleSpec>,
    #[serde(default)]
    pub sa_machines: IndexMap<String, Machine>,
    #[serde(default)]
    pub sa_inserters: IndexMap<String, InserterSpec>,
    #[serde(default)]
    pub sa_turrets: IndexMap<String, TurretProto>,
    #[serde(default)]
    pub surfaces: IndexMap<String, SurfaceProto>,
    #[serde(default)]
    pub items: IndexMap<String, ItemProto>,
    #[serde(default)]
    pub tiles: IndexMap<String, TileProto>,
}

const EXTRA_SIZES: &[(&str, (i64, i64))] = &[
    ("decider-combinator", (1, 2)), ("arithmetic-combinator", (1, 2)), ("constant-combinator", (1, 1)),
    ("roboport", (4, 4)), ("passive-provider-chest", (1, 1)), ("storage-chest", (1, 1)),
    ("requester-chest", (1, 1)), ("active-provider-chest", (1, 1)), ("buffer-chest", (1, 1)),
    ("asteroid-collector", (3, 3)), ("crusher", (2, 3)),
    ("space-platform-hub", (8, 8)), ("cargo-bay", (4, 4)), ("thruster", (4, 5)),
    ("cargo-landing-pad", (8, 8)), ("electric-furnace", (3, 3)), ("beacon", (3, 3)),
    ("nuclear-reactor", (5, 5)), ("heat-pipe", (1, 1)), ("heat-exchanger", (3, 2)),
    ("steam-turbine", (3, 5)), ("centrifuge", (3, 3)), ("steel-chest", (1, 1)),
    ("straight-rail", (2, 2)), ("half-diagonal-rail", (2, 2)),
    ("curved-rail-a", (4, 4)), ("curved-rail-b", (4, 4)),
    ("elevated-straight-rail", (2, 2)), ("elevated-half-diagonal-rail", (2, 2)),
    ("elevated-curved-rail-a", (4, 4)), ("elevated-curved-rail-b", (4, 4)),
    ("rail-ramp", (2, 16)), ("rail-support", (3, 3)),
    ("train-stop", (2, 2)), ("rail-signal", (1, 1)), ("rail-chain-signal", (1, 1)),
    ("locomotive", (2, 6)), ("cargo-wagon", (2, 6)), ("fluid-wagon", (2, 6)),
    ("gun-turret", (2, 2)), ("laser-turret", (2, 2)), ("flamethrower-turret", (2, 3)),
    ("stone-wall", (1, 1)), ("gate", (1, 1)), ("radar", (3, 3)), ("land-mine", (1, 1)),
    ("tesla-turret", (4, 4)), ("rocket-turret", (3, 3)),
    ("railgun-turret", (3, 5)), ("artillery-turret", (3, 3)),
    ("lightning-rod", (1, 1)), ("lightning-collector", (2, 2)),
    ("foundry", (5, 5)), ("electromagnetic-plant", (4, 4)), ("cryogenic-plant", (5, 5)),
    ("biochamber", (3, 3)), ("recycler", (2, 4)), ("captive-biter-spawner", (5, 5)),
    ("big-mining-drill", (5, 5)), ("biolab", (5, 5)), ("agricultural-tower", (3, 3)),
    ("heating-tower", (3, 3)), ("fusion-reactor", (6, 6)), ("fusion-generator", (3, 5)),
    ("stack-inserter", (1, 1)),
];

const EXTRA_ELECTRIC: &[&str] = &[
    "decider-combinator", "arithmetic-combinator", "solar-panel", "accumulator", "beacon",
    "steam-turbine", "laser-turret", "radar",
    "foundry", "electromagnetic-plant", "cryogenic-plant", "recycler", "crusher",
    "big-mining-drill", "biolab", "agricultural-tower", "stack-inserter",
    "tesla-turret", "railgun-turret", "fusion-reactor", "fusion-generator",
    "lightning-rod", "lightning-collector", "asteroid-collector",
];

impl GameData {
    /// 加载后补全：补名字、补家族尺寸与额外实体尺寸/用电实体。
    pub fn post_init(&mut self) {
        for (k, r) in self.recipes.iter_mut() {
            r.name = k.clone();
        }
        for (k, m) in self.machines.iter_mut() {
            m.name = k.clone();
        }
        for (k, m) in self.sa_machines.iter_mut() {
            m.name = k.clone();
        }
        for (k, t) in self.sa_turrets.iter_mut() {
            t.name = k.clone();
        }
        for (k, s) in self.surfaces.iter_mut() {
            s.name = k.clone();
        }
        for (k, i) in self.items.iter_mut() {
            i.name = k.clone();
        }
        for (k, t) in self.tiles.iter_mut() {
            t.name = k.clone();
        }
        for base in ["transport-belt", "underground-belt", "splitter"] {
            if let Some(sz) = self.sizes.get(base).copied() {
                for tier in ["fast-", "express-", "turbo-"] {
                    self.sizes.entry(format!("{}{}", tier, base)).or_insert(sz);
                }
            }
        }
        for (name, size) in EXTRA_SIZES {
            self.sizes.entry(name.to_string()).or_insert(*size);
        }
        self.fuel_values.entry("uranium-fuel-cell".into()).or_insert(8_000_000_000.0);
        for name in EXTRA_ELECTRIC {
            if !self.electric_entities.iter().any(|e| e == name) {
                self.electric_entities.push(name.to_string());
            }
        }
    }

    pub fn from_json_str(text: &str) -> Result<GameData> {
        let mut d: GameData = serde_json::from_str(text).map_err(|e| Error::Value(format!("游戏数据解析失败：{}", e)))?;
        d.post_init();
        Ok(d)
    }

    // ---- 插件 ----

    pub fn module_fits(&self, module: &str, machine: &str, recipe: Option<&str>) -> bool {
        let (Some(md), Some(m)) = (self.modules.get(module), self.machine_of(machine)) else {
            return false;
        };
        if m.module_slots <= 0 {
            return false;
        }
        for k in md.nonzero() {
            if let Some(al) = &m.allowed {
                if !al.iter().any(|a| a == k) {
                    return false;
                }
            }
            if k == "productivity" {
                if let Some(r) = recipe.filter(|r| !r.is_empty()) {
                    if let Some(rr) = self.recipes.get(r) {
                        if !rr.prod_ok {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    pub fn beacon_profile(count: usize) -> f64 {
        if count == 0 {
            0.0
        } else if count <= BEACON_PROFILE.len() {
            BEACON_PROFILE[count - 1]
        } else {
            BEACON_PROFILE[BEACON_PROFILE.len() - 1]
        }
    }

    pub fn can_beacon(&self, machine: &str) -> bool {
        self.machine_of(machine)
            .map(|m| m.module_slots > 0 && m.allowed.as_ref().map(|a| a.iter().any(|x| x == "speed")).unwrap_or(true))
            .unwrap_or(false)
    }

    pub fn beacon_module_fits(&self, module: &str) -> bool {
        match self.modules.get(module) {
            Some(m) if m.category == "speed" || m.category == "efficiency" => {
                m.nonzero().iter().all(|k| BEACON_ALLOWED.contains(k))
            }
            _ => false,
        }
    }

    pub fn pick_beacon_modules(&self, available: &[String], policy: &str) -> Vec<String> {
        if policy == "none" || available.is_empty() {
            return vec![];
        }
        let cat = if policy == "efficiency" { "efficiency" } else { "speed" };
        match self.best_module(cat, available) {
            Some(b) if self.beacon_module_fits(&b) => vec![b; BEACON_SLOTS],
            _ => vec![],
        }
    }

    /// 一台机器装这些插件（外加 beacons 座插件塔）的合计效果。
    /// beacon_modules：每座塔同一组（`per_beacon=None`）或逐塔给定（`per_beacon=Some`）。
    pub fn effect(
        &self,
        modules: &[String],
        machine: Option<&str>,
        recipe: Option<&str>,
        beacon_modules: &[String],
        per_beacon: Option<&[Vec<String>]>,
        beacons: usize,
    ) -> Result<Effect> {
        let mut tot: IndexMap<&str, f64> = EFFECTS.iter().map(|k| (*k, 0.0)).collect();
        let m_obj = machine.and_then(|m| self.machine_of(m));
        if let Some(m) = m_obj {
            if m.base_productivity != 0.0 {
                tot["productivity"] += m.base_productivity;
            }
        }
        let rec = recipe.filter(|r| !r.is_empty()).and_then(|r| self.recipes.get(r));
        if let Some(r) = rec {
            if r.prod_bonus != 0.0 {
                tot["productivity"] += r.prod_bonus;
            }
        }
        for name in modules {
            let md = self.modules.get(name).ok_or_else(|| Error::Key(format!("没有插件数据: {}", name)))?;
            if let Some(mach) = machine {
                if !self.module_fits(name, mach, recipe) {
                    return Err(Error::Value(format!(
                        "{} 不能装进 {}{}",
                        name,
                        mach,
                        recipe.map(|r| format!("（配方 {}）", r)).unwrap_or_default()
                    )));
                }
            }
            for k in EFFECTS {
                tot[k] += md.get(k);
            }
        }
        let has_bm = per_beacon.map(|p| !p.is_empty()).unwrap_or(!beacon_modules.is_empty());
        if beacons > 0 && has_bm && machine.map(|m| self.can_beacon(m)).unwrap_or(true) {
            let per: Vec<Vec<String>> = match per_beacon {
                Some(p) => p.iter().take(beacons).cloned().collect(),
                None => vec![beacon_modules.to_vec(); beacons],
            };
            let mut btot: IndexMap<&str, f64> = BEACON_ALLOWED.iter().map(|k| (*k, 0.0)).collect();
            for bms in &per {
                if bms.len() > BEACON_SLOTS {
                    return Err(Error::Value(format!("插件塔只有 {} 个槽，给了 {} 个", BEACON_SLOTS, bms.len())));
                }
                for name in bms {
                    if name.is_empty() {
                        continue;
                    }
                    let md = self.modules.get(name).ok_or_else(|| Error::Key(format!("没有插件数据: {}", name)))?;
                    if !self.beacon_module_fits(name) {
                        return Err(Error::Value(format!("{} 不能放进插件塔", name)));
                    }
                    for k in BEACON_ALLOWED {
                        btot[k] += md.get(k);
                    }
                }
            }
            let mult = BEACON_DIST_EFF * Self::beacon_profile(per.len());
            for k in BEACON_ALLOWED {
                if let Some(m) = m_obj {
                    if let Some(al) = &m.allowed {
                        if !al.iter().any(|a| a == k) {
                            continue;
                        }
                    }
                }
                let raw = btot[k] * mult;
                let adj = if raw >= 0.0 { 1e-9 } else { -1e-9 };
                tot[k] += (raw * 10000.0 + adj).trunc() / 10000.0;
            }
        }
        for k in ["speed", "consumption", "pollution"] {
            tot[k] = tot[k].max(EFFECT_FLOOR);
        }
        tot["productivity"] = tot["productivity"].max(0.0);
        if let Some(r) = rec {
            if let Some(mp) = r.max_productivity {
                tot["productivity"] = tot["productivity"].min(mp);
            }
        }
        Ok(Effect { speed: tot["speed"], productivity: tot["productivity"], consumption: tot["consumption"], pollution: tot["pollution"] })
    }

    pub fn best_module(&self, category: &str, available: &[String]) -> Option<String> {
        available
            .iter()
            .filter(|n| self.modules.get(*n).map(|m| m.category == category).unwrap_or(false))
            .max_by(|a, b| {
                let (ta, tb) = (self.modules[*a].tier, self.modules[*b].tier);
                ta.cmp(&tb).then_with(|| a.cmp(b))
            })
            .cloned()
    }

    pub fn pick_modules(&self, machine: &str, recipe: Option<&str>, policy: &str, available: &[String]) -> Result<Vec<String>> {
        let Some(m) = self.machine_of(machine) else { return Ok(vec![]) };
        if policy == "none" || m.module_slots <= 0 || available.is_empty() {
            return Ok(vec![]);
        }
        let order: &[&str] = match policy {
            "speed" => &["speed"],
            "efficiency" => &["efficiency"],
            "prod" => &["productivity", "speed"],
            _ => return Err(Error::Value(format!("插件策略只能是 none/speed/prod/efficiency，不是 {}", policy))),
        };
        for cat in order {
            if let Some(best) = self.best_module(cat, available) {
                if self.module_fits(&best, machine, recipe) {
                    return Ok(vec![best; m.module_slots as usize]);
                }
            }
        }
        Ok(vec![])
    }

    // ---- 查询 ----

    pub fn machine_of(&self, name: &str) -> Option<&Machine> {
        self.machines.get(name).or_else(|| self.sa_machines.get(name))
    }

    pub fn inserter_of(&self, name: &str) -> Option<&InserterSpec> {
        self.inserters.get(name).or_else(|| self.sa_inserters.get(name))
    }

    pub fn surface_properties(&self, surface: &str) -> IndexMap<String, f64> {
        let key = surface.trim();
        let sp = self.surfaces.get(key).or_else(|| self.surfaces.get(&super::surface_ctx::canonical_planet(key)));
        match sp {
            Some(s) => s.all_properties(),
            None => super::surface_ctx::planet_profile(key).default_properties.clone(),
        }
    }

    pub fn conditions_met(&self, conditions: &[Json], surface: &str) -> bool {
        if conditions.is_empty() {
            return true;
        }
        let props = self.surface_properties(surface);
        for c in conditions {
            let prop = c.string_or("property", "");
            if prop.is_empty() {
                continue;
            }
            let val = *props.get(&prop).unwrap_or(&0.0);
            if let Some(lo) = c.opt("min").and_then(as_f64) {
                if val < lo - 1e-9 {
                    return false;
                }
            }
            if let Some(hi) = c.opt("max").and_then(as_f64) {
                if val > hi + 1e-9 {
                    return false;
                }
            }
        }
        true
    }

    pub fn machines_for_surface(&self, surface: &str, include_sa: bool) -> IndexMap<String, Machine> {
        let mut pool: IndexMap<String, Machine> = self.machines.clone();
        if include_sa {
            for (k, v) in &self.sa_machines {
                pool.insert(k.clone(), v.clone());
            }
        }
        pool.into_iter().filter(|(_, m)| self.conditions_met(&m.surface_conditions, surface)).collect()
    }

    pub fn recipe_allowed_on(&self, recipe: &str, surface: &str) -> bool {
        self.recipes.get(recipe).map(|r| self.conditions_met(&r.surface_conditions, surface)).unwrap_or(false)
    }

    pub fn net_product_rate(&self, recipe: &Recipe, item: &str, prod_bonus: f64, speed: f64) -> f64 {
        if recipe.time <= 0.0 {
            return 0.0;
        }
        recipe.net(prod_bonus).get(item).copied().unwrap_or(0.0) * speed / recipe.time
    }

    pub fn raw_resources_for_surface(&self, surface: &str) -> BTreeSet<String> {
        let mut out = self.raw_resources();
        if let Some(f) = &super::surface_ctx::planet_profile(surface).offshore_fluid {
            out.insert(f.clone());
        }
        out
    }

    pub fn size_of(&self, name: &str) -> Result<(i64, i64)> {
        if let Some(s) = self.sizes.get(name) {
            return Ok(*s);
        }
        if let Some(m) = self.machines.get(name) {
            return Ok(m.size);
        }
        if let Some(m) = self.sa_machines.get(name) {
            return Ok(m.size);
        }
        if let Some(t) = self.sa_turrets.get(name) {
            return Ok(t.size);
        }
        Err(Error::Key(format!("没有实体尺寸数据: {}", name)))
    }

    pub fn has_size(&self, name: &str) -> bool {
        self.size_of(name).is_ok()
    }

    pub fn is_electric(&self, name: &str) -> bool {
        self.electric_entities.iter().any(|e| e == name)
    }

    pub fn is_fluid(&self, name: &str) -> bool {
        if name == "fusion-plasma" {
            return true;
        }
        for r in self.recipes.values() {
            for a in r.ingredients.iter().chain(r.products.iter()) {
                if a.name == name {
                    return a.kind == "fluid";
                }
            }
        }
        false
    }

    pub fn raw_resources(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        out.insert("water".to_string());
        for r in self.resources.values() {
            for (_, n, _) in &r.products {
                out.insert(n.clone());
            }
        }
        out
    }

    pub fn belt_for_rate(&self, rate: f64) -> String {
        let mut v: Vec<(&String, &Belt)> = self.belts.iter().collect();
        v.sort_by(|a, b| a.1.items_per_s.partial_cmp(&b.1.items_per_s).unwrap_or(std::cmp::Ordering::Equal));
        for (n, b) in &v {
            if b.items_per_s >= rate {
                return (*n).clone();
            }
        }
        self.belts
            .iter()
            .max_by(|a, b| a.1.items_per_s.partial_cmp(&b.1.items_per_s).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| "transport-belt".into())
    }

    pub fn belt_by_throughput(&self, items_per_s: f64) -> Result<String> {
        for (n, b) in &self.belts {
            if (b.items_per_s - items_per_s).abs() < 1e-6 {
                return Ok(n.clone());
            }
        }
        let mut have: Vec<f64> = self.belts.values().map(|b| b.items_per_s).collect();
        have.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Err(Error::Key(format!("本游戏数据里没有 {}/s 的传送带（有 {:?}）", items_per_s, have)))
    }

    pub fn underground_for(&self, belt: &str) -> Result<String> {
        Ok(match belt {
            "transport-belt" => "underground-belt",
            "fast-transport-belt" => "fast-underground-belt",
            "express-transport-belt" => "express-underground-belt",
            "turbo-transport-belt" => "turbo-underground-belt",
            other => return Err(Error::Key(other.to_string())),
        }
        .into())
    }

    pub fn splitter_for(&self, belt: &str) -> Result<String> {
        Ok(match belt {
            "transport-belt" => "splitter",
            "fast-transport-belt" => "fast-splitter",
            "express-transport-belt" => "express-splitter",
            "turbo-transport-belt" => "turbo-splitter",
            other => return Err(Error::Key(other.to_string())),
        }
        .into())
    }

    /// 原版 2.1（无太空时代）发射卫星换白瓶：(载荷物品, 每发白瓶数, 每发所需火箭零件数)。
    pub fn vanilla_space_science(&self) -> Option<(String, i64, i64)> {
        if !self.recipes.contains_key("satellite") || !self.recipes.contains_key("rocket-part") {
            return None;
        }
        if self.recipes.contains_key("space-platform-foundation") {
            return None;
        }
        let parts = self.machines.get("rocket-silo").map(|s| s.rocket_parts_required).filter(|p| *p > 0).unwrap_or(100);
        Some(("satellite".into(), 1000, parts))
    }
}

pub fn load_game_data(path: Option<&std::path::Path>) -> Result<GameData> {
    if let Some(p) = path {
        return GameData::from_json_str(&std::fs::read_to_string(p)?);
    }
    if let Ok(p) = std::env::var("FAI_GAME_DATA") {
        if !p.is_empty() {
            return GameData::from_json_str(&std::fs::read_to_string(p)?);
        }
    }
    GameData::from_json_str(BUNDLED_JSON)
}

/// 内置原版数据（进程内缓存）。
pub fn bundled() -> Arc<GameData> {
    static D: OnceLock<Arc<GameData>> = OnceLock::new();
    D.get_or_init(|| Arc::new(GameData::from_json_str(BUNDLED_JSON).expect("内置游戏数据损坏"))).clone()
}

pub fn bundled_space_age() -> Arc<GameData> {
    static D: OnceLock<Arc<GameData>> = OnceLock::new();
    D.get_or_init(|| Arc::new(GameData::from_json_str(BUNDLED_SA_JSON).expect("内置太空时代数据损坏"))).clone()
}

pub fn load_bundled(space_age: bool) -> Arc<GameData> {
    if space_age {
        bundled_space_age()
    } else {
        bundled()
    }
}

// ---------------------------------------------------------------------------
// overlay_live：把游戏里导出的真实数据盖到内置数据上
// ---------------------------------------------------------------------------

fn sa_machine_defaults(name: &str) -> Json {
    match name {
        "foundry" => serde_json::json!({"base_productivity": 0.5, "heating_energy_w": 300000.0}),
        "electromagnetic-plant" => serde_json::json!({"base_productivity": 0.5, "heating_energy_w": 100000.0}),
        "cryogenic-plant" => serde_json::json!({"base_productivity": 0.0, "heating_energy_w": 100000.0}),
        "biochamber" => serde_json::json!({"base_productivity": 0.5, "energy": "burner", "fuel_categories": ["nutrients"], "heating_energy_w": 100000.0}),
        "recycler" => serde_json::json!({"heating_energy_w": 100000.0}),
        "big-mining-drill" => serde_json::json!({"resource_drain": 0.5, "heating_energy_w": 200000.0}),
        "biolab" => serde_json::json!({"science_drain": 0.5}),
        "agricultural-tower" => serde_json::json!({"heating_energy_w": 100000.0}),
        _ => serde_json::json!({}),
    }
}

fn sa_inserter_defaults(name: &str) -> Option<Json> {
    match name {
        "stack-inserter" => Some(serde_json::json!({"extension_speed": 0.1, "reach": 1, "electric": true,
            "belt_stack_size_bonus": 3, "filter_count": 5, "heating_energy_w": 50000.0})),
        _ => None,
    }
}

pub fn parse_surface_conditions(raw: &Json) -> Vec<Json> {
    let mut out = Vec::new();
    for item in lua_list(raw) {
        if item.is_object() && item.key("property").map(truthy).unwrap_or(false) {
            let mut m = serde_json::Map::new();
            m.insert("property".into(), Value::String(item.string_or("property", "")));
            if let Some(v) = item.opt("min").and_then(as_f64) {
                m.insert("min".into(), serde_json::json!(v));
            }
            if let Some(v) = item.opt("max").and_then(as_f64) {
                m.insert("max".into(), serde_json::json!(v));
            }
            out.push(Value::Object(m));
        }
    }
    out
}

fn parse_catalyst_out(raw: &Json) -> IndexMap<String, f64> {
    let mut out = IndexMap::new();
    match raw {
        Value::Object(m) => {
            for (k, v) in m {
                if let Some(f) = as_f64(v) {
                    if f > 0.0 {
                        out.insert(k.clone(), f);
                    }
                }
            }
        }
        Value::Array(a) => {
            for pair in a {
                let p = lua_list(pair);
                if p.len() >= 2 {
                    let f = as_f64(&p[1]).unwrap_or(0.0);
                    if f > 0.0 {
                        *out.entry(crate::core::utils::as_str_lossy(&p[0])).or_insert(0.0) += f;
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn str_list(v: Option<&Json>) -> Vec<String> {
    v.map(|x| lua_list(x).iter().map(crate::core::utils::as_str_lossy).collect()).unwrap_or_default()
}

fn apply_machine_sa_fields(t: &mut Machine, m: &Json) {
    if let Some(v) = m.opt("bp").and_then(as_f64) {
        t.base_productivity = v;
    }
    if let Some(sc) = m.opt("sc") {
        t.surface_conditions = parse_surface_conditions(sc);
    }
    if let Some(v) = m.opt("heat_w").and_then(as_f64) {
        t.heating_energy_w = v;
    }
    let fuel = str_list(m.key("fuel_cats"));
    if !fuel.is_empty() {
        t.fuel_categories = fuel.clone();
    }
    match m.key("energy").and_then(|v| v.as_str()) {
        Some(e @ ("electric" | "burner")) => t.energy = e.into(),
        _ => {
            if !fuel.is_empty() && t.kind != "mining-drill" {
                t.energy = "burner".into();
            }
        }
    }
    if let Some(v) = m.opt("drain").and_then(as_f64) {
        if t.kind == "lab" {
            t.science_drain = v;
        } else {
            t.resource_drain = v;
        }
    }
    let res = str_list(m.key("res_cats"));
    if !res.is_empty() {
        t.resource_categories = res;
    } else if t.kind == "mining-drill" && !t.categories.is_empty() {
        t.resource_categories = t.categories.clone();
    }
    if let Some(v) = m.opt("w").and_then(as_f64) {
        t.power_w = Some(v);
    }
}

fn amounts(v: Option<&Json>) -> Vec<Amount> {
    v.map(|x| {
        lua_list(x)
            .iter()
            .map(|t| {
                let a = lua_list(t);
                Amount {
                    kind: a.first().map(crate::core::utils::as_str_lossy).unwrap_or_default(),
                    name: a.get(1).map(crate::core::utils::as_str_lossy).unwrap_or_default(),
                    amount: a.get(2).and_then(as_f64).unwrap_or(0.0),
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

fn size_from(v: Option<&Json>, fallback: (i64, i64)) -> (i64, i64) {
    let s = v.map(lua_list).unwrap_or(&[]);
    if s.len() >= 2 {
        (as_i64(&s[0]).unwrap_or(fallback.0), as_i64(&s[1]).unwrap_or(fallback.1))
    } else {
        fallback
    }
}

fn opt_str(v: Option<&Json>) -> Option<String> {
    v.filter(|x| truthy(x)).map(crate::core::utils::as_str_lossy)
}

/// Mod export_prototypes 各类结果（键与 overlay_live 参数同名）。
#[derive(Default, Clone)]
pub struct LiveExport {
    pub recipes: Option<Json>,
    pub machines: Option<Json>,
    pub logistics: Option<Json>,
    pub modules: Option<Json>,
    pub resources: Option<Json>,
    pub sa_entities: Option<Json>,
    pub surfaces: Option<Json>,
    pub items: Option<Json>,
    pub tiles: Option<Json>,
}

fn entries(v: &Option<Json>) -> Vec<(String, Json)> {
    match v {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => vec![],
    }
}

pub fn overlay_live(base: &GameData, live: &LiveExport) -> GameData {
    let mut d = base.clone();
    for (name, r) in entries(&live.recipes) {
        let ing = amounts(r.key("i"));
        let mut prod = amounts(r.key("p"));
        if name == "uranium-processing"
            && prod.len() == 2
            && prod.iter().all(|p| (p.amount - 1.0).abs() < 1e-6)
            && base.recipes.contains_key(&name)
        {
            prod = base.recipes[&name].products.clone();
        }
        let cats = str_list(r.key("c"));
        d.recipes.insert(
            name.clone(),
            Recipe {
                name: name.clone(),
                time: r.f64_or("t", 0.0),
                ingredients: ing,
                products: prod,
                categories: cats,
                prod_ok: !r.truthy_key("np"),
                surface_conditions: parse_surface_conditions(r.key("sc").unwrap_or(&Value::Null)),
                catalyst_out: parse_catalyst_out(r.key("cat").unwrap_or(&Value::Null)),
                max_productivity: r.opt("max_prod").and_then(as_f64),
                prod_bonus: r.or_else("pb", &Value::Null).as_f64().unwrap_or(0.0),
            },
        );
    }
    for (name, m) in entries(&live.machines) {
        if let Some(t) = d.machines.get_mut(&name) {
            t.speed = m.f64_or("speed", t.speed);
            let cats = str_list(m.key("cats"));
            if !cats.is_empty() {
                t.categories = cats;
            }
            if let Some(s) = m.opt("slots").and_then(as_i64) {
                t.module_slots = s;
            }
            if let Some(al) = m.key("allowed") {
                if al.is_array() || al.is_object() {
                    let mut v = str_list(Some(al));
                    v.sort();
                    t.allowed = Some(v);
                }
            }
            if m.truthy_key("rpr") {
                t.rocket_parts_required = m.i64_or("rpr", 0);
            }
            apply_machine_sa_fields(t, &m);
        } else {
            let fb = d.sizes.get(&name).copied().unwrap_or((3, 3));
            let size = size_from(m.key("size"), fb);
            d.sizes.entry(name.clone()).or_insert(size);
            let cats = str_list(m.key("cats"));
            let allowed = match m.key("allowed") {
                Some(al) if al.is_array() || al.is_object() => {
                    let mut v = str_list(Some(al));
                    v.sort();
                    Some(v)
                }
                _ => None,
            };
            let defs = sa_machine_defaults(&name);
            let mtype = opt_str(m.key("type")).unwrap_or_else(|| "assembling-machine".into());
            let mut mach = Machine::blank(&name, &mtype, m.f64_or("speed", 1.0), size);
            mach.categories = cats.clone();
            mach.power_w = m.opt("w").and_then(as_f64);
            mach.energy = defs.string_or("energy", "electric");
            mach.mining_radius = m.opt("radius").and_then(as_f64);
            mach.module_slots = m.i64_or("slots", 0);
            mach.allowed = allowed;
            mach.rocket_parts_required = m.opt("rpr").and_then(as_i64).unwrap_or(0);
            mach.base_productivity = defs.f64_or("base_productivity", 0.0);
            mach.heating_energy_w = defs.f64_or("heating_energy_w", 0.0);
            mach.fuel_categories = str_list(defs.key("fuel_categories"));
            mach.resource_drain = defs.f64_or("resource_drain", 1.0);
            mach.science_drain = defs.f64_or("science_drain", 1.0);
            mach.resource_categories = if mtype == "mining-drill" && !cats.is_empty() { cats } else { default_basic_solid() };
            apply_machine_sa_fields(&mut mach, &m);
            d.sa_machines.insert(name.clone(), mach);
        }
        for pack in str_list(m.key("lab_inputs")) {
            if !pack.is_empty() && !d.lab_inputs.contains(&pack) {
                d.lab_inputs.push(pack);
            }
        }
    }
    for (name, mo) in entries(&live.modules) {
        let eff = mo.key("eff").cloned().unwrap_or(Value::Null);
        d.modules.insert(
            name,
            ModuleSpec {
                category: mo.string_or("cat", ""),
                tier: mo.i64_or("tier", 0),
                speed: eff.f64_or("speed", 0.0),
                productivity: eff.f64_or("productivity", 0.0),
                consumption: eff.f64_or("consumption", 0.0),
                pollution: eff.f64_or("pollution", 0.0),
            },
        );
    }
    let logi = live.logistics.clone().unwrap_or(Value::Null);
    if let Some(Value::Object(belts)) = logi.key("belts") {
        for (name, b) in belts {
            if let Some(bb) = d.belts.get_mut(name) {
                bb.items_per_s = b.f64_or("items_per_s", bb.items_per_s);
            } else if b.truthy_key("items_per_s") {
                d.belts.insert(name.clone(), Belt { items_per_s: b.f64_or("items_per_s", 0.0) });
            }
        }
    }
    if let Some(Value::Object(ugs)) = logi.key("undergrounds") {
        for (name, u) in ugs {
            if u.truthy_key("max") {
                d.undergrounds.insert(name.clone(), Underground { max_distance: u.i64_or("max", 0) });
            }
        }
    }
    if let Some(Value::Object(ins)) = logi.key("inserters") {
        for (name, i) in ins {
            if let Some(t) = d.inserters.get_mut(name) {
                if i.truthy_key("rot") {
                    t.rotation_speed = i.f64_or("rot", t.rotation_speed);
                }
                if let Some(v) = i.opt("stack_bonus").and_then(as_i64) {
                    t.belt_stack_size_bonus = v;
                }
                if let Some(v) = i.opt("filters").and_then(as_i64) {
                    t.filter_count = v;
                }
                if let Some(v) = i.opt("heat_w").and_then(as_f64) {
                    t.heating_energy_w = v;
                }
            } else if i.truthy_key("rot") || sa_inserter_defaults(name).is_some() {
                let defs = sa_inserter_defaults(name).unwrap_or(Value::Null);
                d.sa_inserters.insert(
                    name.clone(),
                    InserterSpec {
                        rotation_speed: i.f64_or("rot", 0.04),
                        extension_speed: i.f64_or("ext", defs.f64_or("extension_speed", 0.1)),
                        reach: i.i64_or("reach", defs.i64_or("reach", 1)),
                        electric: i.opt("electric").map(truthy).unwrap_or_else(|| defs.opt("electric").map(truthy).unwrap_or(true)),
                        belt_stack_size_bonus: i.i64_or("stack_bonus", defs.i64_or("belt_stack_size_bonus", 0)),
                        filter_count: i.i64_or("filters", defs.i64_or("filter_count", 0)),
                        heating_energy_w: i.f64_or("heat_w", defs.f64_or("heating_energy_w", 0.0)),
                    },
                );
            }
        }
    }
    for (name, res) in entries(&live.resources) {
        let raw_p = res.opt("p").or_else(|| res.key("products")).map(lua_list).unwrap_or(&[]);
        let prods: Vec<(String, String, f64)> = raw_p
            .iter()
            .map(|t| {
                let a = lua_list(t);
                (
                    a.first().map(crate::core::utils::as_str_lossy).unwrap_or_default(),
                    a.get(1).map(crate::core::utils::as_str_lossy).unwrap_or_default(),
                    a.get(2).and_then(as_f64).unwrap_or(0.0),
                )
            })
            .collect();
        d.resources.insert(
            name,
            Resource {
                time: res.opt("t").or_else(|| res.opt("time")).and_then(as_f64).unwrap_or(1.0),
                category: res.opt("cat").or_else(|| res.opt("category")).map(crate::core::utils::as_str_lossy).unwrap_or_else(|| "basic-solid".into()),
                products: prods,
                fluid: opt_str(res.key("fluid")),
                fluid_amount: res.f64_or("fluid_amount", 10.0),
                infinite: res.opt("inf").or_else(|| res.opt("infinite")).map(truthy).unwrap_or(false),
            },
        );
    }
    for (name, ent) in entries(&live.sa_entities) {
        let fb = d.sizes.get(&name).copied().unwrap_or((2, 2));
        let size = size_from(ent.key("size"), fb);
        d.sizes.entry(name.clone()).or_insert(size);
        let etype = ent.string_or("type", "");
        if ["ammo-turret", "electric-turret", "fluid-turret", "artillery-turret"].contains(&etype.as_str()) || ent.opt("range").is_some() {
            d.sa_turrets.insert(
                name.clone(),
                TurretProto {
                    name: name.clone(),
                    kind: etype.clone(),
                    size,
                    range: ent.f64_or("range", 0.0),
                    min_range: ent.f64_or("min_range", 0.0),
                    power_w: ent.opt("w").and_then(as_f64),
                    ammo_categories: str_list(ent.key("ammo_cats")),
                    heating_energy_w: ent.f64_or("heat_w", 0.0),
                    surface_conditions: parse_surface_conditions(ent.key("sc").unwrap_or(&Value::Null)),
                },
            );
        } else if ["agricultural-tower", "assembling-machine", "furnace", "lab", "mining-drill"].contains(&etype.as_str())
            && !d.machines.contains_key(&name)
            && !d.sa_machines.contains_key(&name)
        {
            let defs = sa_machine_defaults(&name);
            let mut mach = Machine::blank(&name, &etype, ent.f64_or("speed", 1.0), size);
            mach.categories = str_list(ent.key("cats"));
            mach.power_w = ent.opt("w").and_then(as_f64);
            mach.energy = defs.string_or("energy", "electric");
            mach.module_slots = ent.i64_or("slots", 0);
            mach.base_productivity = defs.f64_or("base_productivity", 0.0);
            mach.heating_energy_w = defs.f64_or("heating_energy_w", 0.0);
            apply_machine_sa_fields(&mut mach, &ent);
            d.sa_machines.insert(name.clone(), mach);
        }
        if ent.truthy_key("electric") && !d.electric_entities.contains(&name) {
            d.electric_entities.push(name.clone());
        }
    }
    for (name, s) in entries(&live.surfaces) {
        let props: IndexMap<String, f64> = match s.key("properties") {
            Some(Value::Object(m)) => m.iter().filter_map(|(k, v)| as_f64(v).map(|f| (k.clone(), f))).collect(),
            _ => IndexMap::new(),
        };
        let pget = |k: &str, d: f64| *props.get(k).unwrap_or(&d);
        d.surfaces.insert(
            name.clone(),
            SurfaceProto {
                name: name.clone(),
                gravity: s.f64_or("gravity", pget("gravity", 10.0)),
                pressure: s.f64_or("pressure", pget("pressure", 1000.0)),
                magnetic_field: s.f64_or("magnetic_field", pget("magnetic-field", 90.0)),
                solar_power: s.f64_or("solar_power", pget("solar-power", 100.0)),
                pollutant: opt_str(s.key("pollutant")),
                daytime_ticks: s.opt("daytime_ticks").and_then(as_i64),
                properties: props.clone(),
            },
        );
    }
    for (name, it) in entries(&live.items) {
        let fv = it.opt("fuel_value_j").or_else(|| it.opt("fuel_value")).and_then(as_f64).unwrap_or(0.0);
        d.items.insert(
            name.clone(),
            ItemProto {
                name: name.clone(),
                spoil_ticks: it.opt("spoil_ticks").and_then(as_i64).unwrap_or(0),
                spoil_result: opt_str(it.key("spoil_result")),
                fuel_category: opt_str(it.key("fuel_category")),
                fuel_value_j: fv,
                rocket_lift_weight: it.opt("rocket_lift_weight").and_then(as_f64),
                stack_size: it.opt("stack_size").and_then(as_i64).filter(|v| *v != 0).unwrap_or(50),
            },
        );
        if fv > 0.0 && !d.fuel_values.contains_key(&name) {
            d.fuel_values.insert(name.clone(), fv);
        }
    }
    for (name, tl) in entries(&live.tiles) {
        let layers = tl.or_else("collision_layers", tl.key("layers").unwrap_or(&Value::Null)).clone();
        d.tiles.insert(
            name.clone(),
            TileProto {
                name: name.clone(),
                fluid: opt_str(tl.key("fluid")),
                collision_layers: str_list(Some(&layers)),
                fill_item: opt_str(tl.key("fill_item")),
                overlay_item: opt_str(tl.key("overlay_item")),
                supports_rail_support: tl.truthy_key("supports_rail_support"),
            },
        );
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loads_bundled() {
        let d = bundled();
        assert!(d.recipes.contains_key("iron-gear-wheel"));
        assert_eq!(d.size_of("assembling-machine-2").unwrap(), (3, 3));
        assert_eq!(d.size_of("fast-transport-belt").unwrap(), (1, 1));
        assert_eq!(d.underground_for("transport-belt").unwrap(), "underground-belt");
        let sa = bundled_space_age();
        assert!(sa.sa_machines.contains_key("foundry") || sa.machines.contains_key("foundry"));
    }
}
