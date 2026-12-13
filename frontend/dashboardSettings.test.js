// Unit tests for empty-screen PromptBox starters, Settings > Agents built-in app status and
// collapsed external MCP disclosure, and chat-first copy across Stops, Approvals and Tries.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";
import { APPROVAL_KINDS as SCHEMA_APPROVALS, STOP_KINDS as SCHEMA_STOPS, VIDEO_ENCODERS, VIDEO_QUALITIES } from "../engine/settings.js";
import { APPROVAL_KINDS, APPROVAL_WORDS, STOP_KINDS, STOP_WORDS, VIDEO_ENCODER_WORDS, VIDEO_QUALITY_WORDS } from "./dashboard/words.js";

let vite;
let promptBoxMod;
let firstOpenMod;
let bootMod;
let briefMod;
let settingsMod;
let stopsMod;
let screensMod;
let triesMod;

before(async () => {
  vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  [promptBoxMod, firstOpenMod, bootMod, briefMod, settingsMod, stopsMod, screensMod, triesMod] = await Promise.all([
    vite.ssrLoadModule("/frontend/dashboard/promptBox.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/FirstOpenCanvas.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/bootScreen.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/briefPage.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/settings.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/stops.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/screens.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/tries.jsx"),
  ]);
});

after(async () => {
  await vite?.close();
});

test("PromptBox studio starters prefill, switch cleanly and append to existing text", () => {
  const { STUDIO_STARTERS, applyStarter } = promptBoxMod;
  assert.deepEqual(
    STUDIO_STARTERS.map((entry) => entry.label),
    ["3D scene", "Hand-drawn", "Screen recording", "Subject cut-out", "Rive animation"],
  );
  const first = STUDIO_STARTERS[0].prompt;
  const second = STUDIO_STARTERS[1].prompt;
  assert.equal(applyStarter("", first), first);
  assert.equal(applyStarter("   ", first), first);
  assert.equal(applyStarter(first, second), second);
  assert.equal(applyStarter("Launch trailer for my app.", first), `Launch trailer for my app. ${first}`);
});

test("PromptBox renders studio starter chips, running kinetic signal, and omits kino setup even when setup=true", () => {
  const { PromptBox, STUDIO_STARTERS } = promptBoxMod;
  const idleHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    setting: "",
    setup: true,
    onSend: () => {},
    onStop: () => {},
  }));
  for (const starter of STUDIO_STARTERS) {
    assert.ok(idleHtml.includes(starter.label), `missing starter chip: ${starter.label}`);
  }
  assert.equal(idleHtml.includes("kino setup"), false, "PromptBox must not show kino setup");
  assert.equal(idleHtml.includes("pb-setup"), false, "PromptBox must not render pb-setup button");

  const runningHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: { state: "running", label: "Claude Code", words: "Building the 3D arena.", messages: [{ id: "m1", from: "you", text: "Make a 3D intro" }] },
    setting: "",
    setup: true,
    onSend: () => {},
    onStop: () => {},
  }));
  assert.ok(runningHtml.includes("pb-signal") && runningHtml.includes("is-running"), "running PromptBox shows kinetic signal indicator");
  assert.ok(runningHtml.includes("Building the 3D arena."), "running PromptBox shows live words");
});

test("installedAppRows formats ready, signed-out, missing, unknown and loading states for all three agent apps", () => {
  const { installedAppRows } = settingsMod;
  const checking = installedAppRows(null);
  assert.deepEqual(checking.map((row) => [row.label, row.tone, row.status]), [
    ["Claude Code", "checking", "Checking…"],
    ["Codex", "checking", "Checking…"],
    ["Antigravity", "checking", "Checking…"],
  ]);

  const live = installedAppRows([
    { kind: "claude-code", label: "Claude Code", state: "ready", version: "2.1", signIn: "claude auth login" },
    { kind: "codex", label: "Codex", state: "signed-out", version: "0.169.0", signIn: "codex login" },
    { kind: "agy", label: "Antigravity", state: "missing", version: null, signIn: "agy" },
  ]);
  assert.deepEqual(live, [
    { kind: "claude-code", label: "Claude Code", tone: "ready", status: "Ready 2.1", hint: "" },
    { kind: "codex", label: "Codex", tone: "signed-out", status: "Sign in", hint: "codex login" },
    { kind: "agy", label: "Antigravity", tone: "missing", status: "Not installed", hint: "" },
  ]);
});

