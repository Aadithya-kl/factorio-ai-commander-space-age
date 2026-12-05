//! L3 旧存档自动迁移器：将旧版 6 类分散 JSON 与多星/多总线目录
//! 无损导入 `worlds/<surface>.world.json`。只读旧文件，不删除不改写。

use super::ledgers::{json_entities_to_asset_records, AssetRecord, EngineerSpec, SwarmLedgerState, VALID_ROLES};
use super::plans::{DeferredHook, Plan, PlanRecord};
use super::spatial::{DistrictLease, ExternalPort};
use crate::core::utils::{as_f64, as_i64, as_str_lossy, py_round0, truthy, BoxI, Json, JsonExt, Map};
use crate::rules::gamedata::bundled;
use crate::rules::surface_ctx::{canonical_planet, sanitize_bus_id, sanitize_surface_name, DEFAULT_BUS_ID, DEFAULT_SURFACE};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const LEGACY_BUS_FILES: [&str; 4] = ["base_state.json", "plans.json", "supply.json", "rail_supply.json"];
pub const LEGACY_SURFACE_FILES: [&str; 2] = ["rail_network.json", "engineer_swarm.json"];
pub const DEFAULT_MIGRATED_BUS_WIDTH: i64 = 240;
pub const DEFAULT_MIGRATED_BUS_HEIGHT: i64 = 96;
pub const DEFAULT_MIGRATED_NORTH_PAD: i64 = 36;

fn legacy_all() -> impl Iterator<Item = &'static str> {
    LEGACY_BUS_FILES.iter().chain(LEGACY_SURFACE_FILES.iter()).copied()
}

#[derive(Debug, Clone, Default)]
pub struct LegacyMigrationBundle {
    pub surface: String,
    pub planet: String,
    pub active_district: String,
    pub districts: IndexMap<String, DistrictLease>,
    pub plans: IndexMap<String, PlanRecord>,
    pub hooks: IndexMap<String, DeferredHook>,
    pub swarm: SwarmLedgerState,
    pub assets: IndexMap<String, AssetRecord>,
    pub district_data: IndexMap<String, Json>,
    pub sources: Vec<String>,
}

fn district_id_for_bus(bus_id: &str) -> String {
    let bid = sanitize_bus_id(bus_id).unwrap_or_else(|_| DEFAULT_BUS_ID.into());
    if bid.starts_with("bus-") {
        bid
    } else {
        format!("bus-{}", bid)
    }
}

fn read_json_safe(p: &Path) -> Option<Json> {
    if !p.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(p).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    match serde_json::from_str(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            crate::log_warn!("fai.world.migration", "跳过损坏或无法解析的旧存档文件 {}：{}", p.display(), e);
            None
        }
    }
}

fn dir_has_legacy(d: &Path) -> bool {
    if !d.is_dir() {
        return false;
    }
    if legacy_all().any(|f| d.join(f).is_file()) {
        return true;
    }
    let bd = d.join("buses");
    if bd.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&bd) {
            for e in rd.flatten() {
                let sub = e.path();
                if sub.is_dir() && legacy_all().any(|f| sub.join(f).is_file()) {
                    return true;
                }
            }
        }
    }
    false
}

fn sorted_subdirs(d: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    v
}

pub fn legacy_surface_dir(state_root: &Path, surface: &str) -> PathBuf {
    let s = surface.trim();
    if s.is_empty() || s.eq_ignore_ascii_case(DEFAULT_SURFACE) {
        return state_root.to_path_buf();
    }
    let exact = state_root.join("planets").join(sanitize_surface_name(s));
    if exact.is_dir() {
        return exact;
    }
    let pdir = state_root.join("planets");
    if pdir.is_dir() {
        let low = sanitize_surface_name(s).to_lowercase();
        for sub in sorted_subdirs(&pdir) {
            if sub.is_dir() && sub.file_name().map(|n| n.to_string_lossy().to_lowercase()) == Some(low.clone()) {
                return sub;
            }
        }
    }
    exact
}

