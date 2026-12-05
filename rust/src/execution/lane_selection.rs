//! Read-only cross-district lane selection; measurement and building are separate.
use crate::core::utils::py_round;
use crate::core::{Json, Tile};
use crate::geometry::{
    bus_layout::{BusManager, BusState},
    templates::base::{is_belt, is_splitter, E},
};
use crate::rules::gamedata::GameData;
use crate::world::WorldSnapshot;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StarvedLane {
    pub district_id: String,
    pub lane: i64,
    pub item: String,
    pub goal: Tile,
    pub port_id: String,
    pub taps: usize,
    pub demand: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LaneSource {
    pub district_id: String,
    pub lane: i64,
    pub spare: f64,
    pub start: Tile,
    pub direction: i64,
    pub bound_x1: Option<i64>,
}

fn bus(snapshot: &WorldSnapshot, district: &str) -> Option<BusState> {
    snapshot
        .district_data
        .get(district)?
        .get("bus_state")
        .and_then(|s| serde_json::from_value(s.clone()).ok())
}

pub fn starved_lanes(
    snapshot: &WorldSnapshot,
    item: Option<&str>,
    district: Option<&str>,
) -> Vec<StarvedLane> {
    feed_targets(snapshot, item, district, false)
        .into_iter()
        .map(|(target, _)| target)
        .collect()
}

pub(super) fn connected_lanes(snapshot: &WorldSnapshot, district: Option<&str>) -> Vec<(StarvedLane, String)> {
    feed_targets(snapshot, None, district, true)
        .into_iter()
        .filter_map(|(target, connector)| Some((target, connector?)))
        .collect()
}

fn feed_targets(
    snapshot: &WorldSnapshot,
    item: Option<&str>,
    district: Option<&str>,
    connected: bool,
) -> Vec<(StarvedLane, Option<String>)> {
    let mut result = vec![];
    let mut states: HashMap<String, Option<BusState>> = HashMap::new();
    for p in snapshot.spatial_registry().get_ports(district, Some("belt"), Some("in"), item) {
        let connector = p.connected_by.filter(|id| !id.is_empty());
        if connector.is_some() != connected {
            continue;
        }
        if p.metadata.get("from_west") != Some(&Json::Bool(true)) {
            continue;
        }
        let Some(index) = p.metadata.get("lane_index").and_then(Json::as_i64) else {
            continue;
        };
        let st = states
            .entry(p.district_id.clone())
            .or_insert_with(|| bus(snapshot, &p.district_id));
        let Some(st) = st.as_ref() else { continue };
        let Some(lane) = st
            .lanes
            .iter()
            .find(|l| l.index == index && l.from_west && item.is_none_or(|i| l.item == i))
        else {
            continue;
        };
        let mut taps = 0;
        let mut first = i64::MAX;
        let mut demand = 0.0;
        for t in st.taps.iter().filter(|t| t.lane == index) {
            taps += 1;
            first = first.min(t.x);
            demand += t.rate;
        }
        if taps == 0 || st.feeds.iter().any(|f| f.lane == index && f.c < first) {
            continue;
        }
        let actual_head = (lane.fc - 1, st.geom().lane_row(index));
        let goal = if connected {
            actual_head
        } else {
            p.metadata
                .get("internal_tile")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or(actual_head)
        };
        result.push((StarvedLane {
            active: p.district_id == snapshot.active_district,
            district_id: p.district_id,
            lane: index,
            item: lane.item.clone(),
            goal,
            port_id: p.port_id,
            taps,
            demand: py_round(demand, 3),
        }, connector));
    }
    result.sort_by_key(|(l, _)| (!l.active, std::cmp::Reverse(l.taps)));
    result
}

pub fn lane_sources(
    snapshot: &WorldSnapshot,
    data: Arc<GameData>,
    item: &str,
    exclude: &str,
) -> Vec<LaneSource> {
    let unfed: HashSet<_> = snapshot
        .spatial_registry()
        .get_unconnected_ports(Some("belt"), Some("in"), Some(item), None)
        .into_iter()
        .filter_map(|p| {
            if p.metadata.get("from_west") == Some(&Json::Bool(true)) {
                Some((p.district_id, p.metadata.get("lane_index")?.as_i64()?))
            } else {
                None
            }
        })
        .collect();
    let mut result = vec![];
    for id in snapshot.district_data.keys().filter(|id| *id != exclude) {
        let Some(st) = bus(snapshot, id) else {
            continue;
        };
        let lanes: Vec<_> = st
            .lanes
            .iter()
            .filter(|l| {
                l.item == item
                    && !l.has_key()
                    && !l.quota
                    && l.supply - l.demand > 1e-6
                    && !(l.from_west && unfed.contains(&(id.clone(), l.index)))
            })
            .collect();
        if lanes.is_empty() {
            continue;
        }
        let manager = BusManager::new(st.clone(), data.clone());
        let (Ok(layout), Ok(entities)) = (manager.full_layout(), manager.bus_entities(&st, false))
        else {
            continue;
        };
        let taken: HashSet<_> = layout.entities.iter().flat_map(|e| e.tiles()).collect();
        let end = snapshot.spatial.districts.get(id).map(|d| d.bounds.x1);
        for lane in lanes {
            let row = st.geom().lane_row(lane.index);
            let Some(last) = entities
                .iter()
                .filter(|e| {
                    e.tile().1 == row && e.d == E && (is_belt(&e.name) || is_splitter(&e.name))
                })
                .fold(
                    None,
                    |best: Option<&crate::geometry::templates::base::Entity>, e| {
                        if best.is_none_or(|b| b.tile().0 + b.w < e.tile().0 + e.w) {
                            Some(e)
                        } else {
                            best
                        }
                    },
                )
            else {
                continue;
            };
            let x = last.tile().0 + if is_splitter(&last.name) { last.w } else { 1 };
            if end.is_some_and(|end| (x..end).any(|col| taken.contains(&(col, row)))) {
                continue;
            }
            result.push(LaneSource {
                district_id: id.clone(),
                lane: lane.index,
                spare: py_round(lane.supply - lane.demand, 3),
                start: (x, row),
                direction: crate::geometry::templates::base::E,
                bound_x1: end,
            });
        }
    }
    result.sort_by(|a, b| b.spare.total_cmp(&a.spare));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::utils::BoxI;
    use crate::geometry::bus_layout::{FeedRec, Lane, TapRec};
    use crate::world::{DistrictLease, ExternalPort};
    use serde_json::json;

    #[test]
    fn needs_a_west_port_a_tap_and_no_upstream_feed() {
        let mut world = WorldSnapshot::default();
        let id = world.active_district.clone();
        let port = ExternalPort {
            port_id: "west".into(),
            district_id: id.clone(),
            kind: "belt".into(),
            direction: "E".into(),
            flow: "in".into(),
            resource: "iron-plate".into(),
            rate: 0.0,
            tile: (-1, 8),
            edge: "W".into(),
            connected_by: None,
            metadata: json!({"from_west":true,"lane_index":0,"internal_tile":[0,8]})
                .as_object()
                .unwrap()
                .clone(),
        };
        world.spatial.districts.insert(
            id.clone(),
            DistrictLease {
                district_id: id.clone(),
                kind: "bus".into(),
                bounds: BoxI::new(0, 0, 30, 30),
                ports: vec![port],
                allow_internal_traversal: false,
                metadata: Default::default(),
            },
        );
        let mut st = BusState::new(0, 8);
        st.lanes.push(Lane {
            index: 0,
            item: "iron-plate".into(),
            fc: 0,
            from_west: true,
            supply: 15.0,
            demand: 2.0,
            key: None,
            to_end: false,
            quota: false,
        });
        let write = |w: &mut WorldSnapshot, b: &BusState| {
            w.district_data.insert(id.clone(), json!({"bus_state":b}));
        };
        write(&mut world, &st);
        assert!(starved_lanes(&world, None, None).is_empty());
        st.taps.push(TapRec {
            lane: 0,
            x: 10,
            module: "m".into(),
            port: "in".into(),
            rate: 2.0,
            share_output: false,
        });
        write(&mut world, &st);
        let lanes = starved_lanes(&world, None, None);
        assert_eq!(lanes[0].goal, (0, 8));
        assert_eq!(lanes[0].demand, 2.0);
        assert!(lane_sources(
            &world,
            crate::rules::gamedata::bundled(),
            "iron-plate",
            "other-district"
        )
        .is_empty());
        st.feeds.push(FeedRec {
            lane: 0,
            c: 9,
            module: "smelt".into(),
            port: "out".into(),
            rate: 3.0,
        });
        write(&mut world, &st);
        assert!(starved_lanes(&world, None, None).is_empty());
    }
}
