//! Port of Pele `src/layout/layered.ts`: layered (Sugiyama-style) layout of one
//! flat graph. Ranks run down the y axis; callers rotate the result for other
//! directions.
#![allow(clippy::needless_range_loop)]

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Node role in the layered graph.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Node = 0,
    Dummy = 1,
    Label = 2,
    StartPort = 3,
    EndPort = 4,
}

/// A node of the flat graph. `x`/`y` (center) and `rank` are outputs.
#[derive(Clone, Debug)]
pub struct LNode {
    pub w: f64,
    pub h: f64,
    pub kind: Kind,
    /// -1 or 1 pins the node to the start or end of its rank; 0 is free.
    pub pin: i32,
    /// Port's cross-flow destination; NaN if unknown.
    pub hint: f64,
    /// Initial cross-flow position; NaN if unknown.
    pub key: f64,
    /// How much of the side that edges meet may be shared out between them;
    /// 0 keeps them all at its middle.
    pub span: f64,
    pub x: f64,
    pub y: f64,
    pub rank: i32,
}

pub fn lnode(w: f64, h: f64) -> LNode {
    lnode_with_kind(w, h, Kind::Node)
}

pub fn lnode_with_kind(w: f64, h: f64, kind: Kind) -> LNode {
    LNode {
        w,
        h,
        kind,
        pin: 0,
        hint: f64::NAN,
        key: f64::NAN,
        span: 0.0,
        x: 0.0,
        y: 0.0,
        rank: 0,
    }
}

/// An edge of the flat graph. `reversed`, `points` (x/y pairs in drawing
/// order, tail to head), `label_x`/`label_y` and the resolved `tail_dx`/
/// `head_dx` are outputs.
#[derive(Clone, Debug)]
pub struct LEdge {
    pub tail: usize,
    pub head: usize,
    pub minlen: i32,
    pub label_w: f64,
    pub label_h: f64,
    pub tail_dx: f64,
    pub head_dx: f64,
    pub tail_fixed: bool,
    pub head_fixed: bool,
    pub reversed: bool,
    pub points: Vec<f64>,
    pub label_x: f64,
    pub label_y: f64,
}

pub fn ledge(tail: usize, head: usize, minlen: i32, label_w: f64, label_h: f64) -> LEdge {
    LEdge {
        tail,
        head,
        minlen,
        label_w,
        label_h,
        tail_dx: 0.0,
        head_dx: 0.0,
        tail_fixed: false,
        head_fixed: false,
        reversed: false,
        points: Vec::new(),
        label_x: 0.0,
        label_y: 0.0,
    }
}

/// Group contiguity constraints: `of` maps nodes to groups, `parent` maps
/// groups to parents. Both use -1 for none.
#[derive(Clone, Debug)]
pub struct Groups {
    pub of: Vec<i32>,
    pub parent: Vec<i32>,
}