pub fn discover_legacy_surfaces(state_root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if dir_has_legacy(state_root) {
        found.push(DEFAULT_SURFACE.to_string());
        seen.insert(DEFAULT_SURFACE.to_string());
    }
    let pdir = state_root.join("planets");
    if pdir.is_dir() {
        for sub in sorted_subdirs(&pdir) {
            if !sub.is_dir() {
                continue;
            }
            let name = sub.file_name().unwrap().to_string_lossy().to_string();
            if seen.contains(&name.to_lowercase()) {
                continue;
            }
            if dir_has_legacy(&sub) {
                seen.insert(name.to_lowercase());
                found.push(name);
            }
        }
    }
    found
}

fn clamp_edge_tile(b: &BoxI, tx: i64, ty: i64, edge: &str) -> (i64, i64) {
    let cx = b.x0.max((b.x1 - 1).min(tx));
    let cy = b.y0.max((b.y1 - 1).min(ty));
    match edge {
        "W" => (b.x0 - 1, cy),
        "E" => (b.x1, cy),
        "S" => (cx, b.y1),
        _ => (cx, b.y0 - 1),
    }
}

fn lane_row(bus_b: i64, index: i64) -> i64 {
    bus_b - (index.div_euclid(4)) * 6 - index.rem_euclid(4)
}

fn non_overlapping_bus_bounds(ox: i64, oy: i64, existing: &IndexMap<String, DistrictLease>) -> BoxI {
    let x0 = ox - 12;
    let y0 = oy - DEFAULT_MIGRATED_NORTH_PAD;
    let cand = BoxI::new(x0, y0, x0 + DEFAULT_MIGRATED_BUS_WIDTH, y0 + DEFAULT_MIGRATED_BUS_HEIGHT);
    let others: Vec<BoxI> = existing.values().map(|d| d.bounds).collect();
    if !others.iter().any(|o| cand.overlaps(o)) {
        return cand;
    }
    for (w, h, npad) in [(160, 80, 20), (80, 48, 12), (32, 24, 6), (8, 8, 2)] {
        let c2 = BoxI::new(ox - 2, oy - npad, ox - 2 + w, oy - npad + h);
        if !others.iter().any(|o| c2.overlaps(o)) {
            return c2;
        }
    }
    let mx = others.iter().map(|o| o.x1).max().unwrap_or(0) + 4;
    BoxI::new(mx, y0, mx + DEFAULT_MIGRATED_BUS_WIDTH, y0 + DEFAULT_MIGRATED_BUS_HEIGHT)
}

fn dir_str(d: i64) -> &'static str {
    match d {
        4 => "E",
        8 => "S",
        12 => "W",
        _ => "N",
    }
}

fn mk_port(port_id: String, district_id: &str, kind: &str, direction: &str, flow: &str, resource: String, rate: f64, tile: (i64, i64), edge: &str, metadata: Map) -> ExternalPort {
    ExternalPort {
        port_id,
        district_id: district_id.into(),
        kind: kind.into(),
        direction: direction.into(),
        flow: flow.into(),
        resource,
        rate,
        tile,
        edge: edge.into(),
        connected_by: None,
        metadata,
    }
}

