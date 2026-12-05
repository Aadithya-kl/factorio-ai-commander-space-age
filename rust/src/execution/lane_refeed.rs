//! Feed an intact but empty science belt from another district.
use super::{journal::{Intent, StepJournal}, lane_measure, lane_selection::{self, LaneSource, StarvedLane}};
use crate::core::{taskctl, utils::lua_list, Error, Json, JsonExt, Result, Tile};
use crate::geometry::{
    routers::belt_router::FxSet,
    templates::base::{add1, is_belt, make, opposite, Entity, E, N, S, W},
};
use crate::logistics::{base::{is_tile_in_boxes, CommitArgs}, mining::{is_supply_err, Supplier, SupplyRec}, LogisticsContext};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::json;

const INLET_SPACING: u64 = 32;
const MAX_INLET_CHECKS: usize = 30;
const MAX_ROUTE_ATTEMPTS: usize = 3;

#[derive(Serialize, Deserialize)]
struct Branch {
    original: String,
    source: String,
    intake: Tile,
    direction: i64,
    entities: Vec<Entity>,
}

pub(super) fn feed_connected(ctx: &LogisticsContext, district: Option<&str>) -> Result<Vec<Json>> {
    let surface = ctx.surface();
    let data = ctx.data();
    let store = super::district::store(ctx)?;
    let targets = store.with_snapshot(Some(&surface), |snapshot| {
        lane_selection::connected_lanes(snapshot, district)
    })?;
    let mut results = Vec::new();
    for (target, connector) in targets {
        if !data.lab_inputs.contains(&target.item) {
            continue;
        }
        let Some(original) = connector.strip_prefix("cor:belt:").filter(|id| id.starts_with("xlane:")) else {
            continue;
        };
        taskctl::checkpoint()?;
        let owner = ctx.with_district(&target.district_id);
        let id = format!("science-refeed:{}:{}", target.district_id, target.lane);
        let journal = StepJournal::new(&store.path_for(Some(&surface)), &id, "branch");
        let supplier = Supplier::new(owner.clone())?;
        if supplier.recs.contains_key(&id) {
            if journal.pending()?.is_some() {
                journal.clear_after_reconciliation()?;
            }
            continue;
        }
        let Some(legacy) = supplier.recs.get(original).filter(|record| {
            record.id == original && record.target == target.goal
                && record.items.len() == 1 && record.items[0] == target.item
                && record.entities.last().is_some_and(|e| e.tile() == add1(target.goal, E))
        }) else {
            continue;
        };
        let outcome = match journal.pending()? {
            Some(intent) => recover(&supplier, &id, legacy, intent, &journal)?,
            None => {
                let Some(first_intact) = empty_receiving_tail(&owner, legacy)? else { continue };
                let mut sources = store.with_snapshot(Some(&surface), |snapshot| {
                    lane_selection::lane_sources(snapshot, data.clone(), &target.item, &target.district_id)
                })?;
                if let Some(local) = local_source(&owner, &target)? {
                    sources.insert(0, local);
                }
                attach(&supplier, &id, legacy, first_intact, sources, &journal)?
            }
        };
        if let Some(mut outcome) = outcome {
            outcome["district"] = json!(target.district_id);
            outcome["lane"] = json!(target.lane);
            outcome["item"] = json!(target.item);
            let pending = !outcome["in_progress"].is_null();
            results.push(outcome);
            if pending { break; }
        }
    }
    Ok(results)
}