#[derive(Clone, Debug, Default)]
pub struct LayeredOptions {
    pub node_sep: f64,
    pub edge_sep: f64,
    pub rank_sep: f64,
    pub port_sep: f64,
    /// Route edges at right angles, each on a track of its own across the gap
    /// between two ranks.
    pub tracks: bool,
    /// Draw every edge straight from point to point.
    pub straight: bool,
    /// The caller sets the ends of the edges on one side of a node apart
    /// itself.
    pub apart: bool,
    /// The room that the marker at the head of an edge takes.
    pub head_room: f64,
    /// Keep each group contiguous within ranks.
    pub groups: Option<Groups>,
    /// Compute cross-flow positions in `x` without full routing.
    pub order_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LayeredResult {
    pub width: f64,
    pub height: f64,
    /// With `order_only`: final crossings and crossings before grouping or
    /// reordering.
    pub crossings: Option<i32>,
    pub declared: Option<i32>,
}

/// Lays out one flat graph. See the module docs and Pele's `layered.ts`.
pub fn layered(nodes: &mut [LNode], edges: &mut [LEdge], opt: &LayeredOptions) -> LayeredResult {
    let real = nodes.len();
    if real == 0 {
        return LayeredResult::default();
    }
    let m = edges.len();
    if real == 1 && m == 0 && nodes[0].kind == Kind::Node {
        let node = &mut nodes[0];
        node.rank = 0;
        node.x = node.w / 2.0;
        node.y = node.h / 2.0;
        return LayeredResult {
            width: node.w,
            height: node.h,
            ..Default::default()
        };
    }

    // Every edge gets a middle rank of its own when labels or parallel edges need the room.
    let mut step = 1i32;
    if m > 0 {
        let mut seen = HashSet::new();
        for e in edges.iter() {
            let a = e.tail.min(e.head);
            let b = e.tail.max(e.head);
            let key = a * real + b;
            if e.label_w > 0.0 || seen.contains(&key) {
                step = 2;
                break;
            }
            seen.insert(key);
        }
    }

    orient(nodes, edges);
    rank(nodes, edges, step);

    let mut span = vec![0i32; m];
    let mut dummies: i32 = 0;
    for ei in 0..m {
        let e = &edges[ei];
        span[ei] = (nodes[e.head].rank - nodes[e.tail].rank).abs();
        if span[ei] > 1 {
            dummies += span[ei] - 1;
        }
    }
    let mut direct = vec![0u8; m];
    if dummies > MAX_DUMMIES {
        let mut longest: Vec<usize> = (0..m).filter(|&ei| span[ei] > 1).collect();
        longest.sort_by(|&a, &b| span[b].cmp(&span[a]).then(a.cmp(&b)));
        for &ei in &longest {
            if dummies <= MAX_DUMMIES {
                break;
            }
            direct[ei] = 1;
            dummies -= span[ei] - 1;
        }
    }

    let n = (real as i32 + dummies) as usize;
    let mut w = vec![0.0f64; n];
    let mut h = vec![0.0f64; n];
    let mut kind = vec![0u8; n];
    let mut rank_of = vec![0usize; n];
    let mut max_rank = 0i32;
    for i in 0..real {
        let node = &nodes[i];
        w[i] = node.w;
        h[i] = node.h;
        kind[i] = node.kind as u8;
        rank_of[i] = node.rank as usize;
        if node.rank > max_rank {
            max_rank = node.rank;
        }
    }
    let max_rank = max_rank as usize;

    // The graph that gets ordered and positioned: every edge cut into rank-to-rank segments.
    let mut segments = 0usize;
    for ei in 0..m {
        if direct[ei] == 0 {
            segments += span[ei] as usize;
        }
    }
    let mut ef = vec![0usize; segments];
    let mut et = vec![0usize; segments];
    let mut efd = vec![0.0f64; segments];
    let mut etd = vec![0.0f64; segments];
    let mut first_dummy = vec![-1i32; m];
    // Which way the edges with a label in each rank head: 1 down, 2 up, 3 both.
    let mut heads = vec![0u8; max_rank + 1];
    let mut label_node = vec![-1i32; m];
    let mut spans = false;
    for node in nodes.iter().take(real) {
        if node.span > 0.0 && node.kind == Kind::Node {
            spans = true;
        }
    }
    // What each segment's end is to the node it meets, for the ends that may move along the node's side.
    let mut efk_opt: Option<Vec<u8>> = if spans {
        Some(vec![0u8; segments])
    } else {
        None
    };
    let mut etk_opt: Option<Vec<u8>> = if spans {
        Some(vec![0u8; segments])
    } else {
        None
    };
    let mut first_seg = vec![-1i32; m];
    let mut last_seg = vec![-1i32; m];
    let mut key_arr = vec![f64::NAN; n];
    for i in 0..real {
        key_arr[i] = nodes[i].key;
    }
    let mut offsets = false;
    {
        let mut next = real;
        let mut ce = 0usize;
        for ei in 0..m {
            if direct[ei] != 0 {
                continue;
            }
            let e = &edges[ei];
            let a = if e.reversed { e.head } else { e.tail };
            let b = if e.reversed { e.tail } else { e.head };
            let a_dx = if e.reversed { e.head_dx } else { e.tail_dx };
            let b_dx = if e.reversed { e.tail_dx } else { e.head_dx };
            if a_dx != 0.0 || b_dx != 0.0 {
                offsets = true;
            }
            let ra = rank_of[a] as i32;
            let rb = rank_of[b] as i32;
            let mut label_rank = -1i32;
            if e.label_w > 0.0 {
                // The label goes halfway along; ties break toward the node the edge starts from.
                label_rank = ra + ((rb - ra) >> 1);
                if step == 2 && rb - ra >= 4 {
                    if label_rank & 1 == 1 {
                        label_rank += if e.reversed { 1 } else { -1 };
                    }
                } else if step == 2 && label_rank & 1 == 0 {
                    label_rank += if e.reversed { 1 } else { -1 };
                }
            }
            let mut prev = a;
            if rb - ra > 1 {
                first_dummy[ei] = next as i32;
            }
            first_seg[ei] = ce as i32;
            if let Some(efk) = efk_opt.as_mut()
                && ce < segments
                && !(if e.reversed {
                    e.head_fixed
                } else {
                    e.tail_fixed
                })
            {
                efk[ce] = if e.reversed { END_ARRIVES } else { END_LEAVES };
            }
            for r in (ra + 1)..rb {
                let d = next;
                next += 1;
                rank_of[d] = r as usize;
                key_arr[d] =
                    key_arr[a] + ((key_arr[b] - key_arr[a]) * (r - ra) as f64) / (rb - ra) as f64;
                if r == label_rank {
                    w[d] = e.label_w;
                    h[d] = e.label_h;
                    kind[d] = Kind::Label as u8;
                    label_node[ei] = d as i32;
                    heads[r as usize] |= if e.reversed { 2 } else { 1 };
                } else {
                    kind[d] = Kind::Dummy as u8;
                }
                // A self-loop's segment is past the typed arrays' length; JS drops the write.
                if ce < segments {
                    ef[ce] = prev;
                    et[ce] = d;
                    efd[ce] = if prev == a { a_dx } else { 0.0 };
                }
                ce += 1;
                prev = d;
            }
            if ce < segments {
                ef[ce] = prev;
                et[ce] = b;
                efd[ce] = if prev == a { a_dx } else { 0.0 };
                etd[ce] = b_dx;
                if let Some(etk) = etk_opt.as_mut()
                    && !(if e.reversed {
                        e.tail_fixed
                    } else {
                        e.head_fixed
                    })
                {
                    etk[ce] = if e.reversed { END_LEAVES } else { END_ARRIVES };
                }
            }
            last_seg[ei] = ce as i32;
            ce += 1;
        }
    }

    // Bends belong to the innermost group containing both edge endpoints.
    let mut grp: Option<Vec<i32>> = None;
    if let Some(groups) = &opt.groups {
        let of = &groups.of;
        let parent = &groups.parent;
        let mut g_arr = vec![0i32; n];
        g_arr[..real].copy_from_slice(&of[..real]);
        let depth = |mut gr: i32| -> i32 {
            let mut d = 0;
            while gr >= 0 {
                d += 1;
                gr = parent[gr as usize];
            }
            d
        };
        let lca = |mut x: i32, mut y: i32| -> i32 {
            let mut dx = depth(x);
            let mut dy = depth(y);
            while dx > dy {
                dx -= 1;
                x = parent[x as usize];
            }
            while dy > dx {
                dy -= 1;
                y = parent[y as usize];
            }
            while x != y {
                x = parent[x as usize];
                y = parent[y as usize];
            }
            x
        };
        for ei in 0..m {
            if first_dummy[ei] < 0 {
                continue;
            }
            let e = &edges[ei];
            let gr = lca(of[e.tail], of[e.head]);
            let end = first_dummy[ei] + span[ei] - 1;
            for d in first_dummy[ei]..end {
                g_arr[d as usize] = gr;
            }
        }
        grp = Some(g_arr);
    }

    let mut succ_start = vec![0usize; n + 1];
    let mut pred_start = vec![0usize; n + 1];
    for e in 0..segments {
        succ_start[ef[e] + 1] += 1;
        pred_start[et[e] + 1] += 1;
    }
    for i in 0..n {
        succ_start[i + 1] += succ_start[i];
        pred_start[i + 1] += pred_start[i];
    }
    let mut succ_e = vec![0usize; segments];
    let mut pred_e = vec![0usize; segments];
    {
        let mut sf = succ_start[..n].to_vec();
        let mut pf = pred_start[..n].to_vec();
        for e in 0..segments {
            succ_e[sf[ef[e]]] = e;
            sf[ef[e]] += 1;
            pred_e[pf[et[e]]] = e;
            pf[et[e]] += 1;
        }
    }

    let mut layer_start = vec![0usize; max_rank + 2];
    for &r in rank_of.iter() {
        layer_start[r + 1] += 1;
    }
    for r in 0..=max_rank {
        layer_start[r + 1] += layer_start[r];
    }
    let mut order = vec![0usize; n];
    let mut pos = vec![0usize; n];

    // Initial order: depth-first from the top so that subtrees start out contiguous.
    {
        let mut by_rank = vec![0usize; n];
        let mut fill = layer_start[..(max_rank + 1)].to_vec();
        for i in 0..n {
            by_rank[fill[rank_of[i]]] = i;
            fill[rank_of[i]] += 1;
        }
        fill[..(max_rank + 1)].copy_from_slice(&layer_start[..(max_rank + 1)]);
        let mut visited = vec![0u8; n];
        let mut stack: Vec<usize> = Vec::new();
        for k in 0..n {
            if visited[by_rank[k]] != 0 {
                continue;
            }
            stack.push(by_rank[k]);
            while let Some(v) = stack.pop() {
                if visited[v] != 0 {
                    continue;
                }
                visited[v] = 1;
                order[fill[rank_of[v]]] = v;
                fill[rank_of[v]] += 1;
                let mut j = succ_start[v + 1];
                while j > succ_start[v] {
                    j -= 1;
                    let w2 = et[succ_e[j]];
                    if visited[w2] == 0 {
                        stack.push(w2);
                    }
                }
            }
        }
    }

    for r in 0..=max_rank {
        sort_rank(&mut order, &layer_start, r, n, &|v| key_arr[v]);
    }

    let mut pinned = false;
    for node in nodes.iter().take(real) {
        if node.pin != 0 {
            pinned = true;
        }
    }
    if pinned {
        for r in 0..=max_rank {
            let (s, e) = (layer_start[r], layer_start[r + 1]);
            let mut layer: Vec<usize> = order[s..e].to_vec();
            let mut index = vec![0usize; n];
            for (i, &v) in layer.iter().enumerate() {
                index[v] = i;
            }
            let pin_of = |v: usize| -> i32 { if v < real { nodes[v].pin } else { 0 } };
            layer.sort_by(|&a, &b| pin_of(a).cmp(&pin_of(b)).then(index[a].cmp(&index[b])));
            order[s..e].copy_from_slice(&layer);
        }
    }
    // Preserve port order to avoid crossings outside the group.
    let mut fixed = vec![0u8; max_rank + 1];
    let hint = |v: usize| -> f64 {
        if v < real && (nodes[v].kind == Kind::StartPort || nodes[v].kind == Kind::EndPort) {
            nodes[v].hint
        } else {
            f64::NAN
        }
    };
    for r in [0, max_rank] {
        if sort_rank(&mut order, &layer_start, r, n, &hint) {
            fixed[r] = 1;
        }
    }
    set_positions(&order, &layer_start, max_rank, &mut pos);

    let mut g = Graph {
        n,
        real,
        max_rank,
        w,
        kind,
        rank: rank_of,
        ef,
        et,
        efd,
        etd,
        succ_start,
        succ_e,
        pred_start,
        pred_e,
        layer_start,
        order,
        pos,
        offsets,
        fixed,
        grp,
        group_parent: opt.groups.as_ref().map(|gr| gr.parent.clone()),
    };

    let mut crossings = 0i64;
    let mut declared = 0i64;
    if segments > 0 && max_rank > 0 {
        let (c, d) = reduce_crossings(&mut g, nodes);
        crossings = c;
        declared = d;
        set_positions(&g.order, &g.layer_start, max_rank, &mut g.pos);
    }
    if opt.order_only {
        // Points are (rank, cross-flow position) pairs.
        let at = position(&mut g, opt);
        for i in 0..real {
            nodes[i].x = at[i];
        }
        for ei in 0..m {
            let e = &mut edges[ei];
            let a = if e.reversed { e.head } else { e.tail };
            let b = if e.reversed { e.tail } else { e.head };
            let mut pts = vec![g.rank[a] as f64, at[a]];
            if direct[ei] == 0 && first_dummy[ei] >= 0 {
                let end = first_dummy[ei] + span[ei] - 1;
                let mut d = first_dummy[ei];
                while d < end {
                    pts.push(g.rank[d as usize] as f64);
                    pts.push(at[d as usize]);
                    d += 1;
                }
            }
            pts.push(g.rank[b] as f64);
            pts.push(at[b]);
            e.points = pts;
        }
        return LayeredResult {
            width: 0.0,
            height: 0.0,
            crossings: Some(crossings as i32),
            declared: Some(declared as i32),
        };
    }

    if let (Some(efk), Some(etk)) = (efk_opt.as_deref(), etk_opt.as_deref()) {
        spread(&mut g, nodes, efk, etk);
    }

    let mut xs = position(&mut g, opt);

    let empty = empty_ranks(&g);
    if let (Some(efk), Some(etk)) = (efk_opt.as_deref(), etk_opt.as_deref()) {
        let free = free_ends(&g, efk, etk);
        align_labels(&g, nodes, &mut xs, &free, opt, empty.as_deref());
        settle(&mut g, nodes, &xs, efk, etk, &free, empty.as_deref());
        snap(&g, &mut xs, empty.as_deref(), opt);
        for ei in 0..m {
            if direct[ei] != 0 {
                continue;
            }
            // A segment id past the arrays' end (dropped write) reads as undefined → NaN.
            let a_dx = g
                .efd
                .get(first_seg[ei] as usize)
                .copied()
                .unwrap_or(f64::NAN);
            let b_dx = g
                .etd
                .get(last_seg[ei] as usize)
                .copied()
                .unwrap_or(f64::NAN);
            let e = &mut edges[ei];
            e.tail_dx = if e.reversed { b_dx } else { a_dx };
            e.head_dx = if e.reversed { a_dx } else { b_dx };
        }
    }

    align_ports(&g, &mut xs, empty.as_deref());

    // A rank that holds nothing but the bends of edges is only there because some other edge
    // has a label or a twin. Its bends move onto the straight line between the ends of their
    // edges, and one that gets there is left out of the route.
    let mut on_line = vec![0u8; n];
    if let Some(e) = empty.as_deref()
        && !opt.tracks
    {
        straighten(
            &g,
            &mut xs,
            e,
            &first_dummy,
            &span,
            if opt.apart { 0.0 } else { opt.edge_sep },
            &mut on_line,
        );
    }
    if !opt.tracks {
        past_labels(&g, &mut xs, &first_dummy, &span, opt.edge_sep, &mut on_line);
    }
    // An edge is cut where it passes a rank that holds something, and each piece crosses one
    // gap. `piece_start` gives every edge's run of pieces.
    let mut piece_start = vec![0usize; m + 1];
    let mut pieces: Option<Pieces> = if opt.tracks || (efk_opt.is_some() && !opt.straight) {
        Some(Pieces::default())
    } else {
        None
    };
    let mut track_count = vec![0i32; max_rank + 1];
    if let Some(p) = pieces.as_mut() {
        for ei in 0..m {
            piece_start[ei] = p.from.len();
            if direct[ei] != 0 {
                continue;
            }
            let d0 = first_dummy[ei];
            // An edge that keeps a bend to stay clear of its twin is drawn through the bend.
            let mut twin = false;
            let end = if d0 < 0 { d0 } else { d0 + span[ei] - 1 };
            let mut d = d0;
            while d < end {
                let bare = empty.as_ref().is_some_and(|e| e[g.rank[d as usize]] == 1);
                if !opt.tracks && bare != (on_line[d as usize] == 1) {
                    twin = true;
                }
                d += 1;
            }
            if twin {
                continue;
            }
            let fs = first_seg[ei] as usize;
            let mut x = match g.ef.get(fs) {
                Some(&u) => xs[u] + g.efd[fs],
                None => f64::NAN,
            };
            let mut rank = match g.ef.get(fs) {
                Some(&u) => g.rank[u],
                None => usize::MAX,
            };
            let mut d = d0;
            while d < end {
                if let Some(e) = empty.as_ref()
                    && e[g.rank[d as usize]] != 0
                {
                    d += 1;
                    continue;
                }
                p.from.push(x);
                p.to.push(xs[d as usize]);
                p.rank.push(rank);
                p.lower.push(d);
                x = xs[d as usize];
                rank = g.rank[d as usize];
                d += 1;
            }
            p.from.push(x);
            let ls = last_seg[ei] as usize;
            p.to.push(match g.et.get(ls) {
                Some(&u) => xs[u] + g.etd[ls],
                None => f64::NAN,
            });
            p.rank.push(rank);
            p.lower.push(-1);
        }
        piece_start[m] = p.from.len();
    }

    // Ranks that hold only border ports or their pass-through dummies need little room of their own.
    let port_only = |r: usize, k: u8| -> bool {
        let mut found = false;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            let kk = g.kind[g.order[i]];
            if kk == k {
                found = true;
            } else if kk != Kind::Dummy as u8 {
                return false;
            }
        }
        found
    };
    let start_ranks: i32 = if port_only(0, Kind::StartPort as u8) {
        step
    } else {
        0
    };
    let end_ranks: i32 = if port_only(max_rank, Kind::EndPort as u8) {
        step
    } else {
        0
    };
    // The longest way across that any edge travels in the gap below each rank.
    let mut run = vec![0.0f64; max_rank + 1];
    for e in 0..segments {
        let across = (xs[g.ef[e]] + g.efd[e] - xs[g.et[e]] - g.etd[e]).abs();
        if across > run[g.rank[g.ef[e]]] {
            run[g.rank[g.ef[e]]] = across;
        }
    }
    let mut band_top = vec![0.0f64; max_rank + 1];
    let mut band_bottom = vec![0.0f64; max_rank + 1];
    let usual = |r: usize| -> f64 {
        (if (r as i32) < start_ranks || (r as i32) >= max_rank as i32 - end_ranks {
            opt.port_sep
        } else {
            opt.rank_sep
        }) / step as f64
    };
    // The room under each rank. Edges that are not cut into pieces need more where they run far across.
    let mut gap_under = vec![0.0f64; max_rank + 1];
    for r in 0..max_rank {
        gap_under[r] = if pieces.is_some() {
            usual(r)
        } else {
            js_max(
                usual(r),
                js_min((MAX_GAP * opt.rank_sep) / step as f64, run[r] * MIN_SLOPE),
            )
        };
    }
    // A rank between two ranks of nodes, which holds labels and bends only.
    let mut between = vec![1u8; max_rank + 1];
    for i in 0..real {
        between[g.rank[i]] = 0;
    }
    for r in 1..max_rank {
        if opt.tracks || between[r] == 0 || (heads[r] != 1 && heads[r] != 2) {
            continue;
        }
        let shift = js_min(
            opt.head_room / 2.0,
            gap_under[if heads[r] == 1 { r - 1 } else { r }] / 2.0,
        );
        gap_under[r - 1] += if heads[r] == 1 { -shift } else { shift };
        gap_under[r] += if heads[r] == 1 { shift } else { -shift };
    }
    // These keep `margin` from the ranks, and between `least_pitch` and `most_pitch` from each other.
    let margin = if opt.tracks {
        TRACK_MARGIN
    } else {
        LEVEL_MARGIN
    };
    let least_pitch = if opt.tracks { TRACK_PITCH } else { LEVEL_PITCH };
    let most_pitch = if opt.tracks {
        TRACK_SPREAD
    } else {
        LEVEL_PITCH
    };
    let mut below = vec![0usize; max_rank + 1];
    if let Some(p) = pieces.as_mut() {
        let mut room = vec![0.0f64; max_rank + 1];
        for r in 0..max_rank {
            if let Some(e) = empty.as_ref()
                && e[r] != 0
            {
                continue;
            }
            let mut next = r + 1;
            room[r] = gap_under[r];
            while next < max_rank && empty.as_ref().is_some_and(|e| e[next] != 0) {
                room[r] += gap_under[next];
                next += 1;
            }
            below[r] = next;
        }
        for k in 0..p.from.len() {
            p.wide.push(
                if (p.from[k] - p.to[k]).abs()
                    > LEVEL_WIDE * room.get(p.rank[k]).copied().unwrap_or(f64::NAN)
                {
                    1
                } else {
                    0
                },
            );
        }
        let mut tall = vec![0.0f64; max_rank + 1];
        assign_tracks(p, &mut track_count, !opt.tracks, &room, &mut tall);
        for r in 0..max_rank {
            if track_count[r] > 0 {
                gap_under[r] += js_max(
                    0.0,
                    2.0 * margin + (track_count[r] - 1) as f64 * least_pitch - room[r],
                );
            } else if tall[r] > 0.0 {
                gap_under[r] += js_max(0.0, js_min(MAX_GAP * opt.rank_sep, tall[r]) - room[r]);
            }
        }
    }
    let mut y = 0.0f64;
    for r in 0..=max_rank {
        let mut hh = 0.0f64;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            if h[g.order[i]] > hh {
                hh = h[g.order[i]];
            }
        }
        band_top[r] = y;
        band_bottom[r] = y + hh;
        y += hh + gap_under[r];
    }
    let height = y;

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for i in 0..n {
        let half = g.w[i] / 2.0;
        if xs[i] - half < min_x {
            min_x = xs[i] - half;
        }
        if xs[i] + half > max_x {
            max_x = xs[i] + half;
        }
    }
    // Where edges spread along their nodes, a rank whose nodes only send edges on stands on one
    // line, and a rank whose nodes only receive them hangs from one. In any other rank the
    // nodes are centered.
    let mut arrives = vec![0u8; max_rank + 1];
    let mut leaves = vec![0u8; max_rank + 1];
    for i in 0..real {
        if g.kind[i] != Kind::Node as u8 || efk_opt.is_none() {
            continue;
        }
        if g.pred_start[i + 1] > g.pred_start[i] {
            arrives[g.rank[i]] = 1;
        }
        if g.succ_start[i + 1] > g.succ_start[i] {
            leaves[g.rank[i]] = 1;
        }
    }
    for i in 0..real {
        let r = nodes[i].rank as usize;
        nodes[i].x = xs[i] - min_x;
        let nh = nodes[i].h;
        if g.kind[i] == Kind::Node as u8 && leaves[r] != 0 && arrives[r] == 0 {
            nodes[i].y = band_bottom[r] - nh / 2.0;
        } else if g.kind[i] == Kind::Node as u8 && arrives[r] != 0 && leaves[r] == 0 {
            nodes[i].y = band_top[r] + nh / 2.0;
        } else {
            nodes[i].y = (band_top[r] + band_bottom[r]) / 2.0;
        }
    }

    for ei in 0..m {
        let reversed = edges[ei].reversed;
        let label_w = edges[ei].label_w;
        let (tail_dx, head_dx) = (edges[ei].tail_dx, edges[ei].head_dx);
        let first_idx = if reversed {
            edges[ei].head
        } else {
            edges[ei].tail
        };
        let last_idx = if reversed {
            edges[ei].tail
        } else {
            edges[ei].head
        };
        let first = &nodes[first_idx];
        let last = &nodes[last_idx];
        let mut pts: Vec<f64> = vec![
            first.x + if reversed { head_dx } else { tail_dx },
            first.y + first.h / 2.0,
        ];
        let d0 = first_dummy[ei];
        if pieces
            .as_ref()
            .is_some_and(|_| piece_start[ei + 1] > piece_start[ei])
        {
            let p = pieces.as_ref().unwrap();
            for k in piece_start[ei]..piece_start[ei + 1] {
                if p.track[k] >= 0 && (opt.tracks || p.wide[k] == 1) {
                    let across = track_y(
                        p,
                        opt.tracks,
                        &track_count,
                        &band_top,
                        &band_bottom,
                        &below,
                        margin,
                        most_pitch,
                        k,
                        p.track[k],
                    );
                    pts.push(p.from[k] - min_x);
                    pts.push(across);
                    pts.push(p.to[k] - min_x);
                    pts.push(across);
                } else if p.track[k] > 0 {
                    // A short piece among levels runs straight until it is past the level before
                    // its own, and turns in one S from there.
                    pts.push(p.from[k] - min_x);
                    pts.push(track_y(
                        p,
                        opt.tracks,
                        &track_count,
                        &band_top,
                        &band_bottom,
                        &below,
                        margin,
                        most_pitch,
                        k,
                        p.track[k] - 1,
                    ));
                }
                let d = p.lower[k];
                if d < 0 {
                    continue;
                }
                let d = d as usize;
                pts.push(xs[d] - min_x);
                pts.push(
                    band_top[g.rank[d]]
                        + inset(&g, &between, opt.tracks, &band_top, &band_bottom, d),
                );
                if band_bottom[g.rank[d]] > band_top[g.rank[d]] {
                    pts.push(xs[d] - min_x);
                    pts.push(
                        band_bottom[g.rank[d]]
                            - inset(&g, &between, opt.tracks, &band_top, &band_bottom, d),
                    );
                }
            }
        } else if d0 >= 0 {
            let end = d0 + span[ei] - 1;
            let mut d = d0;
            while d < end {
                if on_line[d as usize] == 0 {
                    let x = xs[d as usize] - min_x;
                    let top = band_top[g.rank[d as usize]];
                    let bottom = band_bottom[g.rank[d as usize]];
                    pts.push(x);
                    pts.push(
                        top + inset(
                            &g,
                            &between,
                            opt.tracks,
                            &band_top,
                            &band_bottom,
                            d as usize,
                        ),
                    );
                    if bottom > top {
                        pts.push(x);
                        pts.push(
                            bottom
                                - inset(
                                    &g,
                                    &between,
                                    opt.tracks,
                                    &band_top,
                                    &band_bottom,
                                    d as usize,
                                ),
                        );
                    }
                }
                d += 1;
            }
        }
        pts.push(last.x + if reversed { tail_dx } else { head_dx });
        pts.push(last.y - last.h / 2.0);
        if reversed {
            let mut i = 0usize;
            let mut j = pts.len() - 2;
            while i < j {
                pts.swap(i, j);
                pts.swap(i + 1, j + 1);
                i += 2;
                j -= 2;
            }
        }
        let e = &mut edges[ei];
        e.points = pts;
        let ln = label_node[ei];
        if ln >= 0 {
            e.label_x = xs[ln as usize] - min_x;
            e.label_y = (band_top[g.rank[ln as usize]] + band_bottom[g.rank[ln as usize]]) / 2.0;
        } else if label_w > 0.0 {
            e.label_x = (e.points[0] + e.points[e.points.len() - 2]) / 2.0;
            e.label_y = (e.points[1] + e.points[e.points.len() - 1]) / 2.0;
        }
    }

    LayeredResult {
        width: max_x - min_x,
        height,
        ..Default::default()
    }
}

