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
let projectsSeeded = false;

async function ensureSeeded() {
  if (projectsSeeded) return;
  projectsSeeded = true;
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
}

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
    await browser.waitFor(`!!${q(".project-switcher-menu")}`, { what: "project switcher menu" });
    await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll('.project-switcher-menu [role="menuitem"]')].find((el) => /brief/i.test(el.innerText));
      if (!btn) throw new Error("Brief & files item not found in project switcher");
      btn.click();
    })()`);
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
  assert.deepEqual(audit.smallButtons, [], `${label}: primary/top/composer/menu buttons shorter than 31.5 px`);
  assert.deepEqual(audit.marginLeaks, [], `${label}: stage controls leaked into side margins`);
  assert.deepEqual(audit.leakedNames, [], `${label}: invented agent names leaked into visible UI`);
  assert.deepEqual(audit.rawVoiceErrors, [], `${label}: raw JSON or stack error shown in Voice banner`);
  assert.deepEqual(audit.popoverIssues ?? [], [], `${label}: open popover clipping, overlap or truncation`);
  assert.deepEqual(audit.collapsedLabels ?? [], [], `${label}: top-bar project label collapsed under 24 px`);
  assert.deepEqual(audit.stageHudIssues ?? [], [], `${label}: stage HUD containment or pairwise collision`);
  assert.deepEqual(audit.railMisalignments ?? [], [], `${label}: horizontal control rail misalignment or overlap`);
  if (checkContrast) {
    assert.deepEqual(audit.contrastFailures, [], `${label}: rendered WCAG AA contrast failures`);
  }
}

before(async () => {
  ctx = await startDashboard({ prefix: "kino-ui-guards-", rateCheckMs: 0 });
  // Allow tests to push deterministic SSE events (such as a long active render) without modifying production code.
  await ctx.browser.send("Page.addScriptToEvaluateOnNewDocument", {
    source: `(() => {
      const OrigES = window.EventSource;
      const streams = new Set();
      window.EventSource = class TestHookEventSource extends OrigES {
        constructor(url, init) {
          super(url, init);
          if (String(url).includes("/api/dashboard/stream")) streams.add(this);
        }
        close() {
          streams.delete(this);
          return super.close();
        }
      };
      window.__kinoTestPushEvent = (event) => {
        const data = JSON.stringify(event);
        for (const es of streams) es.onmessage?.({ data });
      };
    })();`,
  });
  // Start at 0 projects so the first test guards true 0-project cold start (Projection Gate).
  await ctx.open(ctx.appUrl);
});

after(async () => {
  await ctx?.stop();
});

test("0-project cold start First-Open proportions, contrast, banned chrome and onboarding readiness", async () => {
  const { browser } = ctx;
  await browser.waitFor(`!!${q(".first-open-canvas .stage-backdrop")} && !!${q(".stage-hero-svg")}`, { timeout: 6000, what: "First-Open StageBackdrop on 0-project cold start" });

  // 1. Dark + light theme canvas colors, auditGeometry (with WCAG AA + SVG contrast),
  //    exact composer width/centering/border, StageBackdrop + hero SVG sizing, tactile starter buttons,
  //    zero banned legacy chrome (.chrome-loop-3d, .chrome-loop-orbit, .chrome-loop-sheen, .pb-spec, .first-open-foot),
  //    hidden timeline, minimal topbar, zero window scroll across 1440x900, 960x700, 760x560.
  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    const expectedBg = theme === "dark" ? "rgb(10, 10, 10)" : "rgb(244, 242, 236)";
    for (const [width, height] of [[1440, 900], [960, 700], [760, 560]]) {
      await browser.setViewport(width, height);
      await browser.setZoom(1);
      const audit = await browser.auditGeometry({ checkContrast: true });
      assertAuditClean(audit, `0-project First-Open ${theme} ${width}x${height}`, { checkContrast: true });

      const state = await browser.evaluate(`(() => {
        const bg = getComputedStyle(document.body).backgroundColor;
        const hero = document.querySelector(".first-open-canvas .stage-hero-svg");
        const heroRect = hero?.getBoundingClientRect();
        const backdrop = document.querySelector(".first-open-canvas .stage-backdrop");
        const field = document.querySelector(".prompt-box .pb-field");
        const fieldStyle = field ? getComputedStyle(field) : null;
        const fieldRect = field?.getBoundingClientRect();
        const starters = [...document.querySelectorAll(".pb-starters .pb-starter")].map((el) => {
          const r = el.getBoundingClientRect();
          const st = getComputedStyle(el);
          const bw = parseFloat(st.borderTopWidth) || 0;
          const borderVisible = bw >= 0.75 && st.borderTopStyle !== "none" && st.borderTopColor !== "rgba(0, 0, 0, 0)" && st.borderTopColor !== "transparent" && st.borderTopColor !== bg;
          const fillVisible = st.backgroundColor !== "rgba(0, 0, 0, 0)" && st.backgroundColor !== "transparent" && st.backgroundColor !== bg;
          return { text: el.innerText.trim(), height: Math.round(r.height * 10) / 10, tactile: borderVisible || fillVisible };
        });
        const tl = document.querySelector(".p-timeline");
        const tlVisible = Boolean(tl && getComputedStyle(tl).display !== "none" && tl.getBoundingClientRect().height > 1);
        const topRender = document.querySelector(".topline .top-render");
        const topButtons = [...document.querySelectorAll(".topline button")].map((b) => b.innerText.trim());
        return {
          bg,
          heroWidth: heroRect ? Math.round(heroRect.width * 10) / 10 : 0,
          heroHeight: heroRect ? Math.round(heroRect.height * 10) / 10 : 0,
          hasBackdrop: Boolean(backdrop),
          hasLoop3d: Boolean(document.querySelector(".chrome-loop-3d")),
          hasOrbit: Boolean(document.querySelector(".chrome-loop-orbit")),
          hasSheen: Boolean(document.querySelector(".chrome-loop-sheen")),
          hasDeadSpec: Boolean(document.querySelector(".pb-spec")),
          hasOldFoot: Boolean(document.querySelector(".first-open-foot")),
          hasFormatTrigger: Boolean(document.querySelector(".pb-format-trigger")),
          hasFpsTrigger: Boolean(document.querySelector(".pb-fps-trigger")),
          fieldWidth: fieldRect ? Math.round(fieldRect.width * 10) / 10 : 0,
          borderTopWidth: fieldStyle ? parseFloat(fieldStyle.borderTopWidth) || 0 : 0,
          borderLeftWidth: fieldStyle ? parseFloat(fieldStyle.borderLeftWidth) || 0 : 0,
          starters,
          tlVisible,
          hasRender: Boolean(topRender),
          hasHold: topButtons.some((t) => /^Hold$|^Release$/i.test(t)),
          hasLegacyBot: document.querySelectorAll("svg.bot").length > 0 || "kinoBotLoop" in window,
        };
      })()`);

      assert.equal(state.bg, expectedBg, `0-project canvas background in ${theme} ${width}x${height}`);
      assert.equal(state.hasBackdrop, true, `.first-open-canvas must mount .stage-backdrop in ${theme} ${width}x${height}`);
      assert.equal(state.hasLoop3d, false, `.chrome-loop-3d must be removed in ${theme} ${width}x${height}`);
      const minHeroWidth = width >= 1440 ? 160 : 120;
      assert.ok(state.heroWidth >= minHeroWidth && state.heroHeight >= 36,
        `.stage-hero-svg must be >= ${minHeroWidth}x36px in ${theme} ${width}x${height}, got ${state.heroWidth}x${state.heroHeight}`);
      assert.equal(state.hasOrbit, false, `.chrome-loop-orbit must not exist (${theme} ${width}x${height})`);
      assert.equal(state.hasSheen, false, `.chrome-loop-sheen must not exist (${theme} ${width}x${height})`);
      assert.equal(state.hasDeadSpec, false, `dead .pb-spec span must not exist (${theme} ${width}x${height})`);
      assert.equal(state.hasOldFoot, false, `.first-open-foot must not exist (${theme} ${width}x${height})`);
      assert.equal(state.hasFormatTrigger, true, `.pb-format-trigger must render (${theme} ${width}x${height})`);
      assert.equal(state.hasFpsTrigger, true, `.pb-fps-trigger must render (${theme} ${width}x${height})`);

      if (width === 1440) {
        assert.ok(audit.metrics.composerWidth >= 680 && audit.metrics.composerWidth <= 860,
          `.pb-field width at 1440x900 ${theme} must be 680..860 px, got ${audit.metrics.composerWidth}`);
        assert.ok(audit.metrics.composerCenterOffsetPx <= 2,
          `.pb-field must be centered within <= 2px at 1440x900 ${theme}, got offset ${audit.metrics.composerCenterOffsetPx}px`);
      } else if (width === 960) {
        assert.ok(audit.metrics.composerWidth >= 640,
          `.pb-field width at 960x700 ${theme} must be >= 640 px, got ${audit.metrics.composerWidth}`);
      } else if (width === 760) {
        assert.ok(audit.metrics.composerWidth >= 600,
          `.pb-field width at 760x560 ${theme} must be >= 600 px, got ${audit.metrics.composerWidth}`);
      }
      assert.ok(state.borderTopWidth >= 1 && state.borderLeftWidth >= 1,
        `.pb-field must render >= 1px border in ${theme} ${width}x${height}, got top=${state.borderTopWidth} left=${state.borderLeftWidth}`);

      assert.ok(state.starters.length >= 4, `expected >= 4 starter pills (${theme} ${width}x${height})`);
      for (const starter of state.starters) {
        assert.ok(starter.height >= 31.5, `starter "${starter.text}" shorter than 31.5px (${theme} ${width}x${height}): ${starter.height}`);
        assert.equal(starter.tactile, true, `starter "${starter.text}" must have visible border or fill distinct from canvas (${theme} ${width}x${height})`);
      }

      assert.equal(state.tlVisible, false, `TimelinePane must be hidden in 0-project mode (${theme} ${width}x${height})`);
      assert.equal(state.hasRender, false, `Render button must not clutter 0-project topbar (${theme} ${width}x${height})`);
      assert.equal(state.hasHold, false, `Hold button must not clutter 0-project topbar (${theme} ${width}x${height})`);
      assert.equal(state.hasLegacyBot, false, `0-project First-Open must have zero legacy bots (${theme} ${width}x${height})`);
    }
  }

  // 2. No-agent & all-signed-out onboarding via /api/dashboard/agents mock + Recheck.
  await browser.setViewport(1440, 900);
  await browser.setTheme("dark");
  await browser.evaluate(`(() => {
    window.__origFetchGuard = window.fetch.bind(window);
    window.__mockAgentsReply = { agents: [], tools: { ffmpeg: { ok: true } } };
    window.fetch = async (input, init = {}) => {
      const url = typeof input === "string" ? input : input?.url ?? "";
      if (url.includes("/api/dashboard/agents") && window.__mockAgentsReply) {
        return new Response(JSON.stringify(window.__mockAgentsReply), { status: 200, headers: { "Content-Type": "application/json" } });
      }
      return window.__origFetchGuard(input, init);
    };
  })()`);

  try {
    await openScreen(browser, "settings");
    await fastClick(browser, "#set-apps-recheck");
    await browser.waitFor(`(document.querySelector(".settings")?.innerText ?? "").includes("Not installed")`, { timeout: 4000, what: "settings saw 0 agents" });
    await openScreen(browser, "stage");
    const noAgentState = await browser.waitFor(`(() => {
      const ready = document.querySelector(".prompt-box .pb-ready");
      if (!ready) return null;
      const text = ready.innerText;
      const buttons = [...ready.querySelectorAll("button")].map((b) => b.innerText.trim());
      const sendDisabled = Boolean(document.querySelector(".prompt-box .pb-send")?.disabled);
      return text.includes("No agent app found") ? { text, buttons, sendDisabled } : null;
    })()`, { timeout: 5000, what: "0-agent onboarding strip" });
    assert.ok(noAgentState.buttons.some((b) => /MCP/i.test(b)), `expected MCP link button: ${JSON.stringify(noAgentState.buttons)}`);
    assert.ok(noAgentState.buttons.some((b) => /Recheck/i.test(b)), `expected Recheck button: ${JSON.stringify(noAgentState.buttons)}`);
    assert.equal(noAgentState.sendDisabled, true, "Send must be disabled when 0 agents are installed");

    // Switch mock to all installed agents signedOut and click Recheck inside PromptBox.
    await browser.evaluate(`(() => {
      window.__mockAgentsReply = {
        agents: [{ kind: "claude-code", label: "Claude Code", state: "signed-out", signIn: "claude login" }],
        tools: { ffmpeg: { ok: true } },
      };
    })()`);
    await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll(".prompt-box .pb-action")].find((b) => /Recheck/i.test(b.innerText));
      btn?.click();
    })()`);
    const signedOutState = await browser.waitFor(`(() => {
      const bar = document.querySelector(".prompt-box .pb-signin");
      if (!bar) return null;
      const code = bar.querySelector("code")?.innerText.trim() ?? "";
      const hasRecheck = [...bar.querySelectorAll("button")].some((b) => /Recheck/i.test(b.innerText));
      const sendDisabled = Boolean(document.querySelector(".prompt-box .pb-send")?.disabled);
      return code ? { code, hasRecheck, sendDisabled } : null;
    })()`, { timeout: 5000, what: "signed-out onboarding strip" });
    assert.equal(signedOutState.code, "claude login", "signed-out strip shows sign-in command");
    assert.equal(signedOutState.hasRecheck, true, "signed-out strip shows Recheck button");
    assert.equal(signedOutState.sendDisabled, true, "Send must stay disabled when all agents are signed out");
  } finally {
    await browser.evaluate(`(() => {
      if (window.__origFetchGuard) window.fetch = window.__origFetchGuard;
      delete window.__mockAgentsReply;
    })()`);
  }
});

