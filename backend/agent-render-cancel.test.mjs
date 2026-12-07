// render cancel against the moment a render ends. finishRender copies each finished file out of
// the export batch folder, and cancel removes that folder, so the two must never overlap: either
// the render is already over (cancel answers "Nothing to cancel" and the files are saved) or
// cancel wins before any copy starts. A cancel that slipped in between used to delete the folder
// during the copy and leave the job "failed". The fake export batches below make that moment
// happen every time, without rendering anything.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { rmSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createDocument, createScene } from "../engine/model.js";
import { createAgentService } from "./agent/service.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { progressForStage } from "./export-batches.mjs";
import { loadBundledFonts } from "./fonts.mjs";
import { renderReports } from "./render-watch.mjs";
import { openStore } from "./store.mjs";

const ENDED = ["completed", "failed", "canceled"];

// A stand-in for export-batches.mjs. The test says when each scene finishes (complete). As in
// the real one, a batch keeps running a little after its last scene finishes, cancel stops the
// run and waits for it to end, and remove deletes the batch folder. Here remove deletes the
// folder at once, the worst moment for a copy that has already started.
function fakeExportBatches(directory) {
  const batches = new Map();
  function stop(batch) {
    for (const job of batch.jobs) if (!ENDED.includes(job.status)) Object.assign(job, { status: "canceled", stage: "canceled" });
    batch.end();
    return batch.running;
  }
  return {
    async create({ sceneIds }) {
      let end;
      const running = new Promise((resolve) => { end = resolve; });
      const batch = { id: randomUUID(), directory: path.join(directory, randomUUID()), running, end,
        jobs: sceneIds.map((sceneId) => ({ id: randomUUID(), sceneId, status: "inProgress", stage: "render", progress: 0.5,
          width: 64, height: 36, fps: 15, duration: 1 })) };
      await mkdir(batch.directory, { recursive: true });
      batches.set(batch.id, batch);
      return batch;
    },
    // The batch the service is rendering with (one at a time in these tests).
    only: () => [...batches.values()].at(-1),
    all: () => [...batches.values()],
    size: () => batches.size,
    async complete(batch, index) {
      const job = batch.jobs[index];
      job.file = path.join(batch.directory, `${job.id}.mp4`);
      await writeFile(job.file, `synthesized video ${index + 1}`);
      Object.assign(job, { status: "completed", stage: "complete", progress: 1, size: 20 });
    },
    get(id) {
      const batch = batches.get(id);
      if (!batch) throw new Error("This export queue expired or was closed.");
      return batch;
    },
    snapshot: (batch) => ({ jobs: batch.jobs.map(({ file, ...job }) => ({ ...job })) }),
    file(batch, jobId) {
      const job = batch.jobs.find((entry) => entry.id === jobId);
      return { path: job.file, extension: "mp4", renderedFrames: 15 };
    },
    async action(batch, input) {
      if (input.type === "cancel") await stop(batch);
    },
    async remove(id) {
      const batch = batches.get(id);
      if (!batch) return;
      batches.delete(id);
      rmSync(batch.directory, { recursive: true, force: true });
      await stop(batch);
    },
  };
}

async function setup(t, sceneCount, extra = {}) {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-render-cancel-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const store = await openStore(dataRoot);
  const scenes = Array.from({ length: sceneCount }, (_, index) => createScene({ id: `scene-${index + 1}`, name: `Scene ${index + 1}`, duration: 1 }));
  await store.createProject(createDocument({ id: "cancel-race", name: "Cancel race", scenes }));
  const exportBatches = fakeExportBatches(path.join(dataRoot, "batches"));
  const agentDirectory = path.join(dataRoot, "agent");
  const fonts = await loadBundledFonts();
  const service = createAgentService({
    store, agentState: createAgentStateStore(dataRoot), agentDirectory, mediaRoot: path.join(dataRoot, "media"),
    exportBatches, fontCatalog: { async loadInto() {} }, loadFonts: async () => fonts,
    archiveProject: async (id) => store.trashProject(id), ...extra,
  });
  const renders = path.join(agentDirectory, "renders", "cancel-race");
  return { service, store, exportBatches, renders };
}

