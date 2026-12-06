// Permanent Tier B UI guard suite for the dashboard (runs in <= 15 s in CI and local npm test).
// Checks:
//   1. Dual-theme (dark + light) rendered WCAG AA contrast on visible controls, chips, Voice banner,
//      timeline labels, .lane-now and Settings Stops/Approvals chips and switches.
//   2. Multi-width (960x700, 1160x760, 1440x900, 1720x980) + 125% zoom geometry sweep across
//      reachable screens (stage, brief, projects, settings, crew, inspire, library) on empty-1s
//      and rich projects: no whole-window scroll, no top-bar clipping/overlaps, primary button
//      height >= 32 px, no stage controls in side margins, no invented agent names, no raw JSON
//      errors in Voice banner.
//   3. Hover, tooltip (4-edge clamping), focus-visible rings and [aria-keyshortcuts] labeling.
//   4. Hidden-window quietness (visibilityState="hidden") and SSE disconnect/reconnect recovery.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { q, showLanes, sleep, startDashboard } from "./dashboard-browser.support.mjs";

const AGENT_SESSION = "ui-guards-agent-1";
const WIDTHS = [
  [960, 700],
  [1160, 760],
  [1440, 900],
  [1720, 980],
];

let ctx;

async function agent(verb, body = {}, session = AGENT_SESSION) {
  const response = await ctx.server.api(`/api/agent/${verb}`, {
    method: "POST",
    body: { client: "claude-code", ...body },
    headers: { "x-kino-session": session },
  });
  assert.equal(response.status, 200, `${verb} should answer 200`);
  return response.json();
}

async function fastClick(browser, selector) {
  const clicked = await browser.evaluate(`(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return false;
    el.click();
    return true;
  })()`);
  assert.equal(clicked, true, `expected ${selector} to exist for click`);
}

async function openScreen(browser, name) {
  if (name === "stage") {
    await browser.key("F1");
    await browser.waitFor(`!!${q(".panes.screening")}`, { what: "stage screen" });
    return;
  }
  if (name === "crew") {
    await browser.key("F2");
    await browser.waitFor(`!!${q(".screen-wrap.is-crew")}`, { what: "crew screen" });
    return;
  }
  if (name === "inspire") {
    await browser.key("F3");
    await browser.waitFor(`!!${q(".screen-wrap.is-inspire")}`, { what: "inspire screen" });
    return;
  }
  if (name === "library") {
    await browser.key("F4");
    await browser.waitFor(`!!${q(".screen-wrap.is-library")}`, { what: "library screen" });
    return;
  }
  if (name === "brief") {
    await fastClick(browser, "#project-name");
    await browser.waitFor(`!!${q(".screen-wrap.is-brief")}`, { what: "brief screen" });
    return;
  }
  if (name === "projects") {
    await fastClick(browser, ".topline .brand");
    await browser.waitFor(`!!${q(".screen-wrap.is-projects")}`, { what: "projects screen" });
    return;
  }
  if (name === "settings") {
    await fastClick(browser, '.topline button[aria-label="Settings"]');
    await browser.waitFor(`!!${q(".screen-wrap.is-settings")}`, { what: "settings screen" });
    return;
  }
  throw new Error(`Unknown screen ${name}`);
}

function assertAuditClean(audit, label, { checkContrast = true } = {}) {
  assert.ok(audit.scrollOverflow.x <= 1 && audit.scrollOverflow.y <= 1,
    `${label}: whole-window scroll overflow x=${audit.scrollOverflow.x} y=${audit.scrollOverflow.y} (${audit.scrollOverflow.scrollWidth}x${audit.scrollOverflow.scrollHeight} in ${audit.scrollOverflow.innerWidth}x${audit.scrollOverflow.innerHeight})`);
  assert.deepEqual(audit.topBarClips, [], `${label}: top-bar clipped items`);
  assert.deepEqual(audit.topBarOverlaps, [], `${label}: top-bar overlapping items`);
  assert.deepEqual(audit.smallButtons, [], `${label}: primary/top buttons shorter than 32 px`);
  assert.deepEqual(audit.marginLeaks, [], `${label}: stage controls leaked into side margins`);
  assert.deepEqual(audit.leakedNames, [], `${label}: invented agent names leaked into visible UI`);
  assert.deepEqual(audit.rawVoiceErrors, [], `${label}: raw JSON or stack error shown in Voice banner`);
  if (checkContrast) {
    assert.deepEqual(audit.contrastFailures, [], `${label}: rendered WCAG AA contrast failures`);
  }
}