test("First-Open interactive Format, FPS, Agent pickers, starters, attach and chat send spec payload", async () => {
  const { browser } = ctx;
  await browser.waitFor(`!!${q(".first-open-canvas .prompt-box")}`, { timeout: 6000, what: "First-Open PromptBox" });

  await browser.evaluate(`(() => {
    window.__origFetchPickers = window.fetch.bind(window);
    window.__capturedSettingsPuts = [];
    window.__capturedChatBodies = [];
    window.__mockAgentsReady = {
      agents: [
        { kind: "claude-code", label: "Claude Code", state: "ready" },
        { kind: "codex", label: "Codex", state: "ready" },
      ],
      tools: { ffmpeg: { ok: true } },
    };
    window.fetch = async (input, init = {}) => {
      const url = typeof input === "string" ? input : input?.url ?? "";
      const method = (init?.method || "GET").toUpperCase();
      if (url.includes("/api/dashboard/agents")) {
        return new Response(JSON.stringify(window.__mockAgentsReady), { status: 200, headers: { "Content-Type": "application/json" } });
      }
      if (url.includes("/api/dashboard/settings") && method === "PUT") {
        try { window.__capturedSettingsPuts.push(JSON.parse(String(init.body || "{}"))); } catch {}
        return window.__origFetchPickers(input, init);
      }
      if (url.includes("/api/dashboard/chat") && method === "POST") {
        window.__capturedChatBodies.push(JSON.parse(String(init.body || "{}")));
        return new Response(JSON.stringify({ chat: { id: "c-staged-guard", state: "done", messages: [] } }), { status: 200, headers: { "Content-Type": "application/json" } });
      }
      return window.__origFetchPickers(input, init);
    };
  })()`);

  try {
    // Refresh agent probe cleanly via PromptBox Recheck (if shown) or Settings Recheck.
    const hasSigninRecheck = await browser.evaluate(`Boolean([...document.querySelectorAll(".prompt-box .pb-action")].find((b) => /Recheck/i.test(b.innerText)))`);
    if (hasSigninRecheck) {
      await browser.evaluate(`[...document.querySelectorAll(".prompt-box .pb-action")].find((b) => /Recheck/i.test(b.innerText))?.click()`);
    } else {
      await openScreen(browser, "settings");
      await fastClick(browser, "#set-apps-recheck");
      await browser.waitFor(`(document.querySelector(".settings")?.innerText ?? "").includes("Ready")`, { timeout: 4000, what: "settings saw ready agents" });
      await openScreen(browser, "stage");
    }
    await browser.waitFor(`!document.querySelector(".prompt-box .pb-signin") && !!document.querySelector(".prompt-box .pb-agent-trigger.is-ready")`, { timeout: 5000, what: "ready inline agent picker" });

    // 1. Audit all three portaled menus open across 1440x900 and 760x560 in both dark & light themes.
    for (const theme of ["dark", "light"]) {
      await browser.setTheme(theme);
      for (const [width, height] of [[1440, 900], [760, 560]]) {
        await browser.setViewport(width, height);
        await browser.setZoom(1);

        // Format picker menu (wait until enter animation settles to opacity >= 0.99 so contrast & bounds audit runs)
        await fastClick(browser, ".pb-format-trigger");
        await browser.waitFor(`(() => { const el = document.querySelector(".pb-picker-menu"); return Boolean(el && parseFloat(getComputedStyle(el).opacity) >= 0.99); })()`, { timeout: 4000, what: `Format menu visible (${theme} ${width}x${height})` });
        const fmtAudit = await browser.auditGeometry({ checkContrast: true });
        assert.ok((fmtAudit.metrics?.openMenus?.length ?? 0) >= 1, `Format menu must be audited (${theme} ${width}x${height})`);
        assertAuditClean(fmtAudit, `First-Open Format menu ${theme} ${width}x${height}`, { checkContrast: true });
        await browser.key("Escape");
        await browser.waitFor(`!document.querySelector(".pb-picker-menu")`, { timeout: 3000, what: "Format menu closed" });

        // FPS picker menu
        await fastClick(browser, ".pb-fps-trigger");
        await browser.waitFor(`(() => { const el = document.querySelector(".pb-picker-menu"); return Boolean(el && parseFloat(getComputedStyle(el).opacity) >= 0.99); })()`, { timeout: 4000, what: `FPS menu visible (${theme} ${width}x${height})` });
        const fpsAudit = await browser.auditGeometry({ checkContrast: true });
        assert.ok((fpsAudit.metrics?.openMenus?.length ?? 0) >= 1, `FPS menu must be audited (${theme} ${width}x${height})`);
        assertAuditClean(fpsAudit, `First-Open FPS menu ${theme} ${width}x${height}`, { checkContrast: true });
        await browser.key("Escape");
        await browser.waitFor(`!document.querySelector(".pb-picker-menu")`, { timeout: 3000, what: "FPS menu closed" });

        // Agent picker menu (must contain Connect external agent (MCP))
        await fastClick(browser, ".pb-agent-trigger");
        await browser.waitFor(`(() => { const el = document.querySelector(".pb-agent-menu"); return Boolean(el && parseFloat(getComputedStyle(el).opacity) >= 0.99); })()`, { timeout: 4000, what: `Agent menu visible (${theme} ${width}x${height})` });
        const agentMenuText = await browser.evaluate(`document.querySelector(".pb-agent-menu")?.innerText ?? ""`);
        assert.ok(agentMenuText.includes("Connect external agent (MCP)"), `Agent menu must include Connect external agent (MCP) (${theme} ${width}x${height}): ${agentMenuText}`);
        const agentAudit = await browser.auditGeometry({ checkContrast: true });
        assert.ok((agentAudit.metrics?.openMenus?.length ?? 0) >= 1, `Agent menu must be audited (${theme} ${width}x${height})`);
        assertAuditClean(agentAudit, `First-Open Agent menu ${theme} ${width}x${height}`, { checkContrast: true });
        await browser.key("Escape");
        await browser.waitFor(`!document.querySelector(".pb-agent-menu")`, { timeout: 3000, what: "Agent menu closed" });
      }
    }

    // 2. Switch Format to 9:16 + 4K, FPS to 60 fps, Agent to Codex, click starter, attach PNG, verify contrast & send payload.
    await browser.setViewport(1440, 900);
    await browser.setTheme("light");

    await fastClick(browser, ".pb-format-trigger");
    await browser.waitFor(`!!document.querySelector(".pb-picker-menu")`, { timeout: 4000, what: "Format menu for 9:16" });
    await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll(".pb-picker-menu button")].find((el) => /9:16/.test(el.innerText));
      if (!btn) throw new Error("9:16 button not found in Format menu");
      btn.click();
    })()`);
    const menuStillOpen = await browser.evaluate(`Boolean(document.querySelector(".pb-picker-menu"))`);
    if (!menuStillOpen) {
      await fastClick(browser, ".pb-format-trigger");
      await browser.waitFor(`!!document.querySelector(".pb-picker-menu")`, { timeout: 4000, what: "Format menu for 4K" });
    }
    await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll(".pb-picker-menu button")].find((el) => /\\b4K\\b/i.test(el.innerText));
      if (!btn) throw new Error("4K button not found in Format menu");
      btn.click();
    })()`);
    if (await browser.evaluate(`Boolean(document.querySelector(".pb-picker-menu"))`)) {
      await browser.key("Escape");
      await browser.waitFor(`!document.querySelector(".pb-picker-menu")`, { timeout: 3000, what: "Format menu closed after 4K" });
    }
    await browser.waitFor(`/9:16/.test(document.querySelector(".pb-format-trigger")?.innerText ?? "") && /4K/i.test(document.querySelector(".pb-format-trigger")?.innerText ?? "")`,
      { timeout: 4000, what: "Format trigger updated to 9:16 4K" });

    await fastClick(browser, ".pb-fps-trigger");
    await browser.waitFor(`!!document.querySelector(".pb-picker-menu")`, { timeout: 4000, what: "FPS menu for 60 fps" });
    await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll(".pb-picker-menu button, .pb-picker-menu [role='menuitemradio']")].find((el) => /^\\s*60(?:\\s*fps)?\\s*$/i.test(el.innerText));
      if (!btn) throw new Error("60 fps option not found in FPS menu");
      btn.click();
    })()`);
    await browser.waitFor(`!document.querySelector(".pb-picker-menu") && /60\\s*fps/i.test(document.querySelector(".pb-fps-trigger")?.innerText ?? "")`,
      { timeout: 4000, what: "FPS trigger updated to 60 fps" });

    const savedSettings = await browser.waitFor(`window.__capturedSettingsPuts.some((p) => p?.exports?.fps === 60) ? window.__capturedSettingsPuts : null`,
      { timeout: 4000, what: "settings save fired for FPS/format change" });
    assert.ok(savedSettings.some((p) => p?.exports?.aspect === "9:16"), `expected settings PUT with aspect 9:16, got ${JSON.stringify(savedSettings)}`);
    assert.ok(savedSettings.some((p) => p?.exports?.resolution === "4k"), `expected settings PUT with resolution 4k, got ${JSON.stringify(savedSettings)}`);
    assert.ok(savedSettings.some((p) => p?.exports?.fps === 60), `expected settings PUT with fps 60, got ${JSON.stringify(savedSettings)}`);

    // Switch agent to Codex via portaled .pb-agent-menu.
    await fastClick(browser, ".pb-agent-trigger");
    await browser.waitFor(`document.querySelectorAll('.pb-agent-menu [role="menuitemradio"]').length === 2`, { timeout: 4000, what: "agent picker menu with 2 options" });
    await browser.evaluate(`(() => {
      const opt = [...document.querySelectorAll('.pb-agent-menu [role="menuitemradio"]')].find((el) => /Codex/i.test(el.innerText));
      opt?.click();
    })()`);
    await browser.waitFor(`!document.querySelector(".pb-agent-menu") && /Codex/i.test(document.querySelector(".pb-agent-trigger")?.innerText ?? "")`,
      { timeout: 4000, what: "inline agent picker switched to Codex" });

    // Click first starter pill, verify prefill + focus, then swap cleanly to second starter pill.
    await browser.evaluate(`document.querySelectorAll(".pb-starters .pb-starter")[0]?.click()`);
    const firstStarterText = await browser.waitFor(`(() => {
      const ta = document.querySelector(".prompt-box textarea");
      const value = ta?.value ?? "";
      if (value.trim().length <= 10) return null;
      return { value, focused: document.activeElement === ta };
    })()`, { timeout: 3000, what: "clicking starter prefills textarea" });
    assert.ok(firstStarterText.value.trim().length > 10, `clicking starter must prefill textarea: ${JSON.stringify(firstStarterText)}`);
    assert.equal(firstStarterText.focused, true, "clicking starter must focus textarea");

    await browser.evaluate(`document.querySelectorAll(".pb-starters .pb-starter")[1]?.click()`);
    const swappedText = await browser.waitFor(`(() => {
      const value = document.querySelector(".prompt-box textarea")?.value ?? "";
      return value.trim().length > 10 && value !== ${JSON.stringify(firstStarterText.value)} ? value : null;
    })()`, { timeout: 3000, what: "clicking second starter swaps prompt cleanly" });
    assert.ok(swappedText.trim().length > 10 && swappedText !== firstStarterText.value,
      `clicking second starter must swap prompt cleanly (${firstStarterText.value} -> ${swappedText})`);

    // Attach a valid 1x1 PNG via PromptBox's hidden file input before any project exists.
    const pngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2d8AAAAASUVORK5CYII=";
    await browser.evaluate(`(() => {
      const bin = atob(${JSON.stringify(pngBase64)});
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
      const file = new File([bytes], "storyboard.png", { type: "image/png" });
      const input = document.querySelector('.prompt-box input[type="file"]');
      const dt = new DataTransfer();
      dt.items.add(file);
      input.files = dt.files;
      input.dispatchEvent(new Event("change", { bubbles: true }));
    })()`);

    const chip = await browser.waitFor(`(() => {
      const el = document.querySelector(".prompt-box .pb-media-chip:not(.is-uploading):not(.is-error)");
      if (!el) return null;
      return {
        name: el.querySelector(".pb-media-name")?.innerText.trim() ?? "",
        hasThumb: Boolean(el.querySelector("img.pb-media-thumb")),
        sendReady: Boolean(document.querySelector(".prompt-box .pb-send.is-ready:not(:disabled)")),
      };
    })()`, { timeout: 6000, what: "staged media chip and ready Send button" });
    assert.equal(chip.name, "storyboard.png");
    assert.equal(chip.hasThumb, true, "staged image shows thumbnail preview");
    assert.equal(chip.sendReady, true, "Send enables with .is-ready once prompt and media are staged");

    // Let .pb-send's background/color transition settle before sampling computed WCAG AA contrast.
    await browser.evaluate(`(async () => {
      const btn = document.querySelector(".prompt-box .pb-send");
      if (btn && typeof btn.getAnimations === "function") {
        await Promise.all(btn.getAnimations().map((anim) => anim.finished.catch(() => {})));
      }
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    })()`);

    // Audit enabled .pb-send.is-ready in light mode (catches invisible 1.05:1 light-mode Send arrow!).
    assertAuditClean(await browser.auditGeometry({ checkContrast: true }), "First-Open ready-to-send light", { checkContrast: true });

    await fastClick(browser, ".prompt-box .pb-send");
    const sent = await browser.waitFor(`window.__capturedChatBodies.length > 0 ? window.__capturedChatBodies[0] : null`,
      { timeout: 5000, what: "chat submit payload with spec and mediaIds" });
    assert.equal(sent.app, "codex", `expected app="codex" in chat submit: ${JSON.stringify(sent)}`);
    assert.ok(Array.isArray(sent.mediaIds) && sent.mediaIds.length === 1, `expected mediaIds in chat submit: ${JSON.stringify(sent)}`);
    assert.match(sent.text, /storyboard\.png/, `expected staged media filename in prompt text: ${JSON.stringify(sent)}`);
    assert.equal(sent.spec?.aspect, "9:16", `expected spec.aspect="9:16" in chat submit: ${JSON.stringify(sent)}`);
    assert.equal(sent.spec?.resolution, "4k", `expected spec.resolution="4k" in chat submit: ${JSON.stringify(sent)}`);
    assert.equal(sent.spec?.width, 2160, `expected spec.width=2160 in chat submit: ${JSON.stringify(sent)}`);
    assert.equal(sent.spec?.height, 3840, `expected spec.height=3840 in chat submit: ${JSON.stringify(sent)}`);
    assert.equal(sent.spec?.fps, 60, `expected spec.fps=60 in chat submit: ${JSON.stringify(sent)}`);
  } finally {
    await browser.evaluate(`(() => {
      if (window.__origFetchPickers) window.fetch = window.__origFetchPickers;
      delete window.__mockAgentsReady;
      delete window.__capturedSettingsPuts;
      delete window.__capturedChatBodies;
    })()`);
    // Restore default export settings so seeded project tests see standard 16:9 1080p 30fps.
    const key = await ctx.reviewKey();
    await ctx.server.api("/api/dashboard/settings", {
      method: "PUT",
      headers: { "x-kino-review": key },
      body: { exports: { aspect: "16:9", resolution: "1080p", fps: 30 } },
    });
    await browser.setViewport(1440, 900);
    await browser.setTheme("dark");
  }

  await ensureSeeded();
});

test("dual-theme rendered WCAG AA contrast on Stage, .lane-now, Voice banner and Settings", async () => {
  await ensureSeeded();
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
  await ensureSeeded();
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
  await ensureSeeded();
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
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setTheme("dark");
  await openScreen(browser, "stage");

  // 1. Spoof hidden window (both visibilityState="hidden" and hidden=true, as the browser sets
  //    them together) and measure RAF churn over 400 ms while idle (zero legacy bot loop).
  const quiet = await browser.evaluate(`(async () => {
    const visDesc = Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState");
    const hidDesc = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    document.dispatchEvent(new Event("visibilitychange"));
    await new Promise((resolve) => setTimeout(resolve, 100));
    let rafCalls = 0;
    const origRaf = window.requestAnimationFrame;
    window.requestAnimationFrame = function patchedRaf(cb) { rafCalls += 1; return origRaf.call(window, cb); };
    try {
      await new Promise((resolve) => setTimeout(resolve, 400));
    } finally {
      window.requestAnimationFrame = origRaf;
      if (visDesc) Object.defineProperty(document, "visibilityState", visDesc);
      else delete document.visibilityState;
      if (hidDesc) Object.defineProperty(document, "hidden", hidDesc);
      else delete document.hidden;
      document.dispatchEvent(new Event("visibilitychange"));
    }
    return { rafCalls, hasLegacyLoop: "kinoBotLoop" in window, legacyBots: document.querySelectorAll("svg.bot").length };
  })()`);
  assert.equal(quiet.rafCalls, 0, `hidden window scheduled ${quiet.rafCalls} requestAnimationFrame calls while idle`);
  assert.equal(quiet.hasLegacyLoop, false, "legacy window.kinoBotLoop must not exist");
  assert.equal(quiet.legacyBots, 0, "legacy svg.bot elements must not exist");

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

test("chat-first product coherence and studio discoverability in both dark and light themes", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setZoom(1);

  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    await openScreen(browser, "stage");

    // 1. Top bar has "Chat" toggle (not "History") and #project-name opens Project Switcher with all 4 actions.
    const topToggleText = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.innerText.trim()`);
    assert.equal(topToggleText, "Chat", `top bar toggle should say Chat in ${theme}, got ${topToggleText}`);

    await fastClick(browser, "#project-name");
    await browser.waitFor(`!!${q(".project-switcher-menu")}`, { what: `project switcher (${theme})` });
    const switcherItems = await browser.evaluate(`[...document.querySelectorAll('.project-switcher-menu [role="menuitem"]')].map((el) => el.innerText.replace(/\\s+/g, " ").trim())`);
    for (const expected of ["New video", "Brief & files", "All projects", "Studio library"]) {
      assert.ok(switcherItems.some((item) => item.includes(expected)), `Project Switcher missing "${expected}" in ${theme}: ${JSON.stringify(switcherItems)}`);
    }
    await browser.key("Escape");
    await browser.waitFor(`!${q(".project-switcher-menu")}`, { what: "close project switcher" });

    // 2. Chat panel defaults to Chat tab with External MCP controls, composer placeholder, expanded newest MCP work group, + Studio picker, and zero stale copy.
    const topMcpBadge = await browser.evaluate(`(() => {
      const el = document.querySelector(".top-right .mcp-badge");
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 ? el.innerText.replace(/\\s+/g, " ").trim() : null;
    })()`);
    assert.equal(topMcpBadge, "Claude Code MCP", `Top bar External MCP chip should read "Claude Code MCP" (${theme})`);

    const chatOpen = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.getAttribute("aria-pressed") === "true"`);
    if (!chatOpen) await fastClick(browser, ".top-right .history-toggle");
    await browser.waitFor(`!!${q("#panel-chat")}`, { what: `Chat panel (${theme})` });
    const chatState = await browser.evaluate(`(() => {
      const tab = document.querySelector("#tab-chat");
      const input = document.querySelector("#panel-chat #message-text");
      const text = document.querySelector("#panel-chat")?.innerText ?? "";
      const mcpBadge = document.querySelector("#panel-chat .chat-mcp-badge")?.innerText.replace(/\\s+/g, " ").trim() ?? "";
      const holdBtn = document.querySelector("#panel-chat .chat-hold-btn")?.innerText.replace(/\\s+/g, " ").trim() ?? "";
      const workGroups = [...document.querySelectorAll("#panel-chat .chat-work")];
      const newest = workGroups.at(-1) ?? null;
      const newestToggle = newest?.querySelector(".chat-work-toggle") ?? null;
      const newestSteps = newest?.querySelectorAll(".chat-work-steps .chat-step").length ?? 0;
      return {
        selected: tab?.getAttribute("aria-selected"),
        placeholder: input?.getAttribute("placeholder") ?? "",
        stale: /Note for|Not connected/i.test(text),
        mcpBadge,
        holdBtn,
        workGroupCount: workGroups.length,
        newestOpen: Boolean(newest?.classList.contains("open")) && newestToggle?.getAttribute("aria-expanded") === "true",
        newestSteps,
      };
    })()`);
    assert.equal(chatState.selected, "true", `Chat tab should be selected by default (${theme})`);
    assert.equal(chatState.placeholder, "Message Claude Code (MCP)", `Chat composer placeholder for MCP-seeded project (${theme})`);
    assert.equal(chatState.mcpBadge, "External MCP", `Chat header External MCP badge (${theme})`);
    assert.equal(chatState.holdBtn, "Pause edits", `Chat header Pause edits button (${theme})`);
    assert.ok(chatState.workGroupCount >= 1, `Expected at least one MCP work group in Chat (${theme})`);
    assert.equal(chatState.newestOpen, true, `Newest MCP work group should be expanded by default (${theme})`);
    assert.ok(chatState.newestSteps >= 1, `Expanded newest MCP work group should show tool steps (${theme})`);
    assert.equal(chatState.stale, false, `Chat panel must have zero stale MCP-first copy (${theme})`);

    await fastClick(browser, ".chat-plus-btn");
    const popoverRect = await browser.waitFor(`(() => {
      const el = document.querySelector(".studio-popover");
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 ? { left: r.left, right: r.right, top: r.top, bottom: r.bottom, iw: window.innerWidth, ih: window.innerHeight, count: el.querySelectorAll('[role="menuitem"]').length } : null;
    })()`, { timeout: 3000, what: `+ Studio picker popover (${theme})` });
    assert.ok(popoverRect.left >= 0 && popoverRect.right <= popoverRect.iw && popoverRect.top >= 0 && popoverRect.bottom <= popoverRect.ih,
      `+ Studio popover clipped viewport (${theme}): ${JSON.stringify(popoverRect)}`);
    assert.ok(popoverRect.count >= 8, `+ Studio popover should list studio tools + Library (${theme})`);
    await browser.key("Escape");
    await browser.waitFor(`!${q(".studio-popover")}`, { what: "close studio popover" });

    // 3. Settings > Agents shows live installed app status (Recheck) and collapses external MCP by default.
    await openScreen(browser, "settings");
    const settingsAgents = await browser.evaluate(`(() => {
      const recheck = document.querySelector("#set-apps-recheck");
      const rows = document.querySelectorAll(".set-app-row").length;
      const toggle = document.querySelector("#set-external-toggle");
      const body = document.querySelector("#set-external-mcp");
      return {
        recheckText: recheck?.innerText.trim() ?? "",
        rows,
        expanded: toggle?.getAttribute("aria-expanded"),
        bodyMounted: Boolean(body),
      };
    })()`);
    assert.ok(/Recheck|Checking/i.test(settingsAgents.recheckText), `Settings > Agents Recheck button missing (${theme}): ${settingsAgents.recheckText}`);
    assert.ok(settingsAgents.rows >= 3, `Settings > Agents should list installed app rows (${theme})`);
    assert.equal(settingsAgents.expanded, "false", `external MCP disclosure should start collapsed (${theme})`);
    assert.equal(settingsAgents.bodyMounted, false, `external MCP body should not mount while collapsed (${theme})`);

    // 4. Library opens on Studio tab by default with loaded stills (noneCount === 0).
    await openScreen(browser, "library");
    const libStats = await browser.waitFor(`(() => {
      const current = document.querySelector('.lib-kinds .lib-pick[aria-current="true"]')?.innerText.trim() ?? "";
      const cards = document.querySelectorAll(".lib-grid .lib-card").length;
      const imgs = [...document.querySelectorAll(".lib-grid .lib-img")];
      const noneCount = document.querySelectorAll(".lib-grid .lib-none").length;
      if (!cards || imgs.length < cards) return null;
      if (imgs.some((img) => !img.complete || img.naturalWidth === 0)) return null;
      return { current, cards, loaded: imgs.length, noneCount };
    })()`, { timeout: 10_000, what: `Library Studio tab stills (${theme})` });
    assert.match(libStats.current, /^Studio\b/i, `Library must open on Studio tab by default (${theme})`);
    assert.equal(libStats.noneCount, 0, `Library Studio tab must have 0 broken/missing stills (${theme})`);
    assert.ok(libStats.loaded >= 10, `Library Studio tab must load all studio stills (${theme})`);
  }

  // 5. Clicking "+ New video" in Project Switcher opens empty PromptBox with studio starter chips and zero "kino setup" button in both themes.
  await openScreen(browser, "stage");
  await fastClick(browser, "#project-name");
  await browser.waitFor(`!!${q(".project-switcher-menu")}`, { what: "project switcher for New video" });
  await browser.evaluate(`(() => {
    const btn = [...document.querySelectorAll('.project-switcher-menu [role="menuitem"]')].find((el) => /new video/i.test(el.innerText));
    if (!btn) throw new Error("New video item not found in project switcher");
    btn.click();
  })()`);
  await browser.waitFor(`!!${q(".prompt-box")}`, { timeout: 5000, what: "empty PromptBox after New video" });
  // The home screen lists the person's other recent videos as posters above the prompt box.
  const recent = await browser.evaluate(`[...document.querySelectorAll(".home-recent-card")].map((el) => ({ name: el.querySelector(".home-recent-name")?.innerText ?? "", poster: Boolean(el.querySelector(".home-recent-poster")), inside: el.getBoundingClientRect().bottom <= document.querySelector(".prompt-box").getBoundingClientRect().top }))`);
  assert.ok(recent.some((card) => /Launch Reel/i.test(card.name)), `home screen should list recent videos: ${JSON.stringify(recent)}`);
  assert.ok(recent.length <= 4 && recent.every((card) => card.poster && card.inside), `recent videos: four at most, each a poster above the prompt box: ${JSON.stringify(recent)}`);
  for (const theme of ["dark", "light"]) {
    await browser.setTheme(theme);
    const emptyPrompt = await browser.evaluate(`(() => {
      const box = document.querySelector(".prompt-box");
      if (!box) return null;
      return {
        starters: [...box.querySelectorAll(".pb-starter")].map((el) => el.innerText.trim()),
        hasKinoSetup: /kino setup/i.test(box.innerText),
      };
    })()`);
    assert.ok(emptyPrompt, `empty PromptBox should render after New video (${theme})`);
    assert.ok(emptyPrompt.starters.length >= 4, `PromptBox should render studio starter chips (${theme}): ${JSON.stringify(emptyPrompt.starters)}`);
    assert.equal(emptyPrompt.hasKinoSetup, false, `PromptBox must not show "kino setup" (${theme})`);
  }

  // Switch back to rich project via Project Switcher.
  await browser.setTheme("dark");
  await fastClick(browser, "#project-name");
  await browser.waitFor(`!!${q(".project-switcher-menu")}`, { what: "project switcher to return to rich" });
  await browser.evaluate(`(() => {
    const btn = [...document.querySelectorAll('.project-switcher-menu [role="menuitemradio"]')].find((el) => /Launch Reel/i.test(el.innerText));
    if (!btn) throw new Error("Launch Reel not found in project switcher");
    btn.click();
  })()`);
  await browser.waitFor(`document.querySelector("#project-name")?.innerText.includes("Launch Reel")`, { timeout: 5000, what: "switched back to Launch Reel" });
});

test("active render bar overflow guard with Chat open at 1440x900 and 960x700 in dark and light themes", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await openScreen(browser, "stage");
  const chatOpen = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.getAttribute("aria-pressed") === "true"`);
  if (!chatOpen) await fastClick(browser, ".top-right .history-toggle");
  await browser.waitFor(`!!${q("#panel-chat")}`, { what: "Chat panel open for render bar guard" });

  const renderJob = {
    id: "R9",
    projectId: "rich",
    status: "running",
    quality: "draft",
    format: "mp4",
    fps: 30,
    duration: 8052 / 30,
    progress: 4159 / 8052,
    startedAt: new Date(Date.now() - 25_000).toISOString(),
  };

  try {
    await browser.evaluate(`window.__kinoTestPushEvent(${JSON.stringify({ type: "render", projectId: "rich", job: renderJob })})`);
    await browser.waitFor(`(document.querySelector(".voice.is-render .voice-line > span")?.innerText ?? "").includes("Rendering frame 4159 of 8052.")`, {
      timeout: 5000,
      what: "active render bar with 4159 of 8052 frame text",
    });

    for (const theme of ["dark", "light"]) {
      await browser.setTheme(theme);
      await browser.setZoom(1);
      for (const [width, height] of [[1440, 900], [960, 700]]) {
        await browser.setViewport(width, height);
        const stillOpen = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.getAttribute("aria-pressed") === "true"`);
        if (!stillOpen) await fastClick(browser, ".top-right .history-toggle");
        await browser.waitFor(`!!${q("#panel-chat")}`, { what: `Chat panel open at ${width}x${height} ${theme}` });
        await browser.waitFor(`(document.querySelector(".stage")?.getAnimations?.() ?? []).length === 0`, { timeout: 2000, what: `stage FLIP settled at ${width}x${height} ${theme}` }).catch(() => {});
        const metrics = await browser.evaluate(`(() => {
          const voice = document.querySelector(".voice.is-render");
          const lineSpan = voice?.querySelector(".voice-line > span");
          const cancelBtn = voice?.querySelector(".voice-answers button");
          if (!voice || !lineSpan || !cancelBtn) return null;
          const voiceRect = voice.getBoundingClientRect();
          const cancelRect = cancelBtn.getBoundingClientRect();
          return {
            text: lineSpan.innerText.trim(),
            scrollWidth: lineSpan.scrollWidth,
            clientWidth: lineSpan.clientWidth,
            cancelText: cancelBtn.innerText.trim(),
            cancelRect: { left: cancelRect.left, right: cancelRect.right, top: cancelRect.top, bottom: cancelRect.bottom, height: cancelRect.height },
            voiceRect: { left: voiceRect.left, right: voiceRect.right, top: voiceRect.top, bottom: voiceRect.bottom },
            innerWidth: window.innerWidth,
            hasUsing: Boolean(voice.querySelector(".voice-using")),
            hasTools: Boolean(voice.querySelector(".voice-tools")),
          };
        })()`);
        assert.ok(metrics, `render bar elements missing at ${width}x${height} ${theme}`);
        assert.equal(metrics.text, "Rendering frame 4159 of 8052.", `render bar frame text at ${width}x${height} ${theme}`);
        assert.ok(
          metrics.scrollWidth <= metrics.clientWidth + 1,
          `render bar text truncated at ${width}x${height} ${theme}: scrollWidth=${metrics.scrollWidth} > clientWidth=${metrics.clientWidth}`,
        );
        assert.equal(metrics.cancelText, "Cancel", `render bar button text at ${width}x${height} ${theme}`);
        assert.ok(
          metrics.cancelRect.left >= metrics.voiceRect.left - 1
            && metrics.cancelRect.right <= metrics.voiceRect.right + 1
            && metrics.cancelRect.right <= metrics.innerWidth,
          `Cancel button overflowed at ${width}x${height} ${theme}: ${JSON.stringify({ cancelRect: metrics.cancelRect, voiceRect: metrics.voiceRect, innerWidth: metrics.innerWidth })}`,
        );
        assert.ok(metrics.cancelRect.height >= 31.5, `Cancel button shorter than 32 px at ${width}x${height} ${theme}: ${metrics.cancelRect.height}`);
        assert.equal(metrics.hasUsing, false, `.voice-using must not render during active render (${width}x${height} ${theme})`);
        assert.equal(metrics.hasTools, false, `.voice-tools must not render during active render (${width}x${height} ${theme})`);

        const audit = await browser.auditGeometry({ checkContrast: true });
        assertAuditClean(audit, `active render bar with chat ${width}x${height} ${theme}`, { checkContrast: true });
      }
    }
  } finally {
    await browser.evaluate(`window.__kinoTestPushEvent(${JSON.stringify({
      type: "render",
      projectId: "rich",
      job: { ...renderJob, status: "canceled", finishedAt: new Date().toISOString() },
    })})`);
    await browser.waitFor(`!document.querySelector(".voice.is-render")`, { timeout: 3000, what: "active render bar cleared" }).catch(() => {});
    await browser.setViewport(1440, 900);
    await browser.setTheme("dark");
  }
});

test("double-click Render/Share guard and Chat Undo confirmation with typing safety", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setTheme("dark");
  await openScreen(browser, "stage");

  // 1. Rapid double-click on Render sends at most ONE POST /api/dashboard/renders.
  await browser.evaluate(`(() => {
    window.__origFetchDbl = window.fetch.bind(window);
    window.__dblCounts = { renders: 0, shares: 0 };
    window.fetch = async (input, init = {}) => {
      const url = typeof input === "string" ? input : input?.url ?? "";
      const method = (init?.method || "GET").toUpperCase();
      if (method === "POST" && (url.includes("/api/dashboard/act/render") || url.includes("/api/dashboard/renders"))) {
        window.__dblCounts.renders += 1;
        await new Promise((r) => setTimeout(r, 150));
        return new Response(JSON.stringify({ isError: true, text: "guard-short-circuit" }), { status: 200, headers: { "Content-Type": "application/json" } });
      }
      if (method === "POST" && (url.includes("/api/dashboard/act/project") || url.includes("/api/dashboard/shares"))) {
        const bodyText = String(init?.body || "");
        if (url.includes("/shares") || bodyText.includes('"share"')) {
          window.__dblCounts.shares += 1;
          await new Promise((r) => setTimeout(r, 150));
          return new Response(JSON.stringify({ isError: true, text: "guard-short-circuit" }), { status: 200, headers: { "Content-Type": "application/json" } });
        }
      }
      return window.__origFetchDbl(input, init);
    };
  })()`);
  try {
    await browser.evaluate(`(() => {
      const btn = document.querySelector(".top-render");
      btn.click();
      btn.click();
    })()`);
    await sleep(220);
    const countsAfterRender = await browser.evaluate(`window.__dblCounts`);
    assert.equal(countsAfterRender.renders, 1, `rapid double-click on Render should send at most 1 POST, got ${countsAfterRender.renders}`);

    // Rapid double-click on Share link creation sends at most ONE POST /api/dashboard/shares.
    await fastClick(browser, "#share-button");
    await browser.waitFor(`!!${q("#share-box")}`, { timeout: 4000, what: "ShareBox open" });
    const hasMakeBtn = await browser.evaluate(`(() => {
      const btn = [...document.querySelectorAll("#share-box button")].find((b) => /create|make|new link|copy link/i.test(b.innerText));
      if (!btn) return false;
      btn.click();
      btn.click();
      return true;
    })()`);
    if (hasMakeBtn) {
      await sleep(220);
      const countsAfterShare = await browser.evaluate(`window.__dblCounts`);
      assert.ok(countsAfterShare.shares <= 1, `rapid double-click on Share should send at most 1 POST, got ${countsAfterShare.shares}`);
    }
    await fastClick(browser, "#share-button");
    await browser.waitFor(`!${q("#share-box")}`, { timeout: 3000, what: "ShareBox closed" });
  } finally {
    await browser.evaluate(`(() => {
      if (window.__origFetchDbl) window.fetch = window.__origFetchDbl;
      delete window.__dblCounts;
    })()`);
  }

  // 2. Chat Undo requires confirmation; typing "yes no" in Chat input does NOT trigger Undo.
  const chatOpen = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.getAttribute("aria-pressed") === "true"`);
  if (!chatOpen) await fastClick(browser, ".top-right .history-toggle");
  await browser.waitFor(`!!${q("#panel-chat")}`, { what: "Chat panel open for Undo guard" });
  const revBefore = (await (await ctx.server.api("/api/dashboard/snapshot?project=rich")).json()).record.revision;

  await browser.waitFor(`!![...document.querySelectorAll("#panel-chat .chat-step-btn")].find((b) => /Undo/i.test(b.innerText))`, { timeout: 4000, what: "Undo button in Chat work group" });
  await browser.evaluate(`(() => {
    const btn = [...document.querySelectorAll("#panel-chat .chat-step-btn")].find((b) => /Undo/i.test(b.innerText));
    btn?.click();
  })()`);
  await browser.waitFor(`!!document.querySelector(".voice.is-ask")`, { timeout: 4000, what: "inline Undo confirmation in Voice" });
  const revAfterClick = (await (await ctx.server.api("/api/dashboard/snapshot?project=rich")).json()).record.revision;
  assert.equal(revAfterClick, revBefore, "clicking Undo in Chat must not revert before confirmation");

  // Type "yes no" into Chat input while inline Undo confirmation is visible.
  await browser.evaluate(`document.querySelector("#panel-chat #message-text")?.focus()`);
  for (const ch of ["y", "e", "s", " ", "n", "o"]) await browser.key(ch);
  await sleep(120);
  const afterTyping = await browser.evaluate(`({
    askVisible: Boolean(document.querySelector(".voice.is-ask")),
    inputValue: document.querySelector("#panel-chat #message-text")?.value ?? "",
  })`);
  assert.equal(afterTyping.askVisible, true, 'typing "yes no" in Chat input must NOT trigger or dismiss inline Undo');
  assert.equal(afterTyping.inputValue, "yes no", 'Chat input must receive "yes no"');
  const revAfterTyping = (await (await ctx.server.api("/api/dashboard/snapshot?project=rich")).json()).record.revision;
  assert.equal(revAfterTyping, revBefore, 'typing "yes no" in Chat input must NOT revert the project');

  // Dismiss inline Undo confirmation cleanly via its "Keep" button and clear chat draft.
  await browser.evaluate(`(() => {
    const keep = [...document.querySelectorAll(".voice.is-ask button")].find((b) => /keep/i.test(b.innerText));
    keep?.click();
    const input = document.querySelector("#panel-chat #message-text");
    if (input) {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set;
      setter.call(input, "");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  })()`);
  await browser.waitFor(`!document.querySelector(".voice.is-ask")`, { timeout: 3000, what: "inline Undo confirmation dismissed" });
});

