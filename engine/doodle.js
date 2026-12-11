// Hand-drawn marks (doodles) made as centerline path data for the pen (pen.js), so a doodle is a
// plain path layer afterward: its stroke color, pen fields, draw-on and boil all stay editable.
//
//   doodlePath({kind, seed}, width, height) -> SVG path data, one open subpath a stroke, in the
//   order a hand draws them (penOrder "sequence" draws them one after another).
//   kind  circle, underline, double-underline, arrow, cross, check, star, sparkle, bracket,
//         frame, scribble, spiral or burst
//   seed  0..9999: which variant; the same seed draws the same mark                        (0)
//   poses 2..12: draws the mark that many times as the layer's poses (poses.js), each copy
//         after the first with its points moved, so it wiggles or flickers on twos      (none)
//   wiggle 0.005..0.1: how far a pose's points move, a share of the box; tips and stroke ends
//         move half again as far                                                       (0.03)
//
// `around` (withDoodle) sizes the layer to another layer's box plus `pad`, once, at edit time
// (a bake, not a link: the receipt says to send the doodle again if that layer moves). Where the
// mark goes for each kind:
//   enclose  circle, burst (a loop or rays around the box), frame, bracket (on its edges)
//   cover    cross, scribble (over the box)
//   under    underline, double-underline (a band under the box)
//   beside   arrow (left of it, pointing at it), check, spiral (right of it), star, sparkle
//            (at its top right corner); the other side when the frame has no room
// Every number below (overshoot, drift, wobble, sizes) is a guess tuned by eye on the sheet
// in the commit that added this file.
import { serializePath } from "./vectorPath.js";
import { layoutText, resizeTextLayer } from "./textLayout.js";
import { componentGeometry, point, worldMatrix } from "./geometry.js";

export const DOODLE_KINDS = ["circle", "underline", "double-underline", "arrow", "cross", "check", "star", "sparkle", "bracket", "frame", "scribble", "spiral", "burst"];
const KEYS = ["kind", "around", "pad", "seed", "poses", "wiggle"];
const MAX_DOODLE_POSES = 12;
// How far a pose's points move, a share of the box: 0.03 moves them 2 to 4% (tips 3 to 6%), which
// reads as a wiggle at a glance; 0.01 is a faint one.
export const DOODLE_WIGGLE = 0.03;
const PLACES = { circle: "enclose", burst: "enclose", frame: "enclose", bracket: "enclose", cross: "cover", scribble: "cover", underline: "under", "double-underline": "under",
  arrow: "beside", check: "beside", spiral: "beside", star: "beside", sparkle: "beside" };
// The box of a doodle with no size given and no `around`.
const SIZES = { underline: [360, 40], "double-underline": [360, 60], arrow: [240, 150], bracket: [360, 160], frame: [360, 200], circle: [360, 220], scribble: [360, 120] };
const DEFAULT_SIZE = [240, 240];
export const DOODLE_PAD = 16;
const TAU = Math.PI * 2;
// The loop of a circle is a superellipse |x|^n + |y|^n = 1 (rounder than a box, squarer than an
// ellipse, as a ring drawn around a word is); RING_ROOM is how much of it the box's corners may
// reach, so the inner pass of the loop (it drifts in by up to 5%) still clears them.
const RING_POWER = 2.5;
const RING_ROOM = 0.8;

