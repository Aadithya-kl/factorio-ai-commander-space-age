//! Reopen a recorded assembler and its output without moving the defense in the belt's way.
use super::{
    district,
    journal::{Intent, StepJournal},
    lane_link::near_human,
    placement,
};
use crate::core::{taskctl, BoxI, Error, Json, JsonExt, Result, Tile};
use crate::geometry::{
    bus_layout::{BusManager, Diff},
    templates::base::{add1, is_belt, make, Entity, N},
};
use crate::logistics::{
    base::{entlikes, is_tile_in_boxes, Box4},
    LogisticsContext,
};
use crate::world::{
    ledgers::{entities_to_asset_records, AssetRecord},
    WorldTransaction,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const INPUT_REPAIR_ROLE: &str = "ingredient-pickup";

#[derive(Serialize, Deserialize)]
struct Repair {
    request: Json,
    old: Vec<Json>,
    delta: WorldTransaction,
}

pub(super) fn run(
    ctx: &LogisticsContext,
    manager: &mut BusManager,
    plan: Option<&str>,
    protected: &[Box4],
    players: &HashSet<Tile>,
) -> Result<Vec<Json>> {
    let surface = ctx.surface();
    let did = ctx.active_district_id();
    let store = district::store(ctx)?;
    let ledger = store.path_for(Some(&surface));
    let prefix = plan.map(|id| format!("{id}:"));
    let margin = ctx.s_margin();
    let safe = |tile| !is_tile_in_boxes(tile, protected) && !near_human(tile, players, margin);
    let mut outcomes = Vec::new();
    for index in 0..manager.state.modules.len() {
        taskctl::checkpoint()?;
        let module = &manager.state.modules[index];
        if prefix
            .as_ref()
            .is_some_and(|p| !module.id.starts_with(p.as_str()))
        {
            continue;
        }
        let module_id = module.id.clone();
        let label = format!("restore-producer:{did}:{module_id}");
        let journal = StepJournal::new(&ledger, &label, "layout");
        if let Some(intent) = journal.pending()? {
            if intent.plan != label
                || intent.step != "layout"
                || intent.surface != surface
                || intent.mode != "instant"
            {
                return Err(Error::Command(
                    "生产修复待核对记录与当前施工范围不同".into(),
                ));
            }
            let repair: Repair = serde_json::from_value(intent.payload.unwrap_or(Json::Null))?;
            outcomes.push(settle(
                ctx, manager, &module_id, &label, &journal, repair, None,
            )?);
            break;
        }
        let repair = match prepare(ctx, manager, index, &label, &safe)? {
            Some(repair) => Some(repair),
            None => prepare_input(ctx, manager, index, &label, &safe)?,
        };
        let Some(repair) = repair else {
            continue;
        };
        journal.begin(&Intent {
            plan: label.clone(),
            step: "layout".into(),
            surface: surface.clone(),
            mode: "instant".into(),
            payload: Some(serde_json::to_value(&repair)?),
        })?;
        let submitted = ctx.bridge().call("build", repair.request.clone())?;
        if submitted["accepted"] == false {
            journal.clear_after_reconciliation()?;
            outcomes
                .push(json!({"module":module_id,"state":"rejected","reason":submitted["reason"]}));
        } else {
            let job = submitted["job"]
                .as_i64()
                .filter(|_| submitted["accepted"] == true);
            outcomes.push(settle(
                ctx, manager, &module_id, &label, &journal, repair, job,
            )?);
        }
        break;
    }
    Ok(outcomes)
}

fn prepare(
    ctx: &LogisticsContext,
    manager: &BusManager,
    index: usize,
    label: &str,
    safe: &impl Fn(Tile) -> bool,
) -> Result<Option<Repair>> {
    let module = &manager.state.modules[index];
    if !module
        .entities
        .iter()
        .any(|e| e.name.starts_with("assembling-machine-") && e.recipe.is_some())
    {
        return Ok(None);
    }
    let outputs: Vec<_> = module.ports.iter().filter(|p| p.kind == "out").collect();
    let [out] = outputs.as_slice() else {
        return Ok(None);
    };
    let Some(product) = out.items.first().filter(|_| out.items.len() == 1) else {
        return Ok(None);
    };
    let did = ctx.active_district_id();
    let surface = ctx.surface();
    let store = district::store(ctx)?;
    let area = BoxI::new(
        module.x,
        module.y,
        module.x + module.width,
        module.y + module.height,
    );
    let (previous, assets) = store.with_snapshot(Some(&surface), |world| {
        let assets: Vec<_> = world
            .assets
            .assets
            .values()
            .filter(|asset| {
                asset.owner == "ai"
                    && (asset.module_id == module.id
                        || (matches!(asset.name.as_str(), "stone-wall" | "gate")
                            && area.contains_tile((asset.x, asset.y))))
            })
            .cloned()
            .collect();
        let previous = assets
            .iter()
            .any(|asset| matches!(asset.name.as_str(), "stone-wall" | "gate"))
            .then(|| world.district_data.get(&did).cloned())
            .flatten();
        (previous, assets)
    })?;
    let Some(previous) = previous else {
        return Ok(None);
    };
    let belts: HashMap<_, _> = module
        .entities
        .iter()
        .filter(|e| is_belt(&e.name))
        .map(|e| (e.tile(), e))
        .collect();
    let data = ctx.data();
    let bridge = ctx.bridge();
    let mut inserters = None;
    for machine in &module.entities {
        let Some(recipe) = machine
            .recipe
            .as_ref()
            .and_then(|name| data.recipes.get(name))
        else {
            continue;
        };
        if !machine.name.starts_with("assembling-machine-")
            || recipe.products.len() != 1
            || recipe.products[0].name != *product
            || recipe.ingredients.iter().any(|item| item.kind != "item")
            || !machine.tiles().all(safe)
            || registered(&assets, &module.id, machine).is_none()
        {
            continue;
        }
        let footprint = BoxI::new(
            machine.x,
            machine.y,
            machine.x + machine.w,
            machine.y + machine.h,
        );
        if !assets.iter().any(|a| {
            matches!(a.name.as_str(), "stone-wall" | "gate") && footprint.contains_tile((a.x, a.y))
        }) {
            continue;
        }
        let dry = check(ctx, &[machine.to_spec()])?;
        if dry["preflight"]["conflict"] != 1
            || !dry.list_of("conflicts").iter().any(|r| {
                r["reason"] == "ai_entity"
                    && matches!(r["what"].as_str(), Some("stone-wall" | "gate"))
            })
        {
            continue;
        }
        let Some(walls) = walls_in(ctx, &footprint, &assets, &module.id)? else {
            continue;
        };
        if inserters.is_none() {
            inserters = Some(bridge.call(
                "inspect_entities",
                json!({
                    "surface":surface,"types":["inserter"],"ai_only":true,"inserter_positions":true,
                    "area":[[area.x0,area.y0],[area.x1,area.y1]],"limit":160
                }),
            )?);
        }
        let supports = inserters.as_ref().unwrap().list_of("entities");
        let mut inputs = HashSet::new();
        let mut outputs = Vec::new();
        for arm in supports {
            let Some((pickup, drop)) = tile(&arm["pickup"]).zip(tile(&arm["drop"])) else {
                continue;
            };
            if footprint.contains_tile(drop) && belts.contains_key(&pickup) {
                inputs.insert(pickup);
            }
            if footprint.contains_tile(pickup) && belts.contains_key(&drop) {
                outputs.push(drop);
            }
        }
        if inputs.is_empty() || outputs.len() != 1 {
            continue;
        }
        // Stock can back up just upstream of a pickup while the assembler is absent.
        for _ in 0..2 {
            let incoming: Vec<_> = belts
                .values()
                .filter(|e| inputs.contains(&add1(e.tile(), e.d)))
                .map(|e| e.tile())
                .collect();
            inputs.extend(incoming);
        }
        let mut inputs: Vec<_> = inputs.into_iter().collect();
        inputs.sort_unstable();
        let positions: Vec<_> = inputs
            .iter()
            .map(|&(x, y)| [x as f64 + 0.5, y as f64 + 0.5])
            .collect();
        let sampled = bridge.call(
            "belt_saturation",
            json!({
                "surface":surface,"lanes":[{"id":"producer-input","positions":positions}]
            }),
        )?;
        let [stock] = crate::core::utils::lua_list(&sampled) else {
            continue;
        };
        if stock["sampled"] != json!(inputs.len())
            || recipe
                .ingredients
                .iter()
                .any(|item| stock["items"][item.name.as_str()].as_u64().unwrap_or(0) == 0)
        {
            continue;
        }
        let Some(path) = output_path(&belts, outputs[0], out.tile()) else {
            continue;
        };
        let Some((old, underground)) = bypass(ctx, &path, &belts, &assets, &module.id, safe)?
        else {
            continue;
        };
        let mut diff = Diff {
            add: vec![machine.clone()],
            remove: Vec::new(),
        };
        diff.add.extend(underground.iter().cloned());
        diff.remove
            .extend([old[0].clone(), old[old.len() - 1].clone()]);
        diff.remove.extend(
            walls
                .iter()
                .map(|a| Entity::new(&a.name, a.x, a.y, 1, 1, N)),
        );
        let request = placement::request(ctx, &diff, &surface, label, "instant");
        let before = bridge.call("check_placement", request.clone())?;
        if before["preflight"]["ok"] != json!(diff.add.len())
            || ["conflict", "player_block", "self_block"]
                .iter()
                .any(|key| before["preflight"][*key] != 0)
        {
            continue;
        }
        let skipped: HashSet<_> = old.iter().map(|entity| entity.tile()).collect();
        let mut bus = manager.state.clone();
        let installed = &mut bus.modules[index];
        installed
            .entities
            .retain(|e| !(is_belt(&e.name) && skipped.contains(&e.tile())));
        installed.entities.extend(underground);
        let mut after = previous.clone();
        after["bus_state"] = serde_json::to_value(bus)?;
        let mut delta = WorldTransaction::new(label);
        delta
            .expected_district_data
            .insert(did.clone(), Some(previous));
        delta.district_data_updates.insert(did.clone(), after);
        delta
            .remove_assets
            .extend(walls.iter().map(|a| a.asset_id.clone()));
        delta.remove_assets.extend(
            old.iter()
                .filter_map(|e| registered(&assets, &module.id, e))
                .map(|a| a.asset_id.clone()),
        );
        delta.upsert_assets = entities_to_asset_records(
            &entlikes(&diff.add[1..]),
            "ai",
            &did,
            &module.id,
            "ai",
            false,
        );
        return Ok(Some(Repair {
            request,
            old: diff.remove.iter().map(Entity::to_spec).collect(),
            delta,
        }));
    }
    Ok(None)
}

fn tile(position: &Json) -> Option<Tile> {
    Some((
        position["x"].as_f64()?.floor() as i64,
        position["y"].as_f64()?.floor() as i64,
    ))
}

fn prepare_input(
    ctx: &LogisticsContext,
    manager: &BusManager,
    index: usize,
    label: &str,
    safe: &impl Fn(Tile) -> bool,
) -> Result<Option<Repair>> {
    let module = &manager.state.modules[index];
    let arms: Vec<_> = module
        .entities
        .iter()
        .filter(|e| e.name == "long-handed-inserter" && e.circuit.is_none() && e.filter.is_none())
        .collect();
    if arms.is_empty() || module.entities.iter().any(|e| e.role == INPUT_REPAIR_ROLE) {
        return Ok(None);
    }
    let area = BoxI::new(
        module.x,
        module.y,
        module.x + module.width,
        module.y + module.height,
    );
    let surface = ctx.surface();
    let bridge = ctx.bridge();
    let live = bridge.call(
        "inspect_entities",
        json!({
            "surface":surface, "ai_only":true, "inserter_positions":true, "machine_state":true,
            "types":["assembling-machine","inserter"],
            "area":[[module.x,module.y],[module.x+module.width,module.y+module.height]], "limit":192
        }),
    )?;
    let rows = live.list_of("entities");
    if rows.len() >= 192 || !rows.iter().any(|row| row["ingredient_shortage"] == true) {
        return Ok(None);
    }
    let data = ctx.data();
    let did = ctx.active_district_id();
    let (previous, assets) = district::store(ctx)?.with_snapshot(Some(&surface), |world| {
        let own = world
            .assets
            .assets
            .values()
            .filter(|a| a.owner == "ai" && a.district_id == did && a.module_id == module.id)
            .cloned()
            .collect::<Vec<_>>();
        (world.district_data.get(&did).cloned(), own)
    })?;
    let Some(previous) = previous else {
        return Ok(None);
    };
    let row_for = |entity: &Entity| {
        let (x, y) = entity.center();
        rows.iter().find(|row| {
            row["name"] == entity.name
                && row["x"].as_f64() == Some(x)
                && row["y"].as_f64() == Some(y)
        })
    };
    let belts: HashMap<_, _> = module
        .entities
        .iter()
        .filter(|e| is_belt(&e.name))
        .map(|e| (e.tile(), e))
        .collect();
    for machine in &module.entities {
        let Some(recipe_name) = machine.recipe.as_deref() else {
            continue;
        };
        let Some(recipe) = data.recipes.get(recipe_name) else {
            continue;
        };
        let Some(observed) = row_for(machine) else {
            continue;
        };
        if observed["ingredient_shortage"] != true
            || observed["recipe"] != recipe_name
            || recipe.ingredients.len() < 2
            || recipe.ingredients.iter().any(|p| p.kind != "item")
            || !machine.tiles().all(safe)
            || registered(&assets, &module.id, machine).is_none()
        {
            continue;
        }
        let missing: Vec<_> = recipe
            .ingredients
            .iter()
            .filter(|p| observed["input"][p.name.as_str()].as_u64().unwrap_or(0) == 0)
            .collect();
        let [needed] = missing.as_slice() else {
            continue;
        };
        let bounds = BoxI::new(
            machine.x,
            machine.y,
            machine.x + machine.w,
            machine.y + machine.h,
        );
        for arm in &arms {
            let Some((pickup, drop)) =
                row_for(arm).and_then(|a| tile(&a["pickup"]).zip(tile(&a["drop"])))
            else {
                continue;
            };
            let Some(belt) = belts.get(&pickup) else {
                continue;
            };
            if !bounds.contains_tile(drop)
                || registered(&assets, &module.id, arm).is_none()
                || registered(&assets, &module.id, belt).is_none()
                || !safe(pickup)
            {
                continue;
            }
            let (dx, dy) = crate::geometry::templates::base::dirv(arm.d);
            if dx.abs() + dy.abs() != 1 {
                continue;
            }
            let center = |at: Tile| [at.0 as f64 + 0.5, at.1 as f64 + 0.5];
            for (sx, sy) in [(-dy, dx), (dy, -dx)] {
                let alternate = (pickup.0 + sx, pickup.1 + sy);
                let Some(other) = belts.get(&alternate) else {
                    continue;
                };
                if !bounds.contains_tile((drop.0 + sx, drop.1 + sy))
                    || other.name != belt.name
                    || other.d != belt.d
                    || (add1(pickup, belt.d) != alternate && add1(alternate, other.d) != pickup)
                    || registered(&assets, &module.id, other).is_none()
                    || !safe(alternate)
                {
                    continue;
                }
                let mut added = make(&data, &arm.name, arm.x + sx, arm.y + sy, arm.d)?;
                if !added.tiles().all(safe) {
                    continue;
                }
                let stock = bridge.call(
                    "belt_saturation",
                    json!({"surface":surface,"lanes":[
                        {"id":"original","positions":[center(pickup)]},
                        {"id":"alternate","positions":[center(alternate)]}
                    ]}),
                )?;
                let stock = crate::core::utils::lua_list(&stock);
                let reading = |id: &str| stock.iter().find(|r| r["id"] == id && r["sampled"] == 1);
                let Some((original, nearby)) = reading("original").zip(reading("alternate")) else {
                    continue;
                };
                let ingredient = needed.name.as_str();
                if original["items"][ingredient].as_u64().unwrap_or(0) > 0
                    || nearby["items"][ingredient].as_u64().unwrap_or(0) == 0
                    || original["saturation"].as_f64().unwrap_or(0.0) < 0.75
                {
                    continue;
                }
                if check(ctx, &[belt.to_spec(), other.to_spec()])?["preflight"]["exists"] != 2 {
                    continue;
                }
                added.role = INPUT_REPAIR_ROLE.into();
                let job_label = format!("{label}:input:{}:{}", added.x, added.y);
                let at = added.tile();
                let mut diff = Diff {
                    add: vec![added],
                    remove: vec![],
                };
                let first = bridge.call(
                    "check_placement",
                    placement::request(ctx, &diff, &surface, &job_label, "instant"),
                )?;
                let mut removed = None;
                if let [blocker] = first.list_of("conflicts") {
                    let Some(pole) = module.entities.iter().find(|e| {
                        e.tile() == at
                            && data.poles.contains_key(&e.name)
                            && e.circuit.is_none()
                            && e.meter.is_none()
                            && e.quota.is_none()
                            && blocker["reason"] == "ai_entity"
                            && blocker["what"] == e.name
                            && tile(&blocker["at"]) == Some(at)
                    }) else {
                        continue;
                    };
                    let Some(asset) = registered(&assets, &module.id, pole) else {
                        continue;
                    };
                    if !pole.tiles().all(safe)
                        || !placement::move_blocking_poles(
                            ctx,
                            &mut diff,
                            first.list_of("conflicts"),
                        )?
                    {
                        continue;
                    }
                    removed = Some(asset.asset_id.clone());
                } else if first["preflight"]["ok"] != 1 {
                    continue;
                }
                if diff.add.iter().any(|e| {
                    e.tiles()
                        .any(|tile| !area.contains_tile(tile) || !safe(tile))
                }) {
                    continue;
                }
                let powered = super::power::ready_poles_near(ctx, at, 12.0)?;
                let covers = |pole: &Entity| {
                    data.poles.get(&pole.name).is_some_and(|spec| {
                        let (x, y) = pole.center();
                        let (u, v) = diff.add[0].center();
                        (x - u).abs() <= spec.supply_distance
                            && (y - v).abs() <= spec.supply_distance
                    })
                };
                let live_power = module.entities.iter().any(|pole| {
                    pole.tile() != at && powered.contains(&pole.tile()) && covers(pole)
                });
                let replacement_power = removed.is_some()
                    && powered.contains(&at)
                    && diff.add.iter().skip(1).any(covers);
                if !live_power && !replacement_power {
                    continue;
                }
                let request = placement::request(ctx, &diff, &surface, &job_label, "instant");
                let checked = bridge.call("check_placement", request.clone())?;
                if checked["preflight"]["ok"] != json!(diff.add.len())
                    || ["conflict", "player_block", "self_block"]
                        .iter()
                        .any(|key| checked["preflight"][*key] != 0)
                {
                    continue;
                }
                let mut bus = manager.state.clone();
                let updated = &mut bus.modules[index];
                updated.entities.retain(|e| {
                    !diff
                        .remove
                        .iter()
                        .any(|old| e.name == old.name && e.tile() == old.tile())
                });
                updated.entities.extend(diff.add.iter().cloned());
                let mut after = previous.clone();
                after["bus_state"] = serde_json::to_value(bus)?;
                let mut delta = WorldTransaction::new(&job_label);
                delta
                    .expected_district_data
                    .insert(did.clone(), Some(previous));
                delta.district_data_updates.insert(did.clone(), after);
                delta.remove_assets.extend(removed);
                delta.upsert_assets = entities_to_asset_records(
                    &entlikes(&diff.add),
                    "ai",
                    &did,
                    &module.id,
                    "ai",
                    false,
                );
                return Ok(Some(Repair {
                    request,
                    old: diff.remove.iter().map(Entity::to_spec).collect(),
                    delta,
                }));
            }
        }
    }
    Ok(None)
}

fn registered<'a>(assets: &'a [AssetRecord], module: &str, e: &Entity) -> Option<&'a AssetRecord> {
    assets.iter().find(|a| {
        a.module_id == module && a.name == e.name && (a.x, a.y, a.w, a.h) == (e.x, e.y, e.w, e.h)
    })
}

