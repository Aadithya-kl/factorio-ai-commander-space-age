use super::{
    base::{check_power, Layout, N, S, W},
    platform::{PROVIDER, ROBOPORT, ROBOPORT_RANGE},
    sa_machines::{add_heat_pipes, ensure_connected_power},
};
use crate::core::{Error, Result};
use crate::geometry::routers::robonet_geom::{build_swarm_feeder, covers, REQUESTER, STORAGE};
use crate::rules::GameData;
use indexmap::IndexMap;
use serde_json::json;

const ACTIVE_PROVIDER: &str = "active-provider-chest";

pub(crate) struct Cell {
    pub recipe: String,
    pub product: String,
    pub machine: String,
    pub rate: f64,
    pub stock_limit: i64,
    pub quality: Option<String>,
}

pub(crate) struct Equipment {
    pub inserter: String,
    pub pole: String,
    pub beacons: usize,
    pub beacon_modules: Vec<String>,
    pub aquilo: bool,
}

pub(crate) fn default_stock(product: &str, data: &GameData) -> i64 {
    match product {
        "transport-belt"
        | "fast-transport-belt"
        | "express-transport-belt"
        | "firearm-magazine"
        | "piercing-rounds-magazine"
        | "uranium-rounds-magazine" => 400,
        "landfill" | "rail" | "space-platform-foundation" => 500,
        "stone-wall" | "pipe" | "logistic-robot" => 200,
        "roboport"
        | "train-stop"
        | "pump"
        | "storage-tank"
        | "recycler"
        | "electromagnetic-plant"
        | "cryogenic-plant" => 20,
        name if name.contains("inserter")
            || name.ends_with("-underground-belt")
            || name.ends_with("-electric-pole")
            || name.ends_with("rail-signal")
            || matches!(
                name,
                "underground-belt"
                    | "construction-robot"
                    | "pipe-to-ground"
                    | "rail-chain-signal"
                    | "heat-pipe"
                    | "repair-pack"
            ) =>
        {
            100
        }
        name => data
            .items
            .get(name)
            .map_or(50, |item| item.stack_size)
            .clamp(10, 50),
    }
}

fn requester_counts(
    data: &GameData,
    minimum: &IndexMap<String, i64>,
    mut want: IndexMap<String, i64>,
) -> Result<IndexMap<String, i64>> {
    let stacks = |item: &str, count: i64| {
        let size = data
            .items
            .get(item)
            .map_or(50, |item| item.stack_size)
            .max(1);
        count.saturating_add(size - 1) / size
    };
    if minimum
        .iter()
        .map(|(name, &n)| stacks(name, n))
        .sum::<i64>()
        > 46
    {
        return Err(Error::Command(
            "单次配方原料超过物流请求箱的可用格数".into(),
        ));
    }
    while want.iter().map(|(name, &n)| stacks(name, n)).sum::<i64>() > 46 {
        for (name, count) in &mut want {
            *count = (*count / 2).max(minimum[name]);
        }
    }
    Ok(want)
}

