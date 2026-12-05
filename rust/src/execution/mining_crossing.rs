//! Reconnect an older solid feed beneath a later AI belt crossing.
use super::{
    district,
    journal::{Intent, StepJournal},
    placement,
    repair::owned_layout_exists,
};
use crate::core::{taskctl, Error, Json, JsonExt, Result, Tile};
use crate::geometry::{
    bus_layout::Diff,
    templates::base::{add, add1, is_belt, is_ug, make, opposite, Entity},
};
use crate::logistics::{
    base::{build_corridor_lease, entlikes},
    mining::SupplyRec,
    LogisticsContext,
};
use crate::world::{
    ledgers::{entities_to_asset_records, AssetRecord},
    WorldTransaction,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
struct Crossing {
    request: Json,
    original: Vec<Entity>,
    removed_assets: Vec<String>,
    updated_route: SupplyRec,
}

fn belt_asset<'a>(
    world: &'a crate::world::WorldSnapshot,
    belt: &Entity,
) -> Option<&'a AssetRecord> {
    let key = format!("ai:{}:{}:{}", belt.name, belt.x, belt.y);
    world.assets.assets.get(&key).filter(|asset| {
        asset.owner == "ai"
            && asset.name == belt.name
            && asset.x == belt.x
            && asset.y == belt.y
            && asset.w == belt.w
            && asset.h == belt.h
            && asset.meter_config.is_none()
    })
}

fn straight_belt(belt: &Entity, first: &Entity) -> bool {
    is_belt(&belt.name)
        && belt.name == first.name
        && belt.d == first.d
        && belt.role == "route"
        && (belt.w, belt.h) == (1, 1)
        && belt.circuit.is_none()
        && belt.circuit_limit.is_none()
        && belt.meter.is_none()
        && belt.quota.is_none()
        && belt.gate.is_none()
}

/// 将同一条送料线上被他区传送带占用的索引拆成连续段，避免两处独立交叉跨度过大而互相阻塞修复。
fn contiguous_runs(indices: &[usize]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut iter = indices.iter().copied();
    let Some(mut start) = iter.next() else {
        return runs;
    };
    let mut end = start;
    for idx in iter {
        if idx == end + 1 {
            end = idx;
        } else {
            runs.push((start, end));
            start = idx;
            end = idx;
        }
    }
    runs.push((start, end));
    runs
}

