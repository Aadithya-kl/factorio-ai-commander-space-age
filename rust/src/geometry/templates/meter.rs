//! 出口限速器（令牌桶）与定额放行。

use super::base::{add, is_belt, is_ug, make, underground_pairs, Entity, Layout, MeterCfg, QuotaCfg, Tile, N};
use crate::core::utils::Result;
use crate::rules::gamedata::GameData;
use std::collections::{HashMap, HashSet};

pub const DECIDER: &str = "decider-combinator";
pub const ARITH: &str = "arithmetic-combinator";
pub const CONST: &str = "constant-combinator";
pub const COMBINATORS: [&str; 3] = [DECIDER, ARITH, CONST];
pub const SIGNAL: &str = "signal-T";
pub const WIRE: f64 = 9.0;
pub const S_COST: i64 = 600_000;
pub const CAP_ITEMS: i64 = 5;
pub const LANE_TILE_ITEMS: i64 = 8;

pub fn meter_inc(rate: f64) -> i64 {
    1.max(crate::core::utils::py_round0(rate * S_COST as f64 / 60.0))
}

pub fn meter_rate(inc: i64) -> f64 {
    inc as f64 * 60.0 / S_COST as f64
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn ebox(e: &Entity) -> (i64, i64, i64, i64) {
    (e.x, e.y, e.x + e.w, e.y + e.h)
}

fn covers(p: &Entity, b: (i64, i64, i64, i64), data: &GameData) -> bool {
    let sd = data.poles.get(&p.name).map(|x| x.supply_distance).unwrap_or(2.5);
    let (cx, cy) = p.center();
    (b.0 as f64) < cx + sd && (b.2 as f64) > cx - sd && (b.1 as f64) < cy + sd && (b.3 as f64) > cy - sd
}

fn wire_of(data: &GameData, name: &str) -> f64 {
    data.poles.get(name).map(|p| p.wire_distance).unwrap_or(7.5)
}

/// 在 box 里的空格摆一套限速器，受控传送带在 belt 格。返回 [判断, 算术, 常量(, 补的电线杆)]。
pub fn place_meter(
    data: &GameData,
    occ: &HashSet<Tile>,
    poles: &[Entity],
    belt: Tile,
    item: &str,
    rate: f64,
    bx: (i64, i64, i64, i64),
    pole: &str,
) -> Result<Option<Vec<Entity>>> {
    let (x0, y0, x1, y1) = bx;
    let free = |t: Tile| x0 <= t.0 && t.0 < x1 && y0 <= t.1 && t.1 < y1 && !occ.contains(&t);
    let bc = (belt.0 as f64 + 0.5, belt.1 as f64 + 0.5);
    let mut cands: Vec<Tile> = Vec::new();
    for x in x0..x1 {
        for y in y0..(y1 - 1) {
            if free((x, y)) && free((x, y + 1)) {
                cands.push((x, y));
            }
        }
    }
    let key = |t: &Tile| (dist(bc, (t.0 as f64 + 0.5, t.1 as f64 + 1.0)), *t);
    cands.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap());
    let spec_wire = wire_of(data, pole);
    for (dx, dy) in cands {
        if dist(bc, (dx as f64 + 0.5, dy as f64 + 1.0)) > WIRE {
            break;
        }
        let used: HashSet<Tile> = [(dx, dy), (dx, dy + 1)].into_iter().collect();
        for (ax, ay) in [(dx + 1, dy), (dx - 1, dy), (dx, dy + 2), (dx, dy - 2)] {
            let at = [(ax, ay), (ax, ay + 1)];
            if at.iter().any(|t| !free(*t) || used.contains(t)) {
                continue;
            }
            let mut u2 = used.clone();
            u2.extend(at);
            let acen = (ax as f64 + 0.5, ay as f64 + 1.0);
            let mut cs: Vec<Tile> = Vec::new();
            for x in (dx.min(ax) - 1)..(dx.max(ax) + 2) {
                for y in (dy.min(ay) - 1)..(dy.max(ay) + 3) {
                    if free((x, y)) && !u2.contains(&(x, y)) {
                        cs.push((x, y));
                    }
                }
            }
            if cs.is_empty() {
                continue;
            }
            let k2 = |t: &Tile| (dist((t.0 as f64 + 0.5, t.1 as f64 + 0.5), acen), *t);
            cs.sort_by(|a, b| k2(a).partial_cmp(&k2(b)).unwrap());
            let c = cs[0];
            let d_ent = make(data, DECIDER, dx, dy, N)?.role("meter");
            let a_ent = make(data, ARITH, ax, ay, N)?.role("meter");
            let c_ent = make(data, CONST, c.0, c.1, N)?.role("meter");
            let need: Vec<(i64, i64, i64, i64)> =
                [&d_ent, &a_ent].iter().map(|e| ebox(e)).filter(|b| !poles.iter().any(|p| covers(p, *b, data))).collect();
            let mut extra: Vec<Entity> = Vec::new();
            if !need.is_empty() {
                let mut taken = u2.clone();
                taken.insert(c);
                let mut pc: Vec<Tile> = Vec::new();
                for x in x0..x1 {
                    for y in y0..y1 {
                        if free((x, y)) && !taken.contains(&(x, y)) {
                            pc.push((x, y));
                        }
                    }
                }
                let k3 = |t: &Tile| (dist((t.0 as f64 + 0.5, t.1 as f64 + 0.5), (dx as f64 + 0.5, dy as f64 + 1.0)), *t);
                pc.sort_by(|a, b| k3(a).partial_cmp(&k3(b)).unwrap());
                for t in pc {
                    let p = make(data, pole, t.0, t.1, N)?.role("meter");
                    if !need.iter().all(|b| covers(&p, *b, data)) {
                        continue;
                    }
                    let pcen = p.center();
                    if poles.iter().any(|q| dist(pcen, q.center()) <= spec_wire.min(wire_of(data, &q.name)) + 1e-9) {
                        extra = vec![p];
                        break;
                    }
                }
                if extra.is_empty() {
                    continue;
                }
            }
            let cfg = MeterCfg { item: item.into(), inc: meter_inc(rate), s: S_COST, cap: CAP_ITEMS * S_COST, belt: bc, const_: c_ent.center(), mul: a_ent.center() };
            let mut d2 = d_ent;
            d2.meter = Some(cfg);
            let mut out = vec![d2, a_ent, c_ent];
            out.extend(extra);
            return Ok(Some(out));
        }
    }
    Ok(None)
}

