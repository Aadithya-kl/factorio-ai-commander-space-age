//! L3 统一计划与执行单元数据模型。

use crate::core::utils::{py_round, py_round0, Json, Map};
use crate::rules::tech::ResearchPath;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

fn pending() -> String {
    "pending".into()
}
fn bus_main() -> String {
    "bus-main".into()
}
fn planned() -> String {
    "planned".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeferredHook {
    pub hook_id: String,
    pub on: String,
    pub action: String,
    #[serde(default)]
    pub params: Map,
    #[serde(default = "pending")]
    pub status: String,
    #[serde(default)]
    pub note: String,
}

impl DeferredHook {
    pub fn new(hook_id: &str, on: &str, action: &str, params: Map) -> Self {
        DeferredHook { hook_id: hook_id.into(), on: on.into(), action: action.into(), params, status: "pending".into(), note: String::new() }
    }
    pub fn dump(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExecUnit {
    pub unit_id: String,
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub params: Map,
    #[serde(default)]
    pub entities: Vec<Json>,
    #[serde(default)]
    pub barrier: bool,
    #[serde(default)]
    pub assigned_role: Option<String>,
    #[serde(default)]
    pub on_complete_hooks: Vec<DeferredHook>,
    #[serde(default = "pending")]
    pub status: String,
    #[serde(default)]
    pub job_id: Option<i64>,
    #[serde(default)]
    pub jobs: Vec<i64>,
    #[serde(default)]
    pub note: String,
}

impl ExecUnit {
    pub fn new(unit_id: &str, kind: &str) -> Self {
        ExecUnit {
            unit_id: unit_id.into(),
            kind: kind.into(),
            label: String::new(),
            params: Map::new(),
            entities: vec![],
            barrier: false,
            assigned_role: None,
            on_complete_hooks: vec![],
            status: "pending".into(),
            job_id: None,
            jobs: vec![],
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanStep {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub rate: f64,
    #[serde(default)]
    pub params: Map,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub inputs: IndexMap<String, f64>,
    #[serde(default)]
    pub outputs: IndexMap<String, f64>,
    #[serde(default)]
    pub external: Vec<Json>,
    #[serde(default)]
    pub research: Vec<String>,
    #[serde(default)]
    pub entities: i64,
    #[serde(default)]
    pub bom: IndexMap<String, i64>,
    #[serde(default)]
    pub power_kw: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default = "pending")]
    pub status: String,
    #[serde(default)]
    pub job: Option<i64>,
    #[serde(default)]
    pub jobs: Vec<i64>,
    #[serde(default)]
    pub module_id: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub assigned_role: Option<String>,
    #[serde(default)]
    pub barrier: bool,
    #[serde(default)]
    pub on_complete_hooks: Vec<DeferredHook>,
}

impl PlanStep {
    pub fn new(id: &str, kind: &str, title: &str) -> Self {
        PlanStep {
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            item: None,
            rate: 0.0,
            params: Map::new(),
            needs: vec![],
            inputs: IndexMap::new(),
            outputs: IndexMap::new(),
            external: vec![],
            research: vec![],
            entities: 0,
            bom: IndexMap::new(),
            power_kw: 0.0,
            warnings: vec![],
            status: "pending".into(),
            job: None,
            jobs: vec![],
            module_id: None,
            note: String::new(),
            assigned_role: None,
            barrier: false,
            on_complete_hooks: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub id: String,
    pub product: String,
    pub rate: f64,
    #[serde(default)]
    pub tiers: IndexMap<String, String>,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    #[serde(default)]
    pub exec_units: Vec<ExecUnit>,
    #[serde(default)]
    pub pending_hooks: Vec<DeferredHook>,
    #[serde(default)]
    pub research: ResearchPath,
    #[serde(default)]
    pub upgrades: Vec<Json>,
    #[serde(default)]
    pub bom: IndexMap<String, i64>,
    #[serde(default)]
    pub power_kw: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default = "bus_main")]
    pub district_id: String,
}

impl Plan {
    pub fn new(id: &str, product: &str, rate: f64) -> Self {
        Plan {
            id: id.into(),
            product: product.into(),
            rate,
            tiers: IndexMap::new(),
            steps: vec![],
            exec_units: vec![],
            pending_hooks: vec![],
            research: ResearchPath::default(),
            upgrades: vec![],
            bom: IndexMap::new(),
            power_kw: 0.0,
            warnings: vec![],
            district_id: "bus-main".into(),
        }
    }

    pub fn step(&self, sid: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|s| s.id == sid)
    }
    pub fn step_mut(&mut self, sid: &str) -> Option<&mut PlanStep> {
        self.steps.iter_mut().find(|s| s.id == sid)
    }

    /// 给大模型看的精简版。
    pub fn brief(&self) -> Json {
        let steps: Vec<Json> = self
            .steps
            .iter()
            .map(|s| {
                let mut m = serde_json::Map::new();
                m.insert("id".into(), json!(s.id));
                m.insert("kind".into(), json!(s.kind));
                m.insert("title".into(), json!(s.title));
                m.insert("status".into(), json!(s.status));
                if !s.external.is_empty() {
                    let ext: Vec<String> = s
                        .external
                        .iter()
                        .map(|e| {
                            let items: Vec<String> =
                                crate::core::utils::lua_list(e.get("items").unwrap_or(&Value::Null)).iter().map(crate::core::utils::as_str_lossy).collect();
                            let rate = e.get("rate").and_then(crate::core::utils::as_f64).unwrap_or(0.0);
                            format!("{}@{:.2}/s", items.join("+"), rate)
                        })
                        .collect();
                    m.insert("ext".into(), json!(ext));
                }
                if !s.research.is_empty() {
                    m.insert("research".into(), json!(s.research));
                }
                if let Some(j) = s.job {
                    m.insert("job".into(), json!(j));
                }
                if !s.note.is_empty() {
                    m.insert("note".into(), json!(s.note));
                }
                Value::Object(m)
            })
            .collect();
        let packs: serde_json::Map<String, Value> = self.research.packs.iter().map(|(k, v)| (k.clone(), json!(py_round0(*v)))).collect();
        let upgrades: Vec<Json> = self
            .upgrades
            .iter()
            .map(|u| json!({"tech": u.get("tech").cloned().unwrap_or(Value::Null), "next": u.get("next").cloned().unwrap_or(Value::Null)}))
            .collect();
        let mut out = json!({
            "id": self.id,
            "product": self.product,
            "district": self.district_id,
            "rate": self.rate,
            "tiers": self.tiers,
            "steps": steps,
            "research": {"techs": self.research.techs, "packs": packs, "triggers": self.research.triggers, "unknown": self.research.unknown},
            "upgrades": upgrades,
            "bom": self.bom,
            "power_mw": py_round(self.power_kw / 1000.0, 2),
            "warnings": self.warnings.iter().take(8).cloned().collect::<Vec<_>>(),
        });
        let pend: Vec<Json> = self.pending_hooks.iter().filter(|h| h.status == "pending").map(|h| h.dump()).collect();
        if !pend.is_empty() {
            out["pending_hooks"] = json!(pend);
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanRecord {
    pub plan_id: String,
    pub product: String,
    #[serde(default)]
    pub rate: f64,
    #[serde(default = "planned")]
    pub status: String,
    pub plan: Plan,
    #[serde(default)]
    pub pending_hooks: Vec<DeferredHook>,
}
