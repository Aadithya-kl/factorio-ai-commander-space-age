use super::{district, plan_run, planning};
use crate::core::{BuildMode, Error, Json, JsonExt, Result};
use crate::geometry::templates::{
    base::Layout,
    bots::{self, Cell, Equipment},
};
use crate::logistics::LogisticsContext;
use crate::rules::{GameData, TechState};
use crate::world::PlanStep;
use serde_json::json;
use std::collections::{BTreeSet, HashSet};

const EARLY: &[&str] = &[
    "transport-belt",
    "underground-belt",
    "splitter",
    "inserter",
    "long-handed-inserter",
    "small-electric-pole",
    "medium-electric-pole",
    "assembling-machine-1",
    "stone-furnace",
    "electric-mining-drill",
    "gun-turret",
    "stone-wall",
    "firearm-magazine",
    "repair-pack",
    "pipe",
    "pipe-to-ground",
    "landfill",
    "passive-provider-chest",
    "storage-chest",
];

const MID: &[&str] = &[
    "fast-transport-belt",
    "fast-underground-belt",
    "fast-splitter",
    "fast-inserter",
    "long-handed-inserter",
    "bulk-inserter",
    "medium-electric-pole",
    "big-electric-pole",
    "assembling-machine-2",
    "steel-furnace",
    "chemical-plant",
    "electric-mining-drill",
    "gun-turret",
    "laser-turret",
    "stone-wall",
    "piercing-rounds-magazine",
    "radar",
    "repair-pack",
    "pipe",
    "pipe-to-ground",
    "pump",
    "storage-tank",
    "landfill",
    "rail",
    "rail-signal",
    "rail-chain-signal",
    "train-stop",
    "roboport",
    "logistic-robot",
    "construction-robot",
    "requester-chest",
    "passive-provider-chest",
    "storage-chest",
    "buffer-chest",
];

const LATE: &[&str] = &[
    "assembling-machine-3",
    "electric-furnace",
    "substation",
    "flamethrower-turret",
    "gate",
    "uranium-rounds-magazine",
    "cliff-explosives",
    "heat-pipe",
    "active-provider-chest",
    "beacon",
    "solar-panel",
    "accumulator",
];

const SPACE_AGE: &[&str] = &[
    "stack-inserter",
    "electromagnetic-plant",
    "cryogenic-plant",
    "recycler",
    "rocket-turret",
    "lightning-rod",
    "space-platform-foundation",
    "heating-tower",
    "rail-ramp",
    "rail-support",
];

fn cell_spec(
    data: &GameData,
    tech: &TechState,
    surface: &str,
    product: &str,
    raw: &Json,
) -> Result<Cell> {
    let valid_recipe = |name: &str, recipe: &crate::rules::gamedata::Recipe| {
        data.recipe_allowed_on(name, surface)
            && recipe
                .products
                .iter()
                .any(|item| item.name == product && item.kind == "item")
            && !recipe.ingredients.is_empty()
            && recipe
                .ingredients
                .iter()
                .chain(&recipe.products)
                .all(|item| item.kind == "item")
            && !recipe.categories.iter().any(|category| {
                matches!(
                    category.as_str(),
                    "recycling" | "recycling-or-hand-crafting"
                )
            })
    };
    let recipe = data
        .recipes
        .get(product)
        .filter(|r| valid_recipe(product, r))
        .or_else(|| data.recipes.values().find(|r| valid_recipe(&r.name, r)))
        .ok_or_else(|| Error::Command(format!("{product} 在 {surface} 没有纯固体制造配方")))?;
    let machines = [
        "assembling-machine-3",
        "assembling-machine-2",
        "assembling-machine-1",
        "electromagnetic-plant",
        "biochamber",
        "foundry",
        "cryogenic-plant",
        "chemical-plant",
        "centrifuge",
        "electric-furnace",
        "steel-furnace",
        "stone-furnace",
    ];
    let compatible = |name: &&str| {
        data.machine_of(name).is_some_and(|m| {
            m.size.0 >= 3
                && m.size.1 >= 3
                && data.conditions_met(&m.surface_conditions, surface)
                && recipe
                    .categories
                    .iter()
                    .any(|category| m.categories.contains(category))
        }) && (raw["beacons"].as_i64().unwrap_or_default() == 0 || data.can_beacon(name))
    };
    let machine = machines
        .iter()
        .copied()
        .filter(compatible)
        .find(|name| tech.entity_enabled(name, data))
        .or_else(|| machines.iter().copied().find(compatible))
        .ok_or_else(|| Error::Command(format!("没有可制作 {product} 的机器人设备")))?;
    Ok(Cell {
        recipe: recipe.name.clone(),
        product: product.into(),
        machine: machine.into(),
        rate: raw["rate"].as_f64().unwrap_or(0.5),
        stock_limit: raw["stock_limit"]
            .as_i64()
            .unwrap_or_else(|| bots::default_stock(product, data)),
        quality: raw["quality"]
            .as_str()
            .filter(|&q| q != "normal")
            .map(str::to_owned),
    })
}

