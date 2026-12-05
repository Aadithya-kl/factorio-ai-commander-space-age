//! 太阳能场：太阳能板 + 蓄电池，变电站 18×18 格子。

use super::base::{Layout, N};
use crate::core::utils::{py_round, Error, Result};
use crate::rules::gamedata::GameData;
use serde_json::json;

pub const PANEL: &str = "solar-panel";
pub const ACC: &str = "accumulator";
pub const SUBSTATION: &str = "substation";
pub const PANEL_KW: f64 = 60.0;
pub const ACC_MJ: f64 = 5.0;
pub const CELL: i64 = 18;
pub const SUB_AT: i64 = 8;
pub const DAY_S: f64 = 25200.0 / 60.0;
pub const DUSK: f64 = 0.25;
pub const EVENING: f64 = 0.45;
pub const MORNING: f64 = 0.55;
pub const DAWN: f64 = 0.75;
pub const AVG: f64 = 0.7;

pub fn light(t: f64) -> f64 {
    let t = t.rem_euclid(1.0);
    if t <= DUSK || t >= DAWN {
        return 1.0;
    }
    if t < EVENING {
        return 1.0 - (t - DUSK) / (EVENING - DUSK);
    }
    if t <= MORNING {
        return 0.0;
    }
    (t - MORNING) / (DAWN - MORNING)
}

pub fn storage_per_panel_mj(load: f64, steps: usize) -> f64 {
    let dt = DAY_S / steps as f64;
    let lack: f64 = (0..steps).map(|i| (load - light((i as f64 + 0.5) / steps as f64)).max(0.0)).sum::<f64>() * dt;
    lack * PANEL_KW / 1000.0
}

pub fn accs_for(panels: i64, load: f64) -> i64 {
    (panels as f64 * storage_per_panel_mj(load, 4200) / ACC_MJ - 1e-9).ceil() as i64
}

pub fn sustain_kw(panels: i64, accs: i64) -> f64 {
    if panels <= 0 {
        return 0.0;
    }
    let (mut lo, mut hi) = (0.0, AVG);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if panels as f64 * storage_per_panel_mj(mid, 840) <= accs as f64 * ACC_MJ + 1e-9 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    panels as f64 * PANEL_KW * lo
}

pub fn panels_for_kw(kw: f64) -> i64 {
    1.max((kw / (PANEL_KW * AVG) - 1e-9).ceil() as i64)
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct SolarSpec {
    pub panels: i64,
    pub accumulators: i64,
    pub pole: String,
}

impl SolarSpec {
    pub fn new(panels: i64, accumulators: i64, pole: &str) -> Result<SolarSpec> {
        if panels <= 0 || panels > 4000 {
            return Err(Error::Value(format!("panels 必须在 1..4000，收到 {}", panels)));
        }
        if !(0..=4000).contains(&accumulators) {
            return Err(Error::Value(format!("accumulators 必须在 0..4000，收到 {}", accumulators)));
        }
        Ok(SolarSpec { panels, accumulators, pole: pole.into() })
    }
}

fn panel_slots() -> Vec<(i64, i64)> {
    let mut v = Vec::new();
    for y in (0..CELL).step_by(3) {
        for x in (0..CELL).step_by(3) {
            if !((6..=9).contains(&x) && (6..=9).contains(&y)) {
                v.push((x, y));
            }
        }
    }
    v
}
fn center_accs() -> Vec<(i64, i64)> {
    let mut v = Vec::new();
    for y in (6..12).step_by(2) {
        for x in (6..12).step_by(2) {
            if (x, y) != (SUB_AT, SUB_AT) {
                v.push((x, y));
            }
        }
    }
    v
}
fn acc_slots() -> Vec<(i64, i64)> {
    let mut v = Vec::new();
    for y in (0..CELL).step_by(2) {
        for x in (0..CELL).step_by(2) {
            if (x, y) != (SUB_AT, SUB_AT) {
                v.push((x, y));
            }
        }
    }
    v
}

pub fn cells_for(panels: i64, accs: i64) -> (i64, i64) {
    let ps = panel_slots().len() as i64;
    let pc = (panels + ps - 1) / ps;
    let rest = (accs - pc * center_accs().len() as i64).max(0);
    let asl = acc_slots().len() as i64;
    (pc, (rest + asl - 1) / asl)
}

pub fn build_solar(spec: &SolarSpec, data: &GameData) -> Result<Layout> {
    if spec.pole != SUBSTATION {
        return Err(Error::Value("太阳能场按变电站的 18×18 供电范围排，要先研究变电站（electric-energy-distribution-2）".into()));
    }
    let (pc, ac) = cells_for(spec.panels, spec.accumulators);
    let n = pc + ac;
    let cols = 1.max((n as f64).sqrt().ceil() as i64);
    let mut lay = Layout { name: "solar".into(), ..Default::default() };
    let (mut lp, mut la) = (spec.panels, spec.accumulators);
    let (ps, ca, asl) = (panel_slots(), center_accs(), acc_slots());
    for k in 0..n {
        let (ox, oy) = ((k % cols) * CELL, (k / cols) * CELL);
        lay.place(data, SUBSTATION, ox + SUB_AT, oy + SUB_AT, N, "power")?;
        let slots = if k < pc {
            for (x, y) in &ps {
                if lp <= 0 {
                    break;
                }
                lay.place(data, PANEL, ox + x, oy + y, N, "")?;
                lp -= 1;
            }
            &ca
        } else {
            &asl
        };
        for (x, y) in slots {
            if la <= 0 {
                break;
            }
            lay.place(data, ACC, ox + x, oy + y, N, "")?;
            la -= 1;
        }
    }
    lay.place(data, SUBSTATION, SUB_AT, SUB_AT - CELL, N, "link")?;
    let w = lay.entities.iter().map(|e| e.x + e.w).max().unwrap_or(0);
    lay.info = crate::world::store::map_from(json!({"kind": "solar", "panels": spec.panels, "accumulators": spec.accumulators, "cells": n,
        "avg_kw": py_round(sustain_kw(spec.panels, spec.accumulators), 1), "width": w}));
    Ok(lay)
}

pub fn solar_spec_for_kw(kw: f64, pole: &str) -> Result<SolarSpec> {
    let p = panels_for_kw(kw);
    SolarSpec::new(p, accs_for(p, AVG), pole)
}
