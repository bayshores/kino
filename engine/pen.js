// Pen strokes (the pen* fields in shapeModifiers.js): each subpath of a shape's outline is drawn
// as one hand-made stroke, a filled outline whose width follows a seeded pressure and tapers at
// its ends. The outline is plain path data, so the SVG preview, the Resvg export, look and the
// Lottie export (a fill shape each frame) draw the same picture.
//
// strokePoints and strokeOutline are adapted from perfect-freehand 1.2 by Steve Ruiz
// (https://github.com/steveruizok/perfect-freehand), kept to what kino uses: finished strokes
// whose points carry their own pressure (no simulated pressure, no streamline), linear thinning,
// the default taper easings and round caps. Its license:
//
// MIT License
//
// Copyright (c) 2021 Stephen Ruiz Ltd
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software
// and associated documentation files (the "Software"), to deal in the Software without
// restriction, including without limitation the rights to use, copy, modify, merge, publish,
// distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all copies or
// substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
// BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
// NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
// DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
import { modifyContours, penOf } from "./shapeModifiers.js";
import { trimIntervals, trimOf } from "./strokeTrim.js";
import { parsePath, serializePath } from "./vectorPath.js";

// --- perfect-freehand (MIT, see above) ---
const FIXED_PI = Math.PI + 0.0001;
const neg = (A) => [-A[0], -A[1]];
const add = (A, B) => [A[0] + B[0], A[1] + B[1]];
const sub = (A, B) => [A[0] - B[0], A[1] - B[1]];
const mul = (A, n) => [A[0] * n, A[1] * n];
const per = (A) => [A[1], -A[0]];
const dpr = (A, B) => A[0] * B[0] + A[1] * B[1];
const dist = (A, B) => Math.hypot(A[0] - B[0], A[1] - B[1]);
const dist2 = (A, B) => (A[0] - B[0]) ** 2 + (A[1] - B[1]) ** 2;
const uni = (A) => { const l = Math.hypot(A[0], A[1]); return l ? [A[0] / l, A[1] / l] : [0, 0]; };
const lrp = (A, B, t) => add(A, mul(sub(B, A), t));
const prj = (A, B, c) => add(A, mul(B, c));
function rotAround(A, C, r) {
  const s = Math.sin(r), c = Math.cos(r), px = A[0] - C[0], py = A[1] - C[1];
  return [px * c - py * s + C[0], px * s + py * c + C[1]];
}
const easeStart = (t) => t * (2 - t);
const easeEnd = (t) => (t - 1) ** 3 + 1;
const radiusOf = (size, thinning, pressure) => size * (0.5 - thinning * (0.5 - pressure));

/** [x, y, pressure] points of a finished stroke as perfect-freehand's stroke points. */
export function strokePoints(input, size) {
  let pts = input;
  // Two points become five, so the outline has a middle.
  if (pts.length === 2) pts = [0, 1, 2, 3, 4].map((i) => [...lrp(pts[0], pts[1], i / 4), pts[0][2] + (pts[1][2] - pts[0][2]) * (i / 4)]);
  if (pts.length === 1) pts = [pts[0], [pts[0][0] + 1, pts[0][1] + 1, pts[0][2]]];
  const result = [{ point: [pts[0][0], pts[0][1]], pressure: pts[0][2], vector: [1, 1], distance: 0, runningLength: 0 }];
  let reached = false, running = 0, prev = result[0];
  const max = pts.length - 1;
  for (let i = 1; i < pts.length; i += 1) {
    const point = [pts[i][0], pts[i][1]];
    if (point[0] === prev.point[0] && point[1] === prev.point[1]) continue;
    const distance = dist(point, prev.point);
    running += distance;
    // Points closer than one size to the start are skipped, as the first point's direction is unsure.
    if (i < max && !reached) {
      if (running < size) continue;
      reached = true;
    }
    prev = { point, pressure: pts[i][2], vector: uni(sub(prev.point, point)), distance, runningLength: running };
    result.push(prev);
  }
  result[0].vector = result[1]?.vector ?? [0, 0];
  return result;
}