fn walls_in<'a>(
    ctx: &LogisticsContext,
    bounds: &BoxI,
    assets: &'a [AssetRecord],
    module: &str,
) -> Result<Option<Vec<&'a AssetRecord>>> {
    let reply = ctx.bridge().call(
        "inspect_entities",
        json!({
            "surface":ctx.surface(),"area":[[bounds.x0 as f64+0.05,bounds.y0 as f64+0.05],
                [bounds.x1 as f64-0.05,bounds.y1 as f64-0.05]],"limit":12
        }),
    )?;
    let mut walls = Vec::new();
    for occupant in reply.list_of("entities") {
        let Some((x, y)) = tile(occupant) else {
            return Ok(None);
        };
        let name = occupant["name"].as_str().unwrap_or("");
        if !bounds.contains_tile((x, y)) || !matches!(name, "stone-wall" | "gate") {
            return Ok(None);
        }
        let Some(asset) = assets.iter().find(|a| {
            a.module_id != module && a.name == name && (a.x, a.y, a.w, a.h) == (x, y, 1, 1)
        }) else {
            return Ok(None);
        };
        walls.push(asset);
    }
    Ok((1..=4).contains(&walls.len()).then_some(walls))
}

fn output_path<'a>(
    belts: &HashMap<Tile, &'a Entity>,
    mut at: Tile,
    end: Tile,
) -> Option<Vec<&'a Entity>> {
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    while seen.insert(at) {
        let belt = *belts.get(&at)?;
        path.push(belt);
        if at == end {
            return Some(path);
        }
        at = add1(at, belt.d);
    }
    None
}