test("render stage labels, anti-flicker voice-line stability, and zero robot avatars", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setTheme("dark");
  await openScreen(browser, "stage");

  // Open Session view inside AgentPane so Renders list + Agents section (<AgentMark />) are both visible.
  await browser.evaluate(`document.activeElement?.blur()`);
  await browser.key(":");
  await browser.waitFor(`!!document.querySelector("#command-input")`, { timeout: 5000, what: "command list for session" });
  await browser.click(`[...document.querySelectorAll("#command-list [role=option]")].find((el) => el.querySelector(".command-words")?.textContent === "session")`, "session command");
  await browser.waitFor(`!!document.querySelector("#panel-session")`, { timeout: 4000, what: "SessionPane mounted" });

  // Verify AgentMark presence and zero legacy robot avatars anywhere in DOM.
  const markCheck = await browser.evaluate(`({
    marks: document.querySelectorAll("svg.agent-mark[data-state]").length,
    legacyBots: document.querySelectorAll("svg.bot, .stage-bot, .presence-bot, .agent-bot").length,
    hasLegacyLoop: "kinoBotLoop" in window,
  })`);
  assert.ok(markCheck.marks >= 1, `expected at least one svg.agent-mark[data-state], got ${JSON.stringify(markCheck)}`);
  assert.equal(markCheck.legacyBots, 0, `expected zero legacy robot avatar nodes, got ${markCheck.legacyBots}`);
  assert.equal(markCheck.hasLegacyLoop, false, "expected zero window.kinoBotLoop");

  const baseJob = {
    id: "R42",
    projectId: "rich",
    status: "running",
    stage: "render",
    quality: "final",
    format: "mp4",
    rev: 2,
    fps: 30,
    duration: 100 / 30,
    progress: 10 / 100,
    startedAt: new Date(Date.now() - 4_000).toISOString(),
  };

  try {
    // 1. Frame increments during rendering must NOT remount .voice-line (anti-flicker guard).
    await browser.evaluate(`window.__kinoTestPushEvent(${JSON.stringify({ type: "render", projectId: "rich", job: baseJob })})`);
    await browser.waitFor(`!!document.querySelector(".voice.is-render .voice-line")`, { timeout: 4000, what: "voice-line during render" });
    await browser.evaluate(`window.__voiceLineNode = document.querySelector(".voice.is-render .voice-line"); true`);
    for (const done of [25, 40]) {
      await browser.evaluate(`window.__kinoTestPushEvent(${JSON.stringify({ type: "render", projectId: "rich", job: { ...baseJob, progress: done / 100 } })})`);
      await sleep(60);
      const sameNode = await browser.evaluate(`document.querySelector(".voice.is-render .voice-line") === window.__voiceLineNode`);
      assert.equal(sameNode, true, `.voice-line must not remount on frame increment (frame ${done})`);
    }

    // 2. Stages encode / verify / saving show human stage words (NOT 0%) in SessionPane Renders list,
    //    sync with topbar, and hide Cancel (×) during saving.
    for (const [stage, label, cancelable] of [
      ["encode", "Encoding", true],
      ["verify", "Verifying", true],
      ["saving", "Saving", false],
    ]) {
      await browser.evaluate(`window.__kinoTestPushEvent(${JSON.stringify({
        type: "render",
        projectId: "rich",
        job: { ...baseJob, stage, progress: 0 },
      })})`);
      const stageState = await browser.waitFor(`(() => {
        const row = document.querySelector("#panel-session .render-row");
        const top = document.querySelector(".top-render");
        if (!row || !top) return null;
        const rowText = row.innerText.replace(/\\s+/g, " ").trim();
        const topText = top.innerText.replace(/\\s+/g, " ").trim();
        if (!rowText.includes(${JSON.stringify(label)})) return null;
        const sessionCancel = Boolean(row.querySelector('button[aria-label*="Cancel"]'));
        const voiceCancel = [...document.querySelectorAll(".voice.is-render button")].some((b) => /Cancel/i.test(b.innerText));
        return { rowText, topText, sessionCancel, voiceCancel };
      })()`, { timeout: 4000, what: `render stage ${stage} (${label}) in SessionPane` });
      assert.ok(!stageState.rowText.includes("0%"), `SessionPane must not show 0% during ${stage}: ${stageState.rowText}`);
      assert.ok(stageState.topText.includes(label), `topbar must sync stage ${label}: ${stageState.topText}`);
      assert.equal(stageState.sessionCancel, cancelable, `SessionPane Cancel visibility during ${stage}`);
      assert.equal(stageState.voiceCancel, cancelable, `Voice Cancel visibility during ${stage}`);
    }
  } finally {
    await browser.evaluate(`(() => {
      delete window.__voiceLineNode;
      window.__kinoTestPushEvent(${JSON.stringify({ type: "render", projectId: "rich", job: { ...baseJob, status: "canceled", finishedAt: new Date().toISOString() } })});
    })()`);
    await browser.waitFor(`!document.querySelector(".voice.is-render")`, { timeout: 3000, what: "render cleared" }).catch(() => {});
  }
});