fn local_source(owner: &LogisticsContext, target: &StarvedLane) -> Result<Option<LaneSource>> {
    let Some(bus) = owner.bus_state(None) else { return Ok(None) };
    let Some(last_tap) = bus.taps.iter().filter(|t| t.lane == target.lane).map(|t| t.x).max()
        else { return Ok(None) };
    let Some(feed) = bus.feeds.iter().filter(|f| f.lane == target.lane && f.c > last_tap && f.rate > 1e-6)
        .max_by_key(|f| f.c) else { return Ok(None) };
    let row = bus.geom().lane_row(target.lane);
    let data = owner.data();
    let belt = bus.belt_now();
    let tail = make(&data, &belt, feed.c, row, E)?;
    let start = add1(tail.tile(), E);
    let extension = make(&data, &belt, start.0, row, E)?;
    let bridge = owner.bridge();
    let surface = owner.surface();
    // A local producer can be placed beyond the last lab tap. Only use the
    // end of its own lane when the outgoing tile is free and contains no branch.
    let tail_state = bridge.call("scan_area", json!({
        "surface":surface,"area":[[feed.c,row],[feed.c+1,row+1]]
    }))?;
    let (x, y) = tail.center();
    if !tail_state.list_of("belts").iter().any(|e| e["x"].as_f64() == Some(x)
        && e["y"].as_f64() == Some(y) && e["name"] == belt && e["dir"] == E && e["ai"] == true)
    {
        return Ok(None);
    }
    let entry = bridge.call("check_placement", json!({
        "surface":surface,"mode":"instant","entities":[extension.to_spec()]
    }))?;
    if entry["preflight"]["ok"] != 1 && entry["preflight"]["clearable"] != 1 {
        return Ok(None);
    }
    Ok(Some(LaneSource {
        district_id: target.district_id.clone(), lane: target.lane, spare: feed.rate,
        start, direction: E, bound_x1: None,
    }))
}

fn empty_receiving_tail(ctx: &LogisticsContext, route: &SupplyRec) -> Result<Option<usize>> {
    let bridge = ctx.bridge();
    let surface = ctx.surface();
    let exists = |batch: &[Entity]| -> Result<bool> {
        taskctl::checkpoint()?;
        let specs: Vec<_> = batch.iter().map(Entity::to_spec).collect();
        let reply = bridge.call("check_placement", json!({"surface":surface,"mode":"instant","entities":specs}))?;
        Ok(reply["preflight"]["exists"] == json!(batch.len()))
    };
    let mut first = route.entities.len();
    for batch in route.entities.rchunks(192) {
        let end = first;
        let mut lo = end - batch.len();
        if exists(batch)? {
            first = lo;
            continue;
        }
        // Search for the last missing tile. Never land on the disconnected
        // portion of the original supply, even if some earlier pieces survive.
        let mut hi = end;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if exists(&route.entities[mid..end])? { hi = mid; } else { lo = mid + 1; }
        }
        first = hi;
        break;
    }
    let tail = &route.entities[first..];
    if tail.len() < 3 { return Ok(None); }
    for batch in tail.chunks(96) {
        let positions: Vec<_> = batch.iter().map(Entity::center).collect();
        let sampled = bridge.call("belt_saturation", json!({"surface":surface,
            "lanes":[{"id":"existing","positions":positions}]}))?;
        let [row] = lua_list(&sampled) else { return Ok(None); };
        if row["sampled"] != json!(positions.len())
            || row["items"].as_object().is_some_and(|items| !items.is_empty())
        {
            return Ok(None);
        }
    }
    Ok(Some(first))
}

/// Straight belt segments accept a same-item belt from either side.
fn inlets(entities: &[Entity], source: Tile) -> Vec<(Tile, i64, &Entity)> {
    let mut points = Vec::new();
    for pair in entities.windows(3) {
        let [left, middle, right] = pair else { continue; };
        let d = middle.d;
        if pair.iter().all(|e| is_belt(&e.name) && e.d == d)
            && add1(left.tile(), d) == middle.tile() && add1(middle.tile(), d) == right.tile()
        {
            let sides = if matches!(d, E | W) { [N, S] } else { [E, W] };
            for side in sides {
                points.push((add1(middle.tile(), side), opposite(side), middle));
            }
        }
    }
    points.sort_by_key(|(t, _, _)| t.0.abs_diff(source.0) + t.1.abs_diff(source.1));
    points
}

