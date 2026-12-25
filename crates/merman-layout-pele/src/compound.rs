//! Port of Pele `src/layout/compound.ts`: layout of a graph whose nodes may be
//! nested in groups. Each group is laid out on its own, in its own direction,
//! and then placed in its parent as a single box. An edge that crosses a
//! group's border passes through a port on the side facing its other end.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::layered::{
    Groups, Kind, LEdge, LNode, LayeredOptions, LayeredResult, ease, js_max, js_min, js_round,
    layered, ledge, lnode, lnode_with_kind, orient, rank,
};

/// Flow direction of one level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Tb,
    Bt,
    Lr,
    Rl,
}

/// The direction a diagram names, or top to bottom for anything else.
pub fn direction(dir: &str) -> Dir {
    match dir {
        "BT" => Dir::Bt,
        "LR" => Dir::Lr,
        "RL" => Dir::Rl,
        _ => Dir::Tb,
    }
}

/// A node or group of the compound graph. `x`/`y` (center) are outputs, as
/// are `w`/`h` for groups.
#[derive(Clone, Debug)]
pub struct CNode {
    pub w: f64,
    pub h: f64,
    /// Parent group index; -1 for none.
    pub parent: i32,
    pub is_group: bool,
    pub dir: Option<Dir>,
    pub pad_x: f64,
    pub pad_top: f64,
    pub pad_bottom: f64,
    pub min_w: f64,
    /// Declaration order; a group takes the smallest value among its members.
    pub seq: i32,
    /// How much of a side its edges may spread along, measured across the
    /// flow; 0 keeps them at its middle.
    pub span: f64,
    pub x: f64,
    pub y: f64,
}

pub fn cnode(w: f64, h: f64, parent: i32) -> CNode {
    CNode {
        w,
        h,
        parent,
        is_group: false,
        dir: None,
        pad_x: 0.0,
        pad_top: 0.0,
        pad_bottom: 0.0,
        min_w: 0.0,
        seq: 0,
        span: 0.0,
        x: 0.0,
        y: 0.0,
    }
}

