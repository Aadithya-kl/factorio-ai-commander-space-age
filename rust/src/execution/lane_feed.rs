//! Measure each source district once, then try at most the best three.
use super::{
    lane_link, lane_measure,
    lane_selection::{self, LaneSource, StarvedLane},
};
use crate::core::utils::{fmt_g, lua_list};
use crate::core::{Error, Json, Result};
use crate::logistics::LogisticsContext;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

type LaneKey = (String, i64);

enum SourceReading {
    Measured(f64),
    Buffered(u64),
    Unmeasured,
}

fn order(
    target: &StarvedLane,
    sources: Vec<LaneSource>,
    measured: &BTreeMap<LaneKey, f64>,
    buffered: &BTreeMap<LaneKey, u64>,
) -> Vec<(LaneSource, SourceReading)> {
    let mut ranked: Vec<_> = sources
        .into_iter()
        .filter_map(|s| {
            let key = (s.district_id.clone(), s.lane);
            let m = measured.get(&key).copied();
            let eff = m.map_or(s.spare, |v| v.min(s.spare));
            let reading = if eff > 1e-6 {
                m.map_or(SourceReading::Unmeasured, SourceReading::Measured)
            } else {
                SourceReading::Buffered(*buffered.get(&key)?)
            };
            Some((s, reading, eff))
        })
        .collect();
    ranked.sort_by_key(|(s, _, eff)| {
        (
            *eff <= 1e-6,
            *eff + 1e-9 < target.demand,
            s.start
                .0
                .abs_diff(target.goal.0)
                .saturating_add(s.start.1.abs_diff(target.goal.1)),
        )
    });
    ranked.into_iter().map(|(s, m, _)| (s, m)).collect()
}

/// 只接受纯净单物品带尾库存，避免将混入杂矿/杂物的滞留科研带跨区接到实验室。
fn pure_tail_count(sample: &Json, item: &str) -> Option<u64> {
    if sample["sampled"] != 1 {
        return None;
    }
    let items = sample["items"].as_object()?;
    if items.len() != 1 {
        return None;
    }
    items.get(item)?.as_u64().filter(|&count| count > 0)
}

/// A stalled producer can leave science packs on the belt at the departure
/// tile. Sample that tile because extending a broken belt would not move packs
/// sitting farther back on the planned lane.
fn tail_stock(
    ctx: &LogisticsContext,
    item: &str,
    sources: &[LaneSource],
    measured: &BTreeMap<LaneKey, f64>,
) -> BTreeMap<LaneKey, u64> {
    let stalled: Vec<_> = sources
        .iter()
        .filter(|src| {
            measured
                .get(&(src.district_id.clone(), src.lane))
                .is_some_and(|spare| *spare <= 1e-6)
        })
        .collect();
    if stalled.is_empty() {
        return BTreeMap::new();
    }
    let lanes: Vec<_> = stalled
        .iter()
        .enumerate()
        .map(|(id, src)| {
            let (x, y) = src.start;
            json!({"id":id,"positions":[[x as f64-0.5,y as f64+0.5]]})
        })
        .collect();
    let Ok(reply) = ctx.bridge().call(
        "belt_saturation",
        json!({"surface":ctx.surface(),"lanes":lanes}),
    ) else {
        return BTreeMap::new();
    };
    lua_list(&reply)
        .iter()
        .filter_map(|sample| {
            let id = usize::try_from(sample["id"].as_u64()?).ok()?;
            let src = stalled.get(id)?;
            let count = pure_tail_count(sample, item)?;
            Some(((src.district_id.clone(), src.lane), count))
        })
        .collect()
}

