use super::{
    base::{Layout, Port, E, N, S, W},
    fluids::{fluid_role, PIPE, PTG},
    production::Tiers,
    sa_power::{wing_slots, EXCHANGER, HEAT_PIPE, TURBINE, WATER_PER_EXCHANGER},
};
use crate::core::{Error, Result};
use crate::rules::GameData;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ops::Range;

pub(crate) const FUEL: &str = "uranium-fuel-cell";
pub(crate) const REPROCESS: &str = "nuclear-fuel-reprocessing";
const REACTOR: &str = "nuclear-reactor";
const SPENT: &str = "depleted-uranium-fuel-cell";
pub(crate) const ORE: &str = "uranium-ore";
pub(crate) const PROCESSING: &str = "uranium-processing";

#[derive(Deserialize, Serialize)]
pub(crate) struct Nuclear {
    pub reactors: i64,
    #[serde(flatten)]
    pub tiers: Tiers,
    #[serde(default = "default_chest")]
    pub chest: String,
    #[serde(default)]
    pub reprocess: bool,
    #[serde(default)]
    pub smart_fuel: bool,
}

fn default_chest() -> String {
    "steel-chest".into()
}

impl Nuclear {
    pub fn sized(mw: f64, tiers: Tiers, reprocess: bool, smart_fuel: bool) -> Self {
        let reactors = if mw <= 40.0 + 1e-6 {
            1
        } else if mw <= 160.0 + 1e-6 {
            2
        } else {
            4
        };
        Self {
            reactors,
            tiers,
            chest: default_chest(),
            reprocess,
            smart_fuel,
        }
    }

    pub fn max_mw(&self) -> Result<f64> {
        match self.reactors {
            1 => Ok(40.0),
            2 => Ok(160.0),
            4 => Ok(480.0),
            _ => Err(Error::Command("核电支持 1、2 或 4 座反应堆".into())),
        }
    }

    pub fn fuel_per_s(&self) -> f64 {
        self.reactors as f64 / 200.0
    }
}

struct LayoutBuilder<'a> {
    layout: Layout,
    data: &'a GameData,
    spec: &'a Nuclear,
    splitter: String,
    underground: String,
}

