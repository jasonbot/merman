//! Port of Pele `src/layout/lanes.ts`: layout for swimlanes. Every top-level
//! group is a lane: a band that runs the length of the diagram along the
//! flow. Ranks are shared by all lanes, and each node stays inside its own
//! lane.

// Indexed loops mirror the TS typed-array code.
#![allow(clippy::needless_range_loop)]

use std::collections::HashSet;

use crate::compound::{CEdge, CNode, CompoundResult, Dir};
use crate::layered::{
    LEdge, LNode, LayeredOptions, js_max, js_min, js_round, ledge, lnode, orient, rank,
};

/// The default room a lane keeps around its items.
pub const LANE_PAD: f64 = 24.0;

const LANE_HEAD: f64 = 34.0;
const SWEEPS: i32 = 8;
const MAX_DUMMIES: i64 = 20000;
const MAX_HOPS: i32 = 10000;
const ROUTE_BUDGET: f64 = 2000000.0;
// Parallel lines closer than this are drawn as one.
const NEAR: f64 = 4.0;
const ROUNDS: i32 = 3;
const RELAY: f64 = 8.0;
const TURN: f64 = 20.0;
// The room a lane keeps beside a handoff along its margin, and how much of it
// is between the handoff and the lane's items.
const MARGIN: f64 = 20.0;
const LEG: f64 = 14.0;
const CLOSE: f64 = 3.0;

/// JS `Math.sign`: 0 and NaN pass through.
fn js_sign(x: f64) -> f64 {
    if x == 0.0 || x.is_nan() {
        x
    } else {
        x.signum()
    }
}

/// Cross/along to x/y rotation for one placed layout.
#[derive(Clone, Copy)]
struct Orient {
    sideways: bool,
    flipped: bool,
    head: f64,
    length: f64,
}

impl Orient {
    fn flip(&self, a: f64) -> f64 {
        if self.flipped {
            self.head + self.length - a
        } else {
            a
        }
    }
    fn px(&self, c: f64, a: f64) -> f64 {
        if self.sideways { self.flip(a) } else { c }
    }
    fn py(&self, c: f64, a: f64) -> f64 {
        if self.sideways { c } else { self.flip(a) }
    }
    fn axis(&self) -> f64 {
        if self.sideways { 1.0 } else { 0.0 }
    }
}

/// Everything `place` needs from `lane_layout`.
struct PlaceCtx<'a> {
    nodes: &'a mut [CNode],
    edges: &'a mut [CEdge],
    lnodes: &'a [LNode],
    ledges: &'a [LEdge],
    edge_of: &'a [usize],
    real: &'a [usize],
    item_lane: &'a [i32],
    lanes: &'a [usize],
    lane_slot: &'a [i32],
    item_of: &'a [i32],
    lane_pads: &'a [f64],
    lane_count: usize,
    end_pad: f64,
    step: i32,
    sideways: bool,
    flipped: bool,
    opt: &'a LayeredOptions,
}

struct Placed {
    width: f64,
    height: f64,
    routed: Vec<u8>,
    margins: Vec<u8>,
    work: f64,
}

