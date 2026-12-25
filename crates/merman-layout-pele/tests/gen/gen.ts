// Generates differential fixtures for the merman-layout-pele Rust port.
// Runs Pele's layout engine on seeded random graphs and writes inputs and
// outputs as JSON. Usage: node gen.mjs <out-dir>
import { layered, lnode, ledge, Kind } from '../src/layout/layered.js';
import { compoundLayout, cnode, inheritCrossedDirections } from '../src/layout/compound.js';
import { wrapComponents } from '../src/layout/components.js';
import { laneLayout } from '../src/layout/lanes.js';
import * as fs from 'node:fs';
import * as path from 'node:path';

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0; a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const DIRS = ['TB', 'BT', 'LR', 'RL'];

// JSON: NaN -> null (Rust reads null back as NaN).
const dump = (value) => JSON.stringify(value, (k, v) => (typeof v === 'number' && Number.isNaN(v) ? null : v));

function lnodeFrom(s) {
  const n = lnode(s.w, s.h, s.kind ?? Kind.Node);
  n.pin = s.pin ?? 0;
  n.hint = s.hint ?? NaN;
  n.key = s.key ?? NaN;
  n.span = s.span ?? 0;
  return n;
}

function ledgeFrom(s) {
  const e = ledge(s.tail, s.head, s.minlen ?? 1, s.labelW ?? 0, s.labelH ?? 0);
  e.tailDx = s.tailDx ?? 0;
  e.headDx = s.headDx ?? 0;
  e.tailFixed = s.tailFixed ?? false;
  e.headFixed = s.headFixed ?? false;
  return e;
}

function layeredCase(id, nodeSpecs, edgeSpecs, options) {
  const run = () => {
    const nodes = nodeSpecs.map(lnodeFrom);
    const edges = edgeSpecs.map(ledgeFrom);
    const result = layered(nodes, edges, options);
    return {
      nodes: nodes.map((n) => ({ x: n.x, y: n.y, rank: n.rank })),
      edges: edges.map((e) => ({
        reversed: e.reversed,
        points: e.points,
        labelX: e.labelX,
        labelY: e.labelY,
        tailDx: e.tailDx,
        headDx: e.headDx,
      })),
      width: result.width,
      height: result.height,
      crossings: result.crossings ?? null,
      declared: result.declared ?? null,
    };
  };
  const first = run();
  const again = run();
  if (dump(first) !== dump(again)) throw new Error(`nondeterministic layered case ${id}`);
  return { id, nodes: nodeSpecs, edges: edgeSpecs, options, out: first };
}

function randomLayered(seed) {
  const rnd = mulberry32(seed);
  const n = 1 + Math.floor(rnd() * 24);
  const keyed = rnd() < 0.3;
  const nodes = [];
  for (let i = 0; i < n; i++) {
    const w = 20 + rnd() * 100;
    const h = 16 + rnd() * 44;
    nodes.push({
      w, h, kind: Kind.Node,
      pin: rnd() < 0.06 ? (rnd() < 0.5 ? -1 : 1) : 0,
      hint: NaN,
      key: keyed ? rnd() * 100 : NaN,
      span: rnd() < 0.35 ? w * (0.4 + rnd() * 0.6) : 0,
    });
  }
  const edges = [];
  const m = Math.floor(rnd() * 2.2 * n);
  for (let i = 0; i < m; i++) {
    const tail = Math.floor(rnd() * n);
    let head = Math.floor(rnd() * n);
    if (n > 1 && rnd() >= 0.05) while (head === tail) head = Math.floor(rnd() * n);
    const labelled = rnd() < 0.3;
    const e = { tail, head, minlen: rnd() < 0.15 ? 2 : 1, labelW: labelled ? 20 + rnd() * 50 : 0, labelH: labelled ? 12 + rnd() * 10 : 0 };
    if (nodes[tail].span > 0 && rnd() < 0.3) { e.tailDx = (rnd() - 0.5) * nodes[tail].span; e.tailFixed = rnd() < 0.3; }
    if (nodes[head].span > 0 && rnd() < 0.3) { e.headDx = (rnd() - 0.5) * nodes[head].span; e.headFixed = rnd() < 0.3; }
    edges.push(e);
  }
  const tracks = rnd() < 0.22;
  const options = {
    nodeSep: 20 + rnd() * 40,
    edgeSep: 8 + rnd() * 10,
    rankSep: 30 + rnd() * 40,
    portSep: 20,
    tracks,
    straight: !tracks && rnd() < 0.15,
    apart: rnd() < 0.2,
    headRoom: rnd() < 0.5 ? 8 + rnd() * 8 : 0,
  };
  if (rnd() < 0.3) {
    const ng = 1 + Math.floor(rnd() * 3);
    const of = [];
    for (let i = 0; i < n; i++) of.push(rnd() < 0.7 ? Math.floor(rnd() * ng) : -1);
    const parent = [];
    for (let g = 0; g < ng; g++) parent.push(g > 0 && rnd() < 0.4 ? Math.floor(rnd() * g) : -1);
    options.groups = { of, parent };
  }
  if (rnd() < 0.15) options.orderOnly = true;
  return layeredCase(`layered-${String(seed).padStart(4, '0')}`, nodes, edges, options);
}