impl LayoutBuilder<'_> {
    fn put(&mut self, name: &str, x: i64, y: i64, d: i64, role: &str) -> Result<()> {
        self.layout.place(self.data, name, x, y, d, role).map(drop)
    }

    fn belt(&mut self, x: i64, y: i64, d: i64, role: &str) -> Result<()> {
        self.put(&self.spec.tiers.belt, x, y, d, role)
    }

    fn row(&mut self, xs: Range<i64>, y: i64, d: i64, role: &str) -> Result<()> {
        self.layout.belt_line(
            self.data,
            &self.spec.tiers.belt,
            &xs.map(|x| (x, y)).collect::<Vec<_>>(),
            d,
            role,
        )
    }

    fn col(&mut self, x: i64, ys: Range<i64>, d: i64, role: &str) -> Result<()> {
        self.layout.belt_line(
            self.data,
            &self.spec.tiers.belt,
            &ys.map(|y| (x, y)).collect::<Vec<_>>(),
            d,
            role,
        )
    }

    fn pole(&mut self, x: i64, y: i64) -> Result<()> {
        self.put(&self.spec.tiers.pole, x, y, N, "power")
    }

    fn arm(&mut self, x: i64, y: i64, d: i64, role: &str) -> Result<()> {
        self.put(&self.spec.tiers.inserter, x, y, d, role)
    }

    fn chest(&mut self, x: i64, y: i64) -> Result<()> {
        self.put(&self.spec.chest, x, y, N, "spent-fuel")
    }

    fn split(&mut self, x: i64, y: i64, d: i64, priority: Option<&str>) -> Result<()> {
        self.layout
            .place_with(self.data, &self.splitter, x, y, d, "fuel-split", |e| {
                e.out_prio = priority.map(str::to_owned);
            })
            .map(drop)
    }

    fn tunnel(&mut self, x: i64, y: i64, d: i64, kind: &str) -> Result<()> {
        self.layout
            .place_with(self.data, &self.underground, x, y, d, "spent-fuel", |e| {
                e.ug = Some(kind.into());
            })
            .map(drop)
    }

    fn reactor(
        &mut self,
        (rx, ry): (i64, i64),
        (x, y): (i64, i64),
        spent_y: i64,
        feed: i64,
    ) -> Result<()> {
        self.put(REACTOR, rx, ry, N, "reactor")?;
        self.layout.place_with(
            self.data,
            &self.spec.tiers.inserter,
            x,
            y,
            feed,
            "fuel",
            |e| {
                e.gate = self
                    .spec
                    .smart_fuel
                    .then(|| (rx + 2, ry + 2, "signal-T".into(), 600));
            },
        )?;
        let out = if feed == W { E } else { W };
        self.layout.place_with(
            self.data,
            &self.spec.tiers.inserter,
            x,
            spent_y,
            out,
            "spent-fuel",
            |e| {
                e.filter = Some(SPENT.into());
            },
        )?;
        Ok(())
    }

    fn wing(&mut self, xs: &[i64], gaps: &[i64], y: i64, north: bool) -> Result<()> {
        let d = if north { N } else { S };
        let offset = if north { 10 } else { 0 };
        let water_y = if north { y + 11 } else { y };
        let water = fluid_role("water");
        for &x in xs {
            self.put(EXCHANGER, x, y + offset, d, "heat-exchanger")?;
            for row in if north { [y, y + 5] } else { [y + 2, y + 7] } {
                self.put(TURBINE, x, row, d, "power-gen")?;
            }
        }
        for &x in &gaps[1..gaps.len() - 1] {
            self.put(PIPE, x, water_y, N, &water)?;
        }
        for &x in gaps {
            for row in if north {
                [y + 2, y + 7]
            } else {
                [y + 4, y + 9]
            } {
                self.pole(x, row)?;
            }
        }
        Ok(())
    }

    fn right_reprocessing(&mut self, x: i64, y: i64) -> Result<()> {
        self.arm(x + 1, y, W, "reprocess")?;
        self.centrifuge(x + 2, y - 1)?;
        self.arm(x + 3, y - 2, S, "reprocess")?;
        self.belt(x + 3, y - 3, N, "reprocess")?;
        self.split(x + 2, y - 4, N, Some("left"))?;
        self.col(x + 2, 0..y - 4, N, "reprocess")?;
        self.export_uranium(x + 2, 0, N);
        self.col(x + 3, y - 6..y - 4, N, "reprocess")?;
        for row in [y - 6, y - 5] {
            self.arm(x + 4, row, W, "reprocess")?;
            self.chest(x + 5, row)?;
        }
        for (px, py) in [(x + 1, y - 4), (x + 1, y + 1), (x + 5, y - 4)] {
            self.pole(px, py)?;
        }
        Ok(())
    }

    fn centrifuge(&mut self, x: i64, y: i64) -> Result<()> {
        self.layout
            .place_with(self.data, "centrifuge", x, y, N, "reprocess", |e| {
                e.recipe = Some(REPROCESS.into());
            })
            .map(drop)
    }

    fn export_uranium(&mut self, x: i64, y: i64, d: i64) {
        self.layout.ports.push(
            Port::new(
                "out",
                "out_u238",
                vec!["uranium-238".into()],
                x,
                y,
                d,
                self.spec.fuel_per_s() * 0.6,
            )
            .external(),
        );
    }
}

