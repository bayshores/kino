import assert from "node:assert/strict";
import { test } from "node:test";
import { hatchLines, hatchPath } from "./hatch.js";
import { hatchOf, modifierReach } from "./shapeModifiers.js";
import { shapePath } from "./shapes.js";
import { parsePath } from "./vectorPath.js";

const circle = { type: "ellipse", width: 200, height: 200 };
const strokesOf = (state, time = 0) => parsePath(hatchPath(shapePath(state.type, state), state, time));
const points = (contours) => contours.flatMap((contour) => [contour.start, ...contour.segments.map((segment) => segment.end)]);

test("each fill style draws strokes inside the shape, the same for a seed and different for another", () => {
  for (const fillStyle of ["hatch", "crosshatch", "scribble"]) {
    const state = { ...circle, fillStyle, penSeed: 3 };
    const contours = strokesOf(state);
    assert.ok(contours.length >= 1 && points(contours).length > 100, `${fillStyle} draws strokes`);
    // Every outline point is within the circle's radius plus the pen's reach.
    const reach = modifierReach(state);
    const farthest = Math.max(...points(contours).map(([x, y]) => Math.hypot(x - 100, y - 100)));
    assert.ok(farthest <= 100 + reach, `${fillStyle} stays inside (${farthest.toFixed(1)} of ${100 + reach.toFixed(1)})`);
    assert.deepEqual(strokesOf(state), contours);
    assert.notDeepEqual(strokesOf({ ...state, penSeed: 4 }), contours);
  }
});

test("a crosshatch adds a second set, a scribble joins the lines into one stroke, a wider gap draws fewer, and a trim draws them in turn", () => {
  const count = (more) => strokesOf({ ...circle, fillStyle: "hatch", ...more }).length;
  assert.ok(count({ fillStyle: "crosshatch" }) > count({}) * 1.8);
  assert.ok(count({ hatchGap: 40 }) < count({}) / 2);
  assert.equal(count({ fillStyle: "scribble" }), 1, "a convex shape is one back-and-forth stroke");
  const half = count({ strokeEnd: 0.5 });
  assert.ok(half >= count({}) * 0.4 && half <= count({}) * 0.6, `half the lines are drawn (${half} of ${count({})})`);
  assert.equal(count({ strokeEnd: 0.5, penOrder: "together" }), count({}), "together: every line draws a little");
});

test("lines follow hatchAngle, and the fill rule leaves a hole", () => {
  const angleOf = (hatchAngle) => {
    const [line] = hatchLines(parsePath(shapePath("rectangle", { width: 200, height: 200 })), hatchOf({ type: "rectangle", width: 200, height: 200, fillStyle: "hatch", hatchAngle }), false);
    const [from, to] = [line.start, line.segments.at(-1).end];
    return Math.round((Math.atan2(to[1] - from[1], to[0] - from[0]) * 180) / Math.PI);
  };
  assert.equal(angleOf(0), 0);
  assert.ok(Math.abs(angleOf(-41) + 41) <= 1, "the default angle");
  const ring = parsePath("M0 0 L200 0 L200 200 L0 200 Z M60 60 L60 140 L140 140 L140 60 Z");
  const hatch = hatchOf({ type: "path", width: 200, height: 200, fillStyle: "hatch", hatchAngle: 0, hatchGap: 20 });
  const band = hatchLines(ring, hatch, true).filter((line) => line.start[1] > 70 && line.start[1] < 130);
  assert.ok(band.length >= 4, "the rows beside the hole draw");
  assert.ok(band.every((line) => Math.abs(line.start[0] - line.segments.at(-1).end[0]) < 70), "no line runs across the hole");
});
