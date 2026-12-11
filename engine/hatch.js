// Hatch fills (fillStyle "hatch", "crosshatch", "scribble" in shapeModifiers.js): the inside of a
// shape drawn as hand-made pen strokes in the fill paint instead of a flat color. The lines are
// found as rough.js finds them (parallel scanlines across the polygon, a second set at a right
// angle for a crosshatch, one back-and-forth zigzag for a scribble), then each line is outlined
// by the pen (pen.js). The result is plain path data, so the SVG preview, look, the Resvg export
// and the Lottie export (a fill shape each frame) draw the same picture.
//
// The line generation follows the fillers of rough.js 4.6 by Preet Shihn
// (https://github.com/rough-stuff/rough: hachure, cross-hatch and zigzag), kept to what kino
// uses: scanlines over a polygon, no SVG path strings. Its license:
//
// MIT License
//
// Copyright (c) 2019 Preet Shihn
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
import { hatchOf, modifyContours } from "./shapeModifiers.js";
import { hash, modifierKey, penOutline, polyline } from "./pen.js";
import { trimOf } from "./strokeTrim.js";
import { parsePath, serializePath } from "./vectorPath.js";

// A layer draws at most MAX_LINES hatch lines in all (a scribble: MAX_SCRIBBLE_LINES back-and-forth
// rows), by widening the gap past that: a path draws at most 10,000 segments (vectorPath.js) and
// each line takes about 30. A concave shape can split a row into several lines, so the pen may
// draw MAX_LINES * 2 strokes. Each line is drawn a seeded hand's way: shifted by up to LINE_SHIFT
// gaps off its row, each end pulled in by up to LINE_PULL gaps (guesses checked by eye).
const MAX_LINES = 240;
const MAX_SCRIBBLE_LINES = 120;
const LINE_SHIFT = 0.3;
const LINE_PULL = 0.3;
const MIN_SPAN = 0.5;

const lerp = (a, b, t) => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
const rotate = ([x, y], angle) => [x * Math.cos(angle) - y * Math.sin(angle), x * Math.sin(angle) + y * Math.cos(angle)];

// An open contour (vectorPath.js form) through points, as straight pieces.
function openContour(points) {
  return { start: points[0], closed: false, segments: points.slice(1).map((end, i) => ({ c1: lerp(points[i], end, 1 / 3), c2: lerp(points[i], end, 2 / 3), end })) };
}

// The rows y = top + gap / 2, + gap, ... across polygons (point lists, closed by the last edge): the
// stretches [x0, x1] of each row inside the shape, by the even-odd or the nonzero winding rule.
function scanRows(polygons, top, bottom, gap, evenOdd) {
  const rows = [];
  for (let y = top + gap / 2; y < bottom; y += gap) {
    const crossings = [];
    for (const polygon of polygons) {
      for (let i = 0; i < polygon.length; i += 1) {
        const p = polygon[i], q = polygon[(i + 1) % polygon.length];
        if ((p[1] <= y) === (q[1] <= y)) continue;
        crossings.push([p[0] + ((y - p[1]) * (q[0] - p[0])) / (q[1] - p[1]), q[1] > p[1] ? 1 : -1]);
      }
    }
    crossings.sort((a, b) => a[0] - b[0]);
    const spans = [];
    let winding = 0;
    for (let i = 0; i < crossings.length - 1; i += 1) {
      winding += crossings[i][1];
      const inside = evenOdd ? i % 2 === 0 : winding !== 0;
      if (inside && crossings[i + 1][0] - crossings[i][0] > MIN_SPAN) spans.push([crossings[i][0], crossings[i + 1][0]]);
    }
    rows.push({ y, spans });
  }
  return rows;
}

// One back-and-forth stroke per run of rows: each row's stretch joins the end of the stretch above
// it that is nearest (within 4 gaps), going the other way. A stretch with none above starts a stroke.
function zigzagChains(rows, gap) {
  const chains = [];
  rows.forEach((row, index) => {
    const taken = new Set();
    for (const [x0, x1] of row.spans) {
      let best = null, bestDistance = gap * 4;
      for (const chain of chains) {
        if (chain.row !== index - 1 || taken.has(chain)) continue;
        const distance = Math.abs(chain.endX - (chain.atRight ? x1 : x0));
        if (distance < bestDistance) { best = chain; bestDistance = distance; }
      }
      const chain = best ?? { points: [], row: index, atRight: false, endX: 0 };
      // A stroke goes left to right, then back right to left on the next row, and so on.
      const rightward = best ? !best.atRight : true;
      const [from, to] = rightward ? [x0, x1] : [x1, x0];
      chain.points.push([from, row.y], [to, row.y]);
      chain.atRight = rightward;
      chain.endX = to;
      chain.row = index;
      taken.add(chain);
      if (!best) chains.push(chain);
    }
  });
  return chains.map((chain) => chain.points);
}

