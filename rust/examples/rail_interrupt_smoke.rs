//! Live interrupt-after-infrastructure probe on a disposable Windows save.
use fai::core::{load_settings, Bridge, Json, Result};
use fai::execution::Runtime;
use fai::geometry::templates::base::E;
use fai::logistics::rail_direct::{RailOpts, RailSupplier};
use std::sync::Arc;

struct Interrupt(Arc<dyn Bridge>);
impl Bridge for Interrupt {
    fn call(&self, cmd: &str, args: Json) -> Result<Json> {
        let infrastructure = cmd == "build" && args["label"] == "rail:rail-crash-smoke";
        let res = self.0.call(cmd, args)?;
        if infrastructure && res["accepted"] == true {
            std::process::exit(74);
        }
        Ok(res)
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let s = load_settings(None, None)?;
    if s.rcon.host != "127.0.0.1"
        || s.rcon.port != 27136
        || !s
            .state_file
            .components()
            .any(|c| c.as_os_str() == "dot-live-027")
    {
        return Err("Use only the isolated port and disposable ledger".into());
    }
    let rt = Runtime::new(s);
    let ctx = &rt.logistics;
    ctx.perception.ensure_live()?;
    if !ctx.tech().researched("railway") || !ctx.tech().researched("automated-rail-transportation")
    {
        return Err("The isolated fixture lacks railway technology".into());
    }
    let _lock = ctx
        .store
        .as_ref()
        .unwrap()
        .lock_game_mutation(Some(&ctx.surface()))?;
    if std::env::args().any(|a| a == "--interrupt") {
        ctx.perception.set_bridge(Arc::new(Interrupt(ctx.bridge())));
    }
    let mut rail = RailSupplier::new(ctx.clone(), None)?;
    let opts = RailOpts {
        wagons: 1,
        max_radius: 512,
        elevated: "never".into(),
        ..Default::default()
    };
    let r = rail.supply(
        "rail-crash-smoke",
        "iron-ore",
        (-5, 40),
        E,
        1.0,
        &[],
        "instant",
        "transport-belt",
        &opts,
    )?;
    println!("{r}");
    Ok(())
}