fn pole_for(
    data: &GameData,
    free: &dyn Fn(Tile) -> bool,
    bx: (i64, i64, i64, i64),
    taken: &HashSet<Tile>,
    need: &[(i64, i64, i64, i64)],
    near: (f64, f64),
    poles: &[Entity],
    pole: &str,
) -> Result<Option<Vec<Entity>>> {
    let need: Vec<_> = need.iter().copied().filter(|b| !poles.iter().any(|p| covers(p, *b, data))).collect();
    if need.is_empty() {
        return Ok(Some(vec![]));
    }
    let spec_wire = wire_of(data, pole);
    let (x0, y0, x1, y1) = bx;
    let mut pc: Vec<Tile> = Vec::new();
    for x in x0..x1 {
        for y in y0..y1 {
            if free((x, y)) && !taken.contains(&(x, y)) {
                pc.push((x, y));
            }
        }
    }
    let k = |t: &Tile| (dist((t.0 as f64 + 0.5, t.1 as f64 + 0.5), near), *t);
    pc.sort_by(|a, b| k(a).partial_cmp(&k(b)).unwrap());
    for t in pc {
        let p = make(data, pole, t.0, t.1, N)?.role("meter");
        if !need.iter().all(|b| covers(&p, *b, data)) {
            continue;
        }
        let pcen = p.center();
        if poles.iter().any(|q| dist(pcen, q.center()) <= spec_wire.min(wire_of(data, &q.name)) + 1e-9) {
            return Ok(Some(vec![p]));
        }
    }
    Ok(None)
}

fn tree(nodes: &[(f64, f64)], root: usize) -> Option<Vec<(usize, usize)>> {
    let mut seen: HashSet<usize> = [root].into_iter().collect();
    let mut edges = Vec::new();
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(a) = queue.pop_front() {
        let mut near: Vec<usize> = (0..nodes.len()).filter(|b| !seen.contains(b) && dist(nodes[a], nodes[*b]) <= WIRE).collect();
        near.sort_by(|x, y| dist(nodes[a], nodes[*x]).partial_cmp(&dist(nodes[a], nodes[*y])).unwrap());
        for b in near {
            if seen.contains(&b) {
                continue;
            }
            seen.insert(b);
            edges.push((a, b));
            queue.push_back(b);
        }
    }
    if seen.len() == nodes.len() {
        Some(edges)
    } else {
        None
    }
}