/// Reverses the edges that close a cycle, found by depth-first search in
/// declaration order.
pub fn orient(nodes: &[LNode], edges: &mut [LEdge]) {
    let n = nodes.len();
    let m = edges.len();
    let mut start = vec![0usize; n + 1];
    for e in edges.iter_mut() {
        e.reversed = nodes[e.head].kind == Kind::StartPort || nodes[e.tail].kind == Kind::EndPort;
        if !e.reversed {
            start[e.tail + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut out = vec![0usize; start[n]];
    {
        let mut fill = start[..n].to_vec();
        for i in 0..m {
            if !edges[i].reversed {
                out[fill[edges[i].tail]] = i;
                fill[edges[i].tail] += 1;
            }
        }
    }
    let mut state = vec![0u8; n];
    let mut cursor = start[..n].to_vec();
    let mut stack: Vec<usize> = Vec::new();
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        stack.push(root);
        state[root] = 1;
        while let Some(&v) = stack.last() {
            if cursor[v] < start[v + 1] {
                let ei = out[cursor[v]];
                cursor[v] += 1;
                let w = edges[ei].head;
                if state[w] == 1 {
                    edges[ei].reversed = true;
                } else if state[w] == 0 {
                    state[w] = 1;
                    stack.push(w);
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
}

/// Longest-path ranking, then balancing toward the side with more edges.
/// Writes `rank` on every node.
pub fn rank(nodes: &mut [LNode], edges: &[LEdge], step: i32) {
    let n = nodes.len();
    let m = edges.len();
    let mut from = vec![0usize; m];
    let mut to = vec![0usize; m];
    let mut len = vec![0i32; m];
    let mut out_start = vec![0usize; n + 1];
    let mut in_start = vec![0usize; n + 1];
    for i in 0..m {
        let e = &edges[i];
        let (a, b) = if e.reversed {
            (e.head, e.tail)
        } else {
            (e.tail, e.head)
        };
        from[i] = a;
        to[i] = b;
        len[i] = e.minlen.max(1) * step;
        out_start[a + 1] += 1;
        in_start[b + 1] += 1;
    }
    for i in 0..n {
        out_start[i + 1] += out_start[i];
        in_start[i + 1] += in_start[i];
    }
    let mut out_e = vec![0usize; m];
    let mut in_e = vec![0usize; m];
    {
        let mut of = out_start[..n].to_vec();
        let mut inf = in_start[..n].to_vec();
        for i in 0..m {
            out_e[of[from[i]]] = i;
            of[from[i]] += 1;
            in_e[inf[to[i]]] = i;
            inf[to[i]] += 1;
        }
    }

    let mut r = vec![0i32; n];
    // Start ports go above every node later, so they don't push their targets down a rank.
    for i in 0..n {
        if nodes[i].kind == Kind::StartPort {
            r[i] = -step;
        }
    }
    let mut indeg = vec![0i32; n];
    for i in 0..n {
        indeg[i] = (in_start[i + 1] - in_start[i]) as i32;
    }
    let mut topo = vec![0usize; n];
    let mut count = 0usize;
    for i in 0..n {
        if indeg[i] == 0 {
            topo[count] = i;
            count += 1;
        }
    }
    let mut q = 0;
    while q < count {
        let v = topo[q];
        q += 1;
        for k in out_start[v]..out_start[v + 1] {
            let ei = out_e[k];
            let w = to[ei];
            if r[v] + len[ei] > r[w] {
                r[w] = r[v] + len[ei];
            }
            indeg[w] -= 1;
            if indeg[w] == 0 {
                topo[count] = w;
                count += 1;
            }
        }
    }

    // Longest-path ranking leaves loosely attached nodes far from their neighbours.
    // Move each node toward the side that has more edges.
    for _pass in 0..8 {
        let mut changed = false;
        for q in (0..count).rev() {
            let v = topo[q];
            let ins = in_start[v + 1] - in_start[v];
            let outs = out_start[v + 1] - out_start[v];
            if ins == 0 && outs == 0 {
                continue;
            }
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            for k in in_start[v]..in_start[v + 1] {
                let ei = in_e[k];
                lo = js_max(lo, (r[from[ei]] + len[ei]) as f64);
            }
            for k in out_start[v]..out_start[v + 1] {
                let ei = out_e[k];
                hi = js_min(hi, (r[to[ei]] - len[ei]) as f64);
            }
            let mut next = r[v] as f64;
            if outs > ins && hi != f64::INFINITY {
                next = hi;
            } else if ins > outs && lo != f64::NEG_INFINITY {
                next = lo;
            }
            if next != r[v] as f64 {
                r[v] = next as i32;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut start_ports = false;
    for i in 0..n {
        let kind = nodes[i].kind;
        if kind == Kind::StartPort {
            start_ports = true;
        }
        if kind == Kind::StartPort || kind == Kind::EndPort {
            continue;
        }
        if (r[i] as f64) < min {
            min = r[i] as f64;
        }
        if (r[i] as f64) > max {
            max = r[i] as f64;
        }
    }
    if min == f64::INFINITY {
        min = 0.0;
        max = 0.0;
    }
    for i in 0..n {
        if nodes[i].kind == Kind::StartPort {
            r[i] = min as i32 - step;
        } else if nodes[i].kind == Kind::EndPort {
            r[i] = max as i32 + step;
        }
    }
    if start_ports {
        min -= step as f64;
    }
    for i in 0..n {
        nodes[i].rank = r[i] - min as i32;
    }
}

/// How far along the flow the handles of a plain S reach, as a share of the
/// way it travels along it.
pub fn ease(across: f64, along: f64) -> f64 {
    // JS: Math.max(0.25, Math.min(0.5, (4 * Math.abs(along)) / (Math.abs(across) || 1)))
    // `|| 1` also replaces NaN, which is falsy in JS.
    let a = across.abs();
    let denom = if a == 0.0 || a.is_nan() { 1.0 } else { a };
    js_max(0.25, js_min(0.5, (4.0 * along.abs()) / denom))
}

/// JS `Math.min`: NaN propagates (unlike `f64::min`).
pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        f64::min(a, b)
    }
}

/// JS `Math.max`: NaN propagates (unlike `f64::max`).
pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        f64::max(a, b)
    }
}

/// JS `Math.round`: half towards positive infinity.
pub(crate) fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}
const MAX_SWEEPS: usize = 24;
// Past this many skipped ranks, the longest edges are drawn as one direct curve instead.
const MAX_DUMMIES: i32 = 20000;
const PORT_PITCH: f64 = 16.0;
const MIN_PITCH: f64 = 8.0;
const MIN_SLOPE: f64 = 0.125;
const MAX_GAP: f64 = 3.0;
const TRACK_MARGIN: f64 = 18.0;
const TRACK_PITCH: f64 = 10.0;
const TRACK_SPREAD: f64 = 14.0;
const LEVEL_WIDE: f64 = 2.0;
const LEVEL_MARGIN: f64 = 28.0;
const LEVEL_PITCH: f64 = 12.0;
const LEVEL_LEAD: f64 = 12.0;
const LEVEL_CLEAR: f64 = 8.0;
const LEVEL_TOUCH: f64 = 4.0;
const CROSSED_SLOPE: f64 = 0.5;
const IN_LINE: f64 = 0.5;
const TWIN: f64 = 1.0;
const SNAP: f64 = 12.0;
const BEND_SNAP: f64 = 24.0;
const LEAN_CLEAR: f64 = 40.0;
const MAX_WEIGHED: usize = 400;
const SAMPLES: usize = 16;

// `End` const enum.
const END_HELD: u8 = 0;
const END_LEAVES: u8 = 1;
const END_ARRIVES: u8 = 2;

fn is_dummy(kind: u8) -> bool {
    kind == Kind::Dummy as u8 || kind == Kind::Label as u8
}

/// JS `a - b` as a sort comparator value: 0, -0 and NaN are all falsy (equal /
/// fall through to the next `||` term).
fn cmp_f64_chain(d: f64) -> Option<Ordering> {
    if d == 0.0 || d.is_nan() {
        None
    } else if d < 0.0 {
        Some(Ordering::Less)
    } else {
        Some(Ordering::Greater)
    }
}

fn sort_range(list: &mut [usize], from: usize, to: usize, key: &[usize]) {
    for i in (from + 1)..to {
        let item = list[i];
        let k = key[item];
        let mut j = i;
        while j > from && (key[list[j - 1]] > k || (key[list[j - 1]] == k && list[j - 1] > item)) {
            list[j] = list[j - 1];
            j -= 1;
        }
        list[j] = item;
    }
}

fn merge_pass(
    src: &[usize],
    dst: &mut [usize],
    count: usize,
    width: usize,
    before: &dyn Fn(usize, usize) -> bool,
) {
    let mut s = 0;
    while s < count {
        let mid = count.min(s + width);
        let end = count.min(s + 2 * width);
        let (mut i, mut j, mut k) = (s, mid, s);
        while i < mid && j < end {
            if before(src[j], src[i]) {
                dst[k] = src[j];
                j += 1;
            } else {
                dst[k] = src[i];
                i += 1;
            }
            k += 1;
        }
        while i < mid {
            dst[k] = src[i];
            i += 1;
            k += 1;
        }
        while j < end {
            dst[k] = src[j];
            j += 1;
            k += 1;
        }
        s += 2 * width;
    }
}

// Avoid the comparator overhead of built-in sort.
fn sort_by_bary(
    list: &mut [usize],
    count: usize,
    bary: &[f64],
    pos: &[usize],
    right: bool,
    spare: &mut [usize],
) {
    let before = |a: usize, b: usize| -> bool {
        bary[a] < bary[b]
            || (bary[a] == bary[b]
                && if right {
                    pos[a] > pos[b]
                } else {
                    pos[a] < pos[b]
                })
    };
    const RUN: usize = 8;
    let mut s = 0;
    while s < count {
        let end = count.min(s + RUN);
        let mut i = s + 1;
        while i < end {
            let item = list[i];
            let mut j = i;
            while j > s && before(item, list[j - 1]) {
                list[j] = list[j - 1];
                j -= 1;
            }
            list[j] = item;
            i += 1;
        }
        s += RUN;
    }
    let mut from_list = true;
    let mut width = RUN;
    while width < count {
        if from_list {
            merge_pass(list, spare, count, width, &before);
        } else {
            merge_pass(spare, list, count, width, &before);
        }
        from_list = !from_list;
        width *= 2;
    }
    if !from_list {
        list[..count].copy_from_slice(&spare[..count]);
    }
}

fn sort_rank(
    order: &mut [usize],
    layer_start: &[usize],
    r: usize,
    n: usize,
    key: &dyn Fn(usize) -> f64,
) -> bool {
    let s = layer_start[r];
    let e = layer_start[r + 1];
    if e - s < 2 {
        return false;
    }
    for &v in &order[s..e] {
        if key(v).is_nan() {
            return false;
        }
    }
    let mut layer: Vec<usize> = order[s..e].to_vec();
    let mut index = vec![0usize; n];
    for (i, &v) in layer.iter().enumerate() {
        index[v] = i;
    }
    layer.sort_by(|&a, &b| {
        cmp_f64_chain(key(a) - key(b)).unwrap_or_else(|| index[a].cmp(&index[b]))
    });
    order[s..e].copy_from_slice(&layer);
    true
}

fn set_positions(order: &[usize], layer_start: &[usize], max_rank: usize, pos: &mut [usize]) {
    for r in 0..=max_rank {
        let s = layer_start[r];
        for i in s..layer_start[r + 1] {
            pos[order[i]] = i - s;
        }
    }
}

fn by_offset(list: &mut [usize], from: usize, to: usize, dx: &[f64]) -> bool {
    for k in (from + 1)..to {
        if dx[list[k]] == dx[list[from]] {
            continue;
        }
        list[from..to].sort_by(|&a, &b| cmp_f64_chain(dx[a] - dx[b]).unwrap_or(Ordering::Equal));
        return true;
    }
    false
}

// The pieces of edges that each cross one gap.
#[derive(Default)]
struct Pieces {
    from: Vec<f64>,
    to: Vec<f64>,
    rank: Vec<usize>,
    lower: Vec<i32>,
    track: Vec<i32>,
    levels: Vec<i32>,
    wide: Vec<u8>,
}

struct Graph {
    n: usize,
    real: usize,
    max_rank: usize,
    w: Vec<f64>,
    kind: Vec<u8>,
    rank: Vec<usize>,
    // Segment endpoints, and where each segment attaches on them.
    ef: Vec<usize>,
    et: Vec<usize>,
    efd: Vec<f64>,
    etd: Vec<f64>,
    succ_start: Vec<usize>,
    succ_e: Vec<usize>,
    pred_start: Vec<usize>,
    pred_e: Vec<usize>,
    layer_start: Vec<usize>,
    order: Vec<usize>,
    pos: Vec<usize>,
    offsets: bool,
    // Ranks whose order must remain fixed.
    fixed: Vec<u8>,
    grp: Option<Vec<i32>>,
    group_parent: Option<Vec<i32>>,
}
// The ends of edges that may move along one side of a node (0 the side its edges arrive at, 1
// the other), ordered by their opposite nodes to avoid crossings. `ids` and `room` must start
// empty. Returns the sum of the gaps.
fn side_ends(
    g: &Graph,
    v: usize,
    side: usize,
    span: f64,
    kinds: &[u8],
    ids: &mut Vec<usize>,
    room: &mut Vec<f64>,
) -> f64 {
    let start = if side == 0 {
        &g.pred_start
    } else {
        &g.succ_start
    };
    let list = if side == 0 { &g.pred_e } else { &g.succ_e };
    let other = if side == 0 { &g.ef } else { &g.et };
    for k in start[v]..start[v + 1] {
        if kinds[list[k]] != END_HELD {
            ids.push(list[k]);
        }
    }
    if ids.len() < 2 {
        return 0.0;
    }
    ids.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
    room.resize(ids.len(), 0.0);
    let fill = |share: &dyn Fn(bool, bool) -> f64, room: &mut [f64]| -> f64 {
        let mut total = 0.0;
        room[0] = 0.0;
        for k in 1..ids.len() {
            let same = kinds[ids[k]] == kinds[ids[k - 1]];
            room[k] = share(same && kinds[ids[k]] == END_LEAVES, same);
            total += room[k];
        }
        total
    };
    let mut total = fill(&|_leaves, _same| 1.0, room);
    if span / total < MIN_PITCH {
        total = fill(&|leaves, _same| if leaves { 0.5 } else { 1.0 }, room);
    }
    if span / total < MIN_PITCH {
        total = fill(&|_leaves, same| if same { 0.0 } else { 1.0 }, room);
    }
    if total == 0.0 {
        return 0.0;
    }
    let pitch = js_min(PORT_PITCH, span / total);
    for k in 1..ids.len() {
        room[k] *= pitch;
    }
    total * pitch
}

// Gives the edges that meet one side of a node places of their own along it, around its middle.
fn spread(g: &mut Graph, nodes: &[LNode], efk: &[u8], etk: &[u8]) {
    for v in 0..g.real {
        let span = js_min(nodes[v].span, g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let mut ids: Vec<usize> = Vec::new();
            let mut room: Vec<f64> = Vec::new();
            let total = side_ends(
                g,
                v,
                side,
                span,
                if side == 0 { etk } else { efk },
                &mut ids,
                &mut room,
            );
            if total == 0.0 {
                continue;
            }
            let dx = if side == 0 { &mut g.etd } else { &mut g.efd };
            let mut at = -total / 2.0;
            for k in 0..ids.len() {
                at += room[k];
                dx[ids[k]] = at;
            }
        }
    }
}

// The segment of an edge that reaches the next point held in place, on the way up from segment
// `e` (side 0) or down: past the bends in ranks that hold nothing else.
// A segment id, or None where JS would read `undefined` past a typed array's end (a bend whose
// edge lost its next segment to a self-loop's phantom segment). Undefined ids propagate as NaN.
fn follow(g: &Graph, empty: Option<&[u8]>, mut e: Option<usize>, side: usize) -> Option<usize> {
    let empty = match empty {
        Some(x) => x,
        None => return e,
    };
    for _hops in 0..100000 {
        let cur = match e {
            Some(cur) => cur,
            None => break,
        };
        let u = if side == 0 { g.ef[cur] } else { g.et[cur] };
        if g.kind[u] != Kind::Dummy as u8 || empty[g.rank[u]] == 0 {
            break;
        }
        e = if side == 0 {
            g.pred_e.get(g.pred_start[u]).copied()
        } else {
            g.succ_e.get(g.succ_start[u]).copied()
        };
    }
    e
}

// Aligns border ports with the ends on their nodes so edges run straight across the gap.
// Leaves a rank alone unless every port can move without passing or meeting its neighbors.
fn align_ports(g: &Graph, xs: &mut [f64], empty: Option<&[u8]>) {
    for (r, kind) in [
        (0usize, Kind::StartPort as u8),
        (g.max_rank, Kind::EndPort as u8),
    ] {
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let mut to: Vec<f64> = Vec::new();
        for i in s..end {
            let v = g.order[i];
            let start = kind == Kind::StartPort as u8;
            let deg = if start {
                g.succ_start[v + 1] - g.succ_start[v]
            } else {
                g.pred_start[v + 1] - g.pred_start[v]
            };
            if g.kind[v] != kind || deg != 1 {
                break;
            }
            let e = follow(
                g,
                empty,
                Some(if start {
                    g.succ_e[g.succ_start[v]]
                } else {
                    g.pred_e[g.pred_start[v]]
                }),
                if start { 1 } else { 0 },
            );
            let at = match e {
                Some(e) => {
                    if start {
                        xs[g.et[e]] + g.etd[e]
                    } else {
                        xs[g.ef[e]] + g.efd[e]
                    }
                }
                None => f64::NAN,
            };
            if !to.is_empty() && at < to[to.len() - 1] + TWIN {
                break;
            }
            to.push(at);
        }
        if to.is_empty() || to.len() != end - s {
            continue;
        }
        for i in s..end {
            xs[g.order[i]] = to[i - s];
        }
    }
}

// How many ends that may move along it each node has on the side its edges arrive at, and on
// the other.
fn free_ends(g: &Graph, efk: &[u8], etk: &[u8]) -> [Vec<i32>; 2] {
    let mut free: [Vec<i32>; 2] = [vec![0; g.n], vec![0; g.n]];
    for e in 0..g.ef.len() {
        if etk[e] != END_HELD {
            free[0][g.et[e]] += 1;
        }
        if efk[e] != END_HELD {
            free[1][g.ef[e]] += 1;
        }
    }
    free
}

// Where segment `e` ends on the way up (side 0) or down, and how many ends share that side of
// the node there: none for a point that is not on a node.
fn al_end(
    g: &Graph,
    nodes: &[LNode],
    xs: &[f64],
    free: &[Vec<i32>; 2],
    e: Option<usize>,
    side: usize,
) -> (f64, i32) {
    let u = e.map(|e| if side == 0 { g.ef[e] } else { g.et[e] });
    let x = match (e, u) {
        (Some(e), Some(u)) => {
            if side == 0 {
                xs[u] + g.efd[e]
            } else {
                xs[u] + g.etd[e]
            }
        }
        _ => f64::NAN,
    };
    (
        x,
        match u {
            Some(u) if u < g.real && nodes[u].kind == Kind::Node => free[1 - side][u],
            _ => 0,
        },
    )
}

// The room the neighbours in its rank leave a label or bend: a full gap from a node or between
// two labels, half of one between a label and a line that passes it.
fn al_room(g: &Graph, opt: &LayeredOptions, sep: f64, xs: &[f64], v: usize) -> (f64, f64) {
    let s = g.layer_start[g.rank[v]];
    let i = s + g.pos[v];
    let clear = |other: usize| -> f64 {
        g.w[other] / 2.0
            + g.w[v] / 2.0
            + if g.kind[other] == Kind::Node as u8 {
                opt.node_sep / 2.0 + sep / 2.0
            } else if g.kind[other] == g.kind[v] {
                sep
            } else {
                sep / 2.0
            }
    };
    (
        if i > s {
            xs[g.order[i - 1]] + clear(g.order[i - 1])
        } else {
            f64::NEG_INFINITY
        },
        if i + 1 < g.layer_start[g.rank[v] + 1] {
            xs[g.order[i + 1]] - clear(g.order[i + 1])
        } else {
            f64::INFINITY
        },
    )
}

// The place between `lo` and `hi` that is in line with one of two ends, or else nearest the
// first choice.
fn al_choose(x: f64, up: (f64, i32), down: (f64, i32), lo: f64, hi: f64) -> f64 {
    let up_first = if up.1 != down.1 {
        up.1 < down.1
    } else {
        (up.0 - x).abs() <= (down.0 - x).abs()
    };
    let choices = if up_first {
        [up.0, down.0]
    } else {
        [down.0, up.0]
    };
    for &choice in &choices {
        if choice >= lo && choice <= hi {
            return choice;
        }
    }
    js_max(lo, js_min(hi, choices[0]))
}

// Brings the labels and bends of each edge into line with an end of the edge, so that it runs
// straight from that end and turns once, at the other.
fn align_labels(
    g: &Graph,
    nodes: &[LNode],
    xs: &mut [f64],
    free: &[Vec<i32>; 2],
    opt: &LayeredOptions,
    empty: Option<&[u8]>,
) {
    let sep = opt.edge_sep;
    let placed = |v: usize| -> bool {
        g.kind[v] == Kind::Label as u8
            || (g.kind[v] == Kind::Dummy as u8 && !empty.is_some_and(|e| e[g.rank[v]] == 1))
    };
    let mut done = vec![0u8; g.n];
    let mut chain: Vec<usize> = Vec::new();
    for r in 1..g.max_rank {
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            if !placed(g.order[i]) || done[g.order[i]] != 0 {
                continue;
            }
            // The edge's labels and bends from its first node to its last, and the room they share.
            let mut top = g.order[i];
            while let Some(seg) = g.pred_e.get(g.pred_start[top]).copied() {
                let u = g.ef[seg];
                if !is_dummy(g.kind[u]) {
                    break;
                }
                top = u;
            }
            let mut bottom = top;
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            chain.clear();
            let mut d = Some(top);
            while let Some(dd) = d {
                if !is_dummy(g.kind[dd]) {
                    break;
                }
                bottom = dd;
                if placed(dd) {
                    done[dd] = 1;
                    chain.push(dd);
                    let (least, most) = al_room(g, opt, sep, xs, dd);
                    if least > lo {
                        lo = least;
                    }
                    if most < hi {
                        hi = most;
                    }
                }
                d = g.succ_e.get(g.succ_start[dd]).copied().map(|seg| g.et[seg]);
            }
            if lo <= hi {
                let x = al_choose(
                    xs[chain[0]],
                    al_end(
                        g,
                        nodes,
                        xs,
                        free,
                        g.pred_e.get(g.pred_start[top]).copied(),
                        0,
                    ),
                    al_end(
                        g,
                        nodes,
                        xs,
                        free,
                        g.succ_e.get(g.succ_start[bottom]).copied(),
                        1,
                    ),
                    lo,
                    hi,
                );
                for &dd in &chain {
                    xs[dd] = x;
                }
                continue;
            }
            for &dd in &chain {
                let (least, most) = al_room(g, opt, sep, xs, dd);
                if least > most {
                    continue;
                }
                xs[dd] = al_choose(
                    xs[dd],
                    al_end(
                        g,
                        nodes,
                        xs,
                        free,
                        follow(g, empty, g.pred_e.get(g.pred_start[dd]).copied(), 0),
                        0,
                    ),
                    al_end(
                        g,
                        nodes,
                        xs,
                        free,
                        follow(g, empty, g.succ_e.get(g.succ_start[dd]).copied(), 1),
                        1,
                    ),
                    least,
                    most,
                );
            }
        }
    }
}
// Where the end of segment `e` on node `v` should be, from the middle of its side.
#[allow(clippy::too_many_arguments)]
fn settle_wanted(
    g: &Graph,
    nodes: &[LNode],
    xs: &[f64],
    efk: &[u8],
    etk: &[u8],
    free: &[Vec<i32>; 2],
    empty: Option<&[u8]>,
    e: usize,
    side: usize,
    v: usize,
    span: f64,
    again: bool,
) -> f64 {
    if free[side][v] < 2 {
        return 0.0;
    }
    let e = follow(g, empty, Some(e), side);
    let u = e.map(|e| if side == 0 { g.ef[e] } else { g.et[e] });
    let point = match (e, u) {
        (Some(e), Some(u)) => {
            if side == 0 {
                xs[u] + g.efd[e]
            } else {
                xs[u] + g.etd[e]
            }
        }
        _ => f64::NAN,
    };
    // Once the other end has its place, this one comes into line with it if it can.
    if again && (point - xs[v]).abs() <= span / 2.0 + IN_LINE {
        return js_max(-span / 2.0, js_min(span / 2.0, point - xs[v]));
    }
    // The part of the other side that its end may move along, if it may move.
    let mut middle = point;
    let mut width = 0.0;
    // `undefined !== End.Held` in JS, so a missing segment passes the kind check.
    let kind_ok = match e {
        Some(e) => (if side == 0 { efk } else { etk })[e] != END_HELD,
        None => true,
    };
    if let Some(u) = u
        && u < g.real
        && nodes[u].kind == Kind::Node
        && kind_ok
        && free[1 - side][u] >= 2
    {
        width = js_max(0.0, js_min(nodes[u].span, g.w[u]));
        if width > 0.0 {
            middle = xs[u];
        }
    }
    let lo = js_max(xs[v] - span / 2.0, middle - width / 2.0);
    let hi = js_min(xs[v] + span / 2.0, middle + width / 2.0);
    // Two sides with no part in line: the end leans towards the other, if its side is long enough.
    if lo > hi + IN_LINE {
        let lean = js_max(0.0, span / 2.0 - LEAN_CLEAR);
        return js_max(-lean, js_min(lean, point - xs[v]));
    }
    // Both ends settle on one place in the part the two sides share: nearer the middle of the narrower.
    let place = (xs[v] * width + middle * span) / (width + span);
    js_max(lo, js_min(hi, place)) - xs[v]
}

// Once the nodes have their places, moves an end along its side when that lets its edge run
// straight.
fn settle(
    g: &mut Graph,
    nodes: &[LNode],
    xs: &[f64],
    efk: &[u8],
    etk: &[u8],
    free: &[Vec<i32>; 2],
    empty: Option<&[u8]>,
) {
    struct Side {
        v: usize,
        side: usize,
        span: f64,
        ids: Vec<usize>,
        room: Vec<f64>,
        all: Vec<usize>,
    }
    // End order and spacing stay fixed across passes; held ends divide free ends into runs.
    let mut sides: Vec<Side> = Vec::new();
    for v in 0..g.real {
        let span = js_min(nodes[v].span, g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let mut ids: Vec<usize> = Vec::new();
            let mut room: Vec<f64> = Vec::new();
            side_ends(
                g,
                v,
                side,
                span,
                if side == 0 { etk } else { efk },
                &mut ids,
                &mut room,
            );
            if ids.is_empty() {
                continue;
            }
            if ids.len() == 1 {
                // side_ends fills room only for 2+ ids; JS auto-grows the empty array here.
                room.resize(1, 0.0);
            }
            let start = if side == 0 {
                &g.pred_start
            } else {
                &g.succ_start
            };
            let list = if side == 0 { &g.pred_e } else { &g.succ_e };
            let other = if side == 0 { &g.ef } else { &g.et };
            let mut all: Vec<usize> = (start[v]..start[v + 1]).map(|k| list[k]).collect();
            all.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
            sides.push(Side {
                v,
                side,
                span,
                ids,
                room,
                all,
            });
        }
    }
    // The ends of an edge follow each other, so the nodes are gone over until none moves.
    let mut pass = 0;
    let mut moved = true;
    while moved && pass < 6 {
        moved = false;
        for s in &sides {
            let kinds = if s.side == 0 { etk } else { efk };
            macro_rules! dx {
                () => {
                    if s.side == 0 { &mut g.etd } else { &mut g.efd }
                };
            }
            let mut k = 0usize;
            let mut lo = -s.span / 2.0;
            for i in 0..=s.all.len() {
                let held = i < s.all.len() && kinds[s.all[i]] == END_HELD;
                if i < s.all.len() && !held {
                    continue;
                }
                // Free ends since the last held end occupy ids[k..k + size).
                let mut size = 0usize;
                let mut j = i as isize - 1;
                while j >= 0 && kinds[s.all[j as usize]] != END_HELD {
                    size += 1;
                    j -= 1;
                }
                let hi = if held {
                    dx!()[s.all[i]] - PORT_PITCH
                } else {
                    s.span / 2.0
                };
                if size > 0 {
                    // Isotonic fitting preserves order and spacing by pooling neighbours that
                    // are too close.
                    let mut sum: Vec<f64> = Vec::new();
                    let mut count: Vec<f64> = Vec::new();
                    let mut before = 0.0;
                    for j in 0..size {
                        if j > 0 {
                            before += s.room[k + j];
                        }
                        sum.push(
                            settle_wanted(
                                g,
                                nodes,
                                xs,
                                efk,
                                etk,
                                free,
                                empty,
                                s.ids[k + j],
                                s.side,
                                s.v,
                                s.span,
                                pass > 0,
                            ) - before,
                        );
                        count.push(1.0);
                        // Keep ends together when spacing forced them to share a place.
                        let mut together = j > 0 && s.room[k + j] == 0.0;
                        while sum.len() > 1
                            && (together
                                || sum[sum.len() - 2] / count[count.len() - 2]
                                    > sum[sum.len() - 1] / count[count.len() - 1])
                        {
                            together = false;
                            let top = sum.pop().unwrap();
                            let pooled = count.pop().unwrap();
                            *sum.last_mut().unwrap() += top;
                            *count.last_mut().unwrap() += pooled;
                        }
                    }
                    let total = before;
                    let mut j = 0usize;
                    before = 0.0;
                    for b in 0..sum.len() {
                        // Center the run if it cannot fit between held ends.
                        let level = if hi - total < lo {
                            (lo + hi - total) / 2.0
                        } else {
                            js_max(lo, js_min(hi - total, sum[b] / count[b]))
                        };
                        let mut c = 0;
                        while c < count[b] as usize {
                            if j > 0 {
                                before += s.room[k + j];
                            }
                            if (dx!()[s.ids[k + j]] - level - before).abs() > 0.01 {
                                moved = true;
                            }
                            dx!()[s.ids[k + j]] = level + before;
                            j += 1;
                            c += 1;
                        }
                    }
                    k += size;
                }
                if held {
                    lo = dx!()[s.all[i]] + PORT_PITCH;
                }
            }
        }
        pass += 1;
    }
}

// Brings edges that are nearly straight into line, by moving a node or bend a little across the
// flow along with everything it is in line with already, where the nodes beside them leave room.
fn snap(g: &Graph, xs: &mut [f64], empty: Option<&[u8]>, opt: &LayeredOptions) {
    let n = g.n;
    let passed =
        |u: usize| empty.is_some_and(|e| g.kind[u] == Kind::Dummy as u8 && e[g.rank[u]] == 1);
    // Each edge from one point that is held in place to the next, past the bends in ranks that
    // hold nothing else.
    let mut a: Vec<usize> = Vec::new();
    let mut b: Vec<usize> = Vec::new();
    let mut da: Vec<f64> = Vec::new();
    let mut db: Vec<f64> = Vec::new();
    for e in 0..g.ef.len() {
        if passed(g.ef[e]) {
            continue;
        }
        let f = follow(g, empty, Some(e), 1);
        a.push(g.ef[e]);
        b.push(f.map(|f| g.et[f]).unwrap_or(usize::MAX));
        da.push(g.efd[e]);
        db.push(f.map(|f| g.etd[f]).unwrap_or(f64::NAN));
    }
    // The nodes in line with each other move as one.
    let mut block: Vec<usize> = (0..n).collect();
    let mut members: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    fn join(block: &mut [usize], members: &mut [Vec<usize>], x: usize, y: usize) {
        let mut keep = block[x];
        let mut drop = block[y];
        if keep == drop {
            return;
        }
        if members[keep].len() < members[drop].len() {
            std::mem::swap(&mut keep, &mut drop);
        }
        let taken = std::mem::take(&mut members[drop]);
        for v in taken {
            block[v] = keep;
            members[keep].push(v);
        }
    }
    let mut near: Vec<usize> = Vec::new();
    for k in 0..a.len() {
        let d = (xs.get(b[k]).copied().unwrap_or(f64::NAN) + db[k] - xs[a[k]] - da[k]).abs();
        if d < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
        } else if d <= BEND_SNAP {
            near.push(k);
        }
    }
    if near.is_empty() {
        return;
    }
    near.sort_by(|&x, &y| {
        cmp_f64_chain(
            (xs.get(b[x]).copied().unwrap_or(f64::NAN) + db[x] - xs[a[x]] - da[x]).abs()
                - (xs.get(b[y]).copied().unwrap_or(f64::NAN) + db[y] - xs[a[y]] - da[y]).abs(),
        )
        .unwrap_or_else(|| x.cmp(&y))
    });
    // Whether every node of a block can move by `shift` and keep its room from those beside it.
    fn snap_free(
        g: &Graph,
        opt: &LayeredOptions,
        xs: &[f64],
        block: &[usize],
        members: &[Vec<usize>],
        id: usize,
        shift: f64,
    ) -> bool {
        for &v in &members[id] {
            let s = g.layer_start[g.rank[v]];
            let end = g.layer_start[g.rank[v] + 1];
            let i = s + g.pos[v];
            if i > s
                && block[g.order[i - 1]] != id
                && xs[v] + shift - xs[g.order[i - 1]]
                    < half_room(g, opt, v) + half_room(g, opt, g.order[i - 1]) - 0.01
            {
                return false;
            }
            if i + 1 < end
                && block[g.order[i + 1]] != id
                && xs[g.order[i + 1]] - xs[v] - shift
                    < half_room(g, opt, v) + half_room(g, opt, g.order[i + 1]) - 0.01
            {
                return false;
            }
        }
        true
    }
    for &k in &near {
        let d = xs.get(b[k]).copied().unwrap_or(f64::NAN) + db[k] - xs[a[k]] - da[k];
        if d.abs() < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
            continue;
        }
        if d.abs() > BEND_SNAP || block[a[k]] == block[b[k]] {
            continue;
        }
        // The smaller of the two blocks moves, if it can; else the other.
        let upper = block[a[k]];
        let lower = block[b[k]];
        let first = if members[upper].len() <= members[lower].len() {
            upper
        } else {
            lower
        };
        for id in [first, if first == upper { lower } else { upper }] {
            let shift = if id == upper { d } else { -d };
            if d.abs() > SNAP && !members[id].iter().all(|&v| g.kind[v] == Kind::Dummy as u8) {
                continue;
            }
            if !snap_free(g, opt, xs, &block, &members, id, shift) {
                continue;
            }
            for &v in &members[id] {
                xs[v] += shift;
            }
            join(&mut block, &mut members, a[k], b[k]);
            break;
        }
    }
}

// Marks the ranks that hold nothing but the bends of edges, if there are any.
fn empty_ranks(g: &Graph) -> Option<Vec<u8>> {
    let mut empty = vec![0u8; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let mut only = g.layer_start[r + 1] > g.layer_start[r];
        let mut i = g.layer_start[r];
        while only && i < g.layer_start[r + 1] {
            if g.kind[g.order[i]] != Kind::Dummy as u8 {
                only = false;
            }
            i += 1;
        }
        if only {
            empty[r] = 1;
            any = true;
        }
    }
    if any { Some(empty) } else { None }
}

// Half the room a node, bend or port takes across the flow, with its share of the gap beside it.
// A port on a group's border is a point that an edge passes through, and needs no more than a bend.
fn half_room(g: &Graph, opt: &LayeredOptions, v: usize) -> f64 {
    g.w[v] / 2.0
        + if g.kind[v] == Kind::Node as u8 {
            opt.node_sep
        } else {
            opt.edge_sep
        } / 2.0
}
struct TrackAssign<'a> {
    from: &'a [f64],
    to: &'a [f64],
    wide: &'a [u8],
    track: &'a mut [i32],
    levels: &'a mut [i32],
    lo: Vec<f64>,
    hi: Vec<f64>,
    curved: bool,
}