// mulberry32: a small seeded random source, the same numbers for the same seed.
function random(seed) {
  let a = (seed * 2654435761 + 0x9e3779b9) >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** The fields a `doodle` shorthand takes, checked: a plain Error names the bad one. */
export function doodleOptions(given) {
  if (typeof given === "string") given = { kind: given };
  if (!given || typeof given !== "object" || Array.isArray(given)) throw new Error(`doodle is a kind (${DOODLE_KINDS.join(", ")}) or {${KEYS.join(", ")}}.`);
  const extra = Object.keys(given).filter((key) => !KEYS.includes(key));
  if (extra.length) throw new Error(`doodle has no ${extra.join(", ")}; it takes ${KEYS.join(", ")} (color is the layer's stroke, size its penSize).`);
  if (!DOODLE_KINDS.includes(given.kind)) throw new Error(`doodle kind is ${DOODLE_KINDS.map((name) => `"${name}"`).join(", ")}.`);
  const number = (key, min, max, fallback) => {
    if (given[key] === undefined) return fallback;
    if (!(typeof given[key] === "number" && Number.isFinite(given[key]) && given[key] >= min && given[key] <= max)) throw new Error(`doodle ${key} is a number from ${min} to ${max}.`);
    return given[key];
  };
  if (given.around !== undefined && !(typeof given.around === "string" && given.around.trim())) throw new Error(`doodle around is a layer's name or code, such as "title".`);
  if (given.poses !== undefined && !(Number.isInteger(given.poses) && given.poses >= 2 && given.poses <= MAX_DOODLE_POSES)) throw new Error(`doodle poses is how many poses to draw, 2 to ${MAX_DOODLE_POSES}.`);
  const wiggle = number("wiggle", 0.005, 0.1, undefined);
  return { kind: given.kind, seed: Math.round(number("seed", 0, 9999, 0)), pad: number("pad", 0, 400, DOODLE_PAD),
    ...(given.around !== undefined ? { around: given.around } : {}), ...(given.poses !== undefined ? { poses: given.poses } : {}),
    ...(wiggle !== undefined ? { wiggle } : {}) };
}

// ---- strokes, in a unit box (0..1 each way) ----
// A stroke is {points, sharp}: smooth strokes curve through their points, sharp ones run straight
// between them (a star's or a box's corners), or {start, segments} of ready cubic curves.

// A small seeded wobble of each point (unit box), so no two strokes are the same.
const shake = (rand, amount) => ([x, y]) => [x + (rand() - 0.5) * 2 * amount, y + (rand() - 0.5) * 2 * amount];

// A slightly bowed hand line from a to b through `count` points.
function handLine(rand, a, b, count = 4, bow = 0.02) {
  const side = (rand() - 0.5) * 2 * bow, normal = [-(b[1] - a[1]), b[0] - a[0]], length = Math.hypot(...normal) || 1;
  return Array.from({ length: count }, (_, i) => {
    const t = i / (count - 1), lift = side * Math.sin(Math.PI * t);
    return [a[0] + (b[0] - a[0]) * t + (normal[0] / length) * lift, a[1] + (b[1] - a[1]) * t + (normal[1] / length) * lift];
  });
}

// Points filling the unit box with margin m, each axis on its own (a ring stretched to its box).
function fill(points, m = 0.02) {
  const xs = points.map(([x]) => x), ys = points.map(([, y]) => y);
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  return points.map(([x, y]) => [m + ((x - x0) / (x1 - x0 || 1)) * (1 - 2 * m), m + ((y - y0) / (y1 - y0 || 1)) * (1 - 2 * m)]);
}

// A superellipse point at angle theta, radius 1.
function ring(theta) {
  const c = Math.cos(theta), s = Math.sin(theta), e = 2 / RING_POWER;
  return [Math.sign(c) * Math.abs(c) ** e, Math.sign(s) * Math.abs(s) ** e];
}

const KIND_STROKES = {
  // One loop and a bit: it starts at the upper left, goes round clockwise, and runs past its
  // start with a small drift in or out, so the ends do not meet.
  circle(rand) {
    const start = -2.1 + (rand() - 0.5) * 0.6, over = 0.35 + 0.35 * rand(), drift = (rand() < 0.5 ? -1 : 1) * (0.025 + 0.025 * rand());
    const tilt = (rand() - 0.5) * 0.08, count = 30;
    const points = Array.from({ length: count }, (_, i) => {
      const t = i / (count - 1), theta = start + (TAU + over) * t, r = 1 + drift * t + (rand() - 0.5) * 0.025;
      const [x, y] = ring(theta);
      return [x * r - y * r * tilt, y * r + x * r * tilt];
    });
    return [{ points: fill(points) }];
  },
  underline(rand) {
    const y = 0.5 + (rand() - 0.5) * 0.2, rise = (rand() - 0.5) * 0.3;
    const line = handLine(rand, [0.02 + rand() * 0.04, y - rise / 2], [0.96 - rand() * 0.03, y + rise / 2], 6, 0.12).map(shake(rand, 0.02));
    // A small flick up at the end, as a pen leaves the page.
    const [lx, ly] = line.at(-1);
    return [{ points: [...line, [Math.min(0.99, lx + 0.02), Math.max(0.05, ly - 0.25)]] }];
  },
  "double-underline"(rand) {
    const first = handLine(rand, [0.02 + rand() * 0.03, 0.3 + (rand() - 0.5) * 0.1], [0.97, 0.28 + (rand() - 0.5) * 0.1], 6, 0.08).map(shake(rand, 0.015));
    const second = handLine(rand, [0.08 + rand() * 0.06, 0.74 + (rand() - 0.5) * 0.1], [0.9 - rand() * 0.06, 0.7 + (rand() - 0.5) * 0.1], 6, 0.08).map(shake(rand, 0.015));
    return [{ points: first }, { points: second }];
  },
  // A curved shaft from the lower left to a tip at the right middle, then the head as one stroke.
  arrow(rand) {
    const bend = 0.15 + rand() * 0.2;
    const shaft = [[0.03, 0.92], [0.3, 0.72 + bend * 0.2], [0.6, 0.5 + bend * 0.3], [0.96, 0.5]].map(shake(rand, 0.015));
    const tip = shaft.at(-1), back = 0.16 + rand() * 0.06;
    return [{ points: shaft }, { points: [[tip[0] - back, tip[1] - 0.28 - rand() * 0.06], tip, [tip[0] - back - 0.02, tip[1] + 0.24 + rand() * 0.06]], sharp: true }];
  },
  cross(rand) {
    return [{ points: handLine(rand, [0.04 + rand() * 0.04, 0.05 + rand() * 0.06], [0.96 - rand() * 0.03, 0.95 - rand() * 0.04], 5, 0.04).map(shake(rand, 0.01)) },
      { points: handLine(rand, [0.95 - rand() * 0.04, 0.04 + rand() * 0.05], [0.05 + rand() * 0.04, 0.96 - rand() * 0.04], 5, 0.04).map(shake(rand, 0.01)) }];
  },
  check(rand) {
    const low = [0.36 + rand() * 0.06, 0.92 - rand() * 0.04];
    return [{ points: [[0.06, 0.52 + rand() * 0.1], ...handLine(rand, [0.18, 0.66], low, 3, 0.03).slice(1), [low[0] + 0.15, low[1] - 0.25], [0.96 - rand() * 0.04, 0.05 + rand() * 0.06]].map(shake(rand, 0.01)), sharp: true }];
  },
  // A five-point star in one line (each tip joined to the second one on), past its start.
  star(rand) {
    const turn = (rand() - 0.5) * 0.3, tips = Array.from({ length: 5 }, (_, i) => {
      const theta = -Math.PI / 2 + turn + (i * TAU) / 5, r = 1 - rand() * 0.12;
      return [0.5 + 0.48 * r * Math.cos(theta), 0.52 + 0.48 * r * Math.sin(theta)];
    });
    const order = [0, 2, 4, 1, 3, 0].map((i) => tips[i]);
    const [a, b] = [order.at(-1), tips[2]];
    return [{ points: [...order.map(shake(rand, 0.012)), [a[0] + (b[0] - a[0]) * 0.12, a[1] + (b[1] - a[1]) * 0.12]].map(([x, y]) => [Math.min(0.99, Math.max(0.01, x)), Math.min(0.99, Math.max(0.01, y))]), sharp: true }];
  },
  // A four-point twinkle: sharp tips joined by sides bent toward the middle.
  sparkle(rand) {
    const pinch = 0.06 + rand() * 0.06, c = [0.5 + (rand() - 0.5) * 0.04, 0.5 + (rand() - 0.5) * 0.04];
    const tips = [[0.5, 0.02], [0.98, 0.5], [0.5, 0.98], [0.02, 0.5]].map(shake(rand, 0.012));
    const segments = [1, 2, 3, 4, 1].map((i, k) => {
      const from = tips[k % 4], to = tips[i % 4], inner = [c[0] + (from[0] + to[0] - 1) * pinch, c[1] + (from[1] + to[1] - 1) * pinch];
      return { c1: lerp(from, inner, 0.7), c2: lerp(to, inner, 0.7), end: k === 4 ? lerp(from, to, 0.3) : to };
    });
    // The fifth side stops short: the pen runs a little past the first tip.
    segments[4] = { ...segments[4], c1: lerp(tips[0], segments[4].end, 0.33), c2: lerp(tips[0], segments[4].end, 0.66) };
    return [{ start: tips[0], segments }];
  },
  bracket(rand) {
    const reach = 0.06 + rand() * 0.04;
    const left = [[reach + 0.02, 0.03], [0.03, 0.04 + rand() * 0.02], [0.02 + rand() * 0.02, 0.5], [0.03, 0.96 - rand() * 0.02], [reach + 0.03, 0.97]];
    const right = left.map(([x, y]) => [1 - x, y]).map(shake(rand, 0.008));
    return [{ points: left.map(shake(rand, 0.008)), sharp: true }, { points: right, sharp: true }];
  },
  // A box in one line from the top left, round clockwise, and on past the first corner.
  frame(rand) {
    const corners = [[0.03, 0.05], [0.97, 0.03], [0.98, 0.96], [0.02, 0.97]].map(shake(rand, 0.015));
    const sides = [];
    for (let i = 0; i < 4; i += 1) sides.push(...handLine(rand, corners[i], corners[(i + 1) % 4], 3, 0.015).slice(i ? 1 : 0));
    const past = lerp(corners[0], corners[1], 0.12 + rand() * 0.1);
    return [{ points: [...sides, [past[0], past[1] + 0.02]], sharp: true }];
  },
  // Loops back and forth across the box, left to right.
  scribble(rand) {
    // Each pass leans forward a little, as a quick hand's does.
    const count = 11 + Math.floor(rand() * 5), lean = 0.02 + rand() * 0.03, points = [];
    for (let i = 0; i <= count; i += 1) {
      const x = 0.04 + (0.9 * i) / count + (i % 2 ? lean : 0) + (rand() - 0.5) * 0.02;
      points.push([Math.min(0.98, x), i % 2 ? 0.1 + rand() * 0.1 : 0.9 - rand() * 0.1]);
    }
    return [{ points }];
  },
  spiral(rand) {
    const turns = 2.2 + rand() * 0.6, start = rand() * TAU, count = 44;
    const points = Array.from({ length: count }, (_, i) => {
      const t = i / (count - 1), theta = start + turns * TAU * t, r = 0.08 + 0.92 * t + (rand() - 0.5) * 0.04;
      return [Math.cos(theta) * r, Math.sin(theta) * r];
    });
    return [{ points: fill(points) }];
  },
  // Short rays around a middle, from the inner ring (inner: its share of the box) outward,
  // clockwise from the top, each a little different in length and angle.
  burst(rand, { inner = [0.55, 0.55] } = {}) {
    const count = 9 + Math.floor(rand() * 4), start = -Math.PI / 2 + (rand() - 0.5) * 0.4;
    return Array.from({ length: count }, (_, i) => {
      const theta = start + (i * TAU) / count + (rand() - 0.5) * 0.15;
      const [x, y] = ring(theta), from = 1.06 + rand() * 0.06, to = from + (0.75 + 0.25 * rand()) * 0.94;
      const at = (r) => [0.5 + 0.48 * x * (inner[0] + (1 - inner[0]) * Math.min(1, (r - 1) / 0.94)), 0.5 + 0.48 * y * (inner[1] + (1 - inner[1]) * Math.min(1, (r - 1) / 0.94))];
      return { points: handLine(rand, at(from), at(to), 3, 0.01) };
    });
  },
};

const lerp = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];

