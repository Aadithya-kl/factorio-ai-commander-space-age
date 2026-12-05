use super::district;
use crate::core::{Json, JsonExt, Result};
use crate::geometry::templates::platform::platform_layout;
use crate::logistics::{
    rail_direct::RailSupplier, rail_network::RailNetworkManager, LogisticsContext,
};
use crate::world::WorldTransaction;
use serde_json::json;

pub(crate) fn flush(ctx: &LogisticsContext, on: Option<&str>) -> Result<Json> {
    let surface = ctx.surface();
    let store = district::store(ctx)?;
    let _lock = store.lock_game_mutation(Some(&surface))?;
    let all = store.with_snapshot(Some(&surface), |snap| {
        let mut hooks = snap.hooks.clone();
        for hook in snap.plans.values().flat_map(|p| &p.pending_hooks) {
            hooks
                .entry(hook.hook_id.clone())
                .or_insert_with(|| hook.clone());
        }
        hooks
    })?;
    let mut fired = Vec::new();
    let mut pending = Vec::new();
    let mut failed = Vec::new();
    let mut network = None;
    let mut direct = None;
    let mut changed = WorldTransaction::new("flush_hooks");
    for mut hook in all
        .into_values()
        .filter(|hook| hook.status == "pending" && on.is_none_or(|event| event == hook.on))
    {
        let params = json!(hook.params);
        let result = match hook.action.as_str() {
            "spawn_train_and_schedule" if params["kind"] == "network" => {
                if network.is_none() {
                    let mut manager = RailNetworkManager::new(ctx.clone());
                    let result = manager.activate_pending_trains(None)?;
                    network = Some((result, manager.state.trains));
                }
                let (result, trains) = network.as_ref().unwrap();
                let done = params["train_id"].as_str().map_or_else(
                    || result.list_of("pending").is_empty(),
                    |id| trains.get(id).is_some_and(|train| train.activated),
                );
                (done, result.clone())
            }
            "spawn_train_and_schedule" => {
                if direct.is_none() {
                    let mut manager = RailSupplier::new(ctx.clone(), None)?;
                    let result = manager.activate_pending_trains(None)?;
                    direct = Some((result, manager.recs));
                }
                let (result, lines) = direct.as_ref().unwrap();
                let done = params["line_id"].as_str().map_or_else(
                    || result.list_of("pending").is_empty(),
                    |id| lines.get(id).is_some_and(|line| line.train_activated),
                );
                (done, result.clone())
            }
            "draw_platform_ghosts" => {
                let Some(index) = params["index"].as_u64().filter(|i| *i > 0) else {
                    // Old ledgers only saved a mutable display name.
                    hook.status = "failed".into();
                    hook.note = "旧平台施工记录没有平台编号，未修改同名平台".into();
                    failed.push(json!({"hook_id":hook.hook_id,"action":hook.action,"detail":hook.note}));
                    changed.upsert_hooks.push(hook);
                    continue;
                };
                let mut payload =
                    platform_layout(params["layout"].as_str().unwrap_or("basic"), &ctx.data())?
                        .ghost_spec();
                payload["name"] = json!(params["name"].as_str().unwrap_or("AI 平台 1"));
                payload["index"] = json!(index);
                payload["layout"] = json!(params["layout"].as_str().unwrap_or("basic"));
                let result = ctx.bridge().call("platform_ghosts_owned", payload)?;
                (result["ready"] == true, result)
            }
            "link_power_grid" => {
                let mode = ctx.perception.build_policy().0;
                let outcome = super::power::link(
                    ctx,
                    mode.as_str(),
                    params["max_gap"].as_f64().unwrap_or(400.0),
                    false,
                    true,
                )?;
                let done = outcome["ok"] == true
                    && outcome["in_progress"].is_null()
                    && outcome
                        .list_of("networks")
                        .iter()
                        .any(|n| n["gen_ready"].as_i64().is_some_and(|count| count > 0));
                (done, outcome)
            }
            _ => {
                hook.status = "failed".into();
                hook.note = format!("未知钩子动作：{}", hook.action);
                failed
                    .push(json!({"hook_id":hook.hook_id,"action":hook.action,"detail":hook.note}));
                changed.upsert_hooks.push(hook);
                continue;
            }
        };
        if result.0 {
            fired.push(json!({"hook_id":hook.hook_id,"action":hook.action,"detail":result.1}));
            hook.status = "fired".into();
            changed.upsert_hooks.push(hook);
        } else {
            pending.push(hook.hook_id);
        }
    }
    if !changed.upsert_hooks.is_empty() {
        store.commit(&changed, Some(&surface))?;
    }
    Ok(json!({"fired":fired,"pending":pending,"failed":failed}))
}
