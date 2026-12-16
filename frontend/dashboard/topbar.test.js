// Unit tests for the Tahoe glass Topbar capsules, Stage Edition pill, custom geometric marks,
// backwards-compatible props, and cross-platform macOS traffic-light CSS guards.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const noop = () => {};

function baseProps(overrides = {}) {
  return {
    data: {
      projects: [{ id: "p1", name: "Launch Cut", updatedAt: "2026-12-13T00:00:00Z" }],
      agents: [],
      calls: [],
      renders: [],
      settings: {},
      recording: null,
      hold: { on: false },
    },
    projectId: null,
    projectName: "",
    doc: null,
    scene: null,
    visualScene: false,
    firstOpen: true,
    screen: { name: "main" },
    hasPageFoot: false,
    phone: false,
    still: false,
    now: 1_760_000_000_000,
    waiting: false,
    theme: "dark",
    follow: false,
    stripOpen: false,
    listOpen: false,
    refFront: false,
    historyShown: false,
    updates: null,
    asking: null,
    need: null,
    askingAgent: null,
    externalMcp: { active: false, paused: false, working: false, appLabel: "" },
    message: null,
    shareOpen: false,
    busy: {},
    onSetScreen: noop,
    onOpenProject: noop,
    onNewVideo: noop,
    onRun: noop,
    onClearMessage: noop,
    onOpenMcpPane: noop,
    onToggleStrip: noop,
    onToggleChat: noop,
    onStopRecording: noop,
    onToggleHold: noop,
    onSetShareOpen: noop,
    onMakeLink: noop,
    onRevokeLink: noop,
    onToggleTheme: noop,
    onOpenRenders: noop,
    onExport: noop,
    onCancelRender: noop,
    ...overrides,
  };
}

