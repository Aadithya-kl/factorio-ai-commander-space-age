//! Isolated 0.2.7 recorded-plan acceptance probe; not a product entry point.
use fai::core::{load_settings, timing};
use fai::execution::{mining_exec, Runtime};
use fai::geometry::templates::base::E;
use fai::world::{Plan, PlanStep};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut settings = load_settings(None, None)?;
    if settings.rcon.host != "127.0.0.1" || settings.rcon.port != 27133 {
        return Err("Use the isolated test server on 127.0.0.1:27133 only".into());
    }
    if !settings
        .state_file
        .components()
        .any(|c| c.as_os_str() == "dot-live-027")
    {
        return Err("Use a scratch ledger under the isolated fixture directory".into());
    }
    settings.rail_fallback = false;
    let rt = Runtime::new(settings);
    rt.logistics.perception.ensure_live()?;
    let mut p = Plan::new("recorded-smoke", "iron-ore", 1.0);
    let mut placed = PlanStep::new("s1", "smelt", "existing receiver");
    placed.status = "done".into();
    placed.params.insert(
        "_ports".into(),
        json!([
            {"port":"in_a","items":["iron-ore"],"at":[-5,40],"d":E,"rate":1.0}
        ]),
    );
    p.steps.push(placed);
    let mut supply = PlanStep::new("s2", "mining", "mine");
    supply.params.insert("for".into(), json!("s1"));
    supply.params.insert("ports".into(), json!(["in_a"]));
    supply.needs.push("s1".into());
    p.steps.push(supply);
    if std::env::args().any(|a| a == "--seed") {
        let found = rt.logistics.store.as_ref().unwrap();
        found.save_plan(&p, Some(&rt.logistics.surface()), "planned")?;
        println!("seeded recorded-smoke for isolated MCP");
        return Ok(());
    }
    timing::reset();
    let t0 = std::time::Instant::now();
    let result = mining_exec::execute(&rt.logistics, &mut p, "s2", "instant")?;
    println!(
        "{}",
        json!({"result":result, "step":p.step("s2"),"wall_s":t0.elapsed().as_secs_f64(),
        "stages":timing::take()})
    );
    Ok(())
}
