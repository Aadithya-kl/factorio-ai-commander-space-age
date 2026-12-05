use super::{character::read_point, district, planning};
use crate::core::{Error, Json, JsonExt, Result, Tile};
use crate::geometry::templates::{
    base::{add, make, opposite, Entity, Layout, Port, E, N, S, W},
    fluids::{fluid_role, PIPE},
};
use crate::geometry::bus_layout::BusManager;
use crate::geometry::upgrade_math::{power_capacity_w, POWER_HEADROOM};
use crate::logistics::{base::is_tile_in_boxes, fluid::FluidSupplier, mining::Supplier, LogisticsContext};
use crate::perception::scanner::{is_site_free_ch, Grid};
use crate::rules::surface_ctx::{canonical_planet, is_platform_surface};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const GUN: &str = "gun-turret";
const LASER: &str = "laser-turret";
const TESLA: &str = "tesla-turret";
const ROCKET: &str = "rocket-turret";
const RAILGUN: &str = "railgun-turret";
const ARTILLERY: &str = "artillery-turret";
const FLAMER: &str = "flamethrower-turret";
const FIREARM: &str = "firearm-magazine";
const OILS: [&str; 3] = ["light-oil", "heavy-oil", "crude-oil"];
const FLAMER_PIPE: &str = "defense-oil-pipe";
pub(crate) const NO_ENEMY_DEFENSE_MSG: &str = "本局没有敌人，不需要防御";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoEnemyStatus {
    pub reason: &'static str,
    pub detail: &'static str,
}

fn is_environmental_defense(surface: &str, spec: &Json) -> bool {
    matches!(spec["mode"].as_str(), Some("lightning" | "thermal" | "platform"))
        || matches!(canonical_planet(surface).as_str(), "fulgora" | "aquilo")
        || is_platform_surface(surface)
}

fn detect_no_enemy(
    planet: &str,
    no_enemies_mode: bool,
    enemy_bases: Option<&Json>,
    demolisher_count: usize,
) -> Option<NoEnemyStatus> {
    if no_enemies_mode {
        return Some(NoEnemyStatus {
            reason: "no_enemies_mode",
            detail: "地图已开启无敌人模式（no_enemies_mode=true）",
        });
    }
    let en = enemy_bases?;
    let base_count = en.list_of("bases").len();
    let peaceful = en["peaceful"] == true;
    let expansion_off = en["expansion"] == false;
    let zero_evolution = en["evolution"].as_f64().is_some_and(|e| e <= 1e-9);
    let pollution_off = en["pollution"] == false;
    let no_vulcanus_threat = planet != "vulcanus" || (base_count == 0 && demolisher_count == 0);
    if peaceful && no_vulcanus_threat {
        return Some(NoEnemyStatus {
            reason: "peaceful_mode",
            detail: "当前表面为和平模式（peaceful_mode=true），敌人不会主动进攻",
        });
    }
    if base_count == 0 && no_vulcanus_threat && expansion_off && (zero_evolution || pollution_off) {
        return Some(NoEnemyStatus {
            reason: "no_enemies_detected",
            detail: "当前表面敌方基地/单位为 0 且已关闭敌人扩张与进化/污染",
        });
    }
    None
}

pub(crate) fn enemies_absent(
    ctx: &LogisticsContext,
    surface: &str,
    center: Option<(f64, f64)>,
    radius: f64,
) -> Option<NoEnemyStatus> {
    let planet = canonical_planet(surface);
    if ctx.perception.enemies_disabled(surface) {
        return detect_no_enemy(&planet, true, None, 0);
    }
    let scan_center = center.unwrap_or_else(|| ctx.perception.agent_center(Some(surface), (0.0, 0.0)));
    let scan_radius = radius.max(600.0);
    let enemy_bases = ctx
        .bridge()
        .call(
            "enemy_bases",
            json!({"surface": surface, "center": scan_center, "radius": scan_radius}),
        )
        .ok();
    let demolisher_count = if planet == "vulcanus" {
        ctx.demolisher_boxes(Some(scan_center), scan_radius).len()
    } else {
        0
    };
    detect_no_enemy(&planet, false, enemy_bases.as_ref(), demolisher_count)
}

fn no_enemy_response(surface: &str, status: NoEnemyStatus) -> Json {
    json!({
        "ok": true,
        "surface": surface,
        "enemies_disabled": true,
        "reason": status.reason,
        "detail": status.detail,
        "skipped": NO_ENEMY_DEFENSE_MSG,
        "message": NO_ENEMY_DEFENSE_MSG
    })
}

