// Differential fixture generator for Pele's routePath edge smoothing.
// Run from a Pele clone (see README.md): bun route_path_gen.ts <out-dir>

import { writeFileSync } from 'fs';
import path from 'path';

const { routePath } = await import(path.resolve('src/svg/edges.ts'));

const outDir = process.argv[2];
if (!outDir) throw new Error('usage: bun route_path_gen.ts <out-dir>');

function mulberry32(seed) {
  let state = seed >>> 0;
  return () => {
    state |= 0;
    state = (state + 0x6d2b79f5) | 0;
    let value = Math.imul(state ^ (state >>> 15), 1 | state);
    value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

const cases = [];
const add = (id, axis, points) => {
  const route = points.flatMap(([x, y]) => [x, y, axis]);
  const first = routePath(route.slice(), undefined, 0, 0).d;
  const second = routePath(route.slice(), undefined, 0, 0).d;
  if (first !== second) throw new Error(`${id}: nondeterministic`);
  cases.push({ id, axis, points, d: first });
};

for (let seed = 1; seed <= 40; seed++) {
  const rnd = mulberry32(seed);
  const axis = seed % 2;
  const points = [];
  let x = rnd() * 400;
  let y = rnd() * 400;
  points.push([x, y]);
  const segments = 2 + Math.floor(rnd() * 5);
  for (let s = 0; s < segments; s++) {
    const length = 10 + rnd() * 120;
    const sign = rnd() < 0.5 ? -1 : 1;
    if (rnd() < 0.6) {
      if (rnd() < 0.5) x += sign * length;
      else y += sign * length;
    } else {
      x += sign * length;
      y += (rnd() < 0.5 ? -1 : 1) * (10 + rnd() * 120);
    }
    points.push([Math.round(x * 1000) / 1000, Math.round(y * 1000) / 1000]);
  }
  const deduped = points.filter(
    (point, index) =>
      index === 0 ||
      Math.abs(point[0] - points[index - 1][0]) >= 0.01 ||
      Math.abs(point[1] - points[index - 1][1]) >= 0.01,
  );
  if (deduped.length < 2) continue;
  add(`route-${seed}`, axis, deduped);
}

// Degenerate and boundary shapes.
add('single-diagonal', 0, [[10, 10], [90, 70]]);
add('single-vertical', 1, [[10, 10], [10, 90]]);
add('collinear-run', 0, [[0, 0], [50, 0], [120, 0], [200, 0]]);
add('duplicate-point', 1, [[0, 0], [50, 0], [50, 0], [50, 80], [120, 80]]);
add('near-duplicate', 0, [[0, 0], [50, 0], [50.004, 0], [50, 80], [120, 80]]);
add('tight-zigzag', 0, [[0, 0], [0, 14], [40, 14], [40, 30], [80, 30]]);
add('corner-then-s', 1, [[200, 260], [200, 104], [148, 69]]);
add('s-then-corners', 0, [[0, 0], [60, 44], [60, 90], [20, 90], [20, 140]]);

// Stepped routes: every turn rounds with a quadratic capped at CORNER.
const addStepped = (id, axis, points) => {
  const route = points.flatMap(([x, y]) => [x, y, axis]);
  const first = routePath(route.slice(), 'step', 0, 0).d;
  const second = routePath(route.slice(), 'step', 0, 0).d;
  if (first !== second) throw new Error(`${id}: nondeterministic`);
  cases.push({ id, axis, points, stepped: true, d: first });
};
addStepped('stepped-simple', 0, [[10, 10], [10, 60], [90, 60], [90, 120]]);
addStepped('stepped-shared-legs', 0, [[0, 0], [0, 100], [50, 100], [50, 40], [120, 40], [120, 140]]);
addStepped('stepped-tight', 1, [[10, 10], [10, 28], [80, 28], [80, 30], [160, 30]]);
addStepped('stepped-flat-run', 0, [[0, 0], [60, 0], [60, 0], [60, 50], [140, 50]]);

writeFileSync(
  path.join(outDir, 'route_path.json'),
  JSON.stringify({ suite: 'routePath', cases }),
);
console.log(`wrote ${cases.length} routePath cases`);
