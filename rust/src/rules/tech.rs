//! 科技感知。离线（没有游戏）时 TechState::everything() 视为全部解锁。

use super::gamedata::GameData;
use crate::core::utils::{as_f64, as_i64, as_str_lossy, lua_list, py_round0, truthy, Json, JsonExt};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Default)]
pub struct Tech {
    pub name: String,
    pub researched: bool,
    pub prereqs: Vec<String>,
    pub unlocks: Vec<String>,
    pub count: f64,
    pub ingredients: IndexMap<String, f64>,
    pub seconds: f64,
    pub trigger: Option<String>,
    pub trigger_item: Option<String>,
    pub trigger_count: i64,
    pub level: i64,
}

impl Tech {
    pub fn packs(&self) -> IndexMap<String, f64> {
        self.ingredients.iter().map(|(k, v)| (k.clone(), v * self.count)).collect()
    }
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, Default, PartialEq)]
pub struct ResearchPath {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub techs: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub packs: IndexMap<String, f64>,
    #[serde(default)]
    pub seconds: f64,
    #[serde(default)]
    pub unknown: Vec<String>,
}

impl ResearchPath {
    pub fn empty(&self) -> bool {
        self.techs.is_empty() && self.unknown.is_empty()
    }
}

pub const TIERS: &[(&str, &[&str])] = &[
    ("assembler", &["assembling-machine-3", "assembling-machine-2", "assembling-machine-1"]),
    ("furnace", &["steel-furnace", "stone-furnace"]),
    ("belt", &["express-transport-belt", "fast-transport-belt", "transport-belt"]),
    ("inserter", &["fast-inserter", "inserter"]),
    ("long_inserter", &["long-handed-inserter"]),
    ("pole", &["small-electric-pole"]),
];

pub fn tiers(kind: &str) -> &'static [&'static str] {
    TIERS.iter().find(|(k, _)| *k == kind).map(|(_, v)| *v).unwrap_or(&[])
}

#[derive(Debug, Clone, Default)]
pub struct TechState {
    pub techs: IndexMap<String, Tech>,
    pub enabled: BTreeSet<String>,
    pub known: BTreeSet<String>,
    pub offline: bool,
}

impl TechState {
    pub fn everything() -> TechState {
        TechState { offline: true, ..Default::default() }
    }

    pub fn from_export(techs: &Json, recipes: &Json) -> TechState {
        let mut st = TechState::default();
        if let Value::Object(m) = techs {
            for (name, t) in m {
                let ing: IndexMap<String, f64> = t
                    .list_of("i")
                    .iter()
                    .map(|p| {
                        let a = lua_list(p);
                        (a.first().map(as_str_lossy).unwrap_or_default(), a.get(1).and_then(as_f64).unwrap_or(0.0))
                    })
                    .collect();
                st.techs.insert(
                    name.clone(),
                    Tech {
                        name: name.clone(),
                        researched: t.truthy_key("r"),
                        prereqs: t.list_of("p").iter().map(as_str_lossy).collect(),
                        unlocks: t.list_of("u").iter().map(as_str_lossy).collect(),
                        count: t.or_else("n", &Value::Null).as_f64().unwrap_or(0.0),
                        ingredients: ing,
                        seconds: t.or_else("s", &Value::Null).as_f64().unwrap_or(0.0),
                        trigger: t.opt("tr").map(as_str_lossy),
                        trigger_item: t.opt("ti").map(as_str_lossy),
                        trigger_count: t.opt("tc").filter(|v| truthy(v)).and_then(as_i64).unwrap_or(0),
                        level: t.opt("lv").filter(|v| truthy(v)).and_then(as_i64).unwrap_or(1),
                    },
                );
            }
        }
        if let Value::Object(m) = recipes {
            for (name, r) in m {
                st.known.insert(name.clone());
                if r.truthy_key("e") {
                    st.enabled.insert(name.clone());
                }
            }
        }
        st
    }

    pub fn recipe_enabled(&self, recipe: &str) -> bool {
        self.offline || self.enabled.contains(recipe)
    }

    pub fn researched(&self, tech: &str) -> bool {
        self.offline || self.techs.get(tech).map(|t| t.researched).unwrap_or(false)
    }

    pub fn unlocking_tech(&self, recipe: &str) -> Option<String> {
        self.techs
            .values()
            .filter(|t| t.unlocks.iter().any(|u| u == recipe))
            .min_by(|a, b| {
                let (la, lb) = (self.closure(&[a.name.clone()]).len(), self.closure(&[b.name.clone()]).len());
                la.cmp(&lb).then_with(|| a.name.cmp(&b.name))
            })
            .map(|t| t.name.clone())
    }

