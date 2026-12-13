// Unit tests for Settings -> Appearance (AppearanceSettings.jsx), Stage Theme pack API helpers,
// and SettingsScreen integration.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

let vite;
let appearanceMod;
let settingsMod;
let apiMod;

before(async () => {
  vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  [appearanceMod, settingsMod, apiMod] = await Promise.all([
    vite.ssrLoadModule("/frontend/dashboard/AppearanceSettings.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/settings.jsx"),
    vite.ssrLoadModule("/frontend/dashboard/api.js"),
  ]);
});

after(async () => {
  await vite?.close();
});

test("normalizeAppearance applies safe defaults and clamps scrimOpacity to 0..70", () => {
  const { normalizeAppearance, APPEARANCE_DEFAULTS } = appearanceMod;
  assert.deepEqual(normalizeAppearance(null), APPEARANCE_DEFAULTS);
  assert.deepEqual(normalizeAppearance({
    dockLayout: "split-islands",
    stageMode: "pinned",
    pinnedStageId: "mist-pine",
    scrimOpacity: 95,
    stageMotion: "still",
    easterEggs: false,
    unlockedStages: ["angel-hour", 42],
    disabledStages: ["concrete"],
  }), {
    dockLayout: "split-islands",
    stageMode: "pinned",
    pinnedStageId: "mist-pine",
    scrimOpacity: 70,
    stageMotion: "still",
    easterEggs: false,
    unlockedStages: ["angel-hour"],
    disabledStages: ["concrete"],
  });
  assert.equal(normalizeAppearance({ scrimOpacity: -12 }).scrimOpacity, 0);
  assert.equal(normalizeAppearance({ dockLayout: "unknown-dock" }).dockLayout, "tahoe-glass");
  assert.equal(normalizeAppearance({ stageMode: "invalid" }).stageMode, "rotate");
});

test("readThemeChoice and applyThemeChoice switch dark, light, and system cleanly", () => {
  const { readThemeChoice, applyThemeChoice } = appearanceMod;
  const store = new Map();
  const storage = {
    getItem: (key) => store.get(key) ?? null,
    setItem: (key, value) => store.set(key, value),
  };
  const doc = { documentElement: { dataset: {} } };

  assert.equal(readThemeChoice(storage), "system");
  assert.equal(applyThemeChoice("light", { doc, storage, still: true }), "light");
  assert.equal(doc.documentElement.dataset.theme, "light");
  assert.equal(readThemeChoice(storage), "light");

  assert.equal(applyThemeChoice("dark", { doc, storage, still: true }), "dark");
  assert.equal(doc.documentElement.dataset.theme, "dark");
  assert.equal(readThemeChoice(storage), "dark");

  applyThemeChoice("system", { doc, storage, still: true });
  assert.equal(readThemeChoice(storage), "system");
  assert.ok(["dark", "light"].includes(doc.documentElement.dataset.theme));
});

test("normalizeThemePayload supports pack-backend schema and safe asset URLs", () => {
  const { normalizeThemePayload } = appearanceMod;
  const { stageThemeAssetUrl, listStageThemes, stageThemeRegistry, installStageThemeFolder, installStageThemePack, uninstallStageTheme } = apiMod;

  assert.equal(stageThemeAssetUrl("rain-glass", "poster.webp"), "/api/stage-themes/rain-glass/poster.webp");
  assert.equal(typeof listStageThemes, "function");
  assert.equal(typeof stageThemeRegistry, "function");
  assert.equal(typeof installStageThemeFolder, "function");
  assert.equal(typeof installStageThemePack, "function");
  assert.equal(typeof uninstallStageTheme, "function");

  const normalized = normalizeThemePayload({
    themes: [
      {
        id: "rain-glass",
        name: "Rain Glass",
        tagline: "what's the edit?",
        alignment: "center",
        builtin: true,
        sizeBytes: 1_200_000,
        urls: { poster: "/api/stage-themes/rain-glass/poster.webp", hero: "/api/stage-themes/rain-glass/hero.svg" },
      },
      {
        id: "custom-pack",
        name: "Custom Pack",
        tagline: "quiet neon fog",
        alignment: "left",
        builtin: false,
        sizeBytes: 850_000,
      },
    ],
  });
  assert.equal(normalized.themes.length, 2);
  assert.equal(normalized.themes[0].posterUrl, "/api/stage-themes/rain-glass/poster.webp");
  assert.equal(normalized.themes[1].alignment, "left");
  assert.equal(normalized.themes[1].builtin, false);
  assert.equal(normalized.themes[1].heroUrl, "/api/stage-themes/custom-pack/hero.svg");
});

