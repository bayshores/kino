// Line art traced from a picture: the engine part of trace_image {lines:true}. Plain JavaScript,
// no dependency. On a small gray frame (and the cut-out's alpha as a matte, so only the subject is
// traced), the steps are the Canny edge detector's, then thinning and chain following:
//   1. a 3x3 binomial blur (sensor and JPEG noise),
//   2. Sobel gradients,
//   3. non-maximum suppression across the gradient (an edge one pixel wide),
//   4. hysteresis: strong edges are the top share of the gradients inside the matte, weak ones
//      count where they touch a strong one,
//   5. Zhang-Suen thinning (the staircase pixels NMS leaves on diagonals),
//   6. the one-pixel lines are followed into chains from their ends, split at junctions,
//   7. each chain is simplified (Douglas-Peucker, traceImage.js simplifyOpen) to a short open stroke.
// The output is path data of open strokes ("M x y L x y ...") in the frame's pixels times `scale`.
//
// A traced clip is kept in a side file (backend/line-art.mjs) as {width, height, times, paths}:
// one path per drawing, at source seconds `times`. A path layer with `lineArt: {src, of}` draws
// the drawing its clip (`of`) shows at that moment (lineArtPathAt), held until the next one, so a
// clip traced on twos draws on twos. The renderer takes the parsed files as its `lineArt` option.
import { simplifyOpen } from "./traceImage.js";
import { mediaFrameState } from "./playback.js";

export const LINE_ART_VERSION = 1;
// detail 0..1: the share of edge candidates that count as strong is 8% + 32% x detail (guesses: at
// 0.5, a person on a plain wall traced as an outline and its main folds, no wall texture).
// minLength (frame pixels): shorter chains are specks. tolerance (frame pixels): Douglas-Peucker.
// maxPoints: kept per drawing, longest strokes first (a 480 px frame's drawing is then about 12 KB).
export const LINE_DEFAULTS = Object.freeze({ detail: 0.5, minLength: 8, tolerance: 0.8, maxPoints: 1200 });
// The gradient a strong edge needs at least (Sobel on 0..255 luma, up to about 1,440): a flat
// frame's noise never traces (guess: compression noise measures under 20).
const MIN_STRONG = 28;
// Matte pixels count from 50% alpha; edges are kept within this many pixels outside the matte, so
// the subject's own silhouette is traced (its edge falls just outside a hard matte).
const MATTE_LEVEL = 128, MATTE_REACH = 2;

function blur(gray, width, height) {
  const out = new Float32Array(width * height), tmp = new Float32Array(width * height);
  const at = (x, max) => (x < 0 ? 0 : x > max ? max : x);
  for (let y = 0; y < height; y += 1) for (let x = 0; x < width; x += 1) {
    const row = y * width;
    tmp[row + x] = (gray[row + at(x - 1, width - 1)] + 2 * gray[row + x] + gray[row + at(x + 1, width - 1)]) / 4;
  }
  for (let y = 0; y < height; y += 1) for (let x = 0; x < width; x += 1)
    out[y * width + x] = (tmp[at(y - 1, height - 1) * width + x] + 2 * tmp[y * width + x] + tmp[at(y + 1, height - 1) * width + x]) / 4;
  return out;
}

// Pixels inside the matte (or near it), as 1/0; every pixel without a matte.
function matteZone(mask, width, height) {
  const zone = new Uint8Array(width * height);
  if (!mask) return zone.fill(1);
  const rows = new Uint8Array(width * height);
  for (let y = 0; y < height; y += 1) for (let x = 0; x < width; x += 1) {
    let hit = 0;
    for (let dx = -MATTE_REACH; dx <= MATTE_REACH && !hit; dx += 1) {
      const nx = x + dx;
      if (nx >= 0 && nx < width && mask[y * width + nx] >= MATTE_LEVEL) hit = 1;
    }
    rows[y * width + x] = hit;
  }
  for (let y = 0; y < height; y += 1) for (let x = 0; x < width; x += 1) {
    let hit = 0;
    for (let dy = -MATTE_REACH; dy <= MATTE_REACH && !hit; dy += 1) {
      const ny = y + dy;
      if (ny >= 0 && ny < height && rows[ny * width + x]) hit = 1;
    }
    zone[y * width + x] = hit;
  }
  return zone;
}

