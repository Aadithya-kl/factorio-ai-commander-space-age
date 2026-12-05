//! Factorio 2.1 双轨右行（RHD）多车铁路网标准积木与同名供需站模板。
//!
//! 轨道几何遵循 2×2 偶数轨格（中心为奇数坐标）与 TURN_90 弯轨表；双轨中心距 6 格；
//! T 字岔口入口链式信号 / 出口普通信号 / 内部链式隔离；同名站 `[L] item` / `[U] item` / `[Refuel]`
//! 用算术组合器把缓冲箱库存换算成 signal-L 动态限车。

use super::base::{dirv, make, Entity, Layout, Port, Tile, E, LOGISTIC_CHESTS, N, S, W};
use super::rail::{build_turn, rail_entity, turn_90, CARGO_WAGON, CURVED_A, CURVED_B, LOCOMOTIVE, RAIL_CHAIN_SIGNAL, RAIL_SIGNAL, STRAIGHT_RAIL, TRAIN_STOP};
use crate::core::utils::{py_round0, Error, Json, Map, Result};
use crate::rules::gamedata::GameData;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

pub const DUAL_TRACK_SPACING: i64 = 6;
pub const CARGO_WAGON_SLOTS: i64 = 40;
pub const STEEL_CHEST_SLOTS: i64 = 48;
pub const ARITHMETIC_COMBINATOR: &str = "arithmetic-combinator";
pub const CONSTANT_COMBINATOR: &str = "constant-combinator";
pub const BIG_ELECTRIC_POLE: &str = "big-electric-pole";
pub const REFUEL_STATION_NAME: &str = "[Refuel]";
pub const CIRCUIT_WIRE_MAX_DIST: f64 = 9.0;
pub const TRACK_ONLY_ENTITIES: [&str; 3] = [STRAIGHT_RAIL, CURVED_A, CURVED_B];

pub fn chest_slots(chest: &str) -> Option<i64> {
    Some(match chest {
        "wooden-chest" => 16,
        "iron-chest" => 32,
        "steel-chest" | "passive-provider-chest" | "active-provider-chest" | "storage-chest" | "requester-chest" | "buffer-chest" => 48,
        _ => return None,
    })
}

/// 内置常见大宗物品堆叠数回退表（离线 GameData.items 缺原型时使用）。
pub const DEFAULT_STACK_SIZES: [(&str, i64); 26] = [
    ("iron-ore", 50), ("copper-ore", 50), ("coal", 50), ("stone", 50), ("uranium-ore", 50), ("tungsten-ore", 50), ("calcite", 50), ("scrap", 50),
    ("holmium-ore", 50), ("iron-plate", 100), ("copper-plate", 100), ("steel-plate", 100), ("stone-brick", 100), ("plastic-bar", 100), ("sulfur", 50),
    ("iron-gear-wheel", 100), ("copper-cable", 200), ("electronic-circuit", 200), ("advanced-circuit", 200), ("processing-unit", 100), ("battery", 200),
    ("low-density-structure", 10), ("solid-fuel", 50), ("rocket-fuel", 10), ("nuclear-fuel", 1), ("wood", 100),
];

pub fn default_stack_size(item: &str) -> Option<i64> {
    DEFAULT_STACK_SIZES.iter().find(|(n, _)| *n == item).map(|(_, s)| *s)
}

/// TURN_90 的固定顺序（同名 (实体, 方向) 键后写覆盖先写）。
const TURN_KEYS: [(i64, i64); 8] = [(E, S), (E, N), (W, N), (W, S), (N, E), (N, W), (S, W), (S, E)];