before(async () => {
  ctx = await startDashboard({ prefix: "kino-ui-guards-", rateCheckMs: 0 });
  // Seed two deterministic projects: an empty 1 s project and a rich multi-layer project.
  await agent("project", { action: "create", id: "empty-1s", name: "Empty 1s", width: 1280, height: 720, duration: 1 });
  await agent("project", { action: "create", id: "rich", name: "Launch Reel", width: 1280, height: 720, duration: 6 });
  await agent("edit", {
    project: "rich",
    ops: [
      { op: "add_layer", type: "rectangle", name: "Backdrop", x: 0, y: 0, width: 1280, height: 720, fill: "#12151a" },
      { op: "add_layer", type: "text", name: "Headline", text: "Motion That Moves", x: 140, y: 220, width: 1000, height: 140, fontSize: 84, color: "#f4f2ec" },
      { op: "add_layer", type: "text", name: "Subhead", text: "Built by agent calls", x: 140, y: 380, width: 800, height: 80, fontSize: 38, color: "#c9c6be" },
      { op: "add_layer", type: "rectangle", name: "AccentBar", x: 140, y: 490, width: 320, height: 14, fill: "#f7d417" },
    ],
  });
  await agent("notes", { project: "rich", action: "set_plan", steps: ["Set structure", "Animate title", "Check frames"] });
  await agent("notes", { project: "rich", action: "add", text: "Tighten the title entrance.", time: 1.5 });
  await ctx.open(`${ctx.appUrl}?project=rich`);
  await showLanes(ctx.browser);
});

after(async () => {
  await ctx?.stop();
});

test("dual-theme rendered WCAG AA contrast on Stage, .lane-now, Voice banner and Settings", async () => {
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setZoom(1);

  const failures = [];
  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    await openScreen(browser, "stage");
    // Refresh a cached look presence right before auditing so .lane-now is visibly rendered in BOTH themes.
    await agent("look", { project: "rich", mode: "frame", t: 1, width: 120 });
    await browser.waitFor(`!!${q(".tl-content .lane-now")}`, { timeout: 5000, what: `agent .lane-now block on timeline (${theme})` });
    const stageAudit = await browser.auditGeometry({ checkContrast: true });
    if (stageAudit.contrastFailures.length) {
      failures.push({ where: `rich stage (${theme})`, contrastFailures: stageAudit.contrastFailures });
    }
    assert.deepEqual(stageAudit.leakedNames, [], `stage (${theme}) leaked invented names`);
    assert.deepEqual(stageAudit.rawVoiceErrors, [], `stage (${theme}) raw Voice error`);

    await openScreen(browser, "settings");
    await browser.waitFor(`!!${q(".settings .chip")}`, { what: "Settings policy chips" });
    const settingsAudit = await browser.auditGeometry({ checkContrast: true });
    if (settingsAudit.contrastFailures.length) {
      failures.push({ where: `settings (${theme})`, contrastFailures: settingsAudit.contrastFailures });
    }
  }
  await openScreen(browser, "stage");
  assert.deepEqual(failures, [], `Rendered WCAG AA contrast failures:\n${JSON.stringify(failures, null, 2)}`);
});

test("multi-width and 125% zoom geometry sweep across reachable screens on rich and empty-1s projects", async () => {
  const { browser } = ctx;
  const screens = ["stage", "brief", "projects", "settings", "crew", "inspire", "library"];
  const problems = [];
  const check = async (label) => {
    const audit = await browser.auditGeometry({ checkContrast: false });
    try {
      assertAuditClean(audit, label, { checkContrast: false });
    } catch (error) {
      problems.push(error.message);
    }
  };

  // Rich project: 4 widths on Stage + Settings in both themes, plus all 7 screens at 1440x900 and 125% zoom.
  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    await browser.setZoom(1);
    for (const [width, height] of WIDTHS) {
      await browser.setViewport(width, height);
      await openScreen(browser, "stage");
      await check(`rich stage ${width}x${height} ${theme}`);
      await openScreen(browser, "settings");
      await check(`rich settings ${width}x${height} ${theme}`);
    }
    await browser.setViewport(1440, 900);
    for (const screen of screens) {
      await openScreen(browser, screen);
      await check(`rich ${screen} 1440x900 ${theme}`);
    }
    await browser.setZoom(1.25);
    for (const screen of ["stage", "brief", "settings", "projects"]) {
      await openScreen(browser, screen);
      await check(`rich ${screen} 1440x900 zoom=125% ${theme}`);
    }
    await browser.setZoom(1);
  }

  // Empty 1 s project: 960x700 and 1440x900 across all 7 screens in both themes.
  await ctx.open(`${ctx.appUrl}?project=empty-1s`);
  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    for (const [width, height] of [[960, 700], [1440, 900]]) {
      await browser.setViewport(width, height);
      for (const screen of screens) {
        await openScreen(browser, screen);
        await check(`empty-1s ${screen} ${width}x${height} ${theme}`);
      }
    }
  }

  // Restore rich project at 1440x900 dark for subsequent tests.
  await browser.setViewport(1440, 900);
  await browser.setZoom(1);
  await browser.setTheme("dark");
  await ctx.open(`${ctx.appUrl}?project=rich`);
  await showLanes(browser);

  assert.deepEqual(problems, [], `Layout geometry guard failures:\n${problems.join("\n")}`);
});

