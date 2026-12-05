use super::registry::Parsed;
use crate::core::{utils::lua_list, Error, Json, Result};
use crate::execution::{district, Runtime};
use crate::world::{EngineerSpec, WorldTransaction};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn run(rt: &Runtime, args: &Parsed) -> Result<Json> {
    let ctx = &rt.logistics;
    let action = args.get("action").as_str().unwrap();
    let current = ctx.surface();
    let surface = args.p("surface").as_str().unwrap_or(&current);
    let store = district::store(ctx)?;
    let bridge = ctx.bridge();
    if action == "control_agent" {
        let first = args.p("agent_action").as_str();
        let alias = args.p("action").as_str();
        if first.is_some() && alias.is_some() && first != alias {
            return Err(Error::Command("agent_action 与 action 不一致".into()));
        }
        let action = first.or(alias).unwrap_or("status");
        let id = args
            .p("agent_id")
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| ctx.settings().agent_id);
        let mut params = args.p("params").as_object().cloned().unwrap_or_default();
        if args.p("agent_id").is_string() {
            params.entry("agent").or_insert_with(|| json!(id));
        }
        return bridge.call(
            "control_agent",
            json!({"action":action,"id":id,"params":params}),
        );
    }
    let view = bridge.call("agent_status", json!({}))?;
    let agents = if view.is_array() {
        lua_list(&view)
    } else {
        lua_list(&view["agents"])
    };
    if action == "status" {
        return store.with_snapshot(Some(surface), |snap| {
            json!({"surface":surface,"player_authorized":snap.swarm.player_authorized,
            "engineers":snap.swarm.engineers,"locks":snap.swarm.locks,
            "agents":agents.iter().filter(|agent|agent["surface"]==surface).collect::<Vec<_>>(),
            "max_engineers_per_planet":ctx.settings().max_engineers_per_planet})
        });
    }
    let _lease = store.lock_game_mutation(Some(surface))?;
    let existing = store.with_snapshot(Some(surface), |snap| snap.swarm.engineers.clone())?;
    if matches!(action, "assign" | "remove") {
        let id = args.p("agent_id").as_str().unwrap();
        let mut previous = existing
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Command(format!("没有已登记的工程师 {id}")))?;
        let mut tx = WorldTransaction::new(format!("agent:{action}:{id}"));
        let outcome = if action == "assign" {
            let mut value = serde_json::to_value(&previous)?;
            for key in ["role", "task", "zone", "area", "active"] {
                if !args.p(key).is_null() {
                    value[key] = args.p(key).clone();
                }
            }
            previous = serde_json::from_value(value)?;
            tx.upsert_engineers.push(previous.clone());
            bridge.call("agent_assign", game_fields(&previous))?
        } else {
            tx.remove_engineers.push(id.into());
            bridge.call("agent_remove", json!({"id":id}))?
        };
        store.commit(&tx, Some(surface))?;
        return Ok(outcome);
    }
    let mut entries = if action == "add" {
        vec![json!({"id":args.p("agent_id"),"role":args.p("role")})]
    } else if let Some(items) = args.p("roster").as_array() {
        if args.p("count").is_number() || args.p("role").is_string() {
            return Err(Error::Command("roster 与 count+role 只能选一组".into()));
        }
        items.clone()
    } else {
        let count = args
            .p("count")
            .as_u64()
            .ok_or_else(|| Error::Command("需要显式指定 roster 或 count 与 role".into()))?;
        let role = args
            .p("role")
            .as_str()
            .ok_or_else(|| Error::Command("需要同时提供 count 与 role".into()))?;
        if count > ctx.settings().max_engineers_per_planet as u64 {
            return Err(Error::Command("工程师数量超过单星上限".into()));
        }
        vec![json!({"role":role}); count as usize]
    };
    let mut claimed: BTreeSet<String> = existing
        .keys()
        .cloned()
        .chain(
            agents
                .iter()
                .filter_map(|a| a["id"].as_str())
                .map(str::to_owned),
        )
        .collect();
    let mut seen = BTreeSet::new();
    let mut final_count: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut specs = Vec::new();
    for entry in &mut entries {
        let role = entry["role"]
            .as_str()
            .ok_or_else(|| Error::Command("花名册必须指定 role".into()))?
            .to_string();
        let planet = entry["surface"].as_str().unwrap_or(surface).to_string();
        let id = entry["id"].as_str().map(str::to_owned).unwrap_or_else(|| {
            (1..)
                .map(|n| format!("{role}-{n}"))
                .find(|id| !claimed.contains(id))
                .unwrap()
        });
        claimed.insert(id.clone());
        if !seen.insert(id.clone())
            || agents
                .iter()
                .any(|a| a["id"] == id && a["surface"] != planet)
        {
            return Err(Error::Command(format!(
                "工程师 ID {id} 重复或已在另一表面存在"
            )));
        }
        if action == "add" && existing.contains_key(&id) {
            return Err(Error::Command(format!("工程师 {id} 已存在")));
        }
        entry["id"] = json!(id);
        entry["surface"] = json!(planet);
        for key in ["task", "zone", "area"] {
            if entry[key].is_null() && !args.p(key).is_null() {
                entry[key] = args.p(key).clone();
            }
        }
        entry
            .as_object_mut()
            .unwrap()
            .retain(|_, value| !value.is_null());
        let mut spec: EngineerSpec = serde_json::from_value(entry.clone())?;
        if spec.home.is_none() {
            spec.home = entry["x"]
                .as_f64()
                .zip(entry["y"].as_f64())
                .or(existing.get(&spec.id).and_then(|e| e.home));
        }
        final_count
            .entry(planet)
            .or_default()
            .insert(spec.id.clone());
        specs.push(spec);
    }
    let replace = action == "configure" && args.p("replace") == true;
    for (name, ids) in &final_count {
        let planned = if replace {
            ids.len()
        } else {
            store.with_snapshot(Some(name), |snap| {
                snap.swarm
                    .engineers
                    .keys()
                    .filter(|id| !ids.contains(*id))
                    .count()
            })? + ids.len()
        };
        if planned > ctx.settings().max_engineers_per_planet as usize {
            return Err(Error::Command(format!(
                "地表 {name} 的工程师数量超过配置上限"
            )));
        }
    }
    let mut results = Vec::new();
    for spec in specs {
        let planet = spec.surface.clone();
        let result = bridge.call("spawn_ai_engineer", game_fields(&spec))?;
        results.push(result);
        let mut tx = WorldTransaction::new(format!("agent:{action}:{}", spec.id));
        tx.set_swarm_authorized = Some(true);
        tx.upsert_engineers.push(spec);
        store.commit(&tx, Some(&planet))?;
    }
    if replace {
        for (name, ids) in final_count {
            let obsolete = store.with_snapshot(Some(&name), |snap| {
                snap.swarm
                    .engineers
                    .keys()
                    .filter(|id| !ids.contains(*id))
                    .cloned()
                    .collect::<Vec<_>>()
            })?;
            for id in obsolete {
                bridge.call("agent_remove", json!({"id":id}))?;
                let mut tx = WorldTransaction::new(format!("agent:remove:{id}"));
                tx.remove_engineers.push(id);
                store.commit(&tx, Some(&name))?;
            }
        }
    }
    Ok(json!({"ok":true,"surface":surface,"results":results,"player_authorized":true}))
}

fn game_fields(spec: &EngineerSpec) -> Json {
    let mut args = json!({"id":spec.id,"role":spec.role,"task":spec.task,"surface":spec.surface,"active":spec.active});
    if let Some(zone) = &spec.zone {
        args["zone"] = json!(zone);
    }
    if let Some(area) = &spec.area {
        args["area"] = json!(area);
    }
    if let Some((x, y)) = spec.home {
        args["position"] = json!({"x":x,"y":y});
    }
    if !spec.display_name.is_empty() {
        args["display_name"] = json!(spec.display_name);
    }
    args
}
