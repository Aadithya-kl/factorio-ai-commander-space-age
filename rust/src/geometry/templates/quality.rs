use super::{
    base::{check_power, Layout, N, S},
    bots::{self, Equipment},
    platform::PROVIDER,
    sa_machines::{add_heat_pipes, ensure_connected_power},
};
use crate::core::{Error, Json, Result};
use crate::geometry::routers::robonet_geom::REQUESTER;
use crate::rules::{GameData, TechState};
use indexmap::IndexMap;
use serde_json::json;

const TIERS: [&str; 5] = ["normal", "uncommon", "rare", "epic", "legendary"];
const RECYCLER: &str = "recycler";
const RETURN_CHEST: &str = "active-provider-chest";
const RECOVERY: f64 = 0.25;

fn transition(from: usize, max: usize, chance: f64) -> [f64; 5] {
    let mut out = [0.0; 5];
    if from == max {
        out[from] = 1.0;
        return out;
    }
    out[from] = 1.0 - chance;
    let mut mass = chance;
    for (quality, rate) in out.iter_mut().enumerate().take(max + 1).skip(from + 1) {
        *rate = if quality == max { mass } else { mass * 0.9 };
        mass -= *rate;
    }
    out
}

struct Estimate {
    crafts: [f64; 5],
    recycles: [f64; 5],
    yield_: f64,
}

fn estimate(
    target: usize,
    max: usize,
    craft_chance: f64,
    recycle_chance: f64,
    bonus: f64,
    top_bonus: f64,
) -> Result<Estimate> {
    let mut next = [[0.0; 5]; 5];
    let mut keep = [0.0; 5];
    let mut recycled = [[0.0; 5]; 5];
    for i in 0..target {
        for (grade, p) in transition(i, max, craft_chance).into_iter().enumerate() {
            let made = (1.0 + bonus) * p;
            if grade >= target {
                keep[i] += made;
                continue;
            }
            recycled[i][grade] = made;
            for (output, p) in transition(grade, max, recycle_chance)
                .into_iter()
                .enumerate()
                .take(target + 1)
            {
                next[i][output] += made * p * RECOVERY;
            }
        }
    }
    let mut crafts = [0.0; 5];
    for grade in 0..target {
        let fresh = if grade == 0 { 1.0 } else { 0.0 };
        let feed = (0..grade).map(|i| crafts[i] * next[i][grade]).sum::<f64>() + fresh;
        let retained = 1.0 - next[grade][grade];
        if retained <= 1e-9 {
            return Err(Error::Command("品质回收回路的产能参数无法收敛".into()));
        }
        crafts[grade] = feed / retained;
    }
    crafts[target] = (0..target).map(|i| crafts[i] * next[i][target]).sum();
    let yield_ =
        (0..target).map(|i| crafts[i] * keep[i]).sum::<f64>() + crafts[target] * (1.0 + top_bonus);
    if !yield_.is_finite() || yield_ <= 1e-15 {
        return Err(Error::Command("选定插件无法制造目标品质".into()));
    }
    crafts.iter_mut().for_each(|amount| *amount /= yield_);
    let mut recycles = [0.0; 5];
    for grade in 0..target {
        recycles[grade] = (0..target).map(|i| crafts[i] * recycled[i][grade]).sum();
    }
    Ok(Estimate {
        crafts,
        recycles,
        yield_,
    })
}