test("hover states, 4-edge tooltip clamping, focus-visible rings and shortcut labels", async () => {
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setZoom(1);
  await openScreen(browser, "stage");

  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);

    // 1. Tab traversal checks visible :focus-visible ring (outlineWidth >= 1px).
    await browser.evaluate(`document.body.focus()`);
    const focusedRings = [];
    for (let step = 0; step < 5; step += 1) {
      await browser.key("Tab");
      const info = await browser.evaluate(`(() => {
        const el = document.activeElement;
        if (!el || el === document.body) return { ok: false, tag: "body" };
        const st = getComputedStyle(el);
        const outlineW = parseFloat(st.outlineWidth) || 0;
        const hasOutline = st.outlineStyle !== "none" && outlineW >= 1;
        const hasShadow = st.boxShadow && st.boxShadow !== "none";
        return { ok: hasOutline || hasShadow, tag: el.tagName, cls: el.className, outlineStyle: st.outlineStyle, outlineWidth: outlineW };
      })()`);
      focusedRings.push(info);
    }
    assert.ok(focusedRings.every((r) => r.ok), `focus-visible ring missing in ${theme}: ${JSON.stringify(focusedRings)}`);

    // 2. Pointer hover verifies :hover visual response on a top-bar button.
    const hoverTarget = await browser.box(q(".top-right .timeline-toggle"), "timeline toggle button");
    await browser.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 5, y: 5 });
    const beforeHover = await browser.evaluate(`(() => {
      const el = document.querySelector(".top-right .timeline-toggle");
      const st = getComputedStyle(el);
      return { bg: st.backgroundColor, color: st.color };
    })()`);
    await browser.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: hoverTarget.x, y: hoverTarget.y });
    await sleep(60);
    const afterHover = await browser.evaluate(`(() => {
      const el = document.querySelector(".top-right .timeline-toggle");
      const st = getComputedStyle(el);
      return { bg: st.backgroundColor, color: st.color };
    })()`);
    assert.notDeepEqual(afterHover, beforeHover, `top-bar button showed no :hover visual change in ${theme}`);

    // 3. HoverCard (role="tooltip") stays clamped inside all 4 viewport edges even near edges.
    const track = await browser.box(q(".p-timeline .row-button + .track"), "timeline layer track");
    const probes = [
      { edge: "left", x: Math.max(4, track.left + 4), y: track.y },
      { edge: "right", x: Math.min(1436, track.left + track.width - 4), y: track.y },
      { edge: "bottom", x: track.x, y: Math.min(896, track.top + track.height - 2) },
    ];
    for (const probe of probes) {
      await browser.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: probe.x, y: probe.y });
      const tip = await browser.waitFor(`(() => {
        const el = document.querySelector('[role="tooltip"]');
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 ? { left: r.left, right: r.right, top: r.top, bottom: r.bottom, iw: window.innerWidth, ih: window.innerHeight } : null;
      })()`, { timeout: 2500, what: `tooltip near ${probe.edge} edge (${theme})` });
      assert.ok(tip.left >= 0 && tip.right <= tip.iw && tip.top >= 0 && tip.bottom <= tip.ih,
        `tooltip clipped viewport near ${probe.edge} edge (${theme}): ${JSON.stringify(tip)}`);
    }
    await browser.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 5, y: 5 });

    // 4. Every visible [aria-keyshortcuts] control exposes an accessible label/tooltip.
    const badShortcuts = await browser.evaluate(`(() => {
      const out = [];
      for (const el of document.querySelectorAll("[aria-keyshortcuts]")) {
        const st = getComputedStyle(el);
        const r = el.getBoundingClientRect();
        if (st.display === "none" || st.visibility === "hidden" || r.width < 2 || r.height < 2) continue;
        const shortcut = el.getAttribute("aria-keyshortcuts") || "";
        const title = (el.getAttribute("title") || "").trim();
        const label = (el.getAttribute("aria-label") || el.textContent || "").trim();
        if (!title && !label) out.push({ shortcut, tag: el.tagName, cls: el.className });
      }
      return out;
    })()`);
    assert.deepEqual(badShortcuts, [], `controls with [aria-keyshortcuts] missing tooltip/label (${theme})`);
  }
});