/** The outline polygon of stroke points: the left side, the end cap, the right side back, the start cap. */
export function strokeOutline(points, { size, thinning = 0.5, smoothing = 0.5, taperStart = 0, taperEnd = 0 }) {
  if (!points.length || size <= 0) return [];
  const totalLength = points.at(-1).runningLength;
  const minDistance = (size * smoothing) ** 2;
  const left = [], right = [];
  let radius = radiusOf(size, thinning, points.at(-1).pressure);
  let firstRadius;
  let prevVector = points[0].vector;
  let pl = points[0].point, pr = pl, tl = pl, tr = pr;
  let prevSharp = false;
  for (let i = 0; i < points.length; i += 1) {
    const { point, vector, runningLength, pressure } = points[i];
    if (i < points.length - 1 && totalLength - runningLength < 3) continue;
    radius = thinning ? radiusOf(size, thinning, pressure) : size / 2;
    if (firstRadius === undefined) firstRadius = radius;
    const ts = runningLength < taperStart ? easeStart(runningLength / taperStart) : 1;
    const te = totalLength - runningLength < taperEnd ? easeEnd((totalLength - runningLength) / taperEnd) : 1;
    radius = Math.max(0.01, radius * Math.min(ts, te));
    const nextVector = (i < points.length - 1 ? points[i + 1] : points[i]).vector;
    const nextDpr = i < points.length - 1 ? dpr(vector, nextVector) : 1;
    const sharp = dpr(vector, prevVector) < 0 && !prevSharp;
    const nextSharp = nextDpr < 0;
    // A turn sharper than a right angle: half a circle around the corner.
    if (sharp || nextSharp) {
      const offset = mul(per(prevVector), radius);
      for (let step = 1 / 13, t = 0; t <= 1; t += step) {
        tl = rotAround(sub(point, offset), point, FIXED_PI * t);
        left.push(tl);
        tr = rotAround(add(point, offset), point, FIXED_PI * -t);
        right.push(tr);
      }
      pl = tl;
      pr = tr;
      if (nextSharp) prevSharp = true;
      continue;
    }
    prevSharp = false;
    if (i === points.length - 1) {
      const offset = mul(per(vector), radius);
      left.push(sub(point, offset));
      right.push(add(point, offset));
      continue;
    }
    const offset = mul(per(lrp(nextVector, vector, nextDpr)), radius);
    tl = sub(point, offset);
    if (i <= 1 || dist2(pl, tl) > minDistance) { left.push(tl); pl = tl; }
    tr = add(point, offset);
    if (i <= 1 || dist2(pr, tr) > minDistance) { right.push(tr); pr = tr; }
    prevVector = vector;
  }
  const first = points[0].point;
  const last = points.length > 1 ? points.at(-1).point : add(points[0].point, [1, 1]);
  // One point: a dot.
  if (points.length === 1) {
    const start = prj(first, uni(per(sub(first, last))), -(firstRadius || radius));
    const dot = [];
    for (let step = 1 / 13, t = step; t <= 1; t += step) dot.push(rotAround(start, first, FIXED_PI * 2 * t));
    return dot;
  }
  const startCap = [], endCap = [];
  if (!taperStart) for (let step = 1 / 13, t = step; t <= 1; t += step) startCap.push(rotAround(right[0], first, FIXED_PI * t));
  const direction = per(neg(points.at(-1).vector));
  if (taperEnd) endCap.push(last);
  else {
    const start = prj(last, direction, radius);
    for (let step = 1 / 29, t = step; t < 1; t += step) endCap.push(rotAround(start, last, FIXED_PI * 3 * t));
  }
  return left.concat(endCap, right.reverse(), startCap);
}

// --- kino: a shape's centerline drawn with the pen ---
// Centerline points sit SPACING pen sizes apart (at least 1 px), at most CENTER_POINTS a layer;
// past that they sit farther apart. A path draws at most 10,000 segments (vectorPath.js), so
// the outlines keep under OUTLINE_POINTS and MAX_STROKES. Pressure and wobble are smooth seeded
// noise over PRESSURE_WAVE and WOBBLE_WAVE pen sizes of stroke (guesses checked by eye).
const SPACING = 0.3;
const CENTER_POINTS = 3000;
const OUTLINE_POINTS = 8000;
const MAX_STROKES = 400;
const PRESSURE_WAVE = 8;
const WOBBLE_WAVE = 5;

export const hash = (seed, index, salt) => {
  let h = Math.imul((seed + 1) ^ 0x9e3779b9, 0x85ebca6b) ^ Math.imul(index + salt * 0x632be5ab + 1, 0xc2b2ae35);
  h ^= h >>> 15; h = Math.imul(h, 0x2c1b3c6d); h ^= h >>> 12; h = Math.imul(h, 0x297a2d39); h ^= h >>> 15;
  return (h >>> 0) / 4294967296;
};
// Smooth seeded noise, -1..1, one new value per unit of x.
function bump(seed, salt, x) {
  const i = Math.floor(x), f = x - i, s = f * f * (3 - 2 * f);
  return (hash(seed, i, salt) * (1 - s) + hash(seed, i + 1, salt) * s) * 2 - 1;
}