// A stroke as a path contour in a width x height box: curves through smooth points (Catmull-Rom),
// straight runs between sharp ones. Every point is kept inside the box.
function contourOf(stroke, width, height, flip) {
  const box = ([x, y]) => [Math.round(Math.min(1, Math.max(0, flip ? 1 - x : x)) * width * 100) / 100, Math.round(Math.min(1, Math.max(0, y)) * height * 100) / 100];
  if (stroke.segments) return { start: box(stroke.start), segments: stroke.segments.map(({ c1, c2, end }) => ({ c1: box(c1), c2: box(c2), end: box(end) })), closed: false };
  const points = stroke.points, n = points.length;
  const at = (i) => points[Math.max(0, Math.min(n - 1, i))];
  const segments = [];
  for (let i = 0; i < n - 1; i += 1) {
    const p0 = at(i - 1), p1 = at(i), p2 = at(i + 1), p3 = at(i + 2);
    segments.push(stroke.sharp
      ? { c1: box(lerp(p1, p2, 1 / 3)), c2: box(lerp(p1, p2, 2 / 3)), end: box(p2) }
      : { c1: box([p1[0] + (p2[0] - p0[0]) / 6, p1[1] + (p2[1] - p0[1]) / 6]), c2: box([p2[0] - (p3[0] - p1[0]) / 6, p2[1] - (p3[1] - p1[1]) / 6]), end: box(p2) });
  }
  return { start: box(points[0]), segments, closed: false };
}

