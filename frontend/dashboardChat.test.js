// Unit tests for kino's built-in Chat panel (chatView.jsx), live studio activity & capability
// detection (studioState.js), and AgentPane Chat default tab.
import assert from "node:assert/strict";
import { test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import {
  classifyStudioCall,
  externalMcpSession,
  MCP_LINGER_MS,
  mcpAppLabel,
  projectStudioCapabilities,
  STUDIO_PICKER_TOOLS,
  studioActivityOfLive,
} from "./dashboard/studioState.js";

test("projectStudioCapabilities returns empty array for plain scenes and detects real studio features", () => {
  assert.deepEqual(projectStudioCapabilities(null), []);
  assert.deepEqual(projectStudioCapabilities({ scenes: [{ id: "s1", layers: [{ type: "rectangle" }, { type: "text", text: "Hi" }] }] }), []);

  const richDoc = {
    scenes: [
      {
        id: "s1",
        tracks: [{ id: "t1", label: "Mug" }],
        markers: [{ name: "song-drop-1", time: 1.5 }],
        finish: { grain: 0.25, vignette: 0.4 },
        layers: [
          { id: "l1", type: "script", script: 'import * as THREE from "three"; export default () => {};' },
          { id: "l2", type: "script", script: 'import RiveCanvas from "@rive-app/canvas-advanced-single";', values: { rig: "mascot.riv" } },
          { id: "l3", type: "path", penSize: 4, fillStyle: "crosshatch" },
          { id: "l4", type: "path", traced: true },
          { id: "l5", type: "video", cutout: true, mediaMotionBlur: 180 },
          { id: "l6", type: "video", recording: { frame: { width: 1280, height: 720 }, events: [] } },
          { id: "l7", type: "audio", name: "Voiceover", voiceCleanup: "apple" },
          { id: "l8", type: "image", animations: [{ kind: "effect", effect: "embers" }] },
        ],
      },
    ],
  };
  const caps = projectStudioCapabilities(richDoc);
  assert.deepEqual(
    caps.map((cap) => cap.id),
    [
      "3d-scene",
      "rive",
      "hand-drawn",
      "line-art-trace",
      "cut-out",
      "object-track",
      "screen-recording",
      "optical-flow",
      "voice-isolation",
      "beat-sync",
      "color-grade",
      "particles-light",
    ],
  );
});

test("studioActivityOfLive maps active studio calls, chat streaming, and recording without fake idle badges", () => {
  assert.equal(studioActivityOfLive({}), null);
  assert.equal(studioActivityOfLive({ presence: { phase: "done", verb: "edit", label: "added 3d" } }), null);
  assert.equal(studioActivityOfLive({ chat: { state: "idle" } }), null);

  assert.deepEqual(
    studioActivityOfLive({ presence: { phase: "start", verb: "edit", label: "building 3D scene arena" } }),
    { id: "3d-scene", tag: "3D", headline: "Building 3D scene arena", active: true },
  );
  assert.deepEqual(
    studioActivityOfLive({ presence: { phase: "start", verb: "edit", label: "isolating subject cutout" } }),
    { id: "cut-out", tag: "Cut-out", headline: "Isolating subject cutout", active: true },
  );
  assert.deepEqual(
    studioActivityOfLive({ presence: { phase: "start", verb: "edit", label: "tracing line art clip" } }),
    { id: "line-art-trace", tag: "Line art", headline: "Tracing line art clip", active: true },
  );
  assert.deepEqual(
    studioActivityOfLive({ presence: { phase: "start", verb: "check", label: "checking quality" } }),
    { id: "check", tag: "Checking", headline: "Checking quality", active: true },
  );
  assert.deepEqual(
    studioActivityOfLive({ recording: { id: "rec-1", startedAt: 1000 } }),
    { id: "screen-recording", tag: "Recording", headline: "Recording your screen", active: true },
  );
  // Every vivid headline produced by backend/agent/labels.mjs classifies to its studio tag.
  assert.equal(classifyStudioCall({ verb: "edit", label: "Drawing hand-made art ink" }).tag, "Hand-drawn");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Cutting out subject from Logo" }).tag, "Cut-out");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Isolating voice in Logo" }).tag, "Audio");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Syncing cuts to music" }).tag, "Beat sync");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Grading color on Logo" }).tag, "Color");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Applying film finish" }).tag, "Color");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Adding light & particles to Logo" }).tag, "Particles");
  assert.equal(classifyStudioCall({ verb: "edit", label: "Polishing screen recording" }).tag, "Recording");
  assert.equal(classifyStudioCall({ verb: "project", label: "Recording your screen" }).tag, "Recording");
  assert.deepEqual(
    studioActivityOfLive({ chat: { state: "running", words: "I updated the hero timing." } }),
    { id: "thinking", tag: "Thinking", headline: "Writing reply", active: true },
  );
  assert.deepEqual(
    studioActivityOfLive({ chat: { state: "starting", label: "Claude Code" } }),
    { id: "starting", tag: "Starting", headline: "Starting Claude Code", active: true },
  );
  assert.equal(classifyStudioCall({ verb: "edit", label: "stabilizing handheld shot" }).tag, "Stabilize");
  assert.equal(STUDIO_PICKER_TOOLS.length, 8);
});