fn curve_rel_tiles() -> &'static HashMap<(&'static str, i64), Vec<Tile>> {
    static M: OnceLock<HashMap<(&'static str, i64), Vec<Tile>>> = OnceLock::new();
    M.get_or_init(|| {
        let half_w = 1.1f64;
        let mut rel_map = HashMap::new();
        for (di, dout) in TURN_KEYS {
            let ((edx, edy), pieces) = turn_90(di, dout).unwrap();
            let (vi, vo) = (dirv(di), dirv(dout));
            let p0 = (vi.0 as f64, vi.1 as f64);
            let p1 = ((edx - vo.0) as f64, (edy - vo.1) as f64);
            let cx = p0.0 + 13.0 * vo.0 as f64;
            let cy = p0.1 + 13.0 * vo.1 as f64;
            let v0 = (p0.0 - cx, p0.1 - cy);
            let v1 = (p1.0 - cx, p1.1 - cy);
            for (idx, (name, dx, dy, d, _)) in pieces.iter().enumerate() {
                let t0 = (std::f64::consts::PI / 2.0) * (idx as f64 / 4.0);
                let t1 = (std::f64::consts::PI / 2.0) * ((idx + 1) as f64 / 4.0);
                let pts: Vec<(f64, f64)> = (0..17)
                    .map(|k| {
                        let a = t0 + (t1 - t0) * k as f64 / 16.0;
                        (cx + v0.0 * a.cos() + v1.0 * a.sin(), cy + v0.1 * a.cos() + v1.1 * a.sin())
                    })
                    .collect();
                let mut tiles = Vec::new();
                for y in (dy - 5)..(dy + 5) {
                    for x in (dx - 5)..(dx + 5) {
                        for &(ax, ay) in &pts {
                            let nx = (x as f64).max(((x + 1) as f64).min(ax));
                            let ny = (y as f64).max(((y + 1) as f64).min(ay));
                            if (ax - nx).hypot(ay - ny) < half_w {
                                tiles.push((x - dx, y - dy));
                                break;
                            }
                        }
                    }
                }
                rel_map.insert((*name, *d), tiles);
            }
        }
        rel_map
    })
}

pub fn norm_dir_str(direction: &str) -> Result<i64> {
    match direction.trim().to_lowercase().as_str() {
        "n" | "north" => Ok(N),
        "e" | "east" => Ok(E),
        "s" | "south" => Ok(S),
        "w" | "west" => Ok(W),
        _ => Err(Error::Value(format!("不支持的方向名：'{}'（仅支持 N/E/S/W）", direction))),
    }
}

pub fn norm_dir(d: i64) -> Result<i64> {
    if [N, E, S, W].contains(&d) {
        Ok(d)
    } else {
        Err(Error::Value(format!("不支持的方向枚举：{}（仅支持 N=0, E=4, S=8, W=12）", d)))
    }
}

/// 标准共享装货站名：`[L] <item>`。
pub fn load_station_name(item: &str) -> Result<String> {
    let c = item.trim();
    if c.is_empty() {
        return Err(Error::Value("物品名不能为空".into()));
    }
    Ok(format!("[L] {}", c))
}

/// 标准共享卸货站名：`[U] <item>`。
pub fn unload_station_name(item: &str) -> Result<String> {
    let c = item.trim();
    if c.is_empty() {
        return Err(Error::Value("物品名不能为空".into()));
    }
    Ok(format!("[U] {}", c))
}

/// 查询物品单组堆叠数：override → GameData.items → 常见大宗物品默认表 → 50。
pub fn item_stack_size(item: &str, data: &GameData, ov: Option<i64>) -> Result<i64> {
    if let Some(o) = ov {
        if o < 1 {
            return Err(Error::Value(format!("stack_size 必须 ≥ 1，收到 {}", o)));
        }
        return Ok(o);
    }
    if let Some(p) = data.items.get(item) {
        if p.stack_size > 0 {
            return Ok(p.stack_size);
        }
    }
    Ok(default_stack_size(item).unwrap_or(50))
}

/// 1-N 货运列车的单趟满载件数 = wagons × 40 格 × stack_size。
pub fn train_cargo_capacity(item: &str, wagons: i64, data: &GameData, stack_size: Option<i64>) -> Result<i64> {
    if wagons < 1 {
        return Err(Error::Value(format!("wagons 必须 ≥ 1，收到 {}", wagons)));
    }
    Ok(wagons * CARGO_WAGON_SLOTS * item_stack_size(item, data, stack_size)?)
}

/// 在奇数中心 (cx, cy) 的直轨右侧放置右行信号灯的格子坐标。
pub fn rhd_signal_tile(cx: i64, cy: i64, travel_d: i64) -> Tile {
    match travel_d {
        E => (cx, cy + 1),
        W => (cx, cy - 2),
        N => (cx + 1, cy),
        _ => (cx - 2, cy),
    }
}

fn sig(data: &GameData, name: &str, cx: i64, cy: i64, d: i64, role: &str) -> Result<Entity> {
    let (x, y) = rhd_signal_tile(cx, cy, d);
    Ok(make(data, name, x, y, d)?.role(role))
}

/// 平移布局到靠近 (0, 0) 的非负坐标，同时保持所有直轨左上角落在偶数格。
fn normalize_even_origin(lay: Layout) -> Layout {
    if lay.entities.is_empty() {
        return lay;
    }
    let (x0, y0, _, _) = lay.bbox();
    let sr = lay.entities.iter().find(|e| e.name == STRAIGHT_RAIL);
    let (mut dx, mut dy) = (-x0, -y0);
    if let Some(sr) = sr {
        if (sr.x + dx).rem_euclid(2) != 0 {
            dx += 1;
        }
        if (sr.y + dy).rem_euclid(2) != 0 {
            dy += 1;
        }
    } else {
        dx = -(x0.div_euclid(2) * 2);
        dy = -(y0.div_euclid(2) * 2);
    }
    let mut moved = lay.moved(dx, dy);
    for e in moved.entities.iter_mut() {
        if e.name == STRAIGHT_RAIL && (e.d == S || e.d == W) {
            e.d = if e.d == S { N } else { E };
        }
    }
    moved
}

/// 沿双轨中央脊计算电线杆左上角偏移列表。
fn spine_pole_offsets(length: i64, pole_w: i64, wire_dist: f64) -> Vec<i64> {
    let step = 2.max(((wire_dist - 2.0) / 2.0).floor() as i64 * 2);
    if length <= pole_w {
        return vec![0];
    }
    let start = if length >= pole_w + 4 { 2 } else { 0 };
    let mut xs = vec![start];
    let mut cur = start;
    let max_x = length - pole_w;
    while cur + step <= max_x {
        cur += step;
        xs.push(cur);
    }
    let tail = 0.max(max_x - if max_x >= 4 { 2 } else { 0 });
    if tail > *xs.last().unwrap() && (length - xs.last().unwrap()) > step.div_euclid(2) {
        xs.push(tail);
    }
    xs.sort();
    xs.dedup();
    xs
}

fn check_pole(data: &GameData, pole: &str) -> Result<()> {
    if !data.poles.contains_key(pole) {
        return Err(Error::Value(format!("未知电线杆：{}", pole)));
    }
    Ok(())
}

/// 标准 2.1 双轨右行直段（中心距 6、成对正向 rail-signal、中央电杆脊）。
pub fn build_dual_straight(length: i64, direction: i64, data: &GameData, signal_spacing: i64, pole: &str) -> Result<Layout> {
    if length < 2 {
        return Err(Error::Value(format!("双轨直段长度必须 ≥ 2 格，收到 {}", length)));
    }
    if signal_spacing < 4 {
        return Err(Error::Value(format!("信号灯间距必须 ≥ 4 格，收到 {}", signal_spacing)));
    }
    check_pole(data, pole)?;
    let d = norm_dir(direction)?;
    let n_rails = 1.max((length + 1) / 2);
    let actual_len = 2 * n_rails;
    let ps = &data.poles[pole];
    let (pw, ph) = ps.size;
    if pw.max(ph) > 2 {
        return Err(Error::Value(format!("双轨中央净空为 4 格，电杆 {} 尺寸 ({}, {}) 过大", pole, pw, ph)));
    }
    let mut ents = Vec::new();
    let horiz = d == E || d == W;
    for k in 0..n_rails {
        let c = 2 * k + 1;
        if horiz {
            ents.push(rail_entity(STRAIGHT_RAIL, c, 3, E, "rail_westbound"));
            ents.push(rail_entity(STRAIGHT_RAIL, c, 9, E, "rail_eastbound"));
        } else {
            ents.push(rail_entity(STRAIGHT_RAIL, 3, c, N, "rail_southbound"));
            ents.push(rail_entity(STRAIGHT_RAIL, 9, c, N, "rail_northbound"));
        }
    }
    let sig_step = 4.max(signal_spacing.div_euclid(2) * 2);
    let mut sig_centers = Vec::new();
    if actual_len < sig_step {
        sig_centers.push(2 * (n_rails / 2) + 1);
    } else {
        let mut c = if actual_len >= 6 { 3 } else { 1 };
        while c < actual_len {
            sig_centers.push(c);
            c += sig_step;
        }
    }
    for &sc in &sig_centers {
        if horiz {
            ents.push(sig(data, RAIL_SIGNAL, sc, 9, E, "signal")?);
            ents.push(sig(data, RAIL_SIGNAL, sc, 3, W, "signal")?);
        } else {
            ents.push(sig(data, RAIL_SIGNAL, 3, sc, S, "signal")?);
            ents.push(sig(data, RAIL_SIGNAL, 9, sc, N, "signal")?);
        }
    }
    let pole_offs = spine_pole_offsets(actual_len, if horiz { pw } else { ph }, ps.wire_distance);
    for &po in &pole_offs {
        if horiz {
            ents.push(make(data, pole, po, 5, N)?.role("power"));
        } else {
            ents.push(make(data, pole, 5, po, N)?.role("power"));
        }
    }
    let tracks = if horiz {
        json!({"westbound": {"cy": 3, "d": W, "x_range": [1, actual_len - 1]}, "eastbound": {"cy": 9, "d": E, "x_range": [1, actual_len - 1]}})
    } else {
        json!({"southbound": {"cx": 3, "d": S, "y_range": [1, actual_len - 1]}, "northbound": {"cx": 9, "d": N, "y_range": [1, actual_len - 1]}})
    };
    Ok(Layout {
        name: format!("dual-straight-{}-{}", actual_len, if horiz { "ew" } else { "ns" }),
        entities: ents,
        info: crate::world::store::map_from(json!({
            "kind": "dual_straight", "length": actual_len, "direction": d, "track_spacing": DUAL_TRACK_SPACING,
            "signal_pairs": sig_centers.len(), "poles": pole_offs.len(), "tracks": tracks,
        })),
        ..Default::default()
    })
}

/// 标准 2.1 双轨右行 90° 弯道。turn = "right" | "left"，direction 为驶入方向。
pub fn build_dual_curve_90(data: &GameData, turn: &str, direction: i64, pole: &str) -> Result<Layout> {
    if turn != "right" && turn != "left" {
        return Err(Error::Value(format!("turn 只能是 'right' 或 'left'，收到 '{}'", turn)));
    }
    check_pole(data, pole)?;
    let d = norm_dir(direction)?;
    let mut base = Layout { name: "dual-curve-base".into(), ..Default::default() };
    for cx in [1, 3, 5] {
        base.add(rail_entity(STRAIGHT_RAIL, cx, 9, E, "rail_inner"));
    }
    for e in build_turn(5, 9, E, S, "rail_inner", false).0 {
        base.add(e);
    }
    for cy in [25, 27] {
        base.add(rail_entity(STRAIGHT_RAIL, 19, cy, S, "rail_inner"));
    }
    for cy in [27, 25, 23, 21, 19, 17] {
        base.add(rail_entity(STRAIGHT_RAIL, 25, cy, N, "rail_outer"));
    }
    for e in build_turn(25, 17, N, W, "rail_outer", false).0 {
        base.add(e);
    }
    for cx in [9, 7, 5, 3, 1] {
        base.add(rail_entity(STRAIGHT_RAIL, cx, 3, W, "rail_outer"));
    }
    base.add(sig(data, RAIL_SIGNAL, 3, 9, E, "signal")?);
    base.add(sig(data, RAIL_SIGNAL, 3, 3, W, "signal")?);
    base.add(sig(data, RAIL_SIGNAL, 19, 25, S, "signal")?);
    base.add(sig(data, RAIL_SIGNAL, 25, 25, N, "signal")?);
    let wire = data.poles[pole].wire_distance;
    let (pw, ph) = data.poles[pole].size;
    base.add(make(data, pole, 1, 5, N)?.role("power"));
    if wire < 29.0 {
        if pw.max(ph) <= 1 {
            for (px, py) in [(7, 5), (12, 7), (16, 10), (20, 15), (21, 20)] {
                base.add(make(data, pole, px, py, N)?.role("power"));
            }
        } else {
            base.add(make(data, pole, 16, 9, N)?.role("power"));
        }
    }
    base.add(make(data, pole, 21, 25, N)?.role("power"));
    let k = match (d, turn) {
        (E, "right") | (N, "left") => 0,
        (S, "right") | (E, "left") => 1,
        (W, "right") | (S, "left") => 2,
        _ => 3,
    };
    let mut out = normalize_even_origin(base.rotated(k)?);
    out.name = format!("dual-curve-90-{}-d{}", turn, d);
    let sc = out.entities.iter().filter(|e| e.name == RAIL_SIGNAL).count();
    out.info = crate::world::store::map_from(json!({
        "kind": "dual_curve_90", "turn": turn, "direction": d, "rotation_steps": k, "track_spacing": DUAL_TRACK_SPACING, "signal_count": sc,
    }));
    Ok(out)
}

/// 标准 2.1 双轨右行 T 字三向岔口（入口链式 + 出口普通 + 内部隔离链式信号）。
pub fn build_dual_t_junction(data: &GameData, direction: i64, pole: &str) -> Result<Layout> {
    check_pole(data, pole)?;
    let d = norm_dir(direction)?;
    let (cy_w, cy_e) = (3, 9);
    let (cx_s, cx_n) = (19, 25);
    let mut base = Layout { name: "dual-t-junction-base".into(), ..Default::default() };
    let mut seen: HashSet<(i64, i64, i64)> = HashSet::new();
    let mut add_straight = |base: &mut Layout, cx: i64, cy: i64, sd: i64, role: &str| {
        let key = (cx, cy, if sd == N || sd == S { N } else { E });
        if seen.insert(key) {
            base.add(rail_entity(STRAIGHT_RAIL, cx, cy, sd, role));
        }
    };
    for cx in (1..44).step_by(2) {
        add_straight(&mut base, cx, cy_w, W, "rail_trunk_w");
        add_straight(&mut base, cx, cy_e, E, "rail_trunk_e");
    }
    for cy in (17..28).step_by(2) {
        add_straight(&mut base, cx_s, cy, S, "rail_branch_s");
        add_straight(&mut base, cx_n, cy, N, "rail_branch_n");
    }
    let turns = [("turn_w_to_s", (cx_s - 14, cy_e), E, S), ("turn_n_to_e", (cx_n, cy_e + 14), N, E), ("turn_e_to_s", (cx_s + 14, cy_w), W, S), ("turn_n_to_w", (cx_n, cy_w + 14), N, W)];
    for (role, (ox, oy), di, dout) in turns {
        let (t, _) = build_turn(ox, oy, di, dout, role, false);
        let n = t.len();
        for e in t.into_iter().take(n - 1) {
            base.add(e);
        }
    }
    base.add(sig(data, RAIL_CHAIN_SIGNAL, 3, cy_e, E, "signal_entry")?);
    base.add(sig(data, RAIL_SIGNAL, 3, cy_w, W, "signal_exit")?);
    base.add(sig(data, RAIL_CHAIN_SIGNAL, 41, cy_w, W, "signal_entry")?);
    base.add(sig(data, RAIL_SIGNAL, 41, cy_e, E, "signal_exit")?);
    base.add(sig(data, RAIL_CHAIN_SIGNAL, cx_n, 25, N, "signal_entry")?);
    base.add(sig(data, RAIL_SIGNAL, cx_s, 25, S, "signal_exit")?);
    base.add(sig(data, RAIL_CHAIN_SIGNAL, 21, cy_w, W, "signal_internal")?);
    base.add(sig(data, RAIL_CHAIN_SIGNAL, 17, cy_e, E, "signal_internal")?);
    base.add(sig(data, RAIL_CHAIN_SIGNAL, 27, cy_e, E, "signal_internal")?);
    let wire = data.poles[pole].wire_distance;
    let (pw, ph) = data.poles[pole].size;
    for (px, py) in [(1, 5), (41, 5), (21, 25)] {
        base.add(make(data, pole, px, py, N)?.role("power"));
    }
    if wire < 29.0 {
        if pw.max(ph) <= 1 {
            for (px, py) in [(7, 5), (7, 11), (11, 14), (15, 19), (21, 20), (28, 19), (33, 14), (37, 11), (37, 5)] {
                base.add(make(data, pole, px, py, N)?.role("power"));
            }
        } else {
            base.add(make(data, pole, 9, 13, N)?.role("power"));
            base.add(make(data, pole, 33, 13, N)?.role("power"));
        }
    }
    let k = match d {
        E => 0,
        S => 1,
        W => 2,
        _ => 3,
    };
    let mut out = normalize_even_origin(base.rotated(k)?);
    out.name = format!("dual-t-junction-d{}", d);
    let cnt = |r: &str| out.entities.iter().filter(|e| e.role == r).count();
    let info = json!({
        "kind": "dual_t_junction", "direction": d, "rotation_steps": k, "track_spacing": DUAL_TRACK_SPACING,
        "entry_chain_signals": cnt("signal_entry"), "exit_rail_signals": cnt("signal_exit"), "internal_chain_signals": cnt("signal_internal"),
    });
    out.info = crate::world::store::map_from(info);
    Ok(out)
}

// ---------------------------------------------------------------------------
// 同名供需站（[L] <item> / [U] <item> / [Refuel]）与动态 trains_limit 电路
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NetworkStationSpec {
    pub mode: String,
    pub item: String,
    pub station: Option<String>,
    pub wagons: i64,
    pub facing: i64,
    pub belt: String,
    pub inserter: String,
    pub pole: String,
    pub chest: String,
    pub bar: Option<i64>,
    pub stack_size: Option<i64>,
    pub max_trains: i64,
    pub fuel_item: String,
    pub fuel_request_count: Option<i64>,
    pub refuel_chest: String,
    pub trains_limit: i64,
}

impl NetworkStationSpec {
    pub fn new(mode: &str, item: &str) -> Self {
        NetworkStationSpec {
            mode: mode.into(),
            item: item.into(),
            station: None,
            wagons: 2,
            facing: W,
            belt: "fast-transport-belt".into(),
            inserter: "fast-inserter".into(),
            pole: "medium-electric-pole".into(),
            chest: "steel-chest".into(),
            bar: Some(16),
            stack_size: None,
            max_trains: 2,
            fuel_item: "rocket-fuel".into(),
            fuel_request_count: None,
            refuel_chest: "requester-chest".into(),
            trains_limit: 1,
        }
    }
    /// build_refuel_station(data, fuel_item=…) 关键字调用路径的默认规格。
    pub fn refuel(fuel_item: &str) -> Self {
        let mut s = NetworkStationSpec::new("refuel", fuel_item);
        s.station = Some(REFUEL_STATION_NAME.into());
        s.fuel_item = fuel_item.into();
        s
    }
    pub fn resolved_station_name(&self) -> Result<String> {
        if let Some(s) = self.station.as_ref().filter(|s| !s.trim().is_empty()) {
            return Ok(s.trim().into());
        }
        match self.mode.as_str() {
            "load" => load_station_name(&self.item),
            "unload" => unload_station_name(&self.item),
            _ => Ok(REFUEL_STATION_NAME.into()),
        }
    }
}

fn belt_chain(data: &GameData, belt: &str, pts: &[(i64, i64, i64)], role: &str) -> Result<Vec<Entity>> {
    pts.iter().map(|(x, y, d)| make(data, belt, *x, *y, *d).map(|e| e.role(role))).collect()
}

fn rot180(d: i64) -> i64 {
    match d {
        N => S,
        S => N,
        E => W,
        _ => E,
    }
}

fn flip_pt(v: &Json, width: i64, height: i64) -> Json {
    let mut o = Map::new();
    if let Some(n) = v.get("name") {
        o.insert("name".into(), n.clone());
    }
    o.insert("cx".into(), json!(width - v["cx"].as_i64().unwrap_or(0)));
    o.insert("cy".into(), json!(height - v["cy"].as_i64().unwrap_or(0)));
    o.insert("d".into(), json!(rot180(v["d"].as_i64().unwrap_or(0))));
    Value::Object(o)
}

/// 绕 (width, height) 中心旋转 180°（W → E），同步变换实体、端口、电路坐标与车厢位姿。
fn flip_station_180(lay: &Layout, width: i64, height: i64, train: &[Json], entry: &Json, exit: &Json) -> Result<(Layout, Vec<Json>, Json, Json)> {
    let mut flipped = lay.rotated(2)?.moved(width, height);
    for e in flipped.entities.iter_mut() {
        if e.name == STRAIGHT_RAIL {
            e.d = E;
        }
    }
    let nt = train.iter().map(|c| flip_pt(c, width, height)).collect();
    Ok((flipped, nt, flip_pt(entry, width, height), flip_pt(exit, width, height)))
}

fn train_local_of(loco_cx: i64, wagon_xs: &[i64]) -> Vec<Json> {
    let mut v = vec![json!({"name": LOCOMOTIVE, "cx": loco_cx, "cy": 5, "d": W})];
    v.extend(wagon_xs.iter().map(|wx0| json!({"name": CARGO_WAGON, "cx": wx0 + 3, "cy": 5, "d": W})));
    v
}

fn build_cargo_network_station(spec: &NetworkStationSpec, data: &GameData) -> Result<Layout> {
    if spec.mode != "load" && spec.mode != "unload" {
        return Err(Error::Value(format!("货运站模式只能是 load 或 unload，收到 '{}'", spec.mode)));
    }
    check_pole(data, &spec.pole)?;
    let ps = &data.poles[&spec.pole];
    if ps.size.0.max(ps.size.1) > 1 {
        return Err(Error::Value(format!("货运站台需使用 1×1 电线杆（small-electric-pole / medium-electric-pole），收到 {}", spec.pole)));
    }
    if !data.belts.contains_key(&spec.belt) {
        return Err(Error::Value(format!("未知传送带：{}", spec.belt)));
    }
    let n_wag = spec.wagons;
    let st_name = spec.resolved_station_name()?;
    let splitter = data.splitter_for(&spec.belt)?;
    let small_pole = ps.supply_distance < 3.0;
    let st_x = 6;
    let wagon_xs: Vec<i64> = (0..n_wag).map(|i| st_x + 8 + 7 * i).collect();
    let last_wagon_end = wagon_xs.last().unwrap() + 5;
    let n_rails = (last_wagon_end + 6 + 1) / 2;
    let width = n_rails * 2;
    let belt_rows = 2 * ((n_wag + 1) / 2);
    let raw_height = 9 + belt_rows;
    let height = raw_height + raw_height % 2;
    let mut lay = Layout { name: format!("net-{}-{}-1x{}", spec.mode, spec.item, n_wag), ..Default::default() };
    for k in 0..n_rails {
        lay.add(rail_entity(STRAIGHT_RAIL, 2 * k + 1, 5, E, "rail"));
    }
    lay.add(sig(data, RAIL_SIGNAL, 3, 5, W, "signal_exit")?);
    lay.add(sig(data, RAIL_SIGNAL, width - 3, 5, W, "signal_entry")?);
    let ins_dir = if spec.mode == "load" { S } else { N };
    let chest_max_slots = chest_slots(&spec.chest).unwrap_or(STEEL_CHEST_SLOTS);
    let effective_bar = spec.bar.map(|b| b.min(chest_max_slots));
    let mut buffer: Vec<(i64, i64)> = Vec::new();
    let mut pole_xs: Vec<i64> = Vec::new();
    for &wx0 in &wagon_xs {
        let skip_x = if small_pole { wx0 + 2 } else { -1 };
        for x in wx0..wx0 + 6 {
            if x == skip_x {
                pole_xs.push(x);
                continue;
            }
            lay.add(make(data, &spec.inserter, x, 6, ins_dir)?.role("wag_ins"));
            let mut cc = Map::new();
            cc.insert("read_contents".into(), json!(true));
            if let Some(p) = buffer.last() {
                cc.insert("wires".into(), json!([[p.0, p.1]]));
            }
            let mut ch = make(data, &spec.chest, x, 7, N)?.role("buffer");
            ch.bar = effective_bar;
            ch.circuit = Some(cc);
            buffer.push((ch.x, ch.y));
            lay.add(ch);
            lay.add(make(data, &spec.inserter, x, 8, ins_dir)?.role("belt_ins"));
        }
        if !small_pole {
            pole_xs.push(wx0 - 1);
        }
    }
    pole_xs.push(wagon_xs.last().unwrap() + 6);
    if small_pole {
        for i in 0..(n_wag - 1) as usize {
            pole_xs.push(wagon_xs[i] + 6);
        }
        pole_xs.push(wagon_xs[0] - 1);
    }
    if small_pole {
        pole_xs.extend([10, 8]);
    } else {
        pole_xs.push(10);
    }
    pole_xs.sort();
    pole_xs.dedup();
    for px in pole_xs {
        if px == 8 {
            lay.add(make(data, &spec.pole, 8, 8, N)?.role("power"));
        } else {
            lay.add(make(data, &spec.pole, px, 7, N)?.role("power"));
        }
    }
    let st_size = item_stack_size(&spec.item, data, spec.stack_size)?;
    let train_cap = train_cargo_capacity(&spec.item, n_wag, data, Some(st_size))?;
    let slots_per_chest = effective_bar.unwrap_or(chest_max_slots);
    let buffer_cap = buffer.len() as i64 * slots_per_chest * st_size;
    let first = json!([buffer[0].0, buffer[0].1]);
    let mk_comb = |name: &str, x: i64, y: i64, circuit: Json, role: &str| -> Result<Entity> {
        let mut e = make(data, name, x, y, N)?.role(role);
        e.circuit = Some(crate::world::store::map_from(circuit));
        Ok(e)
    };
    let calc: (i64, i64);
    if spec.mode == "load" {
        let c = mk_comb(
            ARITHMETIC_COMBINATOR,
            8,
            6,
            json!({"kind": "arithmetic", "mode": "load_limit", "first_signal": {"type": "item", "name": spec.item}, "operation": "/",
                   "second_constant": train_cap, "output_signal": {"type": "virtual", "name": "signal-L"}, "wires": [first], "src_end": "in"}),
            "limit_calc",
        )?;
        calc = (c.x, c.y);
        lay.add(c);
    } else {
        let k = mk_comb(CONSTANT_COMBINATOR, 9, 8, json!({"kind": "constant", "mode": "unload_capacity", "signals": {"signal-C": buffer_cap}}), "limit_const")?;
        let kp = (k.x, k.y);
        lay.add(k);
        let s = mk_comb(
            ARITHMETIC_COMBINATOR,
            9,
            6,
            json!({"kind": "arithmetic", "mode": "unload_space", "first_signal": {"type": "virtual", "name": "signal-C"}, "operation": "-",
                   "second_signal": {"type": "item", "name": spec.item}, "output_signal": {"type": "virtual", "name": "signal-S"},
                   "wires": [first, [kp.0, kp.1]], "src_end": "in"}),
            "limit_sub",
        )?;
        let sp = (s.x, s.y);
        lay.add(s);
        let c = mk_comb(
            ARITHMETIC_COMBINATOR,
            7,
            6,
            json!({"kind": "arithmetic", "mode": "unload_limit", "first_signal": {"type": "virtual", "name": "signal-S"}, "operation": "/",
                   "second_constant": train_cap, "output_signal": {"type": "virtual", "name": "signal-L"}, "src": [sp.0, sp.1], "src_end": "in", "dst_end": "out"}),
            "limit_calc",
        )?;
        calc = (c.x, c.y);
        lay.add(c);
    }
    let mut stop = Entity::new(TRAIN_STOP, st_x, 2, 2, 2, W).role("station");
    stop.station = Some(st_name.clone());
    stop.trains_limit = Some(0);
    stop.circuit_limit = Some((calc.0, calc.1, "signal-L".into(), spec.max_trains));
    stop.circuit = Some(crate::world::store::map_from(json!({
        "kind": "train_limit", "set_trains_limit": true, "trains_limit_signal": "signal-L", "max_trains": spec.max_trains,
        "src": [calc.0, calc.1], "dst_end": "out",
    })));
    lay.add(stop);
    let belt_rate = data.belts[&spec.belt].items_per_s;
    let (port_x, split_x) = (10, 12);
    let item = vec![spec.item.clone()];
    let mut pair_idx = 0usize;
    while (pair_idx as i64) < n_wag {
        let y_top = 9 + pair_idx as i64;
        let w_a = wagon_xs[pair_idx];
        let has_pair = ((pair_idx + 1) as i64) < n_wag;
        let p_name = format!("{}_{}", if spec.mode == "load" { "in" } else { "out" }, pair_idx / 2);
        if !has_pair {
            let mut pts: Vec<(i64, i64, i64)> = Vec::new();
            if spec.mode == "unload" {
                pts.extend(((w_a)..=(w_a + 5)).rev().map(|x| (x, 9, W)));
                if y_top > 9 {
                    pts.extend((9..y_top).map(|y| (w_a - 1, y, S)));
                    pts.extend((port_x..=(w_a - 1)).rev().map(|x| (x, y_top, W)));
                } else {
                    pts.extend((port_x..=(w_a - 1)).rev().map(|x| (x, 9, W)));
                }
                for e in belt_chain(data, &spec.belt, &pts, "belt")? {
                    lay.add(e);
                }
                lay.ports.push(Port::new("out", &p_name, item.clone(), port_x, y_top, W, belt_rate).external());
            } else {
                if y_top > 9 {
                    pts.extend((port_x..w_a - 1).map(|x| (x, y_top, E)));
                    pts.extend(((10)..=y_top).rev().map(|y| (w_a - 1, y, N)));
                    pts.extend(((w_a - 1)..(w_a + 6)).map(|x| (x, 9, E)));
                } else {
                    pts.extend((port_x..(w_a + 6)).map(|x| (x, 9, E)));
                }
                for e in belt_chain(data, &spec.belt, &pts, "belt")? {
                    lay.add(e);
                }
                lay.ports.push(Port::new("in", &p_name, item.clone(), port_x, y_top, E, belt_rate).external());
            }
        } else {
            let w_b = wagon_xs[pair_idx + 1];
            let y_bot = y_top + 1;
            if spec.mode == "unload" {
                let mut pa: Vec<(i64, i64, i64)> = ((w_a)..=(w_a + 5)).rev().map(|x| (x, 9, W)).collect();
                if y_top > 9 {
                    pa.extend((9..y_top).map(|y| (w_a - 1, y, S)));
                    pa.extend(((split_x + 1)..=(w_a - 1)).rev().map(|x| (x, y_top, W)));
                } else {
                    pa.extend(((split_x + 1)..=(w_a - 1)).rev().map(|x| (x, 9, W)));
                }
                let mut pb: Vec<(i64, i64, i64)> = ((w_b)..=(w_b + 5)).rev().map(|x| (x, 9, W)).collect();
                pb.extend((9..y_bot).map(|y| (w_b - 1, y, S)));
                pb.extend(((split_x + 1)..=(w_b - 1)).rev().map(|x| (x, y_bot, W)));
                pa.extend(pb);
                for e in belt_chain(data, &spec.belt, &pa, "belt")? {
                    lay.add(e);
                }
                lay.add(make(data, &splitter, split_x, y_top, W)?.role("balance"));
                lay.add(make(data, &spec.belt, 11, y_top, W)?.role("belt"));
                lay.add(make(data, &spec.belt, port_x, y_top, W)?.role("belt"));
                lay.ports.push(Port::new("out", &p_name, item.clone(), port_x, y_top, W, belt_rate).external());
            } else {
                lay.add(make(data, &spec.belt, port_x, y_top, E)?.role("belt"));
                lay.add(make(data, &spec.belt, 11, y_top, E)?.role("belt"));
                lay.add(make(data, &splitter, split_x, y_top, E)?.role("balance"));
                let mut pa: Vec<(i64, i64, i64)> = Vec::new();
                if y_top > 9 {
                    pa.extend(((split_x + 1)..(w_a - 1)).map(|x| (x, y_top, E)));
                    pa.extend((10..=y_top).rev().map(|y| (w_a - 1, y, N)));
                    pa.extend(((w_a - 1)..(w_a + 6)).map(|x| (x, 9, E)));
                } else {
                    pa.extend(((split_x + 1)..(w_a + 6)).map(|x| (x, 9, E)));
                }
                let mut pb: Vec<(i64, i64, i64)> = ((split_x + 1)..(w_b - 1)).map(|x| (x, y_bot, E)).collect();
                pb.extend((10..=y_bot).rev().map(|y| (w_b - 1, y, N)));
                pb.extend(((w_b - 1)..(w_b + 6)).map(|x| (x, 9, E)));
                pa.extend(pb);
                for e in belt_chain(data, &spec.belt, &pa, "belt")? {
                    lay.add(e);
                }
                lay.ports.push(Port::new("in", &p_name, item.clone(), port_x, y_top, E, belt_rate).external());
            }
        }
        pair_idx += 2;
    }
    let mut train_local = train_local_of(st_x + 4, &wagon_xs);
    let mut rail_entry = json!({"cx": width - 1, "cy": 5, "d": W});
    let mut rail_exit = json!({"cx": 1, "cy": 5, "d": W});
    if spec.facing == E {
        let (l, t, en, ex) = flip_station_180(&lay, width, height, &train_local, &rail_entry, &rail_exit)?;
        lay = l;
        train_local = t;
        rail_entry = en;
        rail_exit = ex;
    }
    lay.info = crate::world::store::map_from(json!({
        "kind": format!("network_{}_station", spec.mode), "mode": spec.mode, "item": spec.item, "station": st_name, "wagons": n_wag,
        "train_config": format!("1-{}", n_wag), "facing": spec.facing, "stack_size": st_size, "train_capacity": train_cap,
        "buffer_capacity": buffer_cap, "buffer_chests": buffer.len(), "max_trains": spec.max_trains, "limit_signal": "signal-L",
        "width": width, "height": height, "rail_entry": rail_entry, "rail_exit": rail_exit, "train_local": train_local,
    }));
    Ok(lay)
}

/// 共享同名装货站 `[L] <item>`。
pub fn build_network_load_station(spec: &NetworkStationSpec, data: &GameData) -> Result<Layout> {
    let mut s = spec.clone();
    s.mode = "load".into();
    build_cargo_network_station(&s, data)
}

/// 共享同名卸货站 `[U] <item>`。
pub fn build_network_unload_station(spec: &NetworkStationSpec, data: &GameData) -> Result<Layout> {
    let mut s = spec.clone();
    s.mode = "unload".into();
    build_cargo_network_station(&s, data)
}

/// 共享加油站 `[Refuel]`（请求箱/缓冲箱或带供钢箱 + 机车燃料机械臂 + 进出闭塞信号）。
pub fn build_refuel_station(spec: &NetworkStationSpec, data: &GameData) -> Result<Layout> {
    let mut spec = spec.clone();
    spec.mode = "refuel".into();
    check_pole(data, &spec.pole)?;
    let ps = &data.poles[&spec.pole];
    if ps.size.0.max(ps.size.1) > 1 {
        return Err(Error::Value(format!("加油站需使用 1×1 电线杆（small-electric-pole / medium-electric-pole），收到 {}", spec.pole)));
    }
    let n_wag = spec.wagons;
    let st_name = spec.resolved_station_name()?;
    let st_x = 6;
    let loco_cx = st_x + 4;
    let wagon_xs: Vec<i64> = (0..n_wag).map(|i| st_x + 8 + 7 * i).collect();
    let last_wagon_end = wagon_xs.last().unwrap() + 5;
    let n_rails = (last_wagon_end + 6 + 1) / 2;
    let width = n_rails * 2;
    let use_logistic = LOGISTIC_CHESTS.contains(&spec.refuel_chest.as_str());
    let height = if use_logistic { 10 } else { 12 };
    let mut lay = Layout { name: format!("net-refuel-{}-1x{}", spec.fuel_item, n_wag), ..Default::default() };
    for k in 0..n_rails {
        lay.add(rail_entity(STRAIGHT_RAIL, 2 * k + 1, 5, E, "rail"));
    }
    lay.add(sig(data, RAIL_SIGNAL, 3, 5, W, "signal_exit")?);
    lay.add(sig(data, RAIL_SIGNAL, width - 3, 5, W, "signal_entry")?);
    let mut stop = Entity::new(TRAIN_STOP, st_x, 2, 2, 2, W).role("station");
    stop.station = Some(st_name.clone());
    stop.trains_limit = Some(spec.trains_limit);
    lay.add(stop);
    let f_stack = item_stack_size(&spec.fuel_item, data, None)?;
    let req_cnt = spec.fuel_request_count.unwrap_or(20.max(2 * f_stack));
    for fx in [9, 11] {
        lay.add(make(data, &spec.inserter, fx, 6, S)?.role("fuel_ins"));
        if use_logistic {
            let mut ch = make(data, &spec.refuel_chest, fx, 7, N)?.role("fuel_chest");
            let mut req = indexmap::IndexMap::new();
            req.insert(spec.fuel_item.clone(), req_cnt);
            ch.req = Some(req);
            lay.add(ch);
        } else {
            let mut ch = make(data, &spec.refuel_chest, fx, 7, N)?.role("fuel_chest");
            ch.bar = Some(4);
            lay.add(ch);
            lay.add(make(data, &spec.inserter, fx, 8, S)?.role("fuel_belt_ins"));
        }
    }
    lay.add(make(data, &spec.pole, 10, 7, N)?.role("power"));
    if !use_logistic {
        for bx in [8, 9, 10, 11] {
            lay.add(make(data, &spec.belt, bx, 9, E)?.role("fuel_belt"));
        }
        let rate = data.belts.get(&spec.belt).ok_or_else(|| Error::Key(spec.belt.clone()))?.items_per_s;
        lay.ports.push(Port::new("in", "fuel_in", vec![spec.fuel_item.clone()], 8, 9, E, rate).external());
    }
    let mut train_local = train_local_of(loco_cx, &wagon_xs);
    let mut rail_entry = json!({"cx": width - 1, "cy": 5, "d": W});
    let mut rail_exit = json!({"cx": 1, "cy": 5, "d": W});
    if spec.facing == E {
        let (l, t, en, ex) = flip_station_180(&lay, width, height, &train_local, &rail_entry, &rail_exit)?;
        lay = l;
        train_local = t;
        rail_entry = en;
        rail_exit = ex;
    }
    lay.info = crate::world::store::map_from(json!({
        "kind": "network_refuel_station", "mode": "refuel", "station": st_name, "fuel_item": spec.fuel_item,
        "fuel_request_count": if use_logistic { json!(req_cnt) } else { Value::Null }, "refuel_chest": spec.refuel_chest,
        "wagons": n_wag, "train_config": format!("1-{}", n_wag), "facing": spec.facing, "trains_limit": spec.trains_limit,
        "width": width, "height": height, "rail_entry": rail_entry, "rail_exit": rail_exit, "train_local": train_local,
    }));
    Ok(lay)
}

// ---------------------------------------------------------------------------
// 车厢生成与离线校验辅助（碰撞、右行信号、组合器动态 L 仿真）
// ---------------------------------------------------------------------------

/// 按车站偶数世界左上角 (ox, oy) 生成单向 1-N 列车车厢实体（1 机车 + N 货厢）。
pub fn unidirectional_stock_entities(info: &Map, ox: i64, oy: i64) -> Vec<Entity> {
    let mut out = Vec::new();
    if let Some(Value::Array(tl)) = info.get("train_local") {
        for c in tl {
            let cx = ox + c["cx"].as_i64().unwrap_or(0);
            let cy = oy + c["cy"].as_i64().unwrap_or(0);
            let d = c["d"].as_i64().unwrap_or(0);
            let (w, h) = if d == E || d == W { (6, 2) } else { (2, 6) };
            out.push(Entity::new(c["name"].as_str().unwrap_or(""), cx - w / 2, cy - h / 2, w, h, d).role("train"));
        }
    }
    out
}

/// 铁轨实体的真实占用格（弯轨 = 4×4 包围盒 ∪ R=13 圆弧精确占用格）。
pub fn real_rail_tiles(e: &Entity) -> HashSet<Tile> {
    let mut tiles: HashSet<Tile> = e.tiles().collect();
    if e.name == CURVED_A || e.name == CURVED_B {
        if let Some(rel) = curve_rel_tiles().get(&(if e.name == CURVED_A { CURVED_A } else { CURVED_B }, e.d)) {
            let (fx, fy) = e.center();
            let (cx, cy) = (py_round0(fx), py_round0(fy));
            for (rx, ry) in rel {
                tiles.insert((cx + rx, cy + ry));
            }
        }
    }
    tiles
}

fn is_track(n: &str) -> bool {
    TRACK_ONLY_ENTITIES.contains(&n)
}

/// 校验轨道布局实体碰撞：允许不同铁轨交叉/合流，禁止重复同位铁轨及非铁轨实体压入铁轨真实碰撞框。
pub fn check_rail_collisions(lay: &Layout) -> Vec<(Tile, usize, usize)> {
    let mut bad: Vec<(Tile, usize, usize)> = Vec::new();
    let mut seen_rails: HashMap<(String, i64, i64, i64), usize> = HashMap::new();
    let mut owner: HashMap<Tile, usize> = HashMap::new();
    for (i, e) in lay.entities.iter().enumerate() {
        if is_track(&e.name) {
            let (cx, cy) = e.center();
            let key = (e.name.clone(), (cx * 2.0) as i64, (cy * 2.0) as i64, e.d);
            if let Some(&j) = seen_rails.get(&key) {
                bad.push((e.tile(), j, i));
            } else {
                seen_rails.insert(key, i);
            }
            for t in real_rail_tiles(e) {
                owner.entry(t).or_insert(i);
            }
        }
    }
    let mut seen_bad: HashSet<(Tile, usize, usize)> = bad.iter().copied().collect();
    for (t, i, j) in lay.collisions() {
        let (a, b) = (&lay.entities[i], &lay.entities[j]);
        if !(is_track(&a.name) && is_track(&b.name)) && seen_bad.insert((t, i, j)) {
            bad.push((t, i, j));
        }
    }
    for (i, e) in lay.entities.iter().enumerate() {
        if is_track(&e.name) {
            continue;
        }
        for t in e.tiles() {
            if let Some(&o) = owner.get(&t) {
                let entry = (t, o, i);
                if !seen_bad.contains(&entry) && !seen_bad.contains(&(t, i, o)) {
                    seen_bad.insert(entry);
                    bad.push(entry);
                }
            }
        }
    }
    bad
}

/// 核对全部信号灯紧贴直轨前进方向右侧且不压铁轨真实碰撞框。
pub fn check_rhd_signals(lay: &Layout) -> Vec<String> {
    let rail_tiles: HashSet<Tile> = lay.entities.iter().filter(|e| is_track(&e.name)).flat_map(real_rail_tiles).collect();
    let straights: Vec<(i64, i64, i64)> = lay.entities.iter().filter(|e| e.name == STRAIGHT_RAIL).map(|e| (e.x + 1, e.y + 1, e.d)).collect();
    let mut errs = Vec::new();
    for e in &lay.entities {
        if e.name != RAIL_SIGNAL && e.name != RAIL_CHAIN_SIGNAL {
            continue;
        }
        if rail_tiles.contains(&e.tile()) {
            errs.push(format!("{}@({}, {}) 与铁轨重叠", e.name, e.x, e.y));
            continue;
        }
        let ew = |rd: i64| rd == E || rd == W;
        let ns = |rd: i64| rd == N || rd == S;
        let attached = straights.iter().any(|&(cx, cy, rd)| {
            (e.d == E && ew(rd) && e.y == cy + 1 && (e.x == cx - 1 || e.x == cx))
                || (e.d == W && ew(rd) && e.y == cy - 2 && (e.x == cx - 1 || e.x == cx))
                || (e.d == N && ns(rd) && e.x == cx + 1 && (e.y == cy - 1 || e.y == cy))
                || (e.d == S && ns(rd) && e.x == cx - 2 && (e.y == cy - 1 || e.y == cy))
        });
        if !attached {
            errs.push(format!("{}@({}, {})(d={}) 未紧贴合法右行直轨右侧", e.name, e.x, e.y, e.d));
        }
    }
    errs
}

/// Factorio 算术组合器整数语义（除法向零截断，除零返回 0）。
pub fn eval_arithmetic(op: &str, a: i64, b: i64) -> Result<i64> {
    Ok(match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => {
            if b != 0 {
                (a as f64 / b as f64) as i64
            } else {
                0
            }
        }
        _ => return Err(Error::Value(format!("未支持的算术运算符：{}", op))),
    })
}

