use super::registry::Parsed;
use crate::core::{BoxI, Error, Json, Result};
use crate::execution::{district, Runtime};
use crate::geometry::terrain_math::{is_liquid_char, is_meltable_char, planet_terrain_plan, BOOM_ITEM};
use crate::logistics::base::is_tile_in_boxes;
use crate::rules::surface_ctx::canonical_planet;
use serde_json::json;

pub(super) fn run(rt: &Runtime, args: &Parsed) -> Result<Json> {
    let [x0, y0, x1, y1]: [i64; 4] = serde_json::from_value(args.get("area").clone())?;
    if x1 <= x0 || y1 <= y0 {
        return Err(Error::Command("区域必须满足 x1 > x0 且 y1 > y0".into()));
    }
    let ctx = &rt.logistics;
    let surface = ctx.surface();
    let _lock = district::store(ctx)?.lock_game_mutation(Some(&surface))?;
    let (_, no_ai) = ctx.zones()?;
    let mode = args
        .get("build_mode")
        .as_str()
        .unwrap_or_else(|| ctx.perception.build_policy().0.as_str());
    let item = args.get("tile_item").as_str();
    let aquilo = canonical_planet(&surface) == "aquilo";
    if aquilo && item == Some("stone-brick") {
        return Err(Error::Command(
            "Aquilo 可融化冰面只能铺混凝土或强化混凝土".into(),
        ));
    }
    let direct = item.filter(|item| !aquilo || !matches!(*item, "concrete" | "refined-concrete"));
    let survey = if args.get("clear_cliffs") == true {
        Some(crate::execution::terrain::survey_for_clearance(ctx, BoxI::new(x0, y0, x1, y1))?)
    } else {
        None
    };
    let cells = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y)));
    let (bom, stages) = if let Some(tile) = direct {
        let tiles: Vec<_> = cells.collect();
        let mut bill = json!({(tile):tiles.len()});
        let mut stage = json!({"tile_item":tile,"tiles":tiles});
        if let Some((_, cliffs)) = survey.as_ref().filter(|(_, cliffs)| !cliffs.is_empty()) {
            bill[BOOM_ITEM] = json!(cliffs.len());
            stage["cliffs"] = json!(cliffs);
        }
        (bill, vec![stage])
    } else {
        let (tiles, cliffs) = match survey {
            Some(survey) => survey,
            None => {
                let grid = ctx.scan_grid(x0, y0, x1, y1)?;
                let tiles = cells.filter_map(|at| {
                    let ch = grid.at_char(at);
                    (is_liquid_char(ch) || is_meltable_char(ch)).then_some((at, ch))
                }).collect();
                (tiles, vec![])
            }
        };
        let plan = planet_terrain_plan(&surface, &tiles, &cliffs, item.unwrap_or("concrete"), false)?;
        (
            plan["bom"].clone(),
            plan["stages"].as_array().unwrap().clone(),
        )
    };
    for stage in &stages {
        for key in ["tiles", "overlay_tiles"] {
            if stage[key]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| is_tile_in_boxes((p[0].as_i64().unwrap(), p[1].as_i64().unwrap()), &no_ai))
            {
                return Err(Error::Command("施工区域内有 [NO_AI] 禁建格".into()));
            }
        }
    }
    let clear = if args.get("clear_cliffs") == true { ":clear-cliffs" } else { "" };
    let label = format!("terrain:{x0}:{y0}:{x1}:{y1}:{}{clear}", item.unwrap_or("auto"));
    let results = crate::execution::terrain::submit(ctx, mode, &label, &stages)?;
    let ok = results.iter().all(|result| result["ok"] == true);
    Ok(
        json!({"ok":ok,"surface":surface,"mode":mode,"bom":bom,"stages":results.len(),"results":results}),
    )
}