fn attach(
    supplier: &Supplier, id: &str, legacy: &SupplyRec, first_intact: usize,
    sources: Vec<LaneSource>, journal: &StepJournal,
) -> Result<Option<Json>> {
    let owner = &supplier.c;
    let bridge = owner.bridge();
    let surface = owner.surface();
    let data = owner.data();
    let Some(bus) = owner.bus_state(None) else { return Ok(None); };
    let belt = bus.belt_now();
    let zones = owner.zones()?.1;
    let humans = owner.with_snap(|s| s.asset_ledger().player_tile_set()).unwrap_or_default();
    let margin = owner.s_margin();
    let mut last_failure = None;
    let mut routed_sources = 0usize;
    for source in sources.into_iter().filter(|source| {
        !legacy.id.starts_with(&format!("xlane:{}:{}>", source.district_id, source.lane))
    }) {
        if routed_sources >= 3 {
            break;
        }
        taskctl::checkpoint()?;
        let local = source.district_id == owner.active_district_id();
        if !local {
            let measured = lane_measure::measure(&owner.with_district(&source.district_id))?;
            if !measured.get(&source.lane).and_then(|l| l.spare).is_some_and(|r| r > 1e-6) {
                continue;
            }
        }
        let (x, y) = source.start;
        let observed = bridge.call("belt_saturation", json!({"surface":surface,
            "lanes":[{"id":"source","positions":[[x as f64 - 0.5,y as f64 + 0.5]]}]}))?;
        if !lua_list(&observed).first().is_some_and(|row| {
            row["sampled"] == 1 && row["items"].as_object().is_some_and(|items| items.len() == 1)
                && row["items"][legacy.items[0].as_str()].as_u64().unwrap_or(0) > 0
        }) {
            continue;
        }
        if source.bound_x1.is_some_and(|edge| edge > x && edge.abs_diff(x) > 8192) {
            continue;
        }
        routed_sources += 1;
        let start = super::lane_link::source_route_start(owner, &source, &belt, "instant")?;
        let access = if local { owner.district_port_access(start, None) } else { None };
        let prefix: Vec<_> = (source.start.0..start.0)
            .map(|x| make(&data, &belt, x, start.1, E)).collect::<Result<_>>()?;
        let mut avoid: FxSet<_> = prefix.iter().map(Entity::tile).collect();
        avoid.extend(legacy.entities[..first_intact].iter().flat_map(Entity::tiles));
        let candidates = inlets(&legacy.entities[first_intact..], start);
        let mut tried: Vec<Tile> = Vec::new();
        let mut inlet_checks = 0;
        for (intake, direction, receiving) in candidates {
            if tried.len() == MAX_ROUTE_ATTEMPTS || inlet_checks == MAX_INLET_CHECKS {
                break;
            }
            if avoid.contains(&intake) || tried.iter().any(|point| {
                point.0.abs_diff(intake.0) + point.1.abs_diff(intake.1) < INLET_SPACING
            }) {
                continue;
            }
            taskctl::checkpoint()?;
            let inlet = make(&data, &belt, intake.0, intake.1, direction)?;
            inlet_checks += 1;
            let initial = bridge.call("check_placement", json!({"surface":surface,"mode":"instant",
                "entities":[receiving.to_spec(),inlet.to_spec()]}))?;
            let counts = &initial["preflight"];
            if counts["exists"] != 1 || counts["ok"].as_u64().unwrap_or(0) + counts["clearable"].as_u64().unwrap_or(0) != 1 {
                continue;
            }
            tried.push(intake);
            let path = match supplier.route_smart_with_access(
                &belt, start, source.direction, intake, direction, &[], &avoid, None, true, access.as_ref(),
            ) {
                Ok(path) => path,
                Err(e) if is_supply_err(&e) => {
                    last_failure = Some(json!({"connected":false,"from":source.district_id,
                        "intake":intake,"reason":e.to_string()}));
                    continue;
                }
                Err(e) => return Err(e),
            };
            let entities: Vec<_> = prefix.iter().cloned().chain(path).collect();
            let bad_tiles: Vec<Tile> = entities
                .iter()
                .flat_map(Entity::tiles)
                .filter(|&tile| {
                    is_tile_in_boxes(tile, &zones) || super::lane_link::near_human(tile, &humans, margin)
                })
                .collect();
            if !entities.last().is_some_and(|e| e.tile() == intake && e.d == direction) || !bad_tiles.is_empty() {
                avoid.extend(bad_tiles);
                last_failure = Some(json!({"connected":false,"from":source.district_id,
                    "intake":intake,"reason":"科研补给线经过受保护区域或终点朝向不匹配"}));
                continue;
            }
            let specs: Vec<_> = entities.iter().map(Entity::to_spec).collect();
            let request = json!({"surface":surface,"mode":"instant","label":id,"atomic":true,"entities":specs});
            let pre = bridge.call("check_placement", request.clone())?;
            let conflicts = pre.list_of("conflicts");
            if pre["preflight"]["conflict"] != 0 || !conflicts.is_empty() {
                avoid.extend(conflict_tiles(conflicts));
                last_failure = Some(json!({"connected":false,"from":source.district_id,"intake":intake,
                    "reason":"科研补给线预检冲突","conflicts":&conflicts[..conflicts.len().min(3)]}));
                continue;
            }
            let witness = bridge.call("check_placement", json!({"surface":surface,"mode":"instant",
                "entities":[receiving.to_spec()]}))?;
            if witness["preflight"]["exists"] != 1 {
                last_failure = Some(json!({"connected":false,"from":source.district_id,
                    "intake":intake,"reason":"原接收带在施工前发生变动，改试下一汇入口"}));
                continue;
            }
            let branch = Branch { original: legacy.id.clone(), source: source.district_id.clone(),
                intake, direction, entities };
            journal.begin(&Intent { plan: id.into(), step: "branch".into(), surface: surface.clone(),
                mode: "instant".into(), payload: Some(serde_json::to_value(&branch)?) })?;
            let accepted = bridge.call("build", request)?;
            if accepted["accepted"] == false {
                journal.clear_after_reconciliation()?;
                return Ok(Some(json!({"connected":false,"reason":accepted["reason"]})));
            }
            let job = accepted["job"].as_i64()
                .filter(|_| accepted["accepted"] == true)
                .ok_or_else(|| Error::Command("科研补给线未确认施工任务，保留施工记录".into()))?;
            return finish(supplier, id, legacy, branch, job, journal).map(Some);
        }
    }
    Ok(last_failure)
}

