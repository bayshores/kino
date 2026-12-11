// Direct unit tests of the deep Stops module (backend/agent/stops.mjs createStops): steady-clock
// immunity to wall-clock jumps, reboot fallback, per-project FIFO serialization across concurrent
// answers and keepAsking, waiter wakeups without polling, StopError save-then-publish recovery,
// settings-triggered settleIfRulesChanged, waitingMap, finalGate, and atomic commit adapters.
// Runs directly on temp storage with no createAgentService and no HTTP server.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createDocument, createScene } from "../engine/model.js";
import { defaultSettings } from "../engine/settings.js";
import { createAgentStateStore } from "./agent/state.mjs";
import { createStops, StopError, stopRules } from "./agent/stops.mjs";
import { openStore } from "./store.mjs";

function gate() {
  let arrive;
  let open;
  const reached = new Promise((resolve) => { arrive = resolve; });
  const opened = new Promise((resolve) => { open = resolve; });
  return { reached, open, async wait() { arrive(); await opened; } };
}

async function setup(t, options = {}) {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-stops-module-"));
  t.after(() => rm(dataRoot, { recursive: true, force: true }));
  const store = await openStore(dataRoot);
  const agentState = createAgentStateStore(dataRoot);
  const wall = { at: Date.parse("2026-10-21T14:00:00.000Z") };
  const steady = { at: 50_000 };
  let settings = defaultSettings();
  settings.limits.skipBoardUnder = 3600;
  const published = [];
  const afterStops = [];
  const readFacts = options.readProjectFacts ?? (async (record) => ({
    video: { seconds: record.document.scenes[0]?.duration ?? 24, width: 1080, height: 1920 },
    board: null,
  }));
  const stops = createStops({
    store,
    agentState,
    getRules: () => stopRules(settings.approvals, settings.limits),
    readProjectFacts: readFacts,
    publish: (event) => published.push(event),
    onAfterDashboardStop: (projectId) => { afterStops.push(projectId); },
    now: () => wall.at,
    steadyNow: () => steady.at,
    ...options.extraDeps,
  });

  async function seedProject(id, duration = 24) {
    const doc = createDocument({ id, name: id, scenes: [createScene({ id: "s1", width: 1080, height: 1920, duration })] });
    const record = await store.createProject(doc);
    await agentState.update(id, (draft) => {
      draft.brief = { fields: {}, log: [], rev: 1, confirmedRev: 1, noPlayback: "just start" };
      draft.checked = { rev: record.revision, errors: 0, warnings: 0, top: [] };
    });
    return record;
  }

  return {
    store,
    agentState,
    stops,
    wall,
    steady,
    published,
    afterStops,
    getSettings: () => structuredClone(settings),
    setSettings: (next) => { settings = next; },
    seedProject,
  };
}

test("steady clock protects too_fast and afterSeconds from wall-clock jumps and falls back after a reboot", async (t) => {
  const { store, agentState, stops, wall, steady, seedProject } = await setup(t);
  const record = await seedProject("clock-jump");

  const asked = await stops.checkpoint("clock-jump", { id: "rough" }, { client: "claude-code" });
  assert.equal(asked.data.status, "waiting_for_you");
  assert.equal(asked.data.id, "C1");

  // Wall clock jumps 30 s ahead, but steady clock only moved 2 s: chat answer is still too_fast.
  wall.at += 30_000;
  steady.at += 2_000;
  await assert.rejects(
    () => stops.answerFromChat("clock-jump", { id: "C1", rev: record.revision, words: "looks good", read_as: "approve" }, { client: "claude-code" }),
    (error) => error instanceof StopError && error.code === "too_fast" && error.details.seconds === 2,
  );

  // Steady clock advances past 5 s (total 6.4 s) even as wall clock jumps backward 20 s: accepted with 6 s.
  wall.at -= 20_000;
  steady.at += 4_400;
  const answered = await stops.answerFromChat("clock-jump", { id: "C1", rev: record.revision, words: "looks good", read_as: "approve" }, { client: "claude-code" });
  assert.equal(answered.data.passed, true);
  assert.equal(answered.data.afterSeconds, 6);

  // Change the work and check it so color asks on its own, then simulate a reboot by shifting steady.boot.
  const nextDoc = structuredClone(record.document);
  nextDoc.scenes[0].duration = 25;
  const rev2 = await store.updateProject("clock-jump", nextDoc, record.revision);
  await agentState.update("clock-jump", (draft) => {
    draft.checked = { rev: rev2.revision, errors: 0, warnings: 0, top: [] };
  });
  const color = await stops.checkpoint("clock-jump", { id: "color" }, { client: "claude-code" });
  assert.equal(color.data.status, "waiting_for_you");
  assert.equal(color.data.id, "C2");
  await agentState.update("clock-jump", (draft) => { draft.stops[1].steady.boot = -86_400_000; });
  steady.at += 1_500;
  wall.at += 42_000;
  const summary = await stops.answerFromDashboard("clock-jump", { id: "C2", rev: rev2.revision, read_as: "approve" });
  assert.equal(summary.rounds[1].answer.afterSeconds, 42);
});

