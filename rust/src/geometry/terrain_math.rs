//! 全星球改地形规划。

use crate::core::utils::{Error, Result};
use crate::rules::surface_ctx::{canonical_planet, planet_profile};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const FILL_ITEM: &str = "landfill";
pub const BOOM_ITEM: &str = "cliff-explosives";
pub const FOUNDATION_ITEM: &str = "foundation";
pub const ICE_PLATFORM_ITEM: &str = "ice-platform";
pub const CONCRETE_ITEM: &str = "concrete";
pub const REFINED_CONCRETE_ITEM: &str = "refined-concrete";
pub const SPACE_FOUNDATION_ITEM: &str = "space-platform-foundation";
pub const FILL_MAX: i64 = 4000;
pub const SPAN_MAX: i64 = 300;
pub const LOOK_MAX: i64 = 1500;
pub const MARGIN: i64 = 30;
pub const SLOT_ROWS: i64 = 10;
pub const MERGE: i64 = 3;

pub fn is_liquid_char(c: char) -> bool {
    matches!(c, '~' | 'L' | 'O' | 'D' | 'I' | 'W')
}
pub fn is_meltable_char(c: char) -> bool {
    c == 'M'
}
pub fn is_rail_support_liquid(c: char) -> bool {
    c == 'O' || c == 'I'
}
pub fn is_block_char(c: char) -> bool {
    is_liquid_char(c) || is_meltable_char(c) || c == 'X' || c == 'H'
}

pub fn tile_label(item: &str) -> String {
    match item {
        FILL_ITEM => "填海材料",
        FOUNDATION_ITEM => "地基(foundation)",
        ICE_PLATFORM_ITEM => "冰台(ice-platform)",
        CONCRETE_ITEM => "混凝土(concrete)",
        REFINED_CONCRETE_ITEM => "强化混凝土(refined-concrete)",
        SPACE_FOUNDATION_ITEM => "太空平台地基",
        other => other,
    }
    .to_string()
}

/// 按栅格字符与所在星球返回 (基础填海物品, 二层防融化覆盖物品)。
pub fn cover_for_char(ch: char, surface: &str, concrete_item: &str) -> Result<(Option<String>, Option<String>)> {
    if concrete_item == "stone-brick" {
        return Err(Error::Value("Aquilo 可融化冰面只能铺 concrete / refined-concrete，stone-brick 与 meltable 层冲突".into()));
    }
    Ok(match ch {
        'L' | 'O' | 'D' => (Some(FOUNDATION_ITEM.into()), None),
        'I' => (Some(ICE_PLATFORM_ITEM.into()), Some(concrete_item.into())),
        'M' => (None, Some(concrete_item.into())),
        'W' => (Some(FILL_ITEM.into()), None),
        '~' => {
            let p = planet_profile(surface);
            (Some(p.fill_tile.clone().unwrap_or_else(|| FILL_ITEM.into())), if p.overlay_tile.is_some() { Some(concrete_item.into()) } else { None })
        }
        _ => (None, None),
    })
}

pub fn agriculture_soil_for(tile_name: &str, overgrowth: bool) -> Option<String> {
    let t = tile_name.to_lowercase();
    if t.contains("yumako") {
        return Some(if overgrowth { "overgrowth-yumako-soil" } else { "artificial-yumako-soil" }.into());
    }
    if t.contains("jellynut") || t.contains("jelly") {
        return Some(if overgrowth { "overgrowth-jellynut-soil" } else { "artificial-jellynut-soil" }.into());
    }
    if t.starts_with("wetland-") {
        return Some(FILL_ITEM.into());
    }
    None
}