fn conflict_tiles(conflicts: &[Json]) -> impl Iterator<Item = Tile> + '_ {
    conflicts.iter().filter_map(|entry| {
        let x = entry["x"].as_f64()?;
        let y = entry["y"].as_f64()?;
        Some((x.floor() as i64, y.floor() as i64))
    })
}

fn recover(
    supplier: &Supplier, id: &str, legacy: &SupplyRec, intent: Intent, journal: &StepJournal,
) -> Result<Option<Json>> {
    let owner = &supplier.c;
    let branch: Branch = serde_json::from_value(intent.payload.unwrap_or(Json::Null))?;
    if intent.mode != "instant" || intent.plan != id || intent.surface != owner.surface() || branch.original != legacy.id {
        return Ok(Some(json!({"connected":false,"needs_reconciliation":true})));
    }
    let jobs = owner.bridge().call("job_status", json!({}))?;
    let matching: Vec<_> = lua_list(&jobs).iter().filter(|j| j["label"] == id).collect();
    match matching.as_slice() {
        [] => recover_expired(supplier, id, legacy, branch, None, journal).map(Some),
        [job] => {
            let job = job["id"].as_i64().ok_or_else(|| Error::Command("科研补给线原施工记录缺少任务号".into()))?;
            finish(supplier, id, legacy, branch, job, journal).map(Some)
        }
        _ => Ok(Some(json!({"connected":false,"needs_reconciliation":true,"reason":"科研补给线原施工记录需核对"}))),
    }
}

fn finish(
    supplier: &Supplier, id: &str, legacy: &SupplyRec, branch: Branch, job: i64, journal: &StepJournal,
) -> Result<Json> {
    let owner = &supplier.c;
    taskctl::record(job);
    let actual = owner.wait_job(job, 30.0)?;
    if actual["state"] == "gone" {
        return recover_expired(supplier, id, legacy, branch, Some(job), journal);
    }
    if actual["label"] != id || actual["total"] != json!(branch.entities.len()) {
        return Ok(json!({"connected":false,"needs_reconciliation":true,"job":job}));
    }
    match actual["state"].as_str() {
        Some("queued" | "running" | "blocked") => {
            return Ok(json!({"connected":false,"in_progress":{"job":job,"state":actual["state"]}}));
        }
        Some("done") => {}
        _ => return Ok(json!({"connected":false,"needs_reconciliation":true,"job":job,"state":actual["state"]})),
    }
    commit_branch(supplier, id, legacy, branch, Some(job), journal)
}