pub(crate) fn extract_legacy_ports(did: &str, bus: &Json, b: &BoxI) -> Vec<ExternalPort> {
    let gd = bundled();
    let mut ports: Vec<ExternalPort> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let bus_b = bus.i64_or("B", 0);
    let bus_x0 = bus.i64_or("x0", 0);
    let mut push = |p: ExternalPort, ports: &mut Vec<ExternalPort>| {
        if seen.insert(p.port_id.clone()) {
            ports.push(p);
        }
    };
    for ln in bus.list_of("lanes") {
        if !ln.is_object() || !ln.truthy_key("from_west") {
            continue;
        }
        let idx = ln.i64_or("index", 0);
        let item = ln.opt("item").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "unknown".into());
        let y = lane_row(bus_b, idx);
        let rate = ln.opt("supply").filter(|v| truthy(v)).and_then(as_f64).unwrap_or(15.0);
        let meta = super::store::map_from(json!({"lane_index": idx, "from_west": true, "internal_tile": [bus_x0 - 1, y]}));
        push(
            mk_port(format!("dist:{}:west:in:{}:{}", did, item, idx), did, "belt", "E", "in", item, rate, clamp_edge_tile(b, b.x0 - 1, y, "W"), "W", meta),
            &mut ports,
        );
    }
    let mods: Vec<Json> = bus.list_of("modules").iter().chain(bus.list_of("detached").iter()).cloned().collect();
    for m in &mods {
        if !m.is_object() {
            continue;
        }
        let mid = m.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "mod".into());
        let ext_names: HashSet<String> = m.list_of("external").iter().map(as_str_lossy).collect();
        for (idx, pt) in m.list_of("ports").iter().enumerate() {
            if !pt.is_object() {
                continue;
            }
            let pname = pt.opt("name").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| format!("p{}", idx));
            if !pt.truthy_key("external") && !ext_names.contains(&pname) {
                continue;
            }
            let items: Vec<String> = pt.list_of("items").iter().map(as_str_lossy).collect();
            let res = items.first().cloned().unwrap_or_else(|| "unknown".into());
            let kind = if gd.is_fluid(&res) { "fluid" } else { "belt" };
            let d_str = dir_str(pt.i64_or("d", 0));
            let tx = pt.i64_or("x", bus_x0);
            let ty = pt.i64_or("y", bus_b);
            let edge = if ty >= bus_b { "S" } else { "N" };
            let flow = if pt.opt("kind").map(as_str_lossy).unwrap_or_else(|| "in".into()) == "in" { "in" } else { "out" };
            let meta = super::store::map_from(json!({"module_id": mid, "port_name": pname, "items": items, "internal_tile": [tx, ty], "port_tile": [tx, ty]}));
            push(
                mk_port(
                    format!("dist:{}:{}:{}:{}", did, mid, pname, idx),
                    did,
                    kind,
                    d_str,
                    flow,
                    res,
                    pt.opt("rate").filter(|v| truthy(v)).and_then(as_f64).unwrap_or(0.0),
                    clamp_edge_tile(b, tx, ty, edge),
                    edge,
                    meta,
                ),
                &mut ports,
            );
        }
    }
    let poles = bus.list_of("poles");
    if let Some(p0) = poles.first().filter(|p| p.is_object()) {
        let px = p0.i64_or("x", bus_x0);
        let py = p0.i64_or("y", bus_b);
        push(
            mk_port(format!("dist:{}:power:main", did), did, "power", "N", "bi", "power".into(), 0.0, clamp_edge_tile(b, px, py, "N"), "N", Map::new()),
            &mut ports,
        );
    }
    ports
}

fn find_legacy_overflow(b: &BoxI, bus: &Json) -> Vec<Json> {
    let mut out = Vec::new();
    for m in bus.list_of("modules") {
        if !m.is_object() {
            continue;
        }
        let (mx, my, mw, mh) = (m.i64_or("x", 0), m.i64_or("y", 0), m.i64_or("width", 0), m.i64_or("height", 0));
        if mw <= 0 || mh <= 0 {
            continue;
        }
        if mx < b.x0 || mx + mw > b.x1 || my < b.y0 || my + mh > b.y1 {
            out.push(json!({"module_id": m.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "mod".into()),
                "box": [mx, my, mx + mw, my + mh], "bounds": [b.x0, b.y0, b.x1, b.y1]}));
        }
    }
    out
}

fn coerce_tile_pair(raw: Option<&Json>, fb: (i64, i64)) -> Json {
    if let Some(r) = raw {
        if let Value::Array(a) = r {
            if a.len() >= 2 {
                if let (Some(x), Some(y)) = (as_f64(&a[0]), as_f64(&a[1])) {
                    return json!([py_round0(x), py_round0(y)]);
                }
            }
        }
        if r.is_object() && r.key("x").is_some() && r.key("y").is_some() {
            if let (Some(x), Some(y)) = (r.key("x").and_then(as_f64), r.key("y").and_then(as_f64)) {
                return json!([py_round0(x), py_round0(y)]);
            }
        }
    }
    json!([fb.0, fb.1])
}

fn first_xy(ents: &[Json], fb: (i64, i64)) -> (i64, i64) {
    match ents.first() {
        Some(e) if e.key("x").is_some() && e.key("y").is_some() => (e.i64_or("x", 0), e.i64_or("y", 0)),
        _ => fb,
    }
}