/** SVG path data of a doodle in a width x height box (see the top of this file); flip mirrors it left to right. */
export function doodlePath(given, width, height, { inner, flip = false } = {}) {
  const { kind, seed } = doodleOptions(given);
  return drawDoodle(kind, seed, width, height, { inner, flip });
}

// `pose` above 0 is the same mark redrawn for a pose: its points moved by `wiggle` (wiggled below).
function drawDoodle(kind, seed, width, height, { inner, flip = false, wiggle = 0, pose = 0 } = {}) {
  const rand = random(seed + 1 + DOODLE_KINDS.indexOf(kind) * 10007);
  let strokes = KIND_STROKES[kind](rand, { inner });
  if (pose > 0 && wiggle > 0) strokes = wiggled(strokes, wiggle, random(seed * 31 + pose * 7919 + DOODLE_KINDS.indexOf(kind)));
  return serializePath(strokes.map((stroke) => contourOf(stroke, width, height, flip)));
}

// A pose's points move `amount` of the box (two thirds to four thirds of it, a seeded direction).
// Along a stroke the move changes smoothly between a few knots, so a ring wobbles instead of
// jittering; a stroke's ends and a sharp stroke's corners (an arrowhead, a star's or a sparkle's
// tips) move TIP times as far, and a curve's handles follow their point halfway.
const TIP = 1.5;
const KNOTS = 4;
function wiggled(strokes, amount, rand) {
  const offset = (weight) => {
    const angle = rand() * TAU, size = (amount * weight * (2 + 2 * rand())) / 3;
    return [Math.cos(angle) * size, Math.sin(angle) * size];
  };
  const add = (point, [dx, dy], share = 1) => [point[0] + dx * share, point[1] + dy * share];
  return strokes.map((stroke) => {
    if (stroke.segments) {
      const first = offset(TIP);
      let before = first;
      const segments = stroke.segments.map(({ c1, c2, end }) => {
        const own = offset(TIP), segment = { c1: add(c1, before, 0.5), c2: add(c2, own, 0.5), end: add(end, own) };
        before = own;
        return segment;
      });
      return { start: add(stroke.start, first), segments };
    }
    const n = stroke.points.length, knots = Array.from({ length: Math.min(n, KNOTS) }, () => offset(1));
    return { ...stroke, points: stroke.points.map((point, i) => {
      // The smooth move at this point (a cosine blend of the two knots around it), more at the ends.
      const at = n > 1 ? (i / (n - 1)) * (knots.length - 1) : 0, k = Math.min(knots.length - 2, Math.floor(at));
      const t = knots.length > 1 ? (1 - Math.cos(Math.PI * (at - Math.max(0, k)))) / 2 : 0;
      const a = knots[Math.max(0, k)], b = knots[Math.min(knots.length - 1, Math.max(0, k) + 1)];
      const weight = stroke.sharp || i === 0 || i === n - 1 ? TIP : 1;
      return add(point, [(a[0] + (b[0] - a[0]) * t) * weight, (a[1] + (b[1] - a[1]) * t) * weight]);
    }) };
  });
}