impl TrackAssign<'_> {
    fn within(&self, x: f64, k: usize) -> i32 {
        if x >= self.lo[k] - IN_LINE && x <= self.hi[k] + IN_LINE {
            1
        } else {
            0
        }
    }
    fn mates(&self, a: usize, b: usize) -> bool {
        (self.from[a] - self.from[b]).abs() < IN_LINE || (self.to[a] - self.to[b]).abs() < IN_LINE
    }
    fn overlap(&self, a: usize, b: usize) -> bool {
        self.lo[a] < self.hi[b] - IN_LINE && self.lo[b] < self.hi[a] - IN_LINE
    }
    // Whether a and b need tracks of their own.
    fn clash(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b) && !self.mates(a, b)
    }
    // Whether one of a and b could cross the other, depending on which is above.
    fn meet(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b)
            || self.within(self.to[a], b)
                + self.within(self.from[b], a)
                + self.within(self.to[b], a)
                + self.within(self.from[a], b)
                > 0
    }
    // How often a and b cross with a on the higher track.
    fn crossings(&self, a: usize, b: usize) -> i32 {
        self.within(self.to[a], b) + self.within(self.from[b], a)
    }

    // Returns pairs of list indices, smaller first. Omitted pairs cannot meet or clash.
    fn near_pairs(&self, list: &[usize]) -> Vec<usize> {
        let mut by_lo: Vec<usize> = (0..list.len()).collect();
        by_lo.sort_by(|&x, &y| {
            cmp_f64_chain(self.lo[list[x]] - self.lo[list[y]]).unwrap_or(Ordering::Equal)
        });
        let mut pairs: Vec<usize> = Vec::new();
        for x in 0..by_lo.len() {
            let i = by_lo[x];
            let reach = self.hi[list[i]] + 4.0 * IN_LINE;
            let mut y = x + 1;
            while y < by_lo.len() && self.lo[list[by_lo[y]]] <= reach {
                let j = by_lo[y];
                pairs.push(i.min(j));
                pairs.push(i.max(j));
                y += 1;
            }
        }
        pairs
    }

    // Gives the pieces of one gap in `list` their tracks, and each the number of tracks that the
    // pieces it has to do with take between them, counting its own from the first of those.
    // Returns the number of tracks.
    fn lay(&mut self, list: &mut [usize]) -> usize {
        // A plain order to start from, and to keep where nothing says otherwise: the pieces that
        // reach furthest go first, so that those of one fan nest.
        list.sort_by(|&a, &b| {
            cmp_f64_chain(self.hi[b] - self.lo[b] - (self.hi[a] - self.lo[a]))
                .or_else(|| cmp_f64_chain(self.lo[a] - self.lo[b]))
                .unwrap_or_else(|| a.cmp(&b))
        });
        let count = list.len();
        let mut above: Vec<Vec<usize>> = Vec::new();
        let mut group: Vec<usize> = (0..count).collect();
        fn find(group: &mut [usize], mut i: usize) -> usize {
            while group[i] != i {
                group[i] = group[group[i]];
                i = group[i];
            }
            i
        }
        let weighed = count <= MAX_WEIGHED;
        // Avoid storing quadratically many pairs in dense gaps.
        let pairs = if weighed {
            self.near_pairs(list)
        } else {
            Vec::new()
        };
        let mut clashes: Vec<Vec<usize>> = if weighed {
            (0..count).map(|_| Vec::new()).collect()
        } else {
            Vec::new()
        };
        for p in (0..pairs.len()).step_by(2) {
            let i = pairs[p];
            let j = pairs[p + 1];
            if !self.clash(list[i], list[j]) {
                continue;
            }
            clashes[i].push(j);
            clashes[j].push(i);
        }
        let mut sequence: Vec<usize> = (0..count).collect();
        if weighed {
            // above[j] lists the pieces that should be above list[j].
            let mut waiting = vec![0i32; count];
            let mut after: Vec<Vec<usize>> = Vec::new();
            for _ in 0..count {
                above.push(Vec::new());
                after.push(Vec::new());
            }
            for p in (0..pairs.len()).step_by(2) {
                let i = pairs[p];
                let j = pairs[p + 1];
                let a = list[i];
                let b = list[j];
                if !self.meet(a, b) {
                    continue;
                }
                let fi = find(&mut group, i);
                let fj = find(&mut group, j);
                group[fi] = fj;
                let ab = self.crossings(a, b);
                let ba = self.crossings(b, a);
                if ab == ba {
                    continue;
                }
                let (first, second) = if ab < ba { (i, j) } else { (j, i) };
                above[second].push(first);
                after[first].push(second);
                waiting[second] += 1;
            }
            let mut placed = vec![0u8; count];
            sequence = Vec::new();
            for _done in 0..count {
                let mut pick: i32 = -1;
                for i in 0..count {
                    if placed[i] != 0 {
                        continue;
                    }
                    if pick < 0 || waiting[i] < waiting[pick as usize] {
                        pick = i as i32;
                    }
                    if waiting[i] == 0 {
                        break;
                    }
                }
                placed[pick as usize] = 1;
                sequence.push(pick as usize);
                for &j in &after[pick as usize] {
                    waiting[j] -= 1;
                }
            }
        }
        let mut taken: HashSet<i32> = HashSet::new();
        let mut on_track: Vec<Vec<usize>> = Vec::new();
        let mut rows = 0usize;
        for &at in &sequence {
            let k = list[at];
            let mut t = 0i32;
            if at < above.len() {
                for &i in &above[at] {
                    if self.track[list[i]] >= t {
                        t = self.track[list[i]] + 1;
                    }
                }
            }
            if weighed {
                taken.clear();
                for &i in &clashes[at] {
                    taken.insert(self.track[list[i]]);
                }
                while taken.contains(&t) {
                    t += 1;
                }
            } else {
                while on_track
                    .get(t as usize)
                    .is_some_and(|v| v.iter().any(|&other| self.clash(k, other)))
                {
                    t += 1;
                }
                if on_track.len() <= t as usize {
                    on_track.resize(t as usize + 1, Vec::new());
                }
                on_track[t as usize].push(k);
            }
            self.track[k] = t;
            if t as usize >= rows {
                rows = t as usize + 1;
            }
        }
        let mut first = vec![rows as i32; count];
        let mut last = vec![-1i32; count];
        for i in 0..count {
            let root = find(&mut group, i);
            first[root] = first[root].min(self.track[list[i]]);
            last[root] = last[root].max(self.track[list[i]]);
        }
        for i in 0..count {
            let root = find(&mut group, i);
            self.levels[list[i]] = last[root] - first[root] + 1;
            if self.curved {
                self.track[list[i]] -= first[root];
            }
        }
        rows
    }

    fn sample(&self, k: usize, h: f64, out: &mut [f64; 2 * SAMPLES + 2]) {
        let c = ease(self.to[k] - self.from[k], h);
        for i in 0..=SAMPLES {
            let t = i as f64 / SAMPLES as f64;
            let u = 1.0 - t;
            out[2 * i] = self.from[k] + (self.to[k] - self.from[k]) * t * t * (3.0 - 2.0 * t);
            out[2 * i + 1] = h * (3.0 * c * t * u * u + 3.0 * (1.0 - c) * t * t * u + t * t * t);
        }
    }

    fn near(&self, a: usize, b: usize, height: f64, limit: f64) -> bool {
        let h = js_max(height / 2.0, height - 2.0 * LEVEL_LEAD);
        let mut line_a = [0.0f64; 2 * SAMPLES + 2];
        let mut line_b = [0.0f64; 2 * SAMPLES + 2];
        self.sample(a, h, &mut line_a);
        self.sample(b, h, &mut line_b);
        reaches(&line_a, &line_b, limit) || reaches(&line_b, &line_a, limit)
    }
}