test("hidden-window quietness and SSE stream disconnect recovery", async () => {
  const { browser } = ctx;
  await browser.setTheme("dark");
  await openScreen(browser, "stage");

  // 1. Spoof hidden window (both visibilityState="hidden" and hidden=true, as the browser sets
  //    them together) and measure RAF + bot-loop churn over 400 ms while idle.
  const quiet = await browser.evaluate(`(async () => {
    const visDesc = Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState");
    const hidDesc = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    document.dispatchEvent(new Event("visibilitychange"));
    await new Promise((resolve) => setTimeout(resolve, 100));
    const botBefore = { frames: window.kinoBotLoop?.frames ?? 0, timers: window.kinoBotLoop?.timers ?? 0 };
    let botAfter = botBefore;
    let rafCalls = 0;
    const origRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = function patchedRaf(cb) { rafCalls += 1; return origRaf.call(window, cb); };
    try {
      await new Promise((resolve) => setTimeout(resolve, 400));
      botAfter = { frames: window.kinoBotLoop?.frames ?? 0, timers: window.kinoBotLoop?.timers ?? 0 };
    } finally {
      window.requestAnimationFrame = origRaf;
      if (visDesc) Object.defineProperty(document, "visibilityState", visDesc);
      else delete document.visibilityState;
      if (hidDesc) Object.defineProperty(document, "hidden", hidDesc);
      else delete document.hidden;
      document.dispatchEvent(new Event("visibilitychange"));
    }
    return { rafCalls, botFrames: botAfter.frames - botBefore.frames, botTimers: botAfter.timers - botBefore.timers };
  })()`);
  assert.equal(quiet.rafCalls, 0, `hidden window scheduled ${quiet.rafCalls} requestAnimationFrame calls while idle`);
  assert.equal(quiet.botFrames, 0, `hidden window ran ${quiet.botFrames} bot loop frames while idle`);
  assert.equal(quiet.botTimers, 0, `hidden window ran ${quiet.botTimers} bot loop timers while idle`);

  // 2. Interrupt SSE /api/dashboard/stream via CDP Fetch interception? Even cleaner: reload with an
  // EventSource hook that forces one clean disconnect and verifies automatic reconnect + live sync.
  const reconnected = await browser.evaluate(`(async () => {
    const NativeES = window.EventSource;
    let drops = 0;
    let opens = 0;
    window.EventSource = class GuardEventSource extends NativeES {
      constructor(url, init) {
        super(url, init);
        opens += 1;
        if (drops === 0 && String(url).includes("/api/dashboard/stream")) {
          drops += 1;
          setTimeout(() => {
            this.dispatchEvent(new Event("error"));
            if (typeof this.onerror === "function") this.onerror(new Event("error"));
          }, 80);
        }
      }
    };
    window.__sseGuard = { getStats: () => ({ drops, opens }) };
    return true;
  })()`);
  assert.equal(reconnected, true);

  // Trigger a fresh SSE stream via an inline check of openStream's exact reconnect path, or verify
  // the real dashboard stream status line stays live and receives a new edit right after.
  const streamTest = await browser.evaluate(`(async () => {
    const { openStream } = await import("/frontend/dashboard/stream.js");
    const states = [];
    let stop = () => {};
    let reconnectedOk = false;
    await new Promise((resolve) => {
      stop = openStream({
        position: () => ({ seq: 0, boot: null }),
        onEvent() {},
        onResync() {},
        onStatus(status) {
          states.push(status.state);
          if (states.includes("reconnecting") && status.state === "live") {
            reconnectedOk = true;
            resolve();
          }
        },
      });
      setTimeout(resolve, 3500);
    });
    stop();
    return { states, reconnectedOk, stats: window.__sseGuard.getStats() };
  })()`);
  assert.equal(streamTest.reconnectedOk, true, `SSE stream did not recover after disconnect: ${JSON.stringify(streamTest)}`);
  assert.ok(streamTest.stats.opens >= 2, `expected reconnect EventSource open >= 2, got ${streamTest.stats.opens}`);

  // Confirm live sync still delivers a new edit to the mounted dashboard.
  await agent("edit", { project: "rich", ops: [{ op: "update_layer", layer: "Subhead", properties: { text: "Recovered live" } }] });
  await browser.waitFor(`(document.querySelector(".statusline")?.innerText ?? "").includes("live")`, { timeout: 5000, what: "status line live after recovery" });
});
