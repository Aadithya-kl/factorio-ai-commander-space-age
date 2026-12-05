use super::{district, plan_run, planning};
use crate::core::{BuildMode, Error, Json, Result, Tile};
use crate::logistics::{
    mining::is_supply_err,
    rail_direct::{RailOpts, RailSupplier},
    LogisticsContext,
};
use crate::world::{Plan, PlanStep};
use serde_json::json;

pub(crate) fn run_locked(
    ctx: &LogisticsContext,
    spec: &Json,
    mode: &str,
    wait: bool,
) -> Result<Json> {
    ctx.perception.refresh_game_data()?;
    let data = ctx.data();
    let surface = ctx.surface();
    let resource = spec["resource"].as_str().unwrap();
    let rate = spec["rate"].as_f64().unwrap();
    let active = ctx.active_district_id();
    let bus = ctx
        .bus_state(None)
        .ok_or_else(|| Error::Command("请先初始化工业区总线".into()))?;
    let mut order = spec.clone();
    order["build_mode"] = json!(mode);
    let existing = district::store(ctx)?.plans(Some(&surface))?;
    let product = format!("rail:{resource}");
    let previous =
        existing.values().find(|record| {
            record.product == product
                && record.plan.district_id == active
                && record.plan.step("rail").is_some_and(|step| {
                    step.params.get("order").is_some_and(|saved| {
                        order.as_object().unwrap().iter().all(|(key, value)| {
                            key == "build_mode" || saved.get(key) == Some(value)
                        })
                    })
                })
        });
    let id = if let Some(record) = previous {
        if record.plan.step("rail").unwrap().params["order"]["build_mode"] != mode {
            return Err(Error::Command("请用原施工模式继续这条铁路计划".into()));
        }
        record.plan_id.clone()
    } else {
        RailSupplier::new(ctx.clone(), None)?
            .validate_supply(resource, spec["elevated"].as_str().unwrap())
            .map_err(|error| {
                if is_supply_err(&error) {
                    Error::Command(error.to_string())
                } else {
                    error
                }
            })?;
        let kind = if data.is_fluid(resource) {
            "rail_tank"
        } else {
            "rail_inlet"
        };
        let mut plan = planning::new_plan(ctx, &product, rate, &existing);
        let mut receiver = PlanStep::new("receiver", kind, "建造铁路接收口");
        receiver.params = district::map(json!({
            "item":resource, "rate":rate, "belt":bus.belt_now(),
            "pole":ctx.tech().best("pole", &data, None),
        }));
        let mut rail = PlanStep::new("rail", "rail_direct", "建设直达铁路");
        rail.params.insert("order".into(), order);
        rail.needs.push("receiver".into());
        plan.steps.extend([receiver, rail]);
        let id = plan.id.clone();
        planning::persist(ctx, plan)?;
        id
    };
    let record = plan_run::record(ctx, &id)?;
    let execution = if record
        .plan
        .step("rail")
        .is_some_and(|step| step.status == "done")
    {
        Json::Null
    } else {
        plan_run::run_locked(
            ctx,
            record,
            plan_run::Options {
                mode: BuildMode::parse(mode),
                max_steps: 2,
                wait,
                timeout: 600.0,
            },
        )?
    };
    let plan = plan_run::record(ctx, &id)?.plan;
    let receiver = plan.step("receiver").unwrap();
    let rail = plan.step("rail").unwrap();
    let x = receiver
        .module_id
        .as_deref()
        .and_then(|id| ctx.bus_state(None)?.module(id).map(|module| module.x));
    let mut response = json!({
        "ok":execution["ok"] != false, "complete":rail.status == "done",
        "plan":id, "plan_id":id, "module":receiver.module_id, "x":x,
        "rail":rail.params.get("rail_result"), "status":rail.status,
    });
    for field in ["in_progress", "left", "results"] {
        if let Some(value) = execution.get(field) {
            response[field] = value.clone();
        }
    }
    Ok(response)
}

pub(super) fn submit(
    ctx: &LogisticsContext,
    plan: &mut Plan,
    index: usize,
    mode: &str,
) -> Result<Json> {
    let receiver = plan
        .step("receiver")
        .ok_or_else(|| Error::Command("铁路计划缺少接收口".into()))?;
    let port = receiver.params["_ports"]
        .as_array()
        .and_then(|ports| ports.first())
        .ok_or_else(|| Error::Command("铁路接收口尚未定位".into()))?;
    let at: Tile = serde_json::from_value(port["at"].clone())?;
    let anchors: Vec<Tile> = serde_json::from_value(receiver.params["_anchors"].clone())?;
    let belt = receiver.params["belt"].as_str().unwrap();
    let order = &plan.steps[index].params["order"];
    let rail_mode = order["build_mode"].as_str().unwrap_or(mode);
    let opts = RailOpts {
        wagons: order["wagons"].as_i64().unwrap(),
        max_radius: order["max_radius"].as_i64().unwrap(),
        min_dist: order["min_dist"].as_f64().unwrap(),
        elevated: order["elevated"].as_str().unwrap().into(),
        allow_foundation: order["allow_foundation"] == true,
        signals: order["signals"] == true,
        ..Default::default()
    };
    let result = RailSupplier::new(ctx.clone(), None)?.supply(
        &format!("{}:rail", plan.id),
        order["resource"].as_str().unwrap(),
        at,
        port["d"].as_i64().unwrap(),
        order["rate"].as_f64().unwrap(),
        &anchors,
        rail_mode,
        belt,
        &opts,
    );
    let mut reply = match result {
        Err(error) if is_supply_err(&error) => json!({"ok":false,"reason":error.to_string()}),
        result => result?,
    };
    let mut jobs: Vec<_> = [
        &reply["job_infra"],
        &reply["mine"]["job"],
        &reply["job"],
        &reply["job_train"],
    ]
    .into_iter()
    .filter_map(Json::as_i64)
    .collect();
    jobs.sort_unstable();
    jobs.dedup();
    if reply["ok"] == true && jobs.is_empty() {
        reply = json!({"ok":false,"reason":"铁路施工缺少游戏任务号，需要核对"});
    }
    let step = &mut plan.steps[index];
    step.params.insert("rail_result".into(), reply.clone());
    step.job = jobs.last().copied();
    step.jobs = jobs;
    Ok(reply)
}