const COMBINATOR_TYPES: [&str; 2] = [ARITHMETIC_COMBINATOR, "decider-combinator"];
const CIRCUIT_CONSUMERS: [&str; 4] = [TRAIN_STOP, "inserter", "pump", "transport-belt"];

fn circuit_signal_name(sig: Option<&Json>) -> Option<String> {
    match sig {
        Some(Value::Object(o)) => o.get("name").and_then(|n| n.as_str()).filter(|s| !s.is_empty()).map(String::from),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

type Node = (usize, String);

struct Dsu {
    parent: indexmap::IndexMap<Node, Node>,
}

impl Dsu {
    fn find(&mut self, node: Node) -> Node {
        self.parent.entry(node.clone()).or_insert_with(|| node.clone());
        let mut n = node;
        loop {
            let p = self.parent[&n].clone();
            if p == n {
                return n;
            }
            let gp = self.parent[&p].clone();
            self.parent.insert(n.clone(), gp.clone());
            n = gp;
        }
    }
    fn union(&mut self, a: Node, b: Node) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent.insert(ra, rb);
        }
    }
}

fn pt_of(v: &Json) -> Option<(i64, i64)> {
    let a = v.as_array().filter(|a| a.len() == 2)?;
    let f = |x: &Json| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64));
    Some((f(&a[0])?, f(&a[1])?))
}