test("SettingsScreen leads with built-in agent apps, omits empty MCP placeholder, and collapses external MCP by default", () => {
  const { SettingsScreen } = settingsMod;
  const data = {
    agents: [],
    calls: [],
    storage: { dataDirectory: "/tmp/kino-test" },
    settings: {
      agents: { app: "", tools: "kino" },
      channels: false,
      sounds: { search: false, freesoundKey: "" },
      approvals: { "final-render": "ask", "large-import": "ask", "share-link": "ask" },
      limits: { finalRenderFrames: 600, importMegabytes: 200 },
      exports: { format: "mp4", fps: 30, videoQuality: "standard", videoEncoder: "auto", folder: "" },
      compute: { graphics: "auto", framesAtOnce: "auto", keepFreePercent: 20, draftWidth: 640, frameCacheMegabytes: 512, renderCacheMegabytes: 1024, previewCacheMegabytes: 2048, previewCache: true },
      notify: { quiet: false },
    },
  };
  const html = renderToStaticMarkup(React.createElement(SettingsScreen, {
    data,
    onSave: async () => {},
    onClearCache: async () => ({}),
    onClearRenderCache: async () => ({}),
    notificationState: "default",
    onAskNotifications: async () => {},
    now: Date.parse("2026-12-06T12:00:00Z"),
  }));
  assert.equal(html.includes("No agent has called kino yet"), false, "empty MCP placeholder must be omitted");
  assert.ok(html.includes("Agent app kino starts"), "built-in agent picker is up front");
  assert.ok(html.includes("Installed agent apps"), "installed agent apps status list is rendered");
  assert.ok(html.includes("Recheck"), "Recheck button is rendered");
  assert.ok(html.includes("Connect an external agent (MCP)"), "external MCP disclosure button is rendered");
  assert.ok(html.includes('aria-expanded="false"'), "external MCP disclosure starts closed");
  assert.equal(html.includes("kino setup"), false, "external kino setup stays collapsed by default");
  assert.equal(html.includes("npm run mcpb:pack"), false, "Claude Desktop build command stays collapsed by default");
  assert.equal(html.includes("set-channels"), false, "dev channels toggle stays collapsed by default");
});

test("Stops, Approvals and Tries use natural chat-first copy", () => {
  const { StopCard } = stopsMod;
  const { ApprovalCard } = screensMod;
  const { TryScreen } = triesMod;

  const stopBoardHtml = renderToStaticMarkup(React.createElement(StopCard, {
    round: { id: "C1", kind: "board", rev: 2, ask: "Check the shots", askedAt: "2026-12-06T12:00:00Z" },
    document: { scenes: [] },
    projectId: "p1",
    note: { mode: "notes", text: "" },
    onNote: () => {},
    onPress: () => {},
  }));
  assert.ok(stopBoardHtml.includes('placeholder="Message Agent"'), "board stop uses Message Agent placeholder");

  const stopRoughHtml = renderToStaticMarkup(React.createElement(StopCard, {
    round: { id: "C2", kind: "rough", rev: 3, ask: "Rough cut ready", askedAt: "2026-12-06T12:00:00Z" },
    document: { scenes: [] },
    projectId: "p1",
    note: { mode: "notes", text: "" },
    onNote: () => {},
    onPress: () => {},
  }));
  assert.ok(stopRoughHtml.includes('placeholder="Message. Enter approves with it"'), "rough stop uses Message placeholder");

  const approvalHtml = renderToStaticMarkup(React.createElement(ApprovalCard, {
    approval: { id: "A1", kind: "final-render", status: "pending", summary: "Render 600 frames", createdAt: "2026-12-06T12:00:00Z" },
    onAnswer: () => {},
    note: "",
    onNote: () => {},
    now: Date.parse("2026-12-06T12:01:00Z"),
  }));
  assert.ok(approvalHtml.includes('placeholder="Add a message for Agent"'), "approval card uses Add a message for Agent");

  const tryHtml = renderToStaticMarkup(React.createElement(TryScreen, {
    projectId: "p1",
    tries: {
      rounds: [{
        id: "T1",
        status: "waiting",
        question: "Which look works best?",
        from: 0,
        to: 2,
        at: 1,
        options: [
          { letter: "A", name: "Clean", ready: true, file: "a.mp4" },
          { letter: "B", name: "Bold", ready: true, file: "b.mp4" },
        ],
      }],
    },
    onAnswer: () => {},
  }));
  assert.ok(tryHtml.includes("Message for Agent, sent with your answer"), "tries ask input uses chat-first label");
});