pub fn lane_layout(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    dir: Dir,
    opt: &LayeredOptions,
    lane_pad: f64,
) -> CompoundResult {
    let n = nodes.len();
    if n == 0 {
        return CompoundResult {
            width: 0.0,
            height: 0.0,
        };
    }
    let sideways = dir == Dir::Lr || dir == Dir::Rl;
    let flipped = dir == Dir::Bt || dir == Dir::Rl;

    // Lanes in the order they were written. The graph lists groups
    // last-declared first.
    let mut lanes: Vec<usize> = Vec::new();
    for i in (0..n).rev() {
        if nodes[i].parent < 0 && nodes[i].is_group {
            lanes.push(i);
        }
    }
    let lane_count = lanes.len().max(1);
    let mut lane_slot = vec![-1i32; n];
    for (k, &id) in lanes.iter().enumerate() {
        lane_slot[id] = k as i32;
    }
    let mut has_child = vec![0u8; n];
    for i in 0..n {
        if nodes[i].parent >= 0 {
            has_child[nodes[i].parent as usize] = 1;
        }
    }
    // Room a lane keeps around its items, so that the groups drawn around
    // them stay inside it.
    let mut lane_pads = vec![lane_pad; lane_count];
    let mut end_pad = lane_pad;

    // What gets ranked and placed: nodes, and groups that are empty and so
    // act as nodes.
    let mut item_of = vec![-1i32; n];
    let mut real: Vec<usize> = Vec::new();
    for i in 0..n {
        if lane_slot[i] >= 0 {
            continue;
        }
        if !nodes[i].is_group || has_child[i] == 0 {
            item_of[i] = real.len() as i32;
            real.push(i);
        }
    }

    let mut lnodes: Vec<LNode> = real
        .iter()
        .map(|&i| {
            let c = &nodes[i];
            lnode(
                if sideways { c.h } else { c.w },
                if sideways { c.w } else { c.h },
            )
        })
        .collect();
    let mut ledges: Vec<LEdge> = Vec::new();
    let mut edge_of: Vec<usize> = Vec::new();
    let mut step = 1i32;
    {
        let mut seen = HashSet::new();
        for ei in 0..edges.len() {
            let e = &edges[ei];
            let a = item_of[e.src];
            let b = item_of[e.dst];
            if a < 0 || b < 0 || a == b {
                continue;
            }
            let key = (a.min(b) as i64) * (real.len() as i64) + a.max(b) as i64;
            if e.label_w > 0.0 || seen.contains(&key) {
                step = 2;
            }
            seen.insert(key);
            ledges.push(ledge(
                a as usize,
                b as usize,
                e.minlen,
                if sideways { e.label_h } else { e.label_w },
                if sideways { e.label_w } else { e.label_h },
            ));
            edge_of.push(ei);
        }
    }
    orient(&lnodes, &mut ledges);
    rank(&mut lnodes, &ledges, step);

    let m = ledges.len();
    // The lane of every item, growing the room its lane keeps as nested
    // groups ask for it.
    let mut item_lane: Vec<i32> = Vec::with_capacity(real.len());
    for &i in &real {
        let mut t = i;
        let mut room = lane_pad;
        let mut hops = 0;
        while nodes[t].parent >= 0 && hops < MAX_HOPS {
            t = nodes[t].parent as usize;
            if lane_slot[t] < 0 {
                room += js_max(
                    nodes[t].pad_x,
                    js_max(nodes[t].pad_top, nodes[t].pad_bottom),
                );
            }
            hops += 1;
        }
        let lane = lane_slot[t].max(0) as usize;
        if room > lane_pads[lane] {
            lane_pads[lane] = room;
        }
        if room > end_pad {
            end_pad = room;
        }
        item_lane.push(lane as i32);
    }

    let mut ctx = PlaceCtx {
        nodes,
        edges,
        lnodes: &lnodes,
        ledges: &ledges,
        edge_of: &edge_of,
        real: &real,
        item_lane: &item_lane,
        lanes: &lanes,
        lane_slot: &lane_slot,
        item_of: &item_of,
        lane_pads: &lane_pads,
        lane_count,
        end_pad,
        step,
        sideways,
        flipped,
        opt,
    };

    let mut plain = vec![0u8; m];
    let mut margins = vec![0u8; lane_count];
    let mut placed = place(&mut ctx, &plain, &margins);
    // A handoff that was given a simple route needs no room kept for it
    // through the ranks it passes, so the lanes are laid out again without
    // it. A handoff that then loses its route goes back to the ranked one.
    // Routing is most of the work, so a large graph is laid out once.
    let mut round = 0;
    while round < ROUNDS && placed.work <= ROUTE_BUDGET / RELAY {
        let next: Vec<u8> = if round == 0 {
            placed.routed.clone()
        } else {
            plain
                .iter()
                .zip(placed.routed.iter())
                .map(|(&on, &r)| on & r)
                .collect()
        };
        if next == plain && placed.margins == margins {
            break;
        }
        plain = next;
        margins = std::mem::take(&mut placed.margins);
        placed = place(&mut ctx, &plain, &margins);
        round += 1;
    }
    if plain
        .iter()
        .enumerate()
        .any(|(k, &on)| on != 0 && placed.routed[k] == 0)
    {
        placed = place(&mut ctx, &vec![0u8; m], &vec![0u8; lane_count]);
    }
    CompoundResult {
        width: placed.width,
        height: placed.height,
    }
}

/// Sorts one rank's items by lane, then by neighbour key, and records the
/// resulting positions.
fn settle(row: &mut [i32], lane_a: &[i32], key: &[f64], pos: &mut [f64]) {
    row.sort_by(|&a, &b| {
        let (la, lb) = (lane_a[a as usize], lane_a[b as usize]);
        if la != lb {
            return la.cmp(&lb);
        }
        // JS: `key[a] - key[b] || a - b` — a NaN difference is falsy.
        match key[a as usize].partial_cmp(&key[b as usize]) {
            Some(std::cmp::Ordering::Equal) | None => a.cmp(&b),
            Some(o) => o,
        }
    });
    for k in 0..row.len() {
        pos[row[k] as usize] = k as f64;
    }
}

/// Visits each run of one rank's items that share a lane.
fn each_run(row: &[i32], lane_a: &[i32], mut visit: impl FnMut(usize, usize)) {
    let mut from = 0;
    while from < row.len() {
        let mut to = from;
        while to + 1 < row.len() && lane_a[row[to + 1] as usize] == lane_a[row[from] as usize] {
            to += 1;
        }
        visit(from, to);
        from = to + 1;
    }
}

/// Grows a group's box around a member.
fn grow(bx: &mut [f64], g: usize, c: &CNode) {
    if c.x - c.w / 2.0 < bx[g * 4] {
        bx[g * 4] = c.x - c.w / 2.0;
    }
    if c.y - c.h / 2.0 < bx[g * 4 + 1] {
        bx[g * 4 + 1] = c.y - c.h / 2.0;
    }
    if c.x + c.w / 2.0 > bx[g * 4 + 2] {
        bx[g * 4 + 2] = c.x + c.w / 2.0;
    }
    if c.y + c.h / 2.0 > bx[g * 4 + 3] {
        bx[g * 4 + 3] = c.y + c.h / 2.0;
    }
}

/// The point where the line from one box's center to another's leaves the
/// first box. When the other center is inside the box, the point is on the
/// nearest side instead.
fn border(from: &CNode, to: &CNode) -> (f64, f64) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let hw = js_max(from.w / 2.0, 0.5);
    let hh = js_max(from.h / 2.0, 0.5);
    if dx.abs() < hw && dy.abs() < hh {
        let to_side = hw - dx.abs();
        let to_end = hh - dy.abs();
        if to_side < to_end {
            (from.x + if dx < 0.0 { -hw } else { hw }, to.y)
        } else {
            (to.x, from.y + if dy < 0.0 { -hh } else { hh })
        }
    } else {
        let scale = js_min(
            if dx != 0.0 {
                hw / dx.abs()
            } else {
                f64::INFINITY
            },
            if dy != 0.0 {
                hh / dy.abs()
            } else {
                f64::INFINITY
            },
        );
        (from.x + dx * scale, from.y + dy * scale)
    }
}