fn reaches(points: &[f64], line: &[f64], limit: f64) -> bool {
    // Allow rounding error in the cheap distance check before calling hypot.
    let bound = limit * limit * (1.0 + 1e-9);
    for i in 0..=SAMPLES {
        let px = points[2 * i];
        let py = points[2 * i + 1];
        for j in 0..SAMPLES {
            let dx = line[2 * j + 2] - line[2 * j];
            let dy = line[2 * j + 3] - line[2 * j + 1];
            let dd = dx * dx + dy * dy;
            // JS `|| 1`: 0 and NaN are both falsy.
            let dd = if dd == 0.0 || dd.is_nan() { 1.0 } else { dd };
            let t = js_max(
                0.0,
                js_min(
                    1.0,
                    ((px - line[2 * j]) * dx + (py - line[2 * j + 1]) * dy) / dd,
                ),
            );
            let ex = px - line[2 * j] - t * dx;
            let ey = py - line[2 * j + 1] - t * dy;
            if ex * ex + ey * ey < bound && ex.hypot(ey) < limit {
                return true;
            }
        }
    }
    false
}

// Gives every piece that does not run straight down a track across its gap, and counts the
// tracks of each gap.
fn assign_tracks(
    pieces: &mut Pieces,
    track_count: &mut [i32],
    curved: bool,
    room: &[f64],
    tall: &mut [f64],
) {
    let total = pieces.from.len();
    let mut by_rank: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut rank_index: HashMap<usize, usize> = HashMap::new();
    for k in 0..total {
        pieces.track.push(-1);
        pieces.levels.push(0);
        if (pieces.from[k] - pieces.to[k]).abs() < IN_LINE {
            continue;
        }
        let r = pieces.rank[k];
        match rank_index.get(&r) {
            Some(&idx) => by_rank[idx].1.push(k),
            None => {
                rank_index.insert(r, by_rank.len());
                by_rank.push((r, vec![k]));
            }
        }
    }
    if by_rank.is_empty() {
        return;
    }
    // The pieces are compared pair by pair, so where each begins and ends across the flow is
    // worked out once.
    let mut lo = vec![0.0f64; total];
    let mut hi = vec![0.0f64; total];
    for k in 0..total {
        lo[k] = js_min(pieces.from[k], pieces.to[k]);
        hi[k] = js_max(pieces.from[k], pieces.to[k]);
    }
    let mut ta = TrackAssign {
        from: &pieces.from,
        to: &pieces.to,
        wide: &pieces.wide,
        track: &mut pieces.track,
        levels: &mut pieces.levels,
        lo,
        hi,
        curved,
    };

    for (r, mut all) in by_rank {
        if !curved {
            let rows = ta.lay(&mut all) as i32;
            // An undefined rank (dropped segment) writes a named property in JS: no effect.
            if r < track_count.len() {
                track_count[r] = rows;
            }
            continue;
        }
        if all.len() > MAX_WEIGHED {
            continue;
        }
        // The pieces that turn onto levels: first those that run far across and have another
        // such piece to be told apart from, then any two that would pass too near each other.
        let mut far: Vec<usize> = all.iter().copied().filter(|&k| ta.wide[k] == 1).collect();
        ta.lay(&mut far);
        let mut level: HashSet<usize> = far.iter().copied().filter(|&k| ta.levels[k] > 1).collect();
        let pairs = ta.near_pairs(&all);
        for p in (0..pairs.len()).step_by(2) {
            let a = all[pairs[p]];
            let b = all[pairs[p + 1]];
            if (level.contains(&a) && level.contains(&b))
                || !ta.clash(a, b)
                || (ta.from[a] < ta.to[a]) != (ta.from[b] < ta.to[b])
            {
                continue;
            }
            if ta.near(
                a,
                b,
                room.get(r).copied().unwrap_or(f64::NAN),
                if ta.wide[a] == 1 || ta.wide[b] == 1 {
                    LEVEL_CLEAR
                } else {
                    LEVEL_TOUCH
                },
            ) {
                level.insert(a);
                level.insert(b);
            }
        }
        for &k in &far {
            ta.track[k] = -1;
            ta.levels[k] = 0;
        }
        if level.is_empty() {
            continue;
        }
        let mut crossing = 0i64;
        let mut alongside = 0i64;
        let mut beside: HashSet<usize> = HashSet::new();
        for p in (0..pairs.len()).step_by(2) {
            let a = all[pairs[p]];
            let b = all[pairs[p + 1]];
            if level.contains(&a) && level.contains(&b) {
                if !ta.overlap(a, b) {
                    continue;
                }
                if (ta.from[a] < ta.to[a]) != (ta.from[b] < ta.to[b]) {
                    crossing += 1;
                } else if !ta.mates(a, b) {
                    alongside += 1;
                }
            } else if (level.contains(&a) || level.contains(&b)) && ta.meet(a, b) {
                beside.insert(a);
                beside.insert(b);
            }
        }
        if crossing > alongside {
            // Runs along levels only make the crossings long and shallow: make the gap taller.
            for &k in &all {
                if (ta.hi[k] - ta.lo[k]) * CROSSED_SLOPE > tall.get(r).copied().unwrap_or(f64::NAN)
                    && r < tall.len()
                {
                    tall[r] = (ta.hi[k] - ta.lo[k]) * CROSSED_SLOPE;
                }
            }
            continue;
        }
        // With them go the short pieces that could cross one of them, so that each has its place
        // among the levels and crosses none.
        let mut members: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&k| level.contains(&k) || (ta.wide[k] != 1 && beside.contains(&k)))
            .collect();
        ta.lay(&mut members);
        let mut most = 0i32;
        for &k in &members {
            if ta.levels[k] > most {
                most = ta.levels[k];
            }
        }
        if r < track_count.len() {
            track_count[r] = most;
        }
    }
}