pub(crate) fn run(ctx: &LogisticsContext, action: &str, spec: &Json, wait: bool) -> Result<Json> {
    ctx.perception.ensure_live()?;
    let surface = ctx.surface();
    let bridge = ctx.bridge();
    if action == "status" {
        let info = bridge.call("turret_status", json!({"min":spec["low"],"surface":surface}))?;
        return Ok(status(&info));
    }
    let environmental = is_environmental_defense(&surface, spec);
    if matches!(action, "plan" | "demolisher_killbox") && !environmental && spec["force"] != true {
        let center = if action == "demolisher_killbox" {
            spec["target_x"]
                .as_f64()
                .zip(spec["target_y"].as_f64())
        } else {
            None
        };
        let radius = spec["threat_radius"].as_f64().unwrap_or(400.0);
        if let Some(status) = enemies_absent(ctx, &surface, center, radius) {
            return Ok(no_enemy_response(&surface, status));
        }
    }
    let store = district::store(ctx)?;
    let _lock = store.lock_game_mutation(Some(&surface))?;
    ctx.perception.refresh_game_data()?;
    if matches!(action,"plan"|"demolisher_killbox") {
        let existing = store.plans(Some(&surface))?;
        let mut plan = planning::new_plan(ctx, "defense", 0.0, &existing);
        if action == "plan" {
            perimeter(ctx, spec, &mut plan)?;
        } else {
            let target = (spec["target_x"].as_f64().unwrap(),spec["target_y"].as_f64().unwrap());
            killbox(ctx, target, spec["tier"].as_str().unwrap(),spec["count"].as_i64(),&mut plan)?;
        }
        plan.research = ctx.tech().path_for_recipes(&plan.bom.keys().cloned().collect::<Vec<_>>());
        return planning::persist(ctx, plan);
    }
    let mode = spec["build_mode"].as_str().unwrap_or_else(|| ctx.perception.build_policy().0.as_str());
    let agents = bridge.call("agent_status",json!({}))?;
    let agent = crate::core::utils::lua_list(&agents).iter()
        .find(|a| a["role"] == "defender" && a["surface"] == surface && a["alive"] == true && a["active"] == true)
        .and_then(|a| a["id"].as_str()).map(str::to_owned).unwrap_or_else(|| ctx.settings().agent_id);
    if action == "repair" {
        let mut result = bridge.call("repair_defense", json!({"mode":mode,"all":spec["all_entities"],"agent":agent,"surface":surface}))?;
        if spec["all_entities"] == true {
            let active = ctx.active_district_id();
            let mut districts = store.with_snapshot(Some(&surface), |snapshot| {
                snapshot.spatial.districts.keys().cloned().collect::<Vec<_>>()
            })?;
            if !districts.contains(&active) { districts.push(active.clone()); }
            let inspection = super::repair::RecordedLayout::new(ctx, mode)?;
            let mut factories = Vec::new();
            for id in &districts {
                if let Some(bus) = ctx.bus_state(Some(id)) {
                    let mut bus = BusManager::new(bus, ctx.data());
                    let mut layout = bus.full_layout()?;
                    let gaps = inspection.reconcile_bus_gaps(id, &bus, &layout)?;
                    let crossings = inspection.restore_factory_crossings(id, &layout.entities, None)?;
                    let producers = inspection.restore_producers(id, &mut bus, None)?;
                    if producers.iter().any(|row| matches!(
                        row["state"].as_str(), Some("queued" | "running" | "blocked" | "needs_reconciliation")
                    )) {
                        let entry = json!({"district":id,"batches":[],"reconciled_bus_gaps":gaps,
                            "restored_wall_crossings":crossings,"restored_producers":producers});
                        if id == &active { result["restored_factory"] = entry.clone(); }
                        factories.push(entry);
                        continue;
                    }
                    if !producers.is_empty() {
                        layout = bus.full_layout()?;
                    }
                    // Rebuild the physical connections before installing circuit-controlled pieces.
                    layout.entities.sort_by_key(|e| e.meter.is_some() || e.quota.is_some()
                        || e.gate.is_some() || e.circuit.is_some() || e.circuit_limit.is_some());
                    let restored = inspection.inspect(&format!("rebuild-factory:{id}"), &layout.entities, true)?;
                    let entry = json!({"district":id,"batches":restored,"reconciled_bus_gaps":gaps,
                        "restored_wall_crossings":crossings,"restored_producers":producers});
                    if id == &active { result["restored_factory"] = entry.clone(); }
                    factories.push(entry);
                }
            }
            result["restored_districts"] = json!(factories);
            let lane_links = super::repair::lane_follow_up(
                "restore_lane_links",
                super::repair::restore_lane_links(ctx, mode, None),
            )?;
            if !lane_links.is_empty() { result["restored_lane_links"] = json!(lane_links); }
            let mut generators = Vec::new();
            for (label, layout) in super::repair::power_layouts(ctx)? {
                let restored = inspection.inspect(&format!("rebuild-generator:{label}"), &layout.entities, true)?;
                if !restored.is_empty() {
                    generators.push(json!({"layout":label,"batches":restored}));
                }
            }
            result["restored_power"] = json!(generators);
            let mut fluids = Vec::new();
            for id in &districts {
                for (label, entities) in super::repair::fluid_layouts(ctx, id)? {
                    let restored = inspection.inspect_fluid(&format!("rebuild-fluid:{label}"), &entities)?;
                    if !restored.is_empty() {
                        fluids.push(json!({"district":id,"layout":label,"batches":restored}));
                    }
                }
            }
            result["restored_fluids"] = json!(fluids);
        }
        return Ok(result);
    }
    let explicit = spec["item"].as_str();
    let round = explicit.unwrap_or_else(|| ammo(ctx));
    let mut request = json!({"mode":mode,"item":round,"min":spec["min_ammo"],"fill":spec["fill"],
        "agent":agent,"surface":surface,"upgrade_ammo":spec["upgrade_ammo"]});
    if explicit.is_none() {
        let mut by_turret = json!({GUN:{"item":round,"min":spec["min_ammo"],"fill":spec["fill"]}});
        for (name,item,min,fill) in [(ROCKET,"rocket",10,20),(RAILGUN,"railgun-ammo",5,10),(ARTILLERY,"artillery-shell",5,10)] {
            if ctx.tech().recipe_enabled(name) && ctx.data().recipes.contains_key(name) {
                by_turret[name] = json!({"item":item,"min":min,"fill":fill});
            }
        }
        request["items_by_turret"] = by_turret;
    }
    let mut out = bridge.call("rearm_turrets", request)?;
    if spec["rebuild"] == true {
        let mut jobs = Vec::new();
        let mut restored = 0;
        let mut conflicts = 0;
        let reserved = non_defense_ai_tiles(ctx)?;
        let banned = ctx.zones()?.1;
        for entry in store.plans(Some(&surface))?.values() {
            for step in entry.plan.steps.iter().filter(|s| s.kind == "defense" && s.status == "done") {
                let Some(entities) = step.params.get("entities") else { continue };
                let entities: Vec<Entity> = serde_json::from_value(entities.clone())?;
                let specs: Vec<_> = entities.iter()
                    .filter(|e| !e.tiles().any(|t| reserved.contains(&t) || is_tile_in_boxes(t, &banned)))
                    .map(Entity::to_spec).collect();
                if specs.is_empty() { continue; }
                let req = json!({"entities":specs,"mode":mode,"surface":surface,"label":format!("rebuild:{}:{}",entry.plan_id,step.id),"atomic":false,"agent":agent});
                let preflight = bridge.call("check_placement", req.clone())?;
                conflicts += preflight["preflight"]["conflict"].as_i64().unwrap_or(0);
                if preflight["preflight"]["ok"].as_i64().unwrap_or(0) == 0 { continue; }
                let sub = bridge.call("build", req)?;
                if let Some(id) = sub["job"].as_i64() {
                    jobs.push(id);
                    if wait || mode != "character" {
                        let mut status = ctx.wait_job(id,600.0)?;
                        if status["state"] == "blocked" {
                            status = super::character::resume(ctx,status,600.0,true)?;
                        }
                        restored += status["counts"]["placed"].as_i64().unwrap_or(0);
                        if status["state"] != "done" { out["ok"] = json!(false); }
                    }
                }
            }
        }
        out["rebuilt"] = json!(restored);
        out["rebuild_blocked"] = json!(conflicts);
        out["rebuild_jobs"] = json!(jobs);
    }
    if spec["repair"] == true {
        out["repair"] = bridge.call("repair_defense", json!({"mode":mode,"agent":agent,"surface":surface}))?;
    }
    Ok(out)
}