pub(crate) fn build(spec: &Nuclear, data: &GameData) -> Result<Layout> {
    let mw = spec.max_mw()?;
    let per_wing = match spec.reactors {
        1 => 4,
        2 => 8,
        _ => 24,
    };
    let (xs, gaps) = wing_slots(per_wing);
    let last = xs.last().unwrap() + 2;
    let mut b = LayoutBuilder {
        layout: Layout::default(),
        data,
        spec,
        splitter: data.splitter_for(&spec.tiers.belt)?,
        underground: data.underground_for(&spec.tiers.belt)?,
    };
    let water = fluid_role("water");
    b.wing(&xs, &gaps, 3, true)?;
    b.put(&spec.tiers.pole, 2, 0, N, "link")?;
    for x in 3..=last {
        b.put(HEAT_PIPE, x, 15, N, "heat")?;
    }
    let (water_x, water_y, water_dir) = if spec.reactors == 1 {
        single(&mut b)?;
        b.put(PIPE, last + 1, 14, N, &water)?;
        (last + 1, 14, W)
    } else {
        let four = spec.reactors == 4;
        let (start, south) = if four { (17, 29) } else { (15, 22) };
        for x in 3..=last {
            for y in if four { vec![16, 27, 28] } else { vec![21] } {
                b.put(HEAT_PIPE, x, y, N, "heat")?;
            }
        }
        b.wing(&xs, &gaps, south, false)?;
        for y in 14..start {
            b.put(PIPE, 2, y, N, &water)?;
        }
        let end = if four { 26 } else { 21 };
        b.put(PTG, 2, start, N, &water)?;
        b.put(PTG, 2, end, S, &water)?;
        for y in end + 1..=south {
            b.put(PIPE, 2, y, N, &water)?;
        }
        b.put(PIPE, 1, south, N, &water)?;
        if four {
            quad(&mut b, last + 2)?;
        } else {
            pair(&mut b, last + 2)?;
        }
        (1, south, E)
    };
    let water_rate = (mw / 10.0) * WATER_PER_EXCHANGER;
    b.layout.ports.push(
        Port::new(
            "in",
            "water",
            vec!["water".into()],
            water_x,
            water_y,
            water_dir,
            water_rate,
        )
        .external(),
    );
    b.layout
        .ports
        .push(Port::new("in", "fuel", vec![FUEL.into()], 0, 0, S, spec.fuel_per_s()).external());
    let (w, h) = b.layout.size();
    b.layout.name = format!("nuclear:{mw}mw");
    b.layout.info = json!({"kind":"nuclear","reactors":spec.reactors,
        "heat_exchangers":(mw/10.0) as i64,"turbines":(mw/5.0) as i64,"max_mw":mw,
        "fuel_per_s":spec.fuel_per_s(),"water_per_s":water_rate,"reprocess":spec.reprocess,
        "smart_fuel":spec.smart_fuel,"u238_reproc_s":if spec.reprocess {spec.fuel_per_s()*0.6} else {0.0},
        "width":w,"height":h}).as_object().unwrap().clone();
    Ok(b.layout)
}

fn single(b: &mut LayoutBuilder<'_>) -> Result<()> {
    b.col(0, 0..17, S, "fuel")?;
    b.row(0..6, 17, E, "fuel")?;
    b.reactor((7, 16), (6, 17), 19, W)?;
    b.pole(2, 15)?;
    b.pole(6, 18)?;
    if !b.spec.reprocess {
        return b.chest(5, 19);
    }
    b.col(5, 19..22, S, "spent-fuel")?;
    b.row(5..7, 22, E, "spent-fuel")?;
    b.arm(7, 22, W, "reprocess")?;
    b.centrifuge(8, 21)?;
    b.arm(11, 22, W, "reprocess")?;
    b.col(12, 22..24, S, "reprocess")?;
    b.split(11, 24, S, Some("left"))?;
    b.belt(12, 25, S, "reprocess")?;
    b.export_uranium(12, 25, S);
    b.row(10..12, 25, W, "reprocess")?;
    for x in [10, 11] {
        b.arm(x, 26, N, "reprocess")?;
        b.chest(x, 27)?;
    }
    for (x, y) in [(7, 21), (11, 23), (9, 26)] {
        b.pole(x, y)?;
    }
    Ok(())
}

