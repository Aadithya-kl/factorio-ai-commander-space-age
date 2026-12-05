use fai::execution::plan_supply::draft_ports;
use fai::rules::gamedata::bundled;
use fai::world::WorldSnapshot;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

fn omissions(before: &Value, after: &Value, path: &str, out: &mut BTreeMap<String, usize>) {
    match (before, after) {
        (Value::Object(original), Value::Object(next)) => {
            for (k, old) in original {
                let here = format!("{path}.{k}");
                if let Some(new) = next.get(k) {
                    omissions(old, new, &here, out);
                } else {
                    *out.entry(here).or_default() += 1;
                }
            }
        }
        (Value::Array(old), Value::Array(new)) => {
            for (a, b) in old.iter().zip(new) {
                omissions(a, b, &format!("{path}[]"), out);
            }
            if old.len() > new.len() {
                *out.entry(format!("{path}[]")).or_default() += old.len() - new.len();
            }
        }
        (_, _) => {}
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("pass a copy of a world JSON")?;
    let bytes = std::fs::read(path)?;
    let original: Value = serde_json::from_slice(&bytes)?;
    let snapshot: WorldSnapshot = serde_json::from_slice(&bytes)?;
    if std::env::args().nth(2).as_deref() == Some("--lanes") {
        let candidates = fai::execution::lane_selection::starved_lanes(&snapshot, None, None);
        let sources: Vec<_> = candidates
            .iter()
            .map(|t| {
                fai::execution::lane_selection::lane_sources(
                    &snapshot,
                    bundled(),
                    &t.item,
                    &t.district_id,
                )
            })
            .collect();
        println!("{}", json!({"targets":candidates,"sources":sources}));
        return Ok(());
    }
    let next = serde_json::to_value(&snapshot)?;
    let mut omitted = BTreeMap::new();
    omissions(&original, &next, "$", &mut omitted);
    let plan = std::env::args()
        .nth(2)
        .and_then(|id| snapshot.plans.get(&id));
    let mut draft = Value::Null;
    if let Some(record) = plan {
        let raw = bundled().raw_resources().into_iter().collect();
        let no_records = HashSet::new();
        let (prepared, summary) = draft_ports(
            &record.plan,
            &raw,
            &no_records,
            "transport-belt",
            "underground-belt",
            "small-electric-pole",
        )?;
        let steps = prepared
            .steps
            .iter()
            .filter(|step| {
                summary.added.contains(&step.id)
                    || summary.retried.contains(&step.id)
                    || summary.pending.contains(&step.id)
            })
            .map(|step| {
                fai::execution::mining_step::prepare(
                    &prepared,
                    step,
                    &no_records,
                    "transport-belt",
                    "small-electric-pole",
                )
            })
            .collect::<fai::core::Result<Vec<_>>>()?;
        draft = json!({"ignores_live_supply_ledger":true, "draft":summary, "mining_steps":steps});
    }
    println!(
        "{}",
        json!({"schema":snapshot.schema_version, "plans":snapshot.plans.len(),
        "districts":snapshot.spatial.districts.len(), "omitted_json_field_count":omitted.values().sum::<usize>(),
        "first_omitted_paths":omitted.into_iter().take(20).collect::<BTreeMap<_,_>>(), "plan_probe":draft})
    );
    Ok(())
}
