use crate::core::{BoxI, Error, Json, JsonExt, Result, Tile};
use crate::geometry::{
    bus_layout::{BusManager, BusState, Diff},
    templates::{base::Entity, production},
    terrain_math::{
        is_liquid_char, is_meltable_char, planet_terrain_plan, CONCRETE_ITEM, FILL_MAX, LOOK_MAX,
        MERGE, SPAN_MAX,
    },
};
use crate::logistics::{base::{is_tile_in_boxes, Box4}, LogisticsContext};
use crate::perception::scanner::Grid;
use crate::world::{CorridorLease, Plan, PlanStep};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn ground(ch: char) -> bool {
    is_liquid_char(ch) || is_meltable_char(ch) || ch == 'X'
}

fn spans(grid: &Grid, area: &BoxI) -> Vec<(i64, i64)> {
    let mut blocked: Vec<(i64, i64)> = Vec::new();
    for x in area.x0..area.x1 {
        if !(area.y0..area.y1).any(|y| ground(grid.at_char((x, y)))) {
            continue;
        }
        match blocked.last_mut() {
            Some((_, end)) if x <= *end + MERGE => *end = x,
            _ => blocked.push((x, x)),
        }
    }
    blocked
}

fn bridge_width(ctx: &LogisticsContext, bus: &BusState) -> Result<i64> {
    let data = ctx.data();
    let ug = data.underground_for(&bus.belt_now())?;
    let belt = data.undergrounds.get(&ug).map_or(4, |p| p.max_distance - 1);
    let pole = data
        .poles
        .get(&bus.pole)
        .map_or(4, |p| (p.wire_distance - 1.5).floor() as i64);
    Ok(belt.min(pole).max(0))
}

pub(super) fn bus_step(kind: &str) -> bool {
    matches!(
        kind,
        "external_lane"
            | "smelting"
            | "steel"
            | "module"
            | "chemical_cell"
            | "depot"
            | "landing"
            | "silo"
            | "raw_lane"
            | "lab_chain"
            | "sa_biolab"
            | "sa_foundry"
            | "sa_emp"
            | "sa_biochamber"
            | "sa_cryo"
            | "sa_chem_fluid"
            | "sa_scrap_recycler"
            | "sa_ag_farm"
            | "sa_captive_spawner"
            | "uranium"
            | "kovarex"
            | "bus_export"
    )
}

#[derive(Clone, Copy)]
struct Cliff {
    at: (f64, f64),
    bounds: BoxI,
}

pub(crate) fn protected_tile(grid: &Grid, no_ai: &[Box4], (x, y): Tile, margin: i64) -> bool {
    is_tile_in_boxes((x, y), no_ai)
        || (-margin..=margin)
            .any(|dx| (-margin..=margin).any(|dy| grid.at((x + dx, y + dy)) == b'H'))
}

impl Cliff {
    fn in_scope(self, area: &BoxI, exact: Option<(f64, f64)>) -> bool {
        match exact {
            Some(at) => self.at == at,
            None => self.bounds.overlaps(area),
        }
    }
}

fn collect(
    ctx: &LogisticsContext,
    area: &BoxI,
    strict: bool,
    exact_cliff: Option<(f64, f64)>,
) -> Result<(BTreeMap<Tile, char>, Vec<(f64, f64)>)> {
    let margin = ctx.s_margin().max(2);
    let scan = area.expanded(margin + 8);
    let grid = ctx.scan_grid(scan.x0, scan.y0, scan.x1, scan.y1)?;
    let detail = ctx.bridge().call(
        "terrain_detail",
        json!({
            "surface":ctx.surface(),"area":[[scan.x0,scan.y0],[scan.x1,scan.y1]],
            "water":false,"meltable":false
        }),
    )?;
    let mut cliffs = Vec::new();
    for row in detail.list_of("cliffs") {
        let bounds: Vec<_> = row.list_of("box").iter().filter_map(Json::as_f64).collect();
        let [x0, y0, x1, y1] = bounds.as_slice() else {
            continue;
        };
        let Some(at) = row["x"].as_f64().zip(row["y"].as_f64()) else {
            continue;
        };
        let bounds = BoxI::new(
            (x0 + 0.01).floor() as i64,
            (y0 + 0.01).floor() as i64,
            (x1 - 0.01).ceil() as i64,
            (y1 - 0.01).ceil() as i64,
        );
        let cliff = Cliff { at, bounds };
        if cliff.in_scope(area, exact_cliff) {
            cliffs.push(cliff);
        }
    }
    let (_, no_ai) = ctx.zones()?;
    let protected = |tile| protected_tile(&grid, &no_ai, tile, margin);
    let blocked_tile =
        |(x, y)| Error::Command(format!("改地形经过受保护或无法施工的地块 ({x},{y})"));
    let mut tiles = BTreeMap::new();
    if exact_cliff.is_none() {
        for x in area.x0..area.x1 {
            for y in area.y0..area.y1 {
                let tile = (x, y);
                let ch = grid.at_char(tile);
                if is_liquid_char(ch) || is_meltable_char(ch) {
                    if strict && protected(tile) {
                        return Err(blocked_tile(tile));
                    }
                    tiles.insert(tile, ch);
                } else if strict && ch == 'X' && !cliffs.iter().any(|c| c.bounds.contains_tile(tile)) {
                    return Err(blocked_tile(tile));
                }
            }
        }
    }
    if strict {
        for cliff in &cliffs {
            for x in cliff.bounds.x0..cliff.bounds.x1 {
                for y in cliff.bounds.y0..cliff.bounds.y1 {
                    if protected((x, y)) {
                        return Err(blocked_tile((x, y)));
                    }
                }
            }
        }
    }
    Ok((tiles, cliffs.into_iter().map(|cliff| cliff.at).collect()))
}

pub(crate) fn survey_for_clearance(
    ctx: &LogisticsContext,
    area: BoxI,
) -> Result<(BTreeMap<Tile, char>, Vec<(f64, f64)>)> {
    let mut tiles = BTreeMap::new();
    let mut cliffs = Vec::new();
    for x in (area.x0..area.x1).step_by(160) {
        for y in (area.y0..area.y1).step_by(160) {
            let piece = BoxI::new(x, y, x.saturating_add(160).min(area.x1), y.saturating_add(160).min(area.y1));
            let (mut new_tiles, new_cliffs) = collect(ctx, &piece, true, None)?;
            tiles.append(&mut new_tiles);
            for cliff in new_cliffs {
                if !cliffs.contains(&cliff) { cliffs.push(cliff); }
            }
        }
    }
    Ok((tiles, cliffs))
}