test("Topbar renders Tahoe glass capsules, Stage Edition pill, custom SVG marks, and preserves hooks", async () => {
  const vite = await createServer({ server: { middlewareMode: true }, appType: "custom", logLevel: "silent" });
  try {
    const {
      Topbar,
      RecoveryBar,
      RecordingButton,
      recordSecretEditionClick,
      SECRET_CLICK_TARGET,
      SECRET_CLICK_WINDOW_MS,
    } = await vite.ssrLoadModule("/frontend/dashboard/Topbar.jsx");

    // 1. First-open with Stage Edition pill.
    const firstOpenHtml = renderToStaticMarkup(
      React.createElement(Topbar, baseProps({
        stageEditionName: "Rain Glass",
        onCycleStageEdition: noop,
        onStageEditionSecretClick: noop,
      })),
    );
    assert.match(firstOpenHtml, /class="topline is-first-open"/);
    assert.match(firstOpenHtml, /class="tahoe-traffic-capsule" aria-hidden="true"><\/span>/, "traffic capsule has zero fake traffic-light dots");
    assert.match(firstOpenHtml, /tahoe-capsule tahoe-brand-capsule/);
    assert.match(firstOpenHtml, /tahoe-capsule tahoe-util-capsule/);
    assert.match(firstOpenHtml, /id="project-name"/);
    assert.match(firstOpenHtml, />New video</);
    assert.match(firstOpenHtml, /tahoe-edition-pill/);
    assert.match(firstOpenHtml, /tahoe-edition-mark/);
    assert.match(firstOpenHtml, />Rain Glass</);
    assert.match(firstOpenHtml, /tahoe-theme-mark/);
    assert.match(firstOpenHtml, /tahoe-sliders-mark/);
    assert.match(firstOpenHtml, /aria-label="Settings"/);
    assert.match(firstOpenHtml, /aria-label="Dark theme\. Switch to light"/);
    assert.match(firstOpenHtml, /brand-release/);
    assert.doesNotMatch(firstOpenHtml, /top-render/, "minimal first-open topbar hides Render");

    // 2. Backwards compatibility: existing callers omit Stage Edition props.
    const compatHtml = renderToStaticMarkup(React.createElement(Topbar, baseProps()));
    assert.doesNotMatch(compatHtml, /tahoe-edition-pill/, "Stage Edition pill omitted when stageEditionName is not passed");
    assert.match(compatHtml, /tahoe-util-capsule/);
    assert.match(compatHtml, /theme-switch/);

    // 3. Light theme and active editing mode preserve all controls and omit Stage Edition pill.
    const editingHtml = renderToStaticMarkup(
      React.createElement(Topbar, baseProps({
        firstOpen: false,
        theme: "light",
        projectId: "p1",
        projectName: "Launch Cut",
        scene: { id: "s1", duration: 5, layers: [] },
        visualScene: true,
        stageEditionName: "Rain Glass",
        data: {
          ...baseProps().data,
          recording: { startedAt: 1_760_000_000_000 - 75_000 },
        },
      })),
    );
    assert.doesNotMatch(editingHtml, /tahoe-edition-pill/, "Stage Edition pill only appears on first-open stage");
    assert.doesNotMatch(editingHtml, /is-first-open/);
    assert.match(editingHtml, /aria-pressed="true"/, "light theme marks theme-switch pressed");
    assert.match(editingHtml, /Follow agent/);
    assert.match(editingHtml, /top-render/);
    assert.match(editingHtml, /id="share-button"/);
    assert.match(editingHtml, /Stop/);

    // 4. Phone mode omits Stage Edition pill and Settings button while keeping theme toggle.
    const phoneHtml = renderToStaticMarkup(
      React.createElement(Topbar, baseProps({ phone: true, stageEditionName: "Rain Glass" })),
    );
    assert.doesNotMatch(phoneHtml, /tahoe-edition-pill/);
    assert.doesNotMatch(phoneHtml, /aria-label="Settings"/);
    assert.match(phoneHtml, /theme-switch/);

    // 5. RecoveryBar and RecordingButton leaf components remain intact.
    const recoveryHtml = renderToStaticMarkup(
      React.createElement(RecoveryBar, { connection: { state: "failed", text: "Service stopped" }, restarting: false, onRestart: noop }),
    );
    assert.match(recoveryHtml, /recovery-bar is-failed/);
    assert.match(recoveryHtml, /Restart service/);

    const recHtml = renderToStaticMarkup(
      React.createElement(RecordingButton, { startedAt: Date.now() - 65_000, onStop: noop }),
    );
    assert.match(recHtml, /recording/);
    assert.match(recHtml, /Stop/);

    // 6. 7-click rapid easter-egg detector fires on the 7th click and resets after stale window.
    let stamps = [];
    for (let i = 0; i < SECRET_CLICK_TARGET - 1; i += 1) {
      const res = recordSecretEditionClick(stamps, 1000 + i * 200);
      assert.equal(res.triggered, false);
      stamps = res.stamps;
    }
    const triggerRes = recordSecretEditionClick(stamps, 1000 + (SECRET_CLICK_TARGET - 1) * 200);
    assert.equal(triggerRes.triggered, true);
    assert.deepEqual(triggerRes.stamps, []);

    const expired = recordSecretEditionClick([1000, 1100, 1200, 1300, 1400, 1500], 1500 + SECRET_CLICK_WINDOW_MS + 100);
    assert.equal(expired.triggered, false);
    assert.equal(expired.stamps.length, 1);
  } finally {
    await vite.close();
  }
});

test("Topbar source and CSS uphold cross-platform traffic-light and anti-slop bans", () => {
  const jsx = readFileSync(path.join(HERE, "Topbar.jsx"), "utf8");
  const css = readFileSync(path.join(HERE, "dashboard.css"), "utf8");

  assert.doesNotMatch(jsx, /lucide|@phosphor-icons/i, "Topbar must not import Lucide or stock icon packs");
  assert.equal(jsx.includes("\u2014"), false, "Topbar.jsx must contain zero em dashes");
  assert.equal(css.includes("\u2014"), false, "dashboard.css must contain zero em dashes");
  assert.match(css, /\.tahoe-traffic-capsule\s*\{[^}]*display:\s*none;/, "traffic-light capsule must default to display: none on non-macOS");
  assert.match(css, /html\.mac-titlebar:not\(\.full-screen\)\s+\.dash:not\(\.phone\)\s+\.tahoe-traffic-capsule\s*\{\s*display:\s*block;\s*\}/, "traffic-light capsule renders only on macOS Electron non-fullscreen");
});
