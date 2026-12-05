//! Cross-district lane linking, with no new tunnels through fixed boundaries.
use super::{
    journal::{Intent, StepJournal},
    lane_selection::{LaneSource, StarvedLane},
};
use crate::core::{taskctl, Error, Json, JsonExt, Result, Tile};
use crate::geometry::{
    bus_layout::BusManager,
    routers::belt_router::FxSet,
    templates::base::{is_belt, is_ug, make, Entity, E},
};
use crate::logistics::{
    base::CommitArgs,
    mining::{is_supply_err, Supplier, SupplyRec},
    LogisticsContext,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

fn failed(goal: Tile, reason: impl Into<String>) -> Json {
    json!({"connected":false,"west_port":goal,"reason":reason.into()})
}

fn unresolved(goal: Tile, reason: impl Into<String>) -> Json {
    let mut result = failed(goal, reason);
    result["needs_reconciliation"] = json!(true);
    result
}

pub(super) fn near_human(tile: Tile, humans: &std::collections::HashSet<Tile>, margin: i64) -> bool {
    let m = margin.max(0);
    let span = m.saturating_mul(2).saturating_add(1) as u64;
    if span.saturating_mul(span) < humans.len() as u64 {
        (tile.0.saturating_sub(m)..=tile.0.saturating_add(m)).any(|x| {
            (tile.1.saturating_sub(m)..=tile.1.saturating_add(m)).any(|y| humans.contains(&(x, y)))
        })
    } else {
        humans.iter().any(|h| reaches_margin(tile, *h, m))
    }
}

fn reaches_margin(tile: Tile, human: Tile, margin: i64) -> bool {
    tile.0.abs_diff(human.0) <= margin.max(0) as u64
        && tile.1.abs_diff(human.1) <= margin.max(0) as u64
}

pub(super) fn source_route_start(
    owner: &LogisticsContext,
    source: &LaneSource,
    belt: &str,
    mode: &str,
) -> Result<Tile> {
    let (x, y) = source.start;
    let Some(boundary) = source.bound_x1.filter(|&boundary| x < boundary) else {
        return Ok(source.start);
    };
    let probe = make(&owner.data(), belt, boundary, y, source.direction)?;
    let result = owner.bridge().call("check_placement", json!({
        "surface":owner.surface(), "mode":mode, "entities":[probe.to_spec()]
    }))?;
    let stat = &result["preflight"];
    if stat["ok"] == 1 || stat["clearable"] == 1 {
        return Ok((boundary, y));
    }
    // Start within the planned extension so the router can turn or bridge
    // across the occupied boundary.
    Ok((boundary - 1, y))
}

#[derive(Serialize, Deserialize)]
struct PendingLane {
    port: String,
    item: String,
    goal: Tile,
    entities: Vec<Entity>,
}

fn finish(
    sup: &mut Supplier,
    target: &StarvedLane,
    goal: Tile,
    sid: &str,
    path: Vec<Entity>,
    job: i64,
    missing: Json,
    journal: &StepJournal,
) -> Result<Json> {
    let mut bom = BTreeMap::new();
    for e in &path {
        *bom.entry(&e.name).or_insert(0) += 1;
    }
    sup.recs.insert(
        sid.into(),
        SupplyRec {
            id: sid.into(),
            items: vec![target.item.clone()],
            target: goal,
            d: E,
            entities: path.clone(),
            job: Some(job),
            mines: vec![],
            feeds: IndexMap::new(),
            fluid: None,
        },
    );
    let c = format!("cor:belt:{sid}");
    let mut updates = IndexMap::new();
    updates.insert(sup.store_key(), serde_json::to_value(&sup.recs)?);
    let committed = sup.c.commit_logistics_artifacts(CommitArgs {
        description: format!("lane_head:{sid}"),
        corridor_id: Some(c.clone()),
        corridor_kind: Some("belt_trunk".into()),
        corridor_entities: path.clone(),
        port_kind: Some("belt".into()),
        port_resources: vec![target.item.clone()],
        port_target: Some(goal),
        connector_id: c,
        built_entities: path.clone(),
        module_id: sid.into(),
        district_data_updates: updates,
        ..Default::default()
    })?;
    if !committed
        .list_of("connected_ports")
        .iter()
        .any(|x| x == &target.port_id)
    {
        return Ok(unresolved(goal, "施工已下发但账本西端口未能核对"));
    }
    journal.clear_after_reconciliation()?;
    Ok(
        json!({"connected":true,"west_port":goal,"entities":path.len(),"job":job,"bom":bom,"missing":missing}),
    )
}

/// The caller must hold the surface mutation guard from lane candidate lookup
/// through this operation. A timed-out or uncertain game write leaves an
/// intent that blocks blind replay.
pub fn link_locked(
    ctx: &LogisticsContext,
    target: &StarvedLane,
    src: &LaneSource,
    mode: &str,
    reserve_lanes: i64,
) -> Result<Json> {
    if let Some(pending) = resume_target(ctx,target,mode)? {
        return Ok(pending);
    }
    let owner = ctx.with_district(&target.district_id);
    let surface = owner.surface();
    let store = owner
        .store
        .as_ref()
        .ok_or_else(|| Error::Command("跨区接带需要世界账本".into()))?;
    let Some(bus) = owner.bus_state(None) else {
        return Err(Error::Command("接收领地没有总线".into()));
    };
    let Some(lane) = bus
        .lanes
        .iter()
        .find(|l| l.index == target.lane && l.item == target.item)
    else {
        return Ok(failed(target.goal, format!("找不到车道 {}", target.lane)));
    };
    let goal = (lane.fc - 1, bus.geom().lane_row(lane.index));
    let sid = format!(
        "xlane:{}:{}>{}:{}",
        src.district_id, src.lane, target.district_id, target.lane
    );
    let mut sup = Supplier::new(owner.clone())?;
    if let Some(record) = sup.recs.get(&sid) {
        let Some(job) = record.job else {
            return Ok(unresolved(goal, "已有接带记录但缺少任务号；未重复下发"));
        };
        let state = owner.bridge().call("job_status", json!({"id":job}))?;
        if state["label"] == sid && state["state"] == "done" {
            return Ok(json!({"connected":true,"skipped":"已接过","west_port":goal}));
        }
        return Ok(unresolved(
            goal,
            format!("已有接带任务 {job} 未核实完工；未重复下发"),
        ));
    }
    let path = store.path_for(Some(&surface));
    let old = StepJournal::new(&path, &sid, "lane");
    if let Some(intent) = old.pending()? {
        return recover(&owner,&mut sup,target,goal,mode,&old,intent);
    }
    let journal = target_journal(&path, target);
    let data = owner.data();
    let belt = bus.belt_now();
    let head_tile = (lane.fc, goal.1);
    let layout = BusManager::new(bus.clone(), data.clone()).full_layout()?;
    let Some(head) = layout
        .entities
        .into_iter()
        .find(|e| e.tile() == head_tile && (is_belt(&e.name) || is_ug(&e.name)))
    else {
        return Ok(failed(goal, "总线布局缺少车道头传送带"));
    };
    if src.bound_x1.is_some_and(|edge| edge > src.start.0 && edge.abs_diff(src.start.0) > 8192) {
        return Ok(failed(goal, "源车道直铺段无效"));
    }
    let start = source_route_start(&owner, src, &belt, mode)?;
    let prefix: Vec<_> = (src.start.0..start.0)
        .map(|x| make(&data, &belt, x, start.1, E))
        .collect::<Result<_>>()?;
    let mut avoid: FxSet<_> = (0..bus.rows() + reserve_lanes.max(4))
        .filter(|&i| i != lane.index)
        .map(|i| (bus.x0 - 1, bus.geom().lane_row(i)))
        .collect();
    avoid.extend(prefix.iter().flat_map(|e| e.tiles()));
    avoid.remove(&start);
    avoid.remove(&goal);
    let mut reason = "路径被围死".to_owned();
    for _ in 0..3 {
        let route = match sup.route_smart(&belt, start, src.direction, goal, E, &[], &avoid, None, true) {
            Ok(path) => path,
            Err(e) if is_supply_err(&e) => return Ok(failed(goal, e.to_string())),
            Err(e) => return Err(e),
        };
        let path: Vec<_> = prefix
            .iter()
            .cloned()
            .chain(route)
            .chain(std::iter::once(head.clone()))
            .collect();
        let (_, no_ai) = owner.zones()?;
        let margin = owner.s_margin();
        let humans = store.with_snapshot(Some(&surface), |s| s.asset_ledger().player_tile_set())?;
        if path.iter().flat_map(|e| e.tiles()).any(|(x, y)| {
            let fx = x as f64 + 0.5;
            let fy = y as f64 + 0.5;
            near_human((x, y), &humans, margin)
                || no_ai
                    .iter()
                    .any(|z| z.0 <= fx && fx <= z.2 && z.1 <= fy && fy <= z.3)
        }) {
            return Ok(failed(goal, "接带会进入玩家建筑边距或 [NO_AI] 禁建区"));
        }
        let specs = owner.to_specs(&path);
        let bridge = owner.bridge();
        let pre = bridge.call(
            "check_placement",
            json!({"entities":specs,"mode":mode,"surface":surface}),
        )?;
        if pre.list_of("conflicts").is_empty()
            && pre["preflight"]["conflict"].as_i64().unwrap_or(0) == 0
        {
            journal.begin(&Intent {
                plan: sid.clone(),
                step: "lane".into(),
                surface: surface.clone(),
                mode: mode.into(),
                payload: Some(serde_json::to_value(PendingLane {
                    port: target.port_id.clone(),
                    item: target.item.clone(),
                    goal,
                    entities: path.clone(),
                })?),
            })?;
            let sub = bridge.call(
                "build",
                json!({"entities":specs,"mode":mode,"label":sid,"atomic":true,"surface":surface}),
            )?;
            if sub["accepted"] == false {
                journal.clear_after_reconciliation()?;
                return Ok(failed(goal, format!("游戏拒绝施工：{}", sub["reason"])));
            }
            if sub["accepted"] != true {
                return Ok(unresolved(
                    goal,
                    format!("游戏未确认施工：{}", sub["reason"]),
                ));
            }
            let job = sub["job"]
                .as_i64()
                .ok_or_else(|| Error::Command("接带已受理但没有任务号".into()))?;
            taskctl::record(job);
            let status = job_state(&owner,job,mode)?;
            if let Some(outstanding) = waiting(goal,&sid,path.len(),job,&status) {
                return Ok(outstanding);
            }
            return finish(
                &mut sup,
                target,
                goal,
                &sid,
                path,
                job,
                sub["missing"].clone(),
                &journal,
            );
        }
        let conflicts = pre.list_of("conflicts");
        for c in conflicts {
            if let (Some(x), Some(y)) = (c["x"].as_f64(), c["y"].as_f64()) {
                avoid.insert((x.floor() as i64, y.floor() as i64));
            }
        }
        reason = format!("预检冲突 {} 处", conflicts.len());
    }
    Ok(failed(goal, reason))
}

fn target_journal(path: &std::path::Path, target: &StarvedLane) -> StepJournal {
    StepJournal::new(path,&format!("lane:{}:{}",target.district_id,target.lane),"target")
}

pub(super) fn resume_target(ctx: &LogisticsContext,target: &StarvedLane,mode: &str)->Result<Option<Json>> {
    let owner = ctx.with_district(&target.district_id);
    let surface = owner.surface();
    let path = super::district::store(&owner)?.path_for(Some(&surface));
    let journal = target_journal(&path,target);
    let Some(intent) = journal.pending()? else { return Ok(None); };
    let Some(bus) = owner.bus_state(None) else { return Ok(Some(unresolved(target.goal,"接收领地没有总线"))); };
    let Some(lane) = bus.lanes.iter().find(|lane| lane.index == target.lane && lane.item == target.item) else {
        return Ok(Some(unresolved(target.goal,"待接车道已经发生变化")));
    };
    let goal = (lane.fc-1,bus.geom().lane_row(lane.index));
    let mut supplier = Supplier::new(owner.clone())?;
    recover(&owner,&mut supplier,target,goal,mode,&journal,intent).map(Some)
}

pub(super) fn head(ctx:&LogisticsContext,plan:&crate::world::Plan,step:&crate::world::PlanStep,mode:&str)->Result<Json> {
    let args = json!(step.params);
    let item = args["item"].as_str().ok_or_else(|| Error::Value("车道头缺少物品".into()))?;
    let surface=ctx.surface();
    let store=super::district::store(ctx)?;
    let target=store.with_snapshot(Some(&surface),|snap| {
        super::lane_selection::starved_lanes(snap,Some(item),Some(&plan.district_id)).into_iter()
            .find(|t| args["lane"]==t.lane && args["port"]==t.port_id)
    })?;
    let Some(target)=target else {
        let already=store.with_snapshot(Some(&surface),|snap| {
            snap.spatial.districts.get(&plan.district_id).is_some_and(|district| {
                district.ports.iter().any(|p|args["port"]==p.port_id && p.connected_by.is_some())
            })
        })?;
        return Ok(json!({"connected":already,"reason":"目标车道已经接入或不再需要车道头供料"}));
    };
    let source=args["source"].as_str().and_then(|id|plan.step(id))
        .filter(|s|s.status=="done").ok_or_else(|| Error::Command("冶炼步骤还没完工".into()))?;
    let port=source.params.get("_ports").and_then(Json::as_array).into_iter().flatten()
        .find(|p|p["items"][0]==item && p["port"]=="out")
        .ok_or_else(|| Error::Command("冶炼产物出口还没定位".into()))?;
    let intake=LaneSource{district_id:plan.district_id.clone(),lane:-1,spare:source.rate,
        start:serde_json::from_value(port["at"].clone())?,direction:port["d"].as_i64().unwrap_or(E),bound_x1:None};
    link_locked(ctx,&target,&intake,mode,4)
}

fn recover(
    owner:&LogisticsContext,sup:&mut Supplier,target:&StarvedLane,goal:Tile,mode:&str,journal:&StepJournal,intent:Intent,
)->Result<Json> {
    let Some(payload) = intent.payload else {
        return Ok(unresolved(goal,"原接带意图没有布局；未重复下发"));
    };
    let rec: PendingLane = serde_json::from_value(payload)?;
    if intent.mode != mode || intent.surface != owner.surface() || !intent.plan.starts_with("xlane:")
        || rec.port != target.port_id || rec.item != target.item || rec.goal != goal
    {
        return Ok(unresolved(goal,"接带目标或施工模式已改变；未重复下发"));
    }
    let jobs = owner.bridge().call("job_status",json!({}))?;
    let matching:Vec<_> = crate::core::utils::lua_list(&jobs).iter()
        .filter(|j| j["label"] == intent.plan && j["mode"] == mode).collect();
    let [job] = matching.as_slice() else {
        return Ok(unresolved(goal,"未找到唯一的原接带任务；未重复下发"));
    };
    let Some(id) = job["id"].as_i64() else {
        return Ok(unresolved(goal,"原接带任务没有任务号"));
    };
    let status = job_state(owner,id,mode)?;
    if let Some(outstanding) = waiting(goal,&intent.plan,rec.entities.len(),id,&status) {
        return Ok(outstanding);
    }
    let mut result = finish(sup,target,goal,&intent.plan,rec.entities,id,Json::Null,journal)?;
    if result["connected"] == true { result["recovered"] = json!(true); }
    Ok(result)
}

fn job_state(owner:&LogisticsContext,job:i64,mode:&str)->Result<Json> {
    if mode != "character" {
        return owner.wait_job(job,30.0);
    }
    let status = owner.job_status(job)?;
    if status["state"] == "blocked" {
        super::character::resume(owner,status,600.0,false)
    } else {
        Ok(status)
    }
}

fn waiting(goal:Tile,label:&str,count:usize,job:i64,status:&Json)->Option<Json> {
    if status["label"] != label || status["total"].as_u64() != Some(count as u64) {
        return Some(unresolved(goal,format!("接带任务 {job} 与原布局不一致")));
    }
    match status["state"].as_str() {
        Some("done") => None,
        Some("queued" | "running" | "blocked") => Some(json!({"connected":false,"west_port":goal,
            "in_progress":{"job":job,"state":status["state"]},"missing":status["missing"]})),
        _ => Some(unresolved(goal,format!("接带任务 {job} 未核实完工：{}",status["state"]))),
    }
}