pub(crate) fn build(
    spec: &Json,
    data: &GameData,
    tech: &TechState,
    surface: &str,
    kit: &Equipment,
) -> Result<Layout> {
    let recipe_name = spec["recipe"].as_str().unwrap_or_default();
    let recipe = data
        .recipes
        .get(recipe_name)
        .filter(|_| data.recipe_allowed_on(recipe_name, surface))
        .ok_or_else(|| Error::Command(format!("{recipe_name} 在 {surface} 无可用配方")))?;
    let recycler = data
        .machine_of(RECYCLER)
        .ok_or_else(|| Error::Command("品质循环需要回收机".into()))?;
    let [product] = recipe.products.as_slice() else {
        return Err(Error::Command("品质回路要求单一成品".into()));
    };
    if product.kind != "item"
        || product.amount <= 0.0
        || recipe.ingredients.is_empty()
        || recipe.ingredients.iter().any(|item| item.kind != "item")
    {
        return Err(Error::Command("品质回路需要纯固体原料和固体成品".into()));
    }
    let item = &product.name;
    if let Some(reverse) = data.recipes.get(&format!("{item}-recycling")) {
        if recipe.ingredients.iter().any(|ingredient| {
            !reverse
                .products
                .iter()
                .any(|p| p.kind == "item" && p.name == ingredient.name)
        }) {
            return Err(Error::Command(format!("{item} 的回收配方无法返还原料")));
        }
    }
    let grade = spec["target_quality"].as_str().unwrap_or("legendary");
    let target = TIERS
        .iter()
        .position(|name| *name == grade)
        .filter(|&index| index > 0)
        .ok_or_else(|| Error::Command("无效的目标品质".into()))?;
    let max = if tech.researched("legendary-quality") {
        4
    } else if tech.researched("epic-quality") {
        3
    } else {
        2
    };
    let max = max.max(target);
    let module_grade = spec["module_quality"].as_str().unwrap_or("normal");
    let module_bonus = match module_grade {
        "normal" => 1.0,
        "uncommon" => 1.3,
        "rare" => 1.6,
        "epic" => 1.9,
        "legendary" => 2.48,
        _ => return Err(Error::Command("无效的插件品质".into())),
    };
    let module = spec["quality_module"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            data.modules
                .iter()
                .filter(|(name, m)| m.category == "quality" && tech.recipe_enabled(name))
                .max_by_key(|(_, m)| m.tier)
                .map(|(name, _)| name.clone())
        })
        .ok_or_else(|| Error::Command("请解锁或指定可用的品质插件".into()))?;
    let effect = data
        .modules
        .get(&module)
        .filter(|m| m.category == "quality")
        .ok_or_else(|| Error::Command(format!("{module} 不是品质插件")))?;
    let chance: f64 = match module.as_str() {
        "quality-module" => 0.01,
        "quality-module-2" => 0.02,
        "quality-module-3" => 0.025,
        _ => return Err(Error::Command(format!("没有 {module} 的品质跃迁数据"))),
    };
    let valid = |name: &&str| {
        data.machine_of(name).is_some_and(|m| {
            m.module_slots > 0
                && data.module_fits(&module, name, Some(recipe_name))
                && m.energy == "electric"
                && data.conditions_met(&m.surface_conditions, surface)
                && recipe
                    .categories
                    .iter()
                    .any(|category| m.categories.contains(category))
        })
    };
    let candidates = [
        "electromagnetic-plant",
        "assembling-machine-3",
        "foundry",
        "cryogenic-plant",
        "assembling-machine-2",
        "chemical-plant",
        "electric-furnace",
        "centrifuge",
    ];
    let machine = if let Some(name) = spec["machine"].as_str() {
        valid(&name).then_some(name)
    } else {
        candidates
            .into_iter()
            .filter(valid)
            .find(|name| tech.entity_enabled(name, data))
            .or_else(|| candidates.into_iter().find(valid))
    }
    .ok_or_else(|| Error::Command(format!("没有可用的 {recipe_name} 品质制造机")))?;
    let m = data.machine_of(machine).expect("validated machine");
    let (w, h) = data.size_of(machine)?;
    let (rw, rh) = data.size_of(RECYCLER)?;
    let available: Vec<_> = data
        .modules
        .keys()
        .filter(|name| tech.recipe_enabled(name))
        .cloned()
        .collect();
    let top_modules = data.pick_modules(machine, Some(recipe_name), "prod", &available)?;
    let top_effect = data.effect(&top_modules, Some(machine), Some(recipe_name), &[], None, 0)?;
    let bonus = m.base_productivity + recipe.prod_bonus;
    let q = (chance * module_bonus * m.module_slots as f64).min(1.0);
    let rq = (chance * module_bonus * recycler.module_slots as f64).min(1.0);
    let work = estimate(target, max, q, rq, bonus, top_effect.productivity)?;
    let craft_s =
        m.speed * (1.0 + effect.speed * m.module_slots as f64).max(0.2) / recipe.time.max(0.05);
    let rec_s = recycler.speed * (1.0 + effect.speed * recycler.module_slots as f64).max(0.2)
        / (recipe.time / 16.0).max(0.05);
    let target_rate = spec["target_rate"].as_f64().unwrap_or(0.05);
    let output_cap = spec["output_cap"].as_i64().unwrap_or(50);
    let inputs: IndexMap<_, _> = recipe
        .ingredients
        .iter()
        .map(|ingredient| {
            (
                ingredient.name.clone(),
                (ingredient.amount * (15.0 * craft_s).max(4.0)).ceil() as i64,
            )
        })
        .collect();
    let mut layout = Layout {
        name: format!("quality:{item}:{grade}"),
        ..Default::default()
    };
    let (mut x, mut nc, mut nr) = (0, 0, 0);
    let mut crafters = IndexMap::new();
    let mut recyclers = IndexMap::new();
    for (index, tier) in TIERS.iter().copied().enumerate().take(target + 1) {
        let top = index == target;
        let speed = if top {
            m.speed * top_effect.speed_mult() / recipe.time.max(0.05)
        } else {
            craft_s
        };
        let c = (work.crafts[index] * target_rate / product.amount / speed).ceil() as i64;
        let r = (work.recycles[index] * target_rate / rec_s).ceil() as i64;
        if c > 6 || r > 6 {
            layout.warnings.push(format!(
                "{tier} 档达到每档 6 台的上限，实际目标产率需要更大的布局"
            ));
        }
        let c = c.clamp(1, 6);
        let r = if top { 0 } else { r.clamp(1, 6) };
        crafters.insert(tier, c);
        if !top {
            recyclers.insert(tier, r);
        }
        nc += c;
        nr += r;
        for k in 0..c {
            let cx = x + k * (w + 2);
            layout.place_with(data, REQUESTER, cx, 0, N, "quality-input", |e| {
                e.req = Some(inputs.clone());
                e.quality = Some(tier.into());
                e.trash_unreq = true;
            })?;
            layout.place(data, &kit.inserter, cx, 1, N, "quality-input")?;
            layout.place_with(data, machine, cx, 2, N, "quality-crafter", |e| {
                e.recipe = Some(recipe_name.into());
                e.quality = Some(tier.into());
                e.modules = Some(if top {
                    top_modules.clone()
                } else {
                    vec![module.clone(); m.module_slots as usize]
                });
                if !top && module_grade != "normal" {
                    e.module_quality = Some(module_grade.into());
                }
            })?;
            for (dx, is_output) in [(0, true), (1, false)] {
                if top && !is_output {
                    continue;
                }
                let role = if is_output {
                    "quality-output"
                } else {
                    "quality-return"
                };
                layout.place_with(data, &kit.inserter, cx + dx, h + 2, N, role, |e| {
                    e.filter = Some(item.clone());
                    e.quality = Some(grade.into());
                    e.quality_comparator = Some(if is_output { "≥" } else { "<" }.into());
                    if is_output {
                        e.lcond = Some((item.clone(), "<".into(), output_cap));
                    }
                })?;
                layout.place(
                    data,
                    if is_output { PROVIDER } else { RETURN_CHEST },
                    cx + dx,
                    h + 3,
                    N,
                    role,
                )?;
            }
        }
        for k in 0..r {
            let rx = x + k * (rw + 1);
            let y = h + 5;
            layout.place_with(data, REQUESTER, rx, y, N, "quality-recycle-input", |e| {
                e.req = Some(IndexMap::from([(
                    item.clone(),
                    (rec_s * 15.0).ceil().max(10.0) as i64,
                )]));
                e.quality = Some(tier.into());
                e.trash_unreq = true;
            })?;
            layout.place_with(
                data,
                &kit.inserter,
                rx,
                y + 1,
                N,
                "quality-recycle-input",
                |e| {
                    e.filter = Some(item.clone());
                    e.quality = Some(tier.into());
                },
            )?;
            layout.place_with(data, RECYCLER, rx, y + 2, S, "quality-recycler", |e| {
                e.modules = Some(vec![module.clone(); recycler.module_slots as usize]);
                if module_grade != "normal" {
                    e.module_quality = Some(module_grade.into());
                }
            })?;
            layout.place(data, RETURN_CHEST, rx, y + 2 + rh, N, "quality-recovered")?;
        }
        x += (c * (w + 2)).max(r * (rw + 1)) + 1;
    }
    let rates = |counts: &[f64; 5]| {
        TIERS
            .iter()
            .take(target + 1)
            .zip(counts.iter())
            .map(|(&name, &rate)| (name, rate))
            .collect::<IndexMap<_, _>>()
    };
    layout.info = crate::world::store::map_from(json!({
        "kind":"quality_upcycle","recipe":recipe_name,"product":item,"machine":machine,
        "target_quality":grade,"target_rate":target_rate,"output_cap":output_cap,"quality_module":module,
        "module_quality":module_grade,
        "isolated":true,"raw_input_multiplier":1.0/work.yield_,"crafter_counts":crafters,
        "recycler_counts":recyclers,"estimate":{"yield_per_raw_craft":work.yield_,
            "craft_quality_chance":q,"recycle_quality_chance":rq,
            "crafts_per_target":rates(&work.crafts),"recycles_per_target":rates(&work.recycles)},
        "machine_kw":(nc as f64 * m.power_w.unwrap_or_default()
            + nr as f64 * recycler.power_w.unwrap_or_default()) / 1000.0
    }));
    if spec["include_roboport"] != false {
        bots::finish(layout, &[], data, kit, None)
    } else {
        ensure_connected_power(&mut layout, data, &kit.pole)?;
        if !check_power(&layout, data, &[]).ok() {
            return Err(Error::Command("品质洗炼区电网无法完整覆盖".into()));
        }
        if kit.aquilo {
            layout = add_heat_pipes(&layout, data)?;
        }
        layout
            .warnings
            .push("该布局需要外部物流网覆盖所有请求箱与供货箱".into());
        Ok(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_quality_transition_preserves_probability() {
        for from in 0..5 {
            let row = transition(from, 4, 0.1);
            assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-12);
            assert!(row[..from].iter().all(|&v| v == 0.0));
        }
        let legendary = estimate(4, 4, 0.1, 0.1, 0.5, 0.5).unwrap();
        let uncommon = estimate(1, 4, 0.1, 0.1, 0.5, 0.5).unwrap();
        assert!(legendary.yield_ < uncommon.yield_);
    }
}
