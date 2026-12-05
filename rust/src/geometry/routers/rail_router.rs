//! 铁轨寻路器：2×2 铁轨网格 A*，地面 2D 与高架 3D（坡道 / 桥墩 / foundation）。

use super::belt_router::FxMap;
use crate::core::utils::{py_round0, Error, Result};
use crate::geometry::templates::base::{dirv, make, Entity, Tile, E, N, S, W};
use crate::geometry::templates::rail::*;
use crate::rules::gamedata::GameData;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashSet};

pub const TURN_COST: i64 = 36;
pub const RAIL_BUDGET: u64 = 250000;
const GROUND_STEP_C: i64 = 20;
const ELEV_STEP_C: i64 = 21;
const GROUND_TURN_C: i64 = 360;
const ELEV_TURN_C: i64 = 380;
const RAMP_C: i64 = RAMP_DELTA * 10 + 120;
const SUPPORT_C: i64 = 40;
const FOUNDATION_SUPPORT_C: i64 = 360;
const ELEV_H_WEIGHT: f64 = 1.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileTerrain {
    Ground = 0,
    SupportOnly = 1,
    SpanOnly = 2,
    Forbidden = 3,
}

pub fn rail_err(msg: String) -> Error {
    Error::Named("RailRouteError".into(), msg)
}

#[derive(Debug, Clone, Default)]
pub struct RailPath {
    pub rails: Vec<Entity>,
    pub centers: Vec<(i64, i64)>,
    pub length_tiles: i64,
    pub turns: i64,
    pub elevated_pieces: i64,
    pub ramps: i64,
    pub supports: i64,
    pub foundation_tiles: Vec<Tile>,
}

fn left_right(d: i64) -> [i64; 2] {
    match d {
        N => [W, E],
        E => [N, S],
        S => [E, W],
        _ => [S, N],
    }
}

fn path_len(c: &[(i64, i64)]) -> i64 {
    c.windows(2).map(|w| (w[1].0 - w[0].0).abs() + (w[1].1 - w[0].1).abs()).sum()
}