fn bypass<'a>(
    ctx: &LogisticsContext,
    path: &[&'a Entity],
    belts: &HashMap<Tile, &Entity>,
    assets: &[AssetRecord],
    module: &str,
    safe: &impl Fn(Tile) -> bool,
) -> Result<Option<(Vec<&'a Entity>, Vec<Entity>)>> {
    let specs: Vec<_> = path.iter().map(|e| e.to_spec()).collect();
    let checked = check(ctx, &specs)?;
    let conflicts = checked.list_of("conflicts");
    if conflicts.is_empty()
        || conflicts.len() > 3
        || checked["preflight"]["exists"] != json!(path.len().saturating_sub(conflicts.len()))
        || conflicts
            .iter()
            .any(|c| c["reason"] != "ai_entity" || c["what"] != "gun-turret")
    {
        return Ok(None);
    }
    let mut gaps: Vec<_> = conflicts
        .iter()
        .filter_map(|c| {
            c["i"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| i.checked_sub(1))
                .filter(|&i| i < path.len())
        })
        .collect();
    gaps.sort_unstable();
    let Some((&first, &last)) = gaps.first().zip(gaps.last()) else {
        return Ok(None);
    };
    if gaps.len() != conflicts.len()
        || first < 2
        || last + 1 >= path.len()
        || last - first + 1 != gaps.len()
    {
        return Ok(None);
    }
    let old = &path[first - 1..=last + 1];
    let start = old[0];
    let tiles: HashSet<_> = old.iter().map(|piece| piece.tile()).collect();
    // The new entrance has to receive from directly behind it. Leave any
    // side-fed belt segment to the general factory repair path.
    if path[first - 2].d != start.d
        || belts
            .values()
            .any(|belt| belt.d != start.d && tiles.contains(&add1(belt.tile(), belt.d)))
    {
        return Ok(None);
    }
    if old.iter().any(|e| {
        e.name != start.name
            || e.d != start.d
            || !safe(e.tile())
            || registered(assets, module, e).is_none()
    }) || !old
        .windows(2)
        .all(|p| add1(p[0].tile(), p[0].d) == p[1].tile())
    {
        return Ok(None);
    }
    let data = ctx.data();
    let typ = data.underground_for(&start.name)?;
    if data
        .undergrounds
        .get(&typ)
        .is_none_or(|e| (old.len() as i64) - 1 > e.max_distance)
    {
        return Ok(None);
    }
    let end = old[old.len() - 1];
    let mut entrance = make(&data, &typ, start.x, start.y, start.d)?;
    let mut exit = make(&data, &typ, end.x, end.y, end.d)?;
    entrance.ug = Some("input".into());
    exit.ug = Some("output".into());
    Ok(Some((old.to_vec(), vec![entrance, exit])))
}