test("AppearanceSettings renders Theme, all 5 Dock Layouts, Dark layer slider, Live Preview, and Stage Packs manager", () => {
  const { AppearanceSettings, DOCK_LAYOUT_OPTIONS } = appearanceMod;
  const themes = [
    {
      id: "rain-glass",
      name: "Rain Glass",
      tagline: "what's the edit?",
      alignment: "center",
      builtin: true,
      installed: true,
      easterEgg: false,
      sizeBytes: 1_240_000,
      posterUrl: "/api/stage-themes/rain-glass/poster.webp",
      heroUrl: "/api/stage-themes/rain-glass/hero.svg",
    },
    {
      id: "mist-pine",
      name: "Mist Pine",
      tagline: "cut starts here.",
      alignment: "left",
      builtin: true,
      installed: true,
      easterEgg: false,
      sizeBytes: 1_310_000,
      posterUrl: "/api/stage-themes/mist-pine/poster.webp",
      heroUrl: "/api/stage-themes/mist-pine/hero.svg",
    },
    {
      id: "user-cobalt",
      name: "Cobalt Studio",
      tagline: "night glass study",
      alignment: "center",
      builtin: false,
      installed: true,
      easterEgg: false,
      sizeBytes: 940_000,
      posterUrl: "/api/stage-themes/user-cobalt/poster.webp",
      heroUrl: "/api/stage-themes/user-cobalt/hero.svg",
    },
  ];
  const html = renderToStaticMarkup(React.createElement(AppearanceSettings, {
    settings: {
      appearance: {
        dockLayout: "two-tier-console",
        stageMode: "pinned",
        pinnedStageId: "mist-pine",
        scrimOpacity: 34,
        stageMotion: "still",
        easterEggs: true,
        unlockedStages: [],
      },
    },
    onSave: async () => true,
    initialThemes: themes,
  }));

  assert.ok(html.includes("Your theme stays locked even when stage styles rotate."), "shows theme lock note");
  assert.ok(html.includes("Dark") && html.includes("Light") && html.includes("System"), "renders Theme choices");
  assert.ok(html.includes("Rotate on return") && html.includes("Pinned") && html.includes("Plain"), "renders Stage background modes");
  assert.ok(html.includes("Dark layer") && html.includes("34%"), "renders Dark layer slider and live percentage");
  assert.ok(html.includes("Ambient loop") && html.includes("Still frame"), "renders Motion toggle");
  assert.ok(html.includes("Easter eggs"), "renders Easter eggs switch");

  for (const layout of DOCK_LAYOUT_OPTIONS) {
    assert.ok(html.includes(layout.label), `missing dock layout option: ${layout.label}`);
    assert.ok(html.includes(`data-dock-option="${layout.id}"`), `missing dock schematic tile: ${layout.id}`);
  }

  assert.ok(html.includes('data-preview-dock="two-tier-console"'), "live preview reflects active dock layout");
  assert.ok(html.includes('data-preview-edition="mist-pine"'), "live preview reflects active edition");
  assert.ok(html.includes('data-align="left"'), "live preview respects left alignment");
  assert.ok(html.includes("opacity:0.34"), "live preview applies live Dark layer scrim");

  assert.ok(html.includes("Install from folder"), "renders Install from folder button");
  assert.ok(html.includes("Browse packs"), "renders Browse packs button");
  assert.ok(html.includes("Built-in") && html.includes("Installed"), "distinguishes Built-in and Installed packs");
  assert.equal((html.match(/>Uninstall</g) ?? []).length, 1, "Uninstall renders only for user-installed packs");

  // Hard anti-slop bans check.
  assert.equal(html.includes("\u2014"), false, "no em dashes in rendered Appearance UI");
  assert.equal(html.includes(" · "), false, "no dot-separated metadata strings");
  assert.equal(html.includes("Sign in"), false, "no account or login UI in Appearance");
});

test("AppearanceSettings renders Plain mode cleanly without stage poster or scrim", () => {
  const { AppearanceSettings } = appearanceMod;
  const html = renderToStaticMarkup(React.createElement(AppearanceSettings, {
    settings: {
      appearance: {
        dockLayout: "whisper-rail",
        stageMode: "plain",
        pinnedStageId: "rain-glass",
        scrimOpacity: 22,
        stageMotion: "ambient",
        easterEggs: false,
      },
    },
    onSave: async () => true,
    initialThemes: [],
  }));
  assert.ok(html.includes('data-plain="true"'), "marks live preview as plain mode");
  assert.ok(html.includes("Plain studio"), "labels preview footer as Plain studio");
  assert.ok(html.includes("apr-mini-rail"), "whisper-rail renders right-edge mode rail in live preview");
  assert.equal(html.includes("data-preview-scrim"), false, "plain mode omits dark scrim overlay");
});

test("SettingsScreen integrates Appearance as the first section while keeping legacy pane numbers intact", () => {
  const { SettingsScreen } = settingsMod;
  const data = {
    agents: [],
    calls: [],
    storage: { dataDirectory: "/tmp/kino-test" },
    settings: {
      appearance: { dockLayout: "tahoe-glass", stageMode: "rotate", pinnedStageId: "rain-glass", scrimOpacity: 22, stageMotion: "ambient", easterEggs: true },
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
    onSave: async () => true,
    onClearCache: async () => ({}),
    onClearRenderCache: async () => ({}),
    notificationState: "default",
    onAskNotifications: async () => {},
    now: Date.parse("2026-12-13T00:00:00Z"),
  }));
  assert.ok(html.includes('data-pane="0"') && html.includes("Appearance"), "Appearance renders as pane 0");
  assert.ok(html.includes('data-pane="1"') && html.includes("Agents"), "Agents stays on pane 1");
  assert.ok(html.includes('data-pane="5"') && html.includes("Render"), "Render stays on pane 5");
  assert.ok(html.includes('data-pane="8"') && html.includes("Screens"), "Screens stays on pane 8");
});