fn route_ground(start: (i64, i64), start_d: i64, goal: (i64, i64), goal_d: i64, is_blocked: &dyn Fn(Tile) -> bool, bx: (i64, i64, i64, i64), budget: u64) -> Result<RailPath> {
    let (sx, sy) = start;
    let (gx, gy) = goal;
    let (x0, y0, x1, y1) = bx;
    let cache = std::cell::RefCell::new(FxMap::<Tile, bool>::default());
    let blocked = |t: Tile| -> bool {
        if let Some(v) = cache.borrow().get(&t) {
            return *v;
        }
        let v = !(x0 <= t.0 && t.0 < x1 && y0 <= t.1 && t.1 < y1) || is_blocked(t);
        cache.borrow_mut().insert(t, v);
        v
    };
    let rail_clear = |cx: i64, cy: i64| !(blocked((cx - 1, cy - 1)) || blocked((cx, cy - 1)) || blocked((cx - 1, cy)) || blocked((cx, cy)));
    let turn_clear = |cx: i64, cy: i64, di: i64, dout: i64| {
        for t in turn_footprint(cx, cy, di, dout) {
            if (t.0 == gx - 1 || t.0 == gx) && (t.1 == gy - 1 || t.1 == gy) {
                continue;
            }
            if blocked(t) {
                return false;
            }
        }
        true
    };
    let h = |cx: i64, cy: i64, d: i64| (cx - gx).abs() + (cy - gy).abs() + if d != goal_d { 8 } else { 0 };
    let fw = |hv: i64| (hv as f64 * 1.05) as i64;
    type St = (i64, i64, i64);
    let ss: St = (sx, sy, start_d);
    let gs: St = (gx, gy, goal_d);
    let mut best: FxMap<St, i64> = FxMap::default();
    best.insert(ss, 0);
    let mut parent: FxMap<St, (St, Option<i64>)> = FxMap::default();
    let h0 = h(sx, sy, start_d);
    let mut heap = BinaryHeap::new();
    heap.push(Reverse((fw(h0), h0, 0i64, ss)));
    let mut expanded = 0u64;
    let mut broke = false;
    while expanded < budget {
        let Some(Reverse((_, _, g, cur))) = heap.pop() else { break };
        if g > *best.get(&cur).unwrap_or(&(1 << 30)) {
            continue;
        }
        if cur == gs {
            broke = true;
            break;
        }
        expanded += 1;
        let (cx, cy, d) = cur;
        let (dx, dy) = dirv(d);
        let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
        let nxt = (nx, ny, d);
        let ng = g + 2;
        if ng < *best.get(&nxt).unwrap_or(&(1 << 30)) && ((nx, ny) == (gx, gy) || rail_clear(nx, ny)) {
            best.insert(nxt, ng);
            parent.insert(nxt, (cur, None));
            let hv = h(nx, ny, d);
            heap.push(Reverse((ng + fw(hv), hv, ng, nxt)));
        }
        if cur != ss {
            for d2 in left_right(d) {
                let ((edx, edy), _) = turn_90(d, d2).unwrap();
                let tn = (cx + edx, cy + edy, d2);
                let tng = g + TURN_COST;
                if tng < *best.get(&tn).unwrap_or(&(1 << 30)) && turn_clear(cx, cy, d, d2) {
                    best.insert(tn, tng);
                    parent.insert(tn, (cur, Some(d2)));
                    let hv = h(tn.0, tn.1, d2);
                    heap.push(Reverse((tng + fw(hv), hv, tng, tn)));
                }
            }
        }
    }
    if !broke && !parent.contains_key(&gs) && ss != gs {
        return Err(rail_err(format!("铁轨从 ({}, {})(d={}) 找不到到 ({}, {})(d={}) 的路径（已展开 {} 状态）", sx, sy, start_d, gx, gy, goal_d, expanded)));
    }
    let mut chain = Vec::new();
    let mut cur = gs;
    while cur != ss {
        let (p, act) = parent[&cur];
        chain.push((p, act));
        cur = p;
    }
    chain.reverse();
    let mut rails = Vec::new();
    let mut centers = vec![(sx, sy)];
    let mut turns = 0;
    let n = chain.len();
    for (idx, ((cx, cy, d), act)) in chain.into_iter().enumerate() {
        let last = idx == n - 1;
        match act {
            None => {
                let (dx, dy) = dirv(d);
                let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
                if !last {
                    rails.push(rail_entity(STRAIGHT_RAIL, nx, ny, d, "rail"));
                }
                centers.push((nx, ny));
            }
            Some(d2) => {
                turns += 1;
                let (mut ents, e) = build_turn(cx, cy, d, d2, "rail", false);
                if last {
                    ents.pop();
                }
                rails.extend(ents);
                centers.push(e);
            }
        }
    }
    let lt = path_len(&centers);
    Ok(RailPath { rails, centers, length_tiles: lt, turns, ..Default::default() })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Act {
    S0,
    T0(i64),
    RU,
    RD,
    S1,
    S1P,
    S1F,
    T1(i64),
}

fn route_elevated(
    start: (i64, i64),
    start_d: i64,
    goal: (i64, i64),
    goal_d: i64,
    tile_terrain: &dyn Fn(Tile) -> TileTerrain,
    bx: (i64, i64, i64, i64),
    budget: u64,
    foundation_ok: Option<&dyn Fn(Tile) -> bool>,
) -> Result<RailPath> {
    let (sx, sy) = start;
    let (gx, gy) = goal;
    let (x0, y0, x1, y1) = bx;
    let tc = std::cell::RefCell::new(FxMap::<Tile, TileTerrain>::default());
    let fc = std::cell::RefCell::new(FxMap::<Tile, bool>::default());
    let terr = |t: Tile| -> TileTerrain {
        if let Some(v) = tc.borrow().get(&t) {
            return *v;
        }
        let v = if !(x0 <= t.0 && t.0 < x1 && y0 <= t.1 && t.1 < y1) { TileTerrain::Forbidden } else { tile_terrain(t) };
        tc.borrow_mut().insert(t, v);
        v
    };
    let can_found = |t: Tile| -> bool {
        let Some(f) = foundation_ok else { return false };
        if let Some(v) = fc.borrow().get(&t) {
            return *v;
        }
        let v = f(t);
        fc.borrow_mut().insert(t, v);
        v
    };
    let is_goal_rail = |t: Tile| (t.0 == gx - 1 || t.0 == gx) && (t.1 == gy - 1 || t.1 == gy);
    let quad = |cx: i64, cy: i64| [(cx - 1, cy - 1), (cx, cy - 1), (cx - 1, cy), (cx, cy)];
    let ground_rail_ok = |cx: i64, cy: i64| quad(cx, cy).iter().all(|t| is_goal_rail(*t) || terr(*t) == TileTerrain::Ground);
    let elev_rail_ok = |cx: i64, cy: i64| quad(cx, cy).iter().all(|t| terr(*t) != TileTerrain::Forbidden);
    let turn_ok = |cx: i64, cy: i64, di: i64, dout: i64, elev: i64| {
        for t in turn_footprint(cx, cy, di, dout) {
            if elev == 0 && is_goal_rail(t) {
                continue;
            }
            let tv = terr(t);
            if elev == 0 && tv != TileTerrain::Ground {
                return false;
            }
            if elev == 1 && tv == TileTerrain::Forbidden {
                return false;
            }
        }
        true
    };
    let skc = std::cell::RefCell::new(FxMap::<(i64, i64), i64>::default());
    let support_kind = |cx: i64, cy: i64| -> i64 {
        if let Some(v) = skc.borrow().get(&(cx, cy)) {
            return *v;
        }
        let mut need = false;
        let mut res = 1;
        for t in support_footprint(cx, cy) {
            let tv = terr(t);
            if tv == TileTerrain::Forbidden {
                res = 0;
                break;
            }
            if tv == TileTerrain::SpanOnly {
                if !can_found(t) {
                    res = 0;
                    break;
                }
                need = true;
            }
        }
        if res != 0 && need {
            res = 2;
        }
        skc.borrow_mut().insert((cx, cy), res);
        res
    };
    let ramp_ok = |cx: i64, cy: i64, d: i64, up: bool| {
        let (body, exit) = ramp_footprint(cx, cy, d, up);
        if body.iter().any(|t| terr(*t) != TileTerrain::Ground) {
            return false;
        }
        if up {
            exit.iter().all(|t| terr(*t) != TileTerrain::Forbidden)
        } else {
            exit.iter().all(|t| is_goal_rail(*t) || terr(*t) == TileTerrain::Ground)
        }
    };
    let h = |cx: i64, cy: i64, d: i64, elev: i64| ((cx - gx).abs() + (cy - gy).abs()) * 10 + if d != goal_d { 80 } else { 0 } + if elev == 1 { 180 } else { 0 };
    let fw = |hv: i64| (hv as f64 * ELEV_H_WEIGHT) as i64;
    type St = (i64, i64, i64, i64, i64);
    let ss: St = (sx, sy, start_d, 0, 0);
    let gs: St = (gx, gy, goal_d, 0, 0);
    let mut best: FxMap<St, i64> = FxMap::default();
    best.insert(ss, 0);
    let mut pareto: FxMap<(i64, i64, i64), Vec<(i64, i64)>> = FxMap::default();
    let mut parent: FxMap<St, (St, Act)> = FxMap::default();
    let h0 = h(sx, sy, start_d, 0);
    let mut heap = BinaryHeap::new();
    heap.push(Reverse((fw(h0), h0, 0i64, ss)));
    let mut expanded = 0u64;
    let mut broke = false;
    macro_rules! push {
        ($nxt:expr, $ng:expr, $cur:expr, $act:expr) => {{
            let nxt: St = $nxt;
            let ng: i64 = $ng;
            let mut ok = ng < *best.get(&nxt).unwrap_or(&(1 << 30));
            if ok && nxt.3 == 1 {
                let key = (nxt.0, nxt.1, nxt.2);
                match pareto.get_mut(&key) {
                    Some(front) => {
                        if front.iter().any(|(g0, s0)| *g0 <= ng && *s0 <= nxt.4) {
                            ok = false;
                        } else {
                            front.retain(|(g0, s0)| !(ng <= *g0 && nxt.4 <= *s0));
                            front.push((ng, nxt.4));
                        }
                    }
                    None => {
                        pareto.insert(key, vec![(ng, nxt.4)]);
                    }
                }
            }
            if ok {
                best.insert(nxt, ng);
                parent.insert(nxt, ($cur, $act));
                let hv = h(nxt.0, nxt.1, nxt.2, nxt.3);
                heap.push(Reverse((ng + fw(hv), hv, ng, nxt)));
            }
        }};
    }
    while expanded < budget {
        let Some(Reverse((_, _, g, cur))) = heap.pop() else { break };
        if g > *best.get(&cur).unwrap_or(&(1 << 30)) {
            continue;
        }
        if cur == gs {
            broke = true;
            break;
        }
        expanded += 1;
        let (cx, cy, d, elev, since) = cur;
        let (dx, dy) = dirv(d);
        if elev == 0 {
            let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
            if (nx, ny) == (gx, gy) || ground_rail_ok(nx, ny) {
                push!((nx, ny, d, 0, 0), g + GROUND_STEP_C, cur, Act::S0);
            }
            if cur != ss {
                for d2 in left_right(d) {
                    let ((edx, edy), _) = turn_90(d, d2).unwrap();
                    if turn_ok(cx, cy, d, d2, 0) {
                        push!((cx + edx, cy + edy, d2, 0, 0), g + GROUND_TURN_C, cur, Act::T0(d2));
                    }
                }
                if ramp_ok(cx, cy, d, true) {
                    push!((cx + RAMP_DELTA * dx, cy + RAMP_DELTA * dy, d, 1, 0), g + RAMP_C, cur, Act::RU);
                }
            }
        } else {
            let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
            let ns = since + 2;
            if elev_rail_ok(nx, ny) {
                if ns <= SUPPORT_MAX_SPAN {
                    push!((nx, ny, d, 1, ns), g + ELEV_STEP_C, cur, Act::S1);
                }
                if ns <= SUPPORT_MAX_SPAN && since >= 2 {
                    let sk = support_kind(nx, ny);
                    if sk > 0 {
                        let ahead = support_kind(nx + 2 * dx, ny + 2 * dy);
                        let near_limit = ns >= SUPPORT_MAX_SPAN - 4;
                        let at_bank = (sk == 1 && ahead != 1) || (sk == 2 && ahead == 0);
                        let prep = since >= SUPPORT_MIN_STEP;
                        if near_limit || at_bank || prep {
                            let sc = if sk == 1 { SUPPORT_C } else { FOUNDATION_SUPPORT_C };
                            push!((nx, ny, d, 1, 0), g + ELEV_STEP_C + sc, cur, if sk == 1 { Act::S1P } else { Act::S1F });
                        }
                    }
                }
            }
            if since + TURN_ARC_SPAN <= SUPPORT_MAX_SPAN {
                for d2 in left_right(d) {
                    let ((edx, edy), _) = turn_90(d, d2).unwrap();
                    if turn_ok(cx, cy, d, d2, 1) {
                        push!((cx + edx, cy + edy, d2, 1, since + TURN_ARC_SPAN), g + ELEV_TURN_C, cur, Act::T1(d2));
                    }
                }
            }
            if since <= SUPPORT_MAX_SPAN && ramp_ok(cx, cy, d, false) {
                push!((cx + RAMP_DELTA * dx, cy + RAMP_DELTA * dy, d, 0, 0), g + RAMP_C, cur, Act::RD);
            }
        }
    }
    if !broke && !parent.contains_key(&gs) && ss != gs {
        return Err(rail_err(format!("高架/地面铁轨从 ({}, {})(d={}) 找不到到 ({}, {})(d={}) 的路径（已展开 {} 状态）", sx, sy, start_d, gx, gy, goal_d, expanded)));
    }
    let mut chain = Vec::new();
    let mut cur = gs;
    while cur != ss {
        let (p, a) = parent[&cur];
        chain.push((p, a));
        cur = p;
    }
    chain.reverse();
    let (mut ground, mut ramps, mut supports, mut elevated) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut found: BTreeSet<Tile> = BTreeSet::new();
    let mut centers = vec![(sx, sy)];
    let mut turns = 0;
    let n = chain.len();
    for (idx, ((cx, cy, d, _, _), act)) in chain.into_iter().enumerate() {
        let last = idx == n - 1;
        let (dx, dy) = dirv(d);
        match act {
            Act::S0 => {
                let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
                if !last {
                    ground.push(rail_entity(STRAIGHT_RAIL, nx, ny, d, "rail"));
                }
                centers.push((nx, ny));
            }
            Act::T0(d2) => {
                turns += 1;
                let (mut ents, e) = build_turn(cx, cy, d, d2, "rail", false);
                if last {
                    ents.pop();
                }
                ground.extend(ents);
                centers.push(e);
            }
            Act::RU => {
                let (r, (ex, ey)) = build_ramp(cx, cy, d, true, "rail");
                ramps.push(r);
                elevated.push(rail_entity(ELEVATED_STRAIGHT, ex, ey, d, "rail"));
                centers.push((ex, ey));
            }
            Act::RD => {
                let (r, (ex, ey)) = build_ramp(cx, cy, d, false, "rail");
                ramps.push(r);
                if !last {
                    ground.push(rail_entity(STRAIGHT_RAIL, ex, ey, d, "rail"));
                }
                centers.push((ex, ey));
            }
            Act::S1 | Act::S1P | Act::S1F => {
                let (nx, ny) = (cx + 2 * dx, cy + 2 * dy);
                elevated.push(rail_entity(ELEVATED_STRAIGHT, nx, ny, d, "rail"));
                if act != Act::S1 {
                    supports.push(build_support(nx, ny, d, "rail"));
                    if act == Act::S1F {
                        for t in support_footprint(nx, ny) {
                            if terr(t) == TileTerrain::SpanOnly {
                                found.insert(t);
                            }
                        }
                    }
                }
                centers.push((nx, ny));
            }
            Act::T1(d2) => {
                turns += 1;
                let (ents, e) = build_turn(cx, cy, d, d2, "rail", true);
                elevated.extend(ents);
                centers.push(e);
            }
        }
    }
    let (ne, nr, ns) = (elevated.len() as i64, ramps.len() as i64, supports.len() as i64);
    let mut rails = ground;
    rails.extend(ramps);
    rails.extend(supports);
    rails.extend(elevated);
    let lt = path_len(&centers);
    Ok(RailPath { rails, centers, length_tiles: lt, turns, elevated_pieces: ne, ramps: nr, supports: ns, foundation_tiles: found.into_iter().collect() })
}

pub fn route_rail(
    start: (i64, i64),
    start_d: i64,
    goal: (i64, i64),
    goal_d: i64,
    is_blocked: &dyn Fn(Tile) -> bool,
    bx: (i64, i64, i64, i64),
    budget: u64,
    allow_elevated: bool,
    tile_terrain: Option<&dyn Fn(Tile) -> TileTerrain>,
    foundation_ok: Option<&dyn Fn(Tile) -> bool>,
) -> Result<RailPath> {
    let (sx, sy) = start;
    let (gx, gy) = goal;
    if sx.rem_euclid(2) == 0 || sy.rem_euclid(2) == 0 || gx.rem_euclid(2) == 0 || gy.rem_euclid(2) == 0 {
        return Err(rail_err(format!("铁轨起终点中心必须为奇数坐标：start=({}, {}), goal=({}, {})", sx, sy, gx, gy)));
    }
    if !allow_elevated {
        return route_ground(start, start_d, goal, goal_d, is_blocked, bx, budget);
    }
    let default_t = |t: Tile| if is_blocked(t) { TileTerrain::SpanOnly } else { TileTerrain::Ground };
    match tile_terrain {
        Some(tt) => route_elevated(start, start_d, goal, goal_d, tt, bx, budget, foundation_ok),
        None => route_elevated(start, start_d, goal, goal_d, &default_t, bx, budget, foundation_ok),
    }
}

fn dist(a: (i64, i64), b: (i64, i64)) -> f64 {
    (((a.0 - b.0).pow(2) + (a.1 - b.1).pow(2)) as f64).sqrt()
}

/// 沿铁轨路径外侧布一串电线杆连通两端车站，返回 (电杆列表, 是否完全连通)。
pub fn poles_along_rail_checked(
    centers: &[(i64, i64)],
    start_poles: &[Tile],
    end_poles: &[Tile],
    pole: &str,
    data: &GameData,
    is_blocked: &dyn Fn(Tile) -> bool,
) -> Result<(Vec<Entity>, bool)> {
    let ps = data.poles.get(pole).ok_or_else(|| Error::Key(pole.into()))?;
    let wire = ps.wire_distance;
    let (pw, ph) = ps.size;
    let step = 2f64.max(wire - 1.2);
    let reach = wire - 0.5;
    if start_poles.is_empty() || end_poles.is_empty() {
        return Ok((vec![], false));
    }
    let mut pts: Vec<Tile> = Vec::new();
    for w in centers.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = (b.0 - a.0).abs().max((b.1 - a.1).abs());
        let n = 1.max(d / 2);
        for i in 0..=n {
            pts.push((
                py_round0(a.0 as f64 + (b.0 - a.0) as f64 * i as f64 / n as f64),
                py_round0(a.1 as f64 + (b.1 - a.1) as f64 * i as f64 / n as f64),
            ));
        }
    }
    // centers 不足两点时退化为首个中心点/直接判不通。
    let Some(p0) = pts.first().copied().or(centers.first().copied()) else {
        return Ok((vec![], false));
    };
    let mut cur = *start_poles.iter().min_by(|a, b| dist(**a, p0).partial_cmp(&dist(**b, p0)).unwrap()).unwrap();
    let mk = |placed: &[Tile]| -> Result<Vec<Entity>> { placed.iter().map(|(x, y)| make(data, pole, *x, *y, N).map(|e| e.role("power"))).collect() };
    if end_poles.iter().any(|ep| dist(cur, *ep) <= reach) {
        return Ok((vec![], true));
    }
    let pole_clear = |t: Tile| !(0..pw).any(|dx| (0..ph).any(|dy| is_blocked((t.0 + dx, t.1 + dy))));
    let best_spot = |near: Tile, prev: Tile| -> Option<Tile> {
        let mut cands: Vec<(f64, Tile)> = Vec::new();
        for r in [2i64, 3, 4, 5, 6] {
            for dx in -r..=r {
                for dy in [-r, r] {
                    let t = (near.0 + dx, near.1 + dy);
                    if dist(prev, t) <= reach && pole_clear(t) {
                        cands.push(((dist(prev, t) - step).abs(), t));
                    }
                }
            }
            for dy in (-r + 1)..r {
                for dx2 in [-r, r] {
                    let t = (near.0 + dx2, near.1 + dy);
                    if dist(prev, t) <= reach && pole_clear(t) {
                        cands.push(((dist(prev, t) - step).abs(), t));
                    }
                }
            }
        }
        cands.sort_by(|a, b| a.partial_cmp(b).unwrap());
        cands.first().map(|c| c.1)
    };
    let mut placed: Vec<Tile> = Vec::new();
    for pt in &pts {
        if end_poles.iter().any(|ep| dist(cur, *ep) <= reach) {
            return Ok((mk(&placed)?, true));
        }
        if dist(cur, *pt) < step - 1.5 {
            continue;
        }
        if let Some(s) = best_spot(*pt, cur) {
            if s != cur {
                placed.push(s);
                cur = s;
            }
        }
    }
    let target = *end_poles.iter().min_by(|a, b| dist(cur, **a).partial_cmp(&dist(cur, **b)).unwrap()).unwrap();
    for _ in 0..20 {
        if dist(cur, target) <= reach {
            break;
        }
        let (dx, dy) = ((target.0 - cur.0) as f64, (target.1 - cur.1) as f64);
        let d = dx.hypot(dy);
        let nx = py_round0(cur.0 as f64 + dx / d * step.min(d));
        let ny = py_round0(cur.1 as f64 + dy / d * step.min(d));
        match best_spot((nx, ny), cur) {
            Some(s) if dist(s, target) < dist(cur, target) - 0.5 => {
                placed.push(s);
                cur = s;
            }
            _ => break,
        }
    }
    let connected = end_poles.iter().any(|ep| dist(cur, *ep) <= reach);
    Ok((mk(&placed)?, connected))
}

