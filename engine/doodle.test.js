import assert from "node:assert/strict";
import { test } from "node:test";
import { DOODLE_KINDS, doodleBox, doodleOptions, doodlePath, withDoodle } from "./doodle.js";
import { parsePath } from "./vectorPath.js";

test("every doodle kind draws open strokes inside its box, the same for a seed and new for another", () => {
  const strokes = { circle: 1, underline: 1, "double-underline": 2, arrow: 2, cross: 2, check: 1, star: 1, sparkle: 1, bracket: 2, frame: 1, scribble: 1, spiral: 1 };
  for (const kind of DOODLE_KINDS) {
    const path = doodlePath({ kind, seed: 3 }, 300, 120);
    const contours = parsePath(path);
    if (strokes[kind]) assert.equal(contours.length, strokes[kind], kind);
    else assert.ok(contours.length >= 9, `${kind}: ${contours.length} rays`);
    for (const contour of contours) {
      assert.equal(contour.closed, false, `${kind} strokes are open (the pen tapers both ends)`);
      for (const [x, y] of [contour.start, ...contour.segments.flatMap(({ c1, c2, end }) => [c1, c2, end])])
        assert.ok(x >= 0 && x <= 300 && y >= 0 && y <= 120, `${kind} point ${x},${y} inside 300 x 120`);
    }
    assert.equal(doodlePath({ kind, seed: 3 }, 300, 120), path, `${kind}: the same seed draws the same mark`);
    assert.notEqual(doodlePath({ kind, seed: 4 }, 300, 120), path, `${kind}: another seed draws another`);
  }
  // A circle runs past its start: its end is not where it began.
  const [ring] = parsePath(doodlePath("circle", 300, 120));
  assert.ok(Math.hypot(ring.start[0] - ring.segments.at(-1).end[0], ring.start[1] - ring.segments.at(-1).end[1]) > 8, "the ring overshoots its start");
  assert.throws(() => doodleOptions({ kind: "heart" }), /doodle kind is/);
  assert.throws(() => doodleOptions({ kind: "circle", size: 4 }), /no size/);
});

test("a doodle around a box clears it: a ring encloses the padded box, an underline sits under it", () => {
  const box = { left: 400, top: 300, right: 1000, bottom: 400 };
  const ring = doodleBox("circle", box, 16);
  // The padded box's corners are inside the superellipse the ring's box holds (RING_POWER 2.5).
  const [a, b] = [ring.width / 2, ring.height / 2], [cx, cy] = [ring.x + a, ring.y + b];
  for (const [x, y] of [[384, 284], [1016, 416]]) assert.ok(Math.abs((x - cx) / a) ** 2.5 + Math.abs((y - cy) / b) ** 2.5 < 0.85, `corner ${x},${y} inside the ring`);
  assert.ok(ring.width < 900, `a ring round a wide word stays near its width (${ring.width})`);
  const under = doodleBox("underline", box, 16);
  assert.ok(under.y >= 400 && under.x <= 400 && under.x + under.width >= 1000);
  // The properties: path, box and a pen; the agent's own stroke and pen size win.
  const scene = { width: 1920, height: 1080, background: "#000000", layers: [{ id: "t", name: "title", type: "rectangle", parentId: null, x: 400, y: 300, width: 600, height: 100, rotation: 0, scaleX: 1, scaleY: 1, skewX: 0 }] };
  const made = withDoodle({ doodle: { kind: "circle", around: "title" }, penSize: 9 }, { scene });
  assert.deepEqual([made.x, made.y, made.width, made.height], [ring.x, ring.y, ring.width, ring.height]);
  assert.deepEqual([made.penSize, made.penOrder, made.fillEnabled, made.stroke, made.doodle], [9, "sequence", false, "#FFFFFF", undefined]);
  // It keeps what it was drawn around and the box then (check: doodle_off_target).
  assert.deepEqual(made.doodleFrom, { kind: "circle", seed: 0, pad: 16, layer: "t", box: [400, 300, 1000, 400] });
  assert.throws(() => withDoodle({ doodle: { kind: "circle", around: "nope" } }, { scene }), /not a layer/);
});
