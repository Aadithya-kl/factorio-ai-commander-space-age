use crate::core::utils::{py_round, py_round0, truthy};
use crate::core::{BoxI, Json, JsonExt, Map, Result};
use crate::execution::{lane_selection, Runtime};
use crate::geometry::bus_layout::BusState;
use crate::world::{Plan, WorldSnapshot};
use serde_json::json;
use std::collections::BTreeMap;

fn short(item: &str) -> &str {
    match item {
        "iron-plate" => "fe",
        "copper-plate" => "cu",
        "steel-plate" => "steel",
        "stone-brick" => "brick",
        "iron-gear-wheel" => "gear",
        "electronic-circuit" => "gc",
        "advanced-circuit" => "rc",
        "processing-unit" => "bc",
        "copper-cable" => "cable",
        "automation-science-pack" => "red",
        "logistic-science-pack" => "green",
        "military-science-pack" => "mil",
        "chemical-science-pack" => "blue",
        "production-science-pack" => "purple",
        "utility-science-pack" => "yellow",
        "space-science-pack" => "space",
        "metallurgic-science-pack" => "meta",
        "electromagnetic-science-pack" => "em",
        "agricultural-science-pack" => "agri",
        "cryogenic-science-pack" => "cryo",
        "promethium-science-pack" => "prom",
        "tungsten-plate" => "W",
        "tungsten-carbide" => "WC",
        "holmium-plate" => "Ho",
        "tungsten-ore" => "W-ore",
        "holmium-ore" => "Ho-ore",
        "calcite" => "calc",
        "superconductor" => "sc",
        "supercapacitor" => "scap",
        "bioflux" => "bf",
        "carbon-fiber" => "cf",
        "lithium-plate" => "Li",
        "quantum-processor" => "qp",
        "spoilage" => "spoil",
        "nutrients" => "nut",
        "biter-egg" => "b-egg",
        "pentapod-egg" => "p-egg",
        "plastic-bar" => "plastic",
        "iron-ore" => "fe-ore",
        "copper-ore" => "cu-ore",
        "transport-belt" => "belt",
        "turbo-transport-belt" => "t-belt",
        "inserter" => "ins",
        "stack-inserter" => "s-ins",
        "foundry" => "fnd",
        "electromagnetic-plant" => "emp",
        "biochamber" => "bio",
        "cryogenic-plant" => "cryo-p",
        "big-mining-drill" => "bmd",
        "agricultural-tower" => "ag",
        "tesla-turret" => "tesla",
        "rocket-turret" => "rkt-t",
        "railgun-turret" => "rg-t",
        "heating-tower" => "ht",
        "fusion-reactor" => "f-rx",
        "fusion-generator" => "f-gen",
        "lightning-collector" => "l-col",
        "space-platform-foundation" => "spf",
        "ice-platform" => "ice-p",
        "foundation" => "found",
        _ => item,
    }
}
fn at(x: &Json, k: &str, f: f64) -> f64 {
    x[k].as_f64().unwrap_or(f)
}
fn tokens(x: &Json) -> usize {
    let s = x.to_string();
    let n = s.bytes().filter(u8::is_ascii).count();
    n.div_ceil(3) + (s.chars().count() - n) * 2
}
fn fit(mut o: Json, budget: usize) -> Json {
    for (k, a) in [
        ("prod", 0),
        ("ag", 1),
        ("bus", 2),
        ("jobs", 0),
        ("plans", 1),
        ("res", 3),
        ("prod", 4),
        ("bus", 5),
        ("jobs", 1),
        ("ag", 4),
        ("plans", 4),
        ("ev", 6),
        ("jobs", 4),
        ("bus", 4),
    ] {
        if tokens(&o) <= budget {
            break;
        }
        let Some(v) = o.as_object_mut().unwrap().get_mut(k) else {
            continue;
        };
        let trim = match a {
            0 | 1 => {
                if let Some(xs) = v.as_array_mut().filter(|xs| xs.len() > 1) {
                    xs.truncate(if a == 0 { xs.len() / 2 } else { 1 });
                    true
                } else if let Some(m) = v.as_object_mut().filter(|m| a == 0 && m.len() > 1) {
                    let n = m.len() / 2;
                    *m = std::mem::take(m).into_iter().take(n).collect();
                    true
                } else {
                    false
                }
            }
            2 => {
                if let Some(xs) = v["lanes"].as_array_mut().filter(|xs| xs.len() > 2) {
                    xs.truncate(xs.len() / 2);
                    true
                } else {
                    false
                }
            }
            3 => {
                if let Some(xs) = v.get_mut("q").and_then(Json::as_array_mut) {
                    xs.truncate(1);
                }
                false
            }
            4 => {
                o.as_object_mut().unwrap().shift_remove(k);
                true
            }
            5 => {
                v["lanes"] = json!(v["lanes"].as_array().map_or(0, Vec::len));
                true
            }
            6 => {
                if let Some(m) = v.as_object_mut() {
                    m.shift_remove("wake");
                }
                false
            }
            _ => unreachable!(),
        };
        if trim {
            o["trim"] = json!(1);
        }
    }
    for keys in [&["t", "surf", "res", "lab", "pwr", "ev"][..], &["t", "surf"][..]] {
        if tokens(&o) <= budget {
            break;
        }
        let mut m: Map = keys
            .iter()
            .filter_map(|&k| o.get(k).map(|v| (k.into(), v.clone())))
            .collect();
        m.insert("trim".into(), json!(1));
        o = Json::Object(m);
    }
    o
}