fn non_defense_ai_tiles(ctx: &LogisticsContext) -> Result<HashSet<Tile>> {
    district::store(ctx)?.with_snapshot(Some(&ctx.surface()), |snapshot| {
        let defense: HashSet<_> = snapshot.plans.values().flat_map(|record| {
            record.plan.steps.iter().filter(|step| step.kind == "defense")
                .map(|step| format!("{}:{}", record.plan_id, step.id))
        }).collect();
        snapshot.assets.assets.values().filter(|asset| {
            asset.owner == "ai" && !defense.contains(&asset.module_id)
                && !matches!(asset.name.as_str(), "stone-wall" | "gate")
        }).flat_map(|asset| asset.tiles()).collect()
    })
}

fn ammo(ctx: &LogisticsContext) -> &'static str {
    let data = ctx.data();
    let tech = ctx.tech();
    ["uranium-rounds-magazine","piercing-rounds-magazine",FIREARM].into_iter()
        .find(|item| data.recipes.contains_key(*item) && tech.recipe_enabled(item)).unwrap_or(FIREARM)
}

fn gun_ammo(ctx: &LogisticsContext, name: &str, n: i64, explosive: bool) -> Option<(String,i64)> {
    let (item,n) = match name {
        GUN => (ammo(ctx), n),
        ROCKET if explosive && ctx.tech().recipe_enabled("explosive-rocket") => ("explosive-rocket",20),
        ROCKET => ("rocket",20),
        RAILGUN => ("railgun-ammo",10),
        ARTILLERY => ("artillery-shell",10),
        _ => return None,
    };
    (n > 0).then(|| (item.into(),n))
}

