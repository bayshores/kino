import { test } from "node:test";
import assert from "node:assert/strict";
import { centroidAt, centroidTrack, classifyEffect, EDIT_KINDS, pickForHit, soundFeatures, TONAL } from "./sfxFeatures.js";

const RATE = 22050;
let seed = 7;
const noise = () => { seed = (seed * 16807) % 2147483647; return (seed / 2147483647) * 2 - 1; };
const make = (seconds, at) => Float32Array.from({ length: Math.round(seconds * RATE) }, (_, i) => at(i / RATE));

test("a laser reads as a pitched tone, a whoosh, a boom and a shutter tick as the edit kinds they are", () => {
  const laser = make(0.3, (t) => Math.sin(2 * Math.PI * (2000 * t - 2500 * t * t)) * Math.exp(-t * 8) * 0.8);
  let air = 0, body = 0;
  const whoosh = make(0.6, (t) => { air = 0.85 * air + 0.15 * noise(); return air * Math.sin((Math.PI * t) / 0.6) ** 2 * 2; });
  // A boom's 55 Hz thump is under 200 Hz, so it does not count as pitched.
  const boom = make(0.8, (t) => { body = 0.7 * body + 0.3 * noise(); return (body * 0.6 + Math.sin(2 * Math.PI * 55 * t) * 0.7) * Math.exp(-t * 6); });
  const tick = make(0.08, (t) => noise() * Math.exp(-t * 120));
  const measured = Object.fromEntries(Object.entries({ laser, whoosh, boom, tick }).map(([name, samples]) => [name, soundFeatures(samples, RATE)]));
  assert.deepEqual(Object.fromEntries(Object.entries(measured).map(([name, fx]) => [name, classifyEffect(fx)])), { laser: "tone", whoosh: "whoosh", boom: "impact", tick: "click" });
  assert.ok(measured.laser.tonality >= TONAL && measured.whoosh.tonality < 0.1, JSON.stringify(measured));
  assert.ok(measured.whoosh.attack > 0.1 && measured.boom.attack <= 0.03 && measured.tick.centroid > 3000);
  // No move kind ever takes a tone.
  assert.equal(Object.values(EDIT_KINDS).flat().includes("tone"), false);
});

test("each hit takes the sound nearest the song's brightness there, never the same file twice in a row", () => {
  const sounds = [{ id: "dark", fx: { centroid: 500 } }, { id: "mid", fx: { centroid: 2000 } }, { id: "bright", fx: { centroid: 6000 } }];
  assert.equal(pickForHit(sounds, { near: 1200 }).id, "mid");
  assert.equal(pickForHit(sounds, { near: 1200, previous: "mid" }).id, "dark");
  assert.equal(pickForHit(sounds, { near: 1200, uses: new Map([["mid", 2]]) }).id, "dark");
  assert.equal(pickForHit([sounds[0]], { previous: "dark" }), null);
  // The song's brightness every 0.1 s: a bright half after a dark half.
  const song = make(2, (t) => (t < 1 ? Math.sin(2 * Math.PI * 200 * t) : noise()) * 0.3);
  const track = centroidTrack(song, RATE);
  assert.ok(centroidAt(track, 0.5) < 400 && centroidAt(track, 1.5) > 3000, JSON.stringify([centroidAt(track, 0.5), centroidAt(track, 1.5)]));
});