    /// roots 及其所有未研究前置，按前置在前排序（深度优先后序，确定性）。
    pub fn closure(&self, roots: &[String]) -> Vec<String> {
        let mut order = Vec::new();
        let mut seen = BTreeSet::new();
        fn visit(st: &TechState, n: &str, seen: &mut BTreeSet<String>, order: &mut Vec<String>) {
            if !seen.insert(n.to_string()) {
                return;
            }
            let Some(t) = st.techs.get(n) else { return };
            if t.researched {
                return;
            }
            let mut ps = t.prereqs.clone();
            ps.sort();
            for p in ps {
                visit(st, &p, seen, order);
            }
            order.push(n.to_string());
        }
        for r in roots {
            visit(self, r, &mut seen, &mut order);
        }
        order
    }

    fn fill_path(&self, out: &mut ResearchPath) {
        for n in out.techs.clone() {
            let t = &self.techs[&n];
            if t.trigger.is_some() && truthy(&json!(t.trigger)) {
                out.triggers.push(n);
                continue;
            }
            for (k, v) in t.packs() {
                *out.packs.entry(k).or_insert(0.0) += v;
            }
            out.seconds += t.count * t.seconds;
        }
    }

    pub fn path_for_recipes(&self, recipes: &[String]) -> ResearchPath {
        let targets: BTreeSet<String> = recipes.iter().cloned().collect();
        let mut out = ResearchPath { targets: targets.into_iter().collect(), ..Default::default() };
        let mut roots = BTreeSet::new();
        for r in out.targets.clone() {
            if self.recipe_enabled(&r) {
                continue;
            }
            match self.unlocking_tech(&r) {
                None => out.unknown.push(r),
                Some(t) => {
                    roots.insert(t);
                }
            }
        }
        out.techs = self.closure(&roots.into_iter().collect::<Vec<_>>());
        self.fill_path(&mut out);
        out
    }

    pub fn path_for_tech(&self, tech: &str) -> ResearchPath {
        self.path_for_techs(&[tech.to_owned()])
    }

    pub fn path_for_techs(&self, techs: &[String]) -> ResearchPath {
        let targets: BTreeSet<_> = techs.iter().cloned().collect();
        let mut out = ResearchPath { targets: targets.into_iter().collect(), ..Default::default() };
        out.techs = self.closure(&out.targets);
        self.fill_path(&mut out);
        out
    }

    pub fn entity_enabled(&self, entity: &str, data: &GameData) -> bool {
        if !self.recipe_enabled(entity) {
            return false;
        }
        if data.belts.contains_key(entity) {
            let ug = data.underground_for(entity).unwrap_or_default();
            let sp = data.splitter_for(entity).unwrap_or_default();
            return self.recipe_enabled(&ug) && self.recipe_enabled(&sp);
        }
        true
    }

    pub fn best(&self, kind: &str, data: &GameData, floor: Option<&str>) -> String {
        let ts: Vec<&str> = tiers(kind)
            .iter()
            .copied()
            .filter(|t| data.sizes.contains_key(*t) || data.machines.contains_key(*t) || data.belts.contains_key(*t) || data.inserters.contains_key(*t))
            .collect();
        for t in &ts {
            if self.entity_enabled(t, data) {
                return t.to_string();
            }
            if Some(*t) == floor {
                break;
            }
        }
        ts.last().map(|s| s.to_string()).unwrap_or_default()
    }

    pub fn upgrade_suggestions(&self, data: &GameData) -> Vec<Json> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for (kind, tl) in TIERS {
            let cur = self.best(kind, data, None);
            let Some(idx) = tl.iter().position(|t| *t == cur) else { continue };
            if idx == 0 {
                continue;
            }
            let better = tl[idx - 1].to_string();
            let mut need = vec![better.clone()];
            if data.belts.contains_key(&better) {
                need.push(data.underground_for(&better).unwrap_or_default());
                need.push(data.splitter_for(&better).unwrap_or_default());
            }
            let path = self.path_for_recipes(&need);
            if path.techs.is_empty() || !path.unknown.is_empty() {
                continue;
            }
            let key = path.techs.last().unwrap().clone();
            if !seen.insert(key.clone()) {
                continue;
            }
            let queueable: Vec<&String> = path.techs.iter().filter(|t| !path.triggers.contains(t)).collect();
            let packs: serde_json::Map<String, Value> = path.packs.iter().map(|(k, v)| (k.clone(), json!(py_round0(*v)))).collect();
            out.push(json!({"kind": kind, "now": cur, "next": better, "tech": key,
                "first": queueable.first().map(|s| s.to_string()), "path": path.techs,
                "triggers": path.triggers, "packs": packs}));
        }
        out
    }
}
