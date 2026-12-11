import assert from "node:assert/strict";
import { test } from "node:test";
import { penOutline, penPath, strokeOutline, strokePoints } from "./pen.js";
import { penOf } from "./shapeModifiers.js";
import { parsePath } from "./vectorPath.js";

// How tall the outline is around x: the spread of its curve ends within 4 px of x.
function heightAt(contours, x) {
  const ys = contours.flatMap((contour) => contour.segments.map((segment) => segment.end)).filter(([px]) => Math.abs(px - x) <= 4).map(([, y]) => y);
  return ys.length ? Math.max(...ys) - Math.min(...ys) : 0;
}
const line = parsePath("M0 50 L300 50");
const pen = (fields = {}, time = 0) => penOf({ type: "path", penSize: 12, penTaperStart: 0, penTaperEnd: 0.3, ...fields }, time);

test("the outline of a pressure stroke is wider where the pressure is higher, and a taper ends in a point", () => {
  const input = Array.from({ length: 31 }, (_, i) => [i * 10, 0, i < 15 ? 0.2 : 0.9]);
  const outline = strokeOutline(strokePoints(input, 10), { size: 10, thinning: 0.5, taperEnd: 60 });
  const halfAt = (x) => Math.max(...outline.filter(([px]) => Math.abs(px - x) < 3).map(([, y]) => Math.abs(y)));
  // Radius 10 x (0.5 - 0.5 x (0.5 - pressure)): 3.5 at pressure 0.2, 7 at 0.9.
  assert.ok(Math.abs(halfAt(60) - 3.5) < 0.2 && Math.abs(halfAt(200) - 7) < 0.2, `half widths ${halfAt(60)}, ${halfAt(200)}`);
  assert.ok(halfAt(298) < 1.5, `the tapered end is a point (${halfAt(298)})`);
});

test("a pen outline varies in width, is the same for the same seed and time, and boils to a new one each step", () => {
  const [contour] = penOutline(line, pen());
  const heights = [40, 80, 120, 160].map((x) => heightAt([contour], x));
  assert.ok(Math.max(...heights) - Math.min(...heights) > 1.5, `widths vary: ${heights}`);
  assert.deepEqual(penOutline(line, pen()), penOutline(line, pen()));
  assert.notDeepEqual(penOutline(line, pen({ penSeed: 5 })), penOutline(line, pen()));
  const boil = { penBoil: 10, penJitter: 3 };
  assert.deepEqual(penOutline(line, pen(boil, 1.21)), penOutline(line, pen(boil, 1.29)), "one boil step draws one outline");
  assert.notDeepEqual(penOutline(line, pen(boil, 1.21)), penOutline(line, pen(boil, 1.31)));
  // penPath keeps outlines it has made.
  const state = { type: "path", penSize: 8 };
  assert.equal(penPath("M0 50 L300 50", state), penPath("M0 50 L300 50", state));
});

test("a draw-on trims the centerline first, so the tip stays tapered; sequence draws the subpaths in turn", () => {
  const half = penOutline(line, pen(), { start: 0, end: 0.5, offset: 0 });
  const xs = half[0].segments.map((segment) => segment.end[0]);
  assert.ok(Math.max(...xs) < 157, `the stroke stops at the trim (${Math.max(...xs)})`);
  assert.ok(heightAt(half, 148) < heightAt(half, 75) / 2, `the tip (${heightAt(half, 148)}) is thinner than the middle (${heightAt(half, 75)})`);
  // Points already drawn stay still as the trim grows.
  const more = penOutline(line, pen(), { start: 0, end: 0.8, offset: 0 });
  assert.ok(Math.abs(heightAt(half, 60) - heightAt(more, 60)) < 0.5);
  const two = parsePath("M0 0 L100 0 M0 50 L100 50");
  assert.equal(penOutline(two, pen(), { start: 0, end: 0.4, offset: 0 }).length, 2, "together: both subpaths draw at once");
  assert.equal(penOutline(two, pen({ penOrder: "sequence" }), { start: 0, end: 0.4, offset: 0 }).length, 1, "sequence: the first one first");
  assert.equal(penOutline(two, pen(), { start: 0, end: 0, offset: 0 }).length, 0);
});
