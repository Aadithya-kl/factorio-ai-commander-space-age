use super::{
    base::{add, check_power, opposite, Entity, Layout, Port, E, N, S, W},
    bots::{self, Equipment},
    fluids::{check_sa_fluids, fluid_role, sa_fluid_boxes, PTG},
    platform::PROVIDER,
    sa_machines::{add_heat_pipes, build_foundry_row, ensure_connected_power, SaSpec},
};
use crate::core::{Error, Json, Result, Tile};
use crate::geometry::routers::robonet_geom::REQUESTER;
use crate::rules::{gamedata::Recipe, GameData, TechState};
use indexmap::IndexMap;
use serde_json::json;
use std::collections::HashSet;

const FOUNDRY: &str = "foundry";
const CASTING: &[(&str, &str)] = &[
    ("iron-plate", "casting-iron"),
    ("copper-plate", "casting-copper"),
    ("steel-plate", "casting-steel"),
    ("iron-gear-wheel", "casting-iron-gear-wheel"),
    ("copper-cable", "casting-copper-cable"),
    ("low-density-structure", "casting-low-density-structure"),
    ("iron-stick", "casting-iron-stick"),
    ("pipe", "casting-pipe"),
    ("pipe-to-ground", "casting-pipe-to-ground"),
    ("concrete", "concrete-from-molten-iron"),
];