// Where a piece runs across its gap, or would on another track of its group: its tracks sit in
// the middle of the gap, the first at the top.
#[allow(clippy::too_many_arguments)]
fn track_y(
    pieces: &Pieces,
    tracks: bool,
    track_count: &[i32],
    band_top: &[f64],
    band_bottom: &[f64],
    below: &[usize],
    margin: f64,
    most_pitch: f64,
    piece: usize,
    on_track: i32,
) -> f64 {
    let r = pieces.rank[piece];
    let top = band_bottom.get(r).copied().unwrap_or(f64::NAN);
    let bottom = below
        .get(r)
        .and_then(|&b| band_top.get(b))
        .copied()
        .unwrap_or(f64::NAN);
    let count = if tracks {
        track_count.get(r).copied().unwrap_or(0)
    } else {
        pieces.levels[piece]
    };
    let pitch = if count > 1 {
        js_min(
            most_pitch,
            (bottom - top - 2.0 * margin) / (count - 1) as f64,
        )
    } else {
        0.0
    };
    (top + bottom) / 2.0 + (on_track as f64 - (count - 1) as f64 / 2.0) * pitch
}

// The part of its rank that an edge runs straight through at a bend or label. A bare bend
// beside labels keeps to the middle half.
fn inset(
    g: &Graph,
    between: &[u8],
    tracks: bool,
    band_top: &[f64],
    band_bottom: &[f64],
    d: usize,
) -> f64 {
    if g.kind[d] == Kind::Dummy as u8 && between[g.rank[d]] != 0 && !tracks {
        (band_bottom[g.rank[d]] - band_top[g.rank[d]]) / 4.0
    } else {
        0.0
    }
}
// Moves the bends in ranks that hold only bends onto the straight line between the nearest
// points of their edges that are held in place, and marks the ones that can be left out of the
// route. `sep` is the room kept between the bends of twin edges, or 0 to leave those out as well.
fn straighten(
    g: &Graph,
    xs: &mut [f64],
    empty: &[u8],
    first_dummy: &[i32],
    span: &[i32],
    sep: f64,
    on_line: &mut [u8],
) {
    let mut want = vec![0.0f64; xs.len()];
    // The points that each bend's edge runs between, across the ranks that hold only bends.
    let mut from = vec![0.0f64; xs.len()];
    let mut to = vec![0.0f64; xs.len()];
    for ei in 0..first_dummy.len() {
        let d0 = first_dummy[ei];
        if d0 < 0 {
            continue;
        }
        let end = d0 + span[ei] - 1;
        // A bend's rank is its place in the run, counted from the rank after the edge's first node.
        let base = g.rank[d0 as usize] as i32;
        let mut d = d0;
        while d < end {
            if empty[(base + d - d0) as usize] == 0 {
                d += 1;
                continue;
            }
            let mut last = d;
            while last + 1 < end && empty[(base + last + 1 - d0) as usize] != 0 {
                last += 1;
            }
            let above = g.pred_e.get(g.pred_start[d as usize]).copied();
            let below = g.succ_e.get(g.succ_start[last as usize]).copied();
            let x0 = match above {
                Some(s) => xs[g.ef[s]] + g.efd[s],
                None => f64::NAN,
            };
            let x1 = match below {
                Some(s) => xs[g.et[s]] + g.etd[s],
                None => f64::NAN,
            };
            let steps = (last - d + 2) as f64;
            let mut k = d;
            while k <= last {
                want[k as usize] = x0 + ((x1 - x0) * (k - d + 1) as f64) / steps;
                from[k as usize] = x0;
                to[k as usize] = x1;
                k += 1;
            }
            d = last + 1;
        }
    }

    // Nothing in such a rank is in a bend's way, so each one goes onto its line and out of the
    // route. Only twins stay: bends of edges that run between the same two points.
    let mut twins: Vec<usize> = Vec::new();
    for r in 1..g.max_rank {
        if empty[r] == 0 {
            continue;
        }
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let mut row: Vec<usize> = g.order[s..end].to_vec();
        row.sort_by(|&a, &b| {
            cmp_f64_chain(from[a] - from[b])
                .or_else(|| cmp_f64_chain(to[a] - to[b]))
                .unwrap_or_else(|| a.cmp(&b))
        });
        let mut i = 0;
        while i < row.len() {
            twins.clear();
            let mut j = i;
            while j < row.len()
                && (from[row[j]] - from[row[i]]).abs() < TWIN
                && (to[row[j]] - to[row[i]]).abs() < TWIN
            {
                twins.push(row[j]);
                j += 1;
            }
            // The twins keep the order the rank gave them, so that two edges do not swap sides
            // on the way.
            twins.sort_by(|&a, &b| g.pos[a].cmp(&g.pos[b]));
            for k in 0..twins.len() {
                let d = twins[k];
                xs[d] = want[d] + (k as f64 - (twins.len() as f64 - 1.0) / 2.0) * sep;
                if twins.len() == 1 || sep == 0.0 {
                    on_line[d] = 1;
                }
            }
            i = j;
        }
    }
}