fn perimeter(ctx: &LogisticsContext, spec: &Json, plan: &mut crate::world::Plan) -> Result<()> {
    let surf = ctx.surface();
    let planet = canonical_planet(&surf);
    let mode = spec["mode"].as_str().unwrap_or_else(|| match planet.as_str() {
        "fulgora" => "lightning",
        "aquilo" => "thermal",
        _ if is_platform_surface(&surf) => "platform",
        _ => "",
    });
    let bridge = ctx.bridge();
    let data = ctx.data();
    let tech = ctx.tech();
    let enabled = |name: &str| data.recipes.contains_key(name) && tech.recipe_enabled(name);
    let sites = bridge.call("ai_sites",json!({"surface":surf,"cell":32,
        "scope":if matches!(mode, "lightning"|"thermal"|"platform") { "all" } else { "polluters" }}))?;
    let mut sites = sites.list_of("cells").iter().map(|cell| {
        [cell["x0"].as_f64().unwrap().floor() as i64,cell["y0"].as_f64().unwrap().floor() as i64,
            cell["x1"].as_f64().unwrap().ceil() as i64,cell["y1"].as_f64().unwrap().ceil() as i64]
    }).collect::<Vec<_>>();
    let mut supply_tiles = HashSet::new();
    if planet == "nauvis" && mode.is_empty() {
        supply_tiles = non_defense_ai_tiles(ctx)?;
        // A resource site still needs a perimeter if its last extractor was
        // destroyed. Keep the recorded reconstruction footprint clear.
        let supply = Supplier::new(ctx.clone())?;
        for entity in supply.built_entities() {
            if entity.role == "drill" || entity.name == "pumpjack" {
                sites.push([entity.x, entity.y, entity.x + entity.w, entity.y + entity.h]);
            }
            supply_tiles.extend(entity.tiles());
        }
    }
    sites.sort_unstable();
    let mut merged: Vec<[i64;4]> = Vec::new();
    for mut a in sites {
        while let Some(i) = merged.iter().position(|b| a[0] <= b[2]+8 && a[2]+8 >= b[0] && a[1] <= b[3]+8 && a[3]+8 >= b[1]) {
            let b = merged.remove(i);
            a = [a[0].min(b[0]),a[1].min(b[1]),a[2].max(b[2]),a[3].max(b[3])];
        }
        merged.push(a);
    }
    let mut tmode = spec["turret"].as_str().unwrap_or(if planet == "gleba" { "gleba" } else { "gun" });
    if tmode == "auto" {
        let b = ctx.perception.power_budget(None);
        let spare = power_capacity_w(&b,&data,Some(&surf)) * POWER_HEADROOM - b["use_w"].as_f64().unwrap_or_default();
        tmode = if planet == "gleba" { "gleba" }
            else if planet == "vulcanus" && enabled(RAILGUN) { "railgun" }
            else if enabled(TESLA) && spare >= 10e6 { "tesla" }
            else if enabled(LASER) && spare >= 2e6 { "mixed" }
            else { "gun" };
    }
    plan.tiers.insert("turret".into(),tmode.into());
    let spacing = spec["spacing"].as_i64().unwrap_or(match tmode {
        "laser"|"rocket" => 16, "tesla"|"railgun" => 18, _ => 12,
    });
    let banned = ctx.zones()?.1;
    let mut powered_anchors = None;
    let mut occupied = HashSet::new();
    let r = spec["threat_radius"].as_f64().unwrap();
    let mut seen = Vec::new();
    if spec["dedupe"] == true {
        let status = bridge.call("turret_status",json!({"surface":surf}))?;
        seen.extend(status.list_of("turrets").iter().filter_map(read_point));
    }
    for [x0,y0,x1,y1] in merged {
        let center = ((x0+x1) as f64/2.0,(y0+y1) as f64/2.0);
        if planet == "vulcanus" || mode == "demolisher" {
            let danger = ctx.demolisher_boxes(Some(center),320.0);
            if danger.iter().any(|&(a,b,c,d)| a <= x1 as f64 && b <= y1 as f64 && c >= x0 as f64 && d >= y0 as f64) {
                plan.warnings.push(format!("场地 ({x0},{y0}) 进入毁灭者领地"));
                if mode == "demolisher" { return killbox(ctx,center,"auto",None,plan); }
            }
            continue;
        }
        let nest = if matches!(mode, "lightning"|"thermal"|"platform") {
            None
        } else {
            let enemy = bridge.call("enemy_bases",json!({"surface":surf,"center":center,"radius":r+(x1-x0).max(y1-y0) as f64/2.0}))?;
            let dist = |(x,y):(f64,f64)| (x0 as f64-x).max(x-x1 as f64).max(0.0).hypot((y0 as f64-y).max(y-y1 as f64).max(0.0));
            let nest = enemy.list_of("bases").iter().filter_map(read_point)
                .filter(|&p| dist(p) <= r).min_by(|&a,&b| dist(a).total_cmp(&dist(b)));
            let Some(point) = nest else { continue; };
            if dist(point) < ctx.settings().nest_clear as f64 {
                plan.warnings.push(format!("场地 ({x0},{y0}) 靠近虫巢，优先完成防线再恢复生产"));
            }
            Some(point)
        };
        let grid = ctx.scan_grid(x0-28,y0-28,x1+29,y1+29)?;
        let blocked = grid.blocked_tiles(ctx.s_margin(),None);
        let keepout = ctx.district_keepout_boxes(false);
        let free = |e: &Entity, occupied: &HashSet<Tile>| {
            e.tiles().all(|t| is_site_free_ch(grid.at(t)) && !blocked.contains(&t) && !occupied.contains(&t)
                && !supply_tiles.contains(&t)
                && !is_tile_in_boxes(t,&banned) && !keepout.iter().any(|&(a,b,c,d)| a<=t.0 && t.0<c && b<=t.1 && t.1<d))
        };
        let mut layout = Layout::default();
        let mut spots = ring([x0-6,y0-6,x1+6,y1+6],spacing);
        if mode == "lightning" || mode == "thermal" {
            let (name,spacing) = if mode == "thermal" { ("heating-tower",8) }
                else if enabled("lightning-collector") { ("lightning-collector",38) } else { ("lightning-rod",26) };
            spots.clear();
            for y in (y0..=y1).step_by(spacing) {
                for x in (x0..=x1).step_by(spacing) { spots.push(((x,y),N)); }
            }
            if spec["dedupe"] == true {
                let nearby = bridge.call("inspect_entities",json!({"surface":surf,"area":[[x0-5,y0-5],[x1+6,y1+6]],"names":[name],"ai_only":true}))?;
                seen.extend(nearby.list_of("entities").iter().filter_map(read_point));
            }
        }
        for (i,(spot,d)) in spots.into_iter().enumerate() {
            if let Some((nx,ny)) = nest {
                let (dx,dy) = crate::geometry::templates::base::dirv(d);
                if (nx-center.0)*dx as f64+(ny-center.1)*dy as f64 <= 0.0 { continue; }
            }
            let name = match mode {
                "lightning" if enabled("lightning-collector") => "lightning-collector",
                "lightning" => "lightning-rod",
                "thermal" => "heating-tower",
                _ => match tmode {
                    "laser" => LASER, "rocket" => ROCKET, "tesla" => TESLA, "railgun" => RAILGUN,
                    "mixed" if i % 2 == 1 => LASER,
                    "gleba" if i % 2 == 0 && enabled(TESLA) => TESLA,
                    "gleba" if enabled(ROCKET) => ROCKET,
                    _ => GUN,
                },
            };
            if seen.iter().any(|&(x,y)| (x-spot.0 as f64).hypot(y-spot.1 as f64) < spacing as f64*0.65) { continue; }
            for distance in [0,1,2,3,-1,-2] {
                let (x,y) = add(spot,d,distance);
                let mut e = make(&data,name,x,y,d)?;
                if !free(&e,&occupied) { continue; }
                let n = spec["ammo"].as_i64().unwrap();
                e.ammo = gun_ammo(ctx,name,if nest.is_some() { (n/2).max(10) } else { n },spec["allow_explosive"] == true);
                seen.push(e.center());
                occupied.extend(e.tiles());
                layout.add(e);
                break;
            }
        }
        if mode.is_empty() && spec["flamethrower"] == true && enabled(FLAMER) {
            if let Some((nx, ny)) = nest {
                let (dx, dy) = (nx - center.0, ny - center.1);
                let aspect = (x1 - x0).max(1) as f64 / (y1 - y0).max(1) as f64;
                let facing = if dx.abs() >= dy.abs() * aspect {
                    if dx >= 0.0 { E } else { W }
                } else if dy >= 0.0 { S } else { N };
                add_flamers(ctx, [x0,y0,x1,y1], facing, &free, &seen, &mut occupied, &mut layout)?;
            }
        }
        if spec["walls"] == true && planet != "gleba" && tmode != "gleba" && mode.is_empty() && !layout.entities.is_empty() {
            let layers = spec["wall_layers"].as_i64().unwrap();
            let mut gates = HashMap::new();
            if spec["gates"] == true && enabled("gate") {
                for direction in [N, E, S, W] {
                    let length = if matches!(direction, N | S) { x1 - x0 + 20 } else { y1 - y0 + 20 };
                    let gate_count = (length / 24).max(1);
                    for index in 0..gate_count {
                        let offset = (index as f64 + 0.5) * length as f64 / gate_count as f64;
                        let distance = crate::core::utils::py_round0(offset);
                        let mut row = Vec::new();
                        for layer in 0..layers {
                            let pad = 10 + layer;
                            for position in [distance, distance + 1] {
                                let (x,y,d) = match direction {
                                    N => (x0 - 10 + position, y0 - pad, E),
                                    E => (x1 + pad, y0 - 10 + position, N),
                                    S => (x0 - 10 + position, y1 + pad, E),
                                    _ => (x0 - pad, y0 - 10 + position, N),
                                };
                                row.push(make(&data, "gate", x, y, d)?);
                            }
                        }
                        if row.iter().all(|gate| free(gate, &occupied)) {
                            gates.extend(row.into_iter().map(|gate| (gate.tile(), gate.d)));
                        }
                    }
                }
            }
            for layer in 0..layers {
                let pad = 10+layer;
                for ((x,y),d) in ring([x0-pad,y0-pad,x1+pad,y1+pad],1) {
                    let e = if let Some(orientation) = gates.get(&(x, y)) {
                        make(&data, "gate", x, y, *orientation)?.role("defense-gate")
                    } else {
                        make(&data, "stone-wall", x, y, d)?
                    };
                    if free(&e,&occupied) {
                        occupied.extend(e.tiles());
                        layout.add(e);
                    }
                }
            }
        }
        if mode.is_empty() && !layout.entities.is_empty() {
            let mut extra = Vec::new();
            if spec["radar"] == true || (spec["radar"].is_null() && planet == "gleba") { extra.push(("radar", (x0-5,y0-5))); }
            if spec["artillery"] == true { extra.push((ARTILLERY,(x1+2,y0-6))); }
            for (name,(x,y)) in extra {
                let mut e = make(&data,name,x,y,N)?;
                if free(&e,&occupied) {
                    e.ammo = gun_ammo(ctx,name,0,false);
                    occupied.extend(e.tiles());
                    layout.add(e);
                }
            }
        }
        if layout.entities.is_empty() { continue; }
        wire(ctx,&grid,&mut layout,&mut occupied,&banned,&mut powered_anchors)?;
        let oil_ports = layout.ports.clone();
        planning::add_layout(ctx,plan,"defense",&format!("场地 ({x0},{y0}) 防线"),layout)?;
        let id = plan.steps.last().unwrap().id.clone();
        for port in oil_ports {
            let mut step = crate::world::PlanStep::new(
                &format!("{id}-{}", port.name), "fluid", "接入火焰炮塔油网");
            step.needs.push(id.clone());
            step.params.insert("for".into(), json!(id));
            step.params.insert("defense_oil".into(), serde_json::to_value(port)?);
            plan.steps.push(step);
        }
    }
    if plan.steps.is_empty() && plan.warnings.is_empty() {
        plan.warnings.push("当前没有需要布置防线的 AI 场地".into());
    }
    Ok(())
}