/// Read-only routing data, per placed layout and per handoff.
struct RouteCtx<'a> {
    edges: &'a [CEdge],
    labels: &'a [[f64; 2]],
    c: &'a [f64],
    amid: &'a [f64],
    size: &'a [f64],
    depth: &'a [f64],
    real_len: usize,
    orient: Orient,
    breadth_total: f64,
    a: usize,
    b: usize,
    ei: usize,
    ledge_label_w: f64,
    ledge_label_h: f64,
}

#[allow(clippy::too_many_arguments)]
fn overlaps(c0: f64, a0: f64, c1: f64, a1: f64, lc: f64, la: f64, cw: f64, ah: f64) -> bool {
    c1 > lc - cw / 2.0 && c0 < lc + cw / 2.0 && a1 > la - ah / 2.0 && a0 < la + ah / 2.0
}

/// Whether a box in cross/along space clears every item and label.
#[allow(clippy::too_many_arguments)]
fn clear(rc: &RouteCtx, c0: f64, a0: f64, c1: f64, a1: f64, src: i64, dst: i64, ei: usize) -> bool {
    for i in 0..rc.real_len {
        if i as i64 != src
            && i as i64 != dst
            && overlaps(
                c0,
                a0,
                c1,
                a1,
                rc.c[i],
                rc.amid[i],
                rc.size[i] + 8.0,
                rc.depth[i] + 8.0,
            )
        {
            return false;
        }
    }
    for i in 0..rc.edges.len() {
        let e = &rc.edges[i];
        // A step's own loop keeps its label inside the step's box, and has
        // no place here.
        if i != ei
            && e.label_w > 0.0
            && e.src != e.dst
            && overlaps(
                c0,
                a0,
                c1,
                a1,
                rc.labels[i][0],
                rc.labels[i][1],
                if rc.orient.sideways {
                    e.label_h
                } else {
                    e.label_w
                },
                if rc.orient.sideways {
                    e.label_w
                } else {
                    e.label_h
                },
            )
        {
            return false;
        }
    }
    true
}

/// How many other relations have a stretch inside a box. A stretch's whole
/// box counts, including its curve.
fn crossings(edges: &[CEdge], x0: f64, y0: f64, x1: f64, y1: f64, ei: usize) -> i64 {
    let mut count = 0i64;
    for i in 0..edges.len() {
        if i == ei {
            continue;
        }
        let route = &edges[i].route;
        let mut j = 3;
        while j < route.len() {
            if js_max(route[j - 3], route[j]) > x0
                && js_min(route[j - 3], route[j]) < x1
                && js_max(route[j - 2], route[j + 1]) > y0
                && js_min(route[j - 2], route[j + 1]) < y1
            {
                count += 1;
                break;
            }
            j += 3;
        }
    }
    count
}

/// How many other relations start or end at a point.
fn meets(edges: &[CEdge], x: f64, y: f64, ei: usize) -> i64 {
    let mut count = 0i64;
    for i in 0..edges.len() {
        let route = &edges[i].route;
        if i == ei || route.is_empty() {
            continue;
        }
        let last = route.len() - 3;
        if ((route[0] - x).abs() < 1.0 && (route[1] - y).abs() < 1.0)
            || ((route[last] - x).abs() < 1.0 && (route[last + 1] - y).abs() < 1.0)
        {
            count += 1;
        }
    }
    count
}

/// Two relations drawn along one line read as a single path. Those that
/// leave the same step or arrive at the same step may share a trunk; any
/// other pair must not.
fn retraces(edges: &[CEdge], x0: f64, y0: f64, x1: f64, y1: f64, ei: usize) -> bool {
    let upright = (x1 - x0).abs() < 0.5;
    let (lo, hi) = if upright {
        (js_min(y0, y1), js_max(y0, y1))
    } else {
        (js_min(x0, x1), js_max(x0, x1))
    };
    let line = if upright { x0 } else { y0 };
    for i in 0..edges.len() {
        let other = &edges[i];
        if i == ei || other.src == edges[ei].src || other.dst == edges[ei].dst {
            continue;
        }
        let route = &other.route;
        let mut j = 3;
        while j < route.len() {
            let u0 = route[j - 3 + if upright { 0 } else { 1 }];
            let u1 = route[j + if upright { 0 } else { 1 }];
            if (u0 - line).abs() >= NEAR || (u1 - line).abs() >= NEAR {
                j += 3;
                continue;
            }
            let v0 = route[j - 3 + if upright { 1 } else { 0 }];
            let v1 = route[j + if upright { 1 } else { 0 }];
            if js_min(hi, js_max(v0, v1)) - js_max(lo, js_min(v0, v1)) > 1.0 {
                return true;
            }
            j += 3;
        }
    }
    false
}

struct AttemptOut {
    route: Vec<f64>,
    label: Option<(f64, f64)>,
}