/// 在 box 里摆定额放行的判断组合器（1x2）和常量组合器。返回 [判断(挂 QuotaCfg), 常量(, 补的电线杆)]。
pub fn place_quota(
    data: &GameData,
    occ: &HashSet<Tile>,
    poles: &[Entity],
    gates: &[Entity],
    reads: &[Entity],
    item: &str,
    grant: i64,
    bx: (i64, i64, i64, i64),
    pole: &str,
) -> Result<Option<Vec<Entity>>> {
    if gates.is_empty() || reads.is_empty() {
        return Ok(None);
    }
    let (x0, y0, x1, y1) = bx;
    let free = |t: Tile| x0 <= t.0 && t.0 < x1 && y0 <= t.1 && t.1 < y1 && !occ.contains(&t);
    let gc: Vec<(f64, f64)> = gates.iter().map(|g| g.center()).collect();
    let rc: Vec<(f64, f64)> = reads.iter().map(|r| r.center()).collect();
    let mut cands: Vec<Tile> = Vec::new();
    for x in x0..x1 {
        for y in y0..(y1 - 1) {
            if free((x, y)) && free((x, y + 1)) {
                cands.push((x, y));
            }
        }
    }
    let k = |t: &Tile| (rc.iter().map(|r| dist((t.0 as f64 + 0.5, t.1 as f64 + 1.0), *r)).fold(f64::INFINITY, f64::min), *t);
    cands.sort_by(|a, b| k(a).partial_cmp(&k(b)).unwrap());
    for (dx, dy) in cands {
        let dcen = (dx as f64 + 0.5, dy as f64 + 1.0);
        if gc.iter().map(|g| dist(dcen, *g)).fold(f64::INFINITY, f64::min) > WIRE {
            continue;
        }
        let used: HashSet<Tile> = [(dx, dy), (dx, dy + 1)].into_iter().collect();
        let mut cs: Vec<Tile> = Vec::new();
        for x in (dx - 2)..(dx + 3) {
            for y in (dy - 2)..(dy + 4) {
                if free((x, y)) && !used.contains(&(x, y)) {
                    cs.push((x, y));
                }
            }
        }
        let k2 = |t: &Tile| (dist((t.0 as f64 + 0.5, t.1 as f64 + 0.5), dcen), *t);
        cs.sort_by(|a, b| k2(a).partial_cmp(&k2(b)).unwrap());
        let Some(&c) = cs.first() else { continue };
        let ccen = (c.0 as f64 + 0.5, c.1 as f64 + 0.5);
        let mut nodes = vec![dcen, ccen];
        nodes.extend(gc.iter().copied());
        let Some(edges) = tree(&nodes, 0) else { continue };
        let d_ent = make(data, DECIDER, dx, dy, N)?.role("meter");
        let c_ent = make(data, CONST, c.0, c.1, N)?.role("meter");
        let mut taken = used.clone();
        taken.insert(c);
        let Some(extra) = pole_for(data, &free, bx, &taken, &[ebox(&d_ent)], dcen, poles, pole)? else { continue };
        let cfg = QuotaCfg {
            item: item.into(),
            grant: grant.max(0),
            const_: ccen,
            gates: gc.clone(),
            reads: rc.clone(),
            wires: edges.iter().map(|(a, b)| (nodes[*a], nodes[*b])).collect(),
        };
        let mut d2 = d_ent;
        d2.quota = Some(cfg);
        let mut out = vec![d2, c_ent];
        out.extend(extra);
        return Ok(Some(out));
    }
    Ok(None)
}

/// 模块里送 item 的输入带在最后一个取料格之后还有几格 × 每格件数。
pub fn belt_trap(lay: &Layout, item: &str, data: &GameData) -> i64 {
    let mut at: HashMap<Tile, usize> = HashMap::new();
    for (i, e) in lay.entities.iter().enumerate() {
        for t in e.tiles() {
            at.insert(t, i);
        }
    }
    let (pairs, _) = underground_pairs(lay, data);
    let mut picks: HashSet<Tile> = HashSet::new();
    for e in &lay.entities {
        if let Some(ins) = data.inserter_of(&e.name) {
            picks.insert(add(e.tile(), e.d, ins.reach));
        }
    }
    let mut worst = 0i64;
    for p in &lay.ports {
        if p.kind != "in" || p.items != [item.to_string()] {
            continue;
        }
        let mut seq: Vec<Tile> = Vec::new();
        let mut t: Option<Tile> = Some(p.tile());
        let mut seen: HashSet<Tile> = HashSet::new();
        while let Some(tt) = t {
            if seen.contains(&tt) {
                break;
            }
            let Some(&ei) = at.get(&tt) else { break };
            let e = &lay.entities[ei];
            if !is_belt(&e.name) && !is_ug(&e.name) {
                break;
            }
            seen.insert(tt);
            seq.push(tt);
            if is_ug(&e.name) && e.is_ug_input() {
                t = pairs.get(&ei).map(|j| lay.entities[*j].tile());
                continue;
            }
            let nxt = add(tt, e.d, 1);
            match at.get(&nxt) {
                None => break,
                Some(&ni) => {
                    let ne = &lay.entities[ni];
                    if is_belt(&ne.name) && add(nxt, ne.d, 1) == tt {
                        break;
                    }
                }
            }
            t = Some(nxt);
        }
        if let Some(last) = seq.iter().enumerate().filter(|(_, x)| picks.contains(x)).map(|(i, _)| i).max() {
            worst = worst.max((seq.len() as i64 - 1 - last as i64) * LANE_TILE_ITEMS);
        }
    }
    worst
}
