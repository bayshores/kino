import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { createDocument } from "../engine/model.js";
import { openProjectWrites } from "./project-writes.mjs";

function makeRecorder() {
  const broadcasts = [];
  const dashboardEvents = [];
  const unavailable = [];
  const revokedSockets = [];
  const cancelledRenders = [];
  return {
    broadcasts,
    dashboardEvents,
    unavailable,
    revokedSockets,
    cancelledRenders,
    dashboard: {
      publish(event) { dashboardEvents.push(event); },
    },
    collaboration: {
      broadcast(projectId, message, options = {}) { broadcasts.push({ projectId, message, options }); },
      documentAuthor: (_projectId, actor) => (actor === "mcp" ? "An agent" : "Someone"),
      projectUnavailable(projectId, state) { unavailable.push({ projectId, state }); },
      revokeGrantSockets(projectId, grantId) { revokedSockets.push({ projectId, grantId }); },
    },
    cancelProjectRenders: async (projectId) => { cancelledRenders.push(projectId); },
  };
}

test("openProjectWrites runs create, saveAgentDocument with focus, media retention, duplicate, archive, and delete forever on a real folder", async (t) => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-project-writes-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const spy = makeRecorder();
  const writes = await openProjectWrites({
    dataRoot,
    dashboard: spy.dashboard,
    collaboration: spy.collaboration,
    cancelProjectRenders: spy.cancelProjectRenders,
  });

  // Seed a media upload record referenced by the project.
  const mediaId = "11111111-1111-4111-8111-111111111111.png";
  await writeFile(path.join(writes.mediaRoot, mediaId), Buffer.from("fake-png"));
  await writeFile(path.join(writes.mediaRoot, `${mediaId}.json`), JSON.stringify({
    id: mediaId, src: `/api/media/${mediaId}`, name: "pic.png", mime: "image/png", size: 8,
  }));

  const doc = createDocument({ id: "proj-writes", name: "Writes Demo" });
  doc.scenes[0].layers.push({
    id: "img-1", type: "image", name: "Pic", src: `/api/media/${mediaId}`,
    x: 0, y: 0, width: 100, height: 100,
  });
  const created = await writes.createProject(doc, { publishProjects: true });
  assert.equal(created.revision, 1);
  assert.deepEqual(spy.dashboardEvents, [{ type: "projects" }]);

  // Media-use tracking persisted the project id on the media record.
  const recordAfterCreate = JSON.parse(await readFile(path.join(writes.mediaRoot, `${mediaId}.json`), "utf8"));
  assert.ok(recordAfterCreate.usedInProjects?.includes("proj-writes"));

  // saveAgentDocument updates the store, computes edit focus, and passes focus directly to broadcast.
  const edited = structuredClone(created.document);
  edited.scenes[0].layers[0].x = 42;
  const saved = await writes.saveAgentDocument("proj-writes", created.document, edited, 1, { actor: "mcp" });
  assert.equal(saved.revision, 2);
  assert.equal(spy.broadcasts.length, 1);
  assert.equal(spy.broadcasts[0].projectId, "proj-writes");
  assert.equal(spy.broadcasts[0].message.type, "document");
  assert.equal(spy.broadcasts[0].message.revision, 2);
  assert.equal(spy.broadcasts[0].message.author, "An agent");
  assert.ok(spy.broadcasts[0].options.focus, "editFocus is computed and passed directly without a side map");

  // Duplicate preserves media retention for the copy too.
  const duplicate = await writes.duplicateProject("proj-writes", { name: "Copy", publishProjects: true });
  assert.notEqual(duplicate.document.id, "proj-writes");
  const recordAfterDup = JSON.parse(await readFile(path.join(writes.mediaRoot, `${mediaId}.json`), "utf8"));
  assert.ok(recordAfterDup.usedInProjects?.includes(duplicate.document.id));

  // Share creation + revoke disconnects sockets via collaboration.revokeGrantSockets.
  const { grant } = await writes.shares.create("proj-writes", { role: "view", label: "Reviewer" });
  await writes.revokeShare("proj-writes", grant.id);
  assert.deepEqual(spy.revokedSockets, [{ projectId: "proj-writes", grantId: grant.id }]);

  // Archive cancels renders and marks project unavailable as trashed.
  await writes.archiveProject("proj-writes");
  assert.deepEqual(spy.cancelledRenders, ["proj-writes"]);
  assert.deepEqual(spy.unavailable, [{ projectId: "proj-writes", state: "trashed" }]);

  // Permanent deletion revokes shares, deletes state, and keeps media still used by duplicate.
  await assert.rejects(() => writes.deleteProjectForever("proj-writes", false), /confirm: true/);
  const deleted = await writes.deleteProjectForever("proj-writes", true);
  assert.equal(deleted.id, "proj-writes");
  assert.equal(await writes.store.getProject("proj-writes"), null);
  assert.deepEqual(spy.unavailable.at(-1), { projectId: "proj-writes", state: "deleted" });
  const stillThere = JSON.parse(await readFile(path.join(writes.mediaRoot, `${mediaId}.json`), "utf8"));
  assert.equal(stillThere.id, mediaId);
});