fn id_key(id: &str) -> (usize, String, &str) {
    let digits: String = id.chars().filter(char::is_ascii_digit).collect();
    let n = digits.trim_start_matches('0');
    (n.len(), n.to_owned(), id)
}
fn plan_rows(mut all: Vec<&Plan>) -> Vec<Json> {
    all.sort_by(|a, b| id_key(&a.id).cmp(&id_key(&b.id)));
    let mut rows: Vec<_> = all
        .iter()
        .copied()
        .rev()
        .filter(|p| {
            p.steps
                .iter()
                .any(|s| !matches!(s.status.as_str(), "done" | "submitted" | "skipped"))
        })
        .take(5)
        .collect();
    if rows.len() < 3 {
        let extra: Vec<_> = all
            .into_iter()
            .rev()
            .filter(|p| !rows.iter().any(|q| q.id == p.id))
            .take(3 - rows.len())
            .collect();
        rows.extend(extra);
    }
    rows.sort_by(|a, b| id_key(&a.id).cmp(&id_key(&b.id)));
    rows.into_iter()
        .map(|p| {
            let done = p
                .steps
                .iter()
                .filter(|s| matches!(s.status.as_str(), "done" | "submitted"))
                .count();
            let next = p
                .steps
                .iter()
                .find(|s| matches!(s.status.as_str(), "pending" | "waiting_research"))
                .map(|s| &s.id);
            json!([
                p.id,
                short(&p.product),
                format!("{done}/{}", p.steps.len()),
                next
            ])
        })
        .collect()
}

fn lab_areas(snapshot: &WorldSnapshot) -> Vec<Json> {
    let mut groups = BTreeMap::new();
    for asset in snapshot.assets.assets.values().filter(|a| {
        a.owner == "ai" && matches!(a.name.as_str(), "lab" | "biolab") && !a.module_id.is_empty()
    }) {
        let b = BoxI::new(asset.x, asset.y, asset.x + asset.w, asset.y + asset.h);
        let (bounds, count) = groups
            .entry((asset.district_id.as_str(), asset.module_id.as_str()))
            .or_insert((b, 0));
        *bounds = BoxI::new(bounds.x0.min(b.x0), bounds.y0.min(b.y0),
            bounds.x1.max(b.x1), bounds.y1.max(b.y1));
        *count += 1;
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, (_, count))| std::cmp::Reverse(*count));
    groups.into_iter().take(16).map(|((district, module), (b, _))| {
        let plan = module.split_once(':').map(|(id, _)| id).filter(|id| {
            snapshot.plans.get(*id).is_some_and(|record| record.status != "abandoned")
        });
        json!({"district":district,"plan":plan,"area":[[b.x0,b.y0],[b.x1,b.y1]]})
    }).collect()
}