function cnodeFrom(s) {
  const n = cnode(s.w, s.h, s.parent ?? -1);
  n.isGroup = s.isGroup ?? false;
  n.dir = s.dir ?? undefined;
  n.padX = s.padX ?? 0;
  n.padTop = s.padTop ?? 0;
  n.padBottom = s.padBottom ?? 0;
  n.minW = s.minW ?? 0;
  n.seq = s.seq ?? 0;
  n.span = s.span ?? 0;
  return n;
}

function compoundCase(id, nodeSpecs, edgeSpecs, rootDir, options) {
  const run = () => {
    const nodes = nodeSpecs.map(cnodeFrom);
    inheritCrossedDirections(nodes, edgeSpecs.map((e) => [e.src, e.dst]));
    const edges = edgeSpecs.map((s) => ({
      src: s.src, dst: s.dst, minlen: s.minlen ?? 1,
      labelW: s.labelW ?? 0, labelH: s.labelH ?? 0,
      route: [], labelX: 0, labelY: 0,
    }));
    const result = compoundLayout(nodes, edges, rootDir, options);
    return {
      nodes: nodes.map((n) => ({ x: n.x, y: n.y, w: n.w, h: n.h })),
      edges: edges.map((e) => ({ src: e.src, dst: e.dst, route: e.route, labelX: e.labelX, labelY: e.labelY })),
      width: result.width,
      height: result.height,
    };
  };
  const first = run();
  const again = run();
  if (dump(first) !== dump(again)) throw new Error(`nondeterministic compound case ${id}`);
  // Serialize nodes with post-inherit directions, as the layout sees them.
  const seen = nodeSpecs.map(cnodeFrom);
  inheritCrossedDirections(seen, edgeSpecs.map((e) => [e.src, e.dst]));
  const nodesIn = seen.map((n, i) => ({ ...nodeSpecs[i], dir: n.dir ?? null }));
  return { id, nodes: nodesIn, edges: edgeSpecs, rootDir, options, out: first };
}