/// 按 builder.lua 连线与端口语义构建红线网络图并校验连线约束。
fn build_circuit_graph(lay: &Layout) -> (HashMap<Node, Node>, Vec<String>) {
    let ents = &lay.entities;
    let mut tile_to_idx: HashMap<Tile, usize> = HashMap::new();
    for (i, e) in ents.iter().enumerate() {
        for t in e.tiles() {
            tile_to_idx.insert(t, i);
        }
    }
    let mut dsu = Dsu { parent: indexmap::IndexMap::new() };
    let mut errs = Vec::new();
    let mut connect = |dsu: &mut Dsu, errs: &mut Vec<String>, ai: usize, bpt: Tile, a_side: Option<&str>, b_side: Option<&str>| {
        let Some(&bi) = tile_to_idx.get(&bpt) else {
            errs.push(format!("{}@({}, {}) 导线目标 ({}, {}) 不存在实体", ents[ai].name, ents[ai].x, ents[ai].y, bpt.0, bpt.1));
            return;
        };
        if bi == ai {
            return;
        }
        let (a, b) = (&ents[ai], &ents[bi]);
        let (ac, bc) = (a.center(), b.center());
        let dist = (ac.0 - bc.0).hypot(ac.1 - bc.1);
        if dist > CIRCUIT_WIRE_MAX_DIST + 1e-9 {
            errs.push(format!("导线超距 {:.2} > 9.0: {}@({}, {}) -> {}@({}, {})", dist, a.name, a.x, a.y, b.name, b.x, b.y));
            return;
        }
        let a_comb = COMBINATOR_TYPES.contains(&a.name.as_str());
        let b_comb = COMBINATOR_TYPES.contains(&b.name.as_str());
        let mut sa = a_side.map(String::from);
        let mut sb = b_side.map(String::from);
        if a_comb && sa.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
            sa = Some(if CIRCUIT_CONSUMERS.contains(&b.name.as_str()) || b_comb { "out" } else { "in" }.into());
        }
        if b_comb && sb.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
            sb = Some(if CIRCUIT_CONSUMERS.contains(&a.name.as_str()) { "out" } else { "in" }.into());
        }
        let ap = if a_comb { sa.filter(|s| !s.is_empty()).unwrap_or_else(|| "in".into()) } else { "main".into() };
        let bp = if b_comb { sb.filter(|s| !s.is_empty()).unwrap_or_else(|| "in".into()) } else { "main".into() };
        dsu.union((ai, ap), (bi, bp));
    };
    for (i, e) in ents.iter().enumerate() {
        if let (Some((clx, cly, _, _)), true) = (&e.circuit_limit, e.name == TRAIN_STOP) {
            connect(&mut dsu, &mut errs, i, (*clx, *cly), None, None);
        }
        if let Some(cc) = e.circuit.as_ref().filter(|c| !c.is_empty()) {
            if e.name == ARITHMETIC_COMBINATOR && circuit_signal_name(cc.get("first_signal")).is_none() {
                errs.push(format!("{}@({}, {}) 缺少 first_signal（builder.lua 不支持纯 first_constant）", e.name, e.x, e.y));
            }
            let src_end = cc.get("src_end").and_then(|v| v.as_str()).map(String::from);
            let dst_end = cc.get("dst_end").and_then(|v| v.as_str()).map(String::from);
            if let Some(p) = cc.get("src").and_then(pt_of) {
                connect(&mut dsu, &mut errs, i, p, src_end.as_deref(), dst_end.as_deref());
            }
            if let Some(Value::Array(ws)) = cc.get("wires") {
                for w in ws {
                    if let Some(p) = pt_of(w) {
                        connect(&mut dsu, &mut errs, i, p, src_end.as_deref(), dst_end.as_deref());
                    }
                }
            }
        }
    }
    let nodes: Vec<Node> = dsu.parent.keys().cloned().collect();
    let nets = nodes.into_iter().map(|n| (n.clone(), dsu.find(n))).collect();
    (nets, errs)
}