// In a rank that holds labels and bends but no nodes, a bend is there to take its edge straight
// through between the labels. Where the edge would pass clear of every label anyway, the bend
// is left out, and the edge turns in the whole height between the ranks on either side.
fn past_labels(
    g: &Graph,
    xs: &mut [f64],
    first_dummy: &[i32],
    span: &[i32],
    clear: f64,
    on_line: &mut [u8],
) {
    let mut labelled = vec![0u8; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let mut labels = false;
        let mut others = false;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            let kind = g.kind[g.order[i]];
            if kind == Kind::Label as u8 {
                labels = true;
            } else if kind != Kind::Dummy as u8 {
                others = true;
            }
        }
        if labels && !others {
            labelled[r] = 1;
            any = true;
        }
    }
    if !any {
        return;
    }
    for ei in 0..first_dummy.len() {
        let d0 = first_dummy[ei];
        if d0 < 0 {
            continue;
        }
        let end = d0 + span[ei] - 1;
        let mut d = d0;
        while d < end {
            if g.kind[d as usize] != Kind::Dummy as u8 || labelled[g.rank[d as usize]] == 0 {
                d += 1;
                continue;
            }
            // The points on either side that the edge is held at, past any bends already left out.
            let mut first = d;
            let mut last = d;
            while first > d0 && on_line[(first - 1) as usize] != 0 {
                first -= 1;
            }
            while last + 1 < end && on_line[(last + 1) as usize] != 0 {
                last += 1;
            }
            let above = g.pred_e.get(g.pred_start[first as usize]).copied();
            let below = g.succ_e.get(g.succ_start[last as usize]).copied();
            let from = match above {
                Some(s) => xs[g.ef[s]] + g.efd[s],
                None => f64::NAN,
            };
            let to = match below {
                Some(s) => xs[g.et[s]] + g.etd[s],
                None => f64::NAN,
            };
            let lo = js_min(from, to) - clear;
            let hi = js_max(from, to) + clear;
            let mut free = true;
            let r = g.rank[d as usize];
            let mut i = g.layer_start[r];
            while free && i < g.layer_start[r + 1] {
                let label = g.order[i];
                if g.kind[label] == Kind::Label as u8
                    && xs[label] + g.w[label] / 2.0 > lo
                    && xs[label] - g.w[label] / 2.0 < hi
                {
                    free = false;
                }
                i += 1;
            }
            if !free {
                d += 1;
                continue;
            }
            on_line[d as usize] = 1;
            // The bends left out between the two points lie on the line between them.
            let steps = (last - first + 2) as f64;
            let mut k = first;
            while k <= last {
                xs[k as usize] = from + ((to - from) * (k - first + 1) as f64) / steps;
                k += 1;
            }
            d += 1;
        }
    }
}
struct Crosser<'a> {
    n: usize,
    real: usize,
    max_rank: usize,
    w: &'a [f64],
    ef: &'a [usize],
    et: &'a [usize],
    efd: &'a [f64],
    etd: &'a [f64],
    succ_start: &'a [usize],
    succ_e: &'a [usize],
    pred_start: &'a [usize],
    pred_e: &'a [usize],
    layer_start: &'a [usize],
    order: &'a mut [usize],
    pos: &'a mut [usize],
    offsets: bool,
    fixed: &'a [u8],
    grp: Option<&'a [i32]>,
    group_parent: Option<&'a [i32]>,
    nodes: &'a [LNode],
    place: Option<Vec<usize>>,
    place_in: Vec<usize>,
    places: Vec<usize>,
    leaving: Vec<usize>,
    mixed: Vec<u8>,
    tree: Vec<i32>,
    targets: Vec<usize>,
    depth: Vec<i32>,
    group_sum: Vec<f64>,
    group_count: Vec<i32>,
    group_first: Vec<usize>,
}

impl Crosser<'_> {
    fn count(&mut self) -> i64 {
        let mut total = 0i64;
        for r in 0..self.max_rank {
            let mut south_len = self.layer_start[r + 2] - self.layer_start[r + 1];
            if let Some(place) = self.place.as_mut() {
                let mut next = 0usize;
                for i in self.layer_start[r + 1]..self.layer_start[r + 2] {
                    let v = self.order[i];
                    for k in self.pred_start[v]..self.pred_start[v + 1] {
                        place[self.pred_e[k]] = next + self.place_in[self.pred_e[k]];
                    }
                    next += self.places[v];
                }
                south_len = next;
            }
            if south_len < 2 {
                continue;
            }
            let mut t = 0usize;
            for i in self.layer_start[r]..self.layer_start[r + 1] {
                let v = self.order[i];
                let from = self.succ_start[v];
                let to = self.succ_start[v + 1];
                let t0 = t;
                for k in from..to {
                    self.targets[t] = match &self.place {
                        Some(place) => place[self.leaving[k]],
                        None => self.pos[self.et[self.succ_e[k]]],
                    };
                    t += 1;
                }
                let d = t - t0;
                if d < 2 {
                    continue;
                }
                if self.place.is_some() && self.mixed[v] != 0 {
                    // Sort equal-offset edges by destination to avoid counting shared endpoints
                    // as crossings.
                    for a in (t0 + 1)..t {
                        let item = self.targets[a];
                        let dx = self.efd[self.leaving[from + a - t0]];
                        let mut b = a;
                        while b > t0
                            && self.efd[self.leaving[from + b - 1 - t0]] == dx
                            && self.targets[b - 1] > item
                        {
                            self.targets[b] = self.targets[b - 1];
                            b -= 1;
                        }
                        self.targets[b] = item;
                    }
                } else if d <= 12 {
                    for a in (t0 + 1)..t {
                        let item = self.targets[a];
                        let mut b = a;
                        while b > t0 && self.targets[b - 1] > item {
                            self.targets[b] = self.targets[b - 1];
                            b -= 1;
                        }
                        self.targets[b] = item;
                    }
                } else {
                    self.targets[t0..t].sort_unstable();
                }
            }
            if t < 2 {
                continue;
            }
            let mut leaves = 1usize;
            while leaves < south_len {
                leaves <<= 1;
            }
            for i in 0..2 * leaves {
                self.tree[i] = 0;
            }
            for k in 0..t {
                let mut i = self.targets[k] + leaves;
                self.tree[i] += 1;
                while i > 1 {
                    if i & 1 == 0 {
                        total += self.tree[i + 1] as i64;
                    }
                    i >>= 1;
                    self.tree[i] += 1;
                }
            }
        }
        total
    }

    // Keep groups contiguous, ordering each by its mean key.
    fn arrange(&mut self, r: usize, key: &[f64]) {
        let n = self.n;
        let grp = self.grp.unwrap();
        let gp = self.group_parent.unwrap();
        let s = self.layer_start[r];
        let e = self.layer_start[r + 1];
        for i in s..e {
            let mut gr = grp[self.order[i]];
            while gr >= 0 {
                self.group_sum[gr as usize] = 0.0;
                self.group_count[gr as usize] = 0;
                gr = gp[gr as usize];
            }
        }
        for i in s..e {
            let v = self.order[i];
            let mut gr = grp[v];
            while gr >= 0 {
                let gu = gr as usize;
                if self.group_count[gu] == 0 {
                    self.group_first[gu] = i;
                }
                self.group_sum[gu] += key[v];
                self.group_count[gu] += 1;
                gr = gp[gu];
            }
        }
        // Compare siblings in their nearest common group; group items use n + group ID.
        let value = |item: usize| -> f64 {
            if item >= n {
                self.group_sum[item - n] / self.group_count[item - n] as f64
            } else {
                key[item]
            }
        };
        let first = |item: usize| -> usize {
            if item >= n {
                self.group_first[item - n]
            } else {
                s + self.pos[item]
            }
        };
        let compare = |a: usize, b: usize| -> f64 {
            let mut ia = a;
            let mut ib = b;
            let mut ca = grp[a];
            let mut cb = grp[b];
            let mut da = if ca < 0 { 0 } else { self.depth[ca as usize] };
            let mut db = if cb < 0 { 0 } else { self.depth[cb as usize] };
            while da > db {
                ia = n + ca as usize;
                ca = gp[ca as usize];
                da -= 1;
            }
            while db > da {
                ib = n + cb as usize;
                cb = gp[cb as usize];
                db -= 1;
            }
            while ca != cb {
                ia = n + ca as usize;
                ca = gp[ca as usize];
                ib = n + cb as usize;
                cb = gp[cb as usize];
            }
            // JS `||`: NaN is falsy and falls through to the tie-break.
            match cmp_f64_chain(value(ia) - value(ib)) {
                Some(_) => value(ia) - value(ib),
                None => first(ia) as f64 - first(ib) as f64,
            }
        };
        let mut row: Vec<usize> = self.order[s..e].to_vec();
        row.sort_by(|&a, &b| cmp_f64_chain(compare(a, b)).unwrap_or(Ordering::Equal));
        self.order[s..e].copy_from_slice(&row);
        for i in s..e {
            self.pos[self.order[i]] = i - s;
        }
    }

    fn settle_positions(&mut self) {
        for r in 0..=self.max_rank {
            for i in self.layer_start[r]..self.layer_start[r + 1] {
                self.pos[self.order[i]] = i - self.layer_start[r];
            }
        }
    }

    // How many pairs of nodes in one rank are not in the order they were given.
    fn out_of_order(&self) -> i64 {
        let mut total = 0i64;
        for r in 0..=self.max_rank {
            for i in self.layer_start[r]..self.layer_start[r + 1] {
                if self.order[i] >= self.real {
                    continue;
                }
                for j in (i + 1)..self.layer_start[r + 1] {
                    if self.order[j] < self.order[i] {
                        total += 1;
                    }
                }
            }
        }
        total
    }

    fn sweep(
        &mut self,
        down: bool,
        bias_right: bool,
        bary: &mut [f64],
        moving: &mut [usize],
        spare: &mut [usize],
    ) {
        let (start, list, other, other_dx) = if down {
            (self.pred_start, self.pred_e, self.ef, self.efd)
        } else {
            (self.succ_start, self.succ_e, self.et, self.etd)
        };
        for step in 1..=self.max_rank {
            let r = if down { step } else { self.max_rank - step };
            if self.fixed[r] != 0 {
                continue;
            }
            let s = self.layer_start[r];
            let e = self.layer_start[r + 1];
            let mut movable = 0usize;
            for i in s..e {
                let v = self.order[i];
                let pin = if v < self.real { self.nodes[v].pin } else { 0 };
                if pin != 0 {
                    bary[v] = pin as f64 * 1e9;
                    moving[movable] = v;
                    movable += 1;
                    continue;
                }
                let from = start[v];
                let to = start[v + 1];
                if from == to {
                    if self.grp.is_some() {
                        // Preserve relative position when there are no neighbours in the
                        // adjacent rank.
                        let across = if down {
                            self.layer_start[r] - self.layer_start[r - 1]
                        } else {
                            self.layer_start[r + 2] - self.layer_start[r + 1]
                        };
                        bary[v] = ((i - s) * across) as f64 / (e - s) as f64;
                        continue;
                    }
                    bary[v] = -1.0;
                    continue;
                }
                let mut sum = 0.0;
                for k in from..to {
                    let u = other[list[k]];
                    sum += self.pos[u] as f64;
                    if self.offsets && self.w[u] > 0.0 {
                        sum += other_dx[list[k]] / self.w[u];
                    }
                }
                bary[v] = sum / (to - from) as f64;
                moving[movable] = v;
                movable += 1;
            }
            if self.grp.is_some() {
                self.arrange(r, bary);
                continue;
            }
            if movable < 2 {
                continue;
            }
            sort_by_bary(moving, movable, bary, self.pos, bias_right, spare);
            let mut k = 0usize;
            for i in s..e {
                if bary[self.order[i]] != -1.0 {
                    self.order[i] = moving[k];
                    k += 1;
                }
            }
            for i in s..e {
                self.pos[self.order[i]] = i - s;
            }
        }
    }

    // Crossings between a and b, assuming a is left of b.
    fn between(&self, a: usize, b: usize) -> i64 {
        let at = |e: usize, up: bool| -> f64 {
            let u = if up { self.ef[e] } else { self.et[e] };
            if self.offsets && self.w[u] > 0.0 {
                self.pos[u] as f64 + (if up { self.efd[e] } else { self.etd[e] }) / self.w[u]
            } else {
                self.pos[u] as f64
            }
        };
        let mut c = 0i64;
        for k in self.pred_start[a]..self.pred_start[a + 1] {
            let x = at(self.pred_e[k], true);
            for j in self.pred_start[b]..self.pred_start[b + 1] {
                if x > at(self.pred_e[j], true) {
                    c += 1;
                }
            }
        }
        for k in self.succ_start[a]..self.succ_start[a + 1] {
            let x = at(self.succ_e[k], false);
            for j in self.succ_start[b]..self.succ_start[b + 1] {
                if x > at(self.succ_e[j], false) {
                    c += 1;
                }
            }
        }
        c
    }

    // Adjacent swaps can remove crossings missed by barycenter sweeps.
    fn transpose(&mut self) {
        for _pass in 0..8 {
            let mut improved = false;
            for r in 0..=self.max_rank {
                if self.fixed[r] != 0 {
                    continue;
                }
                let s = self.layer_start[r];
                let mut i = s;
                while i + 1 < self.layer_start[r + 1] {
                    let a = self.order[i];
                    let b = self.order[i + 1];
                    let pin_a = if a < self.real { self.nodes[a].pin } else { 0 };
                    let pin_b = if b < self.real { self.nodes[b].pin } else { 0 };
                    let grp_diff = match self.grp {
                        Some(grp) => grp[a] != grp[b],
                        None => false,
                    };
                    if pin_a == pin_b && !grp_diff && self.between(b, a) < self.between(a, b) {
                        self.order[i] = b;
                        self.order[i + 1] = a;
                        self.pos[b] = i - s;
                        self.pos[a] = i + 1 - s;
                        improved = true;
                    }
                    i += 1;
                }
            }
            if !improved {
                break;
            }
        }
    }
}