// ---- around another layer ----

// A layer's box in scene pixels, after its own and its groups' transforms, at its saved values: a
// text layer's is around its letters (their outlines), not its text box, which can be far wider.
export function targetBox(layer, scene, { fonts, scenes = [] } = {}) {
  let geometry = componentGeometry(layer, scenes), local = [0, 0, geometry.width, geometry.height];
  if (layer.type === "text") {
    geometry = resizeTextLayer(layer, fonts);
    const lines = layoutText(geometry, fonts).lines ?? [];
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const line of lines) {
      if (!line.width) continue;
      for (const glyph of line.glyphs ?? []) {
        const bounds = glyph.bounds;
        if (glyph.hidden || !bounds || (!bounds.width && !bounds.height)) continue;
        const left = line.x + glyph.x + bounds.x, top = line.y + (glyph.y ?? 0) + bounds.y;
        x0 = Math.min(x0, left); y0 = Math.min(y0, top); x1 = Math.max(x1, left + bounds.width); y1 = Math.max(y1, top + bounds.height);
      }
    }
    if (Number.isFinite(x0)) local = [x0, y0, x1, y1];
  }
  const matrix = worldMatrix(geometry, scene.layers);
  const corners = [[local[0], local[1]], [local[2], local[1]], [local[0], local[3]], [local[2], local[3]]].map(([x, y]) => point(matrix, x, y));
  const xs = corners.map((corner) => corner.x), ys = corners.map((corner) => corner.y);
  return { left: Math.min(...xs), top: Math.min(...ys), right: Math.max(...xs), bottom: Math.max(...ys) };
}

