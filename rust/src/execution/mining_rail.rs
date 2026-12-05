//! Mixed ore/fuel rail fallback for the private recorded-plan executor.
use super::journal::{Intent, StepJournal};
use super::mining_step::{MiningPort, MiningStep};
use crate::core::{Error, Json, JsonExt, Result, Tile};
use crate::geometry::templates::base::{add1, make, Entity};
use crate::logistics::mining::{is_supply_err, supply_err, SupplyOpts, FUEL_ITEMS};
use crate::logistics::rail_direct::{RailOpts, RailSupplier};
use serde_json::json;

type Leg<'a> = (&'a str, Tile, i64, f64);

pub(super) fn items(p: &MiningPort) -> Option<(&str, &str)> {
    if p.items.len() != 2 || !p.items.iter().any(|i| FUEL_ITEMS.contains(&i.as_str())) {
        return None;
    }
    let ore = p
        .items
        .iter()
        .find(|i| !FUEL_ITEMS.contains(&i.as_str()))
        .unwrap_or(&p.items[0]);
    let fuel = p.items.iter().find(|i| *i != ore)?;
    Some((ore, fuel))
}

pub(super) fn near_fuel(rail: &RailSupplier, item: &str, target: Tile, limit: i64) -> bool {
    rail.sup.recs.values().any(|r| {
        r.feeds.get(item).is_some_and(|feed| {
            feed.tappable
                && feed.tiles.iter().any(|p| {
                    p.0.abs_diff(target.0)
                        .saturating_add(p.1.abs_diff(target.1))
                        <= limit.max(0) as u64
                })
        })
    })
}

struct Build<'a> {
    rail: &'a mut RailSupplier,
    setup: &'a MiningStep,
    mode: &'a str,
    inserter: &'a str,
}

impl Build<'_> {
    fn belt(&mut self, id: &str, leg: Leg<'_>, p: &MiningPort, fuel: bool) -> Result<Json> {
        let (item, at, d, rate) = leg;
        let opts = SupplyOpts {
            drill: self.setup.drill.clone(),
            inserter: self.inserter.into(),
            share: fuel,
            tappable: fuel,
            reserve: if fuel {
                p.reserve.clone()
            } else {
                Default::default()
            },
            ..Default::default()
        };
        match self.rail.sup.supply(
            id,
            &[item.into()],
            at,
            d,
            rate,
            None,
            &self.setup.anchors,
            self.mode,
            &self.setup.belt,
            &self.setup.pole,
            opts,
        ) {
            Err(e) if is_supply_err(&e) => Ok(json!({"ok":false,"id":id,"reason":e.to_string()})),
            result => result,
        }
    }

    fn train(&mut self, id: &str, leg: Leg<'_>, avoid: [Tile; 2]) -> Result<Json> {
        let (item, at, d, rate) = leg;
        let opts = RailOpts {
            drill: self.setup.drill.clone(),
            extra_avoid: Some(avoid.into_iter().collect()),
            ..Default::default()
        };
        self.rail.supply(
            id,
            item,
            at,
            d,
            rate,
            &self.setup.anchors,
            self.mode,
            &self.setup.belt,
            &opts,
        )
    }

    fn merge(&self, sid: &str, e: &Entity) -> Result<i64> {
        let ctx = &self.rail.c;
        let store = ctx
            .store
            .as_ref()
            .ok_or_else(|| Error::Command("合流带施工需要世界账本".into()))?;
        let surface = ctx.surface();
        let j = StepJournal::new(&store.path_for(Some(&surface)), sid, "merge");
        let bridge = ctx.bridge();
        let label = format!("merge:{sid}");
        let job = if let Some(intent) = j.pending()? {
            if intent.mode != self.mode {
                return Err(Error::Command(
                    "合流带的原施工模式已经改变；请核对原任务".into(),
                ));
            }
            let jobs = bridge.call("job_status", json!({}))?;
            crate::core::utils::lua_list(&jobs)
                .iter()
                .find(|job| job["label"] == label && job["mode"] == self.mode)
                .and_then(|job| job["id"].as_i64())
                .ok_or_else(|| Error::Command("合流带有未核实的施工意图；未重复下发".into()))?
        } else {
            let specs = ctx.to_specs(std::slice::from_ref(e));
            let pre = bridge.call(
                "check_placement",
                json!({"entities":specs,"mode":self.mode,"surface":surface}),
            )?;
            if !pre.list_of("conflicts").is_empty()
                || pre["preflight"]["conflict"].as_i64().unwrap_or_default() > 0
            {
                return Err(supply_err(format!("合流带 {:?} 预检冲突", e.tile())));
            }
            j.begin(&Intent {
                plan: sid.into(),
                step: "merge".into(),
                surface: surface.clone(),
                mode: self.mode.into(),
                payload: None,
            })?;
            let r=bridge.call("build",json!({"entities":specs,"mode":self.mode,"label":label,"atomic":true,"surface":surface}))?;
            if r["accepted"] != true {
                if r["accepted"] == false {
                    j.clear_after_reconciliation()?;
                }
                return Err(Error::Command(format!("合流带未确认受理：{}", r["reason"])));
            }
            r["job"]
                .as_i64()
                .ok_or_else(|| Error::Command("已受理的合流带没有任务号；未重复下发".into()))?
        };
        if matches!(self.mode, "instant" | "ghost") {
            let status = ctx.wait_job(job, 30.0)?;
            if status["state"] != "done" {
                return Err(Error::Command(format!(
                    "合流带任务 {job} 未核实完工：{}",
                    status["state"]
                )));
            }
        }
        Ok(job)
    }

    fn attach(&mut self, id: &str, e: &Entity, train: bool) -> Result<()> {
        let list = if train {
            self.rail.recs.get_mut(id).map(|r| &mut r.entities)
        } else {
            self.rail.sup.recs.get_mut(id).map(|r| &mut r.entities)
        };
        let list = list.ok_or_else(|| Error::Command("矿腿已下发但账本记录缺失".into()))?;
        if !list
            .iter()
            .any(|old| old.tile() == e.tile() && old.name == e.name && old.d == e.d)
        {
            list.insert(0, e.clone());
            if train {
                self.rail.save()?;
            } else {
                self.rail.sup.save()?;
            }
        }
        Ok(())
    }
}

