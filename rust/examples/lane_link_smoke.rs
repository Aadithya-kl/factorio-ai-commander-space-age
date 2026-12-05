//! Paired-fixture helper: seed or execute one isolated cross-district lane link.
use fai::core::{load_settings, utils::BoxI};
use fai::execution::{
    lane_link,
    lane_selection::{LaneSource, StarvedLane},
    Runtime,
};
use fai::geometry::{
    bus_layout::{BusState, Lane, TapRec},
    templates::base::{make, E},
};
use fai::world::{DistrictLease, ExternalPort, WorldTransaction};
use serde_json::json;

struct InterruptAfterBuild(std::sync::Arc<dyn fai::core::Bridge>);

impl fai::core::Bridge for InterruptAfterBuild {
    fn call(&self, cmd: &str, args: fai::core::Json) -> fai::core::Result<fai::core::Json> {
        let lane = cmd == "build"
            && args["label"]
                .as_str()
                .is_some_and(|s| s.starts_with("xlane:"));
        let reply = self.0.call(cmd, args)?;
        if lane && reply["accepted"] == true {
            std::process::exit(73);
        }
        Ok(reply)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = load_settings(None, None)?;
    if settings.rcon.host != "127.0.0.1"
        || settings.rcon.port != 27135
        || !settings
            .state_file
            .components()
            .any(|c| c.as_os_str() == "dot-live-027")
    {
        return Err("Only use isolated loopback port 27135 and a scratch ledger".into());
    }
    let rt = Runtime::new(settings);
    let ctx = &rt.logistics;
    ctx.perception.ensure_live()?;
    let surface = ctx.surface();
    let store = ctx.store.as_ref().unwrap();
    let _lock = store.lock_game_mutation(Some(&surface))?;
    let mut bus = BusState::new(8, 44);
    let y = bus.geom().lane_row(0);
    let goal = (7, y);
    bus.end_x = 20;
    bus.lanes.push(Lane {
        index: 0,
        item: "iron-plate".into(),
        fc: 8,
        from_west: true,
        supply: 15.0,
        demand: 1.0,
        key: None,
        to_end: true,
        quota: false,
    });
    let target = StarvedLane {
        district_id: "bus-destination".into(),
        lane: 0,
        item: "iron-plate".into(),
        goal,
        port_id: "destination-west".into(),
        taps: 1,
        demand: 1.0,
        active: true,
    };
    let source = LaneSource {
        district_id: "bus-source".into(),
        lane: 0,
        spare: 14.0,
        start: (-17, y),
        direction: fai::geometry::templates::base::E,
        bound_x1: Some(-15),
    };
    let feeder = std::env::args().any(|arg| arg == "--feed-test");
    if feeder {
        bus.taps.push(TapRec {
            lane: 0,
            x: 15,
            module: "dry-fixture".into(),
            port: "in".into(),
            rate: 1.0,
            share_output: false,
        });
    }
    if std::env::args().any(|arg| arg == "--seed") {
        let mut tx = WorldTransaction::new("lane-smoke-fixture");
        tx.set_active_district = Some(target.district_id.clone());
        tx.lease_districts.push(DistrictLease {
            district_id: source.district_id.clone(),
            kind: "bus".into(),
            bounds: BoxI::new(-25, y - 4, -15, y + 5),
            ports: vec![],
            allow_internal_traversal: false,
            metadata: Default::default(),
        });
        tx.lease_districts.push(DistrictLease {
            district_id: target.district_id.clone(),
            kind: "bus".into(),
            bounds: BoxI::new(8, y - 4, 24, y + 5),
            ports: vec![ExternalPort {
                port_id: target.port_id.clone(),
                district_id: target.district_id.clone(),
                kind: "belt".into(),
                direction: "E".into(),
                flow: "in".into(),
                resource: "iron-plate".into(),
                rate: 1.0,
                tile: goal,
                edge: "W".into(),
                connected_by: None,
                metadata: json!({"from_west":true,"lane_index":0,"internal_tile":goal})
                    .as_object()
                    .unwrap()
                    .clone(),
            }],
            allow_internal_traversal: false,
            metadata: Default::default(),
        });
        tx.district_data_updates
            .insert(target.district_id.clone(), json!({"bus_state":bus}));
        if feeder {
            let mut source_state = BusState::new(-24, 44);
            source_state.end_x = -17;
            source_state.lanes.push(Lane {
                index: 0,
                item: "iron-plate".into(),
                fc: -24,
                from_west: true,
                supply: 15.0,
                demand: 1.0,
                key: None,
                to_end: true,
                quota: false,
            });
            tx.district_data_updates.insert(
                source.district_id.clone(),
                json!({"bus_state":source_state}),
            );
        }
        store.commit(&tx, Some(&surface))?;
        if feeder {
            let plan = fai::world::Plan::new("lane-only", "iron-plate", 1.0);
            store.save_plan(&plan, Some(&surface), "planned")?;
        }
        let ent = make(&ctx.data(), "transport-belt", -18, y, E)?;
        let start = ctx.bridge().call(
            "build",
            json!({"entities":[ent.to_spec()],"mode":"instant",
            "surface":surface,"label":"paired-lane-source","atomic":true}),
        )?;
        let job = start["job"].as_i64().ok_or("Source belt was not placed")?;
        if ctx.wait_job(job, 30.0)?["state"] != "done" {
            return Err("Source belt did not finish".into());
        }
        println!("{}", json!({"source":source,"target":target}));
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--interrupt-after-build") {
        ctx.perception
            .set_bridge(std::sync::Arc::new(InterruptAfterBuild(ctx.bridge())));
    }
    let now = std::time::Instant::now();
    let out = lane_link::link_locked(ctx, &target, &source, "instant", 4)?;
    let port = store.with_snapshot(Some(&surface), |s| {
        s.spatial.districts["bus-destination"].ports[0]
            .connected_by
            .clone()
    })?;
    println!(
        "{}",
        json!({"result":out,"connected_by":port,"wall_s":now.elapsed().as_secs_f64()})
    );
    Ok(())
}