/// An edge of the compound graph. `route` (flat `x, y, axis` triples; `axis`
/// is 0 where the edge runs vertically into the point, 1 horizontally) and
/// `label_x`/`label_y` are outputs.
#[derive(Clone, Debug)]
pub struct CEdge {
    pub src: usize,
    pub dst: usize,
    pub minlen: i32,
    pub label_w: f64,
    pub label_h: f64,
    pub route: Vec<f64>,
    pub label_x: f64,
    pub label_y: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CompoundResult {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

#[derive(Clone)]
struct PortEdge {
    e: usize,
    inner: usize,
    out: bool,
    side: Side,
    /// Cross-flow position outside the group from a previous layout; NaN if unknown.
    hint: f64,
    px: f64,
    py: f64,
    route: Vec<f64>,
}

#[derive(Clone, Copy)]
struct LevelEdge {
    e: usize,
    a: usize,
    b: usize,
}

struct Level {
    id: i32,
    dir: Dir,
    items: Vec<usize>,
    edges: Vec<LevelEdge>,
    ports: Vec<PortEdge>,
    /// `e * 2 + (out ? 0 : 1)` -> index into `ports`.
    port_of: HashMap<usize, usize>,
    /// Edge index -> converted route points.
    routes: HashMap<usize, Vec<f64>>,
    x: f64,
    y: f64,
}

impl Level {
    fn new(id: i32, dir: Dir) -> Level {
        Level {
            id,
            dir,
            items: Vec::new(),
            edges: Vec::new(),
            ports: Vec::new(),
            port_of: HashMap::new(),
            routes: HashMap::new(),
            x: 0.0,
            y: 0.0,
        }
    }
}

const MAX_PORTS: i32 = 40000;

// Limit repeated layouts to small graphs.
const MAX_ORDERED_PORTS: i32 = 400;
const MAX_ORDERED_EDGES: usize = 500;
// Crossing tolerance before trying independent group ordering.
const FLAT_SLACK: f64 = 1.5;
const FLAT_SPARE: f64 = 4.0;

struct Snapshot {
    nodes: Vec<f64>,
    routes: Vec<Vec<f64>>,
    labels: Vec<f64>,
    levels: Vec<f64>,
    total: CompoundResult,
}

fn snapshot(nodes: &[CNode], edges: &[CEdge], levels: &[Level], total: CompoundResult) -> Snapshot {
    let mut at = Vec::new();
    for c in nodes {
        at.push(c.x);
        at.push(c.y);
        at.push(c.w);
        at.push(c.h);
    }
    let mut labels = Vec::new();
    for e in edges {
        labels.push(e.label_x);
        labels.push(e.label_y);
    }
    let mut places = Vec::new();
    for level in levels {
        places.push(level.x);
        places.push(level.y);
        for port in &level.ports {
            places.push(port.px);
            places.push(port.py);
        }
    }
    Snapshot {
        nodes: at,
        routes: edges.iter().map(|e| e.route.clone()).collect(),
        labels,
        levels: places,
        total,
    }
}

fn restore(
    s: &Snapshot,
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    levels: &mut [Level],
) -> CompoundResult {
    for (i, c) in nodes.iter_mut().enumerate() {
        c.x = s.nodes[4 * i];
        c.y = s.nodes[4 * i + 1];
        c.w = s.nodes[4 * i + 2];
        c.h = s.nodes[4 * i + 3];
    }
    for (i, e) in edges.iter_mut().enumerate() {
        e.route = s.routes[i].clone();
        e.label_x = s.labels[2 * i];
        e.label_y = s.labels[2 * i + 1];
    }
    let mut k = 0;
    for level in levels.iter_mut() {
        level.x = s.levels[k];
        level.y = s.levels[k + 1];
        k += 2;
        for port in level.ports.iter_mut() {
            port.px = s.levels[k];
            port.py = s.levels[k + 1];
            k += 2;
        }
    }
    s.total
}

// Ignore crossings within this distance of a shared node.
const FAN: f64 = 24.0;
// Tolerance for collinear points.
const IN_LINE: f64 = 0.5;
const CURVE_PIECES: f64 = 3.0;
const CORNER_PIECES: f64 = 2.0;
// Allow for a step, an S-curve, or a straight segment plus a rounded corner.
const STEP_PIECES: usize = 3;
// Match the renderer's corner handles.
const HANDLE: f64 = 0.62;
const MAX_INSERT: usize = 128;

/// Routing style the renderer draws, for crossing estimation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Curved,
    Stepped,
    Linear,
}

pub fn style_of(opt: &LayeredOptions) -> Style {
    if opt.tracks {
        Style::Stepped
    } else if opt.straight {
        Style::Linear
    } else {
        Style::Curved
    }
}

/// Counts crossings between the routed edges, approximating the rendered
/// curves with straight segments.
pub fn route_crossings(nodes: &[CNode], edges: &[CEdge], style: Style) -> i32 {
    let mut size = 0;
    for e in edges {
        if e.src != e.dst && e.route.len() > 3 {
            size += (e.route.len() / 3 - 1) * STEP_PIECES;
        }
    }
    let mut ax = vec![0.0f64; size];
    let mut ay = vec![0.0f64; size];
    let mut bx = vec![0.0f64; size];
    let mut by = vec![0.0f64; size];
    let mut low = vec![0.0f64; size];
    let mut high = vec![0.0f64; size];
    let mut owner = vec![0i32; size];
    // Endpoint flags: 1 for the first segment, 2 for the last.
    let mut ends = vec![0u8; size];
    let mut count = 0usize;
    let mut top = f64::INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    let mut from_x = f64::NAN;
    let mut from_y = f64::NAN;
    let mut to_x = f64::NAN;
    let mut to_y = f64::NAN;
    let mut add = |ei: i32, part: u8, mut x0: f64, mut y0: f64, x1: f64, y1: f64| {
        let on =
            x0 == to_x && y0 == to_y && ((y1 == y0 && from_y == y0) || (x1 == x0 && from_x == x0));
        if count > 0
            && on
            && owner[count - 1] == ei
            && ends[count - 1] == part
            && (x0 - from_x) * (x1 - x0) + (y0 - from_y) * (y1 - y0) > 0.0
        {
            count -= 1;
            x0 = from_x;
            y0 = from_y;
        }
        from_x = x0;
        from_y = y0;
        to_x = x1;
        to_y = y1;
        ends[count] = part;
        ax[count] = js_min(x0, x1);
        bx[count] = js_max(x0, x1);
        ay[count] = if x0 <= x1 { y0 } else { y1 };
        by[count] = if x0 <= x1 { y1 } else { y0 };
        low[count] = js_min(y0, y1);
        high[count] = js_max(y0, y1);
        if low[count] < top {
            top = low[count];
        }
        if high[count] > bottom {
            bottom = high[count];
        }
        owner[count] = ei;
        count += 1;
    };
    for (ei, e) in edges.iter().enumerate() {
        if e.src == e.dst {
            continue;
        }
        let r = &e.route;
        if r.len() < 3 {
            continue;
        }
        let aligned =
            |k: usize| (r[k] - r[k - 3]).abs() < 0.01 || (r[k + 1] - r[k - 2]).abs() < 0.01;
        let length = |k: usize| (r[k] - r[k - 3]).abs() + (r[k + 1] - r[k - 2]).abs();
        let turns = |k: usize| {
            style == Style::Curved
                && k > 0
                && k < r.len() - 3
                && aligned(k)
                && aligned(k + 3)
                && length(k) >= 0.01
                && length(k + 3) >= 0.01
                && ((r[k] - r[k - 3]).abs() < 0.01) != ((r[k + 3] - r[k]).abs() < 0.01)
        };
        let mut at_x = r[0];
        let mut at_y = r[1];
        let mut k = 3;
        while k < r.len() {
            let part: u8 = (if k == 3 { 1 } else { 0 }) | (if k == r.len() - 3 { 2 } else { 0 });
            let x0 = at_x;
            let y0 = at_y;
            let x1 = r[k];
            let y1 = r[k + 1];
            at_x = x1;
            at_y = y1;
            if aligned(k) || style == Style::Linear {
                if !turns(k) {
                    add(ei as i32, part, x0, y0, x1, y1);
                    k += 3;
                    continue;
                }
                // Adjacent corners share a leg, so each gets half.
                let before = if turns(k - 3) {
                    length(k) / 2.0
                } else {
                    length(k)
                };
                let after = if turns(k + 3) {
                    length(k + 3) / 2.0
                } else {
                    length(k + 3)
                };
                let ux = (x1 - r[k - 3]) / length(k);
                let uy = (y1 - r[k - 2]) / length(k);
                let vx = (r[k + 3] - x1) / length(k + 3);
                let vy = (r[k + 4] - y1) / length(k + 3);
                let sx = x1 - ux * before;
                let sy = y1 - uy * before;
                add(ei as i32, part, x0, y0, sx, sy);
                let c1x = x1 - ux * before * (1.0 - HANDLE);
                let c1y = y1 - uy * before * (1.0 - HANDLE);
                let c2x = x1 + vx * after * (1.0 - HANDLE);
                let c2y = y1 + vy * after * (1.0 - HANDLE);
                at_x = x1 + vx * after;
                at_y = y1 + vy * after;
                let turn = part | if k + 3 == r.len() - 3 { 2 } else { 0 };
                let mut px = sx;
                let mut py = sy;
                for i in 1..=(CORNER_PIECES as i32) {
                    let t = i as f64 / CORNER_PIECES;
                    let u = 1.0 - t;
                    let x = u * u * u * sx
                        + 3.0 * u * u * t * c1x
                        + 3.0 * u * t * t * c2x
                        + t * t * t * at_x;
                    let y = u * u * u * sy
                        + 3.0 * u * u * t * c1y
                        + 3.0 * u * t * t * c2y
                        + t * t * t * at_y;
                    add(ei as i32, turn, px, py, x, y);
                    px = x;
                    py = y;
                }
                k += 3;
                continue;
            }
            if style == Style::Stepped {
                let down = r[k + 2] == 0.0;
                let mx = if down { x0 } else { (x0 + x1) / 2.0 };
                let my = if down { (y0 + y1) / 2.0 } else { y0 };
                add(ei as i32, part, x0, y0, mx, my);
                add(
                    ei as i32,
                    part,
                    mx,
                    my,
                    if down { x1 } else { mx },
                    if down { my } else { y1 },
                );
                add(
                    ei as i32,
                    part,
                    if down { x1 } else { mx },
                    if down { my } else { y1 },
                    x1,
                    y1,
                );
                k += 3;
                continue;
            }
            // Approximate the rendered S-curve with straight segments.
            let down = r[k + 2] == 0.0;
            let c = if down {
                ease(x1 - x0, y1 - y0)
            } else {
                ease(y1 - y0, x1 - x0)
            };
            let mut px = x0;
            let mut py = y0;
            for i in 1..=(CURVE_PIECES as i32) {
                let t = i as f64 / CURVE_PIECES;
                let u = 1.0 - t;
                let across = t * t * (3.0 - 2.0 * t);
                let along = 3.0 * c * t * u * u + 3.0 * (1.0 - c) * t * t * u + t * t * t;
                let x = x0 + (x1 - x0) * if down { across } else { along };
                let y = y0 + (y1 - y0) * if down { along } else { across };
                add(ei as i32, part, px, py, x, y);
                px = x;
                py = y;
            }
            k += 3;
        }
    }
    // Count each pair only in the first band shared by both segments.
    let bands = if bottom > top {
        js_round((count as f64).sqrt()) as usize
    } else {
        1
    };
    let scale = if bottom > top {
        bands as f64 / (bottom - top)
    } else {
        0.0
    };
    let band_of = |y: f64| js_min(bands as f64 - 1.0, ((y - top) * scale).floor()) as usize;
    let mut first = vec![0usize; count];
    let mut band_start = vec![0usize; bands + 1];
    for p in 0..count {
        first[p] = band_of(low[p]);
        let last = band_of(high[p]);
        for b in first[p]..=last {
            band_start[b + 1] += 1;
        }
    }
    for b in 0..bands {
        band_start[b + 1] += band_start[b];
    }
    let mut fill = band_start[..bands].to_vec();
    let mut in_band = vec![0usize; band_start[bands]];
    for p in 0..count {
        let last = band_of(high[p]);
        for b in first[p]..=last {
            in_band[fill[b]] = p;
            fill[b] += 1;
        }
    }
    // Edges merging into a shared endpoint run do not count as crossings.
    let mut runs = vec![0.0f64; edges.len() * 8];
    let in_line = |r: &[f64], a: usize, b: usize, c: usize| {
        ((r[a] - r[b]).abs() < IN_LINE && (r[a] - r[c]).abs() < IN_LINE)
            || ((r[a + 1] - r[b + 1]).abs() < IN_LINE && (r[a + 1] - r[c + 1]).abs() < IN_LINE)
    };
    for (ei, e) in edges.iter().enumerate() {
        let r = &e.route;
        if r.len() < 6 {
            continue;
        }
        let mut k = 3;
        while k + 3 < r.len() && in_line(r, 0, k, k + 3) {
            k += 3;
        }
        let last = r.len() - 3;
        let mut j = last - 3;
        while j >= 3 && in_line(r, last, j, j - 3) {
            j -= 3;
        }
        runs[ei * 8..ei * 8 + 8].copy_from_slice(&[
            r[0],
            r[1],
            r[k],
            r[k + 1],
            r[j],
            r[j + 1],
            r[last],
            r[last + 1],
        ]);
    }
    let on_run = |ei: usize, end: u8, x: f64, y: f64| {
        let o = ei * 8 + if end == 1 { 0 } else { 4 };
        let x0 = runs[o];
        let y0 = runs[o + 1];
        let dx = runs[o + 2] - x0;
        let dy = runs[o + 3] - y0;
        let length = dx * dx + dy * dy;
        let t = if length > 0.0 {
            js_max(0.0, js_min(1.0, ((x - x0) * dx + (y - y0) * dy) / length))
        } else {
            0.0
        };
        (x - x0 - t * dx).hypot(y - y0 - t * dy) < IN_LINE
    };
    let mut total = 0i32;
    for band in 0..bands {
        let band_end = band_start[band + 1];
        if band_end - band_start[band] > MAX_INSERT {
            in_band[band_start[band]..band_end].sort_by(|&p, &q| {
                let d = ax[p] - ax[q];
                let v = if d == 0.0 || d.is_nan() {
                    p as f64 - q as f64
                } else {
                    d
                };
                if v < 0.0 {
                    Ordering::Less
                } else if v > 0.0 {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            });
        } else {
            let mut i = band_start[band] + 1;
            while i < band_end {
                let p = in_band[i];
                let mut j = i;
                while j > band_start[band] && ax[in_band[j - 1]] > ax[p] {
                    in_band[j] = in_band[j - 1];
                    j -= 1;
                }
                in_band[j] = p;
                i += 1;
            }
        }
        for s in band_start[band]..band_end {
            let p = in_band[s];
            let dx = bx[p] - ax[p];
            let dy = by[p] - ay[p];
            let here = first[p] == band;
            for &q in in_band.iter().take(band_end).skip(s + 1) {
                if ax[q] > bx[p] {
                    break;
                }
                if high[q] < low[p]
                    || low[q] > high[p]
                    || owner[p] == owner[q]
                    || (!here && first[q] != band)
                {
                    continue;
                }
                let d1 = dx * (ay[q] - ay[p]) - dy * (ax[q] - ax[p]);
                let d2 = dx * (by[q] - ay[p]) - dy * (bx[q] - ax[p]);
                // Treat points on the line as one side to count segment-boundary crossings once.
                if (d1 > 0.0) == (d2 > 0.0) {
                    continue;
                }
                let ex = bx[q] - ax[q];
                let ey = by[q] - ay[q];
                let d3 = ex * (ay[p] - ay[q]) - ey * (ax[p] - ax[q]);
                let d4 = ex * (by[p] - ay[q]) - ey * (bx[p] - ax[q]);
                if (d3 > 0.0) == (d4 > 0.0) {
                    continue;
                }
                let ep = &edges[owner[p] as usize];
                let eq = &edges[owner[q] as usize];
                let at = d3 / (d3 - d4);
                let x = ax[p] + at * dx;
                let y = ay[p] + at * dy;
                // Exclude fan-in and fan-out at shared nodes.
                let fan = |v: usize, pe: u8, qe: u8| {
                    ((ends[p] & pe) != 0 && (ends[q] & qe) != 0)
                        || ((x - nodes[v].x).abs() < nodes[v].w / 2.0 + FAN
                            && (y - nodes[v].y).abs() < nodes[v].h / 2.0 + FAN)
                        || (on_run(owner[p] as usize, pe, x, y)
                            && on_run(owner[q] as usize, qe, x, y))
                };
                if ep.src == eq.src && fan(ep.src, 1, 1) {
                    continue;
                }
                if ep.src == eq.dst && fan(ep.src, 1, 2) {
                    continue;
                }
                if ep.dst == eq.src && fan(ep.dst, 2, 1) {
                    continue;
                }
                if ep.dst == eq.dst && fan(ep.dst, 2, 2) {
                    continue;
                }
                total += 1;
            }
        }
    }
    total
}

/// Match Mermaid: groups crossed by edges inherit their parent's direction.
/// `ends` are (src, dst) node-index pairs; negative indices are ignored.
pub fn inherit_crossed_directions(nodes: &mut [CNode], ends: &[(i64, i64)]) {
    fn ancestors(nodes: &[CNode], i: usize) -> Vec<usize> {
        let mut set = Vec::new();
        let mut p = nodes[i].parent;
        while p >= 0 && !set.contains(&(p as usize)) {
            set.push(p as usize);
            p = nodes[p as usize].parent;
        }
        set
    }
    for &(src, dst) in ends {
        if src < 0 || dst < 0 || src == dst {
            continue;
        }
        let a = ancestors(nodes, src as usize);
        let b = ancestors(nodes, dst as usize);
        for &g in &a {
            if !b.contains(&g) {
                nodes[g].dir = None;
            }
        }
        for &g in &b {
            if !a.contains(&g) {
                nodes[g].dir = None;
            }
        }
    }
}

/// Moves every node, route and label by (`ox`, `oy`).
pub fn shift_layout(nodes: &mut [CNode], edges: &mut [CEdge], ox: f64, oy: f64) {
    for c in nodes.iter_mut() {
        c.x += ox;
        c.y += oy;
    }
    for e in edges.iter_mut() {
        for k in (0..e.route.len()).step_by(3) {
            e.route[k] += ox;
            e.route[k + 1] += oy;
        }
        e.label_x += ox;
        e.label_y += oy;
    }
}

fn start_side(dir: Dir) -> Side {
    match dir {
        Dir::Tb => Side::Top,
        Dir::Bt => Side::Bottom,
        Dir::Lr => Side::Left,
        Dir::Rl => Side::Right,
    }
}

fn opposite(side: Side) -> Side {
    match (side as u8 + 2) & 3 {
        0 => Side::Top,
        1 => Side::Right,
        2 => Side::Bottom,
        _ => Side::Left,
    }
}

fn endpoint_below(item: usize, e: &CEdge, out: bool) -> bool {
    (if out { e.src } else { e.dst }) != item
}

/// State of the flat order-only layout used to coordinate node and port order.
struct FlatInfo {
    ledge_of: Vec<i32>,
    ledges: Vec<LEdge>,
    last: Vec<i32>,
}

/// Order outgoing ports at the group's last rank; break ties using the next rank.
fn far_hint(key: &[f64], flat: &FlatInfo, level: &Level, port: &PortEdge, edges: &[CEdge]) -> f64 {
    let le = flat.ledge_of[port.e];
    if le < 0 || level.id < 0 || !port.out || port.side != opposite(start_side(level.dir)) {
        return f64::NAN;
    }
    let points = &flat.ledges[le as usize].points;
    let last = flat.last[level.id as usize] as f64;
    let mut inside = key[edges[port.e].src];
    let mut outside = 0.0;
    let mut k = 0;
    while k < points.len() {
        if points[k] == last {
            inside = points[k + 1];
        }
        if points[k] == last + 1.0 {
            outside = points[k + 1];
        }
        k += 2;
    }
    inside + outside * 1e-6
}

struct Built {
    lnodes: Vec<LNode>,
    ledges: Vec<LEdge>,
    dummies: Vec<i32>,
}

#[allow(clippy::too_many_arguments)]
fn build(
    level: &Level,
    order: &[Level],
    level_of: &[i32],
    nodes: &[CNode],
    edges: &[CEdge],
    sized: bool,
    keyed: bool,
    key: &[f64],
    flat_info: Option<&FlatInfo>,
    local: &mut [i32],
) -> Built {
    let vertical = level.dir == Dir::Tb || level.dir == Dir::Bt;
    let start = start_side(level.dir);
    let mut lnodes: Vec<LNode> = Vec::new();
    let mut ledges: Vec<LEdge> = Vec::new();
    for (i, &item) in level.items.iter().enumerate() {
        local[item] = i as i32;
        let node = &nodes[item];
        let mut ln = if sized {
            lnode(
                if vertical { node.w } else { node.h },
                if vertical { node.h } else { node.w },
            )
        } else {
            lnode(0.0, 0.0)
        };
        ln.span = if node.is_group {
            js_min(node.span, ln.w - 2.0 * node.pad_x)
        } else {
            node.span
        };
        ln.key = if keyed { key[item] } else { f64::NAN };
        lnodes.push(ln);
    }
    let held = |item: usize, ei: usize, out: bool| {
        nodes[item].is_group && endpoint_below(item, &edges[ei], out)
    };
    let offset = |item: usize, ei: usize, out: bool| -> f64 {
        if !sized || !nodes[item].is_group || !endpoint_below(item, &edges[ei], out) {
            0.0
        } else {
            let ci = level_of[item + 1] as usize;
            let port = &order[ci].ports[order[ci].port_of[&(ei * 2 + if out { 0 } else { 1 })]];
            if vertical {
                port.px - nodes[item].w / 2.0
            } else {
                port.py - nodes[item].h / 2.0
            }
        }
    };
    for le in &level.edges {
        let e = &edges[le.e];
        let mut edge = ledge(
            local[le.a] as usize,
            local[le.b] as usize,
            e.minlen,
            0.0,
            0.0,
        );
        if sized {
            edge.label_w = if vertical { e.label_w } else { e.label_h };
            edge.label_h = if vertical { e.label_h } else { e.label_w };
            edge.tail_dx = offset(le.a, le.e, true);
            edge.head_dx = offset(le.b, le.e, false);
            edge.tail_fixed = held(le.a, le.e, true);
            edge.head_fixed = held(le.b, le.e, false);
        }
        ledges.push(edge);
    }
    let mut dummies = vec![-1i32; level.ports.len()];
    for (i, port) in level.ports.iter().enumerate() {
        if port.side == start || port.side == opposite(start) {
            let d = lnodes.len();
            let mut ln = lnode_with_kind(
                0.0,
                0.0,
                if port.side == start {
                    Kind::StartPort
                } else {
                    Kind::EndPort
                },
            );
            ln.key = if keyed {
                key[if port.out {
                    edges[port.e].dst
                } else {
                    edges[port.e].src
                }]
            } else {
                f64::NAN
            };
            ln.hint = match flat_info {
                Some(flat) if port.hint.is_nan() && keyed => {
                    far_hint(key, flat, level, port, edges)
                }
                _ => port.hint,
            };
            lnodes.push(ln);
            dummies[i] = d as i32;
            let mut edge = if port.out {
                ledge(local[port.inner] as usize, d, 1, 0.0, 0.0)
            } else {
                ledge(d, local[port.inner] as usize, 1, 0.0, 0.0)
            };
            if port.out {
                edge.tail_dx = offset(port.inner, port.e, true);
                edge.tail_fixed = held(port.inner, port.e, true);
            } else {
                edge.head_dx = offset(port.inner, port.e, false);
                edge.head_fixed = held(port.inner, port.e, false);
            }
            ledges.push(edge);
        } else {
            lnodes[local[port.inner] as usize].pin =
                if port.side == Side::Top || port.side == Side::Left {
                    -1
                } else {
                    1
                };
        }
    }
    Built {
        lnodes,
        ledges,
        dummies,
    }
}

struct CacheEntry {
    given: Vec<f64>,
    lnodes: Vec<LNode>,
    ledges: Vec<LEdge>,
    size: LayeredResult,
}

/// JS `Object.is`: -0 differs from +0, NaN equals NaN.
fn object_is(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// Reuse unchanged levels across layout attempts.
fn lay_out<'c>(
    laid: &'c mut HashMap<i32, Vec<CacheEntry>>,
    ordered: bool,
    opt: &LayeredOptions,
    level_id: i32,
    mut lnodes: Vec<LNode>,
    mut ledges: Vec<LEdge>,
) -> &'c CacheEntry {
    if ordered {
        let mut given: Vec<f64> = Vec::new();
        for ln in &lnodes {
            given.push(ln.w);
            given.push(ln.h);
            given.push(ln.kind as u8 as f64);
            given.push(ln.pin as f64);
            given.push(ln.hint);
            given.push(ln.key);
            given.push(ln.span);
        }
        for le in &ledges {
            given.push(le.tail as f64);
            given.push(le.head as f64);
            given.push(le.minlen as f64);
            given.push(le.label_w);
            given.push(le.label_h);
            given.push(le.tail_dx);
            given.push(le.head_dx);
            given.push(if le.tail_fixed { 1.0 } else { 0.0 });
            given.push(if le.head_fixed { 1.0 } else { 0.0 });
        }
        let past = laid.entry(level_id).or_default();
        let mut hit = None;
        for (idx, p) in past.iter().enumerate() {
            if p.given.len() == given.len()
                && p.given
                    .iter()
                    .zip(given.iter())
                    .all(|(&a, &b)| object_is(a, b))
            {
                hit = Some(idx);
                break;
            }
        }
        if let Some(idx) = hit {
            return &past[idx];
        }
        let size = layered(&mut lnodes, &mut ledges, opt);
        past.push(CacheEntry {
            given,
            lnodes,
            ledges,
            size,
        });
        past.last().unwrap()
    } else {
        let size = layered(&mut lnodes, &mut ledges, opt);
        let past = laid.entry(level_id).or_default();
        past.push(CacheEntry {
            given: Vec::new(),
            lnodes,
            ledges,
            size,
        });
        past.last().unwrap()
    }
}

#[allow(clippy::too_many_arguments)]
fn place(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    order: &mut [Level],
    level_of: &[i32],
    keyed: bool,
    key: &[f64],
    flat_info: Option<&FlatInfo>,
    laid: &mut HashMap<i32, Vec<CacheEntry>>,
    ordered: bool,
    opt: &LayeredOptions,
    local: &mut [i32],
    total: &mut CompoundResult,
) {
    // Rank parents first to determine which group sides edges cross.
    for q in 0..order.len() {
        for pi in 0..order[q].ports.len() {
            let (inner, e, out, side) = {
                let p = &order[q].ports[pi];
                (p.inner, p.e, p.out, p.side)
            };
            if nodes[inner].is_group && endpoint_below(inner, &edges[e], out) {
                let ci = level_of[inner + 1] as usize;
                let sub = order[ci].port_of[&(e * 2 + if out { 0 } else { 1 })];
                order[ci].ports[sub].side = side;
            }
        }
        if order[q].edges.is_empty() {
            continue;
        }
        let mut needed = false;
        for le in &order[q].edges {
            let e = &edges[le.e];
            if (nodes[le.a].is_group && e.src != le.a) || (nodes[le.b].is_group && e.dst != le.b) {
                needed = true;
            }
        }
        if !needed {
            continue;
        }
        let built = {
            let o: &[Level] = order;
            build(
                &o[q], o, level_of, nodes, edges, false, keyed, key, flat_info, local,
            )
        };
        let mut lnodes = built.lnodes;
        let mut ledges = built.ledges;
        orient(&lnodes, &mut ledges);
        rank(&mut lnodes, &ledges, 1);
        let start = start_side(order[q].dir);
        for i in 0..order[q].edges.len() {
            let le = order[q].edges[i];
            let e = &edges[le.e];
            let a_above = !ledges[i].reversed;
            if nodes[le.a].is_group && e.src != le.a {
                let ci = level_of[le.a + 1] as usize;
                let sub = order[ci].port_of[&(le.e * 2)];
                order[ci].ports[sub].side = if a_above { opposite(start) } else { start };
            }
            if nodes[le.b].is_group && e.dst != le.b {
                let ci = level_of[le.b + 1] as usize;
                let sub = order[ci].port_of[&(le.e * 2 + 1)];
                order[ci].ports[sub].side = if a_above { start } else { opposite(start) };
            }
        }
    }

    // Lay out children first so their sizes are known.
    for q in (0..order.len()).rev() {
        let level_id = order[q].id;
        let level_dir = order[q].dir;
        let has_group = level_id >= 0;
        let vertical = level_dir == Dir::Tb || level_dir == Dir::Bt;
        let flip = level_dir == Dir::Bt || level_dir == Dir::Rl;
        let built = {
            let o: &[Level] = order;
            build(
                &o[q], o, level_of, nodes, edges, true, keyed, key, flat_info, local,
            )
        };
        let dummies = built.dummies;
        let entry = lay_out(laid, ordered, opt, level_id, built.lnodes, built.ledges);
        let size_w = entry.size.width;
        let size_h = entry.size.height;
        let content_w = if vertical { size_w } else { size_h };
        let content_h = if vertical { size_h } else { size_w };
        let (pad_x, pad_top, pad_bottom, min_w) = if has_group {
            let g = &nodes[level_id as usize];
            (g.pad_x, g.pad_top, g.pad_bottom, g.min_w)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let box_w = js_max(content_w + 2.0 * pad_x, if has_group { min_w } else { 0.0 });
        let box_h = content_h + pad_top + (if has_group { pad_bottom } else { 0.0 });
        let off_x = (box_w - content_w) / 2.0;
        let off_y = pad_top;
        let tx = |lx: f64, ly: f64| {
            off_x
                + (if vertical {
                    lx
                } else if flip {
                    size_h - ly
                } else {
                    ly
                })
        };
        let ty = |lx: f64, ly: f64| {
            off_y
                + (if vertical {
                    if flip { size_h - ly } else { ly }
                } else {
                    lx
                })
        };
        let axis = if vertical { 0.0 } else { 1.0 };
        let convert = |points: &[f64]| -> Vec<f64> {
            let mut out = Vec::new();
            let mut i = 0;
            while i < points.len() {
                out.push(tx(points[i], points[i + 1]));
                out.push(ty(points[i], points[i + 1]));
                out.push(axis);
                i += 2;
            }
            out
        };

        for i in 0..order[q].items.len() {
            let item = order[q].items[i];
            nodes[item].x = tx(entry.lnodes[i].x, entry.lnodes[i].y);
            nodes[item].y = ty(entry.lnodes[i].x, entry.lnodes[i].y);
        }
        for i in 0..order[q].edges.len() {
            let le_e = order[q].edges[i].e;
            let edge = &entry.ledges[i];
            let conv = convert(&edge.points);
            order[q].routes.insert(le_e, conv);
            let e = &mut edges[le_e];
            if e.label_w > 0.0 {
                e.label_x = tx(edge.label_x, edge.label_y);
                e.label_y = ty(edge.label_x, edge.label_y);
            }
        }
        let mut k = order[q].edges.len();
        for i in 0..order[q].ports.len() {
            let (port_e, port_inner, port_out, port_side) = {
                let p = &order[q].ports[i];
                (p.e, p.inner, p.out, p.side)
            };
            if dummies[i] >= 0 {
                let route = convert(&entry.ledges[k].points);
                k += 1;
                let at = if port_out { route.len() - 3 } else { 0 };
                let mut bx = route[at];
                let mut by = route[at + 1];
                match port_side {
                    Side::Top => by = 0.0,
                    Side::Bottom => by = box_h,
                    Side::Left => bx = 0.0,
                    Side::Right => bx = box_w,
                }
                let route = if port_out {
                    let mut r = route;
                    r.push(bx);
                    r.push(by);
                    r.push(axis);
                    r
                } else {
                    let mut r = vec![bx, by, axis];
                    r.extend(route);
                    r
                };
                let p = &mut order[q].ports[i];
                p.px = bx;
                p.py = by;
                p.route = route;
                continue;
            }
            let item = &nodes[port_inner];
            let (item_w, item_h) = (item.w, item.h);
            let mut ix = item.x;
            let mut iy = item.y;
            if item.is_group && endpoint_below(port_inner, &edges[port_e], port_out) {
                let ci = level_of[port_inner + 1] as usize;
                let sub = order[ci].port_of[&(port_e * 2 + if port_out { 0 } else { 1 })];
                ix += order[ci].ports[sub].px - item_w / 2.0;
                iy += order[ci].ports[sub].py - item_h / 2.0;
            } else if port_side == Side::Top {
                iy -= item_h / 2.0;
            } else if port_side == Side::Bottom {
                iy += item_h / 2.0;
            } else if port_side == Side::Left {
                ix -= item_w / 2.0;
            } else {
                ix += item_w / 2.0;
            }
            let mut bx = ix;
            let mut by = iy;
            match port_side {
                Side::Top => by = 0.0,
                Side::Bottom => by = box_h,
                Side::Left => bx = 0.0,
                Side::Right => bx = box_w,
            }
            let a = if port_side == Side::Top || port_side == Side::Bottom {
                0.0
            } else {
                1.0
            };
            let route = if port_out {
                vec![ix, iy, a, bx, by, a]
            } else {
                vec![bx, by, a, ix, iy, a]
            };
            let p = &mut order[q].ports[i];
            p.px = bx;
            p.py = by;
            p.route = route;
        }

        if has_group {
            nodes[level_id as usize].w = box_w;
            nodes[level_id as usize].h = box_h;
        } else {
            *total = CompoundResult {
                width: box_w,
                height: box_h,
            };
        }
    }

    for q in 0..order.len() {
        let ox = order[q].x;
        let oy = order[q].y;
        for i in 0..order[q].items.len() {
            let item = order[q].items[i];
            nodes[item].x += ox;
            nodes[item].y += oy;
            if nodes[item].is_group {
                let ci = level_of[item + 1] as usize;
                order[ci].x = nodes[item].x - nodes[item].w / 2.0;
                order[ci].y = nodes[item].y - nodes[item].h / 2.0;
            }
        }
    }

    fn append(route: &mut Vec<f64>, part: &[f64], ox: f64, oy: f64) {
        let mut i = 0;
        while i < part.len() {
            let x = part[i] + ox;
            let y = part[i + 1] + oy;
            let len = route.len();
            if len >= 3 && (route[len - 3] - x).abs() < 0.01 && (route[len - 2] - y).abs() < 0.01 {
                i += 3;
                continue;
            }
            route.push(x);
            route.push(y);
            route.push(part[i + 2]);
            i += 3;
        }
    }

    for q in 0..order.len() {
        for li in 0..order[q].edges.len() {
            let le = order[q].edges[li];
            let level_id = order[q].id;
            let mut route: Vec<f64> = Vec::new();
            let mut outward: Vec<usize> = Vec::new();
            let mut item = edges[le.e].src;
            while nodes[item].parent != level_id {
                outward.push(level_of[(nodes[item].parent + 1) as usize] as usize);
                item = nodes[item].parent as usize;
            }
            for &lv in &outward {
                let sub = order[lv].port_of[&(le.e * 2)];
                let port_route = order[lv].ports[sub].route.clone();
                append(&mut route, &port_route, order[lv].x, order[lv].y);
            }
            let main_route = order[q].routes[&le.e].clone();
            append(&mut route, &main_route, order[q].x, order[q].y);
            let mut inward: Vec<usize> = Vec::new();
            let mut item = edges[le.e].dst;
            while nodes[item].parent != level_id {
                inward.push(level_of[(nodes[item].parent + 1) as usize] as usize);
                item = nodes[item].parent as usize;
            }
            for &lv in inward.iter().rev() {
                let sub = order[lv].port_of[&(le.e * 2 + 1)];
                let port_route = order[lv].ports[sub].route.clone();
                append(&mut route, &port_route, order[lv].x, order[lv].y);
            }
            let e = &mut edges[le.e];
            e.route = route;
            if e.label_w > 0.0 {
                e.label_x += order[q].x;
                e.label_y += order[q].y;
            }
        }
    }
}

fn descend(
    from: usize,
    order: &mut Vec<Level>,
    level_of: &mut [i32],
    nodes: &[CNode],
    children: &[Vec<usize>],
    placed: &mut [u8],
    depth: &mut [i32],
) {
    let mut q = from;
    while q < order.len() {
        let level_id = order[q].id;
        let level_dir = order[q].dir;
        let len = order[q].items.len();
        for ii in 0..len {
            let item = order[q].items[ii];
            placed[item] = 1;
            depth[item] = if level_id < 0 {
                0
            } else {
                depth[level_id as usize] + 1
            };
            if nodes[item].is_group {
                level_of[item + 1] = order.len() as i32;
                let mut child = Level::new(item as i32, nodes[item].dir.unwrap_or(level_dir));
                child.items = children[item].clone();
                order.push(child);
            }
        }
        q += 1;
    }
}

/// Lays out a graph whose nodes may be nested in groups.
pub fn compound_layout(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    root_dir: Dir,
    opt: &LayeredOptions,
) -> CompoundResult {
    let n = nodes.len();
    let mut level_of = vec![-1i32; n + 1];
    let mut order: Vec<Level> = Vec::new();
    level_of[0] = 0;
    order.push(Level::new(-1, root_dir));

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut root_items: Vec<usize> = Vec::new();
    for i in 0..n {
        let p = nodes[i].parent;
        if p >= 0 && (p as usize) < n && p as usize != i && nodes[p as usize].is_group {
            children[p as usize].push(i);
        } else {
            nodes[i].parent = -1;
            root_items.push(i);
        }
    }
    order[0].items = root_items;
    let mut depth = vec![0i32; n];
    let mut placed = vec![0u8; n];
    descend(
        0,
        &mut order,
        &mut level_of,
        nodes,
        &children,
        &mut placed,
        &mut depth,
    );
    // Groups that contain each other are unreachable from the root; lift them out.
    for i in 0..n {
        if placed[i] != 0 {
            continue;
        }
        let former = nodes[i].parent as usize;
        children[former].retain(|&c| c != i);
        nodes[i].parent = -1;
        order[0].items.push(i);
        placed[i] = 1;
        depth[i] = 0;
        if nodes[i].is_group {
            let from = order.len();
            level_of[i + 1] = order.len() as i32;
            let mut child = Level::new(i as i32, nodes[i].dir.unwrap_or(root_dir));
            child.items = children[i].clone();
            order.push(child);
            descend(
                from,
                &mut order,
                &mut level_of,
                nodes,
                &children,
                &mut placed,
                &mut depth,
            );
        }
    }

    for q in (1..order.len()).rev() {
        let mut best: Option<i32> = None;
        for &item in &order[q].items {
            let s = nodes[item].seq;
            if best.is_none_or(|b| s < b) {
                best = Some(s);
            }
        }
        if let Some(s) = best {
            nodes[order[q].id as usize].seq = s;
        }
    }
    {
        let nodes_ref: &[CNode] = nodes;
        for level in order.iter_mut() {
            level
                .items
                .sort_by(|&a, &b| (nodes_ref[a].seq, a).cmp(&(nodes_ref[b].seq, b)));
        }
    }

    // Every group border an edge crosses costs a port. Past the budget, an edge is drawn between
    // the groups that hold its ends, at the level they share.
    let mut ports = 0i32;
    for e in edges.iter_mut() {
        let mut a = e.src;
        let mut b = e.dst;
        let mut crossed = 0i32;
        while depth[a] > depth[b] {
            a = nodes[a].parent as usize;
            crossed += 1;
        }
        while depth[b] > depth[a] {
            b = nodes[b].parent as usize;
            crossed += 1;
        }
        while a != b && nodes[a].parent != nodes[b].parent {
            a = nodes[a].parent as usize;
            b = nodes[b].parent as usize;
            crossed += 2;
        }
        if a == b {
            continue;
        }
        if ports + crossed > MAX_PORTS {
            e.src = a;
            e.dst = b;
        } else {
            ports += crossed;
        }
    }

    let mut loops: Vec<usize> = Vec::new();
    let mut stray: Vec<usize> = Vec::new();
    for (ei, e) in edges.iter_mut().enumerate() {
        e.route = Vec::new();
        if e.src == e.dst {
            loops.push(ei);
            continue;
        }
        let mut a = e.src;
        let mut b = e.dst;
        let mut a_path: Vec<usize> = Vec::new();
        let mut b_path: Vec<usize> = Vec::new();
        while depth[a] > depth[b] {
            a_path.push(a);
            a = nodes[a].parent as usize;
        }
        while depth[b] > depth[a] {
            b_path.push(b);
            b = nodes[b].parent as usize;
        }
        if a == b {
            stray.push(ei);
            continue;
        }
        while nodes[a].parent != nodes[b].parent {
            a_path.push(a);
            b_path.push(b);
            a = nodes[a].parent as usize;
            b = nodes[b].parent as usize;
        }
        let li = level_of[(nodes[a].parent + 1) as usize] as usize;
        order[li].edges.push(LevelEdge { e: ei, a, b });
        for (path, out) in [(&a_path, true), (&b_path, false)] {
            for &inner in path {
                let l = level_of[(nodes[inner].parent + 1) as usize] as usize;
                order[l].ports.push(PortEdge {
                    e: ei,
                    inner,
                    out,
                    side: Side::Top,
                    hint: f64::NAN,
                    px: 0.0,
                    py: 0.0,
                    route: Vec::new(),
                });
                let idx = order[l].ports.len() - 1;
                order[l]
                    .port_of
                    .insert(ei * 2 + if out { 0 } else { 1 }, idx);
            }
        }
    }

    let mut local = vec![0i32; n];

    let ordered = ports > 1 && ports <= MAX_ORDERED_PORTS && edges.len() <= MAX_ORDERED_EDGES;

    // Use a flat layout to coordinate node and port order across groups.
    let mut key = vec![f64::NAN; n];
    let mut flat_crossings = 0.0f64;
    let mut flat_info: Option<FlatInfo> = None;
    let mut flat = order.len() > 1 && ordered;
    for level in &order {
        if level.dir != root_dir {
            flat = false;
        }
    }
    if flat {
        let vertical = root_dir == Dir::Tb || root_dir == Dir::Bt;
        let mut leaf = vec![-1i32; n];
        let mut group = vec![-1i32; n];
        let mut lnodes: Vec<LNode> = Vec::new();
        let mut of: Vec<i32> = Vec::new();
        let mut parent: Vec<i32> = Vec::new();
        for i in 0..n {
            if !nodes[i].is_group {
                continue;
            }
            group[i] = parent.len() as i32;
            parent.push(-1);
        }
        for i in 0..n {
            let p = nodes[i].parent;
            if nodes[i].is_group {
                parent[group[i] as usize] = if p >= 0 { group[p as usize] } else { -1 };
            } else {
                leaf[i] = lnodes.len() as i32;
                lnodes.push(lnode(
                    if vertical { nodes[i].w } else { nodes[i].h },
                    if vertical { nodes[i].h } else { nodes[i].w },
                ));
                of.push(if p >= 0 { group[p as usize] } else { -1 });
            }
        }
        let mut ledges: Vec<LEdge> = Vec::new();
        let mut ledge_of = vec![-1i32; edges.len()];
        for (ei, e) in edges.iter().enumerate() {
            if e.src == e.dst || leaf[e.src] < 0 || leaf[e.dst] < 0 {
                continue;
            }
            ledge_of[ei] = ledges.len() as i32;
            ledges.push(ledge(
                leaf[e.src] as usize,
                leaf[e.dst] as usize,
                e.minlen,
                if vertical { e.label_w } else { e.label_h },
                if vertical { e.label_h } else { e.label_w },
            ));
        }
        let mut flat_opt = opt.clone();
        flat_opt.groups = Some(Groups { of, parent });
        flat_opt.order_only = true;
        let flat_layout = layered(&mut lnodes, &mut ledges, &flat_opt);
        flat_crossings = js_min(
            flat_layout.crossings.unwrap_or(0) as f64,
            flat_layout.declared.unwrap_or(0) as f64,
        );
        let mut sum = vec![0.0f64; n];
        let mut count = vec![0i32; n];
        // Last rank occupied by each group.
        let mut last = vec![-1i32; n];
        for i in 0..n {
            if leaf[i] < 0 {
                continue;
            }
            key[i] = lnodes[leaf[i] as usize].x;
            let mut p = nodes[i].parent;
            while p >= 0 {
                let pu = p as usize;
                sum[pu] += key[i];
                count[pu] += 1;
                last[pu] = last[pu].max(lnodes[leaf[i] as usize].rank);
                p = nodes[pu].parent;
            }
        }
        for i in 0..n {
            if count[i] > 0 {
                key[i] = sum[i] / count[i] as f64;
            }
        }
        flat_info = Some(FlatInfo {
            ledge_of,
            ledges,
            last,
        });
    }

    let mut laid: HashMap<i32, Vec<CacheEntry>> = HashMap::new();
    let mut total = CompoundResult {
        width: 0.0,
        height: 0.0,
    };
    // The flat layout ignores group boxes, so independent ordering may yield fewer crossings.
    let style = style_of(opt);
    let mut keyed = flat;
    place(
        nodes,
        edges,
        &mut order,
        &level_of,
        keyed,
        &key,
        flat_info.as_ref(),
        &mut laid,
        ordered,
        opt,
        &mut local,
        &mut total,
    );
    let mut crossings = -1i32;
    if flat {
        crossings = route_crossings(nodes, edges, style);
        if crossings as f64 > flat_crossings * FLAT_SLACK + FLAT_SPARE {
            let first = snapshot(nodes, edges, &order, total);
            keyed = false;
            place(
                nodes,
                edges,
                &mut order,
                &level_of,
                keyed,
                &key,
                flat_info.as_ref(),
                &mut laid,
                ordered,
                opt,
                &mut local,
                &mut total,
            );
            let own = route_crossings(nodes, edges, style);
            if own >= crossings {
                keyed = true;
                total = restore(&first, nodes, edges, &mut order);
            } else {
                crossings = own;
            }
        }
    }

    // Refine port order using routes outside each group. Skip this if independent ordering won;
    // it rarely helps enough to justify another layout.
    if keyed == flat && ordered {
        let mut again = false;
        for level in order.iter_mut() {
            if level.id < 0 {
                continue;
            }
            let box_id = level.id as usize;
            let vertical = level.dir == Dir::Tb || level.dir == Dir::Bt;
            let end = opposite(start_side(level.dir));
            let mut seen: Vec<[f64; 2]> = Vec::new();
            for pi in 0..level.ports.len() {
                let (port_e, port_out, port_side, port_px, port_py) = {
                    let p = &level.ports[pi];
                    (p.e, p.out, p.side, p.px, p.py)
                };
                if port_side != end {
                    continue;
                }
                // Skip the straight run out of the port to find where the edge turns.
                let route = &edges[port_e].route;
                let bx = level.x + port_px;
                let by = level.y + port_py;
                let mut at: i64 = -1;
                let mut k = 0;
                while k < route.len() && (at < 0 || port_out) {
                    if (route[k] - bx).abs() < 0.01 && (route[k + 1] - by).abs() < 0.01 {
                        at = k as i64;
                    }
                    k += 3;
                }
                if at < 0 {
                    continue;
                }
                let a = if vertical { 0usize } else { 1 };
                let at = at as usize;
                let mut next = if port_out {
                    at as i64 + 3
                } else {
                    at as i64 - 3
                };
                while next >= 0
                    && (next as usize) < route.len()
                    && (route[next as usize + a] - route[at + a]).abs() < IN_LINE
                {
                    next += if port_out { 3 } else { -3 };
                }
                if next < 0 || next as usize >= route.len() {
                    continue;
                }
                let hint = route[next as usize + a]
                    - if vertical {
                        nodes[box_id].x - nodes[box_id].w / 2.0
                    } else {
                        nodes[box_id].y - nodes[box_id].h / 2.0
                    };
                level.ports[pi].hint = hint;
                seen.push([if vertical { port_px } else { port_py }, hint]);
            }
            seen.sort_by(|p, q| p[0].partial_cmp(&q[0]).unwrap_or(Ordering::Equal));
            for i in 1..seen.len() {
                if seen[i - 1][1] > seen[i][1] {
                    again = true;
                }
            }
        }
        if again {
            let before = if crossings >= 0 {
                crossings
            } else {
                route_crossings(nodes, edges, style)
            };
            if before > 0 {
                let first = snapshot(nodes, edges, &order, total);
                place(
                    nodes,
                    edges,
                    &mut order,
                    &level_of,
                    keyed,
                    &key,
                    flat_info.as_ref(),
                    &mut laid,
                    ordered,
                    opt,
                    &mut local,
                    &mut total,
                );
                if route_crossings(nodes, edges, style) >= before {
                    total = restore(&first, nodes, edges, &mut order);
                }
            }
        }
    }

    for &ei in &stray {
        let e = &edges[ei];
        let (ax, ay) = (nodes[e.src].x, nodes[e.src].y);
        let (bx, by) = (nodes[e.dst].x, nodes[e.dst].y);
        let e = &mut edges[ei];
        e.route = vec![ax, ay, 0.0, bx, by, 0.0];
        e.label_x = (ax + bx) / 2.0;
        e.label_y = (ay + by) / 2.0;
    }
    for &ei in &loops {
        let e = &edges[ei];
        let label_x = nodes[e.src].x + nodes[e.src].w / 2.0 + 28.0 + e.label_w / 2.0;
        let label_y = nodes[e.src].y;
        let e = &mut edges[ei];
        e.label_x = label_x;
        e.label_y = label_y;
    }

    total
}