pub(super) fn supply(
    rail: &mut RailSupplier,
    setup: &MiningStep,
    p: &MiningPort,
    mode: &str,
    inserter: &str,
    limit: i64,
    force_ore: bool,
) -> Result<Json> {
    let Some((ore, fuel)) = items(p) else {
        return Err(supply_err(format!(
            "火车兜底暂不支持多原矿混合口：{:?}",
            p.items
        )));
    };
    let left = (p.direction + 12) % 16;
    let right = (p.direction + 4) % 16;
    let ore_goal = add1(p.at, left);
    let fuel_goal = add1(p.at, right);
    let ore_job = (
        ore,
        ore_goal,
        right,
        p.split.get(ore).copied().unwrap_or(p.rate),
    );
    let fuel_job = (
        fuel,
        fuel_goal,
        left,
        p.split.get(fuel).copied().unwrap_or(p.rate * 0.1),
    );
    let far = |rail: &RailSupplier, item, at| {
        super::mining_exec::distance(&rail.sup, item, at, limit).is_some_and(|d| d > limit as f64)
    };
    let ore_rail = force_ore || far(rail, ore, ore_goal);
    let fuel_rail = !near_fuel(rail, fuel, fuel_goal, limit) && far(rail, fuel, fuel_goal);
    let merge = make(&rail.c.data(), &setup.belt, p.at.0, p.at.1, p.direction)?.role("merge");
    let mut build = Build {
        rail,
        setup,
        mode,
        inserter,
    };
    let id = p.supply_id.as_str();
    let ore_id = format!("{id}:ore");
    let fuel_id = format!("{id}:fuel");
    let (mut result, merge_job) = if ore_rail {
        let ore_res = build.train(id, ore_job, [p.at, fuel_goal])?;
        if ore_res["ok"] != true {
            return Err(supply_err(format!("原矿铁路失败：{}", ore_res["reason"])));
        }
        let merge_id = build.merge(id, &merge)?;
        build.attach(id, &merge, true)?;
        (ore_res, merge_id)
    } else {
        let merge_id = build.merge(id, &merge)?;
        let belt = build.belt(&ore_id, ore_job, p, false)?;
        if belt["ok"] == true {
            build.attach(&ore_id, &merge, false)?;
            (belt, merge_id)
        } else {
            let train = build.train(id, ore_job, [p.at, fuel_goal])?;
            if train["ok"] != true {
                return Err(Error::Command(format!(
                    "原矿传送带与铁路未完成，合流任务 {merge_id} 保留待核对：{}",
                    train["reason"]
                )));
            }
            build.attach(id, &merge, true)?;
            (train, merge_id)
        }
    };
    let fuel_res = if fuel_rail {
        build.train(&fuel_id, fuel_job, [p.at, ore_goal])?
    } else {
        let belt = build.belt(&fuel_id, fuel_job, p, true)?;
        if belt["ok"] == true {
            belt
        } else {
            build.train(&fuel_id, fuel_job, [p.at, ore_goal])?
        }
    };
    if fuel_res["ok"] != true {
        return Err(Error::Command(format!(
            "燃料腿失败，现有原矿和合流任务需保留：{}",
            fuel_res["reason"]
        )));
    }
    let mut jobs = vec![merge_job];
    for r in [&result, &fuel_res] {
        jobs.extend(
            ["job", "job_infra", "job_train"]
                .into_iter()
                .filter_map(|k| r[k].as_i64()),
        );
        jobs.extend(r["mine"]["job"].as_i64());
    }
    jobs.sort_unstable();
    jobs.dedup();
    result["_jobs"] = json!(jobs);
    if let Some(transport) = fuel_res.get("transport").cloned().filter(|v| !v.is_null()) {
        if result["transport"].is_null() {
            result["transport"] = transport.clone();
        }
        result["fuel_transport"] = transport;
    }
    Ok(result)
}