pub fn poles_along_rail(centers: &[(i64, i64)], start_poles: &[Tile], end_poles: &[Tile], pole: &str, data: &GameData, is_blocked: &dyn Fn(Tile) -> bool) -> Result<Vec<Entity>> {
    Ok(poles_along_rail_checked(centers, start_poles, end_poles, pole, data, is_blocked)?.0)
}

/// 沿地面直轨段成对放置双向轨道信号灯。
pub fn place_track_signals(rpath: &RailPath, data: &GameData, blocked: &HashSet<Tile>, spacing: i64) -> Result<Vec<Entity>> {
    if rpath.rails.is_empty() {
        return Ok(vec![]);
    }
    let straight: Vec<&Entity> = rpath.rails.iter().filter(|e| e.name == STRAIGHT_RAIL).collect();
    if straight.len() < 3 {
        return Ok(vec![]);
    }
    let smap: std::collections::HashMap<(i64, i64), &Entity> = straight.iter().map(|e| ((e.x + 1, e.y + 1), *e)).collect();
    let mut used: HashSet<Tile> = blocked.clone();
    for e in &rpath.rails {
        used.extend(e.tiles());
    }
    let (sx, sy) = rpath.centers.first().copied().unwrap_or((straight[0].x + 1, straight[0].y + 1));
    let (gx, gy) = rpath.centers.last().copied().unwrap_or((straight.last().unwrap().x + 1, straight.last().unwrap().y + 1));
    let step = 4.max(spacing);
    let end_clear = 6;
    let mut out = Vec::new();
    let mut prev = (sx, sy);
    let mut acc = 0;
    for e in straight {
        let (cx, cy) = (e.x + 1, e.y + 1);
        acc += (cx - prev.0).abs() + (cy - prev.1).abs();
        prev = (cx, cy);
        if acc < step {
            continue;
        }
        if (cx - sx).abs() + (cy - sy).abs() < end_clear || (cx - gx).abs() + (cy - gy).abs() < end_clear {
            continue;
        }
        let ((t1, d1), (t2, d2)) = if e.d == E || e.d == W {
            let (a, b) = (smap.get(&(cx - 2, cy)), smap.get(&(cx + 2, cy)));
            match (a, b) {
                (Some(a), Some(b)) if (a.d == E || a.d == W) && (b.d == E || b.d == W) => (((cx, cy + 1), E), ((cx, cy - 2), W)),
                _ => continue,
            }
        } else {
            let (a, b) = (smap.get(&(cx, cy - 2)), smap.get(&(cx, cy + 2)));
            match (a, b) {
                (Some(a), Some(b)) if (a.d == N || a.d == S) && (b.d == N || b.d == S) => (((cx + 1, cy), N), ((cx - 2, cy), S)),
                _ => continue,
            }
        };
        if used.contains(&t1) || used.contains(&t2) {
            continue;
        }
        out.push(make(data, RAIL_SIGNAL, t1.0, t1.1, d1)?.role("signal"));
        out.push(make(data, RAIL_SIGNAL, t2.0, t2.1, d2)?.role("signal"));
        used.insert(t1);
        used.insert(t2);
        acc = 0;
    }
    Ok(out)
}