test("archiving last project recovers cleanly and Delete on Trash tab does not delete active projects", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900);
  await browser.setTheme("dark");
  await openScreen(browser, "projects");

  // 1. Archive empty-1s first so Trash is non-empty while rich remains active.
  await fastClick(browser, 'button[aria-label="Move empty-1s to Trash"]');
  await browser.waitFor(`!!document.querySelector(".confirm")`, { timeout: 3000, what: "archive confirm for empty-1s" });
  await browser.key("y");
  await browser.waitFor(`!document.querySelector('button[aria-label="Move empty-1s to Trash"]')`, { timeout: 5000, what: "empty-1s archived" });

  // 2. Switch to Trash tab and press Delete & Backspace: must NOT archive hidden active project "rich".
  await browser.evaluate(`(() => {
    const tab = [...document.querySelectorAll(".projects2 .ui-seg-item")].find((el) => /^Trash\\b/i.test(el.innerText.trim()));
    tab?.click();
  })()`);
  await browser.waitFor(`!!document.querySelector('ul[aria-label="Trash"] .proj-row')`, { timeout: 5000, what: "Trash list showing empty-1s" });
  await browser.evaluate(`document.activeElement?.blur()`);
  await browser.key("Delete");
  await browser.key("Backspace");
  await sleep(150);
  const confirmOnTrash = await browser.evaluate(`Boolean(document.querySelector(".confirm"))`);
  assert.equal(confirmOnTrash, false, "Delete/Backspace on Trash tab must not open archive confirm for hidden active project");
  const snapAfterTrashDelete = await (await ctx.server.api("/api/dashboard/snapshot")).json();
  assert.ok(snapAfterTrashDelete.projects.some((p) => p.id === "rich"), "rich project must stay active after pressing Delete on Trash tab");

  // 3. Switch back to Mine tab and archive the LAST active project ("rich"): must recover cleanly to Projection Gate.
  await browser.evaluate(`(() => {
    const tab = [...document.querySelectorAll(".projects2 .ui-seg-item")].find((el) => /^Mine\\b/i.test(el.innerText.trim()));
    tab?.click();
  })()`);
  await browser.waitFor(`!!document.querySelector('button[aria-label="Move rich to Trash"]')`, { timeout: 5000, what: "Mine list showing rich" });
  await fastClick(browser, 'button[aria-label="Move rich to Trash"]');
  await browser.waitFor(`!!document.querySelector(".confirm")`, { timeout: 3000, what: "archive confirm for rich" });
  await browser.key("y");
  await browser.waitFor(`!document.querySelector('button[aria-label="Move rich to Trash"]')`, { timeout: 5000, what: "rich archived" });

  // Returning to Stage must cleanly show the 0-project First-Open canvas with no stuck dead stage.
  await browser.key("F1");
  await browser.waitFor(`!!document.querySelector(".first-open-canvas .stage-backdrop")`, { timeout: 6000, what: "First-Open centerpiece after archiving last project" });
  const recovered = await browser.evaluate(`({
    hasGate: Boolean(document.querySelector(".first-open-canvas .stage-backdrop")),
    tlVisible: Boolean(document.querySelector(".p-timeline") && getComputedStyle(document.querySelector(".p-timeline")).display !== "none"),
    hasRender: Boolean(document.querySelector(".topline .top-render")),
  })`);
  assert.equal(recovered.hasGate, true, "First-Open centerpiece renders cleanly after archiving last project");
  assert.equal(recovered.tlVisible, false, "TimelinePane stays hidden after archiving last project");
  assert.equal(recovered.hasRender, false, "Render button stays hidden after archiving last project");
});