pub(crate) fn build(
    goal: &str,
    spec: &Json,
    data: &GameData,
    tech: &TechState,
    surface: &str,
    kit: &Equipment,
) -> Result<Layout> {
    let molten = goal == "molten_foundry";
    let product = spec["product"].as_str().unwrap_or_default();
    let auto_smelter = matches!(product, "iron" | "copper" | "molten-iron" | "molten-copper");
    let smelter = molten
        && match spec["mode"].as_str().unwrap_or("auto") {
            "auto" => auto_smelter,
            "smelter" => true,
            _ => false,
        };
    let mut source = None;
    let mut chosen_product = None;
    let recipe_name = if smelter {
        let metal = match product {
            "iron" | "molten-iron" => "iron",
            "copper" | "molten-copper" => "copper",
            _ => {
                return Err(Error::Command(
                    "熔炼站支持 molten-iron 与 molten-copper".into(),
                ))
            }
        };
        let mode = spec["source"].as_str().unwrap_or("auto");
        let lava = mode == "lava"
            || (mode == "auto"
                && crate::rules::surface_ctx::canonical_planet(surface) == "vulcanus");
        source = Some(if lava { "lava" } else { "ore" });
        let fluid = format!("molten-{metal}");
        chosen_product = Some(fluid.clone());
        if lava {
            format!("{fluid}-from-lava")
        } else {
            let name = format!("{metal}-ore-melting");
            if data.recipes.contains_key(&name) {
                name
            } else {
                fluid
            }
        }
    } else if molten {
        CASTING
            .iter()
            .find(|(item, recipe)| product == *item || product == *recipe)
            .map_or_else(
                || product.to_owned(),
                |(item, recipe)| {
                    chosen_product = Some((*item).to_owned());
                    (*recipe).to_owned()
                },
            )
    } else {
        spec["recipe"].as_str().unwrap_or_default().to_owned()
    };
    let recipe = data
        .recipes
        .get(&recipe_name)
        .filter(|_| data.recipe_allowed_on(&recipe_name, surface))
        .ok_or_else(|| Error::Command(format!("{recipe_name} 在 {surface} 无适用配方")))?;
    if molten
        && !smelter
        && !recipe.ingredients.iter().any(|a| {
            a.kind == "fluid" && matches!(a.name.as_str(), "molten-iron" | "molten-copper")
        })
    {
        return Err(Error::Command(format!(
            "{recipe_name} 不是液态金属铸造配方"
        )));
    }
    let machine = if molten {
        FOUNDRY
    } else {
        spec["machine"].as_str().unwrap_or("assembling-machine-3")
    };
    let machine_data = data
        .machine_of(machine)
        .filter(|m| {
            recipe.categories.iter().any(|c| m.categories.contains(c))
                && data.conditions_met(&m.surface_conditions, surface)
        })
        .ok_or_else(|| Error::Command(format!("{machine} 不能在 {surface} 制造 {recipe_name}")))?;
    if !matches!(kit.beacons, 0 | 4..=8)
        || (!molten && kit.beacons == 0)
        || (kit.beacons > 0 && !data.can_beacon(machine))
    {
        return Err(Error::Command(format!("{machine} 的插件塔数量无效")));
    }
    if !spec["rate"].is_null() && !spec["machines"].is_null() {
        return Err(Error::Command("rate 与 machines 请任选一个".into()));
    }
    let output = chosen_product
        .or_else(|| recipe.products.first().map(|a| a.name.clone()))
        .ok_or_else(|| Error::Command("配方没有成品".into()))?;
    let bot = spec["feeding"] == "bot";
    let mut available: Vec<_> = data
        .modules
        .keys()
        .filter(|name| tech.recipe_enabled(name))
        .cloned()
        .collect();
    available.sort();
    let modules = data.pick_modules(machine, Some(&recipe_name), "prod", &available)?;
    let effect = data.effect(
        &modules,
        Some(machine),
        Some(&recipe_name),
        &kit.beacon_modules,
        None,
        kit.beacons,
    )?;
    let gross = recipe.gross(effect.productivity);
    let output_per_craft = gross
        .get(&output)
        .copied()
        .filter(|&n| n > 0.0)
        .ok_or_else(|| Error::Command(format!("{recipe_name} 不产出 {output}")))?;
    let mut crafts = machine_data.speed * effect.speed_mult() / recipe.time;
    let belt = tech.best("belt", data, None);
    let arm_rate = data
        .inserter_of(&kit.inserter)
        .ok_or_else(|| Error::Key(kit.inserter.clone()))?
        .items_per_s(1);
    let transfer = if bot {
        arm_rate
    } else {
        arm_rate.min(data.belts[&belt].items_per_s)
    };
    for ingredient in recipe.ingredients.iter().filter(|a| a.kind == "item") {
        crafts = crafts.min(transfer / ingredient.amount);
    }
    for product in recipe.products.iter().filter(|a| a.kind == "item") {
        crafts = crafts.min(transfer / gross[&product.name]);
    }
    let target = spec["rate"]
        .as_f64()
        .unwrap_or(if molten { 45.0 } else { 15.0 });
    let n = spec["machines"].as_i64().map_or_else(
        || (target / (crafts * output_per_craft) - 1e-9).ceil(),
        |n| n as f64,
    );
    let max = if molten { 32.0 } else { 64.0 };
    if !n.is_finite() || !(1.0..=max).contains(&n) {
        return Err(Error::Command(format!(
            "{recipe_name} 需要拆成多个生产块，每块上限 {max} 台"
        )));
    }
    let planned_rate = n * crafts * output_per_craft;
    let info = crate::world::store::map_from(json!({
        "recipe":recipe_name,"machine":machine,"product":output,
        "mode":if molten {if smelter {"smelter"}else{"casting"}}else{"high_beacon"},
        "source":source,"feeding":if bot {"bot"}else{"belt"},"machines":n as i64,
        "beacons":n as usize*kit.beacons,"beacons_per_machine":kit.beacons,"coverage_ok":true,
        "rate":planned_rate,
        "machine_kw":n*machine_data.power_w.unwrap_or_default()*effect.power_mult()/1000.0
    }));
    let solid_traffic = recipe
        .ingredients
        .iter()
        .filter(|item| item.kind == "item")
        .map(|item| item.amount)
        .sum::<f64>()
        .max(
            recipe
                .products
                .iter()
                .filter(|item| item.kind == "item")
                .map(|item| gross[&item.name])
                .sum::<f64>(),
        )
        * n
        * crafts;
    if molten && !bot && kit.beacons == 0 && solid_traffic <= data.belts[&belt].items_per_s {
        let mut row = SaSpec::new(&recipe_name);
        row.machines = n as i64;
        let main = recipe
            .products
            .iter()
            .find(|item| item.kind == "item")
            .or_else(|| recipe.products.first())
            .expect("a modeled product");
        row.rate = n * crafts * gross[&main.name];
        row.belt = belt;
        row.inserter = kit.inserter.clone();
        row.pole = kit.pole.clone();
        row.modules = modules;
        row.aquilo_heat = kit.aquilo;
        let mut layout = build_foundry_row(&row, data)?;
        layout.info.extend(info);
        layout
            .info
            .insert("shared_fluid_headers".into(), json!(true));
        return Ok(layout);
    }
    let cell = one_cell(
        recipe, machine, &modules, crafts, &gross, bot, &belt, kit, data,
    )?;
    let (width, height) = cell.size();
    let cols = 6_i64.min(n as i64);
    let row_step = height + 9;
    let mut layout = Layout {
        name: format!("{goal}:{recipe_name}"),
        ..Default::default()
    };
    let mut strip = Vec::new();
    for index in 0..n as i64 {
        let (col, row) = (index % cols, index / cols);
        let dst = (col * (width + 7), row * row_step + 5);
        if col == 0 {
            strip.push(row * row_step);
        }
        let mut installed = cell.moved(dst.0, dst.1);
        for port in &mut installed.ports {
            port.name = format!("{}:{}", index + 1, port.name);
        }
        layout.ports.extend(installed.ports);
        layout.entities.extend(installed.entities);
    }
    layout.info = info;
    let site = if bot
        && layout
            .entities
            .iter()
            .any(|e| e.name == REQUESTER || e.name == PROVIDER)
    {
        bots::finish(layout, &strip, data, kit, None)?
    } else {
        power(&mut layout, data, &kit.pole)?;
        if kit.aquilo {
            layout = add_heat_pipes(&layout, data)?;
        }
        layout
    };
    let issues = check_sa_fluids(&site.entities, data, false);
    if issues
        .issues
        .iter()
        .any(|e| e.kind == "fluid_mix" || e.kind == "fluid_extent")
    {
        return Err(Error::Command(format!("该制造块流体管网不连贯 {issues:?}")));
    }
    let towers: Vec<_> = site
        .entities
        .iter()
        .filter(|e| e.name == "beacon")
        .collect();
    for maker in site
        .entities
        .iter()
        .filter(|e| e.role == "production-block-machine")
    {
        let count = towers
            .iter()
            .filter(|tower| {
                maker.x < tower.x + tower.w + 3
                    && tower.x - 3 < maker.x + maker.w
                    && maker.y < tower.y + tower.h + 3
                    && tower.y - 3 < maker.y + maker.h
            })
            .count();
        if count != kit.beacons {
            return Err(Error::Command(format!(
                "制造机插件塔覆盖为 {count}，目标为 {}",
                kit.beacons
            )));
        }
    }
    Ok(site)
}

