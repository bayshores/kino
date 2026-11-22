// Posters (posters.mjs): a project card's poster comes from what kino made (its newest finished
// render, else its newest look frame), is made once a revision, and a render's poster is one frame
// of its file. FFmpeg is a stub here that writes the picture it was asked for.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createPosters } from "./posters.mjs";

test("a project's poster is its newest render's frame, else its newest look frame, made once a revision; a render's poster is one frame of its file", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "kino-posters-"));
  try {
    const agentDirectory = path.join(root, "agent");
    const looks = path.join(agentDirectory, "out", "walk");
    await mkdir(looks, { recursive: true });
    await writeFile(path.join(looks, "frame-aaaaaa.png"), "old look");
    await writeFile(path.join(looks, "frame-bbbbbb.png"), "new look");
    await writeFile(path.join(looks, "sheet-cccccc.png"), "a sheet is not a poster");
    await utimes(path.join(looks, "frame-aaaaaa.png"), new Date(1000), new Date(1000));
    const runs = [];
    const run = async (_command, args) => {
      runs.push(args);
      const input = args[args.indexOf("-i") + 1];
      await writeFile(args.at(-1), `poster of ${path.basename(input)}${args.includes("-ss") ? ` at ${args[args.indexOf("-ss") + 1]}` : ""}`);
    };
    const jobs = [];
    const posters = createPosters({ directory: path.join(root, "cache", "posters"), agentDirectory, renderJobs: async () => jobs, run });

    const first = await posters.project("walk", 4);
    assert.equal(await readFile(first, "utf8"), "poster of frame-bbbbbb.png");
    assert.equal(await posters.project("walk", 4), first);
    assert.equal(runs.length, 1, "made once for its revision");
    assert.equal(await posters.project("empty", 1), null, "nothing made yet: a plain tile");

    const file = path.join(root, "walk-r5-draft-R3.mp4");
    await writeFile(file, "video");
    jobs.push({ id: "R3", projectId: "walk", status: "done", format: "mp4", path: file, duration: 20 });
    assert.equal(await readFile(await posters.project("walk", 5), "utf8"), "poster of walk-r5-draft-R3.mp4 at 2", "a new revision reads the render");
    assert.equal(await readFile(await posters.render("R3"), "utf8"), "poster of walk-r5-draft-R3.mp4 at 2");
    assert.equal(await posters.render("R9"), null);
    assert.equal(await posters.render("../R3"), null);
    // A render of an earlier run is read from the saved jobs (the service lists them only after a render call).
    const older = path.join(root, "trip-r2-final-R1.mp4");
    await writeFile(older, "video");
    await writeFile(path.join(agentDirectory, "render-jobs.json"), JSON.stringify({ jobs: [{ id: "R1", projectId: "trip", status: "done", format: "mp4", duration: 5, files: [{ path: older }] }] }));
    assert.equal(await readFile(await posters.project("trip", 2), "utf8"), "poster of trip-r2-final-R1.mp4 at 1");
    assert.ok(runs.every((args) => args.includes("scale=320:-2")), "320 px wide");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