function randomCompound(seed) {
  const rnd = mulberry32(seed);
  const leaves = 2 + Math.floor(rnd() * 13);
  const ng = Math.floor(rnd() * 4);
  const nodes = [];
  for (let i = 0; i < leaves; i++) {
    nodes.push({
      w: 20 + rnd() * 100, h: 16 + rnd() * 44,
      parent: ng > 0 && rnd() < 0.65 ? leaves + Math.floor(rnd() * ng) : -1,
      isGroup: false, dir: null,
      padX: 0, padTop: 0, padBottom: 0, minW: 0,
      seq: i, span: rnd() < 0.25 ? 20 + rnd() * 40 : 0,
    });
  }
  for (let g = 0; g < ng; g++) {
    nodes.push({
      w: 0, h: 0,
      parent: g > 0 && rnd() < 0.4 ? leaves + g - 1 - Math.floor(rnd() * g) : -1,
      isGroup: true, dir: rnd() < 0.25 ? DIRS[Math.floor(rnd() * 4)] : null,
      padX: 8 + rnd() * 8, padTop: 24 + rnd() * 16, padBottom: 8 + rnd() * 8,
      minW: rnd() < 0.2 ? 40 + rnd() * 80 : 0,
      seq: leaves + g, span: rnd() < 0.25 ? 20 + rnd() * 40 : 0,
    });
  }
  const edges = [];
  const m = Math.floor(rnd() * 2 * leaves);
  for (let i = 0; i < m; i++) {
    const src = ng > 0 && rnd() < 0.08 ? leaves + Math.floor(rnd() * ng) : Math.floor(rnd() * leaves);
    let dst = Math.floor(rnd() * leaves);
    if (rnd() < 0.06 && ng > 0 && src < leaves) {
      // Edge into an ancestor group: exercises the stray path.
      let a = nodes[src].parent;
      if (a >= 0) dst = a;
    }
    if (rnd() >= 0.05) while (dst === src) dst = Math.floor(rnd() * leaves);
    const labelled = rnd() < 0.3;
    edges.push({ src, dst, minlen: rnd() < 0.15 ? 2 : 1, labelW: labelled ? 20 + rnd() * 50 : 0, labelH: labelled ? 12 + rnd() * 10 : 0 });
  }
  const tracks = rnd() < 0.22;
  const options = {
    nodeSep: 20 + rnd() * 40,
    edgeSep: 8 + rnd() * 10,
    rankSep: 30 + rnd() * 40,
    portSep: 20,
    tracks,
    straight: !tracks && rnd() < 0.15,
    apart: rnd() < 0.2,
    headRoom: rnd() < 0.5 ? 8 + rnd() * 8 : 0,
  };
  const rootDir = DIRS[Math.floor(rnd() * 4)];
  return compoundCase(`compound-${String(seed).padStart(4, '0')}`, nodes, edges, rootDir, options);
}

function componentsCase(id, nodeSpecs, edgeSpecs, width, gap) {
  const run = () => {
    const nodes = nodeSpecs.map(cnodeFrom);
    const edges = edgeSpecs.map((s) => ({
      src: s.src, dst: s.dst, minlen: s.minlen ?? 1,
      labelW: s.labelW ?? 0, labelH: s.labelH ?? 0,
      route: [], labelX: 0, labelY: 0,
    }));
    compoundLayout(nodes, edges, 'TB', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 });
    const result = wrapComponents(nodes, edges, width, gap);
    return {
      nodes: nodes.map((n) => ({ x: n.x, y: n.y })),
      edges: edges.map((e) => ({ route: e.route, labelX: e.labelX, labelY: e.labelY })),
      result: result ?? null,
    };
  };
  const first = run();
  const again = run();
  if (dump(first) !== dump(again)) throw new Error(`nondeterministic components case ${id}`);
  return { id, nodes: nodeSpecs, edges: edgeSpecs, width, gap, out: first };
}

function randomComponents(seed) {
  const rnd = mulberry32(seed);
  const parts = 2 + Math.floor(rnd() * 3);
  const nodes = [];
  const edges = [];
  for (let p = 0; p < parts; p++) {
    const base = nodes.length;
    const n = 1 + Math.floor(rnd() * 5);
    for (let i = 0; i < n; i++) {
      nodes.push({ w: 20 + rnd() * 80, h: 16 + rnd() * 40, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: nodes.length, span: 0 });
    }
    for (let i = 1; i < n; i++) {
      if (rnd() < 0.8) {
        const labelled = rnd() < 0.3;
        edges.push({ src: base + Math.floor(rnd() * i), dst: base + i, minlen: 1, labelW: labelled ? 24 + rnd() * 40 : 0, labelH: labelled ? 14 : 0 });
      }
    }
  }
  const width = 120 + rnd() * 400;
  return componentsCase(`components-${String(seed).padStart(4, '0')}`, nodes, edges, width, 20 + rnd() * 20);
}