/**
 * The doodle layer's box {x, y, width, height} for a mark of `kind` around `box` (scene pixels)
 * with `pad` pixels of room, and the burst's inner ring. `frame` is the scene's {width, height}:
 * a mark beside the box goes to the other side when this one has no room.
 */
export function doodleBox(kind, box, pad, frame = { width: Infinity, height: Infinity }) {
  const w = box.right - box.left, h = box.bottom - box.top, cx = (box.left + box.right) / 2, cy = (box.top + box.bottom) / 2;
  const round = (value) => Math.round(value * 100) / 100;
  const out = (x, y, width, height, extra = {}) => ({ x: round(x), y: round(y), width: round(Math.max(1, width)), height: round(Math.max(1, height)), ...extra });
  const place = PLACES[kind];
  if (place === "cover" || kind === "frame" || kind === "bracket") return out(box.left - pad, box.top - pad, w + 2 * pad, h + 2 * pad);
  if (place === "under") {
    const band = Math.max(10, 0.22 * h) * (kind === "double-underline" ? 2 : 1);
    return out(box.left - pad / 2, box.bottom + pad / 2, w + pad, band);
  }
  if (place === "enclose") {
    // The ring clears the padded box: its long side gets less room than its short side, so a
    // ring round a wide word is not far wider than the word (RING_ROOM above).
    const half = [w / 2 + pad, h / 2 + pad], long = half[0] >= half[1] ? 0 : 1;
    const ratio = Math.min(4, half[long] / Math.max(1, half[1 - long]));
    const square = (2 / RING_ROOM) ** (1 / RING_POWER), kLong = square + ((1.2 - square) * (ratio - 1)) / 3;
    const kShort = (RING_ROOM - (1 / kLong) ** RING_POWER) ** (-1 / RING_POWER);
    const k = long === 0 ? [kLong, kShort] : [kShort, kLong];
    let ring = [half[0] * k[0], half[1] * k[1]];
    if (kind === "circle") return out(cx - ring[0], cy - ring[1], 2 * ring[0], 2 * ring[1]);
    // Rays are apart, so they may start nearer the box than a ring; each is about the box's short side.
    ring = [ring[0] * 0.92, ring[1] * 0.92];
    const rays = Math.min(200, Math.max(36, Math.min(...half)));
    const outer = [ring[0] + rays, ring[1] + rays];
    return out(cx - outer[0], cy - outer[1], 2 * outer[0], 2 * outer[1], { inner: [ring[0] / outer[0], ring[1] / outer[1]] });
  }
  // Beside: a square about the box's height, on the right (an arrow on the left, pointing at it).
  const size = Math.min(320, Math.max(32, 0.9 * h + pad));
  if (kind === "arrow") {
    const width = Math.min(400, Math.max(80, 2.4 * h + pad)), height = width * 0.6;
    const left = box.left - pad - width >= 0;
    return out(left ? box.left - pad - width : box.right + pad, cy - height / 2, width, height, left ? {} : { flip: true });
  }
  const corner = kind === "star" || kind === "sparkle";
  const right = box.right + pad + size <= frame.width || box.left - pad - size < 0;
  const x = right ? box.right + (corner ? pad / 2 : pad) : box.left - (corner ? pad / 2 : pad) - size;
  return out(x, corner ? box.top - size * 0.6 : cy - size / 2, size, size);
}

