import test from "node:test";
import assert from "node:assert/strict";
import { edgeChains, lineArtFrameAt, lineArtPathAt, thinEdges, traceLines } from "./lineArt.js";

// A 64x40 gray frame: a light rectangle (x 16..48, y 10..30) on a dark ground.
function frame(width = 64, height = 40) {
  const gray = new Uint8Array(width * height).fill(30);
  for (let y = 10; y < 30; y += 1) for (let x = 16; x < 48; x += 1) gray[y * width + x] = 220;
  return gray;
}
const strokesOf = (d) => d.split("M").filter(Boolean).map((stroke) => stroke.split("L").map((pair) => pair.split(" ").map(Number)));
const borderDistance = ([x, y]) => Math.min(Math.abs(x - 16), Math.abs(x - 48), Math.abs(y - 10), Math.abs(y - 30));

test("a shape's edges become open one-line strokes along its border, the same each time", () => {
  const traced = traceLines(frame(), 64, 40);
  const strokes = strokesOf(traced.d);
  assert.ok(strokes.length >= 1 && strokes.length <= 4, `a rectangle is one to four strokes: ${strokes.length}`);
  const points = strokes.flat();
  assert.ok(points.every((point) => borderDistance(point) <= 1.5), "every point sits on the rectangle's edge, not on both sides of it");
  const length = strokes.reduce((sum, stroke) => sum + stroke.reduce((s, p, i) => i ? s + Math.hypot(p[0] - stroke[i - 1][0], p[1] - stroke[i - 1][1]) : 0, 0), 0);
  assert.ok(length > 80 && length < 112, `one line around the 100 px border, not two: ${length.toFixed(1)}`);
  assert.ok(traced.points < 20, `simplified to the corners: ${traced.points} points`);
  assert.equal(traceLines(frame(), 64, 40).d, traced.d, "deterministic");
  // A matte over the left half keeps only the strokes there.
  const mask = new Uint8Array(64 * 40);
  for (let y = 0; y < 40; y += 1) for (let x = 0; x < 30; x += 1) mask[y * 64 + x] = 255;
  assert.ok(strokesOf(traceLines(frame(), 64, 40, { mask }).d).flat().every(([x]) => x <= 33), "nothing traced outside the matte");
  // A flat frame traces nothing.
  assert.equal(traceLines(new Uint8Array(64 * 40).fill(90), 64, 40).d, "");
});

test("thinning leaves a one-pixel line that chains follow end to end", () => {
  // A 3 px thick horizontal bar becomes one chain along its middle.
  const map = new Uint8Array(20 * 9);
  for (let y = 3; y < 6; y += 1) for (let x = 2; x < 18; x += 1) map[y * 20 + x] = 1;
  const chains = edgeChains(thinEdges(map, 20, 9), 20, 9);
  assert.equal(chains.length, 1);
  assert.ok(chains[0].every(([, y]) => y === 4.5), "the bar's center row");
  assert.ok(chains[0].length >= 12);
});

test("a traced clip draws the drawing of the source second its clip shows, held until the next", () => {
  const data = { version: 1, times: [0, 2 / 24, 4 / 24], paths: ["M0 0L1 1", "M2 2L3 3", "M4 4L5 5"] };
  assert.equal(lineArtFrameAt(data, 1 / 24), "M0 0L1 1", "on twos: frame 1 holds frame 0's drawing");
  assert.equal(lineArtFrameAt(data, 2 / 24), "M2 2L3 3");
  assert.equal(lineArtFrameAt(data, 9), "M4 4L5 5");
  const clip = { id: "clip", type: "video", src: "/api/media/a.mp4", mediaStart: 1, mediaOffset: 0, mediaDuration: 4, duration: 4 };
  const layer = { type: "path", lineArt: { src: "/api/media/b.lines", of: "clip" } };
  const files = new Map([["/api/media/b.lines", data]]);
  assert.equal(lineArtPathAt(layer, files, 1 + 3 / 24, new Map([["clip", clip]])), "M2 2L3 3", "scene time maps through the clip's start");
  assert.equal(lineArtPathAt(layer, new Map(), 1, new Map()), null, "not loaded yet");
});