test("PromptBox readiness states, staged media chips, FirstOpenCanvas, BootScreen, Projects empty state, and BriefScreen empty facts", () => {
  const { PromptBox, readinessState } = promptBoxMod;
  const { FirstOpenCanvas } = firstOpenMod;
  const { BootScreen } = bootMod;
  const { BriefScreen } = briefMod;
  const { ProjectsScreen } = screensMod;

  assert.equal(readinessState(null).kind, "checking");
  assert.equal(readinessState([]).kind, "none");
  assert.equal(readinessState([{ kind: "claude-code", label: "Claude Code", state: "signed-out", signIn: "claude auth login" }]).kind, "signed-out");
  assert.equal(readinessState([{ kind: "claude-code", label: "Claude Code", state: "ready" }]).kind, "ready");

  const noneHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    initialApps: [],
    onOpenMcpSettings: () => {},
    onSend: () => {},
    onStop: () => {},
  }));
  assert.ok(noneHtml.includes("Connect external agent (MCP)"), "0-installed state offers MCP settings shortcut");
  assert.ok(noneHtml.includes("Recheck"), "0-installed state offers Recheck");
  assert.equal(noneHtml.includes("kino setup"), false);

  const signedOutHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    initialApps: [{ kind: "claude-code", label: "Claude Code", state: "signed-out", signIn: "claude auth login" }],
    initialTools: { ffmpeg: { ok: false } },
    stagedMedia: [{ id: "m1", name: "demo.mp4", mime: "video/mp4", width: 1920, height: 1080, duration: 5.2, src: "/api/media/m1" }],
    onAttachFiles: () => {},
    onSend: () => {},
    onStop: () => {},
  }));
  assert.ok(signedOutHtml.includes("Sign in to Claude Code:"), "signed-out row prompts sign-in");
  assert.ok(signedOutHtml.includes("claude auth login"), "signed-out row includes copyable command");
  assert.ok(signedOutHtml.includes("brew install ffmpeg"), "missing FFmpeg shows install command");
  assert.ok(signedOutHtml.includes("demo.mp4"), "staged media chip renders filename");
  assert.equal(signedOutHtml.includes(" · "), false, "staged media chip must not use dot-separated metadata");
  assert.ok(signedOutHtml.includes("Attach"), "PromptBox includes Attach control");

  const gateHtml = renderToStaticMarkup(React.createElement(FirstOpenCanvas, {
    data: { projectId: null, projects: [], settings: { exports: { aspect: "16:9", resolution: "1080p", fps: 30 }, agents: { app: "" } } },
    onSend: () => {},
    onStop: () => {},
  }));
  const gateText = gateHtml.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ");
  assert.ok(gateHtml.includes("stage-backdrop"), "First-Open canvas renders ambient StageBackdrop");
  assert.ok(gateHtml.includes("stage-hero-svg"), "First-Open canvas renders custom hero SVG lettering");
  assert.equal(gateHtml.includes("chrome-loop-stage"), false, "First-Open canvas removes idle ChromeLoop3D stage");
  assert.equal(gateHtml.includes("chrome-loop-3d"), false, "First-Open canvas removes idle ChromeLoop3D WebGL mount");
  assert.ok(gateHtml.includes("pb-format-trigger"), "First-Open composer renders interactive Format picker trigger");
  assert.ok(gateHtml.includes("pb-fps-trigger"), "First-Open composer renders interactive FPS picker trigger");
  assert.ok(gateText.includes("16:9"), "First-Open Format picker shows active aspect ratio");
  assert.match(gateText, /\b30\s*fps\b/i, "First-Open FPS picker shows active frame rate");
  assert.equal(gateHtml.includes("chrome-loop-orbit"), false, "First-Open canvas must not render banned .chrome-loop-orbit");
  assert.equal(gateHtml.includes("chrome-loop-sheen"), false, "First-Open canvas must not render banned .chrome-loop-sheen");
  assert.equal(gateHtml.includes("pb-spec"), false, "First-Open composer must not render dead .pb-spec span");
  assert.equal(gateHtml.includes("first-open-foot"), false, "First-Open canvas must not render .first-open-foot");
  assert.equal(gateHtml.includes(" · "), false, "First-Open canvas must not render dot-separated metadata strings");

  const newVideoHtml = renderToStaticMarkup(React.createElement(FirstOpenCanvas, {
    data: {
      projectId: "p-new",
      projects: [{ id: "p-new", name: "New video" }],
      record: { document: { name: "New video", fps: 60, scenes: [{ id: "s1", width: 1080, height: 1920, layers: [] }] } },
      settings: { exports: { aspect: "16:9", resolution: "1080p", fps: 30 }, agents: { app: "" } },
    },
    onSend: () => {},
    onStop: () => {},
  }));
  const newVideoText = newVideoHtml.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ");
  assert.ok(newVideoHtml.includes("stage-hero-svg"), 'default "New video" project keeps edition hero SVG');
  assert.ok(newVideoText.includes("9:16"), "empty project initializes Format picker from scene dimensions");
  assert.match(newVideoText, /\b60\s*fps\b/i, "empty project initializes FPS picker from document fps");

  const bootLoadingHtml = renderToStaticMarkup(React.createElement(BootScreen, { status: "Loading workspace" }));
  assert.ok(bootLoadingHtml.includes("Loading workspace") && bootLoadingHtml.includes("boot-rail"));
  const bootErrHtml = renderToStaticMarkup(React.createElement(BootScreen, { error: "Could not connect", onRetry: () => {} }));
  assert.ok(bootErrHtml.includes("Could not connect") && bootErrHtml.includes("Retry"));

  const emptyProjectsHtml = renderToStaticMarkup(React.createElement(ProjectsScreen, {
    data: { projectId: null, projects: [], crew: { members: [] } },
    cursor: 0,
    onCursor: () => {},
    onOpen: () => {},
    onNewVideo: () => {},
    onDuplicate: () => {},
    onArchive: () => {},
    onRestore: () => {},
    onBack: () => {},
  }));
  assert.ok(emptyProjectsHtml.includes("New video"), "0-project screen renders New video");
  assert.equal(emptyProjectsHtml.includes("Find a project"), false, "0-project screen hides lonely search bar");

  const emptyBriefHtml = renderToStaticMarkup(React.createElement(BriefScreen, {
    data: { projectId: "p1", agent: { plan: null, stops: { rounds: [] } }, renders: [] },
    brief: { lines: [], empty: "no brief: kino will ask once you start", replies: 0 },
    document: { scenes: [{ id: "s1", width: 1920, height: 1080, duration: 4, layers: [] }] },
    onNote: () => {},
    onAddFiles: () => {},
    onReopen: () => {},
    onKeepAsking: () => {},
    onCancelRender: () => {},
  }));
  assert.ok(emptyBriefHtml.includes("kino will ask"), "BriefScreen keeps kino lowercase");
  assert.equal(emptyBriefHtml.includes("4 s"), false, "BriefScreen omits 4 s on empty 0-layer project");
  assert.equal(emptyBriefHtml.includes("16:9"), false, "BriefScreen omits 16:9 on empty 0-layer project");
});