fn add_flamers(
    ctx: &LogisticsContext,
    [x0,y0,x1,y1]: [i64;4],
    direction: i64,
    free: &impl Fn(&Entity, &HashSet<Tile>) -> bool,
    seen: &[(f64, f64)],
    occupied: &mut HashSet<Tile>,
    layout: &mut Layout,
) -> Result<()> {
    let data = ctx.data();
    let (lo, hi, fixed, across) = match direction {
        N => (x0,x1,y0-3,true),
        S => (x0,x1,y1+2,true),
        E => (y0,y1,x1+2,false),
        _ => (y0,y1,x0-3,false),
    };
    let n = (1 + (hi-lo+15)/30).clamp(1,4);
    for i in 0..n {
        let center = lo + (hi-lo)*(2*i+1)/(2*n);
        for shift in [0,-1,1,-2,2,-3,3] {
            let axis = center + shift;
            let (x,y) = if across { (axis,fixed) } else { (fixed,axis) };
            let turret = make(&data, FLAMER, x,y,direction)?.role("defense-flamer");
            let (cx,cy) = turret.center();
            if !free(&turret,occupied) || seen.iter().any(|&(sx,sy)| (cx-sx).hypot(cy-sy)<3.0) {
                continue;
            }
            let offset = if matches!(direction,N|W) { 2 } else { 0 };
            let sockets = if across {
                [((x-1,y+offset),W),((x+turret.w,y+offset),E)]
            } else {
                [((x+offset,y-1),N),((x+offset,y+turret.h),S)]
            };
            let Some((pipe, out)) = sockets.into_iter().find(|&((px,py), out)| {
                let (tx,ty) = add((px,py),out,1);
                free(&Entity::new(PIPE,px,py,1,1,N),occupied)
                    && free(&Entity::new(PIPE,tx,ty,1,1,N),occupied)
            }) else { continue; };
            layout.ports.push(Port::new("in",&format!("oil-{}",layout.ports.len()+1),
                OILS.iter().map(|s| (*s).into()).collect(),pipe.0,pipe.1,opposite(out),3.0).external());
            occupied.extend(turret.tiles());
            occupied.extend([pipe,add(pipe,out,1)]);
            layout.add(turret);
            layout.place(&data,PIPE,pipe.0,pipe.1,N,FLAMER_PIPE)?;
            break;
        }
    }
    Ok(())
}