fn node(i: usize, s: &str) -> Node {
    (i, s.into())
}

/// 校验动态限车站台的完整红线电路。
pub fn check_station_circuit(lay: &Layout) -> Vec<String> {
    let (nets, mut errs) = build_circuit_graph(lay);
    let Some(stop_idx) = lay.entities.iter().position(|e| e.name == TRAIN_STOP) else {
        errs.push("布局内缺少 train-stop".into());
        return errs;
    };
    let stop = &lay.entities[stop_idx];
    let stl = stop.circuit.as_ref().and_then(|c| c.get("set_trains_limit")).map(crate::core::utils::truthy).unwrap_or(false);
    if !stl {
        return errs;
    }
    let chest_idxs: Vec<usize> = lay.entities.iter().enumerate().filter(|(_, e)| e.role == "buffer").map(|(i, _)| i).collect();
    let comb_idxs: Vec<usize> = lay.entities.iter().enumerate().filter(|(_, e)| e.name == ARITHMETIC_COMBINATOR).map(|(i, _)| i).collect();
    if comb_idxs.is_empty() {
        errs.push("启用动态限车的站牌缺少算术组合器".into());
        return errs;
    }
    match nets.get(&node(stop_idx, "main")) {
        None => errs.push(format!("train-stop@({}, {}) 未接入任何红线网络", stop.x, stop.y)),
        Some(sn) => {
            if !comb_idxs.iter().any(|&ci| nets.get(&node(ci, "out")) == Some(sn)) {
                errs.push("没有任何算术组合器输出端连接到 train-stop".into());
            }
        }
    }
    for &ci in &comb_idxs {
        let inn = nets.get(&node(ci, "in"));
        let out = nets.get(&node(ci, "out"));
        let ce = &lay.entities[ci];
        if inn.is_none() {
            errs.push(format!("算术组合器 {}@({}, {}) 输入端未接线（悬空）", ce.role, ce.x, ce.y));
        }
        if out.is_none() {
            errs.push(format!("算术组合器 {}@({}, {}) 输出端未接线（悬空）", ce.role, ce.x, ce.y));
        }
        if inn.is_some() && out.is_some() && inn == out {
            errs.push(format!("算术组合器 {}@({}, {}) 输入端与输出端短接", ce.role, ce.x, ce.y));
        }
    }
    if !chest_idxs.is_empty() {
        let cn: Vec<Option<&Node>> = chest_idxs.iter().map(|&ci| nets.get(&node(ci, "main"))).collect();
        let mut uniq: Vec<Option<&Node>> = Vec::new();
        for c in &cn {
            if !uniq.contains(c) {
                uniq.push(*c);
            }
        }
        if uniq.contains(&None) || uniq.len() != 1 {
            errs.push(format!("缓冲箱未全部连入同一红线网络（连通分量数={}）", uniq.len()));
        } else {
            let cnet = uniq[0].unwrap();
            if !comb_idxs.iter().any(|&ci| nets.get(&node(ci, "in")) == Some(cnet)) {
                errs.push("缓冲箱红线网络未接入任何算术组合器输入端".into());
            }
            if nets.get(&node(stop_idx, "main")) == Some(cnet) {
                errs.push("train-stop 与缓冲箱直接短接，绕过了算术组合器".into());
            }
        }
    }
    errs
}