pub(crate) fn cell(
    spec: &Cell,
    count: Option<i64>,
    kit: &Equipment,
    data: &GameData,
) -> Result<Layout> {
    let recipe = data
        .recipes
        .get(&spec.recipe)
        .ok_or_else(|| Error::Key(spec.recipe.clone()))?;
    let machine = data
        .machine_of(&spec.machine)
        .ok_or_else(|| Error::Key(spec.machine.clone()))?;
    let (w, h) = data.size_of(&spec.machine)?;
    if w < 3
        || h < 3
        || recipe.ingredients.is_empty()
        || recipe.ingredients.len() > 8
        || recipe
            .ingredients
            .iter()
            .chain(&recipe.products)
            .any(|item| item.kind != "item")
        || !recipe
            .categories
            .iter()
            .any(|kind| machine.categories.contains(kind))
        || !spec.rate.is_finite()
        || spec.rate <= 0.0
        || spec.stock_limit < 1
        || !matches!(kit.beacons, 0 | 1 | 4)
    {
        return Err(Error::Command(format!(
            "{} 无法在指定的机器人生产单元制造",
            spec.recipe
        )));
    }
    let effect = data.effect(
        &[],
        Some(&spec.machine),
        Some(&spec.recipe),
        &kit.beacon_modules,
        None,
        kit.beacons,
    )?;
    let gross = recipe
        .gross(effect.productivity)
        .get(&spec.product)
        .copied()
        .filter(|rate| *rate > 0.0)
        .ok_or_else(|| Error::Command(format!("{} 不产出 {}", spec.recipe, spec.product)))?;
    let cap = machine.speed * effect.speed_mult() / recipe.time * gross;
    let raw_count = count.map_or_else(|| (spec.rate / cap - 1e-9).ceil().max(1.0), |n| n as f64);
    if !raw_count.is_finite() || !(1.0..=64.0).contains(&raw_count) {
        return Err(Error::Command("机器人生产单元需要 1–64 台制造机".into()));
    }
    let n = raw_count as i64;
    let per_cell = if count.is_some() {
        cap
    } else {
        spec.rate / raw_count
    };
    let mut minimum = IndexMap::new();
    let mut want = IndexMap::new();
    for a in &recipe.ingredients {
        let count = (2.0 * a.amount).ceil() as i64;
        minimum.insert(a.name.clone(), count.max(1));
        want.insert(
            a.name.clone(),
            (15.0 * per_cell / gross * a.amount)
                .ceil()
                .max(count as f64) as i64,
        );
    }
    if machine.energy == "burner" {
        let (name, count) = if machine
            .fuel_categories
            .iter()
            .any(|name| name == "nutrients")
        {
            ("nutrients", 40)
        } else if machine.fuel_categories.iter().any(|name| name == "food") {
            ("bioflux", 20)
        } else {
            ("coal", 20)
        };
        let value = minimum.entry(name.into()).or_insert(0);
        *value = (*value).max(count);
        let value = want.entry(name.into()).or_insert(0);
        let burn = data
            .fuel_values
            .get(name)
            .filter(|value| **value > 0.0)
            .map_or(0.0, |value| {
                machine.power_w.unwrap_or_default() * effect.power_mult() / value
            });
        *value = (*value).max(count).max((15.0 * burn).ceil() as i64);
    }
    let requested = requester_counts(data, &minimum, want)?;
    let spoilage = spec.machine == "biochamber"
        || recipe
            .ingredients
            .iter()
            .chain(&recipe.products)
            .any(|item| {
                data.items
                    .get(&item.name)
                    .is_some_and(|item| item.spoil_ticks > 0)
            });
    let mut lay = Layout {
        name: format!("bot_cell:{}", spec.recipe),
        ..Default::default()
    };
    let (x0, y, pitch) = match kit.beacons {
        4 => (2, 4, (w + 5).max(8)),
        1 => (0, 4, w + 5),
        _ => (0, 0, w + if spoilage || kit.aquilo { 3 } else { 1 }),
    };
    let qty = spec.quality.clone();
    let multi_product = recipe.products.iter().any(|item| item.name != spec.product);
    for i in 0..n {
        let x = x0 + pitch * i;
        lay.place_with(data, &spec.machine, x, y, N, "bot-machine", |e| {
            e.recipe = Some(spec.recipe.clone());
            e.quality = qty.clone();
        })?;
        let (row, end) = (y + h, x + w - 1);
        lay.place(data, &kit.inserter, x, row, S, "bot-in")?;
        lay.place_with(data, REQUESTER, x, row + 1, N, "bot-req", |e| {
            e.req = Some(requested.clone());
            e.quality = qty.clone();
            e.trash_unreq = spoilage;
        })?;
        lay.place_with(data, &kit.inserter, end, row, N, "bot-out", |e| {
            e.lcond = Some((spec.product.clone(), "<".into(), spec.stock_limit));
            e.quality = qty.clone();
        })?;
        lay.place(
            data,
            if multi_product {
                ACTIVE_PROVIDER
            } else {
                PROVIDER
            },
            end,
            row + 1,
            N,
            "bot-prov",
        )?;
        if spoilage {
            lay.place_with(
                data,
                &kit.inserter,
                x + w,
                y + 1,
                W,
                "bot-spoilage-out",
                |e| {
                    e.filter = Some("spoilage".into());
                    e.spoil_priority = Some("spoiled-first".into());
                },
            )?;
            lay.place(
                data,
                ACTIVE_PROVIDER,
                x + w + 1,
                y + 1,
                N,
                "bot-spoilage-chest",
            )?;
        }
        if kit.beacons == 1 {
            beacon(&mut lay, data, kit, x + (w - 3) / 2, y - 4)?;
        } else if kit.beacons == 4 {
            for bx in [x - 2, x + 2] {
                for by in [y - 4, y + h + 2] {
                    beacon(&mut lay, data, kit, bx, by)?;
                }
            }
        }
    }
    let consumption = if machine.energy == "electric" {
        machine.power_w.unwrap_or_default()
    } else {
        0.0
    };
    lay.info = crate::world::store::map_from(json!({
        "kind":"bot_cell","product":spec.product,"recipe":spec.recipe,"machine":spec.machine,
        "machines":n,"rate":spec.rate,"capacity":cap*n as f64,
        "requester_counts":requested,"stock_limit":spec.stock_limit,"beacons":kit.beacons,
        "machine_kw": consumption * effect.power_mult() * n as f64 / 1000.0,
    }));
    Ok(lay)
}