fn obj_ents(v: Option<&Json>) -> Vec<Json> {
    v.map(|x| crate::core::utils::lua_list(x).iter().filter(|e| e.is_object()).cloned().collect()).unwrap_or_default()
}

pub fn normalize_legacy_bus_state(raw: &Json) -> Json {
    let mut norm = raw.as_object().cloned().unwrap_or_default();
    let ox = raw.i64_or("x0", 0);
    let oy = raw.i64_or("B", 0);
    norm.insert("x0".into(), json!(ox));
    norm.insert("B".into(), json!(oy));
    let lanes: Vec<Json> = raw
        .list_of("lanes")
        .iter()
        .enumerate()
        .filter(|(_, l)| l.is_object())
        .map(|(idx, l)| {
            let mut c = l.as_object().cloned().unwrap();
            c.insert("index".into(), json!(l.i64_or("index", idx as i64)));
            c.insert("item".into(), json!(l.opt("item").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "unknown".into())));
            if l.opt("fc").is_none() {
                c.insert("fc".into(), json!(ox));
            }
            Value::Object(c)
        })
        .collect();
    norm.insert("lanes".into(), json!(lanes));
    let norm_mods = |v: Option<&Json>| -> Vec<Json> {
        v.map(crate::core::utils::lua_list)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is_object())
            .map(|(idx, m)| {
                let mut c = m.as_object().cloned().unwrap();
                let mid = m.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| format!("m{}", idx + 1));
                let name = m.opt("name").filter(|v| truthy(v)).or(m.opt("kind").filter(|v| truthy(v))).map(as_str_lossy).unwrap_or_else(|| mid.clone());
                c.insert("id".into(), json!(mid));
                c.insert("name".into(), json!(name));
                c.insert("x".into(), json!(m.i64_or("x", ox)));
                c.insert("y".into(), json!(m.i64_or("y", oy + 6)));
                c.insert("width".into(), json!(m.i64_or("width", 1).max(1)));
                c.insert("height".into(), json!(m.i64_or("height", 1).max(1)));
                c.insert("entities".into(), json!(obj_ents(m.key("entities"))));
                c.insert("ports".into(), json!(obj_ents(m.key("ports"))));
                Value::Object(c)
            })
            .collect()
    };
    let mods = norm_mods(raw.key("modules"));
    let det = norm_mods(raw.key("detached"));
    if raw.opt("end_x").is_none() {
        let mx = std::iter::once(ox + 1).chain(mods.iter().map(|m| m.i64_or("x", 0) + m.i64_or("width", 0))).max().unwrap();
        norm.insert("end_x".into(), json!(mx));
    }
    norm.insert("modules".into(), json!(mods));
    norm.insert("detached".into(), json!(det));
    Value::Object(norm)
}

fn normalize_legacy_supply(sid: &str, s: &Json) -> Json {
    let mut n = s.as_object().cloned().unwrap_or_default();
    n.insert("id".into(), json!(s.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| sid.into())));
    let items: Vec<String> = match s.key("items") {
        Some(Value::Array(a)) => a.iter().filter(|v| truthy(v)).map(as_str_lossy).collect(),
        Some(Value::String(st)) if !st.is_empty() => vec![st.clone()],
        _ => vec![],
    };
    n.insert("items".into(), json!(items));
    let ents = obj_ents(s.key("entities"));
    let fa = first_xy(&ents, (0, 0));
    n.insert("target".into(), coerce_tile_pair(s.key("target"), fa));
    n.insert("d".into(), json!(s.key("d").and_then(as_i64).unwrap_or(0)));
    n.insert("entities".into(), json!(ents));
    Value::Object(n)
}

