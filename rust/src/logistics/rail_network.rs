//! 双轨右行（RHD）多车铁路干线网管理器。
//!
//! 共享同名站 `[L] item` / `[U] item` / `[Refuel]`、标准双轨积木、共享列车池（2.1 自动加油中断与分组）、
//! instant / ghost / character 三模式与延迟激活，状态持久化在 WorldStore 的 `_logistics_rail_network`。

use super::base::{host_capability, read_store_blob, register_deferred_hook, spatial_keepout_boxes, write_store_blob, CommitArgs, LogisticsContext};
use crate::core::utils::{as_i64, lua_list, py_repr, py_str_repr, py_tuple_repr, truthy, Error, Json, Map, Result, Tile};
use crate::geometry::templates::base::{Entity, Layout, E, W};
use crate::geometry::templates::rail::LOCOMOTIVE;
use crate::geometry::templates::rail_network::{
    build_dual_curve_90, build_dual_straight, build_dual_t_junction, build_network_load_station, build_network_unload_station, build_refuel_station, default_stack_size, item_stack_size,
    load_station_name, train_cargo_capacity, unidirectional_stock_entities, unload_station_name, NetworkStationSpec, REFUEL_STATION_NAME,
};
use crate::rules::gamedata::GameData;
use crate::world::DeferredHook;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const RAIL_NETWORK_TECHS: [&str; 2] = ["railway", "automated-rail-transportation"];
pub const DEFAULT_FUEL_THRESHOLD: i64 = 20;
pub const DEFAULT_FUEL_COUNT: i64 = 150;
pub const LOCOMOTIVE_FUEL_SLOTS: i64 = 3;

pub fn rn_err(msg: impl Into<String>) -> Error {
    Error::Named("RailNetworkError".into(), msg.into())
}

/// 按物料与编组生成标准列车分组名。
pub fn train_group_name(item: &str, wagons: i64) -> Result<String> {
    let c = item.trim();
    if c.is_empty() {
        return Err(Error::Value("物品名不能为空".into()));
    }
    Ok(format!("[Net] {} (1-{})", c, wagons))
}

/// 按燃料堆叠数计算安全的低燃料触发阈值（严格小于单台机车 3 格满仓容量）。
pub fn default_fuel_threshold(fuel_item: &str, data: Option<&GameData>) -> i64 {
    let clean = fuel_item.trim().to_lowercase();
    if clean.is_empty() || clean == "any" {
        return DEFAULT_FUEL_THRESHOLD;
    }
    let stack = match data {
        Some(d) => item_stack_size(&clean, d, None).unwrap_or(50),
        None => default_stack_size(&clean).unwrap_or(50),
    };
    let max_loco = 2.max(LOCOMOTIVE_FUEL_SLOTS * stack);
    if stack >= 50 {
        return DEFAULT_FUEL_THRESHOLD;
    }
    1.max(DEFAULT_FUEL_THRESHOLD.min(2.max(stack.div_euclid(2))).min(max_loco - 1))
}

/// 构造 2.1 LuaSchedule 自动加油中断规则。
pub fn build_refuel_interrupt(fuel_item: &str, threshold: Option<i64>, refuel_station: &str, name: &str, inactivity_ticks: Option<i64>) -> Result<Json> {
    let t = threshold.unwrap_or_else(|| default_fuel_threshold(fuel_item, None));
    if t < 1 {
        return Err(Error::Value(format!("低燃料触发阈值 threshold 必须 ≥ 1，收到 {}", t)));
    }
    let stop = refuel_station.trim();
    if stop.is_empty() {
        return Err(Error::Value("加油站名 refuel_station 不能为空".into()));
    }
    let nm = name.trim();
    if nm.is_empty() {
        return Err(Error::Value("中断名称 name 不能为空".into()));
    }
    let cf = fuel_item.trim();
    let first = if cf.is_empty() || cf.to_lowercase() == "any" { json!({"type": "virtual", "name": "signal-fuel-parameter"}) } else { json!({"type": "item", "name": cf}) };
    let mut waits = vec![json!({"type": "fuel_full", "compare_type": "and"})];
    if let Some(it) = inactivity_ticks.filter(|v| *v > 0) {
        waits.push(json!({"type": "inactivity", "compare_type": "or", "ticks": it}));
    }
    Ok(json!({"name": nm, "conditions": [{"type": "fuel_item_count_all", "compare_type": "or", "condition": {"first_signal": first, "comparator": "<", "constant": t}}],
              "targets": [{"station": stop, "wait_conditions": waits}], "inside_interrupt": false}))
}

/// 共享同名站 2 站循环时刻表。
pub fn build_network_schedule(item: &str, load_station: Option<&str>, unload_station: Option<&str>, inactivity_ticks: i64) -> Result<Vec<Json>> {
    let l = match load_station {
        Some(s) => s.trim().to_string(),
        None => load_station_name(item)?,
    };
    let u = match unload_station {
        Some(s) => s.trim().to_string(),
        None => unload_station_name(item)?,
    };
    let mut lw = vec![json!({"type": "full", "compare_type": "and"})];
    let mut uw = vec![json!({"type": "empty", "compare_type": "and"})];
    if inactivity_ticks > 0 {
        lw.push(json!({"type": "inactivity", "compare_type": "or", "ticks": inactivity_ticks}));
        uw.push(json!({"type": "inactivity", "compare_type": "or", "ticks": inactivity_ticks}));
    }
    Ok(vec![json!({"station": l, "wait_conditions": lw}), json!({"station": u, "wait_conditions": uw})])
}