fn check(ctx: &LogisticsContext, specs: &[Json]) -> Result<Json> {
    ctx.bridge().call(
        "check_placement",
        json!({
            "surface":ctx.surface(),"mode":"instant","entities":specs
        }),
    )
}

fn settle(
    ctx: &LogisticsContext,
    manager: &mut BusManager,
    module: &str,
    intent_label: &str,
    journal: &StepJournal,
    repair: Repair,
    known: Option<i64>,
) -> Result<Json> {
    let surface = ctx.surface();
    let did = ctx.active_district_id();
    let label = repair.request["label"]
        .as_str()
        .filter(|label| {
            *label == intent_label || label.starts_with(&format!("{intent_label}:input:"))
        })
        .ok_or_else(|| Error::Command("生产修复的施工标签不匹配".into()))?;
    let wanted = repair.request.list_of("entities");
    let job = match known {
        Some(id) => Some(id),
        None => {
            let jobs = ctx
                .bridge()
                .call("job_status", json!({"surface":surface}))?;
            crate::core::utils::lua_list(&jobs)
                .iter()
                .rev()
                .find(|r| r["label"] == label)
                .and_then(|r| r["id"].as_i64())
        }
    };
    let mut expired = job.is_none();
    if let Some(id) = job {
        taskctl::record(id);
        let status = ctx.wait_job(id, 90.0)?;
        expired = status["state"] == "gone";
        if !expired && (status["label"] != label || status["total"] != json!(wanted.len())) {
            return Ok(json!({"module":module,"state":"needs_reconciliation","job":id}));
        }
        if status["state"] == "running"
            || status["state"] == "queued"
            || status["state"] == "blocked"
        {
            return Ok(json!({"module":module,"state":status["state"],"job":id}));
        }
    }
    let built = if expired {
        super::repair::owned_layout_exists(ctx, wanted)?
    } else {
        check(ctx, wanted)?["preflight"]["exists"] == json!(wanted.len())
    };
    if !built {
        if expired
            || repair.old.is_empty()
            || check(ctx, &repair.old)?["preflight"]["exists"] == json!(repair.old.len())
        {
            journal.clear_after_reconciliation()?;
            return Ok(json!({"module":module,"state":"failed","job":job,"retryable":true}));
        }
        return Ok(json!({"module":module,"state":"needs_reconciliation","job":job}));
    }
    let store = district::store(ctx)?;
    let current = store.with_snapshot(Some(&surface), |world| {
        world.district_data.get(&did).cloned()
    })?;
    let after = &repair.delta.district_data_updates[&did];
    if current.as_ref() != Some(after) {
        store.commit(&repair.delta, Some(&surface))?;
    }
    manager.state = serde_json::from_value(after["bus_state"].clone())?;
    journal.clear_after_reconciliation()?;
    let mut result = json!({"module":module,"state":"done","job":job,"entities":wanted.len()});
    if label != intent_label {
        result["ingredient_pickup"] = json!(true);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::templates::base::{E, S, W};

    #[test]
    fn output_path_traces_belts_and_terminates_on_cycles_or_breaks() {
        let b1 = Entity::new("fast-transport-belt", 10, 5, 1, 1, E);
        let b2 = Entity::new("fast-transport-belt", 11, 5, 1, 1, S);
        let b3 = Entity::new("fast-transport-belt", 11, 6, 1, 1, S);
        let map: HashMap<Tile, &Entity> = [&b1, &b2, &b3]
            .into_iter()
            .map(|e| (e.tile(), e))
            .collect();
        let traced = output_path(&map, (10, 5), (11, 6)).unwrap();
        assert_eq!(
            traced.iter().map(|e| e.tile()).collect::<Vec<_>>(),
            vec![(10, 5), (11, 5), (11, 6)]
        );
        // 找不到目标格或断带时返回 None
        assert!(output_path(&map, (10, 5), (11, 7)).is_none());

        // 环形带必须及时终止，不能死循环
        let c1 = Entity::new("transport-belt", 0, 0, 1, 1, E);
        let c2 = Entity::new("transport-belt", 1, 0, 1, 1, W);
        let cycle: HashMap<Tile, &Entity> = [((0, 0), &c1), ((1, 0), &c2)].into_iter().collect();
        assert!(output_path(&cycle, (0, 0), (5, 0)).is_none());
    }

    #[test]
    fn tile_and_registered_match_exact_module_footprint() {
        assert_eq!(tile(&json!({"x": -1.2, "y": 4.9})), Some((-2, 4)));
        assert_eq!(tile(&json!({"x": "bad", "y": 1.0})), None);

        let e = Entity::new("assembling-machine-2", 34, -229, 3, 3, N);
        let assets = vec![AssetRecord {
            asset_id: "ai:assembling-machine-2:34:-229".into(),
            owner: "ai".into(),
            district_id: "bus-main".into(),
            module_id: "p45:s3-electronic-circuit".into(),
            name: "assembling-machine-2".into(),
            x: 34,
            y: -229,
            w: 3,
            h: 3,
            tier: String::new(),
            modules: vec![],
            meter_config: None,
            tap_authorized: false,
        }];
        assert!(registered(&assets, "p45:s3-electronic-circuit", &e).is_some());
        assert!(registered(&assets, "p99:other", &e).is_none());
    }
}