/// Tries one polyline (cross/along pairs) for a handoff. Pure: the caller
/// applies a successful result.
fn attempt(rc: &RouteCtx, pts: &[f64], margin: f64) -> Option<AttemptOut> {
    let (a, b, ei) = (rc.a, rc.b, rc.ei);
    let mut p = 2;
    while p < pts.len() {
        if !clear(
            rc,
            js_min(pts[p - 2], pts[p]) - margin,
            js_min(pts[p - 1], pts[p + 1]) - margin,
            js_max(pts[p - 2], pts[p]) + margin,
            js_max(pts[p - 1], pts[p + 1]) + margin,
            a as i64,
            b as i64,
            ei,
        ) {
            return None;
        }
        if retraces(
            rc.edges,
            rc.orient.px(pts[p - 2], pts[p - 1]),
            rc.orient.py(pts[p - 2], pts[p - 1]),
            rc.orient.px(pts[p], pts[p + 1]),
            rc.orient.py(pts[p], pts[p + 1]),
            ei,
        ) {
            return None;
        }
        p += 2;
    }
    let out_label_w = rc.edges[ei].label_w;
    let mut label = None;
    if out_label_w > 0.0 {
        let (cw, ah) = (rc.ledge_label_w, rc.ledge_label_h);
        let (mut lc, mut la, mut longest) = (0.0, 0.0, -1.0f64);
        let mut p = 2;
        while p < pts.len() {
            let cc = (pts[p - 2] + pts[p]) / 2.0;
            let ca = (pts[p - 1] + pts[p + 1]) / 2.0;
            let across = (pts[p] - pts[p - 2]).abs();
            let along = (pts[p + 1] - pts[p - 1]).abs();
            let run = across + along;
            p += 2;
            if run <= longest
                || (if across > 0.0 {
                    across < cw + 8.0
                } else {
                    along < ah + 8.0
                })
            {
                continue;
            }
            if cc - cw / 2.0 < 0.0
                || cc + cw / 2.0 > rc.breadth_total
                || ca - ah / 2.0 < 0.0
                || ca + ah / 2.0 > rc.orient.length
            {
                continue;
            }
            // Include the ends here: the label must clear both shapes it
            // connects.
            if !clear(
                rc,
                cc - cw / 2.0,
                ca - ah / 2.0,
                cc + cw / 2.0,
                ca + ah / 2.0,
                -1,
                -1,
                ei,
            ) {
                continue;
            }
            // A label moved onto a handoff must not cover a return path that
            // keeps its ranked route. A segment's whole box is kept clear,
            // including its curve.
            let lx = rc.orient.px(cc, ca);
            let ly = rc.orient.py(cc, ca);
            let out_label_h = rc.edges[ei].label_h;
            if crossings(
                rc.edges,
                lx - out_label_w / 2.0,
                ly - out_label_h / 2.0,
                lx + out_label_w / 2.0,
                ly + out_label_h / 2.0,
                ei,
            ) > 0
            {
                continue;
            }
            lc = cc;
            la = ca;
            longest = run;
        }
        if longest < 0.0 {
            return None;
        }
        label = Some((lc, la));
    }
    // A point short of each corner and one past it keep the turn close to
    // the corner, so that the line stays under its label and the handoff
    // takes little room.
    let mut way: Vec<f64> = vec![pts[0], pts[1]];
    let mut p = 2;
    while p < pts.len() {
        let dx = pts[p] - pts[p - 2];
        let dy = pts[p + 1] - pts[p - 1];
        let run = dx.abs() + dy.abs();
        let first = if p > 2 { TURN } else { 0.0 };
        let last = if p + 2 < pts.len() { TURN } else { 0.0 };
        if run > first + last + 1.0 {
            if first != 0.0 {
                way.push(pts[p - 2] + (dx / run) * first);
                way.push(pts[p - 1] + (dy / run) * first);
            }
            if last != 0.0 {
                way.push(pts[p] - (dx / run) * last);
                way.push(pts[p + 1] - (dy / run) * last);
            }
        }
        way.push(pts[p]);
        way.push(pts[p + 1]);
        p += 2;
    }
    let axis = rc.orient.axis();
    let mut route: Vec<f64> = Vec::new();
    let mut p = 0;
    while p < way.len() {
        let crosswise = if p == 0 {
            way[0] != way[2]
        } else {
            way[p] != way[p - 2]
        };
        route.push(rc.orient.px(way[p], way[p + 1]));
        route.push(rc.orient.py(way[p], way[p + 1]));
        route.push(if crosswise { 1.0 - axis } else { axis });
        p += 2;
    }
    Some(AttemptOut { route, label })
}