/** One-pixel edges (1) of a gray frame inside the matte: Canny with automatic thresholds. */
export function edgeMap(gray, width, height, { mask = null, detail = LINE_DEFAULTS.detail } = {}) {
  const smooth = blur(gray, width, height), zone = matteZone(mask, width, height);
  const size = width * height, magnitude = new Float32Array(size), direction = new Uint8Array(size);
  for (let y = 1; y < height - 1; y += 1) for (let x = 1; x < width - 1; x += 1) {
    const p = y * width + x;
    if (!zone[p]) continue;
    const a = smooth[p - width - 1], b = smooth[p - width], c = smooth[p - width + 1];
    const d = smooth[p - 1], f = smooth[p + 1];
    const g = smooth[p + width - 1], h = smooth[p + width], i = smooth[p + width + 1];
    const gx = c + 2 * f + i - a - 2 * d - g, gy = g + 2 * h + i - a - 2 * b - c;
    magnitude[p] = Math.hypot(gx, gy);
    // 0: horizontal gradient (a vertical edge), 1: 45 degrees, 2: vertical, 3: 135 degrees.
    const angle = (Math.atan2(gy, gx) * 180) / Math.PI;
    const folded = angle < 0 ? angle + 180 : angle;
    direction[p] = folded < 22.5 || folded >= 157.5 ? 0 : folded < 67.5 ? 1 : folded < 112.5 ? 2 : 3;
  }
  const steps = [[1, 0], [1, 1], [0, 1], [-1, 1]];
  const thin = new Float32Array(size), candidates = [];
  for (let y = 1; y < height - 1; y += 1) for (let x = 1; x < width - 1; x += 1) {
    const p = y * width + x, m = magnitude[p];
    if (m <= 0) continue;
    const [sx, sy] = steps[direction[p]], q = sy * width + sx;
    if (m >= magnitude[p + q] && m > magnitude[p - q]) { thin[p] = m; candidates.push(m); }
  }
  const edges = new Uint8Array(size);
  if (!candidates.length) return edges;
  candidates.sort((a, b) => b - a);
  const share = 0.08 + 0.32 * Math.max(0, Math.min(1, detail));
  const high = Math.max(MIN_STRONG, candidates[Math.min(candidates.length - 1, Math.floor(candidates.length * share))]);
  const low = high * 0.4;
  // Hysteresis: a flood from every strong pixel through weak ones (8 neighbors).
  const stack = [];
  for (let p = 0; p < size; p += 1) if (thin[p] >= high && !edges[p]) {
    edges[p] = 1; stack.push(p);
    while (stack.length) {
      const at = stack.pop(), x = at % width;
      for (let dy = -1; dy <= 1; dy += 1) for (let dx = -1; dx <= 1; dx += 1) {
        const nx = x + dx, n = at + dy * width + dx;
        if ((dx || dy) && nx >= 0 && nx < width && n >= 0 && n < size && !edges[n] && thin[n] >= low) { edges[n] = 1; stack.push(n); }
      }
    }
  }
  return thinEdges(edges, width, height);
}

/** Zhang-Suen thinning of a 1/0 map, in place: lines one pixel wide that keep their connections. */
export function thinEdges(map, width, height) {
  const remove = [];
  for (let changed = true, pass = 0; changed && pass < 40; pass += 1) {
    changed = false;
    for (const step of [0, 1]) {
      remove.length = 0;
      for (let y = 1; y < height - 1; y += 1) for (let x = 1; x < width - 1; x += 1) {
        const p = y * width + x;
        if (!map[p]) continue;
        // Neighbors clockwise from the top: P2..P9.
        const n = [map[p - width], map[p - width + 1], map[p + 1], map[p + width + 1], map[p + width], map[p + width - 1], map[p - 1], map[p - width - 1]];
        const count = n[0] + n[1] + n[2] + n[3] + n[4] + n[5] + n[6] + n[7];
        if (count < 2 || count > 6) continue;
        let turns = 0;
        for (let k = 0; k < 8; k += 1) if (!n[k] && n[(k + 1) % 8]) turns += 1;
        if (turns !== 1) continue;
        if (step === 0 ? n[0] * n[2] * n[4] || n[2] * n[4] * n[6] : n[0] * n[2] * n[6] || n[0] * n[4] * n[6]) continue;
        remove.push(p);
      }
      for (const p of remove) map[p] = 0;
      if (remove.length) changed = true;
    }
  }
  return map;
}

// The 8 neighbors of a pixel, 4-neighbors first (a chain follows the straight step before the
// diagonal one, so it does not cut a corner and leave the corner pixel as a speck).
const ORDER = [[0, -1], [1, 0], [0, 1], [-1, 0], [1, -1], [1, 1], [-1, 1], [-1, -1]];