test("a cancel after every scene finished, before the files are saved, saves them and says nothing was canceled", async (t) => {
  const { service, exportBatches, renders } = await setup(t, 1);
  const started = await service.call("render", { project: "cancel-race", action: "start" });
  assert.equal(started.isError, undefined, started.text);
  const job = started.data.job;

  // The scene's file is ready, but the batch has not stopped running, so nothing saved it yet.
  const batch = exportBatches.only();
  await exportBatches.complete(batch, 0);

  const canceled = await service.call("render", { action: "cancel", job });
  assert.equal(canceled.isError, undefined, canceled.text);
  assert.equal(canceled.data.status, "done", canceled.text);
  assert.match(canceled.text, new RegExp(`^Nothing to cancel: ${job} draft done `));
  assert.equal(await readFile(canceled.data.path, "utf8"), "synthesized video 1");
  assert.equal(path.dirname(canceled.data.path), renders);

  const status = await service.call("render", { action: "status", job });
  assert.equal(status.isError, undefined, status.text);
  assert.equal(status.data.status, "done", status.text);
  assert.equal(status.data.path, canceled.data.path);
});

test("a cancel while a scene still renders wins before any finished scene is copied", async (t) => {
  const { service, exportBatches, renders } = await setup(t, 2);
  const started = await service.call("render", { project: "cancel-race", action: "start", scene: "all" });
  assert.equal(started.isError, undefined, started.text);
  const job = started.data.job;

  // Scene 1 is finished; scene 2 is still rendering when the cancel arrives. Stopping the batch
  // ends the run, which is when the service would otherwise start saving scene 1.
  const batch = exportBatches.only();
  await exportBatches.complete(batch, 0);

  const canceled = await service.call("render", { action: "cancel", job });
  assert.equal(canceled.isError, undefined, canceled.text);
  assert.deepEqual(canceled.data, { job, status: "canceled" });

  // status waits for any save still going; none started, so the job stays canceled.
  const status = await service.call("render", { action: "status", job });
  assert.equal(status.isError, undefined, status.text);
  assert.equal(status.data.status, "canceled", status.text);
  assert.equal(status.data.error, undefined, status.text);
  assert.deepEqual(await readdir(renders).catch(() => []), [], "no half-saved files");

  // A second cancel changes nothing and says so.
  const again = await service.call("render", { action: "cancel", job });
  assert.equal(again.data.status, "canceled", again.text);
  assert.match(again.text, new RegExp(`^Nothing to cancel: ${job} draft canceled `));
});

test("draft renders over the size limit lose the oldest first with their side files; finals and each project's newest draft stay", async (t) => {
  const { service, exportBatches, renders } = await setup(t, 1, { renderDraftLimit: 1000 });
  const other = path.join(path.dirname(renders), "other");
  await mkdir(renders, { recursive: true }); await mkdir(other, { recursive: true });
  // [folder, file, bytes, hours old]: three drafts and a final already on disk, with set ages.
  const fakes = [[renders, "cancel-race-r1-draft-R90.mp4", 400, 5], [renders, "cancel-race-r1-draft-R90.srt", 10, 5], [renders, "cancel-race-r1-draft-R90.vtt", 10, 5],
    [renders, "cancel-race-r2-draft-R91.mp4", 400, 3], [renders, "cancel-race-r1-final-R92.mp4", 5000, 9], [renders, "cancel-race-r1-final-R92.credits.json", 10, 9],
    [other, "other-r1-draft-R93.mp4", 400, 8]];
  for (const [folder, name, bytes, hours] of fakes) {
    const file = path.join(folder, name);
    await writeFile(file, Buffer.alloc(bytes));
    const when = new Date(Date.now() - hours * 3600_000);
    await utimes(file, when, when);
  }
  const started = await service.call("render", { project: "cancel-race", action: "start" });
  const batch = exportBatches.only();
  await exportBatches.complete(batch, 0);
  batch.end();
  const waited = await service.call("render", { action: "wait", job: started.data.job, timeout_s: 5 });
  assert.equal(waited.data.status, "done", waited.text);
  // Drafts are 400 + 410 + 400 + the new file (19): over 1000. R90 (oldest, with .srt and .vtt) goes; that is enough.
  const left = await readdir(renders);
  assert.ok(!left.some((name) => name.includes("R90")), "the oldest draft and its side files are gone");
  for (const name of ["cancel-race-r2-draft-R91.mp4", "cancel-race-r1-final-R92.mp4", "cancel-race-r1-final-R92.credits.json", path.basename(waited.data.path)])
    assert.ok(left.includes(name), `${name} stays`);
  assert.deepEqual(await readdir(other), ["other-r1-draft-R93.mp4"], "another project's only draft stays");
  assert.match(waited.text, /pruned 1 old draft \(1 KB\)/);
});