const cubicAt = (p0, s, t) => {
  const m = 1 - t, a = m * m * m, b = 3 * m * m * t, c = 3 * m * t * t, d = t * t * t;
  return [a * p0[0] + b * s.c1[0] + c * s.c2[0] + d * s.end[0], a * p0[1] + b * s.c1[1] + c * s.c2[1] + d * s.end[1]];
};

// A contour as fine straight pieces: its points and the distance along it to each.
export function polyline(contour) {
  const points = [contour.start];
  let from = contour.start;
  for (const segment of contour.segments) {
    const rough = dist(from, segment.c1) + dist(segment.c1, segment.c2) + dist(segment.c2, segment.end);
    const pieces = Math.max(1, Math.min(48, Math.ceil(rough / 6)));
    for (let i = 1; i <= pieces; i += 1) points.push(cubicAt(from, segment, i / pieces));
    from = segment.end;
  }
  if (contour.closed) points.push(contour.start);
  const kept = points.filter((point, i) => !i || dist(point, points[i - 1]) > 1e-9);
  const along = [0];
  for (let i = 1; i < kept.length; i += 1) along.push(along[i - 1] + dist(kept[i], kept[i - 1]));
  return { points: kept, along, length: along.at(-1), closed: contour.closed };
}

// The point and unit direction `distance` along a polyline (a closed one wraps).
function pointAt(line, distance) {
  let d = line.closed && line.length > 0 ? ((distance % line.length) + line.length) % line.length : Math.max(0, Math.min(line.length, distance));
  let lo = 0, hi = line.along.length - 1;
  while (lo < hi - 1) { const mid = (lo + hi) >> 1; if (line.along[mid] <= d) lo = mid; else hi = mid; }
  const a = line.points[lo], b = line.points[hi] ?? a, span = line.along[hi] - line.along[lo];
  const t = span > 0 ? Math.min(1, Math.max(0, (d - line.along[lo]) / span)) : 0;
  return { point: lrp(a, b, t), direction: uni(sub(b, a)) };
}

// The [x, y, pressure] points of the stroke from `from` to `to` px along a line. The points sit on
// a grid from the line's start and pressure and wobble follow the distance, so a stroke that draws
// on keeps every point it has drawn still.
function strokeInput(line, from, to, pen, step) {
  const pressureWave = Math.max(40, pen.size * PRESSURE_WAVE), wobbleWave = Math.max(30, pen.size * WOBBLE_WAVE);
  const at = (d) => {
    const { point, direction } = pointAt(line, d);
    const pressure = Math.max(0.05, Math.min(0.95, 0.5 + 0.3 * bump(pen.seed, 1, d / pressureWave) + 0.12 * bump(pen.seed, 2, (d * 3) / pressureWave)));
    const wobble = pen.jitter ? pen.jitter * (0.75 * bump(pen.seed, 3, d / wobbleWave) + 0.25 * bump(pen.seed, 4, (d * 3) / wobbleWave)) : 0;
    return [point[0] - direction[1] * wobble, point[1] + direction[0] * wobble, pressure];
  };
  const input = [at(from)];
  for (let d = (Math.floor(from / step) + 1) * step; d < to - step * 0.25; d += step) input.push(at(d));
  input.push(at(to));
  return input;
}

// The stretches [from, to] of each line the trim keeps. "together": each line by the same
// fractions (as a trimmed stroke draws, strokeTrim.js); "sequence": the lines one after another.
function keptStretches(lines, trim, order) {
  if (order !== "sequence") return lines.map((line) => {
    const kept = trimIntervals(line.length, trim);
    // A closed line's kept part that runs over its start is one stroke.
    if (line.closed && kept.length === 2 && kept[0][1] >= line.length && kept[1][0] <= 0) return [[kept[0][0], line.length + kept[1][1]]];
    return kept;
  });
  const total = lines.reduce((sum, line) => sum + line.length, 0);
  const kept = trimIntervals(total, trim);
  let start = 0;
  return lines.map((line) => {
    const own = kept.map(([a, b]) => [Math.max(a, start) - start, Math.min(b, start + line.length) - start]).filter(([a, b]) => b > a);
    start += line.length;
    return own;
  });
}