/// Clear only cliffs reported by the physical placement preflight. Leave
/// other obstacles, and the area between cliffs, to the normal site search.
pub(super) fn clear_blocking_cliffs(ctx: &LogisticsContext, label: &str, preflight: &Json) -> Result<bool> {
    let conflicts = preflight.list_of("conflicts");
    if preflight["preflight"]["conflict"].as_u64() != Some(conflicts.len() as u64)
        || preflight["preflight"]["player_block"] != 0 || preflight["preflight"]["self_block"] != 0
        || !conflicts.iter().any(|row| row["reason"] == "cliff")
        || conflicts.iter().any(|row| !matches!(row["reason"].as_str(), Some("cliff" | "water" | "meltable")))
    {
        return Ok(false);
    }
    let mut positions = Vec::new();
    for row in conflicts.iter().filter(|row| row["reason"] == "cliff") {
        let Some((x,y)) = row["at"]["x"].as_f64().zip(row["at"]["y"].as_f64()) else {
            return Ok(false);
        };
        if !positions.contains(&(x,y)) {
            positions.push((x,y));
        }
    }
    clear_cliff_positions(ctx, label, &positions)
}

fn clear_cliff_positions(ctx: &LogisticsContext, label: &str, positions: &[(f64, f64)]) -> Result<bool> {
    if positions.is_empty() {
        return Ok(false);
    }
    for &(x,y) in positions {
        let (tx,ty) = (x.floor() as i64, y.floor() as i64);
        // A rotated cliff can have its position outside its collision box.
        // Match the reported position and still check the entire footprint.
        match collect(ctx, &BoxI::new(tx, ty, tx + 1, ty + 1), true, Some((x, y))) {
            Ok((_,cliffs)) if cliffs.contains(&(x,y)) => {}
            Ok(_) | Err(Error::Command(_)) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    let staged = [json!({"tiles":[],"cliffs":positions})];
    let result = submit(ctx, "instant", &format!("{label}:placement-cliffs"), &staged)?;
    Ok(result.iter().any(|row| row["destroyed"].as_u64().is_some_and(|count| count > 0)))
}

#[derive(Default)]
struct PlacementTerrain {
    water: HashSet<Tile>,
    cliffs: Vec<(f64, f64)>,
    obstructions: Vec<Json>,
}

fn no_protected_conflicts(preflight: &Json) -> bool {
    preflight["preflight"]["self_block"] == 0 && preflight["preflight"]["player_block"] == 0
}

fn collect_placement_terrain(
    preflight: &Json, entities: &[Entity], terrain: &mut PlacementTerrain,
) -> Option<()> {
    let conflicts = preflight.list_of("conflicts");
    if preflight["preflight"]["conflict"].as_u64() != Some(conflicts.len() as u64)
        || !no_protected_conflicts(preflight)
    {
        return None;
    }
    for row in conflicts {
        match row["reason"].as_str() {
            Some("water" | "meltable") => {
                let index = row["i"].as_u64()?.checked_sub(1)? as usize;
                terrain.water.extend(entities.get(index)?.tiles());
            }
            Some("cliff") => {
                let at = row["at"]["x"].as_f64().zip(row["at"]["y"].as_f64())?;
                if !terrain.cliffs.contains(&at) {
                    terrain.cliffs.push(at);
                }
            }
            Some("human_entity" | "player_entity") => return None,
            _ => {
                let mut obstruction = row.as_object()?.clone();
                obstruction.remove("i");
                terrain.obstructions.push(Json::Object(obstruction));
            }
        }
    }
    Some(())
}

pub(crate) fn fill_blocking_water(
    ctx: &LogisticsContext, label: &str, preflight: &mut Json, diff: &mut Diff, allow_relocations: bool,
) -> Result<bool> {
    let conflicts = preflight.list_of("conflicts");
    if !no_protected_conflicts(preflight)
        || !conflicts.iter().any(|row| matches!(row["reason"].as_str(), Some("water" | "meltable")))
    {
        return Ok(false);
    }
    let surface = ctx.surface();
    let mut terrain = PlacementTerrain::default();
    if preflight["preflight"]["conflict"].as_u64() == Some(conflicts.len() as u64) {
        if collect_placement_terrain(preflight, &diff.add, &mut terrain).is_none() {
            return Ok(false);
        }
    } else {
        // Sparse conflicts need few reads. Bisect only batches for which the
        // bridge's 40-row limit hides part of the result.
        let mut pending: Vec<_> = diff.add.chunks(256).rev().collect();
        while let Some(batch) = pending.pop() {
            let probe = Diff { add: batch.to_vec(), remove: diff.remove.clone() };
            let request = super::placement::request(ctx, &probe, &surface, label, "instant");
            let checked = ctx.bridge().call("check_placement", request)?;
            if !no_protected_conflicts(&checked) {
                return Ok(false);
            }
            if checked["preflight"]["conflict"].as_u64() == Some(checked.list_of("conflicts").len() as u64) {
                if collect_placement_terrain(&checked, batch, &mut terrain).is_none() {
                    return Ok(false);
                }
            } else if batch.len() > 40 {
                let (a, b) = batch.split_at(batch.len() / 2);
                pending.extend([b, a]);
            } else {
                return Ok(false);
            }
        }
    }
    let PlacementTerrain { water: cells, cliffs, obstructions } = terrain;
    if cells.is_empty() || (!allow_relocations && (!cliffs.is_empty() || !obstructions.is_empty())) {
        return Ok(false);
    }
    let mut adjusted = None;
    if !obstructions.is_empty() {
        preflight["other_obstructions"] = json!(obstructions.iter().take(24).collect::<Vec<_>>());
        let mut moved = diff.clone();
        if !super::placement::move_blocking_poles(ctx, &mut moved, &obstructions)?
            || !obstructions.iter().all(|row| {
                let at = row["at"]["x"].as_f64().zip(row["at"]["y"].as_f64());
                row["reason"] == "ai_entity" && moved.remove.iter().any(|pole| {
                    row["what"] == pole.name && at == Some(pole.center())
                })
            })
        {
            return Ok(false);
        }
        let poles = Diff { add: moved.add[diff.add.len()..].to_vec(), remove: moved.remove.clone() };
        let probe = super::placement::request(ctx, &poles, &surface, label, "instant");
        if ctx.bridge().call("check_placement", probe)?["preflight"]["conflict"] != 0 {
            return Ok(false);
        }
        adjusted = Some(moved);
    }
    let area = BoxI::new(
        cells.iter().map(|t| t.0).min().unwrap(), cells.iter().map(|t| t.1).min().unwrap(),
        cells.iter().map(|t| t.0).max().unwrap() + 1, cells.iter().map(|t| t.1).max().unwrap() + 1,
    );
    if area.width() > LOOK_MAX || area.height() > SPAN_MAX || area.width() * area.height() > 160_000 {
        return Ok(false);
    }
    let margin = ctx.s_margin().max(2);
    let scan = area.expanded(margin);
    let grid = ctx.scan_grid(scan.x0, scan.y0, scan.x1, scan.y1)?;
    let no_ai = ctx.zones()?.1;
    let district = ctx.active_district_id();
    let obstacles = super::district::store(ctx)?.with_snapshot(Some(&surface), |snapshot| {
        snapshot.spatial_registry().query_obstacles(None, &[district], &[], true, true)
    })?;
    let is_aquilo = crate::rules::surface_ctx::canonical_planet(&surface) == "aquilo";
    let mut water = BTreeMap::new();
    for tile in cells {
        let ch = grid.at_char(tile);
        let mapped = if is_liquid_char(ch) || is_meltable_char(ch) {
            Some(ch)
        } else if is_aquilo && matches!(ch, 'T' | 'R') {
            Some('M')
        } else {
            None
        };
        if let Some(ground_ch) = mapped {
            if obstacles.iter().any(|area| area.contains_tile(tile)) || protected_tile(&grid, &no_ai, tile, margin) {
                return Ok(false);
            }
            water.insert(tile, ground_ch);
        }
    }
    if water.is_empty() || water.len() as i64 > FILL_MAX {
        return Ok(false);
    }
    let plan = planet_terrain_plan(&surface, &water, &[], CONCRETE_ITEM, false)?;
    let tech = ctx.tech();
    if plan["bom"].as_object().is_none_or(|bom| bom.keys().any(|item| !tech.recipe_enabled(item))) {
        return Ok(false);
    }
    if !cliffs.is_empty() && !clear_cliff_positions(ctx, label, &cliffs)? {
        return Ok(false);
    }
    let results = submit(ctx, "instant", &format!("{label}:placement-water"), plan.list_of("stages"))?;
    let filled = results.iter().any(|row| ["tiles", "overlay_done"].iter()
        .any(|key| row[*key].as_u64().is_some_and(|count| count > 0)));
    if let Some(adjusted) = adjusted.filter(|_| filled) {
        *diff = adjusted;
    }
    Ok(filled)
}

pub(super) struct WetSlotSpan {
    pub columns: (i64, i64),
    pub reason: String,
}

/// Half-open column spans of terrain that placement cannot fill in the module rows.
pub(super) fn wet_slot_spans(ctx: &LogisticsContext, bus: &BusState, x0: i64, x1: i64, depth: i64) -> Result<Vec<WetSlotSpan>> {
    let y0 = bus.geom().slot_y();
    if x1 <= x0 || depth <= 0 || x1 - x0 > LOOK_MAX {
        return Ok(Vec::new());
    }
    let area = BoxI::new(x0, y0, x1, y0 + depth);
    let grid = ctx.scan_grid(area.x0, area.y0, area.x1, area.y1)?;
    let tech = ctx.tech();
    Ok(unfillable_spans(&grid, area, &ctx.surface(), |item| tech.recipe_enabled(item)))
}

pub(super) fn unfillable_spans(grid: &Grid, area: BoxI, surface: &str, enabled: impl Fn(&str) -> bool) -> Vec<WetSlotSpan> {
    let mut spans = Vec::new();
    let mut band = BTreeMap::<Tile, char>::new();
    let mut finish_band = |band: &mut BTreeMap<Tile, char>, end| {
        if let Some((reason, &(start, _))) = unfillable(surface, band, &enabled).zip(band.keys().next()) {
            spans.push(WetSlotSpan { columns: (start, end), reason });
        }
        band.clear();
    };
    for x in area.x0..area.x1 {
        let before = band.len();
        band.extend((area.y0..area.y1).filter_map(|y| {
            let tile = (x, y);
            let ch = grid.at_char(tile);
            (is_liquid_char(ch) || is_meltable_char(ch)).then_some((tile, ch))
        }));
        if band.len() == before {
            finish_band(&mut band, x);
        }
    }
    finish_band(&mut band, area.x1);
    spans
}

/// Why placement cannot fill `wet` now: more tiles than one fill may cover, a tile
/// this surface has no cover for, or a fill material whose recipe is still locked.
fn unfillable(surface: &str, wet: &BTreeMap<Tile, char>, enabled: impl Fn(&str) -> bool) -> Option<String> {
    let &(first, _) = wet.keys().next()?;
    if wet.len() as i64 > FILL_MAX {
        return Some(format!("x={first} 起有 {} 格水面/熔岩，超过一次填海上限 {FILL_MAX}", wet.len()));
    }
    let Ok(plan) = planet_terrain_plan(surface, wet, &[], CONCRETE_ITEM, false) else {
        return Some(format!("x={first} 起有 {} 格水面/熔岩，这个星球上填不了", wet.len()));
    };
    let locked: Vec<&str> = plan["bom"].as_object().into_iter().flatten()
        .map(|(item, _)| item.as_str()).filter(|item| !enabled(item)).collect();
    (!locked.is_empty()).then(|| format!(
        "x={first} 起有 {} 格水面/熔岩，填海材料 {} 还没解锁", wet.len(), locked.join("、")))
}

/// Tiles a spawner or worm must stay clear of where the bus would grow: closer and
/// placement hits it, or the new modules sit in its attack range.
const NEST_CLEAR: i64 = 32;

/// Why the bus should not grow from x0 to x1 (trunk and module rows `depth` deep):
/// spawners or worms within `NEST_CLEAR` of it. A failed query counts as none.
pub(super) fn nests_near(ctx: &LogisticsContext, bus: &BusState, x0: i64, x1: i64, depth: i64) -> Result<Option<String>> {
    if x1 <= x0 {
        return Ok(None);
    }
    let area = growth_area(bus, x0, x1, depth);
    Ok(nest_reason(&nest_points(ctx, &area), &area))
}

pub(super) fn nest_blocked_slots(
    ctx: &LogisticsContext, bus: &BusState, first: i64, width: i64, depth: i64, count: i64,
) -> Vec<Option<String>> {
    let area = growth_area(bus, first, first + count - 1 + width, depth);
    let points = nest_points(ctx, &area);
    (first..first + count)
        .map(|x| nest_reason(&points, &growth_area(bus, x, x + width, depth)))
        .collect()
}

fn growth_area(bus: &BusState, x0: i64, x1: i64, depth: i64) -> BoxI {
    let geom = bus.geom();
    BoxI::new(x0, geom.north_edge(bus.rows() + 2) - 1, x1, geom.slot_y() + depth.max(1))
}

fn nest_points(ctx: &LogisticsContext, area: &BoxI) -> Vec<(f64, f64)> {
    let near = area.expanded(NEST_CLEAR);
    let center = ((near.x0 + near.x1) / 2, (near.y0 + near.y1) / 2);
    let radius = (near.width() as f64).hypot(near.height() as f64) / 2.0 + 1.0;
    let Ok(found) = ctx.bridge().call("enemy_bases", json!({
        "center": [center.0, center.1], "radius": radius, "raw": true, "surface": ctx.surface(),
    })) else {
        return vec![];
    };
    found.list_of("points").iter()
        .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
        .collect()
}

fn nest_reason(points: &[(f64, f64)], area: &BoxI) -> Option<String> {
    nests_in(points, area).map(|(n, (x, y))| format!(
        "x={} 往东要占的地方 {NEST_CLEAR} 格内有 {n} 个虫巢/虫塔（最近在 ({x:.0},{y:.0})），模块会放不下或一建好就挨打",
        area.x0
    ))
}

/// How many of `points` lie within `NEST_CLEAR` of `area`, and the first of them.
fn nests_in(points: &[(f64, f64)], area: &BoxI) -> Option<(usize, (f64, f64))> {
    let near = area.expanded(NEST_CLEAR);
    let hits: Vec<_> = points.iter().copied()
        .filter(|&(x, y)| near.contains_tile((x.floor() as i64, y.floor() as i64)))
        .collect();
    hits.first().map(|&first| (hits.len(), first))
}

pub(super) fn add_by_bus(ctx: &LogisticsContext, plan: &mut Plan, bus: &BusState, instant_research: bool) -> Result<()> {
    let Some(before) = plan.steps.iter().position(|step| bus_step(&step.kind)) else {
        return Ok(());
    };
    let Some(bounds) = ctx
        .with_snap(|snap| {
            snap.spatial
                .districts
                .get(&plan.district_id)
                .map(|d| d.bounds)
        })
        .flatten()
    else {
        return Ok(());
    };
    let data = ctx.data();
    let width: i64 = plan
        .steps
        .iter()
        .filter(|step| bus_step(&step.kind))
        .filter_map(|step| production::layout(&step.kind, &json!(step.params), &data).ok())
        .map(|layout| layout.size().0 + bus.slot_gap)
        .sum();
    if width <= 0 {
        return Ok(());
    }
    let new_lanes = plan
        .steps
        .iter()
        .filter(|step| bus_step(&step.kind))
        .flat_map(|step| step.outputs.keys())
        .filter(|item| !data.is_fluid(item) && bus.lane_of(item).is_none())
        .count() as i64;
    let geom = bus.geom();
    let reach = bridge_width(ctx, bus)?;
    let area = BoxI::new(
        (bus.end_x - reach - 4).max(bus.x0 + 2).max(bounds.x0),
        (geom.north_edge(bus.rows() + new_lanes + 1) - 1).max(bounds.y0),
        (bus.end_x + width + 32)
            .min(bus.end_x + LOOK_MAX)
            .min(bounds.x1),
        geom.slot_y().min(bounds.y1),
    );
    if area.height() == 0 || area.width() == 0 {
        return Ok(());
    }
    let grid = ctx.scan_grid(area.x0, area.y0, area.x1, area.y1)?;
    let wide: Vec<_> = spans(&grid, &area)
        .into_iter()
        .filter(|&(start, end)| {
            end - start + 1 > reach && !bus.gaps.iter().any(|&(a, b)| a <= start && end <= b)
        })
        .collect();
    if wide.is_empty() {
        return Ok(());
    }
    let mut step = PlanStep::new("terrain", "terrain", "清理总线走廊");
    step.params = super::district::map(
        json!({"rows":[area.y0,area.y1],"spans":wide,"surface":ctx.surface()}),
    );
    let raw = terrain_materials(ctx, &step, false)?;
    let bom: BTreeMap<String, i64> = serde_json::from_value(raw["bom"].clone())?;
    if bom.is_empty() {
        return Ok(());
    }
    step.bom = bom.into_iter().collect();
    let items: Vec<_> = step.bom.keys().cloned().collect();
    if !instant_research && data.lab_inputs.contains(&plan.product) {
        check_science_materials(ctx, &plan.product, &items)?;
    }
    let path = ctx.tech().path_for_recipes(&items);
    step.research = path.techs;
    for (item, count) in &step.bom {
        *plan.bom.entry(item.clone()).or_default() += count;
    }
    plan.warnings
        .push(format!("总线施工前需要改地形，材料：{}", raw["bom"]));
    for next in plan
        .steps
        .iter_mut()
        .skip(before)
        .filter(|other| bus_step(&other.kind))
    {
        next.needs.push(step.id.clone());
    }
    plan.steps.insert(before, step);
    Ok(())
}

fn check_science_materials(ctx: &LogisticsContext, pack: &str, materials: &[String]) -> Result<()> {
    let tech = ctx.tech();
    for item in materials.iter().filter(|item| !tech.recipe_enabled(item)) {
        let path = tech.path_for_recipes(&[item.clone()]);
        if let Some(name) = path.techs.iter().find(|name| {
            tech.techs.get(*name).is_some_and(|t| t.ingredients.contains_key(pack))
        }) {
            return Err(Error::Command(format!(
                "这条产线无法生产首批 {pack}。总线改地形需要 {item}，其前置科技 {name} 需要 {pack}。请改用无需这项改地形的工业区，或先从已有产线供给科技包。"
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_science_terrain(ctx: &LogisticsContext, plan: &Plan) -> Result<()> {
    if !ctx.data().lab_inputs.contains(&plan.product) { return Ok(()); }
    for step in plan.steps.iter().filter(|s| s.kind == "terrain"
        && !matches!(s.status.as_str(), "done" | "skipped"))
    {
        let recorded: Vec<_> = step.bom.keys().cloned().collect();
        if check_science_materials(ctx, &plan.product, &recorded).is_err() {
            let work = terrain_materials(ctx, step, false)?;
            let required = work["bom"].as_object().into_iter()
                .flat_map(|bom| bom.keys().cloned()).collect::<Vec<_>>();
            if let Err(error) = check_science_materials(ctx, &plan.product, &required) {
                return Err(Error::Command(format!(
                    "计划 {}。{error} 换址时可用 abandon_plan 关闭当前计划，再按原产物重新规划。", plan.id,
                )));
            }
        }
    }
    Ok(())
}

fn terrain_materials(ctx: &LogisticsContext, step: &PlanStep, strict: bool) -> Result<Json> {
    let (y0, y1): (i64, i64) = serde_json::from_value(step.params["rows"].clone())?;
    let spans: Vec<(i64, i64)> = serde_json::from_value(step.params["spans"].clone())?;
    let surface = ctx.surface();
    if step
        .params
        .get("surface")
        .and_then(Json::as_str)
        .is_some_and(|s| s != surface)
    {
        return Err(Error::Value("改地形步骤属于其他表面".into()));
    }
    let ctx_store = super::district::store(ctx)?;
    let district = ctx.active_district_id();
    let others = ctx_store.with_snapshot(Some(&surface), |s| {
        s.spatial_registry()
            .query_obstacles(None, &[district], &[], true, true)
    })?;
    let mut tiles = BTreeMap::new();
    let mut cliffs = Vec::new();
    let mut size = 0;
    for (a, b) in spans {
        let width = b.saturating_sub(a).saturating_add(1);
        let height = y1.saturating_sub(y0);
        if ![a, b, y0, y1].iter().all(|n| n.unsigned_abs() < 1_000_000)
            || width <= 0
            || height <= 0
            || width > LOOK_MAX
            || height > 1024
        {
            return Err(Error::Value("改地形走廊的范围无效".into()));
        }
        let area = BoxI::new(a, y0, b + 1, y1);
        size += area.width() * area.height();
        if size > 160_000
            || (strict && (width > SPAN_MAX || others.iter().any(|o| o.overlaps(&area))))
        {
            return Err(Error::Command(
                "改地形范围过大或进入其他领地与公共走廊".into(),
            ));
        }
        let (mut new_tiles, new_cliffs) = collect(ctx, &area, strict, None)?;
        tiles.append(&mut new_tiles);
        for cliff in new_cliffs {
            if !cliffs.contains(&cliff) {
                cliffs.push(cliff);
            }
        }
    }
    if strict && tiles.len() as i64 > FILL_MAX {
        return Err(Error::Command(format!(
            "总线走廊需要改地形 {} 格，超过单次上限 {FILL_MAX}",
            tiles.len()
        )));
    }
    let overlay = step
        .params
        .get("overlay_item")
        .and_then(Json::as_str)
        .unwrap_or(CONCRETE_ITEM);
    planet_terrain_plan(&surface, &tiles, &cliffs, overlay, false)
}

pub(super) fn advance(
    ctx: &LogisticsContext,
    id: &str,
    step: &PlanStep,
    mode: &str,
) -> Result<Json> {
    let work = terrain_materials(ctx, step, true)?;
    let stages = work.list_of("stages");
    if stages.is_empty() {
        return Ok(json!({"state":"done","stage":"terrain"}));
    }
    let locked: Vec<_> = work["bom"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(item, _)| !ctx.tech().recipe_enabled(item))
        .map(|(item, _)| item.as_str())
        .collect();
    if !locked.is_empty() {
        return Ok(json!({"state":"waiting_terrain","reason":"尚未解锁改地形材料","items":locked}));
    }
    let results = submit(ctx, mode, &format!("{id}:{}", step.id), stages)?;
    if results.iter().any(|result| result["ok"] == false) {
        return Ok(
            json!({"state":"blocked","reason":"工程师尚未接受改地形任务","results":results}),
        );
    }
    if mode == "instant"
        && terrain_materials(ctx, step, true)?
            .list_of("stages")
            .is_empty()
    {
        return Ok(json!({"state":"done","stage":"terrain","results":results}));
    }
    Ok(
        json!({"state":"waiting_terrain","reason":"等总线走廊改地形完成后继续施工","results":results}),
    )
}

pub(crate) fn submit(
    ctx: &LogisticsContext,
    mode: &str,
    key: &str,
    stages: &[Json],
) -> Result<Vec<Json>> {
    let surface = ctx.surface();
    let agent = ctx.settings().agent_id;
    let bridge = ctx.bridge();
    let mut out = Vec::with_capacity(stages.len());
    for stage in stages {
        let mut payload = stage.clone();
        let label = format!(
            "{surface}:{key}:{}:{}",
            stage["tile_item"], stage["overlay_item"]
        );
        payload["mode"] = json!(mode);
        payload["surface"] = json!(surface);
        payload["agent"] = json!(agent);
        payload["request_id"] = json!(label);
        let mut result = bridge.call("terraform", payload)?;
        result["ok"] = json!(mode != "character" || crate::core::utils::truthy(&result["queued"]));
        out.push(result);
    }
    Ok(out)
}

fn narrow_belt_columns(
    rows: &[Json],
    corridors: &[&CorridorLease],
    y0: i64,
    y1: i64,
    reach: i64,
) -> Vec<i64> {
    let mut out = Vec::new();
    for row in rows {
        if row["reason"] != "ai_entity" {
            continue;
        }
        let Some((x, y)) = row["x"].as_f64().zip(row["y"].as_f64()) else {
            continue;
        };
        if !(y0 as f64 <= y && y < y1 as f64) {
            continue;
        }
        let tile = (x.floor() as i64, y.floor() as i64);
        let matching_narrow = corridors.iter().any(|lease| {
            if !lease.boxes.iter().any(|bbox| bbox.contains_tile(tile)) {
                return false;
            }
            // Only bridge narrow north-south belt crossings whose horizontal
            // footprint on this row fits within underground-belt reach; ignore
            // horizontal belt_trunk runs lying along a bus lane.
            let (mut min_x, mut max_x) = (i64::MAX, i64::MIN);
            for bbox in &lease.boxes {
                if bbox.y0 <= tile.1 && tile.1 < bbox.y1 {
                    min_x = min_x.min(bbox.x0);
                    max_x = max_x.max(bbox.x1);
                }
            }
            max_x > min_x && max_x - min_x <= reach
        });
        if matching_narrow {
            out.push(tile.0);
        }
    }
    out
}

fn valid_gaps_to_open(
    spans: Vec<(i64, i64)>,
    before: &BusState,
    reach: i64,
    data: std::sync::Arc<crate::rules::GameData>,
) -> Vec<(i64, i64)> {
    let candidates = gaps_to_open(spans, before, reach);
    if candidates.is_empty() {
        return candidates;
    }
    let mut kept = Vec::new();
    let mut state = before.clone();
    for (a, b) in candidates {
        let mut trial = state.clone();
        trial.gaps.retain(|&(c, d)| d < a || b < c);
        trial.gaps.push((a, b));
        trial.gaps.sort_unstable();
        let mgr = BusManager::new(trial.clone(), data.clone());
        let ok = mgr.full_layout_of(&trial, true).ok().is_some_and(|lay| {
            (!trial.trim_shared || mgr.full_layout_of(&trial, false).is_ok())
                && lay.collisions().is_empty()
                && crate::geometry::templates::base::underground_pairs(&lay, &data)
                    .1
                    .is_empty()
        });
        if ok {
            state = trial;
            kept.push((a, b));
        }
    }
    kept
}

pub(super) fn narrow_gaps(
    ctx: &LogisticsContext,
    before: &BusState,
    trial: &BusState,
    conflicts: &Json,
) -> Result<Vec<(i64, i64)>> {
    let geom = trial.geom();
    let y0 = geom.north_edge(trial.rows()) - 1;
    let y1 = geom.slot_y();
    let rows = conflicts.list_of("conflicts");
    let xy = |row: &Json| {
        let (x, y) = row["x"].as_f64().zip(row["y"].as_f64())?;
        (y0 as f64 <= y && y < y1 as f64).then_some((x.floor() as i64, y.floor() as i64))
    };
    let ground_hit = rows.iter()
        .filter(|row| matches!(row["reason"].as_str(), Some("water" | "meltable" | "cliff")))
        .filter_map(|row| xy(row).map(|(x, _)| x))
        .min();
    let reach = bridge_width(ctx, before)?;
    let belt_columns = if rows.iter().any(|row| row["reason"] == "ai_entity") {
        ctx.with_snap(|snap| {
            let corridors: Vec<_> = snap
                .spatial
                .corridors
                .values()
                .filter(|lease| super::district::is_managed_belt(lease))
                .collect();
            narrow_belt_columns(rows, &corridors, y0, y1, reach)
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    if ground_hit.is_none() && belt_columns.is_empty() {
        return Ok(vec![]);
    }
    let mut spans_to_bridge = Vec::new();
    if let Some(hit) = ground_hit {
        let x0 = (hit.min(before.end_x) - reach - 4).max(before.x0 + 2);
        let x1 = trial.end_x.max(hit + 1) + reach + 4;
        if x1 > x0 && x1 - x0 <= LOOK_MAX {
            let area = BoxI::new(x0, y0, x1, y1);
            let grid = ctx.scan_grid(x0, y0, x1, y1)?;
            spans_to_bridge.extend(spans(&grid, &area).into_iter()
                .filter(|&(a, b)| b >= hit - 1 || a >= before.end_x));
        }
    }
    spans_to_bridge.extend(belt_columns.into_iter().map(|x| (x, x)));
    Ok(valid_gaps_to_open(spans_to_bridge, before, reach, ctx.data()))
}

pub(super) fn pipe_lane_gaps(
    ctx: &LogisticsContext,
    bus: &BusManager,
    pending: &Diff,
    conflicts: &Json,
) -> BTreeMap<i64, Vec<(i64, i64)>> {
    let district = ctx.active_district_id();
    let managed = ctx.with_snap(|snapshot| {
        snapshot.spatial.corridors.values()
            .filter(|lease| super::district::is_managed_pipe(lease, &district))
            .flat_map(|lease| lease.boxes.iter().copied())
            .collect::<Vec<_>>()
    }).unwrap_or_default();
    pipe_lane_gaps_from(bus, pending, conflicts, &managed)
}

fn pipe_lane_gaps_from(
    bus: &BusManager,
    pending: &Diff,
    conflicts: &Json,
    managed: &[BoxI],
) -> BTreeMap<i64, Vec<(i64, i64)>> {
    let proposed: BTreeSet<_> = conflicts.list_of("conflicts").iter().filter_map(|row| {
        if row["reason"] != "ai_entity" || !matches!(row["what"].as_str(), Some("pipe" | "pipe-to-ground")) {
            return None;
        }
        let tile = (row["x"].as_f64()?.floor() as i64, row["y"].as_f64()?.floor() as i64);
        let blocker = (row["at"]["x"].as_f64()?.floor() as i64, row["at"]["y"].as_f64()?.floor() as i64);
        (tile == blocker && pending.add.iter().any(|e| {
            e.role == "bus-lane" && e.tile() == tile && row["name"] == e.name
        })).then_some(tile)
    }).collect();
    if proposed.is_empty() || managed.is_empty() { return BTreeMap::new(); }
    let geom = bus.state.geom();
    let mut state = bus.state.clone();
    let mut gaps = BTreeMap::<i64, Vec<(i64, i64)>>::new();
    for (x, y) in proposed {
        if !managed.iter().any(|area| area.contains_tile((x, y))) { continue; }
        let Some(lane) = state.lanes.iter().find(|lane| geom.lane_row(lane.index) == y) else { continue; };
        if x <= lane.fc + 1 || x >= state.end_x { continue; }
        let windows = state.lane_gaps.entry(lane.index).or_default();
        if !windows.iter().any(|&(left, right)| (left..=right).contains(&x)) {
            windows.push((x, x));
            gaps.entry(lane.index).or_default().push((x, x));
        }
    }
    if !gaps.is_empty() && bus.bus_entities(&state, true).is_err() {
        return BTreeMap::new();
    }
    gaps
}

/// Trunk gaps that bridge `spans`. Two gaps need a tile between one's underground
/// exit and the next one's entrance, so spans less than that apart, or that close
/// to a gap the bus already has, become one wider gap; the caller replaces the
/// existing gaps a returned one covers.
fn gaps_to_open(mut spans: Vec<(i64, i64)>, before: &BusState, reach: i64) -> Vec<(i64, i64)> {
    let near = |(a, b): (i64, i64), (c, d): (i64, i64)| a - 2 <= d && c <= b + 2;
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for span in spans {
        let span = before.gaps.iter().copied().filter(|&gap| near(span, gap))
            .fold(span, |(a, b), (c, d)| (a.min(c), b.max(d)));
        match merged.last_mut() {
            Some(last) if near(*last, span) => *last = (last.0.min(span.0), last.1.max(span.1)),
            _ => merged.push(span),
        }
    }
    merged.into_iter().filter(|&(a, b)| {
        b - a + 1 <= reach && a > before.x0 + 1
            && !before.gaps.contains(&(a, b))
            && !before.taps.iter().any(|t| (a - 1..=b + 1).contains(&t.x))
            && !before.feeds.iter().any(|f| (a - 1..=b + 1).contains(&f.c))
    }).collect()
}

fn belt_trunk_shift(blockers: &[(Tile, i64)], corridors: &[&CorridorLease]) -> Option<i64> {
    let mut shift = 0;
    for &(occupied, proposed_x) in blockers {
        let right = corridors.iter()
            .filter(|lease| lease.boxes.iter().any(|bbox| bbox.contains_tile(occupied)))
            .flat_map(|lease| lease.boxes.iter())
            .filter(|bbox| bbox.y0 <= occupied.1 && occupied.1 < bbox.y1)
            .map(|bbox| bbox.x1).max()?;
        // Allow room for the next splitter or underground endpoint.
        shift = shift.max(right.saturating_sub(proposed_x).saturating_add(4));
    }
    (1..=LOOK_MAX).contains(&shift).then_some(shift)
}

pub(super) fn slot_after_belt_trunks(ctx: &LogisticsContext, x: i64, preflight: &Json) -> Option<i64> {
    let conflicts = preflight.list_of("conflicts");
    if conflicts.is_empty() || preflight["preflight"]["conflict"].as_u64() != Some(conflicts.len() as u64) {
        return None;
    }
    let blockers: Vec<_> = conflicts.iter().map(|row| {
        if row["reason"] != "ai_entity" {
            return None;
        }
        let tx = row["at"]["x"].as_f64()?.floor() as i64;
        let ty = row["at"]["y"].as_f64()?.floor() as i64;
        let proposed_x = row["x"].as_f64()?.floor() as i64;
        Some(((tx, ty), proposed_x))
    }).collect::<Option<_>>()?;
    let shift = ctx.with_snap(|snapshot| {
        let corridors: Vec<_> = snapshot.spatial.corridors.values()
            .filter(|lease| super::district::is_managed_belt(lease))
            .collect();
        belt_trunk_shift(&blockers, &corridors)
    }).flatten()?;
    x.checked_add(shift)
}

#[cfg(test)]
mod tests {
    use super::{belt_trunk_shift, collect_placement_terrain, gaps_to_open, nests_in, pipe_lane_gaps_from, unfillable, BoxI, BusManager, Cliff, CorridorLease, Diff, Entity, PlacementTerrain};

    #[test]
    fn nests_within_clearance_of_the_growth_area_count() {
        let area = BoxI::new(600, -490, 660, -460);
        // bus-research2: a spawner at (639.5,-468.5) sits inside the strip.
        assert_eq!(nests_in(&[(639.5, -468.5), (900.0, -468.0)], &area), Some((1, (639.5, -468.5))));
        assert_eq!(nests_in(&[(691.0, -470.0)], &area), Some((1, (691.0, -470.0))));
        assert_eq!(nests_in(&[(693.0, -470.0), (630.0, -400.0)], &area), None);
    }
    use serde_json::json;

    #[test]
    fn a_belt_beside_an_existing_gap_widens_it_instead_of_being_skipped() {
        let mut bus = crate::geometry::bus_layout::BusState::new(-31, 83);
        bus.gaps = vec![(353, 353)];
        // bus-main: a second belt at 354 beside the gap at 353, a third at 356.
        assert_eq!(gaps_to_open(vec![(354, 354), (356, 356)], &bus, 4), vec![(353, 356)]);
        // Too wide for one underground: nothing to open, as before.
        assert_eq!(gaps_to_open(vec![(354, 354), (356, 356)], &bus, 3), vec![]);
        // Far from any gap: opened on its own.
        assert_eq!(gaps_to_open(vec![(400, 400)], &bus, 4), vec![(400, 400)]);
        // Already bridged: nothing new.
        assert_eq!(gaps_to_open(vec![(353, 353)], &bus, 4), vec![]);
    }

    #[test]
    fn module_rows_need_unlocked_fill_for_their_water() {
        let wet: std::collections::BTreeMap<(i64, i64), char> = [((441, 89), '~'), ((442, 89), '~'), ((443, 90), '~')].into();
        let why = unfillable("nauvis", &wet, |_| false).unwrap();
        assert!(why.starts_with("x=441 起有 3 格") && why.contains("landfill"), "{why}");
        assert_eq!(unfillable("nauvis", &wet, |_| true), None);
        assert_eq!(unfillable("nauvis", &Default::default(), |_| false), None);
        let sea: std::collections::BTreeMap<(i64, i64), char> = (0..4001).map(|x| ((x, 0), '~')).collect();
        assert!(unfillable("nauvis", &sea, |_| true).unwrap().contains("超过一次填海上限"));
    }

    #[test]
    fn targeted_clearance_matches_the_cliff_even_outside_its_footprint() {
        let cliff = Cliff { at: (1934.0, 478.5), bounds: BoxI::new(1931, 479, 1936, 481) };
        let anchor_tile = BoxI::new(1934, 478, 1935, 479);
        let blocking_tile = BoxI::new(1932, 479, 1933, 480);

        assert!(!cliff.in_scope(&anchor_tile, None));
        assert!(cliff.in_scope(&blocking_tile, None));
        assert!(cliff.in_scope(&anchor_tile, Some(cliff.at)));
        assert!(!cliff.in_scope(&blocking_tile, Some((1930.0, 478.5))));
    }

    #[test]
    fn an_existing_belt_trunk_can_supply_a_slot_beyond_its_end() {
        let trunk = CorridorLease {
            corridor_id: "cor:belt:p11:input".into(),
            kind: "belt_trunk".into(),
            boxes: vec![BoxI::new(842, 52, 976, 54), BoxI::new(975, 54, 976, 58)],
            metadata: Default::default(),
        };
        assert_eq!(belt_trunk_shift(&[((957, 52), 957)], &[&trunk]), Some(23));
        assert_eq!(belt_trunk_shift(&[((957, 52), 957), ((958, 54), 958)], &[&trunk]), None);
    }

    #[test]
    fn terrain_clearance_uses_only_reported_conflicts_and_refuses_player_obstructions() {
        let entities = [
            Entity { x: 3, y: 4, w: 2, h: 1, ..Entity::default() },
            Entity { x: 8, y: 4, w: 1, h: 1, ..Entity::default() },
        ];
        let mut response = json!({
            "preflight":{"conflict":1,"player_block":0,"self_block":0},
            "conflicts":[{"i":1,"reason":"water"}]
        });
        let mut terrain = PlacementTerrain::default();
        assert!(collect_placement_terrain(&response, &entities, &mut terrain).is_some());
        assert_eq!(terrain.water, [(3, 4), (4, 4)].into());
        assert!(terrain.cliffs.is_empty());
        response["preflight"]["conflict"] = json!(2);
        assert!(collect_placement_terrain(&response, &entities, &mut PlacementTerrain::default()).is_none());
        let rows = response["conflicts"].as_array_mut().unwrap();
        rows.push(json!({"i":2,"reason":"cliff","at":{"x":9,"y":3.5}}));
        let mut mixed = PlacementTerrain::default();
        assert!(collect_placement_terrain(&response, &entities, &mut mixed).is_some());
        assert_eq!(mixed.water, terrain.water);
        assert_eq!(mixed.cliffs, [(9.,3.5)]);
        response["conflicts"].as_array_mut().unwrap().pop();
        response["conflicts"].as_array_mut().unwrap().push(json!({
            "i":2,"reason":"ai_entity","what":"small-electric-pole","at":{"x":8.5,"y":4.5}
        }));
        let mut obstructed = PlacementTerrain::default();
        assert!(collect_placement_terrain(&response, &entities, &mut obstructed).is_some());
        assert_eq!(obstructed.water, terrain.water);
        assert_eq!(obstructed.obstructions, [json!({
            "reason":"ai_entity","what":"small-electric-pole","at":{"x":8.5,"y":4.5}
        })]);
        response["conflicts"][1]["reason"] = json!("human_entity");
        assert!(collect_placement_terrain(&response, &entities, &mut PlacementTerrain::default()).is_none());
        let meltable = json!({
            "preflight":{"conflict":1,"player_block":0,"self_block":0},
            "conflicts":[{"i":1,"reason":"meltable"}]
        });
        let mut ice = PlacementTerrain::default();
        assert!(collect_placement_terrain(&meltable, &entities, &mut ice).is_some());
        assert_eq!(ice.water, [(3, 4), (4, 4)].into());
    }

    #[test]
    fn pipe_lane_gaps_bridges_only_managed_pipes_on_bus_lanes() {
        let data = crate::rules::gamedata::bundled();
        let items = ["iron-plate".into(), "copper-plate".into()];
        let mut bus = BusManager::create(0, -244, &items, "transport-belt", 6, 4,
            "small-electric-pole", &Default::default(), data, true).unwrap();
        bus.state.end_x = 30;
        let y0 = bus.state.geom().lane_row(0);
        let y1 = bus.state.geom().lane_row(1);
        let pending = Diff { add: bus.bus_entities(&bus.state, true).unwrap(), remove: vec![] };
        let managed = [BoxI::new(10, y1, 11, y1 + 1), BoxI::new(1, y0, 2, y0 + 1), BoxI::new(30, y0, 31, y0 + 1)];
        let conflicts = json!({
            "conflicts": [
                // Managed pipe-to-ground on lane 1 at x=10 -> bridged.
                {"name": "transport-belt", "x": 10.5, "y": y1 as f64 + 0.5, "reason": "ai_entity", "what": "pipe-to-ground", "at": {"x": 10.5, "y": y1 as f64 + 0.5}},
                // Unmanaged pipe outside managed corridor boxes -> ignored.
                {"name": "transport-belt", "x": 14.5, "y": y1 as f64 + 0.5, "reason": "ai_entity", "what": "pipe", "at": {"x": 14.5, "y": y1 as f64 + 0.5}},
                // Non-pipe entity -> ignored.
                {"name": "transport-belt", "x": 10.5, "y": y0 as f64 + 0.5, "reason": "ai_entity", "what": "assembling-machine-1", "at": {"x": 10.5, "y": y0 as f64 + 0.5}},
                // Too close to lane start (fc+1) or at end_x -> ignored.
                {"name": "transport-belt", "x": 1.5, "y": y0 as f64 + 0.5, "reason": "ai_entity", "what": "pipe-to-ground", "at": {"x": 1.5, "y": y0 as f64 + 0.5}},
                {"name": "transport-belt", "x": 30.5, "y": y0 as f64 + 0.5, "reason": "ai_entity", "what": "pipe-to-ground", "at": {"x": 30.5, "y": y0 as f64 + 0.5}}
            ]
        });
        let gaps = pipe_lane_gaps_from(&bus, &pending, &conflicts, &managed);
        assert_eq!(gaps, std::collections::BTreeMap::from([(1, vec![(10, 10)])]));
    }

    #[test]
    fn pipe_lane_gaps_widens_adjacent_underground_endpoint_and_rejects_oversized_spans() {
        let data = crate::rules::gamedata::bundled();
        let items = ["iron-plate".into(), "copper-plate".into()];
        let mut bus = BusManager::create(0, -244, &items, "transport-belt", 6, 4,
            "small-electric-pole", &Default::default(), data, true).unwrap();
        bus.state.end_x = 30;
        bus.state.lane_gaps.insert(1, vec![(10, 10)]);
        let y1 = bus.state.geom().lane_row(1);
        let pending = Diff { add: bus.bus_entities(&bus.state, true).unwrap(), remove: vec![] };
        // Underground exit sits at x=11; a managed pipe there widens the gap to 10..=11.
        let managed = [BoxI::new(11, y1, 16, y1 + 1)];
        let adjacent = json!({
            "conflicts": [
                {"name": "underground-belt", "x": 11.5, "y": y1 as f64 + 0.5, "reason": "ai_entity", "what": "pipe-to-ground", "at": {"x": 11.5, "y": y1 as f64 + 0.5}}
            ]
        });
        assert_eq!(
            pipe_lane_gaps_from(&bus, &pending, &adjacent, &managed),
            std::collections::BTreeMap::from([(1, vec![(11, 11)])]),
        );
        // Spanning 5 tiles (10..=14) exceeds transport-belt underground reach (4) and is refused.
        bus.state.lane_gaps.insert(1, vec![(10, 13)]);
        let pending_wide = Diff { add: bus.bus_entities(&bus.state, true).unwrap(), remove: vec![] };
        let too_wide = json!({
            "conflicts": [
                {"name": "underground-belt", "x": 14.5, "y": y1 as f64 + 0.5, "reason": "ai_entity", "what": "pipe-to-ground", "at": {"x": 14.5, "y": y1 as f64 + 0.5}}
            ]
        });
        assert!(pipe_lane_gaps_from(&bus, &pending_wide, &too_wide, &managed).is_empty());
    }

    #[test]
    fn narrow_gaps_ignores_horizontal_belt_trunks_and_rejects_poison_gaps() {
        use super::{narrow_belt_columns, valid_gaps_to_open};
        // 1) Horizontal belt_trunk along lane y=-293 (width 115 > reach 4) must be ignored,
        //    including at a 1-wide corner box on the same row, while a narrow N-S crossing (width 1) is accepted.
        let horiz = CorridorLease {
            corridor_id: "cor:belt:p12:s4-iron-plate:in_a".into(),
            kind: "belt_trunk".into(),
            boxes: vec![
                BoxI::new(1243, -293, 1244, -292),
                BoxI::new(1244, -293, 1358, -292),
            ],
            metadata: Default::default(),
        };
        let crossing = CorridorLease {
            corridor_id: "cor:belt:crossing".into(),
            kind: "belt_trunk".into(),
            boxes: vec![BoxI::new(1310, -320, 1311, -240)],
            metadata: Default::default(),
        };
        let rows = vec![
            json!({"x": 1243.5, "y": -292.5, "reason": "ai_entity", "what": "transport-belt"}),
            json!({"x": 1260.5, "y": -292.5, "reason": "ai_entity", "what": "transport-belt"}),
            json!({"x": 1310.5, "y": -292.5, "reason": "ai_entity", "what": "transport-belt"}),
        ];
        let cols = narrow_belt_columns(&rows, &[&horiz, &crossing], -340, -238, 4);
        assert_eq!(cols, vec![1310]);

        // 2) valid_gaps_to_open must reject a candidate gap whose merged window with an existing
        //    lane_gap / crossing exceeds underground reach and would break `bus_entities`.
        let data = crate::rules::gamedata::bundled();
        let items = ["iron-plate".into()];
        let mut bus = BusManager::create(
            0,
            -244,
            &items,
            "transport-belt",
            6,
            4,
            "small-electric-pole",
            &Default::default(),
            data.clone(),
            true,
        )
        .unwrap();
        bus.state.end_x = 40;
        // Existing lane_gap [10, 13] (width 4 == transport-belt reach); adding global gap (15, 15)
        // merges into [10..=15] (width 6 > reach 4) and makes bus_entities return Err!
        bus.state.lane_gaps.insert(0, vec![(10, 13)]);
        assert!(
            valid_gaps_to_open(vec![(15, 15)], &bus.state, 4, data.clone()).is_empty(),
            "poison gap that breaks bus_entities must be rejected"
        );
        // Meanwhile an unobstructed gap (25, 25) well clear of [10..=13] is accepted and keeps bus valid.
        assert_eq!(
            valid_gaps_to_open(vec![(25, 25)], &bus.state, 4, data),
            vec![(25, 25)]
        );
    }
}