fn normalize_legacy_rail_direct(rid: &str, r: &Json) -> Json {
    let mut n = r.as_object().cloned().unwrap_or_default();
    let item = r.opt("item").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "unknown".into());
    n.insert("id".into(), json!(r.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| rid.into())));
    n.insert("item".into(), json!(item));
    n.insert("load_station".into(), json!(r.opt("load_station").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| format!("[L] {}", item))));
    n.insert("unload_station".into(), json!(r.opt("unload_station").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| format!("[U] {}", item))));
    let ents = obj_ents(r.key("entities"));
    let fa = first_xy(&ents, (0, 0));
    let la = match ents.last() {
        Some(e) if e.key("x").is_some() && e.key("y").is_some() => (e.i64_or("x", 0), e.i64_or("y", 0)),
        _ => fa,
    };
    n.insert("load_at".into(), coerce_tile_pair(r.key("load_at"), fa));
    n.insert("unload_at".into(), coerce_tile_pair(r.key("unload_at"), la));
    n.insert("entities".into(), json!(ents));
    Value::Object(n)
}

fn normalize_legacy_rail_network(raw: &Json, surface: &str) -> Json {
    let mut stations = Map::new();
    if let Some(Value::Object(m)) = raw.key("stations") {
        for (st_id, rec0) in m {
            if !rec0.is_object() {
                continue;
            }
            let mut rec = rec0.as_object().cloned().unwrap();
            let sid = rec0.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| st_id.clone());
            let name = rec0.opt("name").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| sid.clone());
            let mut kind = rec0.opt("kind").map(as_str_lossy).unwrap_or_default().trim().to_lowercase();
            if !["load", "unload", "refuel"].contains(&kind.as_str()) {
                kind = if name.contains("[U]") || sid.to_lowercase().contains("unload") {
                    "unload".into()
                } else if name.to_lowercase().contains("refuel") || sid.to_lowercase().contains("refuel") {
                    "refuel".into()
                } else {
                    "load".into()
                };
            }
            let ents = obj_ents(rec0.key("entities"));
            let fb = first_xy(&ents, (rec0.i64_or("x", 0), rec0.i64_or("y", 0)));
            let at = coerce_tile_pair(rec0.key("at"), fb);
            let mut facing = rec0.i64_or("facing", 12);
            if facing != 4 && facing != 12 {
                facing = 12;
            }
            rec.insert("id".into(), json!(sid));
            rec.insert("kind".into(), json!(kind));
            rec.insert("name".into(), json!(name));
            rec.insert("at".into(), at);
            rec.insert("facing".into(), json!(facing));
            rec.insert("entities".into(), json!(ents));
            rec.insert("surface".into(), json!(rec0.opt("surface").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| surface.into())));
            stations.insert(st_id.clone(), Value::Object(rec));
        }
    }
    let mut trains = Map::new();
    if let Some(Value::Object(m)) = raw.key("trains") {
        for (tid, t0) in m {
            if !t0.is_object() {
                continue;
            }
            let mut rec = t0.as_object().cloned().unwrap();
            let item = t0.opt("item").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "unknown".into());
            let g = |k: &str, d: String| t0.opt(k).filter(|v| truthy(v)).map(as_str_lossy).unwrap_or(d);
            rec.insert("id".into(), json!(g("id", tid.clone())));
            rec.insert("item".into(), json!(item));
            rec.insert("group".into(), json!(g("group", format!("net-{}", item))));
            rec.insert("load_station".into(), json!(g("load_station", format!("[L] {}", item))));
            rec.insert("unload_station".into(), json!(g("unload_station", format!("[U] {}", item))));
            rec.insert("surface".into(), json!(g("surface", surface.into())));
            trains.insert(tid.clone(), Value::Object(rec));
        }
    }
    let mut segments = Map::new();
    if let Some(Value::Object(m)) = raw.key("segments") {
        for (seg_id, s0) in m {
            if !s0.is_object() {
                continue;
            }
            let mut rec = s0.as_object().cloned().unwrap();
            let mut sk = s0.opt("kind").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "straight".into());
            if !["straight", "curve_right", "curve_left", "t_junction"].contains(&sk.as_str()) {
                sk = "straight".into();
            }
            let ents = obj_ents(s0.key("entities"));
            let fb = first_xy(&ents, (0, 0));
            rec.insert("id".into(), json!(s0.opt("id").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| seg_id.clone())));
            rec.insert("kind".into(), json!(sk));
            rec.insert("at".into(), coerce_tile_pair(s0.key("at"), fb));
            rec.insert("entities".into(), json!(ents));
            rec.insert("surface".into(), json!(s0.opt("surface").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| surface.into())));
            segments.insert(seg_id.clone(), Value::Object(rec));
        }
    }
    json!({"surface": raw.opt("surface").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| surface.into()),
        "stations": stations, "trains": trains, "segments": segments})
}