// A closed polygon as smooth curves: quadratic curves through the middles of its sides, each
// bent toward the corner between them (written as cubics).
function polygonContour(points) {
  const round = (point) => [Math.round(point[0] * 100) / 100, Math.round(point[1] * 100) / 100];
  const n = points.length;
  const middle = (i) => lrp(points[i % n], points[(i + 1) % n], 0.5);
  const start = middle(n - 1);
  const segments = [];
  let from = start;
  for (let i = 0; i < n; i += 1) {
    const control = points[i], end = middle(i);
    segments.push({ c1: round(lrp(from, control, 2 / 3)), c2: round(lrp(end, control, 2 / 3)), end: round(end) });
    from = end;
  }
  return { start: round(start), segments, closed: true };
}

/**
 * Pen outlines of centerline `contours` (vectorPath.js form): one closed contour a stroke, to fill
 * with the stroke paint. `pen` is shapeModifiers.js penOf; `trim` is strokeTrim.js trimOf: the
 * centerline is trimmed before it is outlined, so a draw-on keeps a tapered tip. A hatch fill
 * (hatch.js) draws more strokes: it passes its own `maxStrokes` (at most 400 a layer otherwise).
 */
export function penOutline(contours, pen, trim = { start: 0, end: 1, offset: 0 }, maxStrokes = MAX_STROKES) {
  if (!pen || !(pen.size > 0)) return [];
  const lines = contours.map(polyline).filter((line) => line.length > 1e-6);
  const total = lines.reduce((sum, line) => sum + line.length, 0);
  const step = Math.max(pen.step ?? 1, pen.size * SPACING, total / CENTER_POINTS);
  const polygons = [];
  keptStretches(lines, trim, pen.order).forEach((stretches, index) => {
    const line = lines[index];
    for (const [from, to] of stretches) {
      if (to - from < 0.5 || polygons.length >= maxStrokes) continue;
      const points = strokePoints(strokeInput(line, from, to, pen, step), pen.size);
      const outline = strokeOutline(points, { size: pen.size, thinning: pen.thinning,
        taperStart: pen.taperStart * line.length, taperEnd: pen.taperEnd * line.length });
      if (outline.length >= 3) polygons.push(outline);
    }
  });
  const count = polygons.reduce((sum, polygon) => sum + polygon.length, 0);
  const stride = Math.ceil(count / OUTLINE_POINTS);
  return polygons.map((polygon) => polygonContour(stride > 1 ? polygon.filter((_, i) => i % stride === 0) : polygon))
    .filter((contour) => contour.segments.length >= 3);
}

// Outlines kept by their source path data, pen, trim and modifiers (the boil step is in the pen's
// seed), so a still or looping stroke is outlined once. At most OUTLINE_CACHE entries and
// OUTLINE_CHARS characters of keys and path data (a long path's key holds its whole source),
// oldest out.
const OUTLINE_CACHE = 256;
const OUTLINE_CHARS = 16_000_000;
const outlines = new Map();
let outlineChars = 0;

/**
 * The pen outline path data of a shape whose centerline is path data `source`, for a layer state
 * (with its `type`) at `time` seconds, or "" when it draws no pen stroke. Shape modifiers bend the
 * centerline first.
 */
export function penPath(source, state, time = 0) {
  const pen = penOf(state, time);
  if (!pen) return "";
  const trim = trimOf(state);
  const key = JSON.stringify([source, pen, trim.start, trim.end, trim.offset, modifierKey(state, time)]);
  const known = outlines.get(key);
  if (known !== undefined) return known;
  const d = serializePath(penOutline(modifyContours(parsePath(source), state, time), pen, { start: trim.start, end: trim.end, offset: trim.offset }));
  outlineChars += key.length + d.length;
  outlines.set(key, d);
  while (outlines.size > OUTLINE_CACHE || (outlineChars > OUTLINE_CHARS && outlines.size > 1)) {
    const [oldest, value] = outlines.entries().next().value;
    outlines.delete(oldest);
    outlineChars -= oldest.length + value.length;
  }
  return d;
}

// What the shape modifiers do at `time`: the fields they read, and the roughen's boil step.
export function modifierKey(state, time) {
  const boil = Number.isFinite(state.roughenBoil) && state.roughenBoil > 0 && state.roughenSize > 0 ? Math.floor(time * state.roughenBoil + 1e-6) : 0;
  return [state.width, state.height, state.roundCorners, state.bloatAmount, state.twistAngle, state.twistX, state.twistY, state.zigzagSize, state.zigzagCount,
    state.zigzagPoints, state.offsetAmount, state.offsetJoin, state.roughenSize, state.roughenDetail, state.roughenSeed, state.roughenStyle, state.roughenAngle, boil];
}
