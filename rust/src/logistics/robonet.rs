//! L6 凸形蜂窝无人机网与补给站指令平台串联物流服务。

use super::base::{spatial_keepout_boxes, LogisticsContext};
use crate::core::utils::{lua_list, py_round, Error, Json, Result, Tile};
use crate::geometry::routers::robonet_geom::{
    build_landing_robot_feeder, build_robonet_grid, build_swarm_feeder, LANDING_PAD,
};
use crate::geometry::templates::base::{Layout, E, N, S, W};
use crate::geometry::terrain_math::is_liquid_char;
use crate::rules::surface_ctx::{canonical_planet, planet_profile};
use serde_json::{json, Value};
use std::collections::HashSet;

pub use crate::geometry::routers::robonet_geom::{covers, linked, roboport_chain};

fn add_clipped_boxes(blocked: &mut HashSet<Tile>, boxes: &[(f64, f64, f64, f64)], x0: i64, y0: i64, x1: i64, y1: i64) {
    for &(bx0, by0, bx1, by1) in boxes {
        let (cx0, cy0) = (x0.max(bx0.floor() as i64), y0.max(by0.floor() as i64));
        let (cx1, cy1) = (x1.min(bx1.ceil() as i64), y1.min(by1.ceil() as i64));
        if cx0 < cx1 && cy0 < cy1 {
            for y in cy0..cy1 {
                for x in cx0..cx1 {
                    blocked.insert((x, y));
                }
            }
        }
    }
}

/// plan_robonet_grid 的结果：JSON 摘要 + 主布局 + 可选补机模块布局。
pub struct RobonetPlan {
    pub summary: Json,
    pub layout: Layout,
    pub feeder_layout: Option<Layout>,
}

pub struct RoboLogistics {
    pub c: LogisticsContext,
}

pub struct GridOpts {
    pub spacing: i64,
    pub charging_cluster: i64,
    pub storage_chests: i64,
    pub include_feeder: bool,
    pub logistic_target: i64,
    pub construction_target: i64,
    pub exclude_districts: Vec<String>,
}

impl Default for GridOpts {
    fn default() -> Self {
        GridOpts { spacing: 48, charging_cluster: 2, storage_chests: 6, include_feeder: false, logistic_target: 200, construction_target: 100, exclude_districts: vec![] }
    }
}

impl RoboLogistics {
    pub fn new(c: LogisticsContext) -> Self {
        RoboLogistics { c }
    }