fn power(layout: &mut Layout, data: &GameData, pole: &str) -> Result<()> {
    let clearance: HashSet<_> = layout.ports.iter().map(Port::outside).collect();
    for &(x, y) in &clearance {
        if layout.occupied((x, y)) {
            return Err(Error::Command("制造机进出料口缺少接线空间".into()));
        }
        layout.add(Entity::new("__none__", x, y, 1, 1, N));
    }
    ensure_connected_power(layout, data, pole)?;
    layout.entities.retain(|e| e.name != "__none__");
    if !check_power(layout, data, &[]).ok() {
        return Err(Error::Command("制造块未完整供电".into()));
    }
    Ok(())
}

fn one_cell(
    recipe: &Recipe,
    machine: &str,
    modules: &[String],
    crafts: f64,
    gross: &IndexMap<String, f64>,
    bot: bool,
    belt: &str,
    kit: &Equipment,
    data: &GameData,
) -> Result<Layout> {
    let mut lay = Layout::default();
    let (w, h) = data.size_of(machine)?;
    let maker = lay.place_with(data, machine, 0, 0, N, "production-block-machine", |e| {
        e.recipe = Some(recipe.name.clone());
        e.modules = (!modules.is_empty()).then(|| modules.to_vec());
    })?;
    let boxes = sa_fluid_boxes(&maker, data)
        .ok_or_else(|| Error::Command(format!("{machine} 缺少流体口模型")))?;
    for (number, box_) in boxes.iter().enumerate() {
        let Some(fluid) = &box_.fluid else {
            continue;
        };
        let input = box_.kind == "in";
        let possible = |part: Tile, stub: Tile| {
            let outward = [N, E, S, W]
                .into_iter()
                .find(|d| add(part, *d, 1) == stub)?;
            let endpoint = add(stub, outward, if matches!(outward, N | S) { 5 } else { 3 });
            let outer = add(endpoint, outward, 1);
            (!lay.occupied(stub)
                && !lay.occupied(endpoint)
                && !lay.occupied(outer)
                && !lay.ports.iter().any(|p| p.outside() == outer))
            .then_some((stub, endpoint, outward))
        };
        let (stub, end, dir) = box_
            .points
            .iter()
            .find_map(|&(part, stub)| possible(part, stub))
            .ok_or_else(|| Error::Command(format!("{fluid} 没有空闲的进出点")))?;
        let role = fluid_role(fluid);
        lay.place(data, PTG, stub.0, stub.1, opposite(dir), &role)?;
        lay.place(data, PTG, end.0, end.1, dir, &role)?;
        let rate = if input {
            recipe
                .ingredients
                .iter()
                .filter(|a| a.name == *fluid)
                .map(|a| a.amount)
                .sum()
        } else {
            gross.get(fluid).copied().unwrap_or_default()
        } * crafts;
        lay.ports.push(
            Port::new(
                box_.kind,
                &format!("{}:{fluid}:{number}", box_.kind),
                vec![fluid.clone()],
                end.0,
                end.1,
                if input { opposite(dir) } else { dir },
                rate,
            )
            .external(),
        );
    }
    let n = kit.beacons as i64;
    for (row, count) in [(-5, (n + 1) / 2), (h + 2, n / 2)] {
        let offset = (w - count * 3).div_euclid(2);
        for k in 0..count {
            lay.place_with(data, "beacon", offset + 3 * k, row, N, "beacon", |e| {
                e.modules = Some(kit.beacon_modules.clone());
            })?;
        }
    }
    let solid_in: Vec<_> = recipe
        .ingredients
        .iter()
        .filter(|a| a.kind == "item")
        .collect();
    let solid_out: Vec<_> = recipe
        .products
        .iter()
        .filter(|a| a.kind == "item")
        .collect();
    let mut slots: Vec<_> = (0..w)
        .flat_map(|x| [(x, -1, -2, -6, N), (x, h, h + 1, h + 5, S)])
        .collect();
    if bot && !solid_in.is_empty() {
        let (x, arm, box_, _, outward) = take_slot(&lay, &mut slots, false)?;
        let requests = solid_in
            .iter()
            .map(|a| {
                (
                    a.name.clone(),
                    (a.amount * (15.0 * crafts).max(2.0)).ceil() as i64,
                )
            })
            .collect();
        lay.place(data, &kit.inserter, x, arm, outward, "in")?;
        lay.place_with(data, REQUESTER, x, box_, N, "in", |e| {
            e.req = Some(requests)
        })?;
    } else {
        for a in solid_in {
            place_solid(
                &mut lay,
                &mut slots,
                data,
                kit,
                belt,
                &a.name,
                a.amount * crafts,
                true,
                false,
            )?;
        }
    }
    for a in solid_out {
        place_solid(
            &mut lay,
            &mut slots,
            data,
            kit,
            belt,
            &a.name,
            gross[&a.name] * crafts,
            false,
            bot,
        )?;
    }
    power(&mut lay, data, &kit.pole)?;
    let (x, y, _, _) = lay.bbox();
    Ok(lay.moved(-x, -y))
}