function lanesCase(id, nodeSpecs, edgeSpecs, dir, options, lanePad) {
  const run = () => {
    const nodes = nodeSpecs.map(cnodeFrom);
    const edges = edgeSpecs.map((s) => ({
      src: s.src, dst: s.dst, minlen: s.minlen ?? 1,
      labelW: s.labelW ?? 0, labelH: s.labelH ?? 0,
      route: [], labelX: 0, labelY: 0,
    }));
    const result = laneLayout(nodes, edges, dir, options, lanePad);
    return {
      nodes: nodes.map((n) => ({ x: n.x, y: n.y, w: n.w, h: n.h })),
      edges: edges.map((e) => ({ src: e.src, dst: e.dst, route: e.route, labelX: e.labelX, labelY: e.labelY })),
      width: result.width,
      height: result.height,
    };
  };
  const first = run();
  const again = run();
  if (dump(first) !== dump(again)) throw new Error(`nondeterministic lanes case ${id}`);
  return { id, nodes: nodeSpecs, edges: edgeSpecs, dir, options, lanePad, out: first };
}

function randomLanes(seed) {
  const rnd = mulberry32(seed);
  const laneCount = 1 + Math.floor(rnd() * 3);
  const nodes = [];
  const edges = [];
  const childIds = [];
  // Lanes are declared as groups after their members in the nodes array? Pele's
  // swimlane lists groups last-declared first; build members then lanes.
  const lanes = [];
  for (let l = 0; l < laneCount; l++) {
    const members = [];
    const count = 1 + Math.floor(rnd() * 5);
    for (let i = 0; i < count; i++) {
      const id = nodes.length;
      nodes.push({ w: 30 + rnd() * 80, h: 18 + rnd() * 40, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: nodes.length, span: 0 });
      members.push(id);
      childIds.push(id);
    }
    // Occasionally a nested group inside the lane.
    if (rnd() < 0.3 && members.length >= 2) {
      const gid = nodes.length;
      const take = members.splice(0, 2);
      nodes.push({ w: 0, h: 0, parent: -1, isGroup: true, dir: null, padX: 8 + rnd() * 6, padTop: 20 + rnd() * 10, padBottom: 8 + rnd() * 6, minW: 0, seq: nodes.length, span: 0 });
      for (const m of take) nodes[m].parent = gid;
      members.push(gid);
    }
    lanes.push(members);
  }
  for (let l = 0; l < laneCount; l++) {
    const gid = nodes.length;
    nodes.push({ w: 0, h: 0, parent: -1, isGroup: true, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: nodes.length, span: 0 });
    for (const m of lanes[l]) nodes[m].parent = gid;
  }
  const m = Math.floor(rnd() * 2.5 * childIds.length);
  for (let i = 0; i < m; i++) {
    const src = childIds[Math.floor(rnd() * childIds.length)];
    let dst = childIds[Math.floor(rnd() * childIds.length)];
    if (childIds.length > 1 && rnd() >= 0.05) while (dst === src) dst = childIds[Math.floor(rnd() * childIds.length)];
    const labelled = rnd() < 0.3;
    edges.push({ src, dst, minlen: rnd() < 0.15 ? 2 : 1, labelW: labelled ? 20 + rnd() * 50 : 0, labelH: labelled ? 12 + rnd() * 10 : 0 });
  }
  const dir = rnd() < 0.5 ? 'TB' : 'LR';
  const options = {
    nodeSep: 20 + rnd() * 40,
    edgeSep: 8 + rnd() * 10,
    rankSep: 30 + rnd() * 40,
    portSep: 20,
    headRoom: rnd() < 0.5 ? 8 + rnd() * 8 : 0,
  };
  return lanesCase(`lanes-${String(seed).padStart(4, '0')}`, nodes, edges, dir, options, rnd() < 0.3 ? 12 : 24);
}