// Returns [final crossings, crossings before grouping or reordering].
fn reduce_crossings(g: &mut Graph, nodes: &[LNode]) -> (i64, i64) {
    let mut widest = 0usize;
    for r in 0..=g.max_rank {
        widest = widest.max(g.layer_start[r + 1] - g.layer_start[r]);
    }
    if widest < 2 {
        return (0, 0);
    }
    let n = g.n;
    let real = g.real;
    let max_rank = g.max_rank;
    let segments = g.ef.len();
    // With offsets, edges that reach one node at different offsets take separate places along it.
    let mut place: Option<Vec<usize>> = if g.offsets {
        Some(vec![0; segments])
    } else {
        None
    };
    let mut place_in = vec![0usize; segments];
    let mut places = vec![0usize; n];
    let mut leaving = g.succ_e.clone();
    let mut mixed = vec![0u8; n];
    if place.is_some() {
        let mut arriving = g.pred_e.clone();
        for v in 0..n {
            places[v] = 1;
            if by_offset(&mut arriving, g.pred_start[v], g.pred_start[v + 1], &g.etd) {
                for k in (g.pred_start[v] + 1)..g.pred_start[v + 1] {
                    if g.etd[arriving[k]] != g.etd[arriving[k - 1]] {
                        places[v] += 1;
                    }
                    place_in[arriving[k]] = places[v] - 1;
                }
            }
            if by_offset(&mut leaving, g.succ_start[v], g.succ_start[v + 1], &g.efd) {
                mixed[v] = 1;
            }
        }
    }
    let mut size = 1usize;
    while size
        < if place.is_some() {
            widest + segments
        } else {
            widest
        }
    {
        size <<= 1;
    }
    let tree = vec![0i32; 2 * size];
    let targets = vec![0usize; segments];

    let groups = g.group_parent.as_ref().map_or(0, |p| p.len());
    let mut depth = vec![0i32; groups];
    if let Some(gp) = &g.group_parent {
        for gr in 0..groups {
            let mut p = gr as i32;
            while p >= 0 {
                depth[gr] += 1;
                p = gp[p as usize];
            }
        }
    }

    let mut cr = Crosser {
        n,
        real,
        max_rank,
        w: &g.w,
        ef: &g.ef,
        et: &g.et,
        efd: &g.efd,
        etd: &g.etd,
        succ_start: &g.succ_start,
        succ_e: &g.succ_e,
        pred_start: &g.pred_start,
        pred_e: &g.pred_e,
        layer_start: &g.layer_start,
        order: &mut g.order,
        pos: &mut g.pos,
        offsets: g.offsets,
        fixed: &g.fixed,
        grp: g.grp.as_deref(),
        group_parent: g.group_parent.as_deref(),
        nodes,
        place: place.take(),
        place_in,
        places,
        leaving,
        mixed,
        tree,
        targets,
        depth,
        group_sum: vec![0.0; groups],
        group_count: vec![0; groups],
        group_first: vec![0; groups],
    };

    let declared = cr.count();
    let mut bary = vec![0.0f64; n];
    let mut moving = vec![0usize; widest];
    let mut spare = vec![0usize; widest];

    if cr.grp.is_some() {
        let mut at = vec![0.0f64; n];
        for r in 0..=max_rank {
            for i in cr.layer_start[r]..cr.layer_start[r + 1] {
                at[cr.order[i]] = (i - cr.layer_start[r]) as f64;
            }
            cr.arrange(r, &at);
        }
    }
    let mut best = if cr.grp.is_some() {
        cr.count()
    } else {
        declared
    };
    if best == 0 {
        return (0, declared);
    }
    let mut best_order = cr.order.to_vec();
    // Require improvements over both the grouped and ungrouped starting orders.
    let start = best.min(declared);

    // The sweeps are run twice from the same start, going down first and going up first. Only
    // for graphs small enough to be read node by node: a second run costs as much as the first.
    let initial = cr.order.to_vec();
    let small = n <= 600;
    let mut chosen = best_order.clone();
    let mut chosen_out = i64::MAX;
    for attempt in 0..if small { 2 } else { 1 } {
        if attempt > 0 {
            cr.order.copy_from_slice(&initial);
            cr.settle_positions();
        }
        let mut found = start;
        let mut found_order = initial.clone();
        let mut i = 0usize;
        let mut stale = 0usize;
        while stale < 4 && i < MAX_SWEEPS {
            cr.sweep(
                (i + attempt).is_multiple_of(2),
                i % 4 >= 2,
                &mut bary,
                &mut moving,
                &mut spare,
            );
            let c = cr.count();
            if c < found {
                found = c;
                found_order.copy_from_slice(cr.order);
                stale = 0;
                if c == 0 {
                    break;
                }
            }
            i += 1;
            stale += 1;
        }
        cr.order.copy_from_slice(&found_order);
        if small && found > 0 {
            cr.settle_positions();
            cr.transpose();
            let c = cr.count();
            if c < found {
                found = c;
                found_order.copy_from_slice(cr.order);
            }
        }
        let out = if small { cr.out_of_order() } else { 0 };
        if attempt == 0 || found < best || (found == best && out < chosen_out) {
            best = found;
            chosen = found_order.clone();
            chosen_out = out;
        }
    }
    cr.order.copy_from_slice(&chosen);
    cr.settle_positions();
    best_order.copy_from_slice(&chosen);
    // The retained grouped order may exceed the ungrouped threshold; recount it.
    if cr.grp.is_some() {
        best = cr.count();
    }

    // A drawing and its mirror image cross as often too. Of those two, likewise.
    if !small {
        return (best, declared);
    }
    for node in nodes.iter().take(real) {
        if node.pin != 0 {
            return (best, declared);
        }
    }
    if chosen_out == 0 || cr.fixed[0] != 0 || cr.fixed[max_rank] != 0 {
        return (best, declared);
    }
    for r in 0..=max_rank {
        let (s, e) = (cr.layer_start[r], cr.layer_start[r + 1]);
        cr.order[s..e].reverse();
    }
    cr.settle_positions();
    if cr.count() > best || cr.out_of_order() >= chosen_out {
        cr.order.copy_from_slice(&best_order);
    }
    (best, declared)
}
// Brandes-Köpf horizontal coordinate assignment: four aligned layouts, balanced.
#[allow(clippy::type_complexity)]
fn position(g: &mut Graph, opt: &LayeredOptions) -> Vec<f64> {
    let n = g.n;
    let max_rank = g.max_rank;
    let segments = g.ef.len();
    let mut gap = vec![0.0f64; n];
    for i in 0..n {
        gap[i] = half_room(g, opt, i);
    }

    // Neighbours in left-to-right order, so the medians can be read off directly.
    let mut key = vec![0usize; segments];
    for e in 0..segments {
        key[e] = g.pos[g.et[e]];
    }
    for v in 0..n {
        let (s, t) = (g.succ_start[v], g.succ_start[v + 1]);
        if t - s > 1 {
            sort_range(&mut g.succ_e, s, t, &key);
        }
    }
    for e in 0..segments {
        key[e] = g.pos[g.ef[e]];
    }
    for v in 0..n {
        let (s, t) = (g.pred_start[v], g.pred_start[v + 1]);
        if t - s > 1 {
            sort_range(&mut g.pred_e, s, t, &key);
        }
    }

    // An edge between two real nodes may not cross a dummy-to-dummy segment; mark those that would.
    let mut conflict = vec![0u8; segments];
    for r in 1..=max_rank {
        let prev_len = g.layer_start[r] - g.layer_start[r - 1];
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let mut k0 = 0usize;
        let mut scan = s;
        for i in s..end {
            let v = g.order[i];
            let mut inner: i64 = -1;
            if is_dummy(g.kind[v])
                && let Some(seg) = g.pred_e.get(g.pred_start[v]).copied()
            {
                let u = g.ef[seg];
                if is_dummy(g.kind[u]) {
                    inner = u as i64;
                }
            }
            let k1 = if inner >= 0 {
                g.pos[inner as usize]
            } else {
                prev_len
            };
            if inner >= 0 || i == end - 1 {
                for j in scan..=i {
                    let w = g.order[j];
                    let w_dummy = is_dummy(g.kind[w]);
                    for k in g.pred_start[w]..g.pred_start[w + 1] {
                        let e = g.pred_e[k];
                        let up = g.pos[g.ef[e]];
                        if (up < k0 || k1 < up) && !(w_dummy && is_dummy(g.kind[g.ef[e]])) {
                            conflict[e] = 1;
                        }
                    }
                }
                scan = i + 1;
                k0 = k1;
            }
        }
    }

    let mut results: Vec<Vec<f64>> = Vec::new();
    let mut root = vec![0usize; n];
    let mut align = vec![0usize; n];
    // Offset of each node from its block's root, so that aligned edges meet at their attachment points.
    let mut shift = vec![0.0f64; n];
    let mut e_from = vec![0usize; n];
    let mut e_to = vec![0usize; n];
    let mut e_w = vec![0.0f64; n];
    let mut indeg = vec![0i32; n];
    let mut out_start = vec![0usize; n + 1];
    let mut out_e = vec![0usize; n];
    let mut fill = vec![0usize; n];
    let mut topo = vec![0usize; n];
    let mut x = vec![0.0f64; n];

    for variant in 0..4 {
        let up = variant < 2;
        let right = (variant & 1) == 1;
        let (start, list, other, own_dx, other_dx): (&[usize], &[usize], &[usize], &[f64], &[f64]) =
            if up {
                (&g.pred_start, &g.pred_e, &g.ef, &g.etd, &g.efd)
            } else {
                (&g.succ_start, &g.succ_e, &g.et, &g.efd, &g.etd)
            };
        for i in 0..n {
            root[i] = i;
            align[i] = i;
            shift[i] = 0.0;
            indeg[i] = 0;
            out_start[i + 1] = 0;
            x[i] = 0.0;
        }

        for step in 0..=max_rank {
            let r = if up { step } else { max_rank - step };
            let s = g.layer_start[r];
            let end = g.layer_start[r + 1];
            let adjacent_last: i64 = {
                let valid = if up { r > 0 } else { r < max_rank };
                if valid {
                    let adj = if up { r - 1 } else { r + 1 };
                    (g.layer_start[adj + 1] - g.layer_start[adj]) as i64 - 1
                } else {
                    0
                }
            };
            let mut prev_idx: i64 = -1;
            let mut i = if right { end as i64 - 1 } else { s as i64 };
            while if right { i >= s as i64 } else { i < end as i64 } {
                let v = g.order[i as usize];
                let from = start[v];
                let d = start[v + 1] - from;
                if d == 0 {
                    i += if right { -1 } else { 1 };
                    continue;
                }
                let lo = from + (d - 1) / 2;
                let hi = from + d / 2;
                for pass in 0..2 {
                    if pass == 1 && lo == hi {
                        break;
                    }
                    let e = list[if (pass == 0) != right { lo } else { hi }];
                    let w = other[e];
                    let idx = if right {
                        adjacent_last - g.pos[w] as i64
                    } else {
                        g.pos[w] as i64
                    };
                    if align[v] == v && prev_idx < idx && conflict[e] == 0 {
                        align[w] = v;
                        align[v] = root[w];
                        root[v] = root[w];
                        shift[v] = shift[w] + other_dx[e] - own_dx[e];
                        prev_idx = idx;
                    }
                }
                i += if right { -1 } else { 1 };
            }
        }

        let mut block_edges = 0usize;
        for r in 0..=max_rank {
            let s = g.layer_start[r];
            let end = g.layer_start[r + 1];
            for i in (s + 1)..end {
                let a = if right { g.order[i] } else { g.order[i - 1] };
                let b = if right { g.order[i - 1] } else { g.order[i] };
                let sep = gap[a] + gap[b];
                e_from[block_edges] = root[a];
                e_to[block_edges] = root[b];
                e_w[block_edges] = if right {
                    sep - shift[a] + shift[b]
                } else {
                    sep + shift[a] - shift[b]
                };
                indeg[root[b]] += 1;
                out_start[root[a] + 1] += 1;
                block_edges += 1;
            }
        }
        for i in 0..n {
            out_start[i + 1] += out_start[i];
        }
        fill[..n].copy_from_slice(&out_start[..n]);
        for e in 0..block_edges {
            out_e[fill[e_from[e]]] = e;
            fill[e_from[e]] += 1;
        }

        let mut count = 0usize;
        for i in 0..n {
            if root[i] == i && indeg[i] == 0 {
                topo[count] = i;
                count += 1;
            }
        }
        let mut q = 0;
        while q < count {
            let v = topo[q];
            q += 1;
            for k in out_start[v]..out_start[v + 1] {
                let e = out_e[k];
                let w = e_to[e];
                if x[v] + e_w[e] > x[w] {
                    x[w] = x[v] + e_w[e];
                }
                indeg[w] -= 1;
                if indeg[w] == 0 {
                    topo[count] = w;
                    count += 1;
                }
            }
        }
        for q in (0..count).rev() {
            let v = topo[q];
            let mut min = f64::INFINITY;
            for k in out_start[v]..out_start[v + 1] {
                let e = out_e[k];
                let cand = x[e_to[e]] - e_w[e];
                if cand < min {
                    min = cand;
                }
            }
            if min != f64::INFINITY && min > x[v] {
                x[v] = min;
            }
        }
        let mut xs = vec![0.0f64; n];
        for i in 0..n {
            xs[i] = (if right { -x[root[i]] } else { x[root[i]] }) + shift[i];
        }
        results.push(xs);
    }

    let mut narrowest = 0usize;
    let mut best_width = f64::INFINITY;
    let mut mins: Vec<f64> = Vec::new();
    let mut maxs: Vec<f64> = Vec::new();
    for xs in results.iter() {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in 0..n {
            let half = g.w[i] / 2.0;
            if xs[i] - half < lo {
                lo = xs[i] - half;
            }
            if xs[i] + half > hi {
                hi = xs[i] + half;
            }
        }
        mins.push(lo);
        maxs.push(hi);
        if hi - lo < best_width {
            best_width = hi - lo;
            narrowest = mins.len() - 1;
        }
    }
    for k in 0..4 {
        let delta = if (k & 1) == 0 {
            mins[narrowest] - mins[k]
        } else {
            maxs[narrowest] - maxs[k]
        };
        if delta != 0.0 {
            for i in 0..n {
                results[k][i] += delta;
            }
        }
    }

    let mut out = vec![0.0f64; n];
    for i in 0..n {
        let mut a = results[0][i];
        let mut b = results[1][i];
        let mut c = results[2][i];
        let mut d = results[3][i];
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        if c > d {
            std::mem::swap(&mut c, &mut d);
        }
        if a > c {
            std::mem::swap(&mut a, &mut c);
        }
        if b > d {
            std::mem::swap(&mut b, &mut d);
        }
        if b > c {
            std::mem::swap(&mut b, &mut c);
        }
        out[i] = (b + c) / 2.0;
    }
    out
}