pub(super) fn connect_oil(
    ctx: &LogisticsContext, target: &crate::world::PlanStep, label: &str, port: &Json, mode: &str,
) -> Result<Json> {
    let port: Port = serde_json::from_value(port.clone())?;
    if mode == "ghost" {
        return Ok(json!({"ok":false,"reason":"火焰炮塔实体建完后才能接入油网"}));
    }
    let job = target.job.ok_or_else(|| Error::Command("火焰炮塔缺少施工记录".into()))?;
    let witness = ctx.bridge().call("fluid_segments",json!({"surface":ctx.surface(),"positions":[port.tile()]}))?;
    let row = &witness["rows"][0];
    if row["status"] != "ok" || row["name"] != PIPE || row["build_job"] != job
        || !row.list_of("connections").iter().any(|other| other["name"] == FLAMER && other["build_job"] == job)
    {
        return Ok(json!({"ok":false,"reason":"未找到已建炮塔的原有接油口"}));
    }
    let mut supply = Supplier::new(ctx.clone())?;
    let mut fluids = FluidSupplier::new(ctx.clone(), &mut supply);
    let pole = ctx.tech().best("pole", &ctx.data(), None);
    let mut entities: Vec<Entity> = serde_json::from_value(target.params["entities"].clone())?;
    let pipe = entities.iter().position(|e| e.tile() == port.tile() && e.role == FLAMER_PIPE)
        .ok_or_else(|| Error::Command("缺少炮塔进油口的布局记录".into()))?;
    for oil in OILS {
        if fluids.nets(oil).is_empty() { continue; }
        entities[pipe].role = fluid_role(oil);
        let result = fluids.supply(&format!("{label}:{oil}"),oil,port.outside(),
            port.rate,&[],mode,&pole,0.0,2,&entities,false)?;
        if result["ok"] == true { return Ok(result); }
    }
    Ok(json!({"ok":false,"reason":"炮塔附近没有可安全分接的轻油、重油或原油管网"}))
}

fn ring([x0,y0,x1,y1]: [i64;4], spacing: i64) -> Vec<(Tile,i64)> {
    let mut points = Vec::new();
    for (from,to,out) in [((x0,y0),(x1,y0),N),((x1,y0),(x1,y1),E),((x1,y1),(x0,y1),S),((x0,y1),(x0,y0),W)] {
        let count = ((((from.0-to.0).abs()+(from.1-to.1).abs()) as f64 / spacing as f64).round() as i64).max(1);
        points.extend((0..count).map(|i| ((from.0 + (to.0-from.0)*i/count,from.1 + (to.1-from.1)*i/count),out)));
    }
    points
}

fn killbox(ctx: &LogisticsContext, (x,y): (f64,f64), tier: &str, count: Option<i64>, plan: &mut crate::world::Plan) -> Result<()> {
    let data = ctx.data();
    let tech = ctx.tech();
    let name = match tier {
        "railgun" => RAILGUN, "tesla" => TESLA, "artillery" => ARTILLERY,
        "auto" if data.recipes.contains_key(RAILGUN) && tech.recipe_enabled(RAILGUN) => RAILGUN,
        "auto" if data.recipes.contains_key(TESLA) && tech.recipe_enabled(TESLA) => TESLA,
        _ => GUN,
    };
    let pad = if name == ARTILLERY { 36.0 } else { 8.0 };
    let mut edge = (x,y,N);
    for (a,b,c,d) in ctx.demolisher_boxes(Some((x,y)),320.0) {
        if a<=x && x<=c && b<=y && y<=d {
            let edges = [(x-a,a-pad,y,E),(c-x,c+pad,y,W),(y-b,x,b-pad,S),(d-y,x,d+pad,N)];
            let (_,sx,sy,dir) = edges.into_iter().min_by(|a,b| a.0.total_cmp(&b.0)).unwrap();
            edge = (sx,sy,dir);
            break;
        }
    }
    let (cx,cy,dir) = (edge.0.round() as i64,edge.1.round() as i64,edge.2);
    let grid = ctx.scan_grid(cx-65,cy-65,cx+66,cy+66)?;
    let blocked = grid.blocked_tiles(ctx.s_margin(),None);
    let mut banned = ctx.zones()?.1;
    banned.extend(ctx.demolisher_boxes(Some((x,y)),320.0));
    let mut used = HashSet::new();
    let mut layout = Layout::default();
    let default = match name { RAILGUN => 6, TESLA => 8, ARTILLERY => 4, _ => 24 };
    let count = count.unwrap_or(default).clamp(2,60);
    let cross = (dir+4)%16;
    let min = make(&data,name,cx,cy,dir)?;
    let stride = if matches!(cross,E|W) { min.w+1 } else { min.h+1 };
    for i in 0..count {
        let center = add((cx,cy),cross,if name == RAILGUN { (i-count/2)*stride } else { (i%8-4)*stride });
        let center = add(center,dir,-(if name == RAILGUN {0} else {i/8})*(min.w.max(min.h)+2));
        for off in [0,1,-1,2,-2] {
            let (x,y) = add(center,dir,-off);
            let mut e = make(&data,name,x,y,dir)?;
            if e.tiles().any(|t| blocked.contains(&t) || !is_site_free_ch(grid.at(t)) || used.contains(&t) || is_tile_in_boxes(t,&banned)) { continue; }
            e.ammo = gun_ammo(ctx,name,100,false);
            used.extend(e.tiles());
            layout.add(e);
            break;
        }
    }
    if layout.entities.is_empty() { return Err(Error::Command("目标边界外没有工事空位".into())); }
    wire(ctx,&grid,&mut layout,&mut used,&banned,&mut None)?;
    plan.tiers.insert("turret".into(),name.into());
    planning::add_layout(ctx,plan,"defense","毁灭者领地外防线",layout)
}

