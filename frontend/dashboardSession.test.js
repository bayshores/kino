// Fast Node unit tests for the plain-JS dashboard session module via its in-memory adapter.
// Covers load-ticket race rejection, followed-load drops, buffered event ordering, sequence
// tracking, resync/reconnect status, desktop service status, behind-revision retries, busy
// guards (double-send protection), pointing-request coalescing, and stable agent labeling.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createDashboardSession, createMemorySessionAdapter } from "./dashboard/dashboardSession.js";

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i += 1) await Promise.resolve();
}

function makeSnapshot({
  projectId = "p1",
  name = "Intro",
  seq = 10,
  boot = "boot-1",
  revision = 1,
  agents = [],
  hold = { on: false, note: "" },
  projects = [{ id: "p1", name: "Intro" }, { id: "p2", name: "Outro" }],
} = {}) {
  return {
    seq,
    boot,
    projectId,
    current: projectId,
    projects,
    agents,
    approvals: [],
    renders: [],
    hold,
    settings: { exports: { fps: 30, aspect: "16:9", resolution: "1080p" } },
    record: {
      revision,
      document: {
        id: projectId,
        name,
        fps: 30,
        scenes: [{ id: "s1", name: "Scene 1", width: 1920, height: 1080, duration: 5, layers: [] }],
      },
    },
    agent: { turns: [], calls: [], notes: [], marks: [], stops: { rounds: [] }, codes: {} },
    live: { latest: {}, spans: [] },
  };
}