test("Strengthened onboarding: 0-agent install links, outdated FFmpeg upgrade, focus attention, and Settings local tools", () => {
  const { PromptBox, needsReadinessAttention } = promptBoxMod;
  const { localToolRows } = settingsMod;

  assert.equal(needsReadinessAttention(null, null), false);
  assert.equal(needsReadinessAttention([], { ffmpeg: { ok: true } }), true);
  assert.equal(needsReadinessAttention([{ kind: "claude-code", state: "signed-out" }], { ffmpeg: { ok: true } }), true);
  assert.equal(needsReadinessAttention([{ kind: "claude-code", state: "ready" }], { ffmpeg: { ok: false } }), true);
  assert.equal(needsReadinessAttention([{ kind: "claude-code", state: "ready" }], { ffmpeg: { ok: true }, ffprobe: { ok: true }, recorder: { screenPermission: true } }), false);

  const noneHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    initialApps: [],
    onOpenMcpSettings: () => {},
    onSend: () => {},
    onStop: () => {},
  }));
  assert.ok(noneHtml.includes("No agent"), "0-agent composer rail shows clear No agent chip");
  assert.ok(noneHtml.includes("Get Claude Code") && noneHtml.includes("Get Codex") && noneHtml.includes("Get Antigravity"), "0-agent card links all three agent installs");

  const outdatedHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    initialApps: [{ kind: "claude-code", label: "Claude Code", state: "ready" }],
    initialTools: { platform: "darwin", ffmpeg: { ok: false, installed: true, version: "4.4", missingFilters: ["-fps_mode"] } },
    onSend: () => {},
    onStop: () => {},
  }));
  assert.ok(outdatedHtml.includes("brew upgrade ffmpeg"), "outdated FFmpeg suggests upgrade command");
  assert.ok(outdatedHtml.includes("Recheck"), "FFmpeg warning includes Recheck action");

  const rows = localToolRows({
    platform: "darwin",
    ffmpeg: { ok: false, installed: true, version: "4.4", missingFilters: ["scdet"], reason: "FFmpeg 4.4 is missing scdet" },
    ffprobe: { ok: true, version: "4.4" },
    gifski: { ok: false, version: null },
    recorder: { supported: true, helper: true, screenPermission: false },
  });
  assert.deepEqual(rows.map((row) => [row.id, row.tone, row.command]), [
    ["ffmpeg", "signed-out", "brew upgrade ffmpeg"],
    ["ffprobe", "ready", ""],
    ["gifski", "missing", "brew install gifski"],
    ["screen-recording", "signed-out", ""],
  ]);
});

test("every word list the settings screen shows names exactly the schema's choices (engine/settings.js)", () => {
  assert.deepEqual(Object.keys(APPROVAL_WORDS), Object.keys(SCHEMA_APPROVALS));
  assert.deepEqual(APPROVAL_KINDS, Object.keys(SCHEMA_APPROVALS));
  assert.deepEqual(Object.keys(VIDEO_ENCODER_WORDS).sort(), VIDEO_ENCODERS.filter((name) => name !== "auto").sort());
  assert.deepEqual(Object.keys(VIDEO_QUALITY_WORDS), [...VIDEO_QUALITIES]);
  assert.equal(STOP_KINDS, SCHEMA_STOPS);
  assert.deepEqual(Object.keys(STOP_WORDS), [...SCHEMA_STOPS]);
});
