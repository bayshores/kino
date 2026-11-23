import assert from "node:assert/strict";
import { test } from "node:test";
import { evaluateLayer } from "./animation.js";
import { createDocument, createLayer, createScene, parseDocument } from "./model.js";
import { applyPoses } from "./poses.js";
import { steppedTime } from "./render.js";
import { parsePath } from "./vectorPath.js";

test("poses with different point counts morph point by point, and the layer's frameRate holds each drawing", () => {
  // A straight line (1 segment) and a zig zag (3 segments), a pose every half second, looping.
  const line = "M0 50 L200 50", zigzag = "M0 50 L60 20 L140 80 L200 50";
  const layer = applyPoses(createLayer("path", { id: "arrow", width: 200, height: 100, path: line }), { paths: [line, zigzag], every: 0.5 });
  const scene = createScene({ id: "main", name: "Main", width: 200, height: 100, duration: 3, layers: [layer] });
  const saved = parseDocument(createDocument({ id: "poses", name: "poses", scenes: [scene] })).scenes[0].layers[0];
  assert.equal(saved.frameRate, 12, "on twos at 24 fps when the layer has no frameRate");
  // What the renderer draws at t: the layer's clock held to its drawing (render.js steppedTime).
  const drawn = (t) => evaluateLayer(saved, steppedTime(t, saved.frameRate)).path;
  const middle = parsePath(drawn(0.25));
  assert.deepEqual([middle.length, middle[0].segments.length], [1, 3], "the in-between has the zig zag's points");
  assert.deepEqual([middle[0].start, middle[0].segments.at(-1).end], [[0, 50], [200, 50]]);
  assert.ok(middle[0].segments.some((segment) => segment.end[1] < 45), "half way to the zig zag");
  assert.equal(drawn(0.3), drawn(0.25), "one drawing holds for 1/12 s");
  assert.notEqual(drawn(0.34), drawn(0.25), "the next drawing is a new in-between");
  assert.equal(drawn(1), line, "the loop comes back to the first pose");
  assert.equal(drawn(1.5), zigzag);
});