fn recs_map(raw: &Json) -> Vec<(String, Json)> {
    match raw.key("recs") {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => raw.as_object().map(|m| m.iter().filter(|(_, v)| v.is_object()).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
    }
}

fn import_bus_dir(b: &mut LegacyMigrationBundle, bus_dir: &Path, bus_id: &str) {
    let bid = sanitize_bus_id(bus_id).unwrap_or_else(|_| DEFAULT_BUS_ID.into());
    let did = district_id_for_bus(&bid);
    let base_file = bus_dir.join("base_state.json");
    if let Some(raw) = read_json_safe(&base_file) {
        if raw.is_object() && raw.key("x0").is_some() && raw.key("B").is_some() {
            let norm = normalize_legacy_bus_state(&raw);
            let (ox, oy) = (norm.i64_or("x0", 0), norm.i64_or("B", 0));
            let bounds = non_overlapping_bus_bounds(ox, oy, &b.districts);
            let ports = extract_legacy_ports(&did, &norm, &bounds);
            let overflow = find_legacy_overflow(&bounds, &norm);
            let belt_now = norm.opt("belt_now").filter(|v| truthy(v)).or(norm.opt("belt").filter(|v| truthy(v))).map(as_str_lossy).unwrap_or_else(|| "transport-belt".into());
            let mut meta = super::store::map_from(json!({"bus_id": bid, "origin": [ox, oy], "belt": belt_now,
                "lanes": norm.list_of("lanes").len(), "migrated_from": base_file.to_string_lossy()}));
            if !overflow.is_empty() {
                meta.insert("bounds_overflow".into(), json!(true));
                meta.insert("overflow_modules".into(), json!(overflow));
            }
            b.districts.insert(did.clone(), DistrictLease { district_id: did.clone(), kind: "bus".into(), bounds, ports, allow_internal_traversal: false, metadata: meta });
            let mut blob = b.district_data.get(&did).and_then(|v| v.as_object().cloned()).unwrap_or_default();
            blob.insert("bus_state".into(), norm.clone());
            b.district_data.insert(did.clone(), Value::Object(blob));
            b.sources.push(base_file.to_string_lossy().to_string());
            for m in norm.list_of("modules").iter().chain(norm.list_of("detached").iter()) {
                if !m.is_object() {
                    continue;
                }
                let mid = m.string_or("id", "");
                for r in json_entities_to_asset_records(m.list_of("entities"), "ai", &did, &mid) {
                    b.assets.insert(r.asset_id.clone(), r);
                }
            }
            for r in json_entities_to_asset_records(norm.list_of("poles"), "ai", &did, "") {
                b.assets.insert(r.asset_id.clone(), r);
            }
        }
    }
    let plans_file = bus_dir.join("plans.json");
    if let Some(raw) = read_json_safe(&plans_file) {
        let items: Vec<(Option<String>, Json)> = match &raw {
            Value::Object(m) => {
                let inner = match m.get("plans") {
                    Some(Value::Object(pm)) => pm.clone(),
                    _ => m.clone(),
                };
                inner.into_iter().map(|(k, v)| (Some(k), v)).collect()
            }
            Value::Array(a) => a.iter().map(|v| (None, v.clone())).collect(),
            _ => vec![],
        };
        let mut any = false;
        for (key, pdata) in items {
            if !pdata.is_object() {
                continue;
            }
            let mut plan: Plan = match serde_json::from_value(pdata) {
                Ok(p) => p,
                Err(e) => {
                    crate::log_warn!("fai.world.migration", "跳过无法校验的旧计划条目 {:?} ({})：{}", key, plans_file.display(), e);
                    continue;
                }
            };
            if plan.district_id.is_empty() || plan.district_id == "bus-main" {
                plan.district_id = did.clone();
            }
            let mut pid = if !plan.id.is_empty() { plan.id.clone() } else { key.clone().unwrap_or_else(|| format!("migrated-{}", b.plans.len() + 1)) };
            if b.plans.contains_key(&pid) && did != "bus-main" {
                pid = format!("{}:{}", bid, pid);
                plan.id = pid.clone();
            }
            let done_all = !plan.steps.is_empty() && plan.steps.iter().all(|s| s.status == "done" || s.status == "skipped");
            for hk in &plan.pending_hooks {
                b.hooks.insert(hk.hook_id.clone(), hk.clone());
            }
            b.plans.insert(
                pid.clone(),
                PlanRecord {
                    plan_id: pid,
                    product: plan.product.clone(),
                    rate: plan.rate,
                    status: if done_all { "done".into() } else { "planned".into() },
                    pending_hooks: plan.pending_hooks.clone(),
                    plan,
                },
            );
            any = true;
        }
        if any {
            b.sources.push(plans_file.to_string_lossy().to_string());
        }
    }
    let supply_file = bus_dir.join("supply.json");
    if let Some(raw) = read_json_safe(&supply_file) {
        if truthy(&raw) && raw.is_object() {
            let mut sm = Map::new();
            for (sid, srec) in recs_map(&raw) {
                if srec.is_object() {
                    sm.insert(sid.clone(), normalize_legacy_supply(&sid, &srec));
                }
            }
            if !sm.is_empty() {
                for (sid, srec) in &sm {
                    for r in json_entities_to_asset_records(srec.list_of("entities"), "ai", &did, sid) {
                        b.assets.insert(r.asset_id.clone(), r);
                    }
                }
                b.district_data.insert(format!("_logistics_supply:{}", did), Value::Object(sm));
                b.sources.push(supply_file.to_string_lossy().to_string());
            }
        }
    }
    let rail_file = bus_dir.join("rail_supply.json");
    if let Some(raw) = read_json_safe(&rail_file) {
        if truthy(&raw) && raw.is_object() {
            let mut rm = Map::new();
            for (rid, rrec) in recs_map(&raw) {
                if rrec.is_object() {
                    rm.insert(rid.clone(), normalize_legacy_rail_direct(&rid, &rrec));
                }
            }
            if !rm.is_empty() {
                for (rid, rrec) in &rm {
                    for r in json_entities_to_asset_records(rrec.list_of("entities"), "ai", &did, rid) {
                        b.assets.insert(r.asset_id.clone(), r);
                    }
                    if rrec.key("train_activated") == Some(&Value::Bool(false)) {
                        let mode = rrec.opt("pending_mode").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "ghost".into());
                        let hk = DeferredHook::new(
                            &format!("rail_direct:{}:spawn_train", rid),
                            "station_built",
                            "spawn_train_and_schedule",
                            super::store::map_from(json!({"line_id": rid, "kind": "direct", "mode": mode})),
                        );
                        b.hooks.insert(hk.hook_id.clone(), hk);
                    }
                }
                b.district_data.insert(format!("_logistics_rail_direct:{}", did), Value::Object(rm));
                b.sources.push(rail_file.to_string_lossy().to_string());
            }
        }
    }
}

