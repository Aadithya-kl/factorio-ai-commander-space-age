//! 给 AI 已建的机器补装插件。分组数据用 JSON 承载。

use crate::core::utils::{as_f64, as_str_lossy, py_round, truthy, Json, JsonExt, Map, Result};
use crate::rules::gamedata::GameData;
use indexmap::IndexMap;
use serde_json::{json, Value};

pub const STARVED: f64 = 0.2;
pub const BLOCKED: f64 = 0.2;
pub const TIE: f64 = 0.01;
pub const DEFICIT: f64 = 0.05;
pub const MIN_GAIN: f64 = 0.02;
pub const POLICIES: [&str; 4] = ["auto", "speed", "prod", "efficiency"];

/// 多次 module_targets 采样 → 按 (配方/矿, 机器名) 分组。
pub fn group_targets(samples: &[Vec<Json>]) -> IndexMap<String, Map> {
    let mut groups: IndexMap<String, Map> = IndexMap::new();
    let Some(last) = samples.last() else { return groups };
    let mut status: IndexMap<String, IndexMap<String, i64>> = IndexMap::new();
    for t in last {
        let key = format!("{}|{}", t.string_or("k", ""), t.string_or("n", ""));
        let g = groups.entry(key.clone()).or_insert_with(|| {
            let mut m = Map::new();
            m.insert("key".into(), t.key("k").cloned().unwrap_or(Value::Null));
            m.insert("machine".into(), t.key("n").cloned().unwrap_or(Value::Null));
            m.insert("recipe".into(), t.key("r").cloned().unwrap_or(Value::Null));
            m.insert("type".into(), t.key("t").cloned().unwrap_or(Value::Null));
            m.insert("ents".into(), json!([]));
            m.insert("w".into(), json!(t.opt("w").filter(|v| truthy(v)).and_then(as_f64).unwrap_or(0.0)));
            m
        });
        g.get_mut("ents").unwrap().as_array_mut().unwrap().push(t.clone());
        status.entry(key).or_default();
    }
    let mut pos_key: std::collections::HashMap<(String, String, String), String> = Default::default();
    for t in last {
        pos_key.insert((t.string_or("n", ""), t.string_or("x", ""), t.string_or("y", "")), format!("{}|{}", t.string_or("k", ""), t.string_or("n", "")));
    }
    for smp in samples {
        for t in smp {
            if let Some(k) = pos_key.get(&(t.string_or("n", ""), t.string_or("x", ""), t.string_or("y", ""))) {
                *status.entry(k.clone()).or_default().entry(t.string_or("s", "")).or_insert(0) += 1;
            }
        }
    }
    for (k, g) in groups.iter_mut() {
        let st = status.get(k).cloned().unwrap_or_default();
        let tot = st.values().sum::<i64>().max(1) as f64;
        let share: Map = st.iter().map(|(s, v)| (s.clone(), json!(*v as f64 / tot))).collect();
        g.insert("status".into(), json!(st));
        g.insert("share".into(), Value::Object(share));
        let ents: Vec<Json> = g["ents"].as_array().cloned().unwrap_or_default();
        let mut cnt: IndexMap<Vec<String>, i64> = IndexMap::new();
        for e in &ents {
            let mo: Vec<String> = e.list_of("mo").iter().map(as_str_lossy).collect();
            *cnt.entry(mo).or_insert(0) += 1;
        }
        let top = cnt.iter().max_by(|a, b| a.1.cmp(b.1).then(std::cmp::Ordering::Greater)).map(|(k, _)| k.clone()).unwrap_or_default();
        // most_common：同票时取先出现的（max_by 遇相等取后者，用 Greater 让前者胜）
        let top = {
            let best = cnt.values().copied().max().unwrap_or(0);
            cnt.iter().find(|(_, v)| **v == best).map(|(k, _)| k.clone()).unwrap_or(top)
        };
        let cur: Vec<String> = if top.iter().any(|m| !m.is_empty()) { top } else { vec![] };
        g.insert("current".into(), json!(cur));
        g.insert("n".into(), json!(ents.len()));
    }
    groups
}

fn product(g: &Map, data: &GameData) -> Option<String> {
    let r = g.get("recipe").map(as_str_lossy).unwrap_or_default();
    if let Some(rr) = data.recipes.get(&r) {
        return rr.products.first().map(|p| p.name.clone());
    }
    let key = g.get("key").map(as_str_lossy).unwrap_or_default();
    key.strip_prefix("mine:").map(|s| s.to_string())
}

fn share_of(g: &Map, k: &str) -> f64 {
    g.get("share").and_then(|s| s.key(k)).and_then(as_f64).unwrap_or(0.0)
}