fn mall(
    data: &GameData,
    tech: &TechState,
    surface: &str,
    spec: &Json,
    kit: &Equipment,
) -> Result<Layout> {
    let tier = spec["tier"].as_str().unwrap_or("mid");
    let predefined: Vec<_> = match tier {
        "early" => EARLY.to_vec(),
        "mid" => MID.to_vec(),
        "late" => MID.iter().chain(LATE).copied().collect(),
        "space_age" => MID.iter().chain(LATE).chain(SPACE_AGE).copied().collect(),
        _ => return Err(Error::Command(format!("未知机器人商业街档位 {tier}"))),
    };
    let selected = spec["items"].as_array().filter(|v| !v.is_empty());
    let requested: Vec<_> = selected
        .map(|items| items.iter().filter_map(Json::as_str).collect())
        .unwrap_or(predefined);
    let cols = spec["cols"].as_i64().unwrap_or(8);
    if !(1..=16).contains(&cols) || requested.len() > 64 {
        return Err(Error::Command(
            "机器人商业街支持 1–16 列、最多 64 个工位".into(),
        ));
    }
    let mut seen = HashSet::new();
    let mut bands = BTreeSet::new();
    let mut stations = Vec::new();
    let mut layout = Layout {
        name: format!("bot_mall:{tier}"),
        ..Default::default()
    };
    let mut kw = 0.0;
    for name in requested.into_iter().filter(|p| seen.insert(*p)) {
        let cell = match cell_spec(data, tech, surface, name, &Json::Null) {
            Ok(cell) => cell,
            Err(err) if selected.is_some() => return Err(err),
            Err(_) => {
                layout
                    .warnings
                    .push(format!("跳过当前表面无兼容配方的工位 {name}"));
                continue;
            }
        };
        let index = stations.len() as i64;
        let band = 16 * (index / cols);
        bands.insert(band);
        let unit = bots::cell(&cell, Some(1), kit, data)?;
        kw += unit.info["machine_kw"].as_f64().unwrap_or_default();
        layout
            .entities
            .extend(unit.moved(10 * (index % cols), band + 5).entities);
        stations.push(name);
    }
    layout.info = district::map(json!({"kind":"bot_mall","tier":tier,"items":stations,
        "machines":stations.len(),"machine_kw":kw}));
    let feeder = (spec["include_feeder"] == true).then(|| {
        (
            spec["logistic_target"].as_i64().unwrap_or(200),
            spec["construction_target"].as_i64().unwrap_or(100),
        )
    });
    bots::finish(
        layout,
        &bands.into_iter().collect::<Vec<_>>(),
        data,
        kit,
        feeder,
    )
}