fn recover_expired(
    supplier: &Supplier, id: &str, legacy: &SupplyRec, branch: Branch, job: Option<i64>, journal: &StepJournal,
) -> Result<Json> {
    let specs: Vec<_> = branch.entities.iter().map(Entity::to_spec).collect();
    if !super::repair::owned_layout_exists(&supplier.c, &specs)? {
        journal.clear_after_reconciliation()?;
        return Ok(json!({"connected":false,"retryable":true,"job":job,"reason":"科研补给线原施工已过期且现场未建齐"}));
    }
    let mut result = commit_branch(supplier, id, legacy, branch, job, journal)?;
    result["recovered"] = json!(true);
    Ok(result)
}

fn commit_branch(
    supplier: &Supplier, id: &str, legacy: &SupplyRec, branch: Branch, job: Option<i64>, journal: &StepJournal,
) -> Result<Json> {
    let record = SupplyRec { id: id.into(), items: legacy.items.clone(), target: branch.intake,
        d: branch.direction, entities: branch.entities, job, mines: vec![], feeds: IndexMap::new(), fluid: None };
    let mut records = json!(supplier.recs);
    records[id] = serde_json::to_value(&record)?;
    let corridor = format!("cor:belt:{id}");
    supplier.c.commit_logistics_artifacts(CommitArgs {
        description: id.into(), corridor_id: Some(corridor.clone()), corridor_kind: Some("belt_trunk".into()),
        connector_id: corridor, corridor_entities: record.entities.clone(), built_entities: record.entities.clone(),
        module_id: id.into(), district_data_updates: IndexMap::from([(supplier.store_key(), records)]),
        ..Default::default()
    })?;
    journal.clear_after_reconciliation()?;
    Ok(json!({"connected":true,"from":branch.source,"intake":record.target,"job":job,"entities":record.entities.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feeder_only_enters_a_straight_existing_belt_from_the_side() {
        let belt = |x, y, d| Entity::new("fast-transport-belt", x, y, 1, 1, d);
        let route = [belt(4, 8, E), belt(5, 8, E), belt(6, 8, E),
            belt(7, 8, S), belt(7, 9, S), belt(10, 10, S)];
        let actual: Vec<_> = inlets(&route, (6, 11)).into_iter()
            .map(|(tile, inbound, receiving)| (tile, inbound, receiving.tile())).collect();
        assert_eq!(actual, [((5, 9), N, (5, 8)), ((5, 7), S, (5, 8))]);
    }

    #[test]
    fn preflight_marks_the_failed_landing_tile_for_follow_up_inlets() {
        let failed = [json!({"x":307.5,"y":-405.5,"reason":"cliff","at":{"x":306,"y":-405.5}})];
        assert_eq!(conflict_tiles(&failed).collect::<Vec<_>>(), [(307, -406)]);
    }

    #[test]
    fn inlets_ignore_undergrounds_and_rank_sides_closest_to_source() {
        let belt = |x, y, d| Entity::new("fast-transport-belt", x, y, 1, 1, d);
        let mut ug = Entity::new("fast-underground-belt", 5, 8, 1, 1, E);
        ug.ug = Some("input".into());
        let route = [
            belt(4, 8, E),
            ug,
            belt(6, 8, E),
            belt(7, 8, E),
            belt(8, 8, E),
            belt(9, 8, E),
        ];
        let actual: Vec<_> = inlets(&route, (8, 5))
            .into_iter()
            .map(|(tile, inbound, receiving)| (tile, inbound, receiving.tile()))
            .collect();
        // (6,8),(7,8),(8,8) 和 (7,8),(8,8),(9,8) 才是合法连续直带段；北侧 (y=7) 离 (8,5) 最近
        assert_eq!(actual.first().copied(), Some(((8, 7), S, (8, 8))));
        assert!(actual.iter().all(|(_, _, r)| *r != (5, 8)));
    }
}