/// 按产量统计给各组标上 supply / short / no_pull。
pub fn flow_limits(groups: &mut IndexMap<String, Map>, data: &GameData, made: &IndexMap<String, f64>, used: &IndexMap<String, f64>) {
    let mut eats: IndexMap<String, Vec<String>> = IndexMap::new();
    for (gk, g) in groups.iter() {
        let r = g.get("recipe").map(as_str_lossy).unwrap_or_default();
        if let Some(rr) = data.recipes.get(&r) {
            for ing in &rr.ingredients {
                eats.entry(ing.name.clone()).or_default().push(gk.clone());
            }
        }
    }
    for (item, cons) in &eats {
        let u = used.get(item).copied().unwrap_or(0.0);
        let Some(m) = made.get(item).copied() else { continue };
        if u <= 0.0 {
            continue;
        }
        let ratio = m / u;
        if ratio < 1.0 - DEFICIT {
            for gk in cons {
                let g = groups.get_mut(gk).unwrap();
                let s = g.get("supply").and_then(as_f64).unwrap_or(1.0).min(ratio);
                g.insert("supply".into(), json!(s));
                let sh = g.entry("short").or_insert(json!([]));
                sh.as_array_mut().unwrap().push(json!(item));
            }
        }
    }
    let keys: Vec<String> = groups.keys().cloned().collect();
    for gk in keys {
        let p = product(&groups[&gk], data).unwrap_or_default();
        let cons = eats.get(&p).cloned().unwrap_or_default();
        if !cons.is_empty()
            && !cons.iter().any(|ck| {
                let c = &groups[ck];
                share_of(c, "starved") >= STARVED || c.get("short").map(|s| crate::core::utils::lua_list(s).iter().any(|x| as_str_lossy(x) == p)).unwrap_or(false)
            })
        {
            groups.get_mut(&gk).unwrap().insert("no_pull".into(), json!(true));
        }
    }
}

pub fn compatible(cur: &[String], want: &[String], data: &GameData) -> bool {
    for (i, c) in cur.iter().enumerate() {
        if c.is_empty() {
            continue;
        }
        if i >= want.len() {
            return false;
        }
        match (data.modules.get(c), data.modules.get(&want[i])) {
            (Some(a), Some(b)) if a.category == b.category && b.tier >= a.tier => {}
            _ => return false,
        }
    }
    true
}

pub fn candidates(data: &GameData, machine: &str, recipe: Option<&str>, policy: &str, available: &[String]) -> Vec<Vec<String>> {
    let slots = data.machine_of(machine).map(|m| m.module_slots).unwrap_or(0);
    if slots <= 0 {
        return vec![];
    }
    let slots = slots as usize;
    let fit = |cat: &str| data.best_module(cat, available).filter(|m| data.module_fits(m, machine, recipe));
    let (s, p, e) = (fit("speed"), fit("productivity"), fit("efficiency"));
    match policy {
        "speed" => return s.map(|m| vec![vec![m; slots]]).unwrap_or_default(),
        "efficiency" => return e.map(|m| vec![vec![m; slots]]).unwrap_or_default(),
        "prod" => {
            if let Some(m) = p {
                return vec![vec![m; slots]];
            }
            return s.map(|m| vec![vec![m; slots]]).unwrap_or_default();
        }
        _ => {}
    }
    let mut out = Vec::new();
    for k in 0..=slots {
        if k > 0 && p.is_none() {
            break;
        }
        if slots - k > 0 && s.is_none() {
            continue;
        }
        let mut v = vec![p.clone().unwrap_or_default(); k];
        v.extend(vec![s.clone().unwrap_or_default(); slots - k]);
        out.push(v);
    }
    out
}

fn effective_out_mult(data: &GameData, recipe: Option<&str>, prod: f64) -> f64 {
    let Some(r) = recipe.and_then(|r| data.recipes.get(r)) else { return 1.0 + prod };
    if r.catalyst_out.is_empty() || r.products.is_empty() {
        return 1.0 + prod;
    }
    let primary = &r.products[0].name;
    let base = r.gross(0.0).get(primary).copied().unwrap_or(0.0);
    if base <= 0.0 {
        return 1.0 + prod;
    }
    r.gross(prod).get(primary).copied().unwrap_or(base) / base
}

fn eff(data: &GameData, mods: &[String], machine: &str, recipe: Option<&str>) -> Result<(f64, f64, f64)> {
    let m: Vec<String> = mods.iter().filter(|x| !x.is_empty()).cloned().collect();
    let mach = if data.machine_of(machine).is_some() { Some(machine) } else { None };
    let e = data.effect(&m, mach, recipe, &[], None, 0)?;
    Ok((e.speed_mult(), effective_out_mult(data, recipe, e.productivity), e.power_mult()))
}