test("late load tickets are dropped so an older slow snapshot cannot overwrite a newer project", async () => {
  const slowP1 = deferred();
  const fastP2 = deferred();
  const failingStale = deferred();
  let snapshotCalls = 0;

  const mem = createMemorySessionAdapter({
    handlers: {
      snapshot: (projectId) => {
        snapshotCalls += 1;
        if (snapshotCalls === 1) return makeSnapshot({ projectId: "p0", name: "Boot", seq: 1 });
        if (projectId === "p1") return slowP1.promise;
        if (projectId === "p2") return fastP2.promise;
        if (projectId === "p-fail") return failingStale.promise;
        return makeSnapshot({ projectId, name: projectId, seq: 50 });
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();
  assert.equal(session.getState().data.projectId, "p0");

  // Fire p1 (slow), then supersede with p2 (fast).
  const p1Load = session.load("p1");
  const p2Load = session.load("p2");

  fastP2.resolve(makeSnapshot({ projectId: "p2", name: "Outro", seq: 25, boot: "boot-2" }));
  await p2Load;
  assert.equal(session.getState().data.projectId, "p2");
  assert.deepEqual(mem.position(), { seq: 25, boot: "boot-2" });

  // Late resolution of p1 must NOT overwrite p2 or regress position.
  slowP1.resolve(makeSnapshot({ projectId: "p1", name: "Intro", seq: 12, boot: "boot-1" }));
  const dropped = await p1Load;
  assert.equal(dropped, null);
  assert.equal(session.getState().data.projectId, "p2");
  assert.deepEqual(mem.position(), { seq: 25, boot: "boot-2" });

  // Late rejection of a superseded load must NOT set an error banner over the newer load.
  const staleErrLoad = session.load("p-fail");
  const p3Load = session.load("p3");
  await p3Load;
  failingStale.reject(new Error("stale network timeout"));
  await staleErrLoad;
  assert.equal(session.getState().data.projectId, "p3");
  assert.equal(session.getState().error, "");

  session.stop();
  assert.equal(mem.streamClosed, true);
});

test("followed.project tracks active followed loads and followed.drop cancels an in-flight load", async () => {
  const followedSnap = deferred();
  let first = true;
  const mem = createMemorySessionAdapter({
    handlers: {
      snapshot: (projectId) => {
        if (first) { first = false; return makeSnapshot({ projectId: "p1", seq: 5 }); }
        return followedSnap.promise;
      },
    },
  });
  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  const pendingLoad = session.load("p2", true);
  assert.equal(session.followed.project(), "p2");

  // Dropping the followed load prevents it from landing when the response arrives.
  session.followed.drop();
  assert.equal(session.followed.project(), null);
  followedSnap.resolve(makeSnapshot({ projectId: "p2", name: "Outro", seq: 9 }));
  await pendingLoad;
  assert.equal(session.getState().data.projectId, "p1");

  session.stop();
});

test("stream events arriving during snapshot load are buffered and applied in sequence order", async () => {
  const reloadSnap = deferred();
  let calls = 0;
  const mem = createMemorySessionAdapter({
    handlers: {
      snapshot: () => {
        calls += 1;
        if (calls === 1) return makeSnapshot({ projectId: "p1", seq: 10, hold: { on: false, note: "" } });
        return reloadSnap.promise;
      },
    },
  });
  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  // Start a snapshot reload (seq 20), and emit events both before and after seq 20 while in flight.
  const reloadPromise = session.load("p1");
  mem.emitEvent({ seq: 15, type: "hold", hold: { on: true, note: "stale before snapshot" } });
  mem.emitEvent({ seq: 21, type: "hold", hold: { on: true, note: "first after snapshot" } });
  mem.emitEvent({ seq: 22, type: "hold", hold: { on: false, note: "released after snapshot" } });

  reloadSnap.resolve(makeSnapshot({ projectId: "p1", seq: 20, hold: { on: false, note: "at snapshot" } }));
  await reloadPromise;

  // Seq 15 was already superseded by seq 20; seq 21 then seq 22 applied in strict order.
  assert.deepEqual(session.getState().data.hold, { on: false, note: "released after snapshot" });
  assert.equal(session.getState().data.seq, 22);

  // Subsequent live event advances position.seq monotonically.
  mem.emitEvent({ seq: 23, type: "hold", hold: { on: true, note: "live hold" } });
  assert.deepEqual(session.getState().data.hold, { on: true, note: "live hold" });
  assert.equal(mem.position().seq, 23);

  session.stop();
});

test("readiness, lifecycle debounce, resync, reconnect settling, and desktop service status", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let snapCount = 0;
  const asked = [];
  const mem = createMemorySessionAdapter({
    handlers: {
      snapshot: (projectId) => {
        snapCount += 1;
        asked.push(projectId ?? null);
        return makeSnapshot({ projectId: projectId ?? "p1", seq: snapCount * 10 });
      },
    },
  });
  const session = createDashboardSession({
    adapter: mem.adapter,
    reloadDebounceMs: 300,
    statusSettleMs: 8000,
  });
  await session.start();
  assert.equal(snapCount, 1);

  // readiness event refreshes agent apps immediately.
  mem.emitEvent({ seq: 11, type: "readiness" });
  assert.equal(mem.readinessCalls, 1);

  // Multiple projects/lifecycle events coalesce into one debounced reload.
  mem.emitEvent({ seq: 12, type: "projects" });
  mem.emitEvent({ seq: 13, type: "lifecycle" });
  t.mock.timers.tick(299);
  assert.equal(snapCount, 1);
  t.mock.timers.tick(1);
  await Promise.resolve();
  assert.equal(snapCount, 2);

  // Reconnect + replay message settles back to "live" after 8 s.
  mem.emitStatus({ state: "reconnecting" });
  assert.equal(session.getState().connection.state, "reconnecting");
  mem.emitStatus({ state: "live", replayed: 4 });
  assert.equal(session.getState().connection.text, "reconnected, replayed 4 events");
  t.mock.timers.tick(8000);
  assert.equal(session.getState().connection.text, "live");

  // Resync clears buffer and re-reads snapshot.
  mem.emitStatus({ state: "reconnecting" });
  mem.emitResync();
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(snapCount, 3);
  assert.equal(session.getState().connection.text, "reconnected, re-read everything");

  // A reload that fires while the person switches project reads the project they switch to.
  const switching = session.load("p2");
  mem.emitEvent({ seq: 40, type: "projects" });
  t.mock.timers.tick(300);
  await switching;
  await flushMicrotasks();
  assert.deepEqual(asked.slice(-2), ["p2", "p2"]);
  assert.equal(session.getState().data.projectId, "p2");

  // Desktop service failure stays shown even when the stream reports reconnecting.
  mem.emitServiceStatus("failed");
  assert.equal(session.getState().connection.state, "failed");
  mem.emitStatus({ state: "reconnecting" });
  assert.equal(session.getState().connection.state, "failed");
  mem.emitServiceStatus("ready");
  assert.equal(session.getState().connection.state, "reconnecting");

  session.stop();
});

test("behind-revision fetch retries transient errors and aborts cleanly on stop", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let attempts = 0;
  const mem = createMemorySessionAdapter({
    snapshots: { __default__: makeSnapshot({ projectId: "p1", seq: 10, revision: 1 }) },
    handlers: {
      projectRecord: () => {
        attempts += 1;
        if (attempts < 2) return Promise.reject(new Error("transient 503"));
        return Promise.resolve({
          revision: 3,
          document: {
            id: "p1",
            name: "Updated Title",
            fps: 30,
            scenes: [{ id: "s1", name: "Scene 1", width: 1920, height: 1080, duration: 5, layers: [] }],
          },
        });
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter, retryDelaysMs: [50, 100] });
  await session.start();

  // Trigger a document event ahead of our local revision so state.behind becomes true.
  mem.emitEvent({ seq: 11, type: "document", projectId: "p1", rev: 3 });
  assert.equal(session.getState().data.behind, true);
  assert.equal(attempts, 1);

  // Flush microtasks for async rejection, then advance retry timer.
  await flushMicrotasks();
  t.mock.timers.tick(50);
  await flushMicrotasks();

  assert.equal(attempts, 2);
  assert.equal(session.getState().data.behind, false);
  assert.equal(session.getState().data.record.revision, 3);
  assert.equal(session.getState().data.record.document.name, "Updated Title");

  // Stopping while a retry is in flight aborts its AbortSignal cleanly.
  let seenSignal = null;
  const stall = deferred();
  const mem2 = createMemorySessionAdapter({
    snapshots: { __default__: makeSnapshot({ projectId: "p1", seq: 10, revision: 1 }) },
    handlers: {
      projectRecord: (_id, opts) => { seenSignal = opts?.signal; return stall.promise; },
    },
  });
  const s2 = createDashboardSession({ adapter: mem2.adapter });
  await s2.start();
  mem2.emitEvent({ seq: 11, type: "document", projectId: "p1", rev: 2 });
  assert.equal(seenSignal?.aborted, false);
  s2.stop();
  assert.equal(seenSignal?.aborted, true);

  session.stop();
});

test("busy guards prevent concurrent double-sends and release cleanly after success or error", async () => {
  const renderGate = deferred();
  const shareGate = deferred();
  const holdGate = deferred();
  let renderCalls = 0;
  let shareCalls = 0;
  let holdCalls = 0;

  const mem = createMemorySessionAdapter({
    snapshots: { __default__: makeSnapshot({ projectId: "p1" }) },
    handlers: {
      act: (tool) => {
        if (tool === "render") { renderCalls += 1; return renderGate.promise; }
        if (tool === "project") { shareCalls += 1; return shareGate.promise; }
        return { isError: false, text: "ok", data: {} };
      },
      setHold: () => {
        holdCalls += 1;
        return holdGate.promise;
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  // Concurrent renders: second call is skipped synchronously while busy.render is true.
  const r1 = session.actions.startRender({ projectId: "p1", sceneId: "s1", quality: "final" });
  assert.equal(session.getState().busy.render, true);
  const r2 = session.actions.startRender({ projectId: "p1", sceneId: "s1", quality: "final" });
  assert.deepEqual(await r2, { skipped: true, value: undefined });
  assert.equal(renderCalls, 1);

  renderGate.resolve({ isError: false, text: "R1 queued", data: {} });
  const r1Result = await r1;
  assert.equal(r1Result.skipped, false);
  assert.equal(r1Result.value.text, "R1 queued");
  assert.equal(session.getState().busy.render, false);

  // Concurrent share creation while another key (hold) runs independently.
  const s1 = session.actions.createShareLink("p1", "view", "review");
  const h1 = session.actions.setHold(true, "pause");
  assert.equal(session.getState().busy.share, true);
  assert.equal(session.getState().busy.hold, true);
  assert.equal((await session.actions.createShareLink("p1", "view", "dup")).skipped, true);
  assert.equal(shareCalls, 1);
  assert.equal(holdCalls, 1);

  // Rejection still clears the busy flag so subsequent retries work.
  shareGate.reject(new Error("network down"));
  await assert.rejects(s1, /network down/);
  assert.equal(session.getState().busy.share, false);

  holdGate.resolve({ hold: { on: true, note: "pause" } });
  await h1;
  assert.equal(session.getState().busy.hold, false);

  session.stop();
});

test("setHold skips duplicate same-state requests but queues an opposite toggle behind in-flight hold", async () => {
  const firstHold = deferred();
  const secondHold = deferred();
  const calls = [];
  const mem = createMemorySessionAdapter({
    snapshots: { __default__: makeSnapshot({ projectId: "p1" }) },
    handlers: {
      setHold: (on, note) => {
        calls.push({ on, note });
        return calls.length === 1 ? firstHold.promise : secondHold.promise;
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  const holdOn = session.actions.setHold(true, "pause");
  // Duplicate hold-on while in flight is skipped.
  assert.deepEqual(await session.actions.setHold(true, "pause"), { skipped: true, value: undefined });
  // Opposite hold-off queues behind the in-flight hold-on instead of being dropped.
  const holdOff = session.actions.setHold(false, "");
  assert.equal(calls.length, 1);

  firstHold.resolve({ hold: { on: true, note: "pause" } });
  assert.deepEqual(await holdOn, { skipped: false, value: { hold: { on: true, note: "pause" } } });
  await flushMicrotasks();
  assert.deepEqual(calls, [{ on: true, note: "pause" }, { on: false, note: "" }]);

  secondHold.resolve({ hold: { on: false, note: "" } });
  assert.deepEqual(await holdOff, { skipped: false, value: { hold: { on: false, note: "" } } });
  assert.equal(session.getState().busy.hold, false);

  session.stop();
});

test("pointing queue coalesces rapid updates to first in-flight and latest trailing value", async () => {
  const firstPoint = deferred();
  const sent = [];
  const mem = createMemorySessionAdapter({
    snapshots: { __default__: makeSnapshot({ projectId: "p1" }) },
    handlers: {
      point: (project, sceneId, layerIds, range) => {
        sent.push({ project, sceneId, layerIds, range });
        if (sent.length === 1) return firstPoint.promise;
        return Promise.resolve({ ok: true });
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  const p1 = session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L1"], range: [0, 1] });
  assert.equal(session.isPointingBusy(), true);
  session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L1"], range: [0, 2] });
  session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L1"], range: [0, 3] });
  session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L2"], range: [1, 4] });

  assert.equal(sent.length, 1);
  firstPoint.resolve({ ok: true });
  await p1;

  assert.equal(session.isPointingBusy(), false);
  assert.deepEqual(sent, [
    { project: "p1", sceneId: "s1", layerIds: ["L1"], range: [0, 1] },
    { project: "p1", sceneId: "s1", layerIds: ["L2"], range: [1, 4] },
  ]);

  session.stop();
});

test("agent labels stay stable within a project and reset cleanly on project switch", async () => {
  const mem = createMemorySessionAdapter({
    snapshots: {
      __default__: makeSnapshot({
        projectId: "p1",
        agents: [
          { id: "a-alpha", name: "alpha", lastAt: "2026-12-10T01:00:00Z" },
          { id: "a-beta", name: "beta", lastAt: "2026-12-10T01:01:00Z" },
        ],
      }),
      p2: makeSnapshot({
        projectId: "p2",
        agents: [{ id: "a-beta", name: "beta", lastAt: "2026-12-10T01:02:00Z" }],
      }),
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();
  assert.equal(session.getState().data.agentLabels.get("a-alpha"), "Agent 1");
  assert.equal(session.getState().data.agentLabels.get("a-beta"), "Agent 2");

  // Switching to p2 resets label numbering for the new project.
  await session.load("p2");
  assert.equal(session.getState().data.agentLabels.get("a-beta"), "Agent");

  session.stop();
});

test("start -> stop -> start while first startSession or snapshot is pending opens only one stream", async () => {
  // Phase 1: stop + restart while startSession() is still pending.
  const firstStart = deferred();
  const secondStart = deferred();
  const run2Snap = deferred();
  let startCount = 0;
  let streamOpens = 0;

  const mem = createMemorySessionAdapter({
    handlers: {
      startSession: () => {
        startCount += 1;
        return startCount === 1 ? firstStart.promise : secondStart.promise;
      },
      snapshot: () => run2Snap.promise,
    },
  });
  const baseOpenStream = mem.adapter.openStream;
  mem.adapter.openStream = (h) => {
    streamOpens += 1;
    return baseOpenStream(h);
  };

  const session = createDashboardSession({ adapter: mem.adapter });
  const run1 = session.start();
  session.stop();
  const run2 = session.start();

  secondStart.resolve({ ok: true });
  await flushMicrotasks();
  run2Snap.resolve(makeSnapshot({ projectId: "p2", name: "Run 2", seq: 20 }));
  await run2;
  assert.equal(streamOpens, 1);
  assert.equal(session.getState().data.projectId, "p2");

  // Resolving stale run1's startSession must bail without calling snapshot() or opening a 2nd stream.
  firstStart.resolve({ ok: true });
  await run1;
  assert.equal(streamOpens, 1, "stale run1 must not open a duplicate SSE stream");
  assert.equal(session.getState().data.projectId, "p2");
  session.stop();

  // Phase 2: stop + restart while initial snapshot() is still pending.
  const snapA = deferred();
  const snapB = deferred();
  let snapIndex = 0;
  let streamOpens2 = 0;
  const mem2 = createMemorySessionAdapter({
    handlers: {
      snapshot: () => {
        snapIndex += 1;
        return snapIndex === 1 ? snapA.promise : snapB.promise;
      },
    },
  });
  const baseOpen2 = mem2.adapter.openStream;
  mem2.adapter.openStream = (h) => {
    streamOpens2 += 1;
    return baseOpen2(h);
  };

  const session2 = createDashboardSession({ adapter: mem2.adapter });
  const rA = session2.start();
  await flushMicrotasks(); // rA is now awaiting snapA
  session2.stop();
  const rB = session2.start();
  await flushMicrotasks(); // rB is now awaiting snapB

  snapB.resolve(makeSnapshot({ projectId: "pB", name: "Run B", seq: 30 }));
  await rB;
  assert.equal(streamOpens2, 1);
  assert.equal(session2.getState().data.projectId, "pB");

  snapA.resolve(makeSnapshot({ projectId: "pA", name: "Stale A", seq: 5 }));
  await rA;
  assert.equal(streamOpens2, 1, "stale snapshot run must not open a duplicate SSE stream");
  assert.equal(session2.getState().data.projectId, "pB");
  session2.stop();
});

test("stop drops queued trailing pointing updates and failed onResync keeps dropped status", async () => {
  const firstPoint = deferred();
  const sentPoints = [];
  let failNextSnapshot = false;
  let snapCalls = 0;

  const mem = createMemorySessionAdapter({
    handlers: {
      snapshot: () => {
        snapCalls += 1;
        if (failNextSnapshot) {
          failNextSnapshot = false;
          return Promise.reject(new Error("resync 503"));
        }
        return makeSnapshot({ projectId: "p1", seq: snapCalls * 10 });
      },
      point: (project, sceneId, layerIds, range) => {
        sentPoints.push({ project, sceneId, layerIds, range });
        if (sentPoints.length === 1) return firstPoint.promise;
        return Promise.resolve({ ok: true });
      },
    },
  });

  const session = createDashboardSession({ adapter: mem.adapter });
  await session.start();

  // Failed onResync must NOT claim "reconnected, re-read everything" or clear dropped state.
  mem.emitStatus({ state: "reconnecting" });
  failNextSnapshot = true;
  mem.emitResync();
  await flushMicrotasks();
  assert.equal(session.getState().connection.state, "reconnecting");
  assert.equal(session.getState().error, "resync 503");

  // Subsequent successful onResync still reports recovery because dropped stayed true.
  mem.emitResync();
  await flushMicrotasks();
  assert.equal(session.getState().connection.text, "reconnected, re-read everything");

  // Queue a second pointing update while the first is in flight, then stop() before first resolves.
  const p1 = session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L1"], range: [0, 1] });
  session.sendPoint({ project: "p1", sceneId: "s1", layerIds: ["L2"], range: [1, 2] });
  session.stop();
  firstPoint.resolve({ ok: true });
  await p1;

  assert.equal(sentPoints.length, 1, "trailing queued pointing update must be dropped on stop()");
  assert.equal(session.isPointingBusy(), false);
});