test("concurrent dashboard answers serialize cleanly, keepAsking goes through serialize/wake/publish, and wait wakes immediately", async (t) => {
  let pauseOnce = null;
  const { stops, steady, published, afterStops, seedProject } = await setup(t, {
    readProjectFacts: async (record, opts) => {
      if (pauseOnce && opts.mode === "light") {
        const current = pauseOnce;
        pauseOnce = null;
        await current.wait();
      }
      return { video: { seconds: record.document.scenes[0]?.duration ?? 24, width: 1080, height: 1920 }, board: null };
    },
  });
  const record = await seedProject("race-project");
  const asked = await stops.checkpoint("race-project", { id: "rough" }, { client: "claude-code" });
  assert.equal(asked.data.id, "C1");

  // Start a waiter before the concurrent answers race.
  const waiting = stops.wait("race-project", "C1", 5_000);
  const pause = gate();
  pauseOnce = pause;
  const first = stops.answerFromDashboard("race-project", { id: "C1", rev: record.revision, read_as: "approve" });
  await pause.reached;
  const second = stops.answerFromDashboard("race-project", { id: "C1", rev: record.revision, read_as: "approve with notes", words: "warmer" });
  pause.open();

  const settled = await Promise.allSettled([first, second]);
  assert.equal(settled[0].status, "fulfilled");
  assert.equal(settled[1].status, "rejected");
  assert.equal(settled[1].reason.code, "not_waiting");
  const woke = await waiting;
  assert.equal(woke.round.status, "answered");
  assert.equal(published.length, 1);
  assert.equal(published[0].type, "stops");
  assert.deepEqual(afterStops, ["race-project"]);

  // Reopen C1 -> ask C2 -> record "stop asking" -> undo via keepAsking (serialized, publishes, calls onAfterDashboardStop).
  await stops.reopen("race-project", { id: "C1" });
  const c2 = await stops.checkpoint("race-project", { id: "rough" }, { client: "claude-code" });
  assert.equal(c2.data.id, "C2");
  steady.at += 6_000;
  await stops.answerFromChat("race-project", { id: "C2", rev: record.revision, words: "stop asking me", read_as: "stop asking" }, { client: "claude-code" });
  published.length = 0;
  afterStops.length = 0;

  const undone = await stops.keepAsking("race-project");
  assert.ok(undone.stopAsking.undoneAt);
  assert.equal(published.length, 1);
  assert.deepEqual(published[0], { type: "stops", projectId: "race-project", stops: undone });
  assert.deepEqual(afterStops, ["race-project"]);

  // Second keepAsking throws nothing_to_undo without publishing or invoking onAfterDashboardStop.
  published.length = 0;
  afterStops.length = 0;
  await assert.rejects(() => stops.keepAsking("race-project"), (error) => error instanceof StopError && error.code === "nothing_to_undo");
  assert.deepEqual(published, []);
  assert.deepEqual(afterStops, []);
});

test("settleIfRulesChanged closes waiting stops across projects, wakes waiters, and skips unchanged rules", async (t) => {
  const { stops, published, getSettings, setSettings, seedProject } = await setup(t);
  await seedProject("p1", 24);
  await seedProject("p2", 24);
  const asked = await stops.checkpoint("p1", { id: "rough" }, { client: "claude-code" });
  assert.equal(asked.data.id, "C1");

  // Unrelated setting change does nothing.
  const before = getSettings();
  const unrelated = getSettings();
  unrelated.compute.draftWidth = 720;
  setSettings(unrelated);
  assert.deepEqual(await stops.settleIfRulesChanged(before, unrelated), []);
  assert.deepEqual(published, []);

  // Raising skipRoughUnder above 24 s settles p1, wakes its waiter, publishes once, and skips p2.
  const waiting = stops.wait("p1", "C1", 5_000);
  const tighter = getSettings();
  tighter.limits.skipRoughUnder = 30;
  setSettings(tighter);
  const closed = await stops.settleIfRulesChanged(unrelated, tighter);
  assert.equal(closed.length, 1);
  assert.equal(closed[0].projectId, "p1");
  assert.equal(closed[0].stops.waiting, null);
  assert.equal(closed[0].stops.rounds[0].status, "lapsed");
  assert.equal(closed[0].stops.rounds[0].lapsedFor, "under 30 s");
  assert.equal(published.length, 1);
  assert.equal(published[0].projectId, "p1");
  const woke = await waiting;
  assert.equal(woke.round.status, "lapsed");
});