fn beacon(lay: &mut Layout, data: &GameData, kit: &Equipment, x: i64, y: i64) -> Result<()> {
    lay.place_with(data, "beacon", x, y, N, "beacon", |e| {
        e.modules = Some(kit.beacon_modules.clone());
    })
    .map(drop)
}

pub(crate) fn finish(
    mut lay: Layout,
    bands: &[i64],
    data: &GameData,
    kit: &Equipment,
    feeder: Option<(i64, i64)>,
) -> Result<Layout> {
    if lay.entities.is_empty() {
        return Err(Error::Command("没有可用的机器人生产工位".into()));
    }
    let bounds = lay.bbox();
    let default_band = [bounds.1 - 5];
    let bands = if bands.is_empty() {
        &default_band[..]
    } else {
        bands
    };
    for &y in bands {
        for left in (bounds.0..bounds.2).step_by(40) {
            let width = (bounds.2 - left).min(40);
            let x = left + (width - 4).max(0) / 2;
            lay.place(data, ROBOPORT, x, y, N, "roboport")?;
        }
    }
    let centers: Vec<_> = lay
        .entities
        .iter()
        .filter(|e| e.name == ROBOPORT)
        .map(|e| e.center())
        .collect();
    let check = |e: &super::base::Entity| {
        let b = (
            e.x as f64,
            e.y as f64,
            (e.x + e.w) as f64,
            (e.y + e.h) as f64,
        );
        centers.iter().any(|&p| covers(p, b, ROBOPORT_RANGE as f64))
    };
    if lay
        .entities
        .iter()
        .filter(|e| matches!(e.name.as_str(), REQUESTER | PROVIDER | ACTIVE_PROVIDER))
        .any(|e| !check(e))
    {
        return Err(Error::Command(
            "机器人指令平台未完整覆盖供货箱和请求箱".into(),
        ));
    }
    let last = lay
        .entities
        .iter()
        .filter(|e| e.name == ROBOPORT)
        .max_by_key(|e| e.x)
        .expect("roboport installed");
    let y = last.y;
    for x in (bounds.0 - 6)..bounds.0 {
        lay.place(data, STORAGE, x, bands[0], N, "robot-storage")?;
    }
    if let Some((logistic, construction)) = feeder {
        let pos = (lay.bbox().2 + 4, y);
        let feeds = build_swarm_feeder(
            pos,
            data,
            logistic,
            construction,
            None,
            None,
            &kit.inserter,
            &kit.pole,
            true,
            false,
        )?;
        if feeds
            .entities
            .iter()
            .flat_map(|e| e.tiles())
            .any(|p| lay.occupied(p))
        {
            return Err(Error::Command(
                "自动补机工位与商业街的机器人网络重叠".into(),
            ));
        }
        lay.entities.extend(feeds.entities);
    }
    ensure_connected_power(&mut lay, data, &kit.pole)?;
    if !check_power(&lay, data, &[]).ok() {
        return Err(Error::Command("机器人生产区电网无法完整覆盖".into()));
    }
    if kit.aquilo {
        lay = add_heat_pipes(&lay, data)?;
    }
    let (x, y, _, _) = lay.bbox();
    let mut lay = lay.moved(-x, -y);
    let count = |name: &str| lay.entities.iter().filter(|e| e.name == name).count();
    let roboports = count(ROBOPORT);
    lay.info.insert("roboports".into(), json!(roboports));
    Ok(lay)
}
