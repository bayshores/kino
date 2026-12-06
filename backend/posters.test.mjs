// Posters (posters.mjs): a project card's poster comes from what kino made (its finished render of
// the highest revision, else its newest look frame), is made once a revision, and a video's poster
// is a frame of its middle third that is not blank or a flash. FFmpeg is a stub here that writes
// the picture it was asked for and prints the brightness the test gives each moment.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createPosters, loggedRenders, middleTimes, pickRepresentative } from "./posters.mjs";

// A PNG's first 24 bytes: its signature and the IHDR width and height.
function pngHeader(width, height) {
  const bytes = Buffer.alloc(24);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]).copy(bytes);
  bytes.write("IHDR", 12, "latin1");
  bytes.writeUInt32BE(width, 16);
  bytes.writeUInt32BE(height, 20);
  return bytes;
}

test("a project's poster is its newest render's frame, else its newest look frame, made once a revision; a render's poster is one frame of its file", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-posters-"));
  try {
    const agentDirectory = path.join(root, "agent");
    const looks = path.join(agentDirectory, "out", "walk");
    await mkdir(looks, { recursive: true });
    await writeFile(path.join(looks, "frame-aaaaaa.png"), "old look");
    await writeFile(path.join(looks, "frame-bbbbbb.png"), "new look");
    await writeFile(path.join(looks, "sheet-cccccc.png"), "a sheet is not a poster");
    // The newest look is four moments side by side: not one frame.
    await writeFile(path.join(looks, "frame-dddddd.png"), pngHeader(1280, 180));
    await utimes(path.join(looks, "frame-aaaaaa.png"), new Date(1000), new Date(1000));
    await utimes(path.join(looks, "frame-bbbbbb.png"), new Date(2000), new Date(2000));
    // A project whose newest look is a flat gray card and whose older look shows something.
    const gray = path.join(agentDirectory, "out", "gray");
    await mkdir(gray, { recursive: true });
    await writeFile(path.join(gray, "frame-eeeeee.png"), "a picture");
    await writeFile(path.join(gray, "frame-ffffff.png"), "a gray card");
    await utimes(path.join(gray, "frame-eeeeee.png"), new Date(1000), new Date(1000));
    await utimes(path.join(gray, "frame-ffffff.png"), new Date(2000), new Date(2000));
    // What FFmpeg prints per file: its brightness stats, and (for the Sobel edge pass) its strongest edge.
    const stats = (min, max) => `lavfi.signalstats.YAVG=120\nlavfi.signalstats.YMIN=${min}\nlavfi.signalstats.YMAX=${max}\nlavfi.signalstats.SATAVG=20`;
    const printed = { "frame-eeeeee.png": { main: stats(10, 200), edge: stats(0, 255) },
      "frame-ffffff.png": { main: stats(118, 124), edge: stats(0, 0) },
      // A smooth gradient: wide brightness, but no edge.
      "frame-gggggg.png": { main: stats(20, 220), edge: stats(0, 36) } };
    const dull = path.join(agentDirectory, "out", "dull");
    await mkdir(dull, { recursive: true });
    await writeFile(path.join(dull, "frame-gggggg.png"), "a gradient");
    const runs = [];
    const run = async (_command, args) => {
      runs.push(args);
      const input = args[args.indexOf("-i") + 1];
      const seen = printed[path.basename(input)];
      if (args.at(-1) === "-") return seen?.edge;
      await writeFile(args.at(-1), `poster of ${path.basename(input)}${args.includes("-ss") ? ` at ${args[args.indexOf("-ss") + 1]}` : ""}`);
      return seen?.main;
    };
    const jobs = [];
    const posters = createPosters({ directory: path.join(root, "cache", "posters"), agentDirectory, renderJobs: async () => jobs, run });

    const first = await posters.project("walk", 4);
    assert.equal(await readFile(first, "utf8"), "poster of frame-bbbbbb.png");
    const made = runs.length;
    assert.equal(await posters.project("walk", 4), first);
    assert.equal(runs.length, made, "made once for its revision");
    assert.equal(await posters.project("empty", 1), null, "nothing made yet: a plain tile");
    assert.equal(await readFile(await posters.project("gray", 1), "utf8"), "poster of frame-eeeeee.png", "the newest look is flat: the one before it");
    assert.equal(await posters.project("dull", 1), null, "its only look has no edge: a plain tile");

    // Unmeasured moments: the middle one of the middle third (10 s of 20).
    const file = path.join(root, "walk-r5-draft-R3.mp4");
    await writeFile(file, "video");
    jobs.push({ id: "R3", projectId: "walk", rev: 5, status: "done", format: "mp4", path: file, duration: 20 });
    assert.equal(await readFile(await posters.project("walk", 5), "utf8"), "poster of walk-r5-draft-R3.mp4 at 10", "a new revision reads the render");
    assert.equal(await readFile(await posters.render("R3"), "utf8"), "poster of walk-r5-draft-R3.mp4 at 10");
    assert.equal(await posters.render("R9"), null);
    assert.equal(await posters.render("../R3"), null);
    // The render of the highest revision, wherever it is listed: a saved job of an earlier run, or
    // a render the project's own call log names (a project made in another data folder).
    const older = path.join(root, "trip-r2-final-R1.mp4");
    const draft = path.join(root, "trip-r8-draft-R6.mp4");
    const logged = path.join(root, "trip-r20-final-R4.mp4");
    for (const video of [older, draft, logged]) await writeFile(video, "video");
    await writeFile(path.join(agentDirectory, "render-jobs.json"), JSON.stringify({ jobs: [
      { id: "R1", projectId: "trip", rev: 12, status: "done", format: "mp4", duration: 6, files: [{ path: older }] },
      { id: "R6", projectId: "trip", rev: 8, status: "done", format: "mp4", duration: 6, files: [{ path: draft }] },
    ] }));
    assert.equal(await readFile(await posters.project("trip", 12), "utf8"), "poster of trip-r2-final-R1.mp4 at 3", "rev 12 beats the later-listed rev 8");
    await mkdir(path.join(agentDirectory, "projects"), { recursive: true });
    const call = { verb: "render", isError: false, summary: `R4 final done rev 20 1920×1080 30fps 15s · rendered s1: ${logged} (45 MB)` };
    await writeFile(path.join(agentDirectory, "projects", "trip.events.jsonl"), `${JSON.stringify({ verb: "look" })}\n${JSON.stringify(call)}\n`);
    assert.equal(await readFile(await posters.project("trip", 20), "utf8"), "poster of trip-r20-final-R4.mp4 at 7.5");
    assert.ok(runs.filter((args) => args.at(-1) !== "-").every((args) => args.includes("-vf") && args[args.indexOf("-vf") + 1].startsWith("scale=320:-2")), "320 px wide");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a poster frame is one of the middle third, not a black gap or a flash", () => {
  assert.deepEqual(middleTimes(15), [5.5, 6.5, 7.5, 8.5, 9.5]);
  assert.deepEqual(middleTimes(0), [0]);
  // A black gap, a red flash (bright color far from the rest), then three ordinary frames.
  const moments = [{ luma: 10, color: 2 }, { luma: 63, color: 120 }, { luma: 120, color: 40 }, { luma: 121, color: 41 }, { luma: 130, color: 45 }];
  assert.equal(pickRepresentative(moments), moments[2]);
  assert.equal(pickRepresentative([{ luma: 250 }, { luma: 12 }]).luma, 12, "all blank: still one picture");
  // A mid-gray card (luma 120) is not near-black or near-white, but flat: its pixels are 6 apart.
  const flatGray = { luma: 120, color: 2, range: 6 };
  assert.equal(pickRepresentative([flatGray, { luma: 150, color: 60, range: 180 }]).range, 180, "a flat frame is left out");
  assert.equal(pickRepresentative([]), null);
  assert.deepEqual(loggedRenders([
    JSON.stringify({ verb: "render", summary: "R2 draft done rev 11 960×540 30fps 15s · rendered s1: /a/b-r11-draft-R2.mp4 (19 MB)" }),
    JSON.stringify({ verb: "render", isError: true, summary: "R3 draft done rev 12 x: /a/c.mp4 (1" }),
    JSON.stringify({ verb: "render", summary: "R5 final queued rev 13" }),
  ].join("\n")), [{ id: "R2", rev: 11, duration: 15, path: "/a/b-r11-draft-R2.mp4", format: "mp4", status: "done" }]);
});