fn wire(ctx: &LogisticsContext, grid: &Grid, layout: &mut Layout, used: &mut HashSet<Tile>,
    banned: &[(f64,f64,f64,f64)], powered_anchors: &mut Option<Vec<Tile>>) -> Result<()> {
    let needing: Vec<_> = layout.entities.iter()
        .filter(|e| matches!(e.name.as_str(), LASER | TESLA | RAILGUN | "radar"))
        .cloned().collect();
    if needing.is_empty() {
        return Ok(());
    }
    let observed = match powered_anchors {
        Some(anchors) => anchors,
        None => {
            let live = ctx.bridge().call("pole_networks", json!({"surface":ctx.surface()}))?;
            let anchors = live.list_of("networks").iter()
                .filter(|net| net["gen_ready"].as_i64().unwrap_or(0) > 0)
                .flat_map(|net| net.list_of("poles")).filter_map(read_point)
                .map(|(x, y)| (x.floor() as i64, y.floor() as i64)).collect();
            powered_anchors.insert(anchors)
        }
    };
    // Only the current section may use the poles it plans to build.
    let mut anchors = observed.clone();
    let data = ctx.data();
    let typ = ctx.tech().best("pole",&data,None);
    let blocked = grid.blocked_tiles(ctx.s_margin(),None);
    for e in needing {
        let (ex,ey) = e.center();
        let nearest = anchors.iter().min_by_key(|&&(x,y)| (x-e.x).pow(2)+(y-e.y).pow(2)).copied();
        let Some(nearest) = nearest else {
            layout.warnings.push("防线附近缺少可接入的电网".into());
            break;
        };
        let pole = &data.poles[&typ];
        let reach = pole.supply_distance;
        if (nearest.0 as f64+0.5-ex).abs() <= reach && (nearest.1 as f64+0.5-ey).abs() <= reach { continue; }
        let some = [(e.x-1,e.y),(e.x+e.w,e.y),(e.x,e.y-1),(e.x,e.y+e.h)].into_iter()
            .map(|(x,y)| make(&data,&typ,x,y,N))
            .collect::<Result<Vec<_>>>()?.into_iter().find(|p| p.tiles().all(|t|
                !used.contains(&t) && !blocked.contains(&t) && !is_tile_in_boxes(t,banned) && is_site_free_ch(grid.at(t))));
        if let Some(p) = some {
            if let Ok(path) = ctx.pole_line(nearest,p.tile(),&typ,Some(used),48,None) {
                for pole in path.into_iter().chain([p]) {
                    anchors.push(pole.tile());
                    used.extend(pole.tiles());
                    layout.add(pole);
                }
                continue;
            }
        }
        layout.warnings.push(format!("({}, {}) 的 {} 需要接电",e.x,e.y,e.name));
    }
    Ok(())
}