fn pct_signed(x: f64) -> String {
    let v = x * 100.0;
    format!("{}{:.0}%", if v >= 0.0 { "+" } else { "" }, v)
}

/// 一组的决定：{want, rel, why, delta_w}；want 为空表示不装。
pub fn decide(g: &Map, data: &GameData, policy: &str, available: &[String]) -> Result<Json> {
    let machine = g.get("machine").map(as_str_lossy).unwrap_or_default();
    let recipe_s = g.get("recipe").filter(|v| !v.is_null()).map(as_str_lossy);
    let recipe = recipe_s.as_deref();
    let Some(mspec) = data.machine_of(&machine).filter(|m| m.module_slots > 0) else {
        return Ok(json!({"want": [], "why": "没有插件槽"}));
    };
    if share_of(g, "depleted") > 0.5 {
        return Ok(json!({"want": [], "why": "矿采完了"}));
    }
    if share_of(g, "power") > 0.3 {
        return Ok(json!({"want": [], "why": "缺电"}));
    }
    let cur: Vec<String> = g.get("current").map(|v| crate::core::utils::lua_list(v).iter().map(as_str_lossy).collect()).unwrap_or_default();
    let (sm0, om0, pm0) = eff(data, &cur, &machine, recipe)?;
    let w = share_of(g, "working");
    let starved = share_of(g, "starved") >= STARVED;
    let blocked = share_of(g, "blocked") >= BLOCKED;
    let supply = g.get("supply").and_then(as_f64).unwrap_or(1.0).min(1.0);
    let short = supply < 1.0;
    let no_pull = g.get("no_pull").map(truthy).unwrap_or(false);
    let lim = if starved || short { sm0 * w * supply } else { f64::INFINITY };
    let dem = if blocked || no_pull { sm0 * w * om0 } else { f64::INFINITY };
    let predict = |sm: f64, om: f64| (sm.min(lim) * om).min(dem);
    let base = predict(sm0, om0);
    let mut best: Option<(f64, f64, f64)> = None;
    let mut pick: Vec<String> = vec![];
    for want in candidates(data, &machine, recipe, policy, available) {
        let prefix: Vec<String> = cur.iter().take(want.len()).cloned().collect();
        if !compatible(&cur, &want, data) || want == prefix {
            continue;
        }
        let (sm, om, pm) = eff(data, &want, &machine, recipe)?;
        let out = predict(sm, om);
        let take = match best {
            None => true,
            Some(b) => out > b.0 * (1.0 + TIE) || (out >= b.0 * (1.0 - TIE) && (om, -pm) > (b.1, b.2)),
        };
        if take {
            best = Some((out, om, -pm));
            pick = want;
        }
    }
    let shorts: Vec<String> = g.get("short").map(|s| crate::core::utils::lua_list(s).iter().map(as_str_lossy).collect()).unwrap_or_default();
    let state = if starved {
        "缺料".to_string()
    } else if short {
        format!("原料不够（{} 只有需求的 {:.0}%，在吃库存）", shorts.join("、"), supply * 100.0)
    } else if blocked {
        "堵料".into()
    } else if no_pull {
        "下游不缺".into()
    } else {
        "满负荷".into()
    };
    let Some((out, _om, _)) = best else {
        return Ok(json!({"want": [], "why": if !cur.is_empty() { "已经装好" } else { "没有可用的插件" }, "state": state}));
    };
    if base > 0.0 && out < base * (1.0 - 1e-3) {
        return Ok(json!({"want": [], "why": format!("会降产（{}）", pct_signed(out / base - 1.0)), "state": state}));
    }
    let rel = if base > 0.0 && base.is_finite() { out / base - 1.0 } else { 0.0 };
    if policy == "auto" && rel < MIN_GAIN {
        return Ok(json!({"want": [], "why": format!("不增产（{}）", pct_signed(rel)), "state": state}));
    }
    let (sm, om, pm) = eff(data, &pick, &machine, recipe)?;
    let n = g.get("n").and_then(as_f64).unwrap_or(0.0);
    let gw = g.get("w").and_then(as_f64).unwrap_or(0.0);
    let delta_w = if mspec.energy == "electric" { gw * (pm - pm0) * n } else { 0.0 };
    Ok(json!({"want": pick, "rel": rel, "state": state, "speed_x": py_round(sm / sm0, 3), "out_x": py_round(om / om0, 3), "delta_w": delta_w, "why": ""}))
}
