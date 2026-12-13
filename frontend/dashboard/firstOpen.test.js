// Focused unit tests for StageBackdrop, FirstOpenCanvas, and all 5 Tahoe glass PromptBox docks.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const READY_APPS = [
  { kind: "claude", label: "Claude Code", state: "ready", signIn: "claude login" },
  { kind: "codex", label: "Codex", state: "ready", signIn: "codex login" },
];

let vite;
let stageMod;
let firstOpenMod;
let promptMod;

before(async () => {
  vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  stageMod = await vite.ssrLoadModule("/frontend/dashboard/StageBackdrop.jsx");
  firstOpenMod = await vite.ssrLoadModule("/frontend/dashboard/FirstOpenCanvas.jsx");
  promptMod = await vite.ssrLoadModule("/frontend/dashboard/promptBox.jsx");
});

after(async () => {
  await vite?.close();
});

test("StageBackdrop pure guards enforce scrim bounds, zero-CPU pause rules, and <=10px parallax", () => {
  const { clampScrimOpacity, shouldPlayStageVideo, computeParallaxTransform } = stageMod;

  assert.equal(clampScrimOpacity(-10), 0);
  assert.equal(clampScrimOpacity(22), 22);
  assert.equal(clampScrimOpacity(95), 70);
  assert.equal(clampScrimOpacity(undefined, 30), 30);

  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", stageMotion: "ambient", videoUrl: "/api/stage-themes/rain-glass/loop.mp4" }), true);
  assert.equal(shouldPlayStageVideo({ stageMode: "plain", stageMotion: "ambient", videoUrl: "/a.mp4" }), false);
  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", stageMotion: "still", videoUrl: "/a.mp4" }), false);
  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", still: true, videoUrl: "/a.mp4" }), false);
  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", hidden: true, videoUrl: "/a.mp4" }), false);
  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", reducedMotion: true, videoUrl: "/a.mp4" }), false);
  assert.equal(shouldPlayStageVideo({ stageMode: "rotate", videoUrl: "" }), false);

  assert.equal(computeParallaxTransform(1, -1, false), "translate3d(0px, 0px, 0)");
  assert.equal(computeParallaxTransform(2, -2, true), "translate3d(-10px, 10px, 0) scale(1.03)");
});

test("StageBackdrop omits video in plain, still, hidden, and reduced-motion modes", () => {
  const { StageBackdrop } = stageMod;
  const edition = firstOpenMod.FALLBACK_STAGE_THEMES[0];

  const liveHtml = renderToStaticMarkup(React.createElement(StageBackdrop, {
    edition,
    stageMode: "rotate",
    stageMotion: "ambient",
    scrimOpacity: 34,
  }));
  assert.match(liveHtml, /<video /);
  assert.match(liveHtml, /--stage-scrim:0\.34/);

  for (const overrides of [
    { stageMode: "plain" },
    { stageMotion: "still" },
    { still: true },
    { hidden: true },
    { reducedMotion: true },
  ]) {
    const html = renderToStaticMarkup(React.createElement(StageBackdrop, { edition, ...overrides }));
    assert.doesNotMatch(html, /<video /, `expected no <video> for ${JSON.stringify(overrides)}`);
  }
});

test("FirstOpenCanvas edition rotation never repeats immediately, respects pinned/plain/disabled, and unlocks easter eggs", () => {
  const { FALLBACK_STAGE_THEMES, selectStageEdition, nextStageEdition, matchSecretPhrase } = firstOpenMod;

  assert.equal(selectStageEdition({ stageMode: "plain" }), null);

  const pinned = selectStageEdition({ stageMode: "pinned", pinnedStageId: "mist-pine" });
  assert.equal(pinned?.id, "mist-pine");

  const rotated = selectStageEdition({ stageMode: "rotate", lastId: "rain-glass", visitCount: 0 });
  assert.ok(rotated && rotated.id !== "rain-glass");

  const afterCycle = nextStageEdition(FALLBACK_STAGE_THEMES, "rain-glass");
  assert.ok(afterCycle && afterCycle.id !== "rain-glass");

  const filtered = selectStageEdition({
    stageMode: "rotate",
    disabledStages: FALLBACK_STAGE_THEMES.filter((t) => !t.easterEgg && t.id !== "horizon").map((t) => t.id),
  });
  assert.equal(filtered?.id, "horizon");

  const lateNight = selectStageEdition({ stageMode: "rotate", hour: 3, visitCount: 4, easterEggs: true });
  assert.equal(lateNight?.id, "late-night-cut");

  const noEgg = selectStageEdition({ stageMode: "rotate", hour: 3, visitCount: 4, easterEggs: false });
  assert.notEqual(noEgg?.id, "late-night-cut");

  assert.equal(matchSecretPhrase("hey get in the timeline now"), "angel-hour");
  assert.equal(matchSecretPhrase("feeling locked in tonight"), "late-night-cut");
  assert.equal(matchSecretPhrase("making a 3am edit"), "late-night-cut");
  assert.equal(matchSecretPhrase("product demo"), null);
});