    pub fn plan_robonet_grid(&self, mut x0: i64, mut y0: i64, mut x1: i64, mut y1: i64, o: &GridOpts) -> Result<RobonetPlan> {
        if x1 <= x0 || y1 <= y0 {
            return Err(Error::Command(format!("无效矩形范围：({},{})..({},{})", x0, y0, x1, y1)));
        }
        let surf = self.c.surface();
        let planet = canonical_planet(&surf);
        let outer_planet = matches!(planet.as_str(), "vulcanus" | "fulgora" | "gleba" | "aquilo");
        // When an outer-planet expedition passes an origin-centered landing box (e.g. [-24,-24,24,24])
        // after creating a district on a remote plateau/island (such as Fulgora), anchor the landing
        // robonet + cargo-landing-pad to the active district's bus origin so power_link stays on the
        // same island without crossing oil/lava/ammonia oceans.
        if outer_planet && o.include_feeder && x0 + x1 == 0 && y0 + y1 == 0 {
            if let Some(bus) = self.c.bus_state(None) {
                if !(x0 <= bus.x0 && bus.x0 < x1 && y0 <= bus.b && bus.b < y1) {
                    x0 += bus.x0;
                    x1 += bus.x0;
                    y0 += bus.b;
                    y1 += bus.b;
                }
            }
        }
        let prof = planet_profile(&surf);
        let data = self.c.data();
        let margin = 2.max(self.c.s_margin());
        let pad = margin + if o.include_feeder { 16 } else { 0 };
        let (sx0, sy0, sx1, sy1) = (x0 - pad, y0 - pad, x1 + pad, y1 + pad);
        let grid = self.c.scan_grid(sx0, sy0, sx1, sy1)?;
        let mut blocked: HashSet<Tile> = grid.blocked_tiles(margin, None).into_iter().collect();
        let mut liquids: HashSet<Tile> = HashSet::new();
        for j in 0..grid.h as i64 {
            let wy = grid.y0 + j;
            for i in 0..grid.w as i64 {
                let t = (grid.x0 + i, wy);
                let ch = grid.at(t) as char;
                if is_liquid_char(ch) || ch == '~' {
                    blocked.insert(t);
                    if x0 <= t.0 && t.0 < x1 && y0 <= wy && wy < y1 {
                        liquids.insert(t);
                    }
                }
            }
        }
        let (_, no_ai) = self.c.zones()?;
        if !no_ai.is_empty() {
            add_clipped_boxes(&mut blocked, &no_ai, sx0, sy0, sx1, sy1);
        }
        let keep: Vec<(f64, f64, f64, f64)> = spatial_keepout_boxes(self.c.store.as_ref(), &surf, &o.exclude_districts).iter().map(|b| (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64)).collect();
        if !keep.is_empty() {
            add_clipped_boxes(&mut blocked, &keep, sx0, sy0, sx1, sy1);
        }
        let mut pole = self.c.tech().best("pole", &data, None);
        if !data.poles.contains_key(&pole) {
            pole = "medium-electric-pole".into();
        }
        let res = build_robonet_grid((x0 as f64, y0 as f64, x1 as f64, y1 as f64), &blocked, &[], &data, &surf, &liquids, &pole, o.spacing, o.charging_cluster, o.storage_chests, 0.15, 16, Some(prof.requires_heat))?;
        let rp: Vec<(i64, i64)> = res.layout.entities.iter().filter(|e| e.name == "roboport").map(|e| (e.x, e.y)).collect();
        let mut warnings = res.warnings.clone();
        let mut feeder: Option<Layout> = None;
        let mut feeder_kind: Option<&'static str> = None;
        let mut landing_pad_pos: Option<[i64; 2]> = None;
        if res.ok && o.include_feeder && !rp.is_empty() {
            let occ: HashSet<Tile> = res.layout.occupancy().keys().copied().collect();
            let existing_heat: HashSet<Tile> = res
                .layout
                .entities
                .iter()
                .filter(|e| e.name == "heat-pipe")
                .flat_map(|e| e.tiles())
                .collect();
            let inserter = self.c.tech().best("inserter", &data, None);
            let has_requester = self.c.tech().recipe_enabled("requester-chest");
            let has_pad_tech = self.c.tech().recipe_enabled(LANDING_PAD);
            let has_pad = if has_pad_tech && (outer_planet || !has_requester) {
                self.c
                    .bridge()
                    .call("landing_pads", json!({"surface": surf}))
                    .ok()
                    .map(|r| !lua_list(r.get("pads").unwrap_or(&Value::Null)).is_empty())
                    .unwrap_or(false)
            } else {
                true
            };
            if has_pad_tech && !has_pad && (outer_planet || !has_requester) {
                'search: for &(rx, ry) in &rp {
                    for side in [N, E, W, S] {
                        let Ok(mut cand) = build_landing_robot_feeder(
                            (rx, ry),
                            &data,
                            o.logistic_target,
                            o.construction_target,
                            "long-handed-inserter",
                            &pole,
                            side,
                            prof.requires_heat,
                        ) else {
                            continue;
                        };
                        cand.entities.retain(|e| {
                            !(e.name == "heat-pipe" && existing_heat.contains(&(e.x, e.y)))
                        });
                        let ft: HashSet<Tile> = cand.occupancy().keys().copied().collect();
                        if ft.is_disjoint(&blocked) && ft.is_disjoint(&occ) {
                            landing_pad_pos = cand
                                .entities
                                .iter()
                                .find(|e| e.name == LANDING_PAD)
                                .map(|e| [e.x, e.y]);
                            feeder = Some(cand);
                            feeder_kind = Some("landing_pad");
                            break 'search;
                        }
                    }
                }
                if feeder.is_none() {
                    warnings.push("指令平台周边空间被障碍物/液体或已有设施占用，无法附建货运着陆台与机器人补机".into());
                }
            } else if has_requester {
                for &(rx, ry) in &rp {
                    let cand = build_swarm_feeder((rx, ry), &data, o.logistic_target, o.construction_target, None, None, &inserter, &pole, false, prof.requires_heat)?;
                    let ft: HashSet<Tile> = cand.occupancy().keys().copied().collect();
                    if ft.is_disjoint(&blocked) && ft.is_disjoint(&occ) {
                        feeder = Some(cand);
                        feeder_kind = Some("swarm_feeder");
                        break;
                    }
                }
                if feeder.is_none() {
                    warnings.push("指令平台下方空间被玩家安全边距/[NO_AI]/障碍物或已有蜂窝设施占用，跳过自动机器人补机".into());
                }
            } else {
                warnings.push("物流系统（logistic-system）尚未解锁且本星已有货运着陆台，跳过请求箱自动补机".into());
            }
        }
        let mut summary = json!({
            "ok": res.ok, "convex": res.convex, "surface": surf,
            "roboports": rp.iter().map(|p| json!([p.0, p.1])).collect::<Vec<_>>(),
            "liquid_fraction": py_round(res.liquid_fraction, 4), "max_internal_gap": res.max_internal_gap,
            "disconnected_islands": res.disconnected_islands,
            "sub_zones": res.sub_zones.iter().map(|z| json!({"zone_id": z.zone_id, "bbox": [z.bbox.0, z.bbox.1, z.bbox.2, z.bbox.3], "roboports": z.roboports, "entities": z.layout.entities.len()})).collect::<Vec<_>>(),
            "warnings": warnings, "recommendation": res.recommendation, "bom": res.bom,
        });
        if let Some(kind) = feeder_kind {
            summary["feeder_kind"] = json!(kind);
        }
        if let Some(pos) = landing_pad_pos {
            summary["landing_pad"] = json!(pos);
        }
        Ok(RobonetPlan { summary, layout: res.layout, feeder_layout: feeder })
    }
}