fn d_w() -> i64 {
    W
}
fn d_e() -> i64 {
    E
}
fn d_2() -> i64 {
    2
}
fn d_nauvis() -> String {
    "nauvis".into()
}
fn d_refuel() -> String {
    REFUEL_STATION_NAME.into()
}
fn d_coal() -> String {
    "coal".into()
}
fn d_thr() -> i64 {
    DEFAULT_FUEL_THRESHOLD
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NetworkStationRec {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub item: Option<String>,
    pub at: (i64, i64),
    #[serde(default = "d_w")]
    pub facing: i64,
    #[serde(default = "d_2")]
    pub wagons: i64,
    #[serde(default = "d_2")]
    pub max_trains: i64,
    #[serde(default)]
    pub train_capacity: i64,
    #[serde(default)]
    pub buffer_capacity: i64,
    #[serde(default)]
    pub fuel_item: Option<String>,
    #[serde(default)]
    pub train_local: Vec<Json>,
    #[serde(default)]
    pub rail_entry: Map,
    #[serde(default)]
    pub rail_exit: Map,
    #[serde(default)]
    pub ports: Vec<Json>,
    #[serde(default)]
    pub entities: Vec<Entity>,
    #[serde(default = "d_nauvis")]
    pub surface: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NetworkTrainRec {
    pub id: String,
    pub item: String,
    pub group: String,
    #[serde(default = "d_2")]
    pub wagons: i64,
    pub load_station: String,
    pub unload_station: String,
    #[serde(default = "d_refuel")]
    pub refuel_station: String,
    #[serde(default)]
    pub spawn_station_id: String,
    #[serde(default)]
    pub train_pos: Option<(f64, f64)>,
    #[serde(default)]
    pub train_id: Option<i64>,
    #[serde(default = "d_coal")]
    pub fuel_item: String,
    #[serde(default = "d_thr")]
    pub fuel_threshold: i64,
    #[serde(default)]
    pub schedule: Vec<Json>,
    #[serde(default)]
    pub interrupts: Vec<Json>,
    #[serde(default)]
    pub activated: bool,
    #[serde(default)]
    pub pending_mode: String,
    #[serde(default = "d_nauvis")]
    pub surface: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackSegmentRec {
    pub id: String,
    pub kind: String,
    pub at: (i64, i64),
    #[serde(default = "d_e")]
    pub direction: i64,
    #[serde(default)]
    pub length: i64,
    #[serde(default)]
    pub entities: Vec<Entity>,
    #[serde(default = "d_nauvis")]
    pub surface: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RailNetworkState {
    #[serde(default = "d_nauvis")]
    pub surface: String,
    #[serde(default)]
    pub stations: IndexMap<String, NetworkStationRec>,
    #[serde(default)]
    pub trains: IndexMap<String, NetworkTrainRec>,
    #[serde(default)]
    pub segments: IndexMap<String, TrackSegmentRec>,
}

impl RailNetworkState {
    fn new(surface: &str) -> Self {
        RailNetworkState { surface: surface.into(), stations: IndexMap::new(), trains: IndexMap::new(), segments: IndexMap::new() }
    }
}

fn py_str(v: &Json) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

fn conflict_ex3(conflicts: &[Json]) -> String {
    let v: Vec<String> = conflicts
        .iter()
        .take(3)
        .map(|c| py_tuple_repr(&[c.get("name").cloned().unwrap_or(Value::Null), c.get("x").cloned().unwrap_or(Value::Null), c.get("y").cloned().unwrap_or(Value::Null), c.get("reason").cloned().unwrap_or(Value::Null)]))
        .collect();
    format!("[{}]", v.join(", "))
}

/// build_station 的可选关键字参数。
#[derive(Clone)]
pub struct StationOpts {
    pub at: Option<(i64, i64)>,
    pub wagons: i64,
    pub facing: i64,
    pub belt: Option<String>,
    pub inserter: Option<String>,
    pub pole: Option<String>,
    pub chest: String,
    pub bar: Option<i64>,
    pub max_trains: i64,
    pub fuel_item: String,
    pub refuel_chest: Option<String>,
    pub trains_limit: i64,
    pub build_mode: Option<String>,
    pub station_name: Option<String>,
    pub station_id: Option<String>,
}

impl Default for StationOpts {
    fn default() -> Self {
        StationOpts {
            at: None,
            wagons: 2,
            facing: W,
            belt: None,
            inserter: None,
            pole: None,
            chest: "steel-chest".into(),
            bar: Some(16),
            max_trains: 2,
            fuel_item: "auto".into(),
            refuel_chest: None,
            trains_limit: 1,
            build_mode: None,
            station_name: None,
            station_id: None,
        }
    }
}

/// dispatch_train 的可选关键字参数。
#[derive(Clone)]
pub struct DispatchOpts {
    pub station_id: Option<String>,
    pub wagons: Option<i64>,
    pub fuel_item: String,
    pub fuel_threshold: Option<i64>,
    pub refuel_station: String,
    pub enable_refuel_interrupt: bool,
    pub group: Option<String>,
    pub build_mode: Option<String>,
    pub count: i64,
    pub inactivity_ticks: i64,
    pub load_station: Option<String>,
    pub unload_station: Option<String>,
}

impl Default for DispatchOpts {
    fn default() -> Self {
        DispatchOpts {
            station_id: None,
            wagons: None,
            fuel_item: "auto".into(),
            fuel_threshold: None,
            refuel_station: REFUEL_STATION_NAME.into(),
            enable_refuel_interrupt: true,
            group: None,
            build_mode: None,
            count: 1,
            inactivity_ticks: 300,
            load_station: None,
            unload_station: None,
        }
    }
}

pub struct RailNetworkManager {
    pub c: LogisticsContext,
    pub state: RailNetworkState,
    loaded: Option<String>,
}

impl RailNetworkManager {
    pub fn new(c: LogisticsContext) -> Self {
        let surf = c.surface();
        let mut m = RailNetworkManager { c, state: RailNetworkState::new(&surf), loaded: None };
        m.reload();
        m
    }

    fn surface_name(&self) -> String {
        self.c.surface()
    }

    fn store_key() -> &'static str {
        "_logistics_rail_network"
    }

    /// 从 WorldStore 加载当前地表的铁路干线网状态（解析失败按字段容错恢复）。
    pub fn reload(&mut self) {
        let surf = self.surface_name();
        self.loaded = Some(surf.clone());
        if self.c.store.is_some() {
            let raw = read_store_blob(self.c.store.as_ref(), &surf, Self::store_key());
            if !raw.is_empty() {
                match serde_json::from_value::<RailNetworkState>(Value::Object(raw.clone())) {
                    Ok(s) => {
                        self.state = s;
                        return;
                    }
                    Err(ex) => {
                        crate::log_warn!("fai.rail_network", "铁路干线网原始数据校验失败，尝试按字段容错恢复（{}）：{}", surf, ex);
                        let mut st = RailNetworkState::new(raw.get("surface").filter(|v| truthy(v)).and_then(|v| v.as_str()).unwrap_or(&surf));
                        if let Some(m) = raw.get("stations").and_then(|v| v.as_object()) {
                            for (k, v) in m {
                                if let Ok(r) = serde_json::from_value(v.clone()) {
                                    st.stations.insert(k.clone(), r);
                                }
                            }
                        }
                        if let Some(m) = raw.get("trains").and_then(|v| v.as_object()) {
                            for (k, v) in m {
                                if let Ok(r) = serde_json::from_value(v.clone()) {
                                    st.trains.insert(k.clone(), r);
                                }
                            }
                        }
                        if let Some(m) = raw.get("segments").and_then(|v| v.as_object()) {
                            for (k, v) in m {
                                if let Ok(r) = serde_json::from_value(v.clone()) {
                                    st.segments.insert(k.clone(), r);
                                }
                            }
                        }
                        self.state = st;
                        return;
                    }
                }
            }
        }
        self.state = RailNetworkState::new(&surf);
    }

    fn ensure_loaded(&mut self) {
        if self.loaded.as_deref() != Some(self.surface_name().as_str()) {
            self.reload();
        }
    }

    fn state_json(&self) -> Json {
        serde_json::to_value(&self.state).unwrap_or(Value::Null)
    }

    pub fn save(&mut self) -> Result<()> {
        let surf = self.surface_name();
        self.state.surface = surf.clone();
        if self.c.store.is_some() {
            write_store_blob(self.c.store.as_ref(), &surf, Self::store_key(), self.state_json(), "save_rail_network")?;
        }
        self.loaded = Some(surf);
        Ok(())
    }

    pub fn built_entities(&mut self) -> Vec<Entity> {
        self.ensure_loaded();
        let mut out: Vec<Entity> = self.state.stations.values().flat_map(|s| s.entities.iter().cloned()).collect();
        out.extend(self.state.segments.values().flat_map(|s| s.entities.iter().cloned()));
        out
    }

    fn resolve_mode(&self, build_mode: Option<&str>) -> String {
        host_capability(&self.c, build_mode, Some(&self.surface_name())).build_mode
    }

    fn check_rail_techs(&self) -> Result<()> {
        let tech = self.c.tech();
        let missing: Vec<&str> = RAIL_NETWORK_TECHS.iter().copied().filter(|t| !tech.researched(t)).collect();
        if !missing.is_empty() {
            return Err(rn_err(format!("尚未研究铁路科技：{}", missing.join(", "))));
        }
        Ok(())
    }

    fn station_pole(&self, pole: Option<&str>) -> String {
        if let Some(p) = pole.filter(|p| !p.is_empty()) {
            return p.into();
        }
        if self.c.data().poles.contains_key("medium-electric-pole") && self.c.tech().recipe_enabled("medium-electric-pole") {
            return "medium-electric-pole".into();
        }
        "small-electric-pole".into()
    }

    fn station_belt(&self, belt: Option<&str>) -> String {
        if let Some(b) = belt.filter(|b| !b.is_empty()) {
            return b.into();
        }
        match self.c.bus_state(None) {
            Some(st) => st.belt_now(),
            None => "fast-transport-belt".into(),
        }
    }

    fn station_inserter(&self, ins: Option<&str>) -> String {
        if let Some(i) = ins.filter(|i| !i.is_empty()) {
            return i.into();
        }
        let best = self.c.tech().best("inserter", &self.c.data(), None);
        if best == "inserter" && self.c.tech().recipe_enabled("fast-inserter") {
            return "fast-inserter".into();
        }
        best
    }

    fn default_fuel(&self, fuel: Option<&str>) -> String {
        if let Some(f) = fuel.filter(|f| !f.is_empty() && *f != "auto") {
            return f.into();
        }
        let surf = self.surface_name().to_lowercase();
        if surf == "fulgora" || surf == "aquilo" {
            for cand in ["rocket-fuel", "solid-fuel"] {
                if self.c.data().recipes.contains_key(cand) && self.c.tech().recipe_enabled(cand) {
                    return cand.into();
                }
            }
            return "solid-fuel".into();
        }
        "coal".into()
    }

    fn default_refuel_chest(&self, chest: Option<&str>) -> String {
        if let Some(c) = chest.filter(|c| !c.is_empty()) {
            return c.into();
        }
        if self.c.tech().researched("logistic-system") || self.c.tech().recipe_enabled("requester-chest") {
            return "requester-chest".into();
        }
        "steel-chest".into()
    }

    fn next_id<V>(map: &IndexMap<String, V>, prefix: &str) -> String {
        let mut n = 1;
        while map.contains_key(&format!("{}:{}", prefix, n)) {
            n += 1;
        }
        format!("{}:{}", prefix, n)
    }

    fn next_station_id(&self, kind: &str, item: Option<&str>) -> String {
        let prefix = match item {
            Some(i) if !i.is_empty() => format!("{}:{}", kind, i),
            _ => kind.into(),
        };
        Self::next_id(&self.state.stations, &prefix)
    }

    fn dispatch_character_refuel(&self, pos: (f64, f64), fuel_item: &str) -> Json {
        let r: Result<Json> = (|| {
            let mut items = Map::new();
            items.insert(fuel_item.into(), json!(100));
            self.c.dispatch_agent_command("supply", json!({"items": items}))?;
            self.c.dispatch_agent_command("refuel", json!({"position": {"x": pos.0, "y": pos.1}, "radius": 36, "min": 50, "amount": 50, "fuel": fuel_item, "entity_names": [LOCOMOTIVE]}))
        })();
        match r {
            Ok(res) => json!({"ok": true, "fuel": fuel_item, "agent": res}),
            Err(ex) => {
                crate::log_debug!("fai.rail_network", "character 模式网络列车自动补燃料跳过：{}", ex);
                json!({"ok": false, "reason": ex.to_string()})
            }
        }
    }

    fn build_station_layout(&self, kind: &str, item: Option<&str>, wagons: i64, facing: i64, belt: &str, inserter: &str, pole: &str, chest: &str, bar: Option<i64>, max_trains: i64, fuel_item: &str, refuel_chest: &str, trains_limit: i64, station_name: Option<&str>) -> Result<Layout> {
        let data = self.c.data();
        if kind == "refuel" {
            let mut s = NetworkStationSpec::refuel(fuel_item);
            s.wagons = wagons;
            s.facing = facing;
            s.inserter = inserter.into();
            s.pole = pole.into();
            s.refuel_chest = refuel_chest.into();
            s.belt = belt.into();
            s.trains_limit = trains_limit;
            s.station = Some(station_name.unwrap_or(REFUEL_STATION_NAME).to_string());
            return build_refuel_station(&s, &data);
        }
        let Some(it) = item.filter(|i| !i.trim().is_empty()) else {
            return Err(rn_err(format!("{} 站台必须指定物品名 item", kind)));
        };
        let mut s = NetworkStationSpec::new(kind, it);
        s.wagons = wagons;
        s.facing = facing;
        s.belt = belt.into();
        s.inserter = inserter.into();
        s.pole = pole.into();
        s.chest = chest.into();
        s.bar = bar;
        s.max_trains = max_trains;
        s.station = station_name.map(String::from);
        if kind == "load" {
            build_network_load_station(&s, &data)
        } else {
            build_network_unload_station(&s, &data)
        }
    }

    /// 调用方未指定坐标时，在固定领地外找偶数对齐无冲突空地。
    fn pick_auto_station_site(&mut self, lay: &Layout, mode: &str) -> Result<(i64, i64)> {
        let (bx0, by0, bx1, by1) = lay.bbox();
        let (w, h) = (bx1 - bx0, by1 - by0);
        let mut occupied: HashSet<Tile> = self.built_entities().iter().flat_map(|e| e.tiles().collect::<Vec<_>>()).collect();
        occupied.extend(self.c.bus_entities(None).iter().flat_map(|e| e.tiles().collect::<Vec<_>>()));
        let snap = self.c.snapshot();
        if let Some(s) = &snap {
            for rec in s.assets.assets.values() {
                occupied.extend(rec.tiles());
            }
        }
        let other_ko = spatial_keepout_boxes(self.c.store.as_ref(), &self.surface_name(), &[]);
        let (mut anchor_x, mut anchor_y) = (0, 60);
        if let Some(st) = self.c.bus_state(None) {
            anchor_x = st.x0;
            anchor_y = st.b + 60;
        }
        if let Some(s) = &snap {
            if let Some(lease) = s.spatial.districts.get(&self.c.active_district_id()) {
                anchor_y = anchor_y.max(lease.bounds.y1 + 4);
            }
        }
        let (ax, ay) = (anchor_x.div_euclid(2) * 2, anchor_y.div_euclid(2) * 2);
        let step_x = 16.max((w + 8).div_euclid(2) * 2);
        let step_y = 16.max((h + 8).div_euclid(2) * 2);
        for ry in 0..6 {
            for rx in -3..4 {
                let (ox, oy) = (ax + rx * step_x, ay + ry * step_y);
                let (cx0, cy0, cx1, cy1) = (ox + bx0, oy + by0, ox + bx1, oy + by1);
                if other_ko.iter().any(|k| cx0 < k.2 && k.0 < cx1 && cy0 < k.3 && k.1 < cy1) {
                    continue;
                }
                let moved = lay.moved(ox, oy);
                if moved.entities.iter().any(|e| e.tiles().any(|t| occupied.contains(&t))) {
                    continue;
                }
                let pre = self.c.bridge().call("check_placement", json!({"entities": self.c.to_specs(&moved.entities), "mode": mode, "surface": self.surface_name()}))?;
                if pre.get("preflight").and_then(|p| p.get("conflict")).and_then(as_i64).unwrap_or(0) == 0 {
                    return Ok((ox, oy));
                }
            }
        }
        Err(rn_err("自动选址未找到无冲突空地放置双轨站台，请显式指定偶数坐标 at=(x, y)"))
    }

    /// 登记一座共享同名站台并持久化。
    pub fn register_station(&mut self, kind: &str, at: (i64, i64), item: Option<&str>, facing: i64, wagons: i64, station_name: Option<&str>, station_id: Option<&str>, max_trains: i64, fuel_item: Option<&str>, layout: Option<Layout>, snap_even: bool) -> Result<NetworkStationRec> {
        self.ensure_loaded();
        if !["load", "unload", "refuel"].contains(&kind) {
            return Err(rn_err(format!("无效站台类型：{}（仅支持 load / unload / refuel）", py_str_repr(kind))));
        }
        if (kind == "load" || kind == "unload") && item.map(|i| i.trim().is_empty()).unwrap_or(true) {
            return Err(rn_err(format!("{} 站台必须指定物品名 item", kind)));
        }
        if !(1..=4).contains(&wagons) {
            return Err(rn_err(format!("站台货厢数 wagons 需在 1..4 之间，收到 {}", wagons)));
        }
        let (rx, ry) = at;
        if !snap_even && (rx.rem_euclid(2) != 0 || ry.rem_euclid(2) != 0) {
            return Err(rn_err(format!("铁路站台坐标必须对齐 2×2 偶数格，收到 ({}, {})", rx, ry)));
        }
        let (ox, oy) = (rx.div_euclid(2) * 2, ry.div_euclid(2) * 2);
        let use_fuel = if kind == "refuel" { Some(self.default_fuel(fuel_item)) } else { fuel_item.map(String::from) };
        let layout = match layout {
            Some(l) => l,
            None => self.build_station_layout(
                kind,
                item,
                wagons,
                facing,
                &self.station_belt(None),
                &self.station_inserter(None),
                &self.station_pole(None),
                "steel-chest",
                Some(16),
                max_trains,
                use_fuel.as_deref().filter(|s| !s.is_empty()).unwrap_or("rocket-fuel"),
                &self.default_refuel_chest(None),
                1,
                station_name,
            )?,
        };
        let info = &layout.info;
        let resolved = match station_name.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => match info.get("station").filter(|v| truthy(v)) {
                Some(v) => py_str(v),
                None => {
                    if kind == "refuel" {
                        REFUEL_STATION_NAME.into()
                    } else if kind == "load" {
                        load_station_name(item.unwrap_or(""))?
                    } else {
                        unload_station_name(item.unwrap_or(""))?
                    }
                }
            },
        };
        let sid = station_id.map(String::from).unwrap_or_else(|| self.next_station_id(kind, if kind == "refuel" { None } else { item }));
        let moved = layout.moved(ox, oy);
        let ports_out: Vec<Json> = moved.ports.iter().map(|p| json!({"kind": p.kind, "name": p.name, "items": p.items, "at": [p.x, p.y], "outside": [p.outside().0, p.outside().1], "d": p.d, "rate": p.rate})).collect();
        let t_cap = match info.get("train_capacity").filter(|v| truthy(v)).and_then(as_i64) {
            Some(v) => v,
            None => match (kind != "refuel", item) {
                (true, Some(it)) if !it.is_empty() => train_cargo_capacity(it, wagons, &self.c.data(), None)?,
                _ => 0,
            },
        };
        let b_cap = info.get("buffer_capacity").filter(|v| truthy(v)).and_then(as_i64).unwrap_or(0);
        let rec = NetworkStationRec {
            id: sid.clone(),
            kind: kind.into(),
            name: resolved,
            item: if kind == "refuel" { None } else { item.map(String::from) },
            at: (ox, oy),
            facing,
            wagons,
            max_trains: if kind != "refuel" { max_trains } else { info.get("trains_limit").filter(|v| truthy(v)).and_then(as_i64).unwrap_or(1) },
            train_capacity: t_cap,
            buffer_capacity: b_cap,
            fuel_item: if kind == "refuel" { Some(info.get("fuel_item").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| use_fuel.clone().unwrap_or_default())) } else { None },
            train_local: info.get("train_local").and_then(|v| v.as_array()).cloned().unwrap_or_default(),
            rail_entry: info.get("rail_entry").and_then(|v| v.as_object()).cloned().unwrap_or_default(),
            rail_exit: info.get("rail_exit").and_then(|v| v.as_object()).cloned().unwrap_or_default(),
            ports: ports_out,
            entities: moved.entities,
            surface: self.surface_name(),
        };
        self.state.stations.insert(sid, rec.clone());
        self.save()?;
        Ok(rec)
    }

    /// 在游戏中建造并登记一座共享同名站台。
    pub fn build_station(&mut self, kind: &str, item: Option<&str>, o: &StationOpts) -> Result<Json> {
        self.ensure_loaded();
        self.check_rail_techs()?;
        let mode = self.resolve_mode(o.build_mode.as_deref());
        let use_fuel = self.default_fuel(Some(&o.fuel_item));
        let lay = self.build_station_layout(
            kind,
            item,
            o.wagons,
            o.facing,
            &self.station_belt(o.belt.as_deref()),
            &self.station_inserter(o.inserter.as_deref()),
            &self.station_pole(o.pole.as_deref()),
            &o.chest,
            o.bar,
            o.max_trains,
            &use_fuel,
            &self.default_refuel_chest(o.refuel_chest.as_deref()),
            o.trains_limit,
            o.station_name.as_deref(),
        )?;
        let (ox, oy) = match o.at {
            None => self.pick_auto_station_site(&lay, &mode)?,
            Some((x, y)) => (x.div_euclid(2) * 2, y.div_euclid(2) * 2),
        };
        let moved = lay.moved(ox, oy);
        let specs = self.c.to_specs(&moved.entities);
        let pre = self.c.bridge().call("check_placement", json!({"entities": specs, "mode": mode, "surface": self.surface_name()}))?;
        let conflicts: Vec<Json> = lua_list(pre.get("conflicts").unwrap_or(&Value::Null)).to_vec();
        if !conflicts.is_empty() || pre.get("preflight").and_then(|p| p.get("conflict")).and_then(as_i64).unwrap_or(0) > 0 {
            return Err(rn_err(format!("铁路网建站预检冲突 {} 处：{}", conflicts.len(), conflict_ex3(&conflicts))));
        }
        let sid = o.station_id.clone().unwrap_or_else(|| self.next_station_id(kind, if kind == "refuel" { None } else { item }));
        let sub = self.c.bridge().call("build", json!({"entities": specs, "mode": mode, "label": format!("rail-net:{}", sid), "atomic": true, "surface": self.surface_name()}))?;
        if !sub.get("accepted").map(truthy).unwrap_or(false) {
            return Err(rn_err(format!("游戏拒绝建造铁路站台：{}", sub.get("reason").map(py_str).unwrap_or_else(|| "None".into()))));
        }
        let job = sub.get("job").and_then(as_i64);
        let cap = host_capability(&self.c, Some(&mode), Some(&self.surface_name()));
        if !cap.requires_walkable_corridor {
            let id = job.ok_or_else(|| rn_err("站台施工缺少游戏任务号"))?;
            let status = self.c.wait_job(id, 20.0)?;
            if status["state"] != "done" {
                return Err(rn_err(format!("铁路站台施工未完成：{}", status["state"])));
            }
        }
        let rec = self.register_station(kind, (ox, oy), item, o.facing, o.wagons, o.station_name.as_deref(), Some(&sid), o.max_trains, if kind == "refuel" { Some(&use_fuel) } else { None }, Some(lay), true)?;
        self.c.commit_logistics_artifacts(CommitArgs {
            description: format!("rail_network_station:{}", rec.id),
            corridor_id: Some(format!("cor:railnet:{}", rec.id)),
            corridor_kind: Some("rail_trunk".into()),
            corridor_entities: rec.entities.clone(),
            built_entities: rec.entities.clone(),
            module_id: rec.id.clone(),
            ..Default::default()
        })?;
        Ok(json!({
            "ok": true, "id": rec.id, "kind": rec.kind, "station": rec.name, "item": rec.item, "at": [rec.at.0, rec.at.1], "wagons": rec.wagons,
            "train_config": format!("1-{}", rec.wagons), "facing": rec.facing, "train_capacity": rec.train_capacity, "buffer_capacity": rec.buffer_capacity,
            "max_trains": rec.max_trains, "fuel_item": rec.fuel_item, "ports": rec.ports, "entities_count": rec.entities.len(),
            "job": job, "mode": mode, "surface": rec.surface,
        }))
    }

    /// 在游戏中铺设标准双轨积木（直段 / 90° 左右弯 / T 字岔口）并登记。
    pub fn build_track_block(&mut self, kind: &str, at: (i64, i64), length: i64, direction: i64, signal_spacing: i64, pole: &str, build_mode: Option<&str>) -> Result<Json> {
        self.ensure_loaded();
        self.check_rail_techs()?;
        let mode = self.resolve_mode(build_mode);
        let data = self.c.data();
        let lay = match kind {
            "straight" => build_dual_straight(length, direction, &data, signal_spacing, pole)?,
            "curve_right" => build_dual_curve_90(&data, "right", direction, pole)?,
            "curve_left" => build_dual_curve_90(&data, "left", direction, pole)?,
            "t_junction" => build_dual_t_junction(&data, direction, pole)?,
            _ => return Err(rn_err(format!("未知双轨积木类型：{}", py_str_repr(kind)))),
        };
        let (ox, oy) = (at.0.div_euclid(2) * 2, at.1.div_euclid(2) * 2);
        let moved = lay.moved(ox, oy);
        let specs = self.c.to_specs(&moved.entities);
        let pre = self.c.bridge().call("check_placement", json!({"entities": specs, "mode": mode, "surface": self.surface_name()}))?;
        let conflicts: Vec<Json> = lua_list(pre.get("conflicts").unwrap_or(&Value::Null)).to_vec();
        if !conflicts.is_empty() || pre.get("preflight").and_then(|p| p.get("conflict")).and_then(as_i64).unwrap_or(0) > 0 {
            return Err(rn_err(format!("双轨积木预检冲突 {} 处：{}", conflicts.len(), conflict_ex3(&conflicts))));
        }
        let seg_id = Self::next_id(&self.state.segments, &format!("seg:{}", kind));
        let sub = self.c.bridge().call("build", json!({"entities": specs, "mode": mode, "label": format!("rail-seg:{}", seg_id), "atomic": true, "surface": self.surface_name()}))?;
        if !sub.get("accepted").map(truthy).unwrap_or(false) {
            return Err(rn_err(format!("游戏拒绝铺设双轨积木：{}", sub.get("reason").map(py_str).unwrap_or_else(|| "None".into()))));
        }
        let job = sub.get("job").and_then(as_i64);
        let cap = host_capability(&self.c, Some(&mode), Some(&self.surface_name()));
        if !cap.requires_walkable_corridor {
            let id = job.ok_or_else(|| rn_err("轨道施工缺少游戏任务号"))?;
            let status = self.c.wait_job(id, 20.0)?;
            if status["state"] != "done" {
                return Err(rn_err(format!("双轨积木施工未完成：{}", status["state"])));
            }
        }
        let rec = TrackSegmentRec {
            id: seg_id.clone(),
            kind: kind.into(),
            at: (ox, oy),
            direction: lay.info.get("direction").and_then(as_i64).unwrap_or(E),
            length: lay.info.get("length").and_then(as_i64).unwrap_or(0),
            entities: moved.entities.clone(),
            surface: self.surface_name(),
        };
        self.state.segments.insert(seg_id.clone(), rec.clone());
        self.state.surface = self.surface_name();
        self.loaded = Some(self.state.surface.clone());
        let mut ddu = IndexMap::new();
        ddu.insert(Self::store_key().to_string(), self.state_json());
        self.c.commit_logistics_artifacts(CommitArgs {
            description: format!("rail_network_segment:{}", seg_id),
            corridor_id: Some(format!("cor:railnet:{}", seg_id)),
            corridor_kind: Some("rail_trunk".into()),
            corridor_entities: moved.entities.clone(),
            built_entities: moved.entities.clone(),
            module_id: seg_id.clone(),
            district_data_updates: ddu,
            ..Default::default()
        })?;
        Ok(json!({"ok": true, "id": seg_id, "kind": kind, "at": [ox, oy], "direction": rec.direction, "entities_count": rec.entities.len(), "job": job, "mode": mode, "surface": rec.surface}))
    }

    fn eligible_spawn_stations(&self, item: &str, station_id: Option<&str>, wagons: Option<i64>) -> Result<Vec<NetworkStationRec>> {
        if let Some(sid) = station_id {
            let Some(st) = self.state.stations.get(sid) else {
                return Err(rn_err(format!("找不到已登记的站台 {}", py_str_repr(sid))));
            };
            if let Some(w) = wagons {
                if st.wagons != w {
                    return Err(rn_err(format!("站台 {} 编组为 1-{}，与请求的 1-{} 不符", sid, st.wagons, w)));
                }
            }
            return Ok(vec![st.clone()]);
        }
        let ok = |s: &&NetworkStationRec, k: &str| s.kind == k && s.item.as_deref() == Some(item) && wagons.map(|w| s.wagons == w).unwrap_or(true);
        let mut v: Vec<NetworkStationRec> = self.state.stations.values().filter(|s| ok(s, "load")).cloned().collect();
        v.extend(self.state.stations.values().filter(|s| ok(s, "unload")).cloned());
        Ok(v)
    }

    fn resolve_item_stop_name(&self, kind: &str, item: &str, explicit: Option<&str>) -> Result<String> {
        if let Some(e) = explicit.map(|e| e.trim()).filter(|e| !e.is_empty()) {
            return Ok(e.into());
        }
        let std = if kind == "load" { load_station_name(item)? } else { unload_station_name(item)? };
        let matched: Vec<&String> = self.state.stations.values().filter(|s| s.kind == kind && s.item.as_deref() == Some(item)).map(|s| &s.name).collect();
        if matched.is_empty() || matched.contains(&&std) {
            return Ok(std);
        }
        Ok(matched[0].clone())
    }

    /// 向双轨铁路网投放共享列车池（1-2 / 1-4 单向快车 + 2.1 自动加油中断）。
    pub fn dispatch_train(&mut self, item: &str, o: &DispatchOpts) -> Result<Json> {
        self.ensure_loaded();
        self.check_rail_techs()?;
        let clean = item.trim().to_string();
        if clean.is_empty() {
            return Err(rn_err("投放列车必须指定物品名 item"));
        }
        if o.count < 1 {
            return Err(rn_err(format!("投放列车数 count 必须 ≥ 1，收到 {}", o.count)));
        }
        let data = self.c.data();
        let mode = self.resolve_mode(o.build_mode.as_deref());
        let use_fuel = self.default_fuel(Some(&o.fuel_item));
        let thr = o.fuel_threshold.unwrap_or_else(|| default_fuel_threshold(&use_fuel, Some(&data)));
        let eligible = self.eligible_spawn_stations(&clean, o.station_id.as_deref(), o.wagons)?;
        if eligible.is_empty() {
            return Err(rn_err(format!("当前地表 {} 尚未登记物品 {} 的 [L]/[U] 站台，请先 build_station 或 register_station", self.surface_name(), clean)));
        }
        let busy: HashSet<String> = self.state.trains.values().filter(|t| !t.activated).map(|t| t.spawn_station_id.clone()).collect();
        let free: Vec<NetworkStationRec> = eligible.into_iter().filter(|s| !busy.contains(&s.id)).collect();
        if free.is_empty() {
            return Err(rn_err(format!("物品 {} 的可用站台车位均已有待激活列车，请先 activate_pending_trains", clean)));
        }
        if o.count as usize > free.len() {
            return Err(rn_err(format!("单次投放最多 {} 列（每个空闲站台车位 1 列防车厢重叠），请求了 {} 列", free.len(), o.count)));
        }
        let mut warnings: Vec<String> = Vec::new();
        let has_refuel = self.state.stations.values().any(|s| s.kind == "refuel" && s.name == o.refuel_station);
        if o.enable_refuel_interrupt && !has_refuel {
            warnings.push(format!("当前地表尚未登记加油站 {}，请尽快建造以便低燃料自动加油中断生效", o.refuel_station));
        }
        if o.enable_refuel_interrupt && use_fuel.to_lowercase() != "any" {
            let max_loco = LOCOMOTIVE_FUEL_SLOTS * item_stack_size(&use_fuel, &data, None)?;
            if thr >= max_loco {
                warnings.push(format!("低燃料阈值 {} ≥ {} 单机车满仓量 {}，可能触发反复回加油站循环", thr, use_fuel, max_loco));
            }
        }
        let l_stop = self.resolve_item_stop_name("load", &clean, o.load_station.as_deref())?;
        let u_stop = self.resolve_item_stop_name("unload", &clean, o.unload_station.as_deref())?;
        let schedule = build_network_schedule(&clean, Some(&l_stop), Some(&u_stop), o.inactivity_ticks)?;
        let interrupts: Vec<Json> = if o.enable_refuel_interrupt { vec![build_refuel_interrupt(&use_fuel, Some(thr), &o.refuel_station, "Refuel", None)?] } else { vec![] };
        let mut dispatched: Vec<Json> = Vec::new();
        let (mut act_n, mut pend_n) = (0, 0);
        let surf = self.surface_name();
        let res: Result<()> = (|| {
            for idx in 0..o.count as usize {
                let bay = &free[idx % free.len()];
                if bay.train_local.is_empty() {
                    return Err(rn_err(format!("站台 {} 缺少车厢对齐信息 train_local，无法投放列车", bay.id)));
                }
                let info = crate::world::store::map_from(json!({"train_local": bay.train_local}));
                let stock = unidirectional_stock_entities(&info, bay.at.0, bay.at.1);
                let tid = Self::next_id(&self.state.trains, &format!("net-train:{}", clean));
                let grp = match &o.group {
                    Some(g) if !g.is_empty() => g.clone(),
                    _ => train_group_name(&clean, bay.wagons)?,
                };
                let sub = self.c.bridge().call("build", json!({"entities": self.c.to_specs(&stock), "mode": mode, "label": format!("net-train:{}", tid), "atomic": true, "surface": surf}))?;
                if !sub.get("accepted").map(truthy).unwrap_or(false) {
                    return Err(rn_err(format!("游戏拒绝投放列车车厢（{}）：{}", tid, sub.get("reason").map(py_str).unwrap_or_else(|| "None".into()))));
                }
                let job = sub.get("job").and_then(as_i64);
                let front = stock[0].center();
                let cap = host_capability(&self.c, Some(&mode), Some(&surf));
                let mut rec = NetworkTrainRec {
                    id: tid.clone(),
                    item: clean.clone(),
                    group: grp.clone(),
                    wagons: bay.wagons,
                    load_station: l_stop.clone(),
                    unload_station: u_stop.clone(),
                    refuel_station: o.refuel_station.clone(),
                    spawn_station_id: bay.id.clone(),
                    train_pos: Some(front),
                    train_id: None,
                    fuel_item: use_fuel.clone(),
                    fuel_threshold: thr,
                    schedule: schedule.clone(),
                    interrupts: interrupts.clone(),
                    activated: false,
                    pending_mode: if cap.can_spawn_rolling_stock_directly { String::new() } else { mode.clone() },
                    surface: surf.clone(),
                };
                let mut payload = json!({"pos": [front.0, front.1], "records": schedule, "group": grp, "fuel_item": use_fuel, "fuel_count": DEFAULT_FUEL_COUNT,
                                          "insert_fuel": cap.can_spawn_rolling_stock_directly, "request_fuel": !cap.can_spawn_rolling_stock_directly && !cap.requires_walkable_corridor,
                                          "auto": true, "surface": surf});
                if !interrupts.is_empty() {
                    payload["interrupts"] = json!(interrupts);
                }
                let entry: Json;
                if cap.can_spawn_rolling_stock_directly {
                    let id = job.ok_or_else(|| rn_err("列车施工缺少游戏任务号"))?;
                    let status = self.c.wait_job(id, 15.0)?;
                    if status["state"] != "done" {
                        return Err(rn_err(format!("列车 {} 施工未完成：{}", tid, status["state"])));
                    }
                    let t = self.c.bridge().call("setup_train", payload)?;
                    if !t.get("ok").map(truthy).unwrap_or(false) {
                        return Err(rn_err(format!("列车 {} 时刻表/中断配置失败：{}", tid, t.get("reason").map(py_str).unwrap_or_else(|| "None".into()))));
                    }
                    rec.activated = true;
                    rec.pending_mode = String::new();
                    rec.train_id = t.get("train_id").and_then(as_i64);
                    act_n += 1;
                    entry = json!({"id": tid, "station_id": bay.id, "wagons": bay.wagons, "group": grp, "activated": true, "mode": mode, "job": job, "train": t});
                } else {
                    let t = self.c.bridge().call("setup_train", payload).unwrap_or(json!({}));
                    if t.get("ok").map(truthy).unwrap_or(false) {
                        let refuel = if cap.requires_walkable_corridor { Some(self.dispatch_character_refuel(front, &use_fuel)) } else { None };
                        rec.activated = true;
                        rec.pending_mode = String::new();
                        rec.train_id = t.get("train_id").and_then(as_i64);
                        act_n += 1;
                        let mut e = json!({"id": tid, "station_id": bay.id, "wagons": bay.wagons, "group": grp, "activated": true, "mode": mode, "job": job, "train": t});
                        if let Some(r) = refuel {
                            e["refuel"] = r;
                        }
                        entry = e;
                    } else {
                        rec.activated = false;
                        rec.pending_mode = mode.clone();
                        pend_n += 1;
                        register_deferred_hook(self.c.store.as_ref(), &surf, DeferredHook::new(&format!("rail_network:{}:spawn_train", tid), "station_built", "spawn_train_and_schedule", crate::world::store::map_from(json!({"train_id": tid, "kind": "network", "mode": mode}))))?;
                        entry = json!({"id": tid, "station_id": bay.id, "wagons": bay.wagons, "group": grp, "activated": false, "pending_mode": mode, "job": job,
                                       "schedule": [l_stop, u_stop], "interrupts": interrupts.iter().map(|i| i["name"].clone()).collect::<Vec<_>>(),
                                       "hint": "车厢建完后调用 activate_pending_trains 自动写时刻表、2.1 加油中断并切自动运行"});
                    }
                }
                self.state.trains.insert(tid, rec);
                dispatched.push(entry);
            }
            Ok(())
        })();
        if !dispatched.is_empty() {
            self.save()?;
        }
        res?;
        let mut out = json!({"ok": true, "item": clean, "count": dispatched.len(), "activated_count": act_n, "pending_count": pend_n, "fuel_item": use_fuel,
                             "fuel_threshold": thr, "refuel_interrupt_enabled": o.enable_refuel_interrupt, "trains": dispatched});
        if !warnings.is_empty() {
            out["warnings"] = json!(warnings);
        }
        Ok(out)
    }

    /// 激活全部挂起等待车厢建成的共享池列车。
    pub fn activate_pending_trains(&mut self, build_mode: Option<&str>) -> Result<Json> {
        self.ensure_loaded();
        let mut activated = Vec::new();
        let mut pending = Vec::new();
        let mut changed = false;
        let surf = self.surface_name();
        let ids: Vec<String> = self.state.trains.keys().cloned().collect();
        for id in ids {
            let rec = self.state.trains[&id].clone();
            if rec.activated || rec.train_pos.is_none() || rec.schedule.is_empty() {
                continue;
            }
            let mode = match build_mode.filter(|m| !m.is_empty()) {
                Some(m) => m.to_string(),
                None if !rec.pending_mode.is_empty() => rec.pending_mode.clone(),
                None => self.resolve_mode(None),
            };
            let cap = host_capability(&self.c, Some(&mode), Some(&surf));
            let fuel_item = if rec.fuel_item.is_empty() { self.default_fuel(Some("auto")) } else { rec.fuel_item.clone() };
            let pos = rec.train_pos.unwrap();
            let mut payload = json!({"pos": [pos.0, pos.1], "records": rec.schedule, "group": rec.group, "fuel_item": fuel_item, "fuel_count": DEFAULT_FUEL_COUNT,
                                      "insert_fuel": cap.can_spawn_rolling_stock_directly, "request_fuel": !cap.can_spawn_rolling_stock_directly && !cap.requires_walkable_corridor,
                                      "auto": true, "surface": surf});
            if !rec.interrupts.is_empty() {
                payload["interrupts"] = json!(rec.interrupts);
            }
            let res = match self.c.bridge().call("setup_train", payload) {
                Ok(v) => v,
                Err(ex) => json!({"ok": false, "reason": ex.to_string()}),
            };
            if res.get("ok").map(truthy).unwrap_or(false) {
                let mut entry = json!({"id": rec.id, "item": rec.item, "group": rec.group, "wagons": rec.wagons, "mode": mode, "fuel_item": fuel_item, "train": res});
                if cap.requires_walkable_corridor {
                    entry["refuel"] = self.dispatch_character_refuel(pos, &fuel_item);
                }
                let r = self.state.trains.get_mut(&id).unwrap();
                r.activated = true;
                r.pending_mode = String::new();
                if let Some(t) = res.get("train_id").and_then(as_i64) {
                    r.train_id = Some(t);
                }
                changed = true;
                activated.push(entry);
            } else {
                let reason = res.get("reason").filter(|v| truthy(v)).cloned().unwrap_or(json!("机车尚未建成或仍为虚影"));
                pending.push(json!({"id": rec.id, "item": rec.item, "group": rec.group, "mode": mode, "reason": reason}));
            }
        }
        if changed {
            self.save()?;
        }
        let (na, np) = (activated.len(), pending.len());
        Ok(json!({"ok": true, "activated": activated, "pending": pending, "activated_count": na, "pending_count": np}))
    }

    /// 汇总当前地表双轨铁路网状态：持久化站台/列车池 + 实时 rail_network_summary。
    pub fn status(&mut self, low_fuel_threshold: i64) -> Result<Json> {
        self.ensure_loaded();
        let surf = self.surface_name();
        let mut live_available = false;
        let mut live = json!({});
        let mut live_error: Option<String> = None;
        match self.c.bridge().call("rail_network_summary", json!({"surface": surf, "low_fuel_threshold": low_fuel_threshold})) {
            Ok(v) if v.is_object() => {
                live = v;
                live_available = true;
            }
            Ok(_) => {}
            Err(ex) => live_error = Some(ex.to_string()),
        }
        let mut by_item: IndexMap<String, IndexMap<&'static str, i64>> = IndexMap::new();
        let blank = || -> IndexMap<&'static str, i64> { [("load_stations", 0), ("unload_stations", 0), ("trains", 0), ("active_trains", 0), ("pending_trains", 0)].into_iter().collect() };
        let mut stations_out = Vec::new();
        let mut refuel = Vec::new();
        for st in self.state.stations.values() {
            let brief = json!({"id": st.id, "kind": st.kind, "name": st.name, "item": st.item, "at": [st.at.0, st.at.1], "facing": st.facing, "wagons": st.wagons,
                               "max_trains": st.max_trains, "train_capacity": st.train_capacity, "buffer_capacity": st.buffer_capacity, "fuel_item": st.fuel_item});
            stations_out.push(brief.clone());
            if st.kind == "refuel" {
                refuel.push(brief);
            } else if let Some(it) = st.item.as_ref().filter(|i| !i.is_empty()) {
                let slot = by_item.entry(it.clone()).or_insert_with(blank);
                *slot.get_mut(if st.kind == "load" { "load_stations" } else { "unload_stations" }).unwrap() += 1;
            }
        }
        let mut trains_out = Vec::new();
        let mut pending_out = Vec::new();
        for tr in self.state.trains.values() {
            let slot = by_item.entry(tr.item.clone()).or_insert_with(blank);
            *slot.get_mut("trains").unwrap() += 1;
            if tr.activated {
                *slot.get_mut("active_trains").unwrap() += 1;
            } else {
                *slot.get_mut("pending_trains").unwrap() += 1;
                pending_out.push(json!({"id": tr.id, "item": tr.item, "group": tr.group, "mode": tr.pending_mode, "pos": tr.train_pos.map(|p| json!([p.0, p.1]))}));
            }
            trains_out.push(json!({"id": tr.id, "item": tr.item, "group": tr.group, "wagons": tr.wagons, "load_station": tr.load_station, "unload_station": tr.unload_station,
                                   "refuel_station": tr.refuel_station, "train_id": tr.train_id, "activated": tr.activated, "pending_mode": tr.pending_mode,
                                   "fuel_item": tr.fuel_item, "has_refuel_interrupt": !tr.interrupts.is_empty()}));
        }
        let st_file = match &self.c.store {
            Some(s) => s.path_for(Some(&surf)).to_string_lossy().to_string(),
            None => surf.clone(),
        };
        let obj_or = |k: &str| live.get(k).filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
        let mut out = json!({
            "ok": true, "surface": surf, "state_file": st_file,
            "local": {"stations": stations_out, "trains": trains_out, "segments": self.state.segments.len(), "by_item": by_item,
                      "has_refuel_station": !refuel.is_empty(), "refuel_stations": refuel, "pending_activation": pending_out},
            "live_available": live_available,
            "live": {"station_groups": lua_list(live.get("station_groups").unwrap_or(&Value::Null)), "stations_by_name": obj_or("stations_by_name"),
                     "train_groups": obj_or("train_groups"), "low_fuel_alerts": lua_list(live.get("low_fuel_alerts").unwrap_or(&Value::Null)), "totals": obj_or("totals")},
        });
        if let Some(e) = live_error {
            out["live_error"] = json!(e);
        }
        Ok(out)
    }
}

pub type RailNetworkLogistics = RailNetworkManager;
