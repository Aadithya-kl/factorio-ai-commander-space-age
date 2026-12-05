//! L3 空间租约注册表：固定边界领地、公共走廊与对外端口。

use crate::core::utils::{BoxI, Error, Map, Result, Tile};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub fn spatial_err(msg: String) -> Error {
    Error::Command(msg)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExternalPort {
    pub port_id: String,
    pub district_id: String,
    pub kind: String,
    pub direction: String,
    pub flow: String,
    pub resource: String,
    #[serde(default)]
    pub rate: f64,
    pub tile: Tile,
    pub edge: String,
    #[serde(default)]
    pub connected_by: Option<String>,
    #[serde(default)]
    pub metadata: Map,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DistrictLease {
    pub district_id: String,
    pub kind: String,
    pub bounds: BoxI,
    #[serde(default)]
    pub ports: Vec<ExternalPort>,
    #[serde(default)]
    pub allow_internal_traversal: bool,
    #[serde(default)]
    pub metadata: Map,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CorridorLease {
    pub corridor_id: String,
    pub kind: String,
    #[serde(default)]
    pub boxes: Vec<BoxI>,
    #[serde(default)]
    pub metadata: Map,
}

fn two() -> i64 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpatialRegistryState {
    #[serde(default)]
    pub districts: IndexMap<String, DistrictLease>,
    #[serde(default)]
    pub corridors: IndexMap<String, CorridorLease>,
    #[serde(default)]
    pub hard_occupancy: Vec<BoxI>,
    #[serde(default)]
    pub no_ai_boxes: Vec<BoxI>,
    #[serde(default)]
    pub human_tiles: Vec<Tile>,
    #[serde(default = "two")]
    pub human_margin: i64,
}

impl Default for SpatialRegistryState {
    fn default() -> Self {
        SpatialRegistryState {
            districts: IndexMap::new(),
            corridors: IndexMap::new(),
            hard_occupancy: vec![],
            no_ai_boxes: vec![],
            human_tiles: vec![],
            human_margin: 2,
        }
    }
}

fn port_on_exterior_edge(b: &BoxI, p: &ExternalPort) -> bool {
    let (px, py) = p.tile;
    if b.contains_tile((px, py)) {
        return false;
    }
    match p.edge.as_str() {
        "N" => py == b.y0 - 1 && b.x0 <= px && px < b.x1,
        "S" => py == b.y1 && b.x0 <= px && px < b.x1,
        "W" => px == b.x0 - 1 && b.y0 <= py && py < b.y1,
        "E" => px == b.x1 && b.y0 <= py && py < b.y1,
        _ => false,
    }
}

fn tup(b: &BoxI) -> String {
    format!("({}, {}, {}, {})", b.x0, b.y0, b.x1, b.y1)
}

/// 只读查询与不变式校验视图。
pub struct SpatialRegistry<'a> {
    pub state: &'a SpatialRegistryState,
    extra_human_tiles: HashSet<Tile>,
}

impl<'a> SpatialRegistry<'a> {
    pub fn new(state: &'a SpatialRegistryState, extra_human_tiles: HashSet<Tile>) -> Self {
        SpatialRegistry { state, extra_human_tiles }
    }

    pub fn all_human_tiles(&self, extra: &[Tile]) -> Vec<Tile> {
        let mut seen: HashSet<Tile> = HashSet::new();
        let mut out = Vec::new();
        for t in self.state.human_tiles.iter().chain(self.extra_human_tiles.iter()).chain(extra.iter()) {
            if seen.insert(*t) {
                out.push(*t);
            }
        }
        out
    }

    pub fn query_obstacles(
        &self,
        search_box: Option<&BoxI>,
        exclude_districts: &[String],
        ignore_corridors: &[String],
        include_traversable: bool,
        include_player_margin: bool,
    ) -> Vec<BoxI> {
        let margin = 2.max(self.state.human_margin);
        let mut out = Vec::new();
        let mut push = |b: BoxI, out: &mut Vec<BoxI>| {
            if search_box.map(|s| b.overlaps(s)).unwrap_or(true) {
                out.push(b);
            }
        };
        for (did, lease) in &self.state.districts {
            if exclude_districts.contains(did) {
                continue;
            }
            if lease.allow_internal_traversal && !include_traversable {
                continue;
            }
            push(lease.bounds, &mut out);
        }
        for (cid, cor) in &self.state.corridors {
            if ignore_corridors.contains(cid) {
                continue;
            }
            for b in &cor.boxes {
                push(*b, &mut out);
            }
        }
        for b in &self.state.hard_occupancy {
            push(*b, &mut out);
        }
        for b in &self.state.no_ai_boxes {
            push(*b, &mut out);
        }
        if include_player_margin {
            for (hx, hy) in self.all_human_tiles(&[]) {
                push(BoxI::new(hx - margin, hy - margin, hx + margin + 1, hy + margin + 1), &mut out);
            }
        }
        out
    }

    pub fn get_ports(&self, district_id: Option<&str>, kind: Option<&str>, flow: Option<&str>, resource: Option<&str>) -> Vec<ExternalPort> {
        let mut out = Vec::new();
        for (did, lease) in &self.state.districts {
            if district_id.map(|d| d != did).unwrap_or(false) {
                continue;
            }
            for p in &lease.ports {
                if kind.map(|k| k != p.kind).unwrap_or(false)
                    || flow.map(|f| f != p.flow).unwrap_or(false)
                    || resource.map(|r| r != p.resource).unwrap_or(false)
                {
                    continue;
                }
                out.push(p.clone());
            }
        }
        out
    }

    pub fn get_unconnected_ports(&self, kind: Option<&str>, flow: Option<&str>, resource: Option<&str>, district_id: Option<&str>) -> Vec<ExternalPort> {
        self.get_ports(district_id, kind, flow, resource)
            .into_iter()
            .filter(|p| p.connected_by.as_deref().map(|c| c.is_empty()).unwrap_or(true))
            .collect()
    }

    pub fn find_free_box(&self, width: i64, height: i64, anchor: (i64, i64), step: i64, max_rings: i64, pad: i64) -> Result<Option<BoxI>> {
        if width <= 0 || height <= 0 {
            return Err(Error::Value(format!("find_free_box 宽高必须为正整数，收到 {}×{}", width, height)));
        }
        if step <= 0 {
            return Err(Error::Value(format!("find_free_box 步长必须为正整数，收到 {}", step)));
        }
        let obstacles = self.query_obstacles(None, &[], &[], true, true);
        let (ax, ay) = anchor;
        let ok = |c: &BoxI| {
            let p = c.expanded(pad);
            !obstacles.iter().any(|o| p.overlaps(o))
        };
        let first = BoxI::new(ax, ay, ax + width, ay + height);
        if ok(&first) {
            return Ok(Some(first));
        }
        for ring in 1..=max_rings {
            let mut pts: Vec<(i64, i64)> = Vec::new();
            for ix in -ring..=ring {
                pts.push((ix, -ring));
                pts.push((ix, ring));
            }
            for iy in (-ring + 1)..ring {
                pts.push((ring, iy));
                pts.push((-ring, iy));
            }
            pts.sort_by_key(|p| (p.0 * p.0 + p.1 * p.1, p.1.abs(), p.0.abs(), -p.0, -p.1));
            for (ix, iy) in pts {
                let (dx, dy) = (ix * step, iy * step);
                let c = BoxI::new(ax + dx, ay + dy, ax + dx + width, ay + dy + height);
                if ok(&c) {
                    return Ok(Some(c));
                }
            }
        }
        Ok(None)
    }

    pub fn assert_no_overlap(
        &self,
        extra_human_tiles: &[Tile],
        extra_no_ai: &[BoxI],
        human_margin: Option<i64>,
        check_districts: Option<&HashSet<String>>,
        check_corridors: Option<&HashSet<String>>,
        previous_bounds: &std::collections::HashMap<String, BoxI>,
    ) -> Result<()> {
        let margin = 2.max(human_margin.unwrap_or(self.state.human_margin));
        let districts: Vec<&DistrictLease> = self.state.districts.values().collect();
        let corridors: Vec<(&String, &CorridorLease)> = self.state.corridors.iter().collect();
        let mut seen_ids: HashSet<&str> = HashSet::new();
        for (i, da) in districts.iter().enumerate() {
            if da.bounds.width() <= 0 || da.bounds.height() <= 0 {
                return Err(spatial_err(format!("领地 {} 边界无效：{}", da.district_id, tup(&da.bounds))));
            }
            for db in &districts[i + 1..] {
                if da.bounds.overlaps(&db.bounds) {
                    return Err(spatial_err(format!(
                        "领地重叠：{} {} 与 {} {} 相交",
                        da.district_id,
                        tup(&da.bounds),
                        db.district_id,
                        tup(&db.bounds)
                    )));
                }
            }
            for p in &da.ports {
                if p.district_id != da.district_id {
                    return Err(spatial_err(format!("外部端口 {} 归属不一致：声明 {} != 宿主领地 {}", p.port_id, p.district_id, da.district_id)));
                }
                if !seen_ids.insert(&p.port_id) {
                    return Err(spatial_err(format!("外部端口 ID 重复：{}", p.port_id)));
                }
                if !port_on_exterior_edge(&da.bounds, p) {
                    return Err(spatial_err(format!(
                        "外部端口 {} 坐标 ({}, {}) 未落在领地 {} {} 的外边 {} 外侧紧邻格",
                        p.port_id,
                        p.tile.0,
                        p.tile.1,
                        da.district_id,
                        tup(&da.bounds),
                        p.edge
                    )));
                }
            }
        }
        for (i, (cid, cor)) in corridors.iter().enumerate() {
            for cb in &cor.boxes {
                if cb.width() <= 0 || cb.height() <= 0 {
                    return Err(spatial_err(format!("走廊 {} 矩形无效：{}", cid, tup(cb))));
                }
                for d in &districts {
                    if !d.allow_internal_traversal && cb.overlaps(&d.bounds) {
                        return Err(spatial_err(format!("外部走廊 {} 侵入了禁止穿越的领地 {} {}", cid, d.district_id, tup(&d.bounds))));
                    }
                }
            }
            for (cid2, cor2) in &corridors[i + 1..] {
                for cb1 in &cor.boxes {
                    for cb2 in &cor2.boxes {
                        if cb1.overlaps(cb2) {
                            return Err(spatial_err(format!("走廊重叠：{} {} 与 {} {} 相交", cid, tup(cb1), cid2, tup(cb2))));
                        }
                    }
                }
            }
        }
        let d_check: Vec<&DistrictLease> = match check_districts {
            None => districts.clone(),
            Some(s) => districts.iter().filter(|d| s.contains(&d.district_id)).copied().collect(),
        };
        let c_check: Vec<(&String, &CorridorLease)> = match check_corridors {
            None => corridors.clone(),
            Some(s) => corridors.iter().filter(|(c, _)| s.contains(*c)).copied().collect(),
        };
        for d in &d_check {
            for hb in &self.state.hard_occupancy {
                if d.bounds.overlaps(hb) {
                    return Err(spatial_err(format!("领地 {} {} 与硬占用区域 {} 重叠", d.district_id, tup(&d.bounds), tup(hb))));
                }
            }
        }
        for (cid, cor) in &c_check {
            for cb in &cor.boxes {
                for hb in &self.state.hard_occupancy {
                    if cb.overlaps(hb) {
                        return Err(spatial_err(format!("走廊 {} {} 与硬占用区域 {} 重叠", cid, tup(cb), tup(hb))));
                    }
                }
            }
        }
        let no_ai: Vec<BoxI> = self.state.no_ai_boxes.iter().chain(extra_no_ai.iter()).copied().collect();
        for d in &d_check {
            for nb in &no_ai {
                if d.bounds.overlaps(nb) {
                    return Err(spatial_err(format!("领地 {} {} 侵入 [NO_AI] 禁区 {}", d.district_id, tup(&d.bounds), tup(nb))));
                }
            }
        }
        for (cid, cor) in &c_check {
            for cb in &cor.boxes {
                for nb in &no_ai {
                    if cb.overlaps(nb) {
                        return Err(spatial_err(format!("走廊 {} {} 侵入 [NO_AI] 禁区 {}", cid, tup(cb), tup(nb))));
                    }
                }
            }
        }
        if d_check.is_empty() && c_check.is_empty() {
            return Ok(());
        }
        for (hx, hy) in self.all_human_tiles(extra_human_tiles) {
            let hbox = BoxI::new(hx - margin, hy - margin, hx + margin + 1, hy + margin + 1);
            for d in &d_check {
                if d.bounds.overlaps(&hbox) {
                    // A district keeps the ground it already held when it grows: a player
                    // building put down inside it later only blocks the newly added part.
                    // (The building itself stays safe: placement checks every tile and the
                    // AI never removes what a player built.)
                    let hit = BoxI::new(d.bounds.x0.max(hbox.x0), d.bounds.y0.max(hbox.y0), d.bounds.x1.min(hbox.x1), d.bounds.y1.min(hbox.y1));
                    let held = previous_bounds.get(&d.district_id).is_some_and(|pb| {
                        pb.x0 <= hit.x0 && pb.y0 <= hit.y0 && hit.x1 <= pb.x1 && hit.y1 <= pb.y1
                    });
                    if held {
                        continue;
                    }
                    return Err(spatial_err(format!("领地 {} {} 侵犯玩家建筑 ({},{}) 安全边距 {} 格", d.district_id, tup(&d.bounds), hx, hy, margin)));
                }
            }
            for (cid, cor) in &c_check {
                for cb in &cor.boxes {
                    if cb.overlaps(&hbox) {
                        return Err(spatial_err(format!("走廊 {} {} 侵犯玩家建筑 ({},{}) 安全边距 {} 格", cid, tup(cb), hx, hy, margin)));
                    }
                }
            }
        }
        Ok(())
    }
}