/// 离线按 builder.lua 红线网络拓扑与端口语义仿真动态 signal-L 限车值（下限截断为 0）。
pub fn eval_station_train_limit(lay: &Layout, item_count: i64) -> Result<i64> {
    let stop_idx = lay.entities.iter().position(|e| e.name == TRAIN_STOP).ok_or_else(|| Error::Value("布局内缺少 train-stop".into()))?;
    let stop = &lay.entities[stop_idx];
    let stl = stop.circuit.as_ref().and_then(|c| c.get("set_trains_limit")).map(crate::core::utils::truthy).unwrap_or(false);
    if !stl {
        return Ok(stop.trains_limit.unwrap_or(0));
    }
    let (nets, errs) = build_circuit_graph(lay);
    if !errs.is_empty() {
        return Err(Error::Value(format!("站台电路校验失败：{}", errs.join("; "))));
    }
    let mut base: HashMap<Node, HashMap<String, i64>> = HashMap::new();
    let add_sig = |base: &mut HashMap<Node, HashMap<String, i64>>, net: Option<&Node>, name: &str, val: i64| {
        if let Some(n) = net {
            if !name.is_empty() {
                *base.entry(n.clone()).or_default().entry(name.into()).or_insert(0) += val;
            }
        }
    };
    let item_name = lay.info.get("item").map(crate::core::utils::as_str_lossy).unwrap_or_default();
    let chest_idxs: Vec<usize> = lay.entities.iter().enumerate().filter(|(_, e)| e.role == "buffer").map(|(i, _)| i).collect();
    if !item_name.is_empty() && !chest_idxs.is_empty() {
        let mut uniq: Vec<Option<&Node>> = Vec::new();
        for &ci in &chest_idxs {
            let n = nets.get(&node(ci, "main"));
            if !uniq.contains(&n) {
                uniq.push(n);
            }
        }
        if uniq.contains(&None) || uniq.len() != 1 {
            return Err(Error::Value("缓冲箱未全部连通至同一红线网络".into()));
        }
        add_sig(&mut base, nets.get(&node(*chest_idxs.last().unwrap(), "main")), &item_name, item_count);
    }
    for (i, e) in lay.entities.iter().enumerate() {
        if e.name == CONSTANT_COMBINATOR {
            if let Some(Value::Object(sigs)) = e.circuit.as_ref().and_then(|c| c.get("signals")) {
                let net = nets.get(&node(i, "main"));
                for (k, v) in sigs {
                    add_sig(&mut base, net, k, crate::core::utils::as_i64(v).unwrap_or(0));
                }
            }
        }
    }
    let comb_idxs: Vec<usize> = lay.entities.iter().enumerate().filter(|(_, e)| e.name == ARITHMETIC_COMBINATOR && e.circuit.as_ref().map(|c| !c.is_empty()).unwrap_or(false)).map(|(i, _)| i).collect();
    if comb_idxs.is_empty() {
        return Err(Error::Value("启用动态限车的站牌缺少算术组合器".into()));
    }
    type Out = Vec<(usize, Option<Node>, String, i64)>;
    let apply = |base: &HashMap<Node, HashMap<String, i64>>, outs: &Out| {
        let mut ns = base.clone();
        for (_, on, name, v) in outs {
            if let Some(n) = on {
                if !name.is_empty() {
                    *ns.entry(n.clone()).or_default().entry(name.clone()).or_insert(0) += v;
                }
            }
        }
        ns
    };
    let mut comb_out: Out = Vec::new();
    for _ in 0..comb_idxs.len() + 2 {
        let ns = apply(&base, &comb_out);
        let mut next: Out = Vec::new();
        for &ci in &comb_idxs {
            let cc = lay.entities[ci].circuit.clone().unwrap_or_default();
            let inn = nets.get(&node(ci, "in"));
            let out = nets.get(&node(ci, "out")).cloned();
            let empty = HashMap::new();
            let ins = inn.and_then(|n| ns.get(n)).unwrap_or(&empty);
            let a = circuit_signal_name(cc.get("first_signal")).map(|n| *ins.get(&n).unwrap_or(&0)).unwrap_or(0);
            let b = match circuit_signal_name(cc.get("second_signal")) {
                Some(n) => *ins.get(&n).unwrap_or(&0),
                None => cc.get("second_constant").and_then(crate::core::utils::as_i64).unwrap_or(0),
            };
            let oname = circuit_signal_name(cc.get("output_signal")).unwrap_or_else(|| "signal-L".into());
            let op = cc.get("operation").map(crate::core::utils::as_str_lossy).unwrap_or_else(|| "/".into());
            next.push((ci, out, oname, eval_arithmetic(&op, a, b)?));
        }
        if next == comb_out {
            break;
        }
        comb_out = next;
    }
    let fin = apply(&base, &comb_out);
    let stop_net = nets.get(&node(stop_idx, "main")).ok_or_else(|| Error::Value("train-stop 未连接到红线网络".into()))?;
    let sname = circuit_signal_name(stop.circuit.as_ref().and_then(|c| c.get("trains_limit_signal"))).unwrap_or_else(|| "signal-L".into());
    Ok(0.max(fin.get(stop_net).and_then(|m| m.get(&sname)).copied().unwrap_or(0)))
}