fn lab_summary(rows: &[Json]) -> Option<Json> {
    let ready: u64 = rows.iter().filter_map(|row| row["ready"].as_u64()).sum();
    if ready > 0 {
        return Some(json!({"labs_with_all_packs":ready}));
    }
    let mut groups: Vec<_> = rows.iter().filter_map(|row| {
        let missing = row["missing"].as_object().filter(|packs| !packs.is_empty())?;
        Some((row, missing))
    }).collect();
    groups.sort_by_key(|(row, missing)| {
        let stocked = missing.keys().map(|item| rows.iter().map(|other| {
            other["count"].as_u64().unwrap_or(0)
                .saturating_sub(other["missing"][item.as_str()].as_u64().unwrap_or(0))
        }).sum::<u64>()).min().unwrap_or(0);
        (missing.len(), row["plan"].is_null(), std::cmp::Reverse(stocked),
            std::cmp::Reverse(row["count"].as_u64().unwrap_or(0)))
    });
    let (&(best, missing), others) = groups.split_first()?;
    let group = |row: &Json, packs: &Map| {
        let packs: Map = packs.iter().map(|(name, count)| (short(name).into(), count.clone())).collect();
        json!({"district":row["district"],"count":row["count"],"missing":packs,
            "supply_ports_plan":row["plan"]})
    };
    let mut summary = group(best, missing);
    if let Some(plan) = best["plan"].as_str() {
        summary["fix"] = json!(format!("plan_logistics(kind='supply_ports', spec={{'plan_id':'{plan}'}})"));
    }
    let alternatives: Vec<_> = others.iter()
        .filter(|(row, packs)| !row["plan"].is_null() && packs.len() == missing.len()
            && packs.keys().any(|item| !missing.contains_key(item)))
        .take(2).map(|(row, packs)| group(row, packs)).collect();
    if !alternatives.is_empty() {
        summary["alternatives"] = json!(alternatives);
    }
    Some(summary)
}

fn lab_supply_gaps(st: &Json, snapshot: &WorldSnapshot) -> Vec<Json> {
    let groups = st.list_of("lab_supply");
    let Some(missing) = groups.first().and_then(|row| row["missing"].as_object()) else {
        return vec![];
    };
    missing.keys().filter(|item| {
        st["production"][item.as_str()]["made"].as_f64() == Some(0.0)
            && groups.iter().all(|row| {
                row["count"].as_u64().is_some_and(|count| count > 0
                    && row["missing"][item.as_str()].as_u64() == Some(count))
            })
    }).take(3).map(|item| {
        let sources: Vec<_> = snapshot.plans.values().filter(|record| {
            record.status != "abandoned" && record.plan.steps.iter().any(|step| {
                step.status == "done"
                    && matches!(step.kind.as_str(), "module" | "detached_factory")
                    && step.item.as_deref() == Some(item.as_str())
            })
        }).take(3).map(|record| {
            json!({"plan":record.plan_id,"district":record.plan.district_id})
        }).collect();
        json!({"pack":item,"recent_made":0,"recorded_producers":sources})
    }).collect()
}