pub(crate) fn plan(ctx: &LogisticsContext, goal: &str, spec: &Json, wait: bool) -> Result<Json> {
    let surface = ctx.surface();
    let store = district::store(ctx)?;
    let _lock = store.lock_game_mutation(Some(&surface))?;
    ctx.perception.ensure_live()?;
    let data = ctx.data();
    let tech = ctx.tech();
    let beacons = match goal {
        "high_beacon" => spec["beacons_per_machine"].as_u64().unwrap_or(8) as usize,
        "molten_foundry" => spec["beacons_per_machine"].as_u64().unwrap_or(0) as usize,
        _ => match spec["beacons"].as_i64().unwrap_or(0) {
            0 => 0,
            1 => 1,
            _ => 4,
        },
    };
    let available: Vec<_> = data
        .modules
        .keys()
        .filter(|name| tech.recipe_enabled(name))
        .cloned()
        .collect();
    let mut beacon_modules = if beacons > 0 {
        data.pick_beacon_modules(&available, "speed")
    } else {
        vec![]
    };
    if beacons > 0 && beacon_modules.is_empty() {
        beacon_modules =
            data.pick_beacon_modules(&data.modules.keys().cloned().collect::<Vec<_>>(), "speed");
    }
    let kit = Equipment {
        inserter: tech.best("inserter", &data, None),
        pole: if tech.entity_enabled("medium-electric-pole", &data)
            && data.poles.contains_key("medium-electric-pole")
        {
            "medium-electric-pole".into()
        } else {
            tech.best("pole", &data, None)
        },
        beacons,
        beacon_modules,
        aquilo: crate::rules::surface_ctx::planet_profile(&surface).requires_heat,
    };
    let (product, rate, layout) = if goal == "bot_cell" {
        let product = spec["product"].as_str().unwrap_or_default();
        let cell = cell_spec(&data, &tech, &surface, product, spec)?;
        let layout = bots::cell(&cell, None, &kit, &data)?;
        (
            format!("bot:{product}"),
            cell.rate,
            bots::finish(layout, &[], &data, &kit, None)?,
        )
    } else if goal == "quality_upcycle" {
        let layout =
            crate::geometry::templates::quality::build(spec, &data, &tech, &surface, &kit)?;
        let item = layout.info["product"]
            .as_str()
            .expect("quality layout product");
        let grade = layout.info["target_quality"]
            .as_str()
            .expect("quality layout target");
        let rate = layout.info["target_rate"]
            .as_f64()
            .expect("quality layout rate");
        (format!("quality:{item}:{grade}"), rate, layout)
    } else if matches!(goal, "high_beacon" | "molten_foundry") {
        let layout = crate::geometry::templates::production_blocks::build(
            goal, spec, &data, &tech, &surface, &kit,
        )?;
        let product = layout.info["product"]
            .as_str()
            .expect("manufacturing layout product");
        let rate = layout.info["rate"]
            .as_f64()
            .expect("manufacturing layout rate");
        (format!("{goal}:{product}"), rate, layout)
    } else {
        (
            format!("mall:{}", spec["tier"].as_str().unwrap_or("mid")),
            0.0,
            mall(&data, &tech, &surface, spec, &kit)?,
        )
    };
    let report = json!(layout.info);
    let size = layout.size();
    let existing = store.plans(Some(&surface))?;
    let mut planned_spec = spec.as_object().cloned().unwrap_or_default();
    planned_spec.remove("build");
    planned_spec.remove("build_mode");
    let request = json!({"goal":goal,"spec":planned_spec});
    let previous = existing.values().find(|p| {
        p.plan.district_id == ctx.active_district_id()
            && p.plan
                .steps
                .iter()
                .any(|s| s.params.get("_bot_request") == Some(&request))
    });
    let mut out = if let Some(p) = previous {
        p.plan.brief()
    } else {
        let mut plan = planning::new_plan(ctx, &product, rate, &existing);
        let uses_bots = layout.entities.iter().any(|e| e.name == "requester-chest");
        let recipes: Vec<_> = layout
            .entities
            .iter()
            .flat_map(|e| e.recipe.iter().chain(e.modules.iter().flatten()).cloned())
            .collect();
        let mut power_kw = layout
            .info
            .get("machine_kw")
            .and_then(Json::as_f64)
            .unwrap_or_default();
        power_kw += layout
            .entities
            .iter()
            .map(|e| match e.name.as_str() {
                "roboport" => 500.0,
                "beacon" => 480.0,
                "fast-inserter" => 58.8,
                "inserter" => 14.7,
                _ => 0.0,
            })
            .sum::<f64>();
        let title = match goal {
            "high_beacon" => "建造高插件塔生产区",
            "molten_foundry" => "建造熔融金属生产区",
            "quality_upcycle" => "建造品质循环生产区",
            _ => "建造机器人生产区",
        };
        planning::add_layout(ctx, &mut plan, "detached_factory", title, layout)?;
        let step = plan.steps.last_mut().expect("robot layout");
        let path = tech.path_for_recipes(&recipes);
        step.research.extend(path.techs);
        let mut required = if uses_bots {
            vec!["logistic-robotics".into(), "logistic-system".into()]
        } else {
            vec![]
        };
        if goal == "quality_upcycle" {
            for (tier, research) in [("epic", "epic-quality"), ("legendary", "legendary-quality")] {
                if (spec["target_quality"] == tier || spec["module_quality"] == tier)
                    && tech.techs.contains_key(research)
                {
                    required.push(research.into());
                }
            }
        }
        let missing = tech.path_for_techs(&required);
        step.research.extend(missing.techs);
        step.research.sort();
        step.research.dedup();
        step.power_kw = power_kw;
        step.params.insert("_bot_request".into(), request);
        plan.power_kw = power_kw;
        plan.research = tech.path_for_techs(&step.research);
        if !plan.research.techs.is_empty() {
            let mut needs = PlanStep::new("research", "research", "排队机器人生产前置科技");
            needs
                .params
                .insert("techs".into(), json!(plan.research.techs));
            plan.steps.insert(0, needs);
        }
        if matches!(goal, "high_beacon" | "molten_foundry") {
            super::fluid_step::append_surface_feeds(&mut plan, &surface, &data, true)?;
        }
        planning::persist(ctx, plan)?
    };
    out["kind"] = json!(if goal == "mall" { "bot_mall" } else { goal });
    out["size"] = json!(size);
    out["layout_info"] = report.clone();
    if goal == "quality_upcycle" {
        for key in [
            "recipe",
            "machine",
            "target_quality",
            "target_rate",
            "output_cap",
            "isolated",
            "raw_input_multiplier",
            "crafter_counts",
            "recycler_counts",
            "estimate",
        ] {
            out[key] = report[key].clone();
        }
    }
    if matches!(goal, "high_beacon" | "molten_foundry") {
        for key in [
            "recipe",
            "machine",
            "mode",
            "source",
            "feeding",
            "machines",
            "beacons",
            "beacons_per_machine",
            "coverage_ok",
        ] {
            out[key] = report[key].clone();
        }
    }
    if spec["build"] == true {
        let id = out["id"].as_str().expect("persisted robot plan").to_owned();
        let record = plan_run::record(ctx, &id)?;
        let run = plan_run::run_locked(
            ctx,
            record,
            plan_run::Options {
                mode: spec["build_mode"].as_str().and_then(BuildMode::parse),
                max_steps: 128,
                timeout: 600.0,
                wait,
            },
        )?;
        out["built"] = json!(run.list_of("left").is_empty() && run["ok"] != false);
        for key in ["plan", "ok", "in_progress", "left"] {
            if let Some(value) = run.get(key) {
                out[key] = value.clone();
            }
        }
        out["run"] = run;
    }
    Ok(out)
}
