//! 货运着陆台：着陆台向轨道平台要货，机械臂放到向北的带上汇入总线。

use super::base::{Layout, Port, Tile, E, N, S};
use crate::core::utils::Result;
use crate::rules::gamedata::GameData;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const PAD: &str = "cargo-landing-pad";
pub const SPOILAGE: &str = "spoilage";
/// 着陆台里保持多少件（不够就向轨道要）
pub const PAD_MIN: i64 = 400;

/// 易腐外星物品（在着陆台/出口箱旁加装纯原版 spoilage 过滤排腐臂，防止腐烂塞满库存）。
pub fn is_perishable_export(item: &str) -> bool {
    item == "agricultural-science-pack"
}

/// 8×8 货运着陆台北沿优先卸货列偏移（严格自东向西单调递减，确保后增卸货口始终位于同组既有卸货车道起点的西侧，零切穿、零拆除、零 5 格地下带超距，留出 2/6 电杆槽位，支持全部 6 路附加卸货口）。
pub fn landing_export_column_offsets() -> [i64; 6] {
    [7, 5, 4, 3, 1, 0]
}

/// 8×8 货运着陆台北沿优先电杆列偏移（位于卸货机械臂之间，覆盖整排 8 格）。
pub fn landing_pole_column_offsets() -> [i64; 4] {
    [2, 6, 0, 4]
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LandingSpec {
    pub item: String,
    pub rate: f64,
    pub belt: String,
    pub inserter: String,
    pub pole: String,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub extra_items: IndexMap<String, f64>,
}

impl LandingSpec {
    pub fn new(item: &str, rate: f64) -> Self {
        LandingSpec {
            item: item.into(),
            rate,
            belt: "transport-belt".into(),
            inserter: "inserter".into(),
            pole: "small-electric-pole".into(),
            extra_items: IndexMap::new(),
        }
    }
}

pub fn build_landing(spec: &LandingSpec, data: &GameData) -> Result<Layout> {
    let mut lay = Layout { name: format!("landing:{}", spec.item), ..Default::default() };
    let tiles: Vec<Tile> = (0..=4).rev().map(|y| (0, y)).collect();
    lay.belt_line(data, &spec.belt, &tiles, N, "out")?;
    let it = spec.item.clone();
    lay.place_with(data, &spec.inserter, 1, 4, E, "", |e| e.filter = Some(it))?;
    lay.place(data, &spec.pole, 1, 3, N, "power")?;
    let pad_y = if spec.extra_items.is_empty() { 1 } else { 2 };
    lay.place(data, PAD, 2, pad_y, N, "pad")?;
    lay.ports.push(Port::new("out", "out", vec![spec.item.clone()], 0, 0, N, spec.rate));
    if !spec.extra_items.is_empty() {
        let cols = landing_export_column_offsets();
        let mut used = 0usize;
        let mut need_spoilage = is_perishable_export(&spec.item);
        for (extra, &rate) in &spec.extra_items {
            if extra == &spec.item || used >= cols.len() {
                continue;
            }
            let cx = 2 + cols[used];
            used += 1;
            let ex = extra.clone();
            lay.place_with(data, &spec.inserter, cx, pad_y - 1, S, "out", |e| e.filter = Some(ex))?;
            lay.place(data, &spec.belt, cx, 0, N, "out")?;
            lay.ports.push(Port::new("out", &format!("out:{extra}"), vec![extra.clone()], cx, 0, N, rate));
            need_spoilage |= is_perishable_export(extra);
        }
        for offset in [2, 6] {
            let px = 2 + offset;
            if !lay.occupied((px, pad_y - 1)) {
                lay.place(data, &spec.pole, px, pad_y - 1, N, "power")?;
            }
        }
        if need_spoilage && !lay.occupied((1, pad_y + 3)) && !lay.occupied((0, pad_y + 3)) {
            lay.place_with(data, &spec.inserter, 1, pad_y + 3, E, "spoilage", |e| {
                e.filter = Some(SPOILAGE.into());
                e.spoil_priority = Some("spoiled-first".into());
            })?;
            lay.place(data, "steel-chest", 0, pad_y + 3, N, "spoilage")?;
        }
    }
    lay.info = crate::world::store::map_from(json!({"kind": "landing", "item": spec.item, "rate": spec.rate, "width": 10}));
    Ok(lay)
}