fn status(info: &Json) -> Json {
    let turrets = info.list_of("turrets");
    let rounds: Vec<_> = turrets.iter().filter_map(|e| e["ammo"].as_i64()).collect();
    let count = |name: &str| info[name].as_i64().unwrap_or_default();
    let counts = info["by_type"].as_object().filter(|m| !m.is_empty())
        .cloned().map(Json::Object).unwrap_or_else(|| {
            let kinds = [("gun", GUN), ("laser", LASER), ("flamethrower", FLAMER), ("tesla", TESLA),
                ("rocket", ROCKET), ("railgun", RAILGUN), ("artillery", ARTILLERY)];
            Json::Object(kinds.into_iter().map(|(key, name)| {
                (key.into(), json!(turrets.iter().filter(|t| t["name"] == name).count()))
            }).collect())
        });
    let damaged = info["damaged"].as_i64().unwrap_or_else(|| {
        turrets.iter().filter(|t| t["hp"].as_f64().is_some_and(|hp| hp > 0.0 && hp < 1.0)).count() as i64
    });
    json!({
        "turrets":turrets.len(),"by_type":counts,"walls":count("walls"),"gates":count("gates"),
        "radars":count("radars"),"lightning_attractors":count("lightning_attractors"),
        "unpowered_lasers":count("unpowered_lasers"),
        "unpowered_electric":if info.get("unpowered_electric").is_some() { count("unpowered_electric") } else { count("unpowered_lasers") },
        "unfueled_flamers":count("unfueled_flamers"),"low":count("low"),"ghosts":count("ghosts"),
        "wall_ghosts":count("wall_ghosts"),"ammo_total":rounds.iter().sum::<i64>(),"ammo_min":rounds.iter().min(),
        "damaged":damaged,"damaged_list":info.list_of("damaged_list"),
        "lost":info["lost"].as_object().cloned().unwrap_or_default(),"kills":count("kills")
    })
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn status_projects_the_same_fields_for_legacy_and_current_mods() {
        let old = json!({"turrets":[{"name":GUN,"hp":0.25,"ammo":0},{"name":LASER,"hp":1.0}],
            "unpowered_lasers":1,"walls":8,"extra_private_detail":true});
        let result = status(&old);
        assert_eq!(result["by_type"]["gun"], 1);
        assert_eq!(result["by_type"]["laser"], 1);
        assert_eq!(result["ammo_min"], 0);
        assert_eq!(result["damaged"], 1);
        assert_eq!(result["unpowered_electric"], 1);
        assert_eq!(result["gates"], 0);
        assert!(result.get("extra_private_detail").is_none());
        let new = json!({"turrets":{},"by_type":{"laser":0},"damaged":2,"unpowered_lasers":2,
            "unpowered_electric":0,"damaged_list":[{"hp":0.25}],"kills":3});
        let result = status(&new);
        assert_eq!(result["by_type"], new["by_type"]);
        assert_eq!(result["ammo_min"], Json::Null);
        assert_eq!(result["damaged"], 2);
        assert_eq!(result["unpowered_electric"], 0);
        assert_eq!(result["damaged_list"], new["damaged_list"]);
    }

    #[test]
    fn no_enemy_guard_detects_no_enemies_peaceful_and_disabled_expansion() {
        let disabled = detect_no_enemy("nauvis", true, None, 0).unwrap();
        assert_eq!(disabled.reason, "no_enemies_mode");
        let resp = no_enemy_response("nauvis", disabled);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["enemies_disabled"], true);
        assert_eq!(resp["skipped"], "本局没有敌人，不需要防御");
        assert_eq!(resp["message"], "本局没有敌人，不需要防御");

        let peaceful = detect_no_enemy(
            "nauvis",
            false,
            Some(&json!({"bases":[{"x":50,"y":50,"spawners":2}],"peaceful":true,"expansion":true,"evolution":0.1})),
            0,
        ).unwrap();
        assert_eq!(peaceful.reason, "peaceful_mode");

        let zero_bases = detect_no_enemy(
            "nauvis",
            false,
            Some(&json!({"bases":[],"peaceful":false,"expansion":false,"evolution":0.0,"pollution":true})),
            0,
        ).unwrap();
        assert_eq!(zero_bases.reason, "no_enemies_detected");

        // Active biters on Nauvis must NOT be skipped.
        let active_biters = detect_no_enemy(
            "nauvis",
            false,
            Some(&json!({"bases":[{"x":120,"y":0,"spawners":3}],"peaceful":false,"expansion":true,"evolution":0.2})),
            0,
        );
        assert!(active_biters.is_none());

        // Vulcanus with live demolishers is NOT skipped merely because peaceful_mode=true,
        // unless no_enemies_mode=true or demolishers are absent.
        let vulcanus_live = detect_no_enemy(
            "vulcanus",
            false,
            Some(&json!({"bases":[],"peaceful":true,"expansion":false,"evolution":0.0})),
            2,
        );
        assert!(vulcanus_live.is_none());
        let vulcanus_clear = detect_no_enemy(
            "vulcanus",
            false,
            Some(&json!({"bases":[],"peaceful":true,"expansion":false,"evolution":0.0})),
            0,
        ).unwrap();
        assert_eq!(vulcanus_clear.reason, "peaceful_mode");
    }

    #[test]
    fn environmental_defenses_are_never_classified_as_combat_only() {
        assert!(is_environmental_defense("fulgora", &json!({})));
        assert!(is_environmental_defense("aquilo", &json!({})));
        assert!(is_environmental_defense("platform-1", &json!({})));
        assert!(is_environmental_defense("nauvis", &json!({"mode": "lightning"})));
        assert!(is_environmental_defense("nauvis", &json!({"mode": "thermal"})));
        assert!(is_environmental_defense("nauvis", &json!({"mode": "platform"})));
        assert!(!is_environmental_defense("nauvis", &json!({})));
        assert!(!is_environmental_defense("gleba", &json!({})));
        assert!(!is_environmental_defense("vulcanus", &json!({"mode": "demolisher"})));
    }

    struct DefenseMockBridge {
        no_enemies: bool,
        enemy_bases: Json,
    }

    impl crate::core::Bridge for DefenseMockBridge {
        fn call(&self, cmd: &str, _args: Json) -> Result<Json> {
            match cmd {
                "ping" => Ok(json!({"ok": true, "tick": 100})),
                "set_config" | "export_prototypes" => Ok(json!({})),
                "enemy_mode" => Ok(json!({"no_enemies": self.no_enemies})),
                "enemy_bases" => Ok(self.enemy_bases.clone()),
                "agent_status" => Ok(json!([])),
                "turret_status" => Ok(json!({"turrets": [], "walls": 0, "gates": 0, "low": 0})),
                other => Err(Error::Command(format!("unexpected defense mock call: {other}"))),
            }
        }
    }

    fn defense_mock_ctx(surface: &str, no_enemies: bool, enemy_bases: Json) -> LogisticsContext {
        let mut settings = crate::core::Settings::default();
        settings.surface = surface.into();
        let settings = std::sync::Arc::new(std::sync::RwLock::new(settings));
        let bridge: std::sync::Arc<dyn crate::core::Bridge> =
            std::sync::Arc::new(DefenseMockBridge { no_enemies, enemy_bases });
        let perception = std::sync::Arc::new(crate::perception::PerceptionEngine::new(
            settings.clone(),
            bridge,
            Some(crate::rules::gamedata::bundled_space_age()),
            Some(crate::rules::TechState::everything()),
        ));
        LogisticsContext::new(settings, perception, None, None, None)
    }

    #[test]
    fn defense_run_returns_no_enemy_message_for_no_enemies_and_peaceful_maps() {
        let ctx_no_enemies = defense_mock_ctx("nauvis", true, json!({"bases": []}));
        let res = run(&ctx_no_enemies, "plan", &json!({"threat_radius": 400.0}), true).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["enemies_disabled"], true);
        assert_eq!(res["reason"], "no_enemies_mode");
        assert_eq!(res["skipped"], "本局没有敌人，不需要防御");
        assert_eq!(res["message"], "本局没有敌人，不需要防御");

        // Status remains read-only and works even when enemies are disabled.
        let st = run(&ctx_no_enemies, "status", &json!({"low": 10}), true).unwrap();
        assert_eq!(st["turrets"], 0);

        let ctx_peaceful = defense_mock_ctx(
            "nauvis",
            false,
            json!({"bases": [{"x": 100, "y": 0, "spawners": 2}], "peaceful": true, "expansion": false, "evolution": 0.0}),
        );
        let res_p = run(&ctx_peaceful, "plan", &json!({"threat_radius": 400.0}), true).unwrap();
        assert_eq!(res_p["reason"], "peaceful_mode");
        assert_eq!(res_p["message"], "本局没有敌人，不需要防御");

        let ctx_zero = defense_mock_ctx(
            "gleba",
            false,
            json!({"bases": [], "peaceful": false, "expansion": false, "evolution": 0.0, "pollution": false}),
        );
        let res_z = run(&ctx_zero, "demolisher_killbox", &json!({"target_x": 0.0, "target_y": 0.0, "tier": "auto"}), true).unwrap();
        assert_eq!(res_z["reason"], "no_enemies_detected");
        assert_eq!(res_z["message"], "本局没有敌人，不需要防御");
    }
}