fn compress(st: Json, bus: Option<&BusState>, ev: Json, plans: Vec<Json>, budget: usize) -> Json {
    let minutes = st["tick"].as_i64().unwrap_or(0).div_euclid(3600);
    let mut o = json!({"t":format!("{}h{:02}",minutes.div_euclid(60),minutes.rem_euclid(60))});
    let surface = st["surface"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("nauvis");
    if surface != "nauvis" {
        o["surf"] = json!(surface);
    }
    if !st["players"].is_null() {
        o["pl"] = st["players"].clone();
    }
    let rs = &st["research"];
    if let Some(mut labs) = lab_summary(st.list_of("lab_supply")) {
        let gaps = st.list_of("lab_supply_gaps");
        if !gaps.is_empty() {
            labs["supply_gaps"] = json!(gaps);
            if let Some(missing) = labs["missing"].as_object() {
                if missing.keys().all(|pack| gaps.iter().any(|gap| {
                    gap["pack"].as_str().is_some_and(|item| short(item) == pack.as_str())
                })) {
                    labs.as_object_mut().unwrap().shift_remove("fix");
                }
            }
        }
        o["lab"] = labs;
    }
    let mut r = Map::new();
    if truthy(&rs["current"]) {
        r.insert("cur".into(), rs["current"].clone());
        if let Some(p) = rs["progress"].as_f64() {
            r.insert("pct".into(), json!(py_round0(p * 100.0)));
        }
    }
    let q = rs.list_of("queue");
    if !q.is_empty() {
        r.insert("q".into(), json!(&q[..q.len().min(3)]));
    }
    if !rs["researched"].is_null() {
        r.insert("n".into(), rs["researched"].clone());
    }
    o["res"] = if r.is_empty() {
        json!("idle")
    } else {
        Json::Object(r)
    };
    let pw = &st["power"];
    let nets = pw.list_of("networks");
    o["pwr"] = if nets.is_empty() {
        json!("none")
    } else {
        json!({"sat":py_round0(at(pw,"satisfaction",1.0)*100.0),
        "nets":nets.len(),"low":nets.iter().filter(|n|at(n,"satisfaction",1.0)<0.85).count()})
    };
    let jobs = st.list_of("jobs");
    if !jobs.is_empty() {
        o["jobs"] = json!(jobs[jobs.len().saturating_sub(6)..]
            .iter()
            .map(|j| {
                let c = &j["counts"];
                let done = c["done"].as_i64().unwrap_or(0) + c["exists"].as_i64().unwrap_or(0);
                let total = j["total"].as_i64().unwrap_or(0);
                let mut row = vec![
                    j["id"].clone(),
                    j["state"].clone(),
                    json!(format!("{done}/{total}")),
                ];
                if let Some(m) = j["missing"].as_object().filter(|m| !m.is_empty()) {
                    let mut items: Vec<_> = m.iter().collect();
                    items.sort_by_key(|(_, v)| std::cmp::Reverse(v.as_i64().unwrap_or(0)));
                    row.push(Json::Object(
                        items
                            .into_iter()
                            .take(3)
                            .map(|(k, v)| (short(k).into(), v.clone()))
                            .collect(),
                    ));
                }
                row
            })
            .collect::<Vec<_>>());
    }
    if truthy(&ev) {
        o["ev"] = json!({"n":ev["pending"].as_i64().unwrap_or(0)});
        let w = ev.list_of("wake");
        if !w.is_empty() {
            o["ev"]["wake"] = json!(&w[..w.len().min(4)]);
        }
    }
    if !plans.is_empty() {
        o["plans"] = json!(plans);
    }
    if let Some(b) = bus {
        let rows: Vec<_> = b
            .lanes
            .iter()
            .map(|l| {
                let mut row = vec![
                    json!(short(&l.item)),
                    json!(py_round(l.supply, 1)),
                    json!(py_round(l.demand, 1)),
                ];
                let id = format!("lane{}", l.index);
                if let Some(s) = st.list_of("belts").iter().rfind(|x| x["id"] == id) {
                    row.push(json!(py_round0(at(s, "saturation", 0.0) * 100.0)));
                }
                row
            })
            .collect();
        let next = b
            .modules
            .iter()
            .map(|m| m.x + m.width)
            .max()
            .unwrap_or(b.x0)
            + b.slot_gap;
        o["bus"] = json!({"o":[b.x0,b.b],"lanes":rows,"slots":b.modules.len(),"next_x":next});
    }
    if let Some(p) = st["production"].as_object().filter(|p| !p.is_empty()) {
        o["prod"] = Json::Object(
            p.iter()
                .filter(|(_, v)| v.is_object())
                .map(|(k, v)| {
                    (
                        short(k).into(),
                        json!([py_round0(at(v, "made", 0.0)), py_round0(at(v, "used", 0.0))]),
                    )
                })
                .collect(),
        );
    }
    let agents = st.list_of("agents");
    if !agents.is_empty() {
        o["ag"] = json!(agents
            .iter()
            .take(3)
            .map(|a| {
                let p = &a["pos"];
                let mut row = vec![
                    a["id"].clone(),
                    a["state"].clone(),
                    a["task"].clone(),
                    json!([py_round0(at(p, "x", 0.0)), py_round0(at(p, "y", 0.0))]),
                ];
                if let Some(h) = a["health"].as_f64().filter(|&h| h < 1.0) {
                    row.push(json!(py_round0(h * 100.0)));
                }
                if let Some(s) = a["surface"]
                    .as_str()
                    .filter(|s| !s.is_empty() && *s != surface)
                {
                    row.push(json!(s));
                }
                row
            })
            .collect::<Vec<_>>());
    }
    fit(o, budget)
}

pub(super) fn run(rt: &Runtime) -> Result<Json> {
    let ctx = &rt.logistics;
    let surface = ctx.surface();
    let (items, budget) = {
        let s = ctx.s.read().unwrap();
        (s.key_items.clone(), s.dashboard_token_budget as usize)
    };
    let (bus, plans, starved, labs) =
        ctx.store
            .as_ref()
            .unwrap()
            .with_snapshot(Some(&surface), |snap| {
                let bus = snap
                    .district_data
                    .get(&snap.active_district)
                    .and_then(|x| x.get("bus_state"))
                    .and_then(|b| serde_json::from_value::<BusState>(b.clone()).ok());
                let plans = plan_rows(snap.plans.values()
                    .filter(|record| record.status != "abandoned")
                    .map(|record| &record.plan)
                    .collect());
                let starved: Vec<_> = lane_selection::starved_lanes(snap, None, None)
                    .into_iter()
                    .take(6)
                    .map(|l| json!([l.district_id, l.lane, l.item]))
                    .collect();
                (bus, plans, starved, lab_areas(snap))
            })?;
    let mut args = json!({"surface":surface,"items":items});
    if !labs.is_empty() {
        args["lab_areas"] = json!(labs);
        let mut sample_items = items.clone();
        for item in &ctx.data().lab_inputs {
            if !sample_items.contains(item) {
                sample_items.push(item.clone());
            }
        }
        args["items"] = json!(sample_items);
    }
    if let Some(b) = bus.as_ref().filter(|b| !b.lanes.is_empty()) {
        args["lanes"] = json!(b
            .lanes
            .iter()
            .map(|l| {
                let end = if l.has_key() { b.key_end(l) } else { b.end_x };
                let y = b.geom().lane_row(l.index);
                let pos: Vec<_> = (l.fc.max(end.saturating_sub(7))..end.saturating_sub(1))
                    .map(|x| json!({"x":x as f64+0.5,"y":y as f64+0.5}))
                    .collect();
                json!({"id":format!("lane{}",l.index),"positions":pos})
            })
            .collect::<Vec<_>>());
    }
    let mut state = ctx.bridge().call("get_state", args)?;
    if !labs.is_empty() {
        let gaps = ctx.store.as_ref().unwrap().with_snapshot(Some(&surface), |snap| {
            lab_supply_gaps(&state, snap)
        })?;
        if !gaps.is_empty() {
            state["lab_supply_gaps"] = json!(gaps);
        }
        if let Some(production) = state.get_mut("production").and_then(Json::as_object_mut) {
            production.retain(|item, _| items.contains(item));
        }
    }
    let mut res = compress(
        state,
        bus.as_ref(),
        rt.watcher.summary(),
        plans,
        budget,
    );
    if !starved.is_empty() {
        res["starved"] = json!(starved);
        res["starved_fix"]=json!("这些车道西端没人送料：plan_logistics(kind='supply_ports', spec={'plan_id': 用到它的计划})");
    }
    let (mode, free) = ctx.perception.build_policy();
    res["build_mode"] = json!(if mode.as_str() == "character" && free {
        "character_free"
    } else {
        mode.as_str()
    });
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_identifies_the_existing_lab_group_missing_the_fewest_packs() {
        let game = json!({"tick":42,"research":{"current":"advanced-oil-processing","progress":0},
            "lab_supply":[
                {"district":"another","plan":"p1","count":4,"ready":0,
                 "missing":{"logistic-science-pack":4,"chemical-science-pack":4}},
                {"district":"bus-sci5","plan":"p123","count":10,"ready":0,
                 "missing":{"chemical-science-pack":10}},
                {"district":"bus-research2","plan":"p71","count":8,"ready":0,
                 "missing":{"logistic-science-pack":8}}
            ]});
        let dashboard = compress(game, None, Json::Null, vec![], 500);
        assert_eq!(dashboard["lab"]["district"], "bus-research2");
        assert_eq!(dashboard["lab"]["missing"], json!({"green":8}));
        assert_eq!(dashboard["lab"]["fix"],
            "plan_logistics(kind='supply_ports', spec={'plan_id':'p71'})");
        assert_eq!(dashboard["lab"]["alternatives"][0]["supply_ports_plan"], "p123");
    }

    #[test]
    fn compress_preserves_important_signals_and_trims_in_order() {
        let st = json!({"tick":219600, "surface":"vulcanus","players":2,
            "research":{"current":"steel-processing","progress":0.42,"queue":["a","b","c","d"],"researched":7},
            "power":{"satisfaction":0.9,"networks":[{"satisfaction":1.0},{"satisfaction":0.8}]},
            "jobs":[{"id":3,"state":"done","total":6,"counts":{"done":5,"exists":1}}],
            "production":{"iron-plate":{"made":12.25,"used":0.0}}});
        let full = compress(st.clone(), None, json!({"pending":3}), vec![], 500);
        assert_eq!(full["t"], "1h01");
        assert_eq!(
            full["res"],
            json!({"cur":"steel-processing","pct":42,"q":["a","b","c"],"n":7})
        );
        assert_eq!(full["pwr"], json!({"sat":90,"nets":2,"low":1}));
        assert_eq!(full["jobs"], json!([[3, "done", "6/6"]]));
        assert_eq!(full["prod"]["fe"], json!([12, 0]));
        let compact = compress(st, None, json!({"pending":3}), vec![], 15);
        assert_eq!(compact, json!({"t":"1h01","surf":"vulcanus","trim":1}));
        assert!(tokens(&compact) <= 15);
    }
}
