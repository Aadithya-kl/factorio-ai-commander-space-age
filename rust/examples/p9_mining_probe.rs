//! Stage timing for a real recorded mining step, without advertising a complete
//! supply_ports implementation. Only the explicitly isolated benchmark may run it.
use fai::core::{load_settings, timing};
use fai::execution::{mining_exec, plan_supply, Runtime};
use serde_json::json;
use std::collections::HashSet;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = load_settings(None, None)?;
    if settings.rcon.host != "127.0.0.1"
        || settings.rcon.port != 27134
        || !settings
            .state_file
            .components()
            .any(|c| c.as_os_str() == "dot-live-027")
    {
        return Err(
            "Must use isolated Windows test server 127.0.0.1:27134 and a copied ledger".into(),
        );
    }
    let runtime = Runtime::new(settings);
    let ctx = &runtime.logistics;
    timing::reset();
    let t0 = std::time::Instant::now();
    ctx.perception.ensure_live()?;
    let store = ctx.store.as_ref().unwrap();
    let snapshot = store.snapshot(Some(&ctx.surface()))?;
    let original = &snapshot.plans.get("p9").ok_or("p9 not found")?.plan;
    let owner = ctx.with_district(&original.district_id);
    let supplier = fai::logistics::mining::Supplier::new(owner.clone())?;
    let recorded = supplier.recs.keys().cloned().collect::<HashSet<_>>();
    let data = owner.data();
    let tech = owner.tech();
    let belt = owner
        .bus_state(None)
        .map(|s| s.belt_now())
        .unwrap_or_else(|| "transport-belt".into());
    let underground = data.underground_for(&belt)?;
    let pole = tech.best("pole", &data, None);
    let (mut draft, summary) = plan_supply::draft_ports(
        original,
        &data.raw_resources().into_iter().collect(),
        &recorded,
        &belt,
        &underground,
        &pole,
    )?;
    let step = summary
        .retried
        .iter()
        .chain(&summary.pending)
        .chain(&summary.added)
        .next()
        .ok_or("No pending mine step on this copy")?
        .clone();
    let result = mining_exec::execute(&owner, &mut draft, &step, "character")
        .unwrap_or_else(|e| json!({"error":e.to_string()}));
    let out = json!({"scope":"private recorded step, not whole MCP command",
        "wall_s":t0.elapsed().as_secs_f64(),"step":step,"result":result,"stages":timing::take()});
    println!("{out}");
    Ok(())
}
