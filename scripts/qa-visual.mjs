#!/usr/bin/env node
// Tier C one-command hand-run Electron visual QA matrix (NOT part of npm test).
// Builds if changed, launches the real Electron desktop app hidden, unfocusable and muted on a
// temporary profile and data folder, seeds deterministic empty-1s and rich projects, captures:
//   - 2 themes (dark, light) x 4 widths (960x700, 1160x760, 1440x900, 1720x980) + 125% & 150% zoom
//     across reachable screens (stage, stage-timeline, stage-history, try-pick, brief, projects,
//     settings, crew, inspire, library, share)
//   - hover, tooltip-clamping and focus-visible captures in both themes
//   - 2x Retina beginFrameSubscription tiled contact sheets for theme switch, History toggle,
//     Timeline toggle and Settings -> Stage return
// Runs the shared DOM geometry/contrast/no-scroll audit on every state, writes report.json + PNGs
// into .local/qa-visual/<timestamp>/, supports --baseline <dir> pixel diffs (tests/golden/compare.mjs),
// and auto-prunes older runs keeping only the last 3 runs.
//
//   npm run qa:visual [-- --baseline <dir>] [-- --out <dir>] [-- --quick] [-- --no-build]
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { _electron as electron } from "playwright-core";
import { auditPageGeometry } from "../tests/dashboard-browser.support.mjs";
import { comparePixels, decodePng, encodePng, MAX_MISMATCH_RATIO } from "../tests/golden/compare.mjs";

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const require = createRequire(import.meta.url);
const QA_BASE = path.join(root, ".local", "qa-visual");
const KEEP_RUNS = 3;

const WIDTHS = [
  [960, 700],
  [1160, 760],
  [1440, 900],
  [1720, 980],
];
const FIRST_OPEN_WIDTHS = [
  [1440, 900],
  [960, 700],
  [760, 560],
];

function parseArgs(argv) {
  const opts = { baseline: null, out: null, quick: false, build: true };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--quick") { opts.quick = true; continue; }
    if (arg === "--no-build") { opts.build = false; continue; }
    if (arg === "--baseline" && argv[i + 1]) { opts.baseline = path.resolve(argv[++i]); continue; }
    if (arg === "--out" && argv[i + 1]) { opts.out = path.resolve(argv[++i]); continue; }
    throw new Error(`Unknown option: ${arg}`);
  }
  return opts;
}

function timestampId() {
  return new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
}

async function pruneOldRuns(baseDir, keep = KEEP_RUNS) {
  if (!existsSync(baseDir)) return [];
  const entries = (await readdir(baseDir, { withFileTypes: true }))
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
  const removed = [];
  while (entries.length > keep) {
    const oldest = entries.shift();
    await rm(path.join(baseDir, oldest), { recursive: true, force: true });
    removed.push(oldest);
  }
  return removed;
}

async function waitForRuntime(profile, timeoutMs = 30_000) {
  const file = path.join(profile, "runtime.json");
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const text = await readFile(file, "utf8");
      const parsed = JSON.parse(text);
      if (parsed?.origin && parsed?.ownerToken) return parsed;
    } catch { /* starting */ }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`Timed out waiting for ${file}`);
}