const PEN_FIELDS = ["penSize", "penThinning", "penTaperStart", "penTaperEnd", "penJitter", "penBoil", "penSeed", "penOrder"];

/**
 * Layer properties with a `doodle` shorthand replaced by the path it draws and the pen that draws
 * it. The box: `around`'s box plus pad (a layer of `scene` by ID or name), else the properties'
 * width and height, else `layer`'s own (an update), else the kind's size. Pen fields and a stroke
 * the properties give win; a layer that has a pen already keeps it. Throws a plain Error.
 */
export function withDoodle(properties, { scene, fonts, scenes, layer = null } = {}) {
  const { doodle, ...rest } = properties ?? {};
  if (doodle === undefined || doodle === null || doodle === false) return rest;
  const options = doodleOptions(doodle);
  let box;
  let around = null;
  // What the mark was made from, kept on the layer: doodle_off_target (the layer it was drawn around, and its box then) and the draw-on easing read it.
  let made = { kind: options.kind, seed: options.seed, pad: options.pad };
  if (options.around !== undefined) {
    const target = scene?.layers?.find((entry) => entry.id === options.around) ?? scene?.layers?.find((entry) => entry.name === options.around);
    if (!target) throw new Error(`doodle around "${options.around}" is not a layer of this scene.`);
    if (layer && target.id === layer.id) throw new Error("doodle around can't be the doodle itself.");
    around = targetBox(target, scene, { fonts, scenes });
    made = { ...made, layer: target.id, box: [around.left, around.top, around.right, around.bottom].map((value) => Math.round(value * 10) / 10) };
    box = doodleBox(options.kind, around, options.pad, scene);
  } else {
    const [w, h] = SIZES[options.kind] ?? DEFAULT_SIZE;
    const width = typeof rest.width === "number" && rest.width > 0 ? rest.width : layer?.width ?? w;
    const height = typeof rest.height === "number" && rest.height > 0 ? rest.height : layer?.height ?? h;
    box = { width, height };
  }
  const path = drawDoodle(options.kind, options.seed, box.width, box.height, { inner: box.inner, flip: box.flip });
  // poses: the same mark with its points moved by wiggle, one copy a pose, become the layer's poses
  // (poses.js), with any timing the properties' own poses give. A doodle sent again keeps its
  // poses and wiggle unless poses:null takes them off.
  const count = options.poses ?? (rest.poses === null || rest.poses === false ? undefined : layer?.doodleFrom?.poses);
  let poses = {};
  if (options.wiggle !== undefined && !count) throw new Error("doodle wiggle moves the points of each pose: give poses too, such as {kind, poses:3, wiggle:0.02}.");
  if (count) {
    if (Array.isArray(rest.poses) || rest.poses?.paths) throw new Error("give the poses' paths or doodle poses, not both.");
    const wiggle = options.wiggle ?? layer?.doodleFrom?.wiggle ?? DOODLE_WIGGLE;
    const paths = Array.from({ length: count }, (_, index) => index
      ? drawDoodle(options.kind, options.seed, box.width, box.height, { inner: box.inner, flip: box.flip, wiggle, pose: index }) : path);
    poses = { poses: { ...(rest.poses ?? {}), paths } };
    made = { ...made, poses: count, wiggle };
  }
  const placed = around ? { x: box.x, y: box.y, width: box.width, height: box.height } : layer ? (rest.width || rest.height ? { width: box.width, height: box.height } : {}) : { width: box.width, height: box.height };
  // The pen's size follows what the mark is around (or its own box): about a twelfth of a line
  // of type, 4 to 16 px.
  const basis = around ? (around.bottom - around.top) * 0.09 : Math.max(box.width, box.height) * 0.025;
  const size = Math.round(Math.min(16, Math.max(4, basis)));
  const hasPen = layer && layer.penSize > 0;
  const pen = hasPen ? {} : { penSize: size, penTaperStart: 0.1, penTaperEnd: 0.35, penJitter: Math.round(size * 2) / 10, penSeed: options.seed, penOrder: "sequence" };
  for (const key of PEN_FIELDS) if (rest[key] !== undefined) delete pen[key];
  const paint = layer ? {} : { fillEnabled: false, ...(rest.stroke === undefined ? { stroke: lightness(scene?.background) > 0.5 ? "#111111" : "#FFFFFF" } : {}) };
  return { ...paint, ...pen, ...rest, ...placed, ...poses, doodleFrom: made, path };
}

// A hex color's lightness 0..1 (0 when it is not a hex color).
function lightness(color) {
  const match = /^#([0-9a-f]{6})/i.exec(typeof color === "string" ? color : "");
  if (!match) return 0;
  const value = parseInt(match[1], 16);
  return (0.2126 * (value >> 16) + 0.7152 * ((value >> 8) & 255) + 0.0722 * (value & 255)) / 255;
}

// The easing a doodle's draw-on gets when the agent names none: a short slow start, then an even
// speed, as a hand draws. The default (expo-out for a trim) has about 97% of the mark down at half
// time. A cubic bezier, so every export draws it the same; half the time is half the mark.
export const HAND_DRAWN_EASING = [0.25, 0.05, 0.75, 0.95];

/** True when an animation draws a stroke on or off (it changes strokeStart or strokeEnd). */
export function drawsStroke(animation) {
  return [animation?.from, animation?.to].some((values) => values && ("strokeEnd" in values || "strokeStart" in values));
}