test("concurrent identical render starts deduplicate to one job and one batch with zero orphans", async (t) => {
  const { service, exportBatches } = await setup(t, 1);
  const [first, second] = await Promise.all([
    service.call("render", { project: "cancel-race", action: "start" }),
    service.call("render", { project: "cancel-race", action: "start" }),
  ]);
  assert.equal(first.isError, undefined, first.text);
  assert.equal(second.isError, undefined, second.text);
  assert.equal(first.data.job, second.data.job, "both calls share the same render job id");
  assert.equal([first, second].filter((entry) => entry.data.alreadyRunning === true).length, 1, "one call starts and the concurrent duplicate reports alreadyRunning");
  assert.equal(exportBatches.size(), 1, "only one export batch was created");

  const canceled = await service.call("render", { action: "cancel", job: first.data.job });
  assert.equal(canceled.data.status, "canceled");
  assert.equal(exportBatches.size(), 0, "canceling leaves zero orphan batches");
});

test("concurrent distinct render starts get distinct IDs with zero overwrites and cancel cleanly", async (t) => {
  const { service, exportBatches } = await setup(t, 2);
  const [first, second] = await Promise.all([
    service.call("render", { project: "cancel-race", action: "start", format: "mp4" }),
    service.call("render", { project: "cancel-race", action: "start", format: "gif" }),
  ]);
  assert.equal(first.isError, undefined, first.text);
  assert.equal(second.isError, undefined, second.text);
  assert.notEqual(first.data.job, second.data.job, "distinct starts get distinct R-ids");
  assert.equal(exportBatches.size(), 2, "two distinct batches exist");

  const jobs = await service.renderJobs();
  assert.equal(jobs.length, 2);
  assert.equal(jobs[0].stage, "render");
  assert.equal(jobs[0].queuePosition, null);

  await service.call("render", { action: "cancel", job: first.data.job });
  await service.call("render", { action: "cancel", job: second.data.job });
  assert.equal(exportBatches.size(), 0, "all batches stopped and removed");
});

test("archiving a project cancels its active renders and removes its batches", async (t) => {
  const { service, exportBatches } = await setup(t, 1);
  const started = await service.call("render", { project: "cancel-race", action: "start" });
  assert.equal(exportBatches.size(), 1);
  const archived = await service.call("project", { action: "archive", id: "cancel-race" }, { by: "you", reviewed: true });
  assert.equal(archived.isError, undefined, archived.text);
  assert.equal(exportBatches.size(), 0, "archiving canceled and removed the active batch");
  const status = await service.call("render", { action: "status", job: started.data.job });
  assert.equal(status.data.status, "canceled");
});

test("finishRender marks the job failed and removes its batch when copying fails", async (t) => {
  const { service, exportBatches } = await setup(t, 1);
  const started = await service.call("render", { project: "cancel-race", action: "start" });
  const batch = exportBatches.only();
  await exportBatches.complete(batch, 0);
  // Remove the finished file before finishRender runs so copyFile throws ENOENT.
  await rm(batch.jobs[0].file, { force: true });
  batch.end();
  const jobs = await service.renderJobs();
  const job = jobs.find((entry) => entry.id === started.data.job);
  assert.equal(job.status, "failed");
  assert.match(job.error, /Could not save the rendered files/);
  assert.equal(exportBatches.size(), 0, "failed finishRender still removes its batch");
});

test("renderReports detects stage and queuePosition changes and export-batches keeps progress at 1 during encode and verify", async (t) => {
  const states = new Map();
  const first = renderReports(states, [{ id: "R1", status: "queued", stage: "queue", queuePosition: 2, progress: null, path: null }]);
  assert.equal(first.reports.length, 1);
  assert.equal(first.reports[0].keep, true);
  const moved = renderReports(states, [{ id: "R1", status: "queued", stage: "queue", queuePosition: 1, progress: null, path: null }]);
  assert.equal(moved.reports.length, 1, "queuePosition change emits a report");
  assert.equal(moved.reports[0].keep, true);
  const encoding = renderReports(states, [{ id: "R1", status: "inProgress", stage: "encode", queuePosition: null, progress: 1, path: null }]);
  assert.equal(encoding.reports.length, 1, "stage change to encode emits a report");
  const verifying = renderReports(states, [{ id: "R1", status: "inProgress", stage: "verify", queuePosition: null, progress: 1, path: null }]);
  assert.equal(verifying.reports.length, 1, "stage change to verify emits a report");

  // Verify export-batches keeps progress at 1 when transitioning from render to encode, verify, and saving.
  assert.equal(progressForStage({ stage: "queue" }), null);
  assert.equal(progressForStage({ stage: "prepare" }), null);
  assert.equal(progressForStage({ stage: "render", completed: 5, total: 10 }), 0.5);
  assert.equal(progressForStage({ stage: "render", completed: 10, total: 10 }), 1);
  assert.equal(progressForStage({ stage: "encode", completed: 0, total: 1 }), 1);
  assert.equal(progressForStage({ stage: "verify", completed: 0, total: 1 }), 1);
  assert.equal(progressForStage({ stage: "saving", completed: 0, total: 1 }), 1);
});
