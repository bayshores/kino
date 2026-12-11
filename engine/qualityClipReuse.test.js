// clip_reuse (engine/quality/rules/footage.js): the same moment of a file shown again (4 times, or
// repeats over 35% of the video) once 4 or more clips fill the frame, and one file over 60% of the
// video while an imported file is never played. Different moments of one file never fire.
import test from "node:test";
import assert from "node:assert/strict";
import { defaultFonts } from "./fonts.js";
import { createDocument, createLayer, createScene, parseDocument } from "./model.js";
import { runQuality } from "./quality/index.js";
import { kinoTimeline } from "./quality/kinoTimeline.js";

// A shot plays the file from `offset` for its length, shown from `at` to `until`.
const clip = (id, src, at, until, offset) => createLayer("video", { id, name: id, src: `/api/media/${src}.mp4`, mediaSourceDuration: 60, mediaStart: at, mediaDuration: until - at, mediaOffset: offset, x: 0, y: 0, width: 1920, height: 1080,
  animations: [{ id: `${id}.1`, name: "show", kind: "show", start: at }, { id: `${id}.2`, name: "hide", kind: "hide", start: until }] });
// Shots in order; each letter is a file. By default every shot is 2 s from the file's start (the same
// moment); `offsets` gives each shot's file second, `lens` its length.
const cut = (files, { offsets = [], lens = [] } = {}) => {
  let at = 0;
  const layers = [...files].map((file, index) => {
    const layer = clip(`shot-${index + 1}`, file, at, at + (lens[index] ?? 2), offsets[index] ?? 0);
    at += lens[index] ?? 2;
    return layer;
  });
  return parseDocument(createDocument({ scenes: [createScene({ id: "scene", name: "Scene", width: 1920, height: 1080, duration: at, background: "#000000", layers })] }));
};
const run = async (document, context = {}) => (await runQuality(kinoTimeline(document, "scene", { fonts: defaultFonts }), { codes: ["clip_reuse"], pixels: false, context: { scene: document.scenes[0], ...context } })).findings;
// A different moment of the file for every shot.
const moving = (files) => ({ offsets: [...files].map((_, index) => index * 3) });

test("clip_reuse: the same moment 4 times warns; 3 returns is a motif", async () => {
  const [finding] = await run(cut("ABRCRDRERFGHIJ"));
  assert.equal(finding?.rule, "clip_reuse");
  assert.match(finding.measured, /^R\.mp4 \(shot-3, shot-5, shot-7\) shows the same moment of the file \(0-2 s\) 4 times \(4s, 8s, 12s, 16s\); repeats are 21% of the video$/);
  assert.deepEqual(await run(cut("ABRCRDRFG")), []);
});

test("clip_reuse: repeats over 35% of the video warn; fewer than 4 clips leave nothing else to cut to", async () => {
  const [long] = await run(cut("RRRABC", { lens: [6, 6, 6, 2, 2, 2] }));
  assert.match(long?.measured ?? "", /shows the same moment of the file \(0-6 s\) 3 times \(0s, 6s, 12s\); repeats are 50% of the video$/);
  assert.deepEqual(await run(cut("RRRAB", { lens: [6, 6, 6, 2, 2] })), []);
});

test("clip_reuse: different moments of one file are different shots, however often the file returns", async () => {
  // 10 shots from 4 files, the file R in 4 of them (40% of the video): each shot is a new moment of R.
  const files = "RARBRCRDRA";
  assert.deepEqual(await run(cut(files, moving(files))), []);
  // The same four returns, two of them within half a second of the same frame, are the same moment.
  const [near] = await run(cut(files, { offsets: [0, 9, 0.4, 12, 0.3, 15, 0.2, 18, 21, 24] }));
  assert.match(near?.measured ?? "", /\(0-2 s\) 4 times/);
});

test("clip_reuse: one file over 60% of the video is a warning only while an imported file is never played", async () => {
  const files = "RRRRRRRAB";
  assert.deepEqual(await run(cut(files, moving(files))), []);
  const [dominant] = await run(cut(files, moving(files)), { idleMedia: ["02-eternity-devil.mp4"], mediaNames: { "/api/media/R.mp4": "01-chainsaw-vs-katana.mp4" } });
  assert.match(dominant?.measured ?? "", /^01-chainsaw-vs-katana\.mp4 \(shot-1, shot-2, shot-3\) is 78% of the video; imported and never played: 02-eternity-devil\.mp4$/);
  assert.match(dominant.message, /while 02-eternity-devil\.mp4 is imported and never played/);
  // 4 files, one at 44%: advice in the variety line, never a gate.
  const four = "RRRRABCDE";
  assert.deepEqual(await run(cut(four, moving(four)), { idleMedia: ["02-eternity-devil.mp4"] }), []);
});