fn pair(b: &mut LayoutBuilder<'_>, east: i64) -> Result<()> {
    b.belt(0, 0, S, "fuel")?;
    b.split(0, 1, S, None)?;
    b.col(0, 2..17, S, "fuel")?;
    b.row(0..10, 17, E, "fuel")?;
    b.row(1..east, 2, E, "fuel")?;
    b.col(east, 2..17, S, "fuel")?;
    b.row(22..east + 1, 17, W, "fuel")?;
    b.reactor((11, 16), (10, 17), 19, W)?;
    b.reactor((16, 16), (21, 17), 19, E)?;
    for (x, y) in [(9, 16), (9, 20), (22, 16), (22, 20)] {
        b.pole(x, y)?;
    }
    if !b.spec.reprocess {
        b.chest(9, 19)?;
        return b.chest(22, 19);
    }
    let x = east + 1;
    b.row(2..10, 19, W, "spent-fuel")?;
    b.col(1, 19..21, S, "spent-fuel")?;
    b.tunnel(1, 21, S, "input")?;
    b.tunnel(1, 23, S, "output")?;
    b.col(1, 24..34, S, "spent-fuel")?;
    b.row(1..x, 34, E, "spent-fuel")?;
    b.col(x, 19..35, N, "spent-fuel")?;
    b.row(22..x, 19, E, "spent-fuel")?;
    b.right_reprocessing(x, 19)
}

fn quad(b: &mut LayoutBuilder<'_>, east: i64) -> Result<()> {
    b.belt(0, 0, S, "fuel")?;
    b.split(0, 1, S, None)?;
    b.col(0, 2..21, S, "fuel")?;
    b.row(0..35, 21, E, "fuel")?;
    b.split(35, 20, E, None)?;
    b.row(36..38, 20, E, "fuel")?;
    b.belt(36, 21, S, "fuel")?;
    b.row(36..38, 22, E, "fuel")?;
    b.row(1..east, 2, E, "fuel")?;
    b.col(east, 2..21, S, "fuel")?;
    b.row(53..east + 1, 21, W, "fuel")?;
    b.split(52, 20, W, None)?;
    b.row(50..52, 20, W, "fuel")?;
    b.belt(51, 21, S, "fuel")?;
    b.row(50..52, 22, W, "fuel")?;
    b.reactor((39, 17), (38, 20), 18, W)?;
    b.reactor((39, 22), (38, 22), 25, W)?;
    b.reactor((44, 17), (49, 20), 18, E)?;
    b.reactor((44, 22), (49, 22), 25, E)?;
    for x in [37, 50] {
        for y in [17, 21, 26] {
            b.pole(x, y)?;
        }
    }
    if !b.spec.reprocess {
        for x in [37, 50] {
            for y in [18, 25] {
                b.chest(x, y)?;
            }
        }
        return Ok(());
    }
    let x = east + 2;
    b.row(2..38, 18, W, "spent-fuel")?;
    b.col(1, 18..20, S, "spent-fuel")?;
    b.tunnel(1, 20, S, "input")?;
    b.tunnel(1, 22, S, "output")?;
    b.col(1, 23..28, S, "spent-fuel")?;
    b.row(2..38, 25, W, "spent-fuel")?;
    b.tunnel(1, 28, S, "input")?;
    b.tunnel(1, 30, S, "output")?;
    b.col(1, 31..41, S, "spent-fuel")?;
    b.row(1..x, 41, E, "spent-fuel")?;
    b.col(x, 18..42, N, "spent-fuel")?;
    b.row(50..east - 1, 18, E, "spent-fuel")?;
    b.tunnel(east - 1, 18, E, "input")?;
    b.tunnel(east + 1, 18, E, "output")?;
    b.row(50..x, 25, E, "spent-fuel")?;
    b.right_reprocessing(x, 18)
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Uranium {
    pub centrifuges: i64,
    #[serde(flatten)]
    pub tiers: Tiers,
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default = "default_chest")]
    pub chest: String,
    #[serde(default)]
    pub external_ore: bool,
}