test("openProjectWrites deleteFolder trashes contained projects and cancels their renders", async (t) => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-project-writes-folder-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const spy = makeRecorder();
  const writes = await openProjectWrites({
    dataRoot,
    dashboard: spy.dashboard,
    collaboration: spy.collaboration,
    cancelProjectRenders: spy.cancelProjectRenders,
  });

  const folder = await writes.store.createFolder("Client");
  await writes.createProject(createDocument({ id: "in-folder", name: "Clip" }), { folderId: folder.id });
  const result = await writes.deleteFolder(folder.id);
  assert.deepEqual(result.trashedProjectIds, ["in-folder"]);
  assert.deepEqual(spy.cancelledRenders, ["in-folder"]);
  assert.deepEqual(spy.unavailable, [{ projectId: "in-folder", state: "trashed" }]);
});

test("openProjectWrites handles saveProjectDocument 3-way merge, applyProjectOperations idempotency/rebase, rename/move/restore, and reentrant serialization", async (t) => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-project-writes-ops-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const spy = makeRecorder();
  const writes = await openProjectWrites({
    dataRoot,
    dashboard: spy.dashboard,
    collaboration: spy.collaboration,
    cancelProjectRenders: spy.cancelProjectRenders,
  });

  const doc = createDocument({ id: "proj-ops", name: "Initial" });
  const sceneId = doc.scenes[0].id;
  doc.scenes[0].layers.push(
    { id: "box-a", type: "rectangle", name: "Box A", x: 10, y: 10, width: 100, height: 100, fill: "#111111" },
    { id: "box-b", type: "rectangle", name: "Box B", x: 200, y: 10, width: 100, height: 100, fill: "#222222" },
  );
  const created = await writes.createProject(doc);

  // saveProjectDocument: rev 1 -> rev 2 moves box-a, then a stale PUT based on rev 1 moves box-b and 3-way merges both edits.
  const rev2Doc = structuredClone(created.document);
  rev2Doc.scenes[0].layers[0].x = 55;
  const rev2 = await writes.saveProjectDocument("proj-ops", {
    record: created, document: rev2Doc, revision: 1, actor: "alice",
  });
  assert.equal(rev2.revision, 2);
  assert.equal(spy.broadcasts.at(-1).message.revision, 2);

  const staleDoc = structuredClone(created.document);
  staleDoc.scenes[0].layers[1].x = 333;
  const merged = await writes.saveProjectDocument("proj-ops", {
    record: rev2, document: staleDoc, revision: 1, actor: "bob",
  });
  assert.equal(merged.revision, 3);
  assert.equal(merged.document.scenes[0].layers[0].x, 55, "3-way merge preserves rev 2 box-a edit");
  assert.equal(merged.document.scenes[0].layers[1].x, 333, "3-way merge applies concurrent box-b edit");
  assert.equal(spy.broadcasts.at(-1).message.revision, 3);

  // applyProjectOperations: applies op, replays idempotently on same requestId, and rebases stale revision.
  const opInput = {
    revision: 3,
    requestId: "req-1",
    actor: "mcp",
    operations: [{ type: "update_layers", sceneId, layerIds: ["box-a"], properties: { y: 77 } }],
  };
  const applied = await writes.applyProjectOperations("proj-ops", { record: merged, input: opInput });
  assert.equal(applied.revision, 4);
  assert.equal(applied.document.scenes[0].layers[0].y, 77);
  assert.equal(spy.broadcasts.at(-1).message.author, "An agent");

  const broadcastsBeforeReplay = spy.broadcasts.length;
  const replayed = await writes.applyProjectOperations("proj-ops", { record: applied, input: opInput });
  assert.equal(replayed.revision, 4, "idempotent replay returns the original result without bumping revision");
  assert.equal(spy.broadcasts.length, broadcastsBeforeReplay);

  const rebased = await writes.applyProjectOperations("proj-ops", {
    record: applied,
    input: {
      revision: 3,
      actor: "mcp",
      operations: [{ type: "update_layers", sceneId, layerIds: ["box-b"], properties: { y: 88 } }],
    },
  });
  assert.equal(rebased.revision, 5);
  assert.equal(rebased.rebased, true);
  assert.equal(rebased.document.scenes[0].layers[1].y, 88);

  // renameProject, moveProject, archiveProject, and restoreProject.
  const folder = await writes.store.createFolder("Active");
  const moved = await writes.moveProject("proj-ops", folder.id);
  assert.equal(moved.folderId, folder.id);

  // Nested reentrant locking: calling renameProject inside runLocked must not deadlock.
  const renamed = await writes.runLocked(() => writes.renameProject("proj-ops", "Renamed"));
  assert.equal(renamed.document.name, "Renamed");
  assert.equal(spy.broadcasts.at(-1).message.actor, "workspace");

  await writes.archiveProject("proj-ops");
  assert.ok((await writes.store.getProject("proj-ops")).trashedAt);
  const restored = await writes.restoreProject("proj-ops");
  assert.equal(restored.trashedAt ?? null, null);

  // Concurrent runLocked calls from separate async trees still serialize strictly without overlap.
  const events = [];
  await Promise.all([
    writes.runLocked(async () => {
      events.push("a:start");
      await new Promise((resolve) => setTimeout(resolve, 25));
      await writes.runLocked(async () => { events.push("a:nested"); });
      events.push("a:end");
    }),
    writes.runLocked(async () => {
      events.push("b:start");
      events.push("b:end");
    }),
  ]);
  assert.deepEqual(events, ["a:start", "a:nested", "a:end", "b:start", "b:end"]);
});
