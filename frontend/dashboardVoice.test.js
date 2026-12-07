// Unit tests for Voice render-line key stability, smooth frame counter rendering,
// stage labels (queue/prepare/encode/verify/saving), first-open suppression, and Electron-safe render open.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

let vite;
let voiceMod;

before(async () => {
  vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  voiceMod = await vite.ssrLoadModule("/frontend/dashboard/voice.jsx");
});

after(async () => {
  await vite?.close();
});

test("voiceLineKey stays stable across render frame updates and changes on different jobs or states", () => {
  const { voiceLineKey } = voiceMod;
  const k1 = voiceLineKey({ state: "render", text: "Rendering frame 14400 of 16116.", render: { job: { id: "R13" } } });
  const k2 = voiceLineKey({ state: "render", text: "Rendering frame 14401 of 16116.", render: { job: { id: "R13" } } });
  const k3 = voiceLineKey({ state: "render", text: "Encoding video.", render: { job: { id: "R13" } } });
  const kOtherJob = voiceLineKey({ state: "render", text: "Rendering frame 1 of 120.", render: { job: { id: "R14" } } });
  const kWorking = voiceLineKey({ state: "working", text: "Edited the title." });

  assert.equal(k1, "render:R13");
  assert.equal(k1, k2, "frame count increments keep the same React key so .voice-line never flickers");
  assert.equal(k1, k3, "stage transitions on the same render job keep the same React key");
  assert.notEqual(k1, kOtherJob, "a new render job gets a distinct key");
  assert.equal(kWorking, "Edited the title.");
});

test("RenderVoiceText formats tabular-nums frame counts and stage sentences cleanly", () => {
  const { RenderVoiceText } = voiceMod;
  const frameHtml = renderToStaticMarkup(React.createElement(RenderVoiceText, {
    render: { job: { id: "R13", status: "inProgress", stage: "render" }, done: 14400, total: 16116, fraction: 0.89 },
    still: true,
  }));
  assert.ok(frameHtml.includes('class="voice-num">Rendering frame 14400 of 16116.</span>'));

  const encodeHtml = renderToStaticMarkup(React.createElement(RenderVoiceText, {
    render: { job: { id: "R13", status: "inProgress", stage: "encode" }, done: 16116, total: 16116, fraction: 1 },
    still: true,
  }));
  assert.ok(encodeHtml.includes("Encoding video."));

  const savingHtml = renderToStaticMarkup(React.createElement(RenderVoiceText, {
    render: { job: { id: "R13", status: "saving", stage: "saving" }, done: 16116, total: 16116, fraction: 1 },
    still: true,
  }));
  assert.ok(savingHtml.includes("Saving render."));
});

test("Voice suppresses first-open noise, hides Cancel while saving, and renders Open as a button (never target=_blank)", () => {
  const { Voice } = voiceMod;
  const NOW = Date.parse("2026-12-06T12:00:00Z");

  // In first-open mode while chat is starting/running, Voice stays hidden so PromptBox owns the conversation.
  const firstOpenHtml = renderToStaticMarkup(React.createElement(Voice, {
    data: { projectId: null, chatNew: { id: "c1", state: "running", words: "Planning..." }, calls: [], agents: [], renders: [] },
    agent: null,
    now: NOW,
    scene: null,
    time: 0,
    still: true,
    onRun: () => {},
  }));
  assert.ok(firstOpenHtml.includes('class="voice is-empty"'));
  assert.equal(firstOpenHtml.includes("Starting your agent"), false);

  // During saving stage, Voice shows "Saving render." and omits the Cancel button.
  const visualDoc = { scenes: [{ id: "s1", layers: [{ id: "l1", type: "text" }] }] };
  const savingHtml = renderToStaticMarkup(React.createElement(Voice, {
    data: {
      projectId: "p1",
      record: { document: visualDoc, revision: 2 },
      calls: [],
      agents: [],
      renders: [{ id: "R13", projectId: "p1", status: "saving", stage: "saving", format: "mp4", progress: 1, startedAt: new Date(NOW - 5000).toISOString() }],
    },
    agent: null,
    now: NOW,
    scene: visualDoc.scenes[0],
    time: 0,
    still: true,
    onRun: () => {},
    onCancelRender: () => {},
  }));
  assert.ok(savingHtml.includes("Saving render."));
  assert.equal(savingHtml.includes(">Cancel<"), false, "Cancel is hidden once render enters saving");

  // Finished render Open action is a <button> (safe in Electron), never <a target="_blank">.
  const readyHtml = renderToStaticMarkup(React.createElement(Voice, {
    data: {
      projectId: "p1",
      record: { document: visualDoc, revision: 2 },
      calls: [],
      agents: [],
      renders: [{ id: "R13", projectId: "p1", status: "done", quality: "final", format: "mp4", width: 1920, height: 1080, duration: 10, size: 5_000_000, finishedAt: new Date(NOW - 2000).toISOString() }],
    },
    agent: null,
    now: NOW,
    scene: visualDoc.scenes[0],
    time: 0,
    still: true,
    onRun: () => {},
  }));
  assert.ok(readyHtml.includes("<button") && readyHtml.includes(">Open</button>"));
  assert.equal(readyHtml.includes('target="_blank"'), false, "Voice must never render target=_blank for finished renders");
});