/// Run the lane pass while the same mutation guard protects the entire plan.
pub fn feed_locked(ctx: &LogisticsContext, mode: &str, reserve_lanes: i64, district: Option<&str>) -> Result<Vec<Json>> {
    let store = ctx
        .store
        .as_ref()
        .ok_or_else(|| Error::Command("跨区送料需要世界账本".into()))?;
    let surf = ctx.surface();
    let data = ctx.data();
    let (targets, source_districts) = store.with_snapshot(Some(&surf), |snap| {
        let targets = lane_selection::starved_lanes(snap, None, district);
        let districts = targets
            .iter()
            .flat_map(|t| lane_selection::lane_sources(snap, data.clone(), &t.item, &t.district_id))
            .map(|s| s.district_id)
            .collect::<BTreeSet<_>>();
        (targets, districts)
    })?;
    let mut measured = BTreeMap::new();
    for did in source_districts {
        if let Ok(lanes) = lane_measure::measure(&ctx.with_district(&did)) {
            for (i, lane) in lanes {
                if let Some(spare) = lane
                    .spare
                    .or_else(|| lane.why.contains("没找到").then_some(0.0))
                {
                    measured.insert((did.clone(), i), spare);
                }
            }
        }
    }
    let mut result = vec![];
    for t in targets {
        let (still, sources) = store.with_snapshot(Some(&surf), |snap| {
            let still = snap
                .spatial_registry()
                .get_unconnected_ports(
                    Some("belt"),
                    Some("in"),
                    Some(&t.item),
                    Some(&t.district_id),
                )
                .iter()
                .any(|p| p.port_id == t.port_id);
            let sources = if still {
                lane_selection::lane_sources(snap, data.clone(), &t.item, &t.district_id)
            } else {
                vec![]
            };
            (still, sources)
        })?;
        if !still {
            continue;
        }
        if let Some(mut pending) = lane_link::resume_target(ctx,&t,mode)? {
            pending["district"] = json!(t.district_id);
            pending["lane"] = json!(t.lane);
            pending["item"] = json!(t.item);
            pending["demand"] = json!(t.demand);
            let working = !pending["in_progress"].is_null();
            result.push(pending);
            if working && mode == "character" { break; }
            continue;
        }
        let buffered = if data.lab_inputs.contains(&t.item) {
            tail_stock(ctx, &t.item, &sources, &measured)
        } else {
            BTreeMap::new()
        };
        let candidates = order(&t, sources, &measured, &buffered);
        if candidates.is_empty() {
            result.push(
                json!({"district":t.district_id,"lane":t.lane,"item":t.item,"connected":false,
                "reason":"别的领地没有可往外接的同物品公用车道（或实测没有余量）"}),
            );
            continue;
        }
        let mut out = json!({});
        for (source, reading) in candidates.into_iter().take(3) {
            out = lane_link::link_locked(ctx, &t, &source, mode, reserve_lanes)?;
            let how = match reading {
                SourceReading::Measured(v) => format!("实测余量 {}/s", fmt_g(v, 3)),
                SourceReading::Buffered(count) => format!("带尾实测有 {count} 个，持续余量 0/s"),
                SourceReading::Unmeasured => format!("账面余量 {}/s（测不了）", source.spare),
            };
            out["from"] = json!(format!(
                "{} 车道 {}（{how}）",
                source.district_id, source.lane
            ));
            if out["connected"] == true || out["needs_reconciliation"] == true || !out["in_progress"].is_null() {
                break;
            }
        }
        out["district"] = json!(t.district_id);
        out["lane"] = json!(t.lane);
        out["item"] = json!(t.item);
        out["demand"] = json!(t.demand);
        let working = !out["in_progress"].is_null();
        result.push(out);
        if working && mode == "character" { break; }
    }
    if mode == "instant" && result.iter().all(|link| link["in_progress"].is_null()) {
        result.extend(super::repair::lane_follow_up(
            "refeed_connected",
            super::lane_refeed::feed_connected(ctx, district),
        )?);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_zero_requires_tail_stock_and_sufficient_supply_outranks_distance() {
        let t = StarvedLane {
            district_id: "target".into(),
            lane: 0,
            item: "chemical-science-pack".into(),
            goal: (0, 0),
            port_id: "bound".into(),
            taps: 1,
            demand: 3.0,
            active: true,
        };
        let make = |id: &str, spare, x| LaneSource {
            district_id: id.into(),
            lane: 0,
            spare,
            start: (x, 0),
            direction: crate::geometry::templates::base::E,
            bound_x1: None,
        };
        let sources = vec![
            make("dead", 10.0, 1),
            make("weak", 2.0, 2),
            make("enough", 6.0, 9),
            make("stocked", 4.0, 0),
        ];
        let got = order(
            &t,
            sources,
            &BTreeMap::from([
                (("dead".into(), 0), 0.0),
                (("enough".into(), 0), 3.0),
                (("stocked".into(), 0), 0.0),
            ]),
            &BTreeMap::from([(("stocked".into(), 0), 8)]),
        );
        assert_eq!(
            got.iter()
                .map(|(s, _)| s.district_id.as_str())
                .collect::<Vec<_>>(),
            ["enough", "weak", "stocked"]
        );
        assert!(matches!(got[2].1, SourceReading::Buffered(8)));
    }

    #[test]
    fn tail_stock_rejects_contaminated_or_unsampled_science_belts() {
        let pure = json!({"sampled": 1, "items": {"chemical-science-pack": 6}});
        let mixed = json!({"sampled": 1, "items": {"chemical-science-pack": 6, "copper-ore": 1}});
        let wrong = json!({"sampled": 1, "items": {"logistic-science-pack": 8}});
        let unsampled = json!({"sampled": 0, "items": {"chemical-science-pack": 6}});
        assert_eq!(pure_tail_count(&pure, "chemical-science-pack"), Some(6));
        assert_eq!(pure_tail_count(&mixed, "chemical-science-pack"), None);
        assert_eq!(pure_tail_count(&wrong, "chemical-science-pack"), None);
        assert_eq!(pure_tail_count(&unsampled, "chemical-science-pack"), None);
    }
}