/** The one-pixel lines of a 1/0 map as chains of [x, y] pixel centers, split at junctions. */
export function edgeChains(map, width, height) {
  const neighbors = (p) => {
    const x = p % width, y = (p - x) / width, out = [];
    for (const [dx, dy] of ORDER) {
      const nx = x + dx, ny = y + dy;
      if (nx >= 0 && nx < width && ny >= 0 && ny < height && map[ny * width + nx]) out.push(ny * width + nx);
    }
    return out;
  };
  const degree = new Uint8Array(width * height);
  for (let p = 0; p < map.length; p += 1) if (map[p]) degree[p] = neighbors(p).length;
  const used = new Uint8Array(width * height), chains = [];
  const point = (p) => [(p % width) + 0.5, Math.floor(p / width) + 0.5];
  const walk = (start, first) => {
    const chain = [start];
    if (degree[start] < 3) used[start] = 1;
    let at = first;
    while (at !== undefined && !used[at]) {
      chain.push(at);
      if (degree[at] >= 3) break; // a junction ends the chain (and stays free for the others)
      used[at] = 1;
      at = neighbors(at).find((n) => !used[n] && n !== start);
    }
    return chain;
  };
  // From line ends, then from junctions out along each free branch, then closed loops.
  for (let p = 0; p < map.length; p += 1) if (map[p] && degree[p] === 1 && !used[p]) chains.push(walk(p, neighbors(p)[0]));
  for (let p = 0; p < map.length; p += 1) if (map[p] && degree[p] >= 3)
    for (const n of neighbors(p)) if (!used[n] && degree[n] < 3) chains.push(walk(p, n));
  for (let p = 0; p < map.length; p += 1) if (map[p] && !used[p] && degree[p] < 3) {
    const next = neighbors(p).find((n) => !used[n]);
    const chain = next === undefined ? [p] : walk(p, next);
    used[p] = 1;
    if (chain.length > 2 && neighbors(chain.at(-1)).includes(p)) chain.push(p); // a closed loop ends where it began
    chains.push(chain);
  }
  return chains.map((chain) => chain.map(point));
}

const round = (value) => Math.round(value * 10) / 10;

/**
 * The line art of a gray frame (one byte a pixel, `width` x `height`): open strokes as path data.
 * Options: mask (one byte a pixel, the cut-out's alpha; edges are kept inside it), detail (0..1),
 * minLength, tolerance (frame pixels), maxPoints, scale (output units per frame pixel).
 * Returns {d, strokes, points}.
 */
export function traceLines(gray, width, height, options = {}) {
  const { mask = null, detail = LINE_DEFAULTS.detail, minLength = LINE_DEFAULTS.minLength, tolerance = LINE_DEFAULTS.tolerance,
    maxPoints = LINE_DEFAULTS.maxPoints, scale = 1 } = options;
  const chains = edgeChains(edgeMap(gray, width, height, { mask, detail }), width, height);
  const kept = chains.map((chain, index) => ({ chain, index, length: chain.reduce((sum, [x, y], i) => i ? sum + Math.hypot(x - chain[i - 1][0], y - chain[i - 1][1]) : 0, 0) }))
    .filter((item) => item.length >= minLength)
    .sort((a, b) => b.length - a.length || a.index - b.index);
  const strokes = [];
  let points = 0;
  for (const { chain } of kept) {
    const simple = simplifyOpen(chain, tolerance);
    if (points + simple.length > maxPoints) continue;
    points += simple.length;
    strokes.push(simple);
  }
  const d = strokes.map((stroke) => `M${stroke.map(([x, y]) => `${round(x * scale)} ${round(y * scale)}`).join("L")}`).join("");
  return { d, strokes: strokes.length, points };
}

/** The drawing shown at `sourceTime` seconds of the traced file: the last one at or before it. */
export function lineArtFrameAt(data, sourceTime) {
  const times = data?.times;
  if (!Array.isArray(times) || !times.length) return "";
  let low = 0, high = times.length - 1;
  if (!(sourceTime >= times[0])) return data.paths[0] ?? "";
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (times[middle] <= sourceTime + 1e-4) low = middle; else high = middle - 1;
  }
  return data.paths[low] ?? "";
}

/**
 * A line art path layer's path at scene `time`: the drawing of the source second its clip (`of`)
 * shows then, or of the scene time itself when that clip is gone. null when the file is not loaded.
 */
export function lineArtPathAt(layer, files, time, layersById) {
  const data = files?.get?.(layer?.lineArt?.src);
  if (!data || data.error) return null;
  const clip = layersById?.get?.(layer.lineArt.of);
  const source = clip?.type === "video" ? mediaFrameState(clip, time).sourceTime : clip ? 0 : time;
  return lineArtFrameAt(data, Number.isFinite(source) ? source : 0) || null;
}

/** The side files the line art layers of `layers` draw from. */
export function layersLineArtSources(layers) {
  const sources = new Set();
  for (const layer of layers ?? []) if (layer?.type === "path" && typeof layer.lineArt?.src === "string") sources.add(layer.lineArt.src);
  return sources;
}

/** A parsed side file, or {error} when it is not one. */
export function loadedLineArt(source, text) {
  try {
    const data = JSON.parse(text);
    if (data?.version !== LINE_ART_VERSION || !Array.isArray(data.times) || !Array.isArray(data.paths) || data.times.length !== data.paths.length)
      return { error: `The line art ${source} is not a kino line art file; trace the clip again (trace_image lines:true).` };
    return data;
  } catch {
    return { error: `The line art ${source} could not be read; trace the clip again (trace_image lines:true).` };
  }
}