fn import_rail_network(b: &mut LegacyMigrationBundle, f: &Path) {
    let Some(raw) = read_json_safe(f) else { return };
    if !raw.is_object() || !truthy(&raw) {
        return;
    }
    if !["stations", "segments", "trains"].iter().any(|k| raw.truthy_key(k)) {
        return;
    }
    let norm = normalize_legacy_rail_network(&raw, &b.surface);
    b.sources.push(f.to_string_lossy().to_string());
    for kind in ["stations", "segments"] {
        if let Some(Value::Object(m)) = norm.key(kind) {
            for (id, rec) in m {
                for r in json_entities_to_asset_records(rec.list_of("entities"), "ai", "", id) {
                    b.assets.insert(r.asset_id.clone(), r);
                }
            }
        }
    }
    if let Some(Value::Object(m)) = norm.key("trains") {
        for (tid, t) in m {
            if t.key("activated") == Some(&Value::Bool(false)) {
                let mode = t.opt("pending_mode").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| "ghost".into());
                let hk = DeferredHook::new(
                    &format!("rail_network:{}:spawn_train", tid),
                    "station_built",
                    "spawn_train_and_schedule",
                    super::store::map_from(json!({"train_id": tid, "kind": "network", "mode": mode})),
                );
                b.hooks.insert(hk.hook_id.clone(), hk);
            }
        }
    }
    b.district_data.insert("_logistics_rail_network".into(), norm);
}