pub(crate) fn uranium(spec: &Uranium, data: &GameData) -> Result<Layout> {
    let n = spec.centrifuges;
    if !(1..=16).contains(&n) {
        return Err(Error::Command(
            "单个铀矿处理模块支持 1 至 16 台离心机".into(),
        ));
    }
    let Tiers {
        belt,
        pole,
        inserter,
    } = &spec.tiers;
    let splitter = data.splitter_for(belt)?;
    let mut layout = Layout {
        name: "uranium:processing".into(),
        ..Default::default()
    };
    let recipe = data
        .recipes
        .get(PROCESSING)
        .ok_or_else(|| Error::Key(PROCESSING.into()))?;
    let machine = data
        .machine_of("centrifuge")
        .ok_or_else(|| Error::Key("centrifuge".into()))?;
    let effect = data.effect(
        &spec.modules,
        Some("centrifuge"),
        Some(PROCESSING),
        &[],
        None,
        0,
    )?;
    let crafts = n as f64 * machine.speed * effect.speed_mult() / recipe.time;
    let inputs: f64 = recipe
        .ingredients
        .iter()
        .filter(|a| a.name == ORE)
        .map(|a| a.amount * crafts)
        .sum();
    let outputs = recipe.gross(effect.productivity);
    let bottom = 2 + 3 * n;
    layout.place(data, pole, 3, 1, N, "power")?;
    layout.belt_line(
        data,
        belt,
        &(0..bottom).map(|y| (5, y)).collect::<Vec<_>>(),
        S,
        "in",
    )?;
    layout.belt_line(
        data,
        belt,
        &(3..=bottom).map(|y| (4, y)).collect::<Vec<_>>(),
        S,
        "mix",
    )?;
    for i in 0..n {
        let y = 2 + 3 * i;
        layout.place_with(data, "centrifuge", 7, y, N, "process", |e| {
            e.recipe = Some(PROCESSING.into());
            e.modules = (!spec.modules.is_empty()).then(|| spec.modules.clone());
        })?;
        layout.place(data, inserter, 6, y, W, "in")?;
        layout.place(data, "long-handed-inserter", 6, y + 1, E, "out")?;
        layout.place(data, pole, 6, y + 2, N, "power")?;
    }
    layout.place_with(data, &splitter, 4, bottom + 1, S, "sort", |e| {
        e.filter = Some("uranium-235".into());
        e.out_prio = Some("left".into());
    })?;
    layout.belt_line(
        data,
        belt,
        &(bottom + 2..bottom + 7).map(|y| (5, y)).collect::<Vec<_>>(),
        S,
        "u235",
    )?;
    layout.belt_line(
        data,
        belt,
        &(1..=5).map(|x| (x, bottom + 7)).collect::<Vec<_>>(),
        W,
        "u235",
    )?;
    layout.belt_line(
        data,
        belt,
        &(0..=bottom + 7).map(|y| (0, y)).collect::<Vec<_>>(),
        N,
        "u235",
    )?;
    layout.place(data, belt, 4, bottom + 2, W, "u238")?;
    layout.place_with(data, &splitter, 3, bottom + 1, W, "overflow", |e| {
        e.out_prio = Some("right".into());
    })?;
    layout.belt_line(
        data,
        belt,
        &(0..=bottom + 1).map(|y| (2, y)).collect::<Vec<_>>(),
        N,
        "u238",
    )?;
    for (x, y, d) in [
        (2, 2, S),
        (2, 3, W),
        (1, 3, S),
        (1, 4, E),
        (2, 4, E),
        (3, 4, E),
        (4, 4, S),
    ] {
        layout.place(data, belt, x, bottom + y, d, "overflow")?;
    }
    for x in 1..=4 {
        layout.place(data, inserter, x, bottom + 5, N, "overflow")?;
        layout.place(data, &spec.chest, x, bottom + 6, N, "overflow")?;
    }
    layout.place(data, pole, 3, bottom + 3, N, "power")?;
    let mut port = Port::new("in", ORE, vec![ORE.into()], 5, 0, S, inputs);
    port.external = spec.external_ore;
    layout.ports.push(port);
    for (x, item, name) in [
        (0, "uranium-235", "out_u235"),
        (2, "uranium-238", "out_u238"),
    ] {
        layout.ports.push(Port::new(
            "out",
            name,
            vec![item.into()],
            x,
            0,
            N,
            outputs[item] * crafts,
        ));
    }
    Ok(layout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::templates::base::check_power;

    #[test]
    fn nuclear_wings_and_reprocessing_do_not_collide() {
        let data = crate::rules::gamedata::bundled();
        for mw in [40.0, 160.0, 480.0] {
            for reprocess in [false, true] {
                let spec = Nuclear::sized(mw, Tiers::default(), reprocess, true);
                let layout = build(&spec, &data).unwrap();
                assert_eq!(layout.info["max_mw"], mw);
                assert!(
                    layout.collisions().is_empty(),
                    "{mw} / {reprocess}: {:?}",
                    layout.collisions()
                );
                assert!(
                    layout
                        .ports
                        .iter()
                        .all(|port| !layout.occupied(port.outside())),
                    "{mw} / {reprocess}"
                );
                assert_eq!(
                    layout
                        .entities
                        .iter()
                        .filter(|entity| entity.gate.is_some())
                        .count(),
                    spec.reactors as usize
                );
                let power = check_power(&layout, &data, &[]);
                assert_eq!(power.components, 1, "{mw} / {reprocess}");
                assert!(
                    power.unpowered.is_empty(),
                    "{mw} / {reprocess}: {:?}",
                    power.unpowered
                );
            }
        }
    }
}

pub(crate) const KOVAREX: &str = "kovarex-enrichment-process";

#[derive(Deserialize, Serialize)]
pub(crate) struct Kovarex {
    pub centrifuges: i64,
    #[serde(flatten)]
    pub tiers: Tiers,
    #[serde(default)]
    pub modules: Vec<String>,
    #[serde(default)]
    pub in_rate: Option<f64>,
    #[serde(default)]
    pub out_rate: Option<f64>,
}

pub(crate) fn kovarex(spec: &Kovarex, data: &GameData) -> Result<Layout> {
    let n = spec.centrifuges;
    if !(1..=16).contains(&n) {
        return Err(Error::Value(
            "每组科瓦雷克斯浓缩需要 1 至 16 台离心机".into(),
        ));
    }
    let Tiers {
        belt,
        inserter,
        pole,
    } = &spec.tiers;
    let splitter = data.splitter_for(belt)?;
    let underground = data.underground_for(belt)?;
    let recipe = data
        .recipes
        .get(KOVAREX)
        .ok_or_else(|| Error::Key(KOVAREX.into()))?;
    let machine = data
        .machine_of("centrifuge")
        .ok_or_else(|| Error::Key("centrifuge".into()))?;
    let effect = data.effect(
        &spec.modules,
        Some("centrifuge"),
        Some(KOVAREX),
        &[],
        None,
        0,
    )?;
    let crafts = n as f64 * machine.speed * effect.speed_mult() / recipe.time;
    let flows = recipe.net(effect.productivity);
    let input = spec.in_rate.unwrap_or(-flows["uranium-238"] * crafts);
    let output = spec.out_rate.unwrap_or(flows["uranium-235"] * crafts);
    if !input.is_finite() || !output.is_finite() || input <= 0.0 || output <= 0.0 {
        return Err(Error::Value("科瓦雷克斯浓缩流量无效".into()));
    }
    let mut layout = Layout {
        name: "uranium:kovarex".into(),
        ..Default::default()
    };
    let bottom = 2 + 3 * n;
    let line = |layout: &mut Layout, points: Vec<(i64, i64)>, direction, role| {
        layout.belt_line(data, belt, &points, direction, role)
    };
    let tunnel = |layout: &mut Layout, x, y, d, kind: &str| {
        layout.place_with(data, &underground, x, y, d, "uranium-loop", |e| {
            e.ug = Some(kind.into())
        })
    };
    layout.place(data, pole, 5, 0, N, "power")?;
    layout.place_with(data, &splitter, 1, 1, W, "uranium-overflow", |e| {
        e.out_prio = Some("left".into())
    })?;
    line(&mut layout, vec![(0, 1), (0, 0)], N, "u235-out")?;
    line(
        &mut layout,
        (2..bottom + 6).map(|y| (0, y)).collect(),
        S,
        "u235-loop",
    )?;
    tunnel(&mut layout, 5, 1, W, "input")?;
    tunnel(&mut layout, 2, 1, W, "output")?;
    line(
        &mut layout,
        (0..bottom + 5).map(|y| (3, y)).collect(),
        S,
        "u235-seed",
    )?;
    line(
        &mut layout,
        (0..bottom + 2).map(|y| (4, y)).collect(),
        S,
        "u238-in",
    )?;
    line(
        &mut layout,
        (2..=bottom + 3).rev().map(|y| (5, y)).collect(),
        N,
        "u235-loop",
    )?;
    line(
        &mut layout,
        (2..=bottom).rev().map(|y| (6, y)).collect(),
        N,
        "u238-loop",
    )?;
    line(
        &mut layout,
        (2..=bottom).map(|y| (12, y)).collect(),
        S,
        "uranium-mixed",
    )?;
    for i in 0..n {
        let y = 2 + 3 * i;
        layout.place_with(data, "centrifuge", 8, y, N, "kovarex", |e| {
            e.recipe = Some(KOVAREX.into());
            e.modules = (!spec.modules.is_empty()).then(|| spec.modules.clone());
        })?;
        layout.place(data, "long-handed-inserter", 7, y, W, "u235-loop")?;
        layout.place(data, inserter, 7, y + 1, W, "u238-loop")?;
        for dy in [0, 1] {
            layout.place(data, inserter, 11, y + dy, W, "uranium-mixed")?;
        }
        for x in [7, 11] {
            layout.place(data, pole, x, y + 2, N, "power")?;
        }
    }
    layout.place_with(data, &splitter, 11, bottom + 1, S, "uranium-sort", |e| {
        e.filter = Some("uranium-235".into());
        e.out_prio = Some("left".into());
    })?;
    line(
        &mut layout,
        (9..=11).rev().map(|x| (x, bottom + 2)).collect(),
        W,
        "u238-loop",
    )?;
    layout.place(data, belt, 8, bottom + 2, N, "u238-loop")?;
    tunnel(&mut layout, 4, bottom + 2, E, "input")?;
    tunnel(&mut layout, 6, bottom + 2, E, "output")?;
    layout.place(data, belt, 7, bottom + 2, N, "u238-in")?;
    layout.place_with(data, &splitter, 7, bottom + 1, N, "u238-merge", |e| {
        e.in_prio = Some("right".into());
        e.out_prio = Some("left".into());
    })?;
    layout.place(data, belt, 7, bottom, W, "u238-loop")?;
    line(
        &mut layout,
        (bottom + 2..bottom + 6).map(|y| (12, y)).collect(),
        S,
        "u235-loop",
    )?;
    line(
        &mut layout,
        (7..=12).rev().map(|x| (x, bottom + 6)).collect(),
        W,
        "u235-loop",
    )?;
    layout.place(data, belt, 6, bottom + 6, N, "u235-loop")?;
    line(
        &mut layout,
        (0..5).map(|x| (x, bottom + 6)).collect(),
        E,
        "u235-loop",
    )?;
    layout.place(data, belt, 5, bottom + 6, N, "u235-loop")?;
    layout.place_with(data, &splitter, 5, bottom + 5, N, "u235-merge", |e| {
        e.out_prio = Some("left".into())
    })?;
    layout.place(data, belt, 3, bottom + 5, E, "u235-seed")?;
    layout.place(data, belt, 4, bottom + 5, N, "u235-seed")?;
    layout.place_with(data, &splitter, 4, bottom + 4, N, "u235-seed", |e| {
        e.in_prio = Some("right".into());
        e.out_prio = Some("right".into());
    })?;
    let seed = (output * 0.01).clamp(0.0005, 0.001);
    layout.ports = vec![
        Port::new("in", "in_u235", vec!["uranium-235".into()], 3, 0, S, seed),
        Port::new("in", "in_u238", vec!["uranium-238".into()], 4, 0, S, input),
        Port::new(
            "out",
            "out_u235",
            vec!["uranium-235".into()],
            0,
            0,
            N,
            output,
        ),
    ];
    super::sa_machines::ensure_connected_power(&mut layout, data, pole)?;
    Ok(layout)
}