test("externalMcpSession detects external MCP clients cleanly and studioActivityOfLive lingers MCP calls and shows active renders", () => {
  const T0 = Date.parse("2026-12-06T14:00:00.000Z");
  assert.equal(mcpAppLabel("claude-code"), "Claude Code");
  assert.equal(mcpAppLabel("codex-mcp-client"), "Codex");
  assert.equal(mcpAppLabel("cursor-vscode"), "Cursor");
  assert.equal(mcpAppLabel("Visual-Studio-Code"), "VS Code");
  assert.equal(mcpAppLabel("unknown-cli"), "MCP agent");

  const mcpAgent = { id: "a1", name: "Agent", color: "#42c0b6", kind: "claude-code", projectId: "demo", lastAt: new Date(T0).toISOString() };
  const mcpData = {
    projectId: "demo",
    agents: [mcpAgent],
    live: {
      latest: {
        a1: { agent: mcpAgent, call: 9, phase: "done", verb: "edit", label: "building 3D scene arena", at: new Date(T0).toISOString() },
      },
    },
    calls: [
      { verb: "edit", agent: mcpAgent, at: new Date(T0).toISOString(), label: "building 3D scene arena", rev: 4 },
    ],
  };

  // Recently active external MCP client (< 8 s): active + working.
  const recent = externalMcpSession(mcpData, mcpAgent, T0 + 2500);
  assert.equal(recent.active, true);
  assert.equal(recent.working, true);
  assert.equal(recent.paused, false);
  assert.equal(recent.appLabel, "Claude Code");
  assert.equal(recent.lastCallTag, "3D");
  assert.equal(recent.lastCallLabel, "Building 3D scene arena");

  // Quiet between calls (> 8 s): still active/connected, not working.
  const quiet = externalMcpSession(mcpData, mcpAgent, T0 + 12_000);
  assert.equal(quiet.active, true);
  assert.equal(quiet.working, false);

  // On hold: paused = true, working = false.
  const held = externalMcpSession({ ...mcpData, hold: { on: true } }, mcpAgent, T0 + 1000);
  assert.equal(held.active, true);
  assert.equal(held.paused, true);
  assert.equal(held.working, false);

  // Waiting on a user stop or approval: active = true, working = false (keeps board/stop views still).
  const waitingStop = externalMcpSession(
    { ...mcpData, agent: { stops: { waiting: { id: "C1", agentId: "a1" } } } },
    mcpAgent,
    T0 + 1000,
  );
  assert.equal(waitingStop.active, true);
  assert.equal(waitingStop.working, false);

  // Built-in chat running owns the session: external MCP is inactive.
  const builtIn = externalMcpSession(
    { ...mcpData, chat: { id: "c1", state: "running", label: "Claude Code", messages: [{ id: "m1", from: "you", text: "Hi", at: new Date(T0).toISOString() }] } },
    mcpAgent,
    T0 + 1000,
  );
  assert.equal(builtIn.active, false);

  // Stage activity pill: external MCP start includes source="mcp", lingers for 4000 ms after done, then clears.
  const liveMcp = studioActivityOfLive({
    presence: { phase: "start", verb: "edit", label: "building 3D scene arena", at: new Date(T0).toISOString() },
    isExternalMcp: true,
    now: T0 + 100,
  });
  assert.deepEqual(liveMcp, { id: "3d-scene", tag: "3D", headline: "Building 3D scene arena", active: true, source: "mcp" });

  const lingering = studioActivityOfLive({
    presence: { phase: "done", verb: "edit", label: "building 3D scene arena", at: new Date(T0).toISOString() },
    isExternalMcp: true,
    now: T0 + 2000,
  });
  assert.equal(lingering.source, "mcp");
  assert.equal(lingering.tag, "3D");
  assert.equal(lingering.headline, "Updated 3D scene arena");
  assert.equal(lingering.settled, true);
  assert.equal(lingering.active, false);
  assert.equal(lingering.expiresAt, T0 + MCP_LINGER_MS);

  const expired = studioActivityOfLive({
    presence: { phase: "done", verb: "edit", label: "building 3D scene arena", at: new Date(T0).toISOString() },
    isExternalMcp: true,
    now: T0 + MCP_LINGER_MS + 1,
  });
  assert.equal(expired, null);

  // Active render surfaces a crisp Stage pill when no tool call is mid-flight.
  const renderPill = studioActivityOfLive({
    renders: [{ id: "R8", projectId: "demo", quality: "draft", status: "inProgress", progress: 0.52 }],
    projectId: "demo",
    now: T0,
  });
  assert.deepEqual(renderPill, { id: "render", tag: "Rendering", headline: "Draft R8, 52%", active: true, render: true });
});

