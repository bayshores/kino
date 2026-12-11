// screen_unreadable on videos: the checker reads a video's frame facts from its media record, asks
// videoFacts once for a record measured before kino read them, and flags clips kino recorded.
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { defaultFonts } from "../engine/fonts.js";
import { createDocument, createLayer, createScene, parseDocument } from "../engine/model.js";
import { createQualityChecker } from "./agent/quality.mjs";
import { BURNED_TEXT_VERSION } from "./footage/burned-text.mjs";

const ID = "0f0f0f0f-1111-2222-3333-444444444444.mp4";
const clip = (width) => parseDocument(createDocument({ scenes: [createScene({ id: "s", name: "s", width: 1920, height: 1080, duration: 4,
  layers: [createLayer("video", { id: "rec", name: "rec", src: `/api/media/${ID}`, mediaSourceDuration: 10, x: 0, y: 0, width, height: width * 0.6 })] })] }));
const unreadable = (result) => JSON.stringify(result).includes("screen_unreadable");

test("an old video record gets its frame facts once; a clip kino recorded needs none", async (t) => {
  const mediaRoot = await mkdtemp(path.join(tmpdir(), "kino-screen-clips-"));
  t.after(() => rm(mediaRoot, { recursive: true, force: true }));
  const record = { id: ID, src: `/api/media/${ID}`, name: "dash.mp4", mime: "video/mp4", width: 2560, height: 1536, duration: 10, hasVideo: true };
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify(record));
  let asked = 0;
  const videoFacts = async () => { asked += 1; return { edges: 0.12, flat: 0.6, busy: [0, 60, 40, 40] }; };
  const checker = createQualityChecker({ mediaRoot, videoFacts });
  assert.ok(unreadable(await checker.check(clip(1920), { fonts: defaultFonts, pixels: false })));
  assert.ok(!unreadable(await checker.check(clip(2800), { fonts: defaultFonts, pixels: false })));
  assert.equal(asked, 1);

  // Recorded by kino: 1512 points drawn 1920 wide; no frame facts asked for.
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ ...record, width: 1920, height: 1152, recording: { frame: [1512, 907] } }));
  const recorded = createQualityChecker({ mediaRoot, videoFacts });
  assert.ok(unreadable(await recorded.check(clip(1920), { fonts: defaultFonts, pixels: false })));
  assert.equal(asked, 1);
});

// clip_reuse: a file over 60% of the video while an imported video is never played names both by import name.
test("clip_reuse names files as the library lists them, and an unused import of the project makes a dominant file a warning", async (t) => {
  const mediaRoot = await mkdtemp(path.join(tmpdir(), "kino-screen-clips-"));
  t.after(() => rm(mediaRoot, { recursive: true, force: true }));
  const other = "1a1a1a1a-1111-2222-3333-444444444444.mp4";
  const record = (id, name, projectId) => ({ id, src: `/api/media/${id}`, name, mime: "video/mp4", width: 1920, height: 1080, duration: 60, hasVideo: true, projectId, busy: [0, 1, 1, 1], edges: 0, flat: 0 });
  const library = [record(ID, "01-chainsaw-vs-katana.mp4", "p"), record(other, "02-eternity-devil.mp4", "p"), record("2b2b2b2b-1111-2222-3333-444444444444.mp4", "elsewhere.mp4", "q")];
  for (const entry of library) await writeFile(path.join(mediaRoot, `${entry.id}.json`), JSON.stringify(entry));
  const shot = (id, at, offset) => createLayer("video", { id, name: id, src: `/api/media/${ID}`, mediaSourceDuration: 60, mediaStart: at, mediaDuration: 10, mediaOffset: offset, x: 0, y: 0, width: 1920, height: 1080 });
  const document = parseDocument(createDocument({ id: "p", scenes: [createScene({ id: "s", name: "s", width: 1920, height: 1080, duration: 20, layers: [shot("a", 0, 0), shot("b", 10, 30)] })] }));
  const asked = async (list) => JSON.stringify(await createQualityChecker({ mediaRoot, listMedia: async () => list }).check(document, { fonts: defaultFonts, codes: ["clip_reuse"], pixels: false }));
  const text = await asked(library);
  assert.match(text, /01-chainsaw-vs-katana\.mp4 \(a, b\) is 100% of the video; imported and never played: 02-eternity-devil\.mp4"/);
  assert.ok(!text.includes("elsewhere.mp4"));
  assert.ok(!(await asked([library[0], library[2]])).includes("never played"));
});

test("a failed or slow frame measure is asked again next check, and check waits on it only so long", async (t) => {
  const mediaRoot = await mkdtemp(path.join(tmpdir(), "kino-screen-clips-"));
  t.after(() => rm(mediaRoot, { recursive: true, force: true }));
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ id: ID, src: `/api/media/${ID}`, name: "dash.mp4", mime: "video/mp4", width: 2560, height: 1536, duration: 10, hasVideo: true }));
  const facts = { edges: 0.12, flat: 0.6, busy: [0, 60, 40, 40] };
  // Fails once (nothing saved), then measures.
  let asked = 0;
  const flaky = createQualityChecker({ mediaRoot, videoFacts: async () => (++asked === 1 ? {} : facts) });
  assert.ok(!unreadable(await flaky.check(clip(1920), { fonts: defaultFonts, pixels: false })));
  assert.ok(unreadable(await flaky.check(clip(1920), { fonts: defaultFonts, pixels: false })));
  assert.equal(asked, 2);
  // Slower than the wait: the check goes on without it; the next one has it.
  let finish;
  const slow = createQualityChecker({ mediaRoot, factsWaitMs: 20, videoFacts: () => new Promise((done) => { finish = () => done(facts); }) });
  const started = Date.now();
  assert.ok(!unreadable(await slow.check(clip(1920), { fonts: defaultFonts, pixels: false })));
  assert.ok(Date.now() - started < 2000);
  finish();
  await new Promise((done) => setTimeout(done, 0));
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ id: ID, src: `/api/media/${ID}`, name: "dash.mp4", width: 2560, height: 1536, duration: 10, hasVideo: true, ...facts }));
  assert.ok(unreadable(await slow.check(clip(1920), { fonts: defaultFonts, pixels: false })));
});