test("FirstOpenCanvas omits ChromeLoop3D, renders hero SVG and left alignment, and never puts kino in hero", () => {
  const { FirstOpenCanvas, FALLBACK_STAGE_THEMES } = firstOpenMod;

  for (const theme of FALLBACK_STAGE_THEMES) {
    assert.doesNotMatch(theme.tagline.toLowerCase(), /\bkino\b/, `hero tagline for ${theme.id} must not contain kino`);
    assert.ok(!theme.tagline.includes("\u2014"), `no em dash in ${theme.id}`);
  }

  const mistHtml = renderToStaticMarkup(React.createElement(FirstOpenCanvas, {
    data: { settings: { appearance: { stageMode: "pinned", pinnedStageId: "mist-pine", dockLayout: "tahoe-glass", scrimOpacity: 25 } } },
    stageThemes: FALLBACK_STAGE_THEMES,
    still: true,
    onSend: async () => {},
    onStop: () => {},
  }));
  assert.doesNotMatch(mistHtml, /chrome-loop-stage|ChromeLoop3D/);
  assert.match(mistHtml, /stage-hero-svg/);
  assert.match(mistHtml, /data-align="left"/);
  assert.match(mistHtml, /cut starts here\./);
  assert.ok(!mistHtml.includes("\u2014"));

  const plainHtml = renderToStaticMarkup(React.createElement(FirstOpenCanvas, {
    data: { settings: { appearance: { stageMode: "plain", dockLayout: "sculpted-cradle" } } },
    still: true,
    onSend: async () => {},
    onStop: () => {},
  }));
  assert.match(plainHtml, /is-plain/);
  assert.doesNotMatch(plainHtml, /stage-hero-svg/);
  assert.match(plainHtml, /<h1 class="gate-title">/);
});

test("PromptBox renders all 5 D03 Tahoe glass dock layouts with 3-bar kinetic signal mark and clean launch buttons", () => {
  const { PromptBox, resolveSendLabel } = promptMod;

  assert.equal(resolveSendLabel("tahoe-glass", "Make it →"), "Make it");
  assert.equal(resolveSendLabel("split-islands", "✦ Roll ▶"), "Roll");
  assert.equal(resolveSendLabel("sculpted-cradle", ""), "Go");
  assert.equal(resolveSendLabel("two-tier-console", ""), "Start");
  assert.equal(resolveSendLabel("whisper-rail", ""), "Roll");

  const expectedByDock = {
    "tahoe-glass": /pb-dock-tahoe-glass/,
    "split-islands": /pb-split-wrap/,
    "two-tier-console": /pb-two-tier/,
    "sculpted-cradle": /pb-cradle/,
    "whisper-rail": /pb-dock-whisper-rail/,
  };

  for (const [dockLayout, pattern] of Object.entries(expectedByDock)) {
    const html = renderToStaticMarkup(React.createElement(PromptBox, {
      chat: null,
      still: true,
      dockLayout,
      initialApps: READY_APPS,
      initialTools: {},
      onAttachFiles: () => {},
      onSend: async () => {},
      onStop: () => {},
    }));
    assert.match(html, new RegExp(`data-dock="${dockLayout}"`), `sets data-dock for ${dockLayout}`);
    assert.match(html, pattern, `renders structure for ${dockLayout}`);
    assert.match(html, /class="pb-signal is-ready"/, `renders 3-bar kinetic signal SVG in ${dockLayout}`);
    assert.doesNotMatch(html, /class="pb-dot"/, `never renders circular pb-dot in ${dockLayout}`);
    const sendLabelMatch = html.match(/<span class="pb-send-label">([^<]+)<\/span>/);
    assert.ok(sendLabelMatch, `renders pb-send-label in ${dockLayout}`);
    assert.doesNotMatch(sendLabelMatch[1], /[\u2190-\u21ff\u25b2-\u25c5\u2726-\u2728]/, `no arrows/triangles/sparkles on send label in ${dockLayout}`);
    assert.ok(!html.includes("\u2014"), `no em dashes in ${dockLayout}`);
  }

  const cradleHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    still: true,
    dockLayout: "sculpted-cradle",
    initialApps: READY_APPS,
    initialTools: {},
    onSend: async () => {},
    onStop: () => {},
  }));
  assert.match(cradleHtml, /pb-send-kbd/);

  const splitHtml = renderToStaticMarkup(React.createElement(PromptBox, {
    chat: null,
    still: true,
    dockLayout: "split-islands",
    initialApps: READY_APPS,
    initialTools: {},
    onSend: async () => {},
    onStop: () => {},
  }));
  assert.match(splitHtml, /pb-send-slit/);
});