fn prepare(ctx: &LogisticsContext, supply: &SupplyRec, label: &str) -> Result<Option<Crossing>> {
    let surface = ctx.surface();
    let did = ctx.active_district_id();
    let store = district::store(ctx)?;
    let snapshot = store.snapshot(Some(&surface))?;
    let belongs = |asset: &AssetRecord| asset.district_id == did && asset.module_id == supply.id;
    let obstructed: Vec<_> = supply
        .entities
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            belt_asset(&snapshot, e)
                .filter(|a| a.district_id != did)
                .map(|_| i)
        })
        .collect();
    if obstructed.is_empty() {
        return Ok(None);
    }
    let data = ctx.data();
    let inspection = super::repair::RecordedLayout::new(ctx, "instant")?;
    let bridge = ctx.bridge();
    for (run_start, run_end) in contiguous_runs(&obstructed) {
        let Some(first) = run_start.checked_sub(1) else {
            continue;
        };
        let last = run_end + 1;
        let Some(span) = supply.entities.get(first..=last) else {
            continue;
        };
        let start = &span[0];
        let end = &span[span.len() - 1];
        let assets: Vec<_> = span.iter().map(|e| belt_asset(&snapshot, e)).collect();
        let (Some(from), Some(to)) = (
            assets[0].filter(|a| belongs(a)),
            assets[span.len() - 1].filter(|a| belongs(a)),
        ) else {
            continue;
        };
        if !span.iter().all(|e| straight_belt(e, start))
            || span
                .windows(2)
                .any(|pair| add1(pair[0].tile(), start.d) != pair[1].tile())
            || span.iter().any(|e| e.tile() == supply.target)
            || !matches!(start.d, 0 | 4 | 8 | 12)
        {
            continue;
        }
        let underground = data.underground_for(&start.name)?;
        let reach = data.undergrounds[&underground].max_distance;
        if span.len() as i64 - 1 > reach {
            continue;
        }
        if span.iter().any(|e| !inspection.allows(e)) {
            continue;
        }
        let tiles: HashSet<Tile> = span.iter().map(Entity::tile).collect();
        let min = (start.x.min(end.x), start.y.min(end.y));
        let max = (start.x.max(end.x) + 1, start.y.max(end.y) + 1);
        let arms = bridge.call(
            "inspect_entities",
            json!({"surface":surface,"types":["inserter"],
            "area":[[min.0-4,min.1-4],[max.0+4,max.1+4]],"limit":100,"inserter_positions":true}),
        )?;
        if arms["total"].as_u64().is_none_or(|count| count >= 100)
            || arms.list_of("entities").iter().any(|arm| {
                ["pickup", "drop"].iter().any(|key| {
                    let p = &arm[*key];
                    p["x"]
                        .as_f64()
                        .zip(p["y"].as_f64())
                        .is_none_or(|(x, y)| tiles.contains(&(x.floor() as i64, y.floor() as i64)))
                })
            })
        {
            continue;
        }
        let original = vec![start.clone(), end.clone()];
        if !owned_layout_exists(ctx, &ctx.to_specs(&original))? {
            continue;
        }
        let beyond_start = add(start.tile(), opposite(start.d), reach);
        let beyond_end = add(end.tile(), start.d, reach);
        let scan = bridge.call(
            "scan_area",
            json!({"surface":surface,"area":[
                [beyond_start.0.min(beyond_end.0),beyond_start.1.min(beyond_end.1)],
                [beyond_start.0.max(beyond_end.0)+1,beyond_start.1.max(beyond_end.1)+1]
            ]}),
        )?;
        let belts = scan.list_of("belts");
        if belts
            .iter()
            .any(|row| row["name"].as_str().is_some_and(is_ug) && row["dir"] == start.d)
            || (run_start..=run_end).any(|i| {
                let belt = &supply.entities[i];
                let (x, y) = belt.center();
                !belts.iter().any(|row| {
                    row["name"] == belt.name
                        && row["ai"] == true
                        && row["x"].as_f64() == Some(x)
                        && row["y"].as_f64() == Some(y)
                        && row["dir"]
                            .as_i64()
                            .is_some_and(|dir| dir == (start.d + 4) % 16 || dir == (start.d + 12) % 16)
                })
            })
        {
            continue;
        }
        let endpoints: Vec<Entity> = [(start, "input"), (end, "output")]
            .into_iter()
            .map(|(old, side)| {
                let mut endpoint = make(&data, &underground, old.x, old.y, old.d)?.role("route");
                endpoint.ug = Some(side.into());
                Ok(endpoint)
            })
            .collect::<Result<_>>()?;
        let mut updated_route = supply.clone();
        updated_route
            .entities
            .splice(first..=last, endpoints.clone());
        for feed in updated_route.feeds.values_mut() {
            feed.tiles.retain(|tile| !tiles.contains(tile));
        }
        let request = placement::request(
            ctx,
            &Diff {
                add: endpoints,
                remove: original.clone(),
            },
            &surface,
            label,
            "instant",
        );
        let check = bridge.call("check_placement", request.clone())?;
        if check["preflight"]["conflict"] != 0
            || check["preflight"]["player_block"] != 0
            || check["preflight"]["self_block"] != 0
        {
            continue;
        }
        return Ok(Some(Crossing {
            request,
            original,
            removed_assets: vec![from.asset_id.clone(), to.asset_id.clone()],
            updated_route,
        }));
    }
    Ok(None)
}