fn take_slot(
    layout: &Layout,
    slots: &mut Vec<(i64, i64, i64, i64, i64)>,
    tunnel: bool,
) -> Result<(i64, i64, i64, i64, i64)> {
    let index = slots
        .iter()
        .position(|&(x, arm, box_, end, dir)| {
            !layout.occupied((x, arm))
                && !layout.occupied((x, box_))
                && (!tunnel
                    || (!layout.occupied((x, end)) && !layout.occupied(add((x, end), dir, 1))))
                && !layout.ports.iter().any(|p| p.outside() == (x, box_))
        })
        .ok_or_else(|| Error::Command("制造机固体和流体接口占满了可用工位".into()))?;
    Ok(slots.remove(index))
}

fn place_solid(
    layout: &mut Layout,
    slots: &mut Vec<(i64, i64, i64, i64, i64)>,
    data: &GameData,
    kit: &Equipment,
    belt: &str,
    item: &str,
    rate: f64,
    input: bool,
    box_: bool,
) -> Result<()> {
    let (x, arm, near, far, outward) = take_slot(layout, slots, !box_)?;
    let direction = if input { opposite(outward) } else { outward };
    let kind = if input { "in" } else { "out" };
    let arm_dir = opposite(direction);
    layout.place_with(data, &kit.inserter, x, arm, arm_dir, kind, |e| {
        if !input {
            e.filter = Some(item.into());
        }
    })?;
    if box_ {
        layout.place(data, PROVIDER, x, near, N, kind)?;
    } else {
        let underground = data.underground_for(belt)?;
        for (y, mode) in [
            (near, if input { "output" } else { "input" }),
            (far, if input { "input" } else { "output" }),
        ] {
            layout.place_with(data, &underground, x, y, direction, kind, |e| {
                e.ug = Some(mode.into())
            })?;
        }
        layout.ports.push(
            Port::new(
                kind,
                &format!("{kind}:{item}"),
                vec![item.into()],
                x,
                far,
                direction,
                rate,
            )
            .external(),
        );
    }
    Ok(())
}