/// Lays the ranked items out and routes the relations. A plain relation is
/// a handoff that takes a simple route of its own, and so keeps no room
/// through the ranks it passes.
fn place(ctx: &mut PlaceCtx, plain: &[u8], margins: &[u8]) -> Placed {
    let m = ctx.ledges.len();
    let n = ctx.nodes.len();
    let lane_count = ctx.lane_count;
    let (sideways, flipped, step) = (ctx.sideways, ctx.flipped, ctx.step);
    let opt = ctx.opt;

    let pad: Vec<f64> = ctx
        .lane_pads
        .iter()
        .enumerate()
        .map(|(lane, &room)| {
            if margins[lane] != 0 {
                js_max(room, MARGIN)
            } else {
                room
            }
        })
        .collect();
    let mut used = vec![0u8; lane_count];

    // Items: the real ones, then a dummy for every rank an edge passes
    // through.
    let mut dummies = 0i64;
    let mut span = vec![0i32; m];
    for k in 0..m {
        span[k] = (ctx.lnodes[ctx.ledges[k].head].rank - ctx.lnodes[ctx.ledges[k].tail].rank).abs();
        if plain[k] == 0 {
            dummies += (span[k] - 1) as i64;
        }
    }
    let direct = dummies > MAX_DUMMIES;
    let total = ctx.real.len() + if direct { 0 } else { dummies as usize };
    let mut rank_a = vec![0i32; total];
    let mut lane_a = vec![0i32; total];
    let mut size = vec![0.0f64; total];
    let mut depth = vec![0.0f64; total];
    let mut dummy = vec![0u8; total];
    let mut max_rank = 0i32;
    for k in 0..ctx.real.len() {
        rank_a[k] = ctx.lnodes[k].rank;
        lane_a[k] = ctx.item_lane[k];
        size[k] = ctx.lnodes[k].w;
        depth[k] = ctx.lnodes[k].h;
        if rank_a[k] > max_rank {
            max_rank = rank_a[k];
        }
    }
    let mut first_dummy = vec![-1i32; m];
    let mut label_item = vec![-1i32; m];
    let mut links: Vec<i32> = Vec::new();
    {
        let mut next = ctx.real.len();
        for k in 0..m {
            let e = &ctx.ledges[k];
            let a = if e.reversed { e.head } else { e.tail };
            let b = if e.reversed { e.tail } else { e.head };
            if direct || span[k] < 2 || plain[k] != 0 {
                links.push(a as i32);
                links.push(b as i32);
                continue;
            }
            let ra = rank_a[a];
            let rb = rank_a[b];
            let mut label_rank = -1;
            if e.label_w > 0.0 {
                label_rank = ra + ((rb - ra) >> 1);
                if step == 2 && (label_rank & 1) == 0 {
                    label_rank -= 1;
                }
            }
            first_dummy[k] = next as i32;
            let mut prev = a;
            for r in (ra + 1)..rb {
                let d = next;
                next += 1;
                rank_a[d] = r;
                // The edge crosses from its first lane to its last one
                // evenly along the way.
                lane_a[d] = lane_a[a]
                    + js_round(((lane_a[b] - lane_a[a]) * (r - ra)) as f64 / (rb - ra) as f64)
                        as i32;
                dummy[d] = 1;
                if r == label_rank {
                    size[d] = e.label_w;
                    depth[d] = e.label_h;
                    label_item[k] = d as i32;
                }
                links.push(prev as i32);
                links.push(d as i32);
                prev = d;
            }
            links.push(prev as i32);
            links.push(b as i32);
        }
    }

    let mut up_start = vec![0i32; total + 1];
    let mut down_start = vec![0i32; total + 1];
    for k in (0..links.len()).step_by(2) {
        down_start[links[k] as usize + 1] += 1;
        up_start[links[k + 1] as usize + 1] += 1;
    }
    for i in 0..total {
        up_start[i + 1] += up_start[i];
        down_start[i + 1] += down_start[i];
    }
    let mut up = vec![0i32; links.len() / 2];
    let mut down = vec![0i32; links.len() / 2];
    {
        let mut uf = up_start[0..total].to_vec();
        let mut df = down_start[0..total].to_vec();
        for k in (0..links.len()).step_by(2) {
            let f = df[links[k] as usize] as usize;
            down[f] = links[k + 1];
            df[links[k] as usize] += 1;
            let f = uf[links[k + 1] as usize] as usize;
            up[f] = links[k];
            uf[links[k + 1] as usize] += 1;
        }
    }

    // Order within each rank: by lane first, then by where the item's
    // neighbours sit.
    let mut rows: Vec<Vec<i32>> = Vec::new();
    for _ in 0..=max_rank {
        rows.push(Vec::new());
    }
    for i in 0..total {
        rows[rank_a[i] as usize].push(i as i32);
    }
    let mut pos = vec![0.0f64; total];
    let mut key = vec![0.0f64; total];
    for row in rows.iter_mut() {
        for k in 0..row.len() {
            key[row[k] as usize] = k as f64;
        }
        settle(row, &lane_a, &key, &mut pos);
    }
    let mut sweep = 0;
    while sweep < SWEEPS && max_rank > 0 {
        let downward = (sweep & 1) == 0;
        for s in 1..=max_rank {
            let ri = (if downward { s } else { max_rank - s }) as usize;
            let (start, list) = if downward {
                (&up_start, &up)
            } else {
                (&down_start, &down)
            };
            for &iv in &rows[ri] {
                let i = iv as usize;
                let mut sum = 0.0;
                let count = start[i + 1] - start[i];
                for k in start[i]..start[i + 1] {
                    sum += pos[list[k as usize] as usize];
                }
                key[i] = if count > 0 {
                    sum / count as f64
                } else {
                    pos[i]
                };
            }
            settle(&mut rows[ri], &lane_a, &key, &mut pos);
        }
        sweep += 1;
    }

    // The items of one rank that share a lane sit side by side as a run.
    let gap = |a: i32, b: i32| {
        if dummy[a as usize] != 0 || dummy[b as usize] != 0 {
            opt.edge_sep
        } else {
            opt.node_sep
        }
    };
    let run_size = |row: &[i32], from: usize, to: usize| -> f64 {
        let mut sz = size[row[from] as usize];
        for k in from..to {
            sz += gap(row[k], row[k + 1]) + size[row[k + 1] as usize];
        }
        sz
    };

    // Lane breadth: enough for its fullest rank, and for its title.
    let mut breadth = vec![0.0f64; lane_count];
    let mut head = if !ctx.lanes.is_empty() {
        LANE_HEAD
    } else {
        0.0
    };
    for k in 0..ctx.lanes.len() {
        let lane = &ctx.nodes[ctx.lanes[k]];
        breadth[k] = js_max(0.0, lane.min_w - 2.0 * pad[k]);
        if lane.pad_top > head {
            head = lane.pad_top;
        }
    }
    for row in &rows {
        each_run(row, &lane_a, |from, to| {
            let sz = run_size(row, from, to);
            let lane = lane_a[row[from] as usize] as usize;
            if sz > breadth[lane] {
                breadth[lane] = sz;
            }
        });
    }
    let mut lane_start = vec![0.0f64; lane_count + 1];
    for k in 0..lane_count {
        lane_start[k + 1] = lane_start[k] + breadth[k] + 2.0 * pad[k];
    }

    // Across the flow: each lane's items start centered, then line up with
    // their neighbours in the same lane as far as the lane and the items
    // beside them allow.
    let mut c_arr = vec![0.0f64; total];
    let mut want = vec![0.0f64; total];
    let center = |row: &[i32], from: usize, to: usize, c_arr: &mut [f64]| {
        let lane = lane_a[row[from] as usize] as usize;
        let mut at = (lane_start[lane] + pad[lane] + (lane_start[lane + 1] - pad[lane])
            - run_size(row, from, to))
            / 2.0;
        for k in from..=to {
            c_arr[row[k] as usize] = at + size[row[k] as usize] / 2.0;
            if k < to {
                at += size[row[k] as usize] + gap(row[k], row[k + 1]);
            }
        }
    };
    let align = |row: &[i32], from: usize, to: usize, want: &[f64], c_arr: &mut [f64]| {
        let lane = lane_a[row[from] as usize] as usize;
        let mut floor = lane_start[lane] + pad[lane];
        for k in from..=to {
            let i = row[k] as usize;
            c_arr[i] = js_max(want[i], floor + size[i] / 2.0);
            if k < to {
                floor = c_arr[i] + size[i] / 2.0 + gap(row[k], row[k + 1]);
            }
        }
        let mut ceil = lane_start[lane + 1] - pad[lane];
        for k in (from..=to).rev() {
            let i = row[k] as usize;
            c_arr[i] = js_min(c_arr[i], ceil - size[i] / 2.0);
            if k > from {
                ceil = c_arr[i] - size[i] / 2.0 - gap(row[k - 1], row[k]);
            }
        }
    };
    for row in &rows {
        each_run(row, &lane_a, |from, to| center(row, from, to, &mut c_arr));
    }
    let mut pass = 0;
    while pass < 4 && max_rank > 0 {
        let downward = (pass & 1) == 0;
        for s in 1..=max_rank {
            let ri = (if downward { s } else { max_rank - s }) as usize;
            let (start, list) = if downward {
                (&up_start, &up)
            } else {
                (&down_start, &down)
            };
            let row = &rows[ri];
            for &iv in row {
                let i = iv as usize;
                let mut sum = 0.0;
                let mut count = 0i32;
                for k in start[i]..start[i + 1] {
                    let l = list[k as usize] as usize;
                    if lane_a[l] != lane_a[i] {
                        continue;
                    }
                    sum += c_arr[l];
                    count += 1;
                }
                want[i] = if count > 0 {
                    sum / count as f64
                } else {
                    c_arr[i]
                };
            }
            each_run(row, &lane_a, |from, to| {
                align(row, from, to, &want, &mut c_arr)
            });
        }
        pass += 1;
    }

    // Along the flow: one band per rank, after the lane titles.
    let mut band_start = vec![0.0f64; (max_rank + 1) as usize];
    let mut band_end = vec![0.0f64; (max_rank + 1) as usize];
    // The room after a rank is for the relations that turn there or are only
    // as long as they were asked to be. Where just plain handoffs and
    // straight lines pass, the ranks close up, as far as the label of a
    // handoff between them leaves it a line to sit on.
    let mut sep = vec![opt.rank_sep / step as f64; (max_rank + 1) as usize];
    if plain.contains(&1) {
        let full = opt.rank_sep / step as f64;
        sep.fill(full / CLOSE);
        for k in 0..m {
            let e = &ctx.ledges[k];
            let a = if e.reversed { e.head } else { e.tail };
            let b = if e.reversed { e.tail } else { e.head };
            if plain[k] != 0 {
                if e.label_h <= 0.0 || span[k] > step {
                    continue;
                }
                let room = js_min(
                    full,
                    (e.label_h + 2.0 * TURN - js_min(depth[a], depth[b]) / 2.0) / span[k] as f64,
                );
                for r in rank_a[a]..rank_a[b] {
                    if room > sep[r as usize] {
                        sep[r as usize] = room;
                    }
                }
                continue;
            }
            let d0 = first_dummy[k];
            if d0 < 0 || span[k] <= step * e.minlen {
                for r in rank_a[a]..rank_a[b] {
                    sep[r as usize] = full;
                }
                continue;
            }
            let mut d = d0 - 1;
            while d < d0 + span[k] - 1 {
                let u = if d < d0 { a as i32 } else { d };
                let v = if d + 1 < d0 + span[k] - 1 {
                    d + 1
                } else {
                    b as i32
                };
                if lane_a[u as usize] != lane_a[v as usize]
                    || (c_arr[u as usize] - c_arr[v as usize]).abs() >= 0.5
                {
                    sep[rank_a[u as usize] as usize] = full;
                }
                d += 1;
            }
        }
    }
    let mut at = head + ctx.end_pad;
    for r in 0..=max_rank {
        let mut dep = 0.0f64;
        for &i in &rows[r as usize] {
            if depth[i as usize] > dep {
                dep = depth[i as usize];
            }
        }
        band_start[r as usize] = at;
        band_end[r as usize] = at + dep;
        at += dep + if r == max_rank { 0.0 } else { sep[r as usize] };
    }
    let length = at + ctx.end_pad;
    let breadth_total = lane_start[lane_count];
    let ori = Orient {
        sideways,
        flipped,
        head,
        length,
    };
    let axis = ori.axis();

    for k in 0..ctx.real.len() {
        let a = (band_start[rank_a[k] as usize] + band_end[rank_a[k] as usize]) / 2.0;
        let node = &mut ctx.nodes[ctx.real[k]];
        node.x = ori.px(c_arr[k], a);
        node.y = ori.py(c_arr[k], a);
    }
    for k in 0..ctx.lanes.len() {
        let c = (lane_start[k] + lane_start[k + 1]) / 2.0;
        let sz = lane_start[k + 1] - lane_start[k];
        let lane = &mut ctx.nodes[ctx.lanes[k]];
        lane.x = if sideways { length / 2.0 } else { c };
        lane.y = if sideways { c } else { length / 2.0 };
        lane.w = if sideways { length } else { sz };
        lane.h = if sideways { sz } else { length };
        lane.pad_top = head;
    }

    // Groups inside a lane are drawn around their members, deepest first.
    let mut depth_of = vec![0i32; n];
    let mut inner: Vec<usize> = Vec::new();
    for i in 0..n {
        if !ctx.nodes[i].is_group || ctx.lane_slot[i] >= 0 || ctx.item_of[i] >= 0 {
            continue;
        }
        let mut d = 0i32;
        let mut p = ctx.nodes[i].parent;
        while p >= 0 && d < MAX_HOPS {
            d += 1;
            p = ctx.nodes[p as usize].parent;
        }
        depth_of[i] = d;
        inner.push(i);
    }
    inner.sort_by(|&a, &b| depth_of[b].cmp(&depth_of[a]).then(a.cmp(&b)));
    let mut bx = vec![0.0f64; n * 4];
    for i in 0..n {
        bx[i * 4] = f64::INFINITY;
        bx[i * 4 + 1] = f64::INFINITY;
        bx[i * 4 + 2] = f64::NEG_INFINITY;
        bx[i * 4 + 3] = f64::NEG_INFINITY;
    }
    for &i in ctx.real {
        let p = ctx.nodes[i].parent;
        if p >= 0 && ctx.lane_slot[p as usize] < 0 {
            grow(&mut bx, p as usize, &ctx.nodes[i]);
        }
    }
    for &g in &inner {
        if bx[g * 4] == f64::INFINITY {
            continue;
        }
        let w = js_max(
            bx[g * 4 + 2] - bx[g * 4] + 2.0 * ctx.nodes[g].pad_x,
            ctx.nodes[g].min_w,
        );
        let c = &mut ctx.nodes[g];
        c.x = (bx[g * 4] + bx[g * 4 + 2]) / 2.0;
        c.w = w;
        c.y = (bx[g * 4 + 1] - c.pad_top + bx[g * 4 + 3] + c.pad_bottom) / 2.0;
        c.h = bx[g * 4 + 3] - bx[g * 4 + 1] + c.pad_top + c.pad_bottom;
        let p = c.parent;
        if p >= 0 && ctx.lane_slot[p as usize] < 0 {
            grow(&mut bx, p as usize, &ctx.nodes[g]);
        }
    }

    for e in ctx.edges.iter_mut() {
        e.route.clear();
    }
    for k in 0..m {
        let e = &ctx.ledges[k];
        let a = if e.reversed { e.head } else { e.tail };
        let b = if e.reversed { e.tail } else { e.head };
        let ra = rank_a[a] as usize;
        let rb = rank_a[b] as usize;
        let mut pts: Vec<f64> = vec![
            c_arr[a],
            band_end[ra] - (band_end[ra] - band_start[ra] - depth[a]) / 2.0,
        ];
        let d0 = first_dummy[k];
        if d0 >= 0 {
            let mut d = d0;
            while d < d0 + span[k] - 1 {
                let rd = rank_a[d as usize] as usize;
                pts.push(c_arr[d as usize]);
                pts.push(band_start[rd]);
                if band_end[rd] > band_start[rd] {
                    pts.push(c_arr[d as usize]);
                    pts.push(band_end[rd]);
                }
                d += 1;
            }
        }
        pts.push(c_arr[b]);
        pts.push(band_start[rb] + (band_end[rb] - band_start[rb] - depth[b]) / 2.0);
        let mut route: Vec<f64> = Vec::new();
        for p in (0..pts.len()).step_by(2) {
            route.push(ori.px(pts[p], pts[p + 1]));
            route.push(ori.py(pts[p], pts[p + 1]));
            route.push(axis);
        }
        if e.reversed {
            // Swap the x/y of each triple, tail to head; the axis flags stay.
            let (mut i, mut j) = (0usize, route.len() - 3);
            while i < j {
                for t in 0..2 {
                    route.swap(i + t, j + t);
                }
                i += 3;
                j -= 3;
            }
        }
        let label = label_item[k];
        let (label_x, label_y) = if label >= 0 {
            let lu = label as usize;
            let rl = rank_a[lu] as usize;
            let mid = (band_start[rl] + band_end[rl]) / 2.0;
            (ori.px(c_arr[lu], mid), ori.py(c_arr[lu], mid))
        } else {
            (
                (route[0] + route[route.len() - 3]) / 2.0,
                (route[1] + route[route.len() - 2]) / 2.0,
            )
        };
        let out = &mut ctx.edges[ctx.edge_of[k]];
        out.route = route;
        out.label_x = label_x;
        out.label_y = label_y;
    }

    // An edge that starts or ends at a lane or a group runs straight to its
    // border.
    for ei in 0..ctx.edges.len() {
        if !ctx.edges[ei].route.is_empty() || ctx.edges[ei].src == ctx.edges[ei].dst {
            continue;
        }
        let (ax, ay) = border(&ctx.nodes[ctx.edges[ei].src], &ctx.nodes[ctx.edges[ei].dst]);
        let (bxv, byv) = border(&ctx.nodes[ctx.edges[ei].dst], &ctx.nodes[ctx.edges[ei].src]);
        let flat = if (bxv - ax).abs() > (byv - ay).abs() {
            1.0
        } else {
            0.0
        };
        let e = &mut ctx.edges[ei];
        e.route = vec![ax, ay, flat, bxv, byv, flat];
        e.label_x = (ax + bxv) / 2.0;
        e.label_y = (ay + byv) / 2.0;
    }

    // A handoff can leave towards the other lane, then arrive along the flow
    // (or vice versa). In particular, a decision's return branch must not
    // leave through its incoming side and retrace the path past the
    // preceding step. Try the two single-corner routes, keeping the ranked
    // route when a node or another label blocks them.
    let mut routed = vec![0u8; m];
    let route_points: i64 = ctx.edges.iter().map(|e| (e.route.len() / 3) as i64).sum();
    let work = m as f64 * ((ctx.real.len() + ctx.edges.len()) as f64 + route_points as f64);
    if work <= ROUTE_BUDGET {
        let amid: Vec<f64> = (0..ctx.real.len())
            .map(|i| (band_start[rank_a[i] as usize] + band_end[rank_a[i] as usize]) / 2.0)
            .collect();
        let mut labels: Vec<[f64; 2]> = ctx
            .edges
            .iter()
            .map(|e| {
                [
                    if sideways { e.label_y } else { e.label_x },
                    ori.flip(if sideways { e.label_x } else { e.label_y }),
                ]
            })
            .collect();
        for k in 0..m {
            let e = &ctx.ledges[k];
            let ei = ctx.edge_of[k];
            let (a, b) = (e.tail, e.head);
            if lane_a[a] == lane_a[b] || (c_arr[b] - c_arr[a]).abs() < 1.0 {
                continue;
            }
            let (ac, bc) = (c_arr[a], c_arr[b]);
            let (aa, ba) = (amid[a], amid[b]);
            let dc = js_sign(bc - ac);
            let da = js_sign(ba - aa);
            let rc = RouteCtx {
                edges: ctx.edges,
                labels: &labels,
                c: &c_arr,
                amid: &amid,
                size: &size,
                depth: &depth,
                real_len: ctx.real.len(),
                orient: ori,
                breadth_total,
                a,
                b,
                ei,
                ledge_label_w: e.label_w,
                ledge_label_h: e.label_h,
            };
            let apply = |routed: &mut Vec<u8>,
                         labels: &mut Vec<[f64; 2]>,
                         edges: &mut [CEdge],
                         res: AttemptOut| {
                let out = &mut edges[ei];
                out.route = res.route;
                if let Some((lc, la)) = res.label {
                    out.label_x = ori.px(lc, la);
                    out.label_y = ori.py(lc, la);
                    labels[ei] = [lc, la];
                }
                routed[k] = 1;
            };
            let res = attempt(
                &rc,
                &[
                    ac + dc * size[a] / 2.0,
                    aa,
                    bc,
                    aa,
                    bc,
                    ba - da * depth[b] / 2.0,
                ],
                2.0,
            )
            .or_else(|| {
                attempt(
                    &rc,
                    &[
                        ac,
                        aa + da * depth[a] / 2.0,
                        ac,
                        ba,
                        bc - dc * size[b] / 2.0,
                        ba,
                    ],
                    2.0,
                )
            });
            if let Some(res) = res {
                apply(&mut routed, &mut labels, ctx.edges, res);
                continue;
            }
            // With both corners blocked, as for a return past the steps
            // between, the handoff goes around: out to the margin of a lane,
            // along it, and back in level with its end. It takes the margin
            // that crosses the fewest other relations and shares the fewest
            // ends with them, then the shortest way.
            if work > ROUTE_BUDGET / RELAY {
                continue;
            }
            let mut around: Vec<(Vec<f64>, f64, usize)> = Vec::new();
            let lane_order = if lane_a[a] < lane_a[b] {
                [lane_a[b], lane_a[a]]
            } else {
                [lane_a[a], lane_a[b]]
            };
            for &lane in &lane_order {
                let lu = lane as usize;
                // A lane that keeps no margin yet has less room there, and
                // the handoff stays inside it.
                let inset = js_max(pad[lu] - LEG, js_min(pad[lu] / 2.0, MARGIN - LEG));
                for &ch in &[lane_start[lu] + inset, lane_start[lu + 1] - inset] {
                    if (ch - ac).abs() < size[a] / 2.0 + 4.0
                        || (ch - bc).abs() < size[b] / 2.0 + 4.0
                    {
                        continue;
                    }
                    let pts = vec![
                        ac + js_sign(ch - ac) * size[a] / 2.0,
                        aa,
                        ch,
                        aa,
                        ch,
                        ba,
                        bc + js_sign(ch - bc) * size[b] / 2.0,
                        ba,
                    ];
                    let mut cost = (meets(
                        rc.edges,
                        rc.orient.px(pts[0], pts[1]),
                        rc.orient.py(pts[0], pts[1]),
                        ei,
                    ) + meets(
                        rc.edges,
                        rc.orient.px(pts[6], pts[7]),
                        rc.orient.py(pts[6], pts[7]),
                        ei,
                    )) as f64
                        * 1e6;
                    let mut p = 2;
                    while p < pts.len() {
                        let x0 = rc.orient.px(pts[p - 2], pts[p - 1]);
                        let y0 = rc.orient.py(pts[p - 2], pts[p - 1]);
                        let x1 = rc.orient.px(pts[p], pts[p + 1]);
                        let y1 = rc.orient.py(pts[p], pts[p + 1]);
                        cost += crossings(
                            rc.edges,
                            js_min(x0, x1),
                            js_min(y0, y1),
                            js_max(x0, x1),
                            js_max(y0, y1),
                            ei,
                        ) as f64
                            * 1e6
                            + (x1 - x0).abs()
                            + (y1 - y0).abs();
                        p += 2;
                    }
                    around.push((pts, cost, lu));
                }
            }
            around.sort_by(|p, q| p.1.partial_cmp(&q.1).unwrap_or(std::cmp::Ordering::Equal));
            for way in &around {
                if let Some(res) = attempt(&rc, &way.0, 1.0) {
                    apply(&mut routed, &mut labels, ctx.edges, res);
                    used[way.2] = 1;
                    break;
                }
            }
        }
    }

    Placed {
        width: if sideways { length } else { breadth_total },
        height: if sideways { breadth_total } else { length },
        routed,
        margins: used,
        work,
    }
}