test("dashboard StopError saves settled stale state, publishes details.stops, and skips onAfterDashboardStop", async (t) => {
  const { store, agentState, stops, published, afterStops, seedProject } = await setup(t);
  const record = await seedProject("stale-save", 24);
  await stops.checkpoint("stale-save", { id: "rough" }, { client: "claude-code" });

  // Park a waiter while C1 is still valid on rev 1, then mutate the document behind the stop's back.
  const waiting = stops.wait("stale-save", "C1", 5_000);
  await new Promise((resolve) => setTimeout(resolve, 25));
  const nextDoc = structuredClone(record.document);
  nextDoc.scenes[0].duration = 20;
  await store.updateProject("stale-save", nextDoc, record.revision);

  await assert.rejects(
    () => stops.answerFromDashboard("stale-save", { id: "C1", rev: record.revision, read_as: "approve" }),
    (error) => error instanceof StopError && error.code === "not_waiting" && error.details.stops?.waiting === null,
  );
  // Refusal still saved the lapsed state, published it, and woke waiters, without calling onAfterDashboardStop.
  const saved = await agentState.read("stale-save");
  assert.equal(saved.stops[0].status, "lapsed");
  assert.equal(published.length, 1);
  assert.equal(published[0].stops.waiting, null);
  assert.deepEqual(afterStops, []);
  const woke = await waiting;
  assert.equal(woke.round.status, "lapsed");
});

test("waitingMap, finalGate, and custom atomic commit/formatError work cleanly", async (t) => {
  const { store, agentState, stops, seedProject } = await setup(t);
  const p1 = await seedProject("map-1", 24);
  await seedProject("map-2", 24);

  let commits = 0;
  const commit = async (projectId, change) => {
    commits += 1;
    await agentState.update(projectId, (draft) => { change(draft); });
    return { project: projectId, finish: { turn: commits } };
  };
  const formatError = (error) => ({ isError: true, data: { error: error.code, reason: error.message }, text: error.message });

  // Out-of-order checkpoint uses 1 atomic commit and returns formatted error without throwing.
  const refused = await stops.checkpoint("map-1", { id: "color" }, { client: "claude-code" }, { commit, formatError });
  assert.equal(refused.isError, true);
  assert.equal(refused.data.error, "out_of_order");
  assert.equal(refused.finish.turn, 1);
  assert.equal(commits, 1);

  // Valid rough checkpoint uses 1 atomic commit.
  const asked = await stops.checkpoint("map-1", { id: "rough" }, { client: "claude-code" }, { commit, formatError });
  assert.equal(asked.data.id, "C1");
  assert.equal(asked.finish.turn, 2);
  assert.equal(commits, 2);

  // waitingMap includes only projects with an active waiting stop.
  const projects = await store.listProjects();
  const map = await stops.waitingMap(projects, ["map-1", "map-2", "missing", "map-1"]);
  assert.deepEqual(Object.keys(map), ["map-1"]);
  assert.equal(map["map-1"].id, "C1");

  // finalGate reports open stops while C1 waits, then reports remaining stops after C1 is approved.
  const gate1 = await stops.finalGate(p1, { byYou: false });
  assert.equal(gate1.stops[0].kind, "rough");
  assert.equal(gate1.stops[0].id, "C1");
  await stops.answerFromDashboard("map-1", { id: "C1", rev: p1.revision, read_as: "approve" });
  const gate2 = await stops.finalGate(p1, { byYou: true });
  assert.deepEqual(gate2.stops.map((s) => s.kind), ["color", "sound"]);
  assert.deepEqual(await stops.waitingMap(projects, ["map-1", "map-2"]), {});
});