const outDir = process.argv[2];
if (!outDir) throw new Error('usage: node gen.mjs <out-dir>');
fs.mkdirSync(outDir, { recursive: true });

const layeredCases = [
  layeredCase('layered-empty', [], [], { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  layeredCase('layered-single', [{ w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }], [], { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  layeredCase('layered-pair', [{ w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }, { w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }], [{ tail: 0, head: 1, minlen: 1, labelW: 0, labelH: 0 }], { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  layeredCase('layered-self-loop', [{ w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }], [{ tail: 0, head: 0, minlen: 1, labelW: 0, labelH: 0 }], { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  layeredCase('layered-parallel-labels', [{ w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }, { w: 96, h: 36, kind: Kind.Node, pin: 0, hint: NaN, key: NaN, span: 0 }], [
    { tail: 0, head: 1, minlen: 1, labelW: 40, labelH: 16 },
    { tail: 0, head: 1, minlen: 1, labelW: 30, labelH: 16 },
  ], { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
];
for (let seed = 1; seed <= 85; seed++) layeredCases.push(randomLayered(seed));

const compoundCases = [
  compoundCase('compound-single', [{ w: 96, h: 36, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 0, span: 0 }], [], 'TB', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  compoundCase('compound-pair', [
    { w: 96, h: 36, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 0, span: 0 },
    { w: 96, h: 36, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 1, span: 0 },
  ], [{ src: 0, dst: 1, minlen: 1, labelW: 0, labelH: 0 }], 'LR', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  compoundCase('compound-one-group', [
    { w: 96, h: 36, parent: 2, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 0, span: 0 },
    { w: 96, h: 36, parent: 2, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 1, span: 0 },
    { w: 0, h: 0, parent: -1, isGroup: true, dir: null, padX: 12, padTop: 32, padBottom: 12, minW: 0, seq: 2, span: 0 },
  ], [{ src: 0, dst: 1, minlen: 1, labelW: 40, labelH: 16 }], 'TB', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  compoundCase('compound-cross-border', [
    { w: 96, h: 36, parent: 2, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 0, span: 0 },
    { w: 96, h: 36, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 1, span: 0 },
    { w: 0, h: 0, parent: -1, isGroup: true, dir: null, padX: 12, padTop: 32, padBottom: 12, minW: 0, seq: 2, span: 0 },
  ], [{ src: 0, dst: 1, minlen: 1, labelW: 40, labelH: 16 }], 'TB', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
  compoundCase('compound-self-loop', [
    { w: 96, h: 36, parent: -1, isGroup: false, dir: null, padX: 0, padTop: 0, padBottom: 0, minW: 0, seq: 0, span: 0 },
  ], [{ src: 0, dst: 0, minlen: 1, labelW: 40, labelH: 16 }], 'TB', { nodeSep: 50, edgeSep: 10, rankSep: 50, portSep: 20 }),
];
for (let seed = 1; seed <= 65; seed++) compoundCases.push(randomCompound(seed));

const componentsCases = [];
for (let seed = 1; seed <= 18; seed++) componentsCases.push(randomComponents(seed));

fs.writeFileSync(path.join(outDir, 'layered.json'), dump({ suite: 'layered', cases: layeredCases }));
fs.writeFileSync(path.join(outDir, 'compound.json'), dump({ suite: 'compound', cases: compoundCases }));
fs.writeFileSync(path.join(outDir, 'components.json'), dump({ suite: 'components', cases: componentsCases }));

const lanesCases = [];
for (let seed = 1; seed <= 22; seed++) lanesCases.push(randomLanes(seed));
fs.writeFileSync(path.join(outDir, 'lanes.json'), dump({ suite: 'lanes', cases: lanesCases }));
console.log(`wrote ${layeredCases.length} layered, ${compoundCases.length} compound, ${componentsCases.length} components, ${lanesCases.length} lanes cases`);