/**
 * The hatch lines of `contours` (vectorPath.js form) as open contours: parallel lines `hatch.gap`
 * apart at `hatch.angle` degrees, clipped to the shape, drawn with a seeded hand (each line a little
 * off its row and short of the edge). A crosshatch adds a second set a right angle away; a scribble
 * joins each run of lines into one back-and-forth stroke.
 */
export function hatchLines(contours, hatch, evenOdd = false) {
  const polygons = contours.map((contour) => polyline(contour).points).filter((points) => points.length >= 3);
  if (!polygons.length) return [];
  const scribble = hatch.style === "scribble";
  const angles = [(hatch.angle * Math.PI) / 180];
  if (hatch.style === "crosshatch") angles.push(angles[0] + Math.PI / 2);
  // Turn the shape so this pass's lines are horizontal.
  const passes = angles.map((angle) => {
    const turned = polygons.map((points) => points.map((point) => rotate(point, -angle)));
    const ys = turned.flat().map((point) => point[1]);
    return { angle, turned, top: Math.min(...ys), bottom: Math.max(...ys) };
  });
  const gap = Math.max(hatch.gap, passes.reduce((sum, pass) => sum + pass.bottom - pass.top, 0) / (scribble ? MAX_SCRIBBLE_LINES : MAX_LINES));
  const lines = [];
  passes.forEach((pass, passIndex) => {
    const salt = passIndex * 4 + 5;
    const rows = scanRows(pass.turned, pass.top, pass.bottom, gap, evenOdd).map((row, rowIndex) => {
      const shift = (hash(hatch.pen.seed, rowIndex, salt) - 0.5) * 2 * LINE_SHIFT * gap;
      const spans = row.spans.map(([x0, x1], spanIndex) => {
        const pull = (which) => hash(hatch.pen.seed, rowIndex * 64 + spanIndex, salt + which) * LINE_PULL * gap;
        const a = pull(1), b = pull(2);
        return x1 - x0 > a + b + gap * 0.5 ? [x0 + a, x1 - b] : [x0, x1];
      });
      return { y: row.y + shift, spans };
    });
    const strokes = scribble ? zigzagChains(rows, gap) : rows.flatMap((row) => row.spans.map(([x0, x1]) => [[x0, row.y], [x1, row.y]]));
    for (const points of strokes) lines.push(openContour(points.map((point) => rotate(point, pass.angle).map((value) => Math.round(value * 100) / 100))));
  });
  return lines.slice(0, MAX_LINES * 2);
}

/** The pen outlines of a hatch fill: one closed contour a stroke, to fill with the fill paint. `trim` is strokeTrim.js trimOf. */
export function hatchOutline(contours, hatch, evenOdd = false, trim = { start: 0, end: 1, offset: 0 }) {
  const lines = hatchLines(contours, hatch, evenOdd);
  return penOutline(lines, hatch.pen, trim, lines.length);
}

// Hatch path data kept by the source path, the hatch and its pen (the boil step is in the pen's
// seed), the fill rule, the trim and the modifiers, so a still or looping hatch is drawn once.
// At most HATCH_CACHE entries and HATCH_CHARS characters of keys and path data, oldest out.
const HATCH_CACHE = 64;
const HATCH_CHARS = 8_000_000;
const drawn = new Map();
let drawnChars = 0;

/**
 * The hatch path data of a shape whose centerline is path data `source`, for a layer state (with
 * its `type`) at `time` seconds, or "" when its fillStyle is solid. The shape modifiers bend the
 * outline first, as for a pen stroke. A trim or draw-on draws the lines one after another
 * (penOrder "sequence", the hatch default), or all at once with penOrder "together".
 */
export function hatchPath(source, state, time = 0) {
  const hatch = hatchOf(state, time);
  if (!hatch) return "";
  const trim = trimOf(state);
  const evenOdd = state.type === "path" && state.fillRule === "evenodd";
  const key = JSON.stringify([source, hatch, evenOdd, trim.start, trim.end, trim.offset, modifierKey(state, time)]);
  const known = drawn.get(key);
  if (known !== undefined) return known;
  const d = serializePath(hatchOutline(modifyContours(parsePath(source), state, time), hatch, evenOdd, { start: trim.start, end: trim.end, offset: trim.offset }));
  drawnChars += key.length + d.length;
  drawn.set(key, d);
  while (drawn.size > HATCH_CACHE || (drawnChars > HATCH_CHARS && drawn.size > 1)) {
    const [oldest, value] = drawn.entries().next().value;
    drawn.delete(oldest);
    drawnChars -= oldest.length + value.length;
  }
  return d;
}
