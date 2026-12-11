// Unit tests for kino's <AgentMark /> (agentMark.js + agentMark.jsx), plus presence/inspire/live
// integration checks confirming zero legacy Bot DOM or RAF loops remain.
import assert from "node:assert/strict";
import { test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import {
  AGENT_STATES,
  DONE_MS,
  SLEEP_MS,
  agentMarkColor,
  agentState,
  normalizeAgentState,
  stateOfRow,
  stateTimes,
  verbState,
} from "./dashboard/agentMark.js";
import { DEFAULT_COLOR } from "./dashboard/presence.js";
import { WORKING_MS } from "./dashboard/state.js";

const T0 = Date.parse("2026-10-25T10:42:00.000Z");
const AGENT_ONE = { id: "a1", name: "Agent 1", color: "#42c0b6", kind: "claude-code" };
const AGENT_TWO = { id: "a2", name: "Agent 2", color: "#6cb6ff", kind: "codex" };
const iso = (ms) => new Date(ms).toISOString();

const row = (fields = {}) => ({ ...AGENT_ONE, lastAt: iso(T0), status: "working", isError: false, ...fields });
const call = (fields = {}) => ({
  agent: AGENT_ONE, call: 7, phase: "done", verb: "edit", label: "move Title",
  write: true, turn: "T4", isError: false, running: 0, at: iso(T0), ...fields,
});

test("verbState maps write and read calls cleanly; running calls stay active past 20 s", () => {
  for (const verb of ["edit", "render", "project"]) assert.equal(verbState({ verb }), "work", verb);
  for (const verb of ["look", "inspect", "check", "status", "library"]) assert.equal(verbState({ verb }), "look", verb);
  assert.equal(verbState({ verb: "history", write: true }), "work");
  assert.equal(verbState({ verb: "notes", write: false }), "look");
  assert.equal(
    agentState({ row: row({ lastAt: iso(T0 - 60_000), status: "idle" }), presence: call({ phase: "start", at: iso(T0 - 60_000) }), now: T0 }),
    "work",
    "still running after a minute",
  );
  assert.equal(
    agentState({ row: row(), presence: call({ verb: "look", write: false, phase: "done", running: 1 }), now: T0 + 1000 }),
    "look",
    "another call still runs",
  );
});

test("agentState handles both positional and options calling forms with priority order", () => {
  assert.equal(agentState(row(), T0 + 5000), "work");
  assert.equal(agentState(row(), T0 + 5000, { hold: true }), "held");
  assert.equal(agentState(row(), T0 + 5000, { hold: true, needs: true }), "wait", "needs beats hold");
  assert.equal(agentState(call({ verb: "check", write: false }), T0 + 5000), "look");
  assert.equal(agentState({ row: row({ status: "needs-you" }), presence: call({ phase: "start" }), hold: true, now: T0 }), "wait");
  assert.equal(agentState({ row: row(), presence: call({ phase: "start" }), hold: true, now: T0 }), "held");
  assert.equal(agentState({ row: row({ status: "failed", isError: true }), presence: call({ isError: true }), now: T0 + 1000 }), "error");
  assert.equal(agentState({ row: row({ status: "failed", isError: true }), presence: call({ phase: "start", call: 8 }), now: T0 + 1000 }), "work");
  assert.equal(agentState(null, T0), "idle");
});

test("done shows for 20 s after work for this turn's successful call; sleep after 2 min", () => {
  const quiet = { row: row({ status: "idle" }), presence: call(), turn: "T4" };
  assert.equal(agentState({ ...quiet, now: T0 + WORKING_MS - 1 }), "work");
  assert.equal(agentState({ ...quiet, now: T0 + WORKING_MS + 1 }), "done");
  assert.equal(agentState({ ...quiet, now: T0 + WORKING_MS + DONE_MS - 1 }), "done");
  assert.equal(agentState({ ...quiet, now: T0 + WORKING_MS + DONE_MS + 1 }), "idle");
  assert.equal(agentState({ ...quiet, turn: "T5", now: T0 + WORKING_MS + 1 }), "idle", "older turn");
  assert.equal(agentState({ ...quiet, presence: call({ isError: true }), now: T0 + WORKING_MS + 1 }), "idle", "failed call is not done");
  assert.equal(agentState({ ...quiet, presence: null, now: T0 + WORKING_MS + 1 }), "idle", "no call seen");

  assert.equal(agentState({ row: row({ status: "idle" }), presence: null, now: T0 + SLEEP_MS - 1 }), "idle");
  assert.equal(agentState({ row: row({ status: "idle" }), presence: null, now: T0 + SLEEP_MS + 1 }), "sleep");
  assert.equal(agentState({ row: row({ status: "idle", lastAt: undefined }), now: T0 }), "idle");
});

test("presence-only stage marks honor server clock skew", () => {
  assert.equal(agentState({ presence: call({ verb: "look", write: false }), now: T0 + 3000 }), "look");
  assert.equal(agentState({ presence: call({ isError: true }), now: T0 + 3000 }), "error");
  assert.equal(agentState({ presence: call({ approval: "ap-1" }), now: T0 + 3000 }), "wait");
  assert.equal(agentState({ presence: call({ phase: "start" }), hold: true, now: T0 }), "held");
  assert.equal(agentState({ presence: call(), now: T0 + 32_000, skew: 30_000 }), "work");
});

test("stateOfRow supports both (data, row, now) and (row, now)", () => {
  const data = {
    agents: [{ ...AGENT_ONE, lastAt: iso(T0) }, { ...AGENT_TWO, lastAt: iso(T0 - 5 * 60_000) }],
    live: { latest: { a1: call({ verb: "inspect", write: false }) }, skew: 0 },
    hold: { on: false },
    approvals: [],
    agent: { turns: [{ id: "T4" }] },
  };
  assert.equal(stateOfRow(data, { ...AGENT_ONE, lastAt: iso(T0) }, T0 + 2000), "look");
  assert.equal(stateOfRow(data, { ...AGENT_TWO, lastAt: iso(T0 - 5 * 60_000) }, T0 + 2000), "sleep");
  assert.equal(stateOfRow({ ...data, hold: { on: true } }, { ...AGENT_ONE, lastAt: iso(T0), status: "working" }, T0 + 2000), "held");
  assert.equal(stateOfRow({ ...AGENT_ONE, lastAt: iso(T0), status: "working" }, T0 + 2000), "work");
  assert.equal(stateOfRow({ ...AGENT_TWO, lastAt: iso(T0 - 5 * 60_000), status: "idle" }, T0 + 2000), "sleep");
});

test("stateTimes computes transition timestamps for one timestamp or an agent collection", () => {
  assert.deepEqual(stateTimes(T0), [T0 + WORKING_MS, T0 + WORKING_MS + DONE_MS, T0 + SLEEP_MS + 1]);
  const future = stateTimes([{ at: iso(T0) }, { lastAt: iso(T0 + 5000) }], T0 + WORKING_MS + 100);
  assert.deepEqual(future, [
    T0 + 5000 + WORKING_MS,
    T0 + WORKING_MS + DONE_MS,
    T0 + 5000 + WORKING_MS + DONE_MS,
    T0 + SLEEP_MS + 1,
    T0 + 5000 + SLEEP_MS + 1,
  ]);
  assert.deepEqual(stateTimes([], T0), []);
});

test("agentMarkColor and normalizeAgentState sanitize invalid inputs safely", () => {
  assert.equal(agentMarkColor("#42c0b6"), "#42c0b6");
  assert.equal(agentMarkColor("var(--agent)"), "var(--agent)");
  assert.equal(agentMarkColor(""), DEFAULT_COLOR);
  assert.equal(agentMarkColor(null), DEFAULT_COLOR);
  assert.equal(agentMarkColor("red; background:url(x)"), DEFAULT_COLOR);

  for (const state of AGENT_STATES) assert.equal(normalizeAgentState(state), state);
  assert.equal(normalizeAgentState("WORK"), "work");
  assert.equal(normalizeAgentState("unknown"), "idle");
  assert.equal(normalizeAgentState(undefined), "idle");
});

test("<AgentMark />, presence, live, and empty Inspire render cleanly with zero Bot faces or RAF loop", async () => {
  const vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  try {
    const { AgentMark } = await vite.ssrLoadModule("/frontend/dashboard/agentMark.jsx");
    const { StagePresence, TimelinePresence } = await vite.ssrLoadModule("/frontend/dashboard/presence.jsx");
    const { AgentRail } = await vite.ssrLoadModule("/frontend/dashboard/live.jsx");
    const { InspireScreen } = await vite.ssrLoadModule("/frontend/dashboard/inspire.jsx");

    for (const state of AGENT_STATES) {
      const html = renderToStaticMarkup(React.createElement(AgentMark, { color: "#42c0b6", state, size: 16 }));
      assert.match(html, new RegExp(`data-state="${state}"`));
      assert.match(html, /class="agent-mark"/);
      assert.match(html, /viewBox="0 0 16 16"/);
      assert.match(html, /aria-hidden="true"/);
      assert.match(html, /--who:#42c0b6/);
      assert.doesNotMatch(html, /<circle\b/, "no circular robot faces");
    }

    // Legacy mood prop and still prop work cleanly.
    const stillHtml = renderToStaticMarkup(React.createElement(AgentMark, { color: "#6cb6ff", mood: "work", size: 28, still: true, className: "status-agent-mark" }));
    assert.match(stillHtml, /class="agent-mark is-still status-agent-mark"/);
    assert.match(stillHtml, /data-state="work"/);
    assert.match(stillHtml, /width="28"/);

    // StagePresence and TimelinePresence render .stage-agent-mark / .presence-agent-mark with zero .stage-bot / .bot.
    const live = {
      latest: {
        a1: {
          agent: AGENT_ONE, call: 1, phase: "start", verb: "edit", label: "edit Title", write: true,
          target: { sceneId: "s1", layerIds: ["l1"], time: 1, range: null, text: "Title" },
          changed: null, at: iso(Date.now()),
        },
      },
      building: [],
      skew: 0,
    };
    const stageHtml = renderToStaticMarkup(React.createElement(StagePresence, {
      live,
      sceneId: "s1",
      scenes: [{ id: "s1", name: "Intro", width: 1920, height: 1080 }],
      layerBox: () => ({ x: 100, y: 100, width: 200, height: 80 }),
      boxStyle: (box) => ({ left: box.x / 2, top: box.y / 2, width: box.width / 2, height: box.height / 2 }),
      still: false,
    }));
    assert.match(stageHtml, /class="stage-agent-mark is-riding"/);
    assert.match(stageHtml, /class="stage-agent-mark-name"/);
    assert.match(stageHtml, /class="agent-mark"/);
    assert.doesNotMatch(stageHtml, /stage-bot|presence-bot|\bclass="bot\b/);

    const tlHtml = renderToStaticMarkup(React.createElement(TimelinePresence, {
      live, sceneId: "s1", duration: 4, trackWidth: 400, still: false,
    }));
    assert.match(tlHtml, /class="presence-agent-mark"/);
    assert.match(tlHtml, /class="agent-mark"/);
    assert.doesNotMatch(tlHtml, /presence-bot/);

    // AgentRail uses AgentMark.
    const railHtml = renderToStaticMarkup(React.createElement(AgentRail, {
      agents: [{ ...AGENT_ONE, lastAt: iso(T0) }], now: T0 + 1000, notes: 0, still: false, onOpen: () => {}, onNotes: () => {},
    }));
    assert.match(railHtml, /class="agent-mark is-still"/);
    assert.match(railHtml, /data-state="idle"/);
    assert.doesNotMatch(railHtml, /<circle\b|class="bot\b/);

    // Empty InspireScreen hides Show/Sort/Grid-Shelves toolbar and guards search when !projectId.
    const emptyInspire = renderToStaticMarkup(React.createElement(InspireScreen, {
      data: { inspire: { refs: {}, searches: [], saved: [] }, agents: [] },
      projectId: null,
      now: T0,
      onBack: () => {},
      say: () => {},
      still: false,
    }));
    assert.match(emptyInspire, /class="insp-empty"/);
    assert.match(emptyInspire, /No references yet/);
    assert.match(emptyInspire, /Back to stage/);
    assert.match(emptyInspire, /Start a video to search references/);
    assert.doesNotMatch(emptyInspire, /class="insp-bar"|class="insp-toggle"/);
  } finally {
    await vite.close();
  }
});