test("posters abort when caller disconnects and return 503 when queue depth cap is reached", async (t) => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-posters-cap-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const agentDirectory = path.join(root, "agent");
  const video = path.join(root, "clip.mp4");
  await writeFile(video, "video");
  let abortedCount = 0;
  let releaseFirst;
  const run = (_command, _args, signal) => new Promise((resolve, reject) => {
    signal?.addEventListener("abort", () => { abortedCount += 1; reject(Object.assign(new Error("aborted"), { name: "AbortError" })); }, { once: true });
    releaseFirst ??= () => resolve("");
  });
  const jobs = [
    { id: "R1", projectId: "p1", rev: 1, status: "done", format: "mp4", path: video, duration: 10 },
    { id: "R2", projectId: "p2", rev: 1, status: "done", format: "mp4", path: video, duration: 10 },
    { id: "R3", projectId: "p3", rev: 1, status: "done", format: "mp4", path: video, duration: 10 },
  ];
  const posters = createPosters({ directory: path.join(root, "cache"), agentDirectory, renderJobs: async () => jobs, run, maxQueue: 2 });
  const c1 = new AbortController();
  const c2 = new AbortController();
  const p1 = posters.render("R1", { signal: c1.signal });
  const p2 = posters.render("R2", { signal: c2.signal });
  // Wait a tick for render() to enter make()
  await new Promise((resolve) => setTimeout(resolve, 15));
  await assert.rejects(posters.render("R3"), { status: 503 });
  c1.abort();
  c2.abort();
  assert.equal(await p1, null);
  assert.equal(await p2, null);
  assert.ok(abortedCount >= 1, "FFmpeg spawn received abort signal when caller disconnected");
});