test("ChatView merges messages, deduplicates notes, groups inline work steps, and renders cleanly", async () => {
  const vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  try {
    const { buildChatTimeline, chatAgentStatus, ChatView, frameTimestamp } = await vite.ssrLoadModule("/frontend/dashboard/chatView.jsx");
    const { AGENT_VIEWS } = await vite.ssrLoadModule("/frontend/dashboard/agentPane.jsx");
    const { Voice } = await vite.ssrLoadModule("/frontend/dashboard/voice.jsx");

    assert.equal(AGENT_VIEWS[0][0], "chat", "Chat is the default first tab in AgentPane");
    assert.equal(AGENT_VIEWS[0][1], "Chat");
    assert.ok(!AGENT_VIEWS.some(([id]) => id === "notes"), "Legacy Notes tab is retired");
    assert.equal(frameTimestamp(4.8), "0:04");
    assert.equal(frameTimestamp(125), "2:05");

    const agent = { id: "a1", name: "Agent", color: "#f7d417", kind: "claude-code", lastAt: "2026-12-06T12:01:00.000Z" };
    const data = {
      projectId: "demo",
      agents: [agent],
      agent: {
        turns: [{ id: "T1", edits: [{ before: 1, after: 2, ops: 3 }] }],
        notes: [
          // Duplicate of chat message m1 (should be deduplicated).
          { id: "N1", text: "Build a 3D turntable hero shot.", createdAt: "2026-12-06T12:00:02.000Z", status: "addressed" },
          // Frame-pinned comment (should remain with timestamp 0:04).
          { id: "N2", text: "Speed up this title pop.", createdAt: "2026-12-06T12:01:30.000Z", time: 4.2, sceneId: "s1", status: "new" },
        ],
      },
      calls: [
        { verb: "edit", agent, at: "2026-12-06T12:00:10.000Z", label: "building 3D scene arena", rev: 2 },
        { verb: "look", agent, at: "2026-12-06T12:00:20.000Z", label: "at 1.0 s", images: ["f1.png"] },
        { verb: "check", agent, at: "2026-12-06T12:00:30.000Z", label: "quality check" },
      ],
      chat: {
        id: "c1",
        app: "claude-code",
        label: "Claude Code",
        state: "running",
        words: "Refining the camera easing now.",
        messages: [
          { id: "m1", from: "you", text: "Build a 3D turntable hero shot.", at: "2026-12-06T12:00:00.000Z" },
          { id: "m2", from: "agent", text: "Added the 3D arena and checked contrast.", at: "2026-12-06T12:00:45.000Z" },
        ],
      },
      record: {
        revision: 2,
        document: {
          id: "demo",
          name: "Demo",
          scenes: [
            {
              id: "s1",
              duration: 6,
              layers: [
                { id: "l1", type: "script", script: 'import * as THREE from "three";' },
                { id: "l2", type: "path", penSize: 3 },
              ],
            },
          ],
        },
      },
    };

    const timeline = buildChatTimeline(data, agent);
    assert.deepEqual(
      timeline.map((item) => item.kind),
      ["message", "work", "message", "note"],
      "Merges user message, grouped work steps, agent reply, and frame-pinned comment in chronological order without duplicating m1/N1",
    );
    const workGroup = timeline[1];
    assert.equal(workGroup.tag, "3D");
    assert.equal(workGroup.count, 3);
    assert.equal(workGroup.hasSee, true);
    assert.equal(workGroup.undoRev, 2);

    const statusRunning = chatAgentStatus(data, agent, null, Date.parse("2026-12-06T12:01:10.000Z"));
    assert.equal(statusRunning.appLabel, "Claude Code");
    assert.equal(statusRunning.status, "Working");
    assert.equal(statusRunning.canStop, true);

    const statusIdle = chatAgentStatus(
      { ...data, chat: { ...data.chat, state: "idle", words: "" } },
      { ...agent, lastAt: "2026-12-06T10:00:00.000Z" },
      null,
      Date.parse("2026-12-06T12:05:00.000Z"),
    );
    assert.equal(statusIdle.status, "Ready");
    assert.equal(statusIdle.canStop, false);
    assert.doesNotMatch(statusIdle.status, /Not connected/i);

    const chatHtml = renderToStaticMarkup(
      React.createElement(ChatView, { data, agent, now: Date.parse("2026-12-06T12:01:10.000Z") }),
    );
    assert.match(chatHtml, /Claude Code/);
    assert.match(chatHtml, /Stop/);
    assert.match(chatHtml, /Build a 3D turntable hero shot\./);
    assert.match(chatHtml, /\+2 steps/);
    assert.match(chatHtml, /0:04/);
    assert.match(chatHtml, /Refining the camera easing now\./);
    assert.match(chatHtml, /placeholder="Message Agent"/);
    assert.match(chatHtml, /Comment on frame/);
    assert.doesNotMatch(chatHtml, /Note for Agent|Leave a note|Not connected/);

    const voiceHtml = renderToStaticMarkup(
      React.createElement(Voice, { data, agent, now: Date.parse("2026-12-06T12:01:10.000Z"), scene: data.record.document.scenes[0], time: 1 }),
    );
    assert.match(voiceHtml, /Using:/);
    assert.match(voiceHtml, /3D scene, Hand-drawn/);

    const plainVoiceHtml = renderToStaticMarkup(
      React.createElement(Voice, {
        data: { ...data, record: { revision: 1, document: { id: "plain", scenes: [{ id: "s1", duration: 4, layers: [{ type: "rectangle" }] }] } } },
        agent,
        now: Date.parse("2026-12-06T12:01:10.000Z"),
        scene: { id: "s1", duration: 4, layers: [{ type: "rectangle" }] },
        time: 0,
      }),
    );
    assert.doesNotMatch(plainVoiceHtml, /Using:/);

    // Active render hides Using: and Undo so Cancel never clips or pushes off the right edge.
    const renderData = {
      ...data,
      renders: [{
        id: "R8",
        projectId: "demo",
        quality: "draft",
        format: "mp4",
        status: "inProgress",
        progress: 4159 / 8052,
        duration: 8052 / 30,
        fps: 30,
        startedAt: "2026-12-06T12:00:00.000Z",
      }],
    };
    const renderVoiceHtml = renderToStaticMarkup(
      React.createElement(Voice, { data: renderData, agent, now: Date.parse("2026-12-06T12:01:10.000Z"), scene: data.record.document.scenes[0], time: 1 }),
    );
    assert.match(renderVoiceHtml, /Rendering frame 4159 of 8052\./);
    assert.match(renderVoiceHtml, /Cancel/);
    assert.doesNotMatch(renderVoiceHtml, /Using:/);
    assert.doesNotMatch(renderVoiceHtml, /voice-tools|Undo/);

    // External MCP mode in ChatView: External MCP badge, Pause edits, expanded newest work group,
    // live breathing row, and honest MCP composer placeholder + queued cue.
    const mcpNow = Date.parse("2026-12-06T12:00:32.000Z");
    const mcpData = {
      projectId: "demo",
      agents: [{ id: "a1", name: "Agent", color: "#42c0b6", kind: "claude-code", projectId: "demo", lastAt: "2026-12-06T12:00:30.000Z" }],
      live: {
        latest: {
          a1: {
            agent: { id: "a1", name: "Agent", color: "#42c0b6", kind: "claude-code" },
            call: 5,
            phase: "done",
            verb: "edit",
            label: "building 3D scene arena",
            at: "2026-12-06T12:00:30.000Z",
          },
        },
      },
      agent: {
        turns: [{ id: "T1", edits: [{ before: 1, after: 2, ops: 3 }] }],
        notes: [{ id: "N9", text: "Make the camera orbit faster.", createdAt: "2026-12-06T12:00:31.000Z", status: "new" }],
      },
      calls: [
        { verb: "edit", agent: { id: "a1", name: "Agent", kind: "claude-code" }, at: "2026-12-06T12:00:10.000Z", label: "building 3D scene arena", rev: 2 },
        { verb: "look", agent: { id: "a1", name: "Agent", kind: "claude-code" }, at: "2026-12-06T12:00:20.000Z", label: "at 1.0 s", images: ["f1.png"] },
      ],
      record: data.record,
    };
    const mcpStatus = chatAgentStatus(mcpData, mcpData.agents[0], null, mcpNow);
    assert.equal(mcpStatus.connectionMode, "mcp");
    assert.equal(mcpStatus.appLabel, "Claude Code");
    assert.equal(mcpStatus.status, "Working");
    assert.equal(mcpStatus.canToggleHold, true);

    const mcpChatHtml = renderToStaticMarkup(
      React.createElement(ChatView, { data: mcpData, agent: mcpData.agents[0], now: mcpNow }),
    );
    assert.match(mcpChatHtml, /External MCP/);
    assert.match(mcpChatHtml, /Pause edits/);
    assert.match(mcpChatHtml, /aria-expanded="true"/, "newest MCP work group expands by default");
    assert.match(mcpChatHtml, /chat-mcp-live/, "recent MCP call shows live breathing row");
    assert.match(mcpChatHtml, /placeholder="Message Claude Code \(MCP\)"/);
    assert.match(mcpChatHtml, /Sent to Claude Code \(MCP\)\. It reads this on its next kino call\./);

    const mcpPausedHtml = renderToStaticMarkup(
      React.createElement(ChatView, { data: { ...mcpData, hold: { on: true } }, agent: mcpData.agents[0], now: mcpNow }),
    );
    assert.match(mcpPausedHtml, /Paused/);
    assert.match(mcpPausedHtml, /Resume edits/);

    // Signed-out and 0-agent states in ChatView: never falsely show green "Ready"; surface inline sign-in / setup bar.
    const plainProjectData = { projectId: "demo", agents: [], agent: { turns: [], notes: [] }, calls: [], record: data.record };
    const signedOutApps = [{ kind: "claude-code", label: "Claude Code", state: "signed-out", signIn: "claude auth login" }];
    const signedOutStatus = chatAgentStatus(plainProjectData, null, signedOutApps, mcpNow);
    assert.equal(signedOutStatus.status, "Sign in");
    assert.equal(signedOutStatus.statusKind, "signed-out");
    assert.equal(signedOutStatus.needsSignIn, true);
    assert.equal(signedOutStatus.appLabel, "Claude Code");

    const signedOutHtml = renderToStaticMarkup(
      React.createElement(ChatView, { data: plainProjectData, agent: null, initialApps: signedOutApps, now: mcpNow }),
    );
    assert.match(signedOutHtml, /chat-readiness-bar/);
    assert.match(signedOutHtml, /Claude Code is signed out\./);
    assert.match(signedOutHtml, /claude auth login/);
    assert.match(signedOutHtml, /Recheck/);

    const noAgentStatus = chatAgentStatus(plainProjectData, null, [], mcpNow);
    assert.equal(noAgentStatus.status, "No agent");
    assert.equal(noAgentStatus.statusKind, "missing");
    assert.equal(noAgentStatus.needsSetup, true);

    const noAgentHtml = renderToStaticMarkup(
      React.createElement(ChatView, { data: plainProjectData, agent: null, initialApps: [], onOpenAgentSettings: () => {}, now: mcpNow }),
    );
    assert.match(noAgentHtml, /No agent app installed\./);
    assert.match(noAgentHtml, /Set up agent/);

    // External MCP stays Connected/Working even if built-in CLI apps are signed out.
    const mcpWithSignedOutCli = chatAgentStatus(mcpData, mcpData.agents[0], signedOutApps, mcpNow);
    assert.equal(mcpWithSignedOutCli.connectionMode, "mcp");
    assert.equal(mcpWithSignedOutCli.status, "Working");
    assert.equal(mcpWithSignedOutCli.needsSignIn, false);
  } finally {
    await vite.close();
  }
});