async function seedProjects(runtime) {
  const call = async (verb, body, session = "qa-visual-agent-1") => {
    const response = await fetch(`${runtime.origin}/api/agent/${verb}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Kino-Owner": runtime.ownerToken,
        "x-kino-session": session,
      },
      body: JSON.stringify({ client: "claude-code", ...body }),
    });
    if (response.status !== 200) throw new Error(`${verb} returned ${response.status}: ${(await response.text()).slice(0, 200)}`);
    return response.json();
  };

  await call("project", { action: "create", id: "empty-1s", name: "Empty 1s", width: 1280, height: 720, duration: 1 });
  await call("project", { action: "create", id: "rich", name: "QA Visual Reel", width: 1280, height: 720, duration: 6 });
  await call("edit", {
    project: "rich",
    ops: [
      { op: "add_layer", type: "rectangle", name: "Backdrop", x: 0, y: 0, width: 1280, height: 720, fill: "#12151a" },
      { op: "add_layer", type: "text", name: "Headline", text: "Visual QA Matrix", x: 140, y: 210, width: 1000, height: 140, fontSize: 84, color: "#f4f2ec" },
      { op: "add_layer", type: "text", name: "Subhead", text: "Deterministic Electron capture", x: 140, y: 370, width: 840, height: 80, fontSize: 36, color: "#c9c6be" },
      { op: "add_layer", type: "rectangle", name: "AccentBar", x: 140, y: 470, width: 320, height: 14, fill: "#f7d417", fillStyle: "crosshatch", hatchGap: 10 },
      { op: "update_scene", finish: { grain: 0.25, vignette: 0.35 } },
    ],
  });
  await call("notes", { project: "rich", action: "set_plan", steps: ["Build scenes", "Check themes", "Verify motion"] });
  await call("notes", { project: "rich", action: "add", text: "Check contrast in light theme.", time: 1.5 });
  // Seed an ask/pick question round cleanly so the try-pick flow is reachable without spawning renders.
  const askRes = await call("notes", {
    project: "rich",
    action: "ask",
    question: "Which opener pacing reads cleaner?",
    options: [
      { name: "Snappy 0.3s entry", detail: "Tight title reveal" },
      { name: "Measured 0.6s entry", detail: "Slower title fade" },
    ],
  }).catch(() => null);
  return { askId: askRes?.data?.ids?.[0] ?? null };
}

async function launchHiddenApp({ dataDir, profileDir, dpr = 1 }) {
  const args = [root, `--user-data-dir=${profileDir}`];
  if (dpr !== 1) args.push(`--force-device-scale-factor=${dpr}`);
  const app = await electron.launch({
    executablePath: require("electron"),
    args,
    env: { ...process.env, MOTION_DATA_DIR: path.resolve(dataDir) },
  });
  const page = await app.firstWindow();
  await app.evaluate(({ BrowserWindow }) => {
    for (const w of BrowserWindow.getAllWindows()) {
      w.setFocusable(false);
      w.blur();
      w.setOpacity(0);
      w.setIgnoreMouseEvents(true);
      w.webContents.setAudioMuted(true);
    }
  });
  return { app, page };
}

async function setWindowState(app, page, { width, height, zoom = 1, theme = "dark" }) {
  await app.evaluate(({ BrowserWindow }, opts) => {
    for (const w of BrowserWindow.getAllWindows()) {
      w.setContentSize(opts.width, opts.height);
      w.webContents.setZoomFactor(opts.zoom);
    }
  }, { width, height, zoom });
  await page.emulateMedia({ colorScheme: theme });
  await page.evaluate((value) => {
    try { localStorage.setItem("dashboard.theme", value); } catch {}
    document.documentElement.dataset.theme = value;
  }, theme);
  await page.waitForTimeout(80);
}

async function navigateScreen(page, screen) {
  if (screen === "stage" || screen === "stage-timeline" || screen === "stage-history") {
    await page.keyboard.press("F1");
    await page.waitForSelector(".panes.screening:not(.dash-offstage)", { timeout: 10_000 });
    const wantTimeline = screen === "stage-timeline";
    const wantHistory = screen === "stage-history";
    const tl = page.locator(".top-right .timeline-toggle");
    if (await tl.count()) {
      const pressed = await tl.getAttribute("aria-pressed");
      if ((wantTimeline && pressed !== "true") || (!wantTimeline && screen === "stage" && pressed === "true")) {
        await tl.click();
        await page.waitForTimeout(300);
      }
    }
    const hist = page.locator(".top-right .history-toggle");
    if (await hist.count()) {
      const pressed = await hist.getAttribute("aria-pressed");
      if ((wantHistory && pressed !== "true") || (!wantHistory && screen === "stage" && pressed === "true")) {
        await hist.click();
        await page.waitForTimeout(300);
      }
    }
    return;
  }
  if (screen === "brief") {
    await page.click("#project-name");
    await page.waitForSelector(".project-switcher-menu", { timeout: 10_000 });
    await page.locator('.project-switcher-menu [role="menuitem"]', { hasText: /Brief/i }).first().click();
    await page.waitForSelector(".screen-wrap.is-brief", { timeout: 10_000 });
    await page.waitForTimeout(350);
    return;
  }
  if (screen === "projects") {
    await page.click(".topline .brand");
    await page.waitForSelector(".screen-wrap.is-projects", { timeout: 10_000 });
    return;
  }
  if (screen === "settings") {
    await page.click('.topline button[aria-label="Settings"]');
    await page.waitForSelector(".screen-wrap.is-settings", { timeout: 10_000 });
    return;
  }
  if (screen === "crew") {
    await page.keyboard.press("F2");
    await page.waitForSelector(".screen-wrap.is-crew", { timeout: 10_000 });
    return;
  }
  if (screen === "inspire") {
    await page.keyboard.press("F3");
    await page.waitForSelector(".screen-wrap.is-inspire", { timeout: 10_000 });
    return;
  }
  if (screen === "library") {
    await page.keyboard.press("F4");
    await page.waitForSelector(".screen-wrap.is-library", { timeout: 10_000 });
    await page.waitForFunction(() => {
      const imgs = [...document.querySelectorAll(".lib-grid .lib-img")];
      return imgs.length > 0 && imgs.every((img) => img.complete && img.naturalWidth > 0);
    }, { timeout: 10_000 }).catch(() => {});
    await page.waitForTimeout(550);
    return;
  }
  if (screen === "share") {
    await page.keyboard.press("F1");
    await page.waitForSelector("#share-button", { timeout: 10_000 });
    const open = await page.locator("#share-box").count();
    if (!open) await page.click("#share-button");
    await page.waitForSelector("#share-box", { timeout: 10_000 });
    return;
  }
  if (screen === "try-pick") {
    await page.keyboard.press("F1");
    await page.waitForSelector(".panes.screening:not(.dash-offstage)", { timeout: 10_000 });
    const tryBtn = page.locator("button:has-text('Pick'), button:has-text('Compare')").first();
    if (await tryBtn.count()) {
      await tryBtn.click();
      await page.waitForTimeout(150);
    }
  }
}

/** Records presented frames via Electron webContents.beginFrameSubscription(false, cb) and tiles them into a PNG contact sheet. */
async function captureMotionStrip(app, action, outPath, { maxFrames = 36, settleMs = 700 } = {}) {
  await app.evaluate(({ BrowserWindow }, limit) => {
    const w = BrowserWindow.getAllWindows()[0];
    globalThis.__qaStrip = { raw: [], t0: Date.now() };
    w.webContents.beginFrameSubscription(false, (image) => {
      if (!globalThis.__qaStrip || globalThis.__qaStrip.raw.length >= limit) {
        try { w.webContents.endFrameSubscription(); } catch {}
        return;
      }
      if (!image.isEmpty()) globalThis.__qaStrip.raw.push({ dt: Date.now() - globalThis.__qaStrip.t0, png: image.toPNG().toString("base64") });
    });
  }, maxFrames);

  let frames = [];
  try {
    await action();
    await new Promise((resolve) => setTimeout(resolve, settleMs));
  } finally {
    frames = await app.evaluate(({ BrowserWindow }) => {
      const w = BrowserWindow.getAllWindows()[0];
      try { w.webContents.endFrameSubscription(); } catch {}
      const out = globalThis.__qaStrip?.raw ?? [];
      globalThis.__qaStrip = null;
      return out;
    });
  }

  if (!frames.length) return { file: outPath, frames: 0 };

  // Tile up to 12 evenly spaced frames into a 4-column PNG contact sheet.
  const pickCount = Math.min(12, frames.length);
  const picked = [];
  for (let i = 0; i < pickCount; i += 1) {
    const idx = pickCount === 1 ? 0 : Math.round((i * (frames.length - 1)) / (pickCount - 1));
    picked.push(frames[idx]);
  }
  const tileW = 480;
  const tileH = 300;
  const gap = 8;
  const cols = Math.min(4, picked.length);
  const rows = Math.ceil(picked.length / cols);
  const canvas = createCanvas(cols * tileW + (cols + 1) * gap, rows * tileH + (rows + 1) * gap);
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = "#161618";
  ctx.fillRect(0, 0, canvas.width, canvas.height);

  for (let i = 0; i < picked.length; i += 1) {
    const img = await loadImage(Buffer.from(picked[i].png, "base64"));
    const x = gap + (i % cols) * (tileW + gap);
    const y = gap + Math.floor(i / cols) * (tileH + gap);
    ctx.drawImage(img, x, y, tileW, tileH);
    ctx.fillStyle = "rgba(0, 0, 0, 0.72)";
    ctx.fillRect(x, y + tileH - 22, 110, 22);
    ctx.fillStyle = "#f4f2ec";
    ctx.font = "13px sans-serif";
    ctx.fillText(`#${i + 1} +${picked[i].dt}ms`, x + 6, y + tileH - 6);
  }
  await writeFile(outPath, await canvas.encode("png"));
  return { file: outPath, frames: frames.length, tiled: picked.length };
}

async function diffAgainstBaseline(name, pngPath, baselineDir, diffDir) {
  if (!baselineDir) return null;
  const basePath = path.join(baselineDir, name);
  if (!existsSync(basePath)) return { status: "new" };
  const [expected, actual] = await Promise.all([decodePng(await readFile(basePath)), decodePng(await readFile(pngPath))]);
  if (expected.width !== actual.width || expected.height !== actual.height) {
    return { status: "size-mismatch", expected: `${expected.width}x${expected.height}`, actual: `${actual.width}x${actual.height}` };
  }
  const { mismatched, diff } = comparePixels(expected, actual);
  const ratio = mismatched / (expected.width * expected.height);
  const ok = ratio <= MAX_MISMATCH_RATIO;
  let diffFile = null;
  if (!ok) {
    await mkdir(diffDir, { recursive: true });
    diffFile = path.join(diffDir, name);
    await writeFile(diffFile, await encodePng(expected.width, expected.height, diff));
  }
  return { status: ok ? "match" : "diff", mismatched, ratio: Math.round(ratio * 100000) / 100000, diffFile };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const started = Date.now();
  if (opts.build) {
    execFileSync(process.execPath, [path.join(root, "scripts", "build-if-changed.mjs")], { cwd: root, stdio: "inherit" });
  }

  const outDir = opts.out ?? path.join(QA_BASE, timestampId());
  const diffDir = path.join(outDir, "diffs");
  await mkdir(outDir, { recursive: true });

  const dataDir = await mkdtemp(path.join(tmpdir(), "kino-qa-visual-data-"));
  const profile1x = await mkdtemp(path.join(tmpdir(), "kino-qa-visual-p1-"));
  const profile2x = await mkdtemp(path.join(tmpdir(), "kino-qa-visual-p2-"));

  const report = {
    startedAt: new Date().toISOString(),
    outDir,
    quick: opts.quick,
    baseline: opts.baseline,
    captures: [],
    motionStrips: [],
    summary: { total: 0, auditPassed: 0, auditFailed: 0, pixelDiffs: 0 },
  };

  let app1;
  let app2;
  try {
    // Pass 1: 1x full screen/width/theme/zoom + hover/tooltip/focus matrix.
    const launched = await launchHiddenApp({ dataDir, profileDir: profile1x, dpr: 1 });
    app1 = launched.app;
    const page = launched.page;
    await page.addInitScript(() => {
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
    });
    await page.waitForSelector(".dash", { timeout: 30_000 });
    const runtime = await waitForRuntime(profile1x);

    const recordShot = async (name) => {
      const file = `${name}.png`;
      const pngPath = path.join(outDir, file);
      const audit = await page.evaluate(auditPageGeometry, { checkContrast: true });
      await page.screenshot({ path: pngPath });
      const diff = await diffAgainstBaseline(file, pngPath, opts.baseline, diffDir);
      report.captures.push({ name, file, audit, ...(diff ? { diff } : {}) });
      report.summary.total += 1;
      if (audit.ok) report.summary.auditPassed += 1;
      else report.summary.auditFailed += 1;
      if (diff && (diff.status === "diff" || diff.status === "size-mismatch")) report.summary.pixelDiffs += 1;
    };

    const themes = ["dark", "light"];

    // 0-project cold start captures BEFORE seeding any projects:
    //   - first-open-0-projects
    //   - first-open-staged-media (attached media chip + hovered starter preview)
    //   - first-open-no-agent & first-open-signed-out (actionable readiness strip)
    await page.waitForSelector(".first-open-canvas .projection-gate", { timeout: 15_000 });
    await page.waitForSelector(".prompt-box .pb-app, .prompt-box .pb-ready", { timeout: 6_000 }).catch(() => {});
    for (const theme of themes) {
      for (const [w, h] of FIRST_OPEN_WIDTHS) {
        await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
        await page.waitForTimeout(100);
        await recordShot(`first-open-0-projects-${w}x${h}-${theme}`);
      }
    }

    // Attach a real synthetic 64x36 PNG to PromptBox and hover the first starter to preview its gate motif.
    const thumbCanvas = createCanvas(64, 36);
    const thumbCtx = thumbCanvas.getContext("2d");
    thumbCtx.fillStyle = "#18212f";
    thumbCtx.fillRect(0, 0, 64, 36);
    thumbCtx.fillStyle = "#f7d417";
    thumbCtx.fillRect(8, 12, 34, 6);
    thumbCtx.fillStyle = "#f4f2ec";
    thumbCtx.fillRect(8, 22, 22, 4);
    const stagedPngBase64 = (await thumbCanvas.encode("png")).toString("base64");
    await page.evaluate((b64) => {
      const bin = atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i);
      const file = new File([bytes], "storyboard-cut.png", { type: "image/png" });
      const input = document.querySelector('.prompt-box input[type="file"]');
      const dt = new DataTransfer();
      dt.items.add(file);
      input.files = dt.files;
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }, stagedPngBase64);
    await page.waitForSelector(".prompt-box .pb-media-chip:not(.is-uploading):not(.is-error)", { timeout: 10_000 });
    for (const theme of themes) {
      for (const [w, h] of FIRST_OPEN_WIDTHS) {
        await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
        const starter = page.locator(".prompt-box .pb-starter").first();
        if (await starter.count()) await starter.hover();
        await page.waitForTimeout(120);
        await recordShot(`first-open-staged-media-${w}x${h}-${theme}`);
      }
    }
    await page.mouse.move(4, 4);
    const removeMediaBtn = page.locator(".prompt-box .pb-media-remove").first();
    if (await removeMediaBtn.count()) await removeMediaBtn.click();

    // Readiness states: no installed agent & all installed agents signed out.
    let mockAgentsReply = null;
    await page.route("**/api/dashboard/agents*", async (route) => {
      if (!mockAgentsReply) { await route.continue(); return; }
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(mockAgentsReply),
      });
    });
    try {
      mockAgentsReply = { agents: [], tools: { ffmpeg: { ok: true } } };
      await page.reload();
      await page.waitForSelector(".prompt-box .pb-ready", { timeout: 10_000 });
      for (const theme of themes) {
        for (const [w, h] of FIRST_OPEN_WIDTHS) {
          await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
          await page.waitForTimeout(100);
          await recordShot(`first-open-no-agent-${w}x${h}-${theme}`);
        }
      }

      mockAgentsReply = {
        agents: [{ kind: "claude-code", label: "Claude Code", state: "signed-out", signIn: "claude login" }],
        tools: { ffmpeg: { ok: true } },
      };
      const recheckBtn = page.locator(".prompt-box .pb-action", { hasText: /Recheck/i }).first();
      if (await recheckBtn.count()) await recheckBtn.click();
      await page.waitForSelector(".prompt-box .pb-signin", { timeout: 10_000 });
      for (const theme of themes) {
        for (const [w, h] of FIRST_OPEN_WIDTHS) {
          await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
          await page.waitForTimeout(100);
          await recordShot(`first-open-signed-out-${w}x${h}-${theme}`);
        }
      }
    } finally {
      mockAgentsReply = null;
      await page.unroute("**/api/dashboard/agents*");
    }

    const seeded = await seedProjects(runtime);
    const widths = opts.quick ? [[960, 700], [1440, 900]] : WIDTHS;
    const zooms = opts.quick ? [1.25] : [1.25, 1.5];
    const screens = opts.quick
      ? ["stage-timeline", "brief", "settings", "projects"]
      : ["stage", "stage-timeline", "stage-history", "try-pick", "brief", "projects", "settings", "crew", "inspire", "library", "share"];

    for (const project of ["rich", "empty-1s"]) {
      const targetName = project === "rich" ? "QA Visual Reel" : "Empty 1s";
      await fetch(`${runtime.origin}/api/agent/project`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Kino-Owner": runtime.ownerToken,
          "x-kino-session": "qa-visual-agent-1",
        },
        body: JSON.stringify({ client: "claude-code", action: "open", id: project }),
      });
      await page.reload();
      await page.waitForSelector(".dash", { timeout: 30_000 });
      await page.waitForFunction(
        (name) => document.querySelector("#project-name")?.innerText.includes(name),
        targetName,
        { timeout: 10_000 },
      ).catch(() => {});

      for (const theme of themes) {
        for (const [w, h] of widths) {
          await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
          await navigateScreen(page, "stage-timeline");
          await recordShot(`${project}-stage-${w}x${h}-${theme}`);
        }
        await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });
        for (const screen of screens) {
          if (project === "empty-1s" && (screen === "try-pick" || screen === "share")) continue;
          await navigateScreen(page, screen);
          await recordShot(`${project}-${screen}-1440x900-${theme}`);
          if (screen === "share") {
            const closeBtn = page.locator("#share-box button[aria-label='Close'], #share-button").first();
            if (await closeBtn.count()) await closeBtn.click().catch(() => {});
          }
        }
        if (project === "rich") {
          for (const zoom of zooms) {
            await setWindowState(app1, page, { width: 1440, height: 900, zoom, theme });
            await navigateScreen(page, "stage-timeline");
            await recordShot(`${project}-stage-zoom${Math.round(zoom * 100)}-${theme}`);
            await navigateScreen(page, "settings");
            await recordShot(`${project}-settings-zoom${Math.round(zoom * 100)}-${theme}`);
          }
          await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });

          // Hover, tooltip-clamping and focus-visible captures in both themes.
          await navigateScreen(page, "stage-timeline");
          const hoverBtn = page.locator(".top-right .timeline-toggle").first();
          if (await hoverBtn.count()) {
            await hoverBtn.hover();
            await page.waitForTimeout(80);
            await recordShot(`state-hover-${theme}`);
          }
          const track = page.locator(".p-timeline .row-button + .track").first();
          if (await track.count()) {
            const box = await track.boundingBox();
            if (box) {
              await page.mouse.move(box.x + box.width - 12, box.y + box.height / 2);
              await page.waitForTimeout(120);
              await recordShot(`state-tooltip-edge-${theme}`);
            }
          }
          await page.mouse.move(4, 4);
          await page.keyboard.press("Tab");
          await page.keyboard.press("Tab");
          await page.waitForTimeout(80);
          await recordShot(`state-focus-visible-${theme}`);

          // Chat panel + Studio Picker popover capture.
          await navigateScreen(page, "stage-history");
          const plusBtn = page.locator(".chat-plus-btn").first();
          if (await plusBtn.count()) {
            await plusBtn.click();
            await page.waitForSelector(".studio-popover", { timeout: 5_000 }).catch(() => {});
            await page.waitForTimeout(100);
            await recordShot(`state-chat-studio-picker-${theme}`);
            await page.keyboard.press("Escape");
            await page.waitForTimeout(80);
          }

          // Project Switcher dropdown capture.
          await page.click("#project-name");
          await page.waitForSelector(".project-switcher-menu", { timeout: 5_000 }).catch(() => {});
          await page.waitForTimeout(100);
          await recordShot(`state-project-switcher-${theme}`);
          await page.keyboard.press("Escape");
          await page.waitForTimeout(80);

          // Settings > Agents expanded external MCP capture (collapsed is already captured by rich-settings-1440x900).
          await navigateScreen(page, "settings");
          const extToggle = page.locator("#set-external-toggle").first();
          if (await extToggle.count()) {
            await extToggle.click();
            await page.waitForSelector("#set-external-mcp", { timeout: 5_000 }).catch(() => {});
            await page.waitForTimeout(100);
            await recordShot(`state-settings-external-mcp-${theme}`);
            await extToggle.click();
            await page.waitForTimeout(80);
          }

          // Empty PromptBox with studio starter chips via "+ New video" from Project Switcher.
          await navigateScreen(page, "stage");
          await page.click("#project-name");
          await page.waitForSelector(".project-switcher-menu", { timeout: 5_000 });
          await page.locator('.project-switcher-menu [role="menuitem"]', { hasText: /New video/i }).first().click();
          await page.waitForSelector(".prompt-box", { timeout: 5_000 });
          await page.waitForTimeout(450);
          await recordShot(`state-prompt-box-starters-${theme}`);
          await page.click("#project-name");
          await page.waitForSelector(".project-switcher-menu", { timeout: 5_000 });
          await page.locator('.project-switcher-menu [role="menuitemradio"]', { hasText: /QA Visual Reel/i }).first().click();
          await page.waitForFunction(() => document.querySelector("#project-name")?.innerText.includes("QA Visual Reel"), undefined, { timeout: 10_000 });
          await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });
        }
      }

      if (project === "rich") {
        // Answer the seeded ask round after try-pick has been captured in both themes so Voice
        // renders the live MCP line and the Active Render Bar cleanly without an open question.
        if (seeded.askId) {
          await fetch(`${runtime.origin}/api/agent/notes`, {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              "X-Kino-Owner": runtime.ownerToken,
              "x-kino-session": "qa-visual-agent-1",
            },
            body: JSON.stringify({
              client: "claude-code",
              project: "rich",
              action: "ask",
              id: seeded.askId,
              pick: "A",
              words: "Snappy 0.3s entry",
            }),
          });
          await page.waitForFunction(() => !document.querySelector(".voice.is-need"), undefined, { timeout: 5_000 }).catch(() => {});
        }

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

        for (const theme of themes) {
          // External MCP driving Stage + Chat (dark & light) at 1440x900 and 960x700.
          await fetch(`${runtime.origin}/api/agent/edit`, {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              "X-Kino-Owner": runtime.ownerToken,
              "x-kino-session": "qa-visual-agent-1",
            },
            body: JSON.stringify({
              client: "claude-code",
              project: "rich",
              ops: [{ op: "update_layer", layer: "Subhead", properties: { text: `External MCP live (${theme})` } }],
            }),
          });
          await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });
          await navigateScreen(page, "stage-history");
          await page.waitForSelector(".top-right .mcp-badge", { timeout: 5_000 }).catch(() => {});
          await page.waitForSelector("#panel-chat .chat-mcp-badge", { timeout: 5_000 }).catch(() => {});
          await page.waitForTimeout(120);
          await recordShot(`state-mcp-driving-1440x900-${theme}`);
          await setWindowState(app1, page, { width: 960, height: 700, zoom: 1, theme });
          await navigateScreen(page, "stage-history");
          await page.waitForSelector("#panel-chat", { timeout: 5_000 }).catch(() => {});
          await page.waitForTimeout(120);
          await recordShot(`state-mcp-driving-960x700-${theme}`);

          // Active Render Bar with Chat open (dark & light) at 1440x900 and 960x700.
          try {
            await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });
            await navigateScreen(page, "stage-history");
            await page.evaluate((job) => {
              window.__kinoTestPushEvent?.({ type: "render", projectId: "rich", job });
            }, renderJob);
            await page.waitForFunction(
              () => (document.querySelector(".voice.is-render .voice-line > span")?.innerText ?? "").includes("Rendering frame 4159 of 8052."),
              undefined,
              { timeout: 5_000 },
            );
            await page.waitForTimeout(120);
            await recordShot(`state-active-render-chat-1440x900-${theme}`);
            await setWindowState(app1, page, { width: 960, height: 700, zoom: 1, theme });
            await navigateScreen(page, "stage-history");
            await page.waitForSelector("#panel-chat", { timeout: 5_000 }).catch(() => {});
            await page.waitForTimeout(120);
            await recordShot(`state-active-render-chat-960x700-${theme}`);
          } finally {
            await page.evaluate((job) => {
              window.__kinoTestPushEvent?.({
                type: "render",
                projectId: "rich",
                job: { ...job, status: "canceled", finishedAt: new Date().toISOString() },
              });
            }, renderJob);
            await page.waitForFunction(() => !document.querySelector(".voice.is-render"), undefined, { timeout: 3_000 }).catch(() => {});
            await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme });
          }
        }

        // Stage + Session pane showing <AgentMark /> and a render in Encoding stage synced with topbar 100%.
        const encodingJob = {
          id: "R10",
          projectId: "rich",
          status: "running",
          stage: "encode",
          quality: "final",
          format: "mp4",
          rev: 2,
          fps: 30,
          duration: 6,
          progress: 1,
          startedAt: new Date(Date.now() - 12_000).toISOString(),
        };
        try {
          await page.evaluate((job) => {
            window.__kinoTestPushEvent?.({ type: "render", projectId: "rich", job });
          }, encodingJob);
          for (const theme of themes) {
            for (const [w, h] of FIRST_OPEN_WIDTHS) {
              await setWindowState(app1, page, { width: w, height: h, zoom: 1, theme });
              await page.keyboard.press("F1");
              await page.waitForSelector(".panes.screening:not(.dash-offstage)", { timeout: 10_000 });
              const sessionOpen = await page.locator("#panel-session").count();
              if (!sessionOpen) {
                await page.keyboard.press(":");
                await page.waitForSelector("#command-input", { timeout: 5_000 });
                await page.locator("#command-list [role='option'] .command-words", { hasText: /^session$/ }).first().click();
                await page.waitForSelector("#panel-session", { timeout: 5_000 });
              }
              await page.waitForFunction(
                () => (document.querySelector("#panel-session .render-row")?.innerText ?? "").includes("Encoding"),
                undefined,
                { timeout: 5_000 },
              );
              await page.waitForTimeout(120);
              await recordShot(`agent-mark-and-render-stage-${w}x${h}-${theme}`);
            }
          }
        } finally {
          await page.evaluate((job) => {
            window.__kinoTestPushEvent?.({
              type: "render",
              projectId: "rich",
              job: { ...job, status: "canceled", finishedAt: new Date().toISOString() },
            });
          }, encodingJob);
          await page.waitForFunction(() => !document.querySelector(".voice.is-render"), undefined, { timeout: 3_000 }).catch(() => {});
          await setWindowState(app1, page, { width: 1440, height: 900, zoom: 1, theme: "dark" });
        }
      }
    }

    await app1.close();
    app1 = null;

    // Pass 2: 2x Retina beginFrameSubscription tiled motion contact sheets.
    const launched2x = await launchHiddenApp({ dataDir, profileDir: profile2x, dpr: 2 });
    app2 = launched2x.app;
    const page2 = launched2x.page;
    await page2.waitForSelector(".dash", { timeout: 30_000 });
    await page2.emulateMedia({ colorScheme: "dark" });
    await page2.keyboard.press("F1");
    await page2.waitForSelector(".panes.screening:not(.dash-offstage)", { timeout: 30_000 });
    const currentName2 = await page2.locator("#project-name").innerText().catch(() => "");
    if (!currentName2.includes("QA Visual Reel")) {
      await page2.click("#project-name");
      await page2.waitForSelector(".project-switcher-menu", { timeout: 5_000 });
      await page2.locator('.project-switcher-menu [role="menuitemradio"]', { hasText: /QA Visual Reel/i }).first().click();
      await page2.waitForFunction(() => document.querySelector("#project-name")?.innerText.includes("QA Visual Reel"), { timeout: 10_000 });
    }
    await setWindowState(app2, page2, { width: 1440, height: 900, zoom: 1, theme: "dark" });
    await page2.waitForFunction(() => {
      const img = document.querySelector(".stage img");
      return Boolean(img && img.complete && img.naturalWidth > 0);
    }, { timeout: 15_000 });
    await page2.waitForTimeout(300);

    report.motionStrips.push({
      name: "theme-switch",
      ...await captureMotionStrip(app2, () => page2.click(".theme-switch"), path.join(outDir, "motion-theme-switch.png"), { settleMs: 700 }),
    });
    report.motionStrips.push({
      name: "history-toggle",
      ...await captureMotionStrip(app2, () => page2.click(".history-toggle"), path.join(outDir, "motion-history-toggle.png"), { settleMs: 360 }),
    });
    report.motionStrips.push({
      name: "timeline-toggle",
      ...await captureMotionStrip(app2, () => page2.click(".timeline-toggle"), path.join(outDir, "motion-timeline-toggle.png"), { settleMs: 360 }),
    });
    await page2.click('.topline button[aria-label="Settings"]');
    await page2.waitForSelector(".screen-wrap.is-settings", { timeout: 10_000 });
    report.motionStrips.push({
      name: "settings-return",
      ...await captureMotionStrip(app2, async () => {
        await page2.click('.page-foot[data-view="main"]');
        await page2.waitForSelector(".panes.screening:not(.dash-offstage)", { timeout: 10_000 });
      }, path.join(outDir, "motion-settings-return.png"), { settleMs: 300 }),
    });
  } finally {
    await app1?.close().catch(() => {});
    await app2?.close().catch(() => {});
    await rm(profile1x, { recursive: true, force: true });
    await rm(profile2x, { recursive: true, force: true });
    await rm(dataDir, { recursive: true, force: true });
  }

  report.durationMs = Date.now() - started;
  await writeFile(path.join(outDir, "report.json"), JSON.stringify(report, null, 2));
  const pruned = opts.out ? [] : await pruneOldRuns(QA_BASE, KEEP_RUNS);
  console.log(`qa:visual finished in ${(report.durationMs / 1000).toFixed(1)} s -> ${outDir}`);
  console.log(`captures: ${report.summary.total} (audit passed: ${report.summary.auditPassed}, audit failed: ${report.summary.auditFailed}, pixel diffs: ${report.summary.pixelDiffs}); motion strips: ${report.motionStrips.length}`);
  if (pruned.length) console.log(`pruned old runs: ${pruned.join(", ")}`);
}

await main();
