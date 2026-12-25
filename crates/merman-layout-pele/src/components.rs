//! Port of Pele `src/layout/components.ts`: moves disconnected parts into
//! rows without changing the layout inside a part.

use std::collections::HashMap;

use crate::compound::{CEdge, CNode, CompoundResult};
use crate::layered::{js_max, js_min};

struct Part {
    nodes: Vec<usize>,
    edges: Vec<usize>,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

fn include(p: &mut Part, x: f64, y: f64, w: f64, h: f64) {
    p.left = js_min(p.left, x - w / 2.0);
    p.top = js_min(p.top, y - h / 2.0);
    p.right = js_max(p.right, x + w / 2.0);
    p.bottom = js_max(p.bottom, y + h / 2.0);
}

/// Wraps disconnected components into rows of at most `width`, `gap` apart.
/// Returns `None` when there is a single component or wrapping would not
/// shrink the drawing.
pub fn wrap_components(
    nodes: &mut [CNode],
    edges: &mut [CEdge],
    width: f64,
    gap: f64,
) -> Option<CompoundResult> {
    let n = nodes.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (i, node) in nodes.iter().enumerate() {
        if node.parent >= 0 {
            let p = node.parent as usize;
            let ra = root(&mut parent, i);
            let r = root(&mut parent, p);
            parent[ra] = r;
        }
    }
    for e in edges.iter() {
        let ra = root(&mut parent, e.src);
        let r = root(&mut parent, e.dst);
        parent[ra] = r;
    }

    // Insertion-ordered: JS Map iteration order.
    let mut parts: Vec<Part> = Vec::new();
    let mut by_root: HashMap<usize, usize> = HashMap::new();
    for (i, c) in nodes.iter().enumerate() {
        let id = root(&mut parent, i);
        let pi = *by_root.entry(id).or_insert_with(|| {
            parts.push(Part {
                nodes: Vec::new(),
                edges: Vec::new(),
                left: f64::INFINITY,
                top: f64::INFINITY,
                right: f64::NEG_INFINITY,
                bottom: f64::NEG_INFINITY,
            });
            parts.len() - 1
        });
        let (cx, cy, cw, ch) = (c.x, c.y, c.w, c.h);
        let part = &mut parts[pi];
        part.nodes.push(i);
        include(part, cx, cy, cw, ch);
    }
    if parts.len() < 2 {
        return None;
    }
    for (ei, e) in edges.iter().enumerate() {
        let id = root(&mut parent, e.src);
        let part = &mut parts[by_root[&id]];
        part.edges.push(ei);
        for k in (0..e.route.len()).step_by(3) {
            include(part, e.route[k], e.route[k + 1], 0.0, 0.0);
        }
        if e.label_w > 0.0 {
            include(part, e.label_x, e.label_y, e.label_w, e.label_h);
        }
    }

    let mut x = 0.0;
    let mut y = 0.0;
    let mut row_height = 0.0;
    let mut right = 0.0;
    let mut from = f64::INFINITY;
    let mut to = f64::NEG_INFINITY;
    let mut shifts: Vec<f64> = Vec::new();
    for part in &parts {
        let w = part.right - part.left;
        let h = part.bottom - part.top;
        if x > 0.0 && x + w > width {
            y += row_height + gap;
            x = 0.0;
            row_height = 0.0;
        }
        shifts.push(x - part.left);
        shifts.push(y - part.top);
        from = js_min(from, part.left);
        to = js_max(to, part.right);
        right = js_max(right, x + w);
        row_height = js_max(row_height, h);
        x += w + gap;
    }
    if right >= to - from {
        return None;
    }
    let mut k = 0;
    for part in &parts {
        let dx = shifts[k];
        let dy = shifts[k + 1];
        k += 2;
        for &ni in &part.nodes {
            nodes[ni].x += dx;
            nodes[ni].y += dy;
        }
        for &ei in &part.edges {
            let e = &mut edges[ei];
            for j in (0..e.route.len()).step_by(3) {
                e.route[j] += dx;
                e.route[j + 1] += dy;
            }
            e.label_x += dx;
            e.label_y += dy;
        }
    }
    Some(CompoundResult {
        width: right,
        height: y + row_height,
    })
}