pub(super) fn restore(ctx: &LogisticsContext, record: &SupplyRec) -> Result<Option<Json>> {
    let surface = ctx.surface();
    let did = ctx.active_district_id();
    let store = district::store(ctx)?;
    let label = format!("rebuild-supply-crossing:{}", record.id);
    let journal = StepJournal::new(&store.path_for(Some(&surface)), &label, "crossing");
    let bridge = ctx.bridge();
    let (crossing, job) = if let Some(intent) = journal.pending()? {
        if intent.plan != label
            || intent.step != "crossing"
            || intent.surface != surface
            || intent.mode != "instant"
        {
            return Err(Error::Command("送料交叉修复的记录不匹配".into()));
        }
        let saved: Crossing = serde_json::from_value(intent.payload.unwrap_or(Json::Null))?;
        let jobs = bridge.call("job_status", json!({"surface":surface}))?;
        let id = crate::core::utils::lua_list(&jobs)
            .iter()
            .rev()
            .find(|row| row["label"] == label)
            .and_then(|row| row["id"].as_i64());
        (saved, id)
    } else {
        let Some(crossing) = prepare(ctx, record, &label)? else {
            return Ok(None);
        };
        journal.begin(&Intent {
            plan: label.clone(),
            step: "crossing".into(),
            surface: surface.clone(),
            mode: "instant".into(),
            payload: Some(serde_json::to_value(&crossing)?),
        })?;
        let reply = bridge.call("build", crossing.request.clone())?;
        if reply["accepted"] == false {
            journal.clear_after_reconciliation()?;
            return Ok(Some(
                json!({"state":"crossing_rejected","reason":reply["reason"]}),
            ));
        }
        (crossing, reply["job"].as_i64())
    };
    if crossing.updated_route.id != record.id
        || crossing.request["label"] != label
        || crossing.request["surface"] != surface
    {
        return Err(Error::Command("送料交叉修复的计划不匹配".into()));
    }
    if let Some(id) = job {
        taskctl::record(id);
        let status = ctx.wait_job(id, 90.0)?;
        if status["state"] != "gone" && status["label"] != label {
            return Ok(Some(json!({"state":"crossing_unverified","job":job})));
        }
        if matches!(
            status["state"].as_str(),
            Some("queued" | "running" | "blocked")
        ) {
            return Ok(Some(
                json!({"state":"in_progress","in_progress":{"job":id,"state":status["state"]}}),
            ));
        }
    }
    if !owned_layout_exists(ctx, crossing.request.list_of("entities"))? {
        if owned_layout_exists(ctx, &ctx.to_specs(&crossing.original))? {
            journal.clear_after_reconciliation()?;
        }
        return Ok(Some(json!({"state":"crossing_unverified","job":job})));
    }
    let snapshot = store.snapshot(Some(&surface))?;
    let key = format!("_logistics_supply:{did}");
    let after = serde_json::to_value(&crossing.updated_route)?;
    let previous = snapshot.district_data.get(&key);
    if previous.and_then(|blob| blob.get(&record.id)) != Some(&after) {
        let before = previous
            .and_then(|blob| blob.get(&record.id))
            .and_then(|raw| serde_json::from_value::<SupplyRec>(raw.clone()).ok());
        if before.as_ref() != Some(record) {
            return Ok(Some(json!({"state":"crossing_unverified","job":job})));
        }
        let mut updated = previous.unwrap().clone();
        updated[&record.id] = after;
        let endpoints: Vec<_> = crossing
            .updated_route
            .entities
            .iter()
            .filter(|e| crossing.original.iter().any(|old| old.tile() == e.tile()))
            .cloned()
            .collect();
        let mut delta = WorldTransaction::new(&label);
        delta
            .expected_district_data
            .insert(key.clone(), previous.cloned());
        delta.district_data_updates.insert(key, updated);
        delta.remove_assets = crossing.removed_assets;
        delta.upsert_assets =
            entities_to_asset_records(&entlikes(&endpoints), "ai", &did, &record.id, "ai", false);
        let corridor_id = format!("cor:belt:{}", record.id);
        if let Some(corridor) = snapshot.spatial.corridors.get(&corridor_id) {
            let belts: Vec<_> = crossing
                .updated_route
                .entities
                .iter()
                .filter(|e| is_belt(&e.name) || is_ug(&e.name))
                .cloned()
                .collect();
            if let Some(lease) = build_corridor_lease(
                &corridor_id,
                &corridor.kind,
                &belts,
                Some(&snapshot),
                corridor.metadata.clone(),
            ) {
                delta.lease_corridors.push(lease);
            }
        }
        store.commit(&delta, Some(&surface))?;
    }
    journal.clear_after_reconciliation()?;
    Ok(Some(json!({"state":"crossing_repaired","job":job})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::templates::base::E;

    #[test]
    fn contiguous_runs_splits_separate_crossings_along_the_same_supply_line() {
        assert_eq!(contiguous_runs(&[]), Vec::<(usize, usize)>::new());
        assert_eq!(contiguous_runs(&[10]), vec![(10, 10)]);
        assert_eq!(contiguous_runs(&[10, 11, 80, 81, 82]), vec![(10, 11), (80, 82)]);
        assert_eq!(contiguous_runs(&[4, 6, 8]), vec![(4, 4), (6, 6), (8, 8)]);
    }

    #[test]
    fn straight_belt_rejects_metered_or_gated_segments() {
        let mut first = Entity::new("transport-belt", 1, 2, 1, 1, E);
        first.role = "route".into();
        let mut clean = Entity::new("transport-belt", 2, 2, 1, 1, E);
        clean.role = "route".into();
        assert!(straight_belt(&clean, &first));
        clean.gate = Some((2, 2, "coal".into(), 3));
        assert!(!straight_belt(&clean, &first));
    }
}