fn import_engineer_swarm(b: &mut LegacyMigrationBundle, f: &Path) {
    let Some(raw) = read_json_safe(f) else { return };
    if !raw.is_object() || !truthy(&raw) {
        return;
    }
    let entries: Vec<Json> = match raw.key("engineers") {
        Some(Value::Object(m)) => m.values().cloned().collect(),
        Some(Value::Array(a)) => a.clone(),
        _ => return,
    };
    let mut n = 0;
    for it in entries {
        if !it.is_object() {
            continue;
        }
        let eid = it.opt("id").map(as_str_lossy).unwrap_or_default().trim().to_string();
        let role = it.opt("role").map(as_str_lossy).unwrap_or_default().trim().to_lowercase();
        if eid.is_empty() || !VALID_ROLES.contains(&role.as_str()) {
            continue;
        }
        let area = match it.key("area") {
            Some(Value::Array(a)) if a.len() == 4 => match (as_f64(&a[0]), as_f64(&a[1]), as_f64(&a[2]), as_f64(&a[3])) {
                (Some(a0), Some(a1), Some(a2), Some(a3)) => Some((a0, a1, a2, a3)),
                _ => None,
            },
            _ => None,
        };
        let home = match it.key("home") {
            Some(Value::Array(a)) if a.len() == 2 => match (as_f64(&a[0]), as_f64(&a[1])) {
                (Some(h0), Some(h1)) => Some((h0, h1)),
                _ => None,
            },
            _ => None,
        };
        let s = |k: &str| it.opt(k).filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_default();
        let spec = EngineerSpec {
            id: eid.clone(),
            role,
            task: s("task"),
            zone: Some(s("zone")),
            area,
            surface: it.opt("surface").filter(|v| truthy(v)).map(as_str_lossy).unwrap_or_else(|| b.surface.clone()),
            name: s("name"),
            active: it.key("active").map(truthy).unwrap_or(true),
            home,
            display_name: s("display_name"),
        };
        b.swarm.engineers.insert(eid, spec);
        n += 1;
    }
    if n > 0 {
        b.swarm.player_authorized = true;
        b.sources.push(f.to_string_lossy().to_string());
    }
}

pub fn collect_legacy_surface(state_root: &Path, surface: &str) -> Option<LegacyMigrationBundle> {
    let surf = if surface.trim().is_empty() { DEFAULT_SURFACE.to_string() } else { surface.trim().to_string() };
    let sdir = legacy_surface_dir(state_root, &surf);
    if !sdir.is_dir() {
        return None;
    }
    let mut b = LegacyMigrationBundle { surface: surf.clone(), planet: canonical_planet(&surf), active_district: "bus-main".into(), ..Default::default() };
    import_bus_dir(&mut b, &sdir, DEFAULT_BUS_ID);
    let bd = sdir.join("buses");
    if bd.is_dir() {
        for sub in sorted_subdirs(&bd) {
            if !sub.is_dir() {
                continue;
            }
            let Ok(bid) = sanitize_bus_id(&sub.file_name().unwrap().to_string_lossy()) else { continue };
            if bid == DEFAULT_BUS_ID {
                continue;
            }
            import_bus_dir(&mut b, &sub, &bid);
        }
    }
    import_rail_network(&mut b, &sdir.join("rail_network.json"));
    import_engineer_swarm(&mut b, &sdir.join("engineer_swarm.json"));
    if b.sources.is_empty() {
        return None;
    }
    if b.districts.contains_key("bus-main") {
        b.active_district = "bus-main".into();
    } else if !b.districts.is_empty() {
        let mut ks: Vec<&String> = b.districts.keys().collect();
        ks.sort();
        b.active_district = ks[0].clone();
    }
    Some(b)
}