/// 全星球通用区域改地形规划器。
pub fn planet_terrain_plan(surface: &str, grid_tiles: &BTreeMap<(i64, i64), char>, cliffs: &[(f64, f64)], concrete_item: &str, prefer_elevated_rail: bool) -> Result<Value> {
    if concrete_item == "stone-brick" {
        return Err(Error::Value("Aquilo 可融化冰面只能铺 concrete / refined-concrete，不能使用 stone-brick".into()));
    }
    let planet = canonical_planet(surface);
    let mut fill_by_item: BTreeMap<String, Vec<(i64, i64)>> = BTreeMap::new();
    let mut fill_order: IndexMap<String, ()> = IndexMap::new();
    let (mut overlay_only, mut two_stage, mut rail_support) = (Vec::new(), Vec::new(), Vec::new());
    for (pos, ch) in grid_tiles {
        if prefer_elevated_rail && is_rail_support_liquid(*ch) {
            rail_support.push(*pos);
            continue;
        }
        let (fill, overlay) = cover_for_char(*ch, surface, concrete_item)?;
        if let Some(f) = fill {
            fill_order.entry(f.clone()).or_insert(());
            fill_by_item.entry(f).or_default().push(*pos);
            if overlay.is_some() {
                two_stage.push(*pos);
            }
        } else if overlay.is_some() {
            overlay_only.push(*pos);
        }
    }
    let mut bom: BTreeMap<String, i64> = BTreeMap::new();
    for (item, pts) in &fill_by_item {
        if !pts.is_empty() {
            *bom.entry(item.clone()).or_insert(0) += pts.len() as i64;
        }
    }
    let tot_ov = (overlay_only.len() + two_stage.len()) as i64;
    if tot_ov > 0 {
        *bom.entry(concrete_item.into()).or_insert(0) += tot_ov;
    }
    if !cliffs.is_empty() {
        bom.insert(BOOM_ITEM.into(), cliffs.len() as i64);
    }
    let mut stages: Vec<Value> = Vec::new();
    for (item, pts) in &fill_by_item {
        let mut st = json!({"tile_item": item, "tiles": pts.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>()});
        if item == ICE_PLATFORM_ITEM {
            st["overlay_item"] = json!(concrete_item);
        }
        stages.push(st);
    }
    if !overlay_only.is_empty() {
        stages.push(json!({"tile_item": concrete_item, "overlay_item": concrete_item,
            "overlay_tiles": overlay_only.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>(), "tiles": []}));
    }
    let cl: Vec<Value> = cliffs.iter().map(|c| json!([c.0, c.1])).collect();
    if !cliffs.is_empty() {
        if let Some(s0) = stages.first_mut() {
            s0["cliffs"] = json!(cl);
        } else {
            stages.push(json!({"tiles": [], "cliffs": cl}));
        }
    }
    // fill_by_item 序列化时保持插入顺序
    let mut fbi = serde_json::Map::new();
    for k in fill_order.keys() {
        fbi.insert(k.clone(), json!(fill_by_item[k].iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>()));
    }
    Ok(json!({
        "surface": surface, "planet": planet, "bom": bom, "fill_by_item": fbi,
        "overlay_tiles": overlay_only.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>(),
        "two_stage_tiles": two_stage.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>(),
        "rail_support_tiles": rail_support.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>(),
        "cliffs": cl, "stages": stages,
    }))
}