test("a burned-in text read by an older reader is read again and waited on by a full check, not judged on its old subtitle ranges; a quick check does not wait", async (t) => {
  const mediaRoot = await mkdtemp(path.join(tmpdir(), "kino-screen-clips-"));
  t.after(() => rm(mediaRoot, { recursive: true, force: true }));
  const text = (version, subtitles) => ({ version, step: 0.25, read: 16, marks: [], subtitles, overlays: [] });
  const record = { id: ID, src: `/api/media/${ID}`, name: "ep.mp4", mime: "video/mp4", width: 1920, height: 1080, duration: 10, hasVideo: true, busy: [0, 1, 1, 1], edges: 0, flat: 0 };
  const subtitle = { from: 0, to: 4, box: [0.3, 0.85, 0.4, 0.08], words: "hello there" };
  const subtitles = /shows subtitles burned into the footage/;
  // A quick check (status, an edit's receipt) does not wait for the re-read, nor judge the old read's subtitle.
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ ...record, burnedText: text(2, [subtitle]) }));
  const never = createQualityChecker({ mediaRoot, factsWaitMs: 5000, videoFacts: () => new Promise(() => {}) });
  const started = Date.now();
  assert.doesNotMatch(JSON.stringify(await never.check(clip(1920), { fonts: defaultFonts, codes: ["burned_subtitles"], pixels: false })), subtitles);
  assert.ok(Date.now() - started < 2000, "the quick check went on without the read");
  // The re-read takes longer than the frame-facts wait; a full check still waits for it and sees the subtitle the old read missed.
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ ...record, burnedText: text(2, []) }));
  const videoFacts = () => new Promise((done) => setTimeout(() => done({ burnedText: text(3, [subtitle]) }), 150));
  const checker = createQualityChecker({ mediaRoot, factsWaitMs: 20, videoFacts });
  assert.match(JSON.stringify(await checker.check(clip(1920), { fonts: defaultFonts, codes: ["burned_subtitles"], pixels: true })), subtitles);
  // A version 3 read misses only the words (word_load): a full check keeps its subtitles and does not wait for the read again; the count is partial.
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ ...record, burnedText: text(3, [subtitle]) }));
  const pending = createQualityChecker({ mediaRoot, factsWaitMs: 5000, videoFacts: () => new Promise(() => {}) });
  const from = Date.now();
  const partial = JSON.stringify(await pending.check(clip(1920), { fonts: defaultFonts, codes: ["burned_subtitles", "word_load"], pixels: true }));
  assert.ok(Date.now() - from < 2000, "the full check went on without the words");
  assert.match(partial, subtitles);
  assert.match(partial, /word_load: the words in .* are not read yet, so the count is partial/);
  // A recording kino made is read for its words in the background (saved on its record, as videoFacts does); the next check counts its UI
  // lines, and its lettering is never a subtitle.
  const recording = { ...record, recording: { frame: [1920, 1080] } };
  await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify(recording));
  // Its UI lines as the current reader keeps them; a recording's lines count even where they do not read as words (shaped 0).
  const panel = { ...text(BURNED_TEXT_VERSION, [subtitle]), words: [{ t: 0, lines: Array.from({ length: 8 }, (_, n) => [0.5, 0.1 + n * 0.1, 0.04, 2, `k${n}`, n % 2]) }] };
  const recorded = createQualityChecker({ mediaRoot, videoFacts: async () => {
    await writeFile(path.join(mediaRoot, `${ID}.json`), JSON.stringify({ ...recording, burnedText: panel }));
    return { burnedText: panel };
  } });
  const promo = { ...clip(1920), videoType: "promo" };
  assert.match(JSON.stringify(await recorded.check(promo, { fonts: defaultFonts, pixels: true })), /word_load: the words in .* are not read yet/);
  await new Promise((done) => setTimeout(done, 50));
  const read = JSON.stringify(await recorded.check(promo, { fonts: defaultFonts, pixels: true }));
  assert.match(read, /16 words to read at once at 0 s \(budget 12\)/);
  assert.doesNotMatch(read, subtitles);
});
