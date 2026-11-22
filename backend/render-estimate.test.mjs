// The render estimate learns from the last finished renders on this computer, and a running render
// says its time left from its own speed.
import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_RATES, drawnSeconds, estimateWords, jobRate, renderEstimate, secondsLeft } from "./agent/render-estimate.mjs";

const chromium = [{ graphics: { renderer: "Apple M5 Pro (Metal)", card: true } }];
const job = (quality, drawn, wall, extra = {}) => ({ status: "done", quality, projectId: "other", width: 960, height: 540, fps: 30,
  startedAt: 1_000, finishedAt: 1_000 + wall * 1000, drawnSeconds: drawn, files: [], ...extra });
const final1080 = { quality: "final", seconds: 15, fps: 30, width: 1920, height: 1080 };

test("before any render the default is used; then this project's renders, else renders drawn the same way", () => {
  assert.deepEqual(renderEstimate([], { ...final1080, seconds: 25 }), { seconds: 25 * DEFAULT_RATES.final, measured: false, from: "default" });
  // Measured 2026-11-22: a Resvg podcast draft (20.7 s in 8.9 s) said "about 6s" for a car spot's
  // Chromium draft that took 70 s. Renders drawn the same way come first, and this project's own
  // draft (15 s in 70 s at 960x540) gives its 1080p final four times the pixels: 280 s (it took 241 s).
  const podcast = job("draft", 20.7, 8.9, { projectId: "podcast" });
  const anime = job("final", 20, 47, { projectId: "anime", width: 1920, height: 1080, files: chromium });
  const carDraft = job("draft", 15, 70, { projectId: "car", files: chromium });
  assert.deepEqual(renderEstimate([podcast, anime, carDraft], { ...final1080, projectId: "car", chromium: true }), { seconds: 280, measured: true, from: "project" });
  assert.deepEqual(renderEstimate([podcast, anime], { quality: "draft", seconds: 15, width: 960, height: 540, projectId: "car", chromium: true }), { seconds: 6, measured: true, from: "quality" });
  assert.deepEqual(renderEstimate([podcast, anime], { ...final1080, projectId: "car", chromium: true }), { seconds: 35, measured: true, from: "drawing" });
});

test("failed, cached or unfinished jobs teach nothing", () => {
  assert.equal(jobRate(job("final", 25, 120, { status: "failed" })), null);
  assert.equal(jobRate(job("final", 0, 3)), null, "a cached render drew nothing");
  assert.equal(jobRate({ status: "done", quality: "final", startedAt: 1_000, drawnSeconds: 5, width: 960, height: 540 }), null, "no finish time");
  assert.equal(drawnSeconds([{ fps: 30, renderedFrames: 453 }, { fps: 30, renderedFrames: 0, cached: true }]), 15.1);
});

test("a running render's time left comes from the frames it drew per second so far", () => {
  // 90 of 450 frames in 14 s since drawing began at frame 0: 360 more take 56 s.
  assert.equal(secondsLeft({ since: 0, from: 0, completed: 90, total: 450, now: 14_000 }), 56);
  assert.equal(secondsLeft({ since: 0, from: 0, completed: 1, total: 450, now: 14_000 }), null, "too few frames to say");
  assert.equal(secondsLeft({ since: 0, from: 0, completed: 40, total: 450, now: 1_000 }), null, "too soon to say");
  assert.equal(secondsLeft({ since: 0, from: 0, completed: 450, total: 450, now: 60_000 }), 0);
});

test("the estimate reads in seconds, then minutes", () => {
  assert.deepEqual([45, 113, 2280, 4000].map(estimateWords), ["about 45s", "about 2 min", "about 38 min", "about 1 h 7 min"]);
});