fn fill_item() -> String {
    FILL_ITEM.into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Span {
    pub a: i64,
    pub b: i64,
    #[serde(default)]
    pub water: Vec<(i64, i64)>,
    #[serde(default)]
    pub meltable: Vec<(i64, i64)>,
    #[serde(default)]
    pub cliffs: Vec<(f64, f64)>,
    #[serde(default)]
    pub other: Vec<(i64, i64)>,
    #[serde(default)]
    pub human: bool,
    #[serde(default = "fill_item")]
    pub tile_item: String,
    #[serde(default)]
    pub overlay_item: Option<String>,
    #[serde(default)]
    pub fill_by_item: IndexMap<String, Vec<(i64, i64)>>,
}

impl Span {
    pub fn new(a: i64, b: i64) -> Span {
        Span { a, b, water: vec![], meltable: vec![], cliffs: vec![], other: vec![], human: false, tile_item: FILL_ITEM.into(), overlay_item: None, fill_by_item: IndexMap::new() }
    }
    pub fn width(&self) -> i64 {
        self.b - self.a + 1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Survey {
    pub rows: (i64, i64),
    pub x0: i64,
    pub x1: i64,
    pub span_max: i64,
    #[serde(default)]
    pub wide: Vec<Span>,
    #[serde(default = "nauvis")]
    pub surface: String,
    #[serde(default = "fill_item")]
    pub tile_item: String,
    #[serde(default)]
    pub overlay_item: Option<String>,
}

fn nauvis() -> String {
    "nauvis".into()
}

impl Survey {
    pub fn fill(&self) -> i64 {
        self.wide.iter().map(|s| s.water.len() as i64).sum()
    }
    pub fn concrete(&self) -> i64 {
        self.wide.iter().map(|s| (s.meltable.len() + if s.overlay_item.is_some() { s.water.len() } else { 0 }) as i64).sum()
    }
    pub fn booms(&self) -> i64 {
        self.wide.iter().map(|s| s.cliffs.len() as i64).sum()
    }
    pub fn bom(&self) -> BTreeMap<String, i64> {
        let mut out = BTreeMap::new();
        for s in &self.wide {
            if !s.fill_by_item.is_empty() {
                for (it, pts) in &s.fill_by_item {
                    if !pts.is_empty() {
                        *out.entry(it.clone()).or_insert(0) += pts.len() as i64;
                    }
                }
            } else if !s.water.is_empty() {
                *out.entry(s.tile_item.clone()).or_insert(0) += s.water.len() as i64;
            }
            let ov = (s.meltable.len() + if s.overlay_item.is_some() { s.water.len() } else { 0 }) as i64;
            if ov > 0 {
                *out.entry(s.overlay_item.clone().unwrap_or_else(|| CONCRETE_ITEM.into())).or_insert(0) += ov;
            }
            if !s.cliffs.is_empty() {
                *out.entry(BOOM_ITEM.into()).or_insert(0) += s.cliffs.len() as i64;
            }
        }
        out
    }
    pub fn problem(&self) -> String {
        for s in &self.wide {
            if s.human {
                return format!("x {}..{} 的障碍段里有玩家建筑，不拆，换总线原点", s.a, s.b);
            }
            if let Some((x, y)) = s.other.first() {
                return format!("x {}..{} 的障碍段里有填不平、炸不掉的东西（例 ({},{})：虫巢、别的阵营建筑或没生成的区块），先清掉或换总线原点", s.a, s.b, x, y);
            }
            if s.width() > SPAN_MAX {
                return format!("x {}..{} 宽 {} 格的湖 / 悬崖带，超过 {} 格，在湖上修路不划算，换总线原点", s.a, s.b, s.width(), SPAN_MAX);
            }
        }
        let total = self.fill() + self.wide.iter().map(|s| s.meltable.len() as i64).sum::<i64>();
        if total > FILL_MAX {
            if self.tile_item == FILL_ITEM {
                return format!("要填 {} 格（{} 个填海材料 = {} 石头），超过上限 {}，换总线原点", self.fill(), self.fill(), self.fill() * 50, FILL_MAX);
            }
            return format!("要改地形 {} 格，超过上限 {}，换总线原点", total, FILL_MAX);
        }
        String::new()
    }
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        for s in &self.wide {
            let mut what = Vec::new();
            if !s.water.is_empty() {
                if s.tile_item == FILL_ITEM {
                    what.push(format!("填 {} 格水", s.water.len()));
                } else {
                    what.push(format!("铺 {} 格 {}", s.water.len(), tile_label(&s.tile_item)));
                }
            }
            if !s.meltable.is_empty() || (!s.water.is_empty() && s.overlay_item.is_some()) {
                let n = s.meltable.len() + if s.overlay_item.is_some() { s.water.len() } else { 0 };
                what.push(format!("盖 {} 格 {}", n, s.overlay_item.clone().unwrap_or_else(|| CONCRETE_ITEM.into())));
            }
            if !s.cliffs.is_empty() {
                what.push(format!("炸 {} 处悬崖", s.cliffs.len()));
            }
            parts.push(format!("x {}..{} 宽 {} 格（{}）", s.a, s.b, s.width(), if what.is_empty() { "无".to_string() } else { what.join("、") }));
        }
        parts.join("；")
    }
}
