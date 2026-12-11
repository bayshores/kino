// Permanent Tier B real-pixel motion guard suite (runs in <= 15 s at 2x Retina scale).
// Records presented pixels via Electron webContents.beginFrameSubscription(false, cb) to catch
// Retina-only view-transition bugs, 1-frame teleports, black flashes, and reduced-motion leaks.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { decodePng } from "./golden/compare.mjs";
import { q, sleep, startDashboard } from "./dashboard-browser.support.mjs";

const AGENT_SESSION = "motion-guards-agent-1";

let ctx;
let seeded = false;

async function ensureSeeded() {
  if (seeded) return;
  seeded = true;
  await agent("project", { action: "create", id: "motion", name: "Motion Check", width: 1280, height: 720, duration: 4 });
  await agent("edit", {
    project: "motion",
    ops: [
      { op: "add_layer", type: "rectangle", name: "Card", x: 180, y: 120, width: 920, height: 480, fill: "#2a4f6e" },
      { op: "add_layer", type: "text", name: "Title", text: "Retina Motion Guard", x: 240, y: 300, width: 800, height: 100, fontSize: 64, color: "#f4f2ec" },
    ],
  });
  await ctx.browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "no-preference" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  await ctx.open(`${ctx.appUrl}?project=motion`);
  await ctx.browser.setViewport(1440, 900, { scaleFactor: 2 });
  await ctx.browser.setTheme("dark");
}

async function agent(verb, body = {}) {
  const response = await ctx.server.api(`/api/agent/${verb}`, {
    method: "POST",
    body: { client: "claude-code", ...body },
    headers: { "x-kino-session": AGENT_SESSION },
  });
  assert.equal(response.status, 200, `${verb} should answer 200`);
  return response.json();
}

/** Samples a coarse grid of pixels from decoded RGBA ImageData for fast motion analysis. */
function sampleGrid(img, step = 16) {
  const cols = Math.floor(img.width / step);
  const rows = Math.floor(img.height / step);
  const points = [];
  for (let row = 0; row < rows; row += 1) {
    const y = row * step + Math.floor(step / 2);
    for (let col = 0; col < cols; col += 1) {
      const x = col * step + Math.floor(step / 2);
      const idx = (y * img.width + x) * 4;
      points.push({ x, y, r: img.data[idx], g: img.data[idx + 1], b: img.data[idx + 2] });
    }
  }
  return points;
}

const colorDist = (a, b) => Math.abs(a.r - b.r) + Math.abs(a.g - b.g) + Math.abs(a.b - b.b);

/** Fraction of pixels in the 4 outer page corners (clear of topline buttons and bottomline) matching target theme. */
function cornerThemeMatch(img, targetTheme) {
  const scaleX = img.width / 1440;
  const scaleY = img.height / 900;
  const gx = Math.max(8, Math.floor(14 * scaleX));
  const topY = Math.floor(64 * scaleY);
  const botY = Math.floor(840 * scaleY);
  const bandH = Math.max(16, Math.floor(40 * scaleY));
  const boxes = [
    [2, topY, gx, topY + bandH],
    [img.width - gx, topY, img.width - 2, topY + bandH],
    [2, botY - bandH, gx, botY],
    [img.width - gx, botY - bandH, img.width - 2, botY],
  ];
  let total = 0;
  let matched = 0;
  for (const [x0, y0, x1, y1] of boxes) {
    for (let y = y0; y < y1; y += 2) {
      for (let x = x0; x < x1; x += 2) {
        const idx = (y * img.width + x) * 4;
        const avg = (img.data[idx] + img.data[idx + 1] + img.data[idx + 2]) / 3;
        total += 1;
        if (targetTheme === "light" ? avg >= 195 : avg <= 55) matched += 1;
      }
    }
  }
  return total ? matched / total : 0;
}

/** True when a frame is essentially solid black (> 95% near-black pixels). */
function isSolidBlack(img) {
  const pts = sampleGrid(img, 24);
  if (!pts.length) return false;
  const dark = pts.filter((p) => p.r < 12 && p.g < 12 && p.b < 12).length;
  return dark / pts.length > 0.95;
}

/** Maps a CSS rect into physical image pixel bounds. */
function rectToPixels(img, rect, logicalW = 1440, logicalH = 900) {
  const sx = img.width / logicalW;
  const sy = img.height / logicalH;
  return {
    x0: Math.max(0, Math.floor(rect.left * sx)),
    y0: Math.max(0, Math.floor(rect.top * sy)),
    x1: Math.min(img.width, Math.ceil((rect.left + rect.width) * sx)),
    y1: Math.min(img.height, Math.ceil((rect.top + rect.height) * sy)),
  };
}

/**
 * Shift-invariant non-background pixel diff inside a CSS rect across vertical shifts dy in [-maxShift..+maxShift].
 * A rigid vertically bobbing 2D image aligns at some dy -> ~0% diff; genuine 3D rotation / sprocket motion stays >= 3%.
 */
function shiftInvariantRectDiff(imgA, imgB, rect, { step = 4, maxShift = 12, channelThreshold = 12 } = {}) {
  if (imgA.width !== imgB.width || imgA.height !== imgB.height) return { minRatio: 0, nonBgCount: 0 };
  const { x0, y0, x1, y1 } = rectToPixels(imgA, rect);
  if (x1 - x0 <= step * 2 || y1 - y0 <= maxShift * 2 + step * 2) return { minRatio: 0, nonBgCount: 0 };

  // Estimate background color from the 4 corners of the rect.
  const corners = [
    [x0 + 2, y0 + 2],
    [x1 - 3, y0 + 2],
    [x0 + 2, y1 - 3],
    [x1 - 3, y1 - 3],
  ];
  let bgR = 0; let bgG = 0; let bgB = 0;
  for (const [cx, cy] of corners) {
    const idx = (cy * imgA.width + cx) * 4;
    bgR += imgA.data[idx];
    bgG += imgA.data[idx + 1];
    bgB += imgA.data[idx + 2];
  }
  bgR /= corners.length;
  bgG /= corners.length;
  bgB /= corners.length;

  let minRatio = Infinity;
  let bestNonBg = 0;
  for (let dy = -maxShift; dy <= maxShift; dy += 1) {
    let nonBg = 0;
    let changed = 0;
    for (let y = y0 + maxShift; y < y1 - maxShift; y += step) {
      const yB = y + dy;
      for (let x = x0; x < x1; x += step) {
        const idxA = (y * imgA.width + x) * 4;
        const idxB = (yB * imgB.width + x) * 4;
        const rA = imgA.data[idxA]; const gA = imgA.data[idxA + 1]; const bA = imgA.data[idxA + 2];
        const rB = imgB.data[idxB]; const gB = imgB.data[idxB + 1]; const bB = imgB.data[idxB + 2];
        const bgDistA = Math.abs(rA - bgR) + Math.abs(gA - bgG) + Math.abs(bA - bgB);
        const bgDistB = Math.abs(rB - bgR) + Math.abs(gB - bgG) + Math.abs(bB - bgB);
        if (bgDistA <= 24 && bgDistB <= 24) continue;
        nonBg += 1;
        const meanDelta = (Math.abs(rA - rB) + Math.abs(gA - gB) + Math.abs(bA - bB)) / 3;
        if (meanDelta > channelThreshold) changed += 1;
      }
    }
    const ratio = nonBg ? changed / nonBg : 0;
    if (ratio < minRatio) {
      minRatio = ratio;
      bestNonBg = nonBg;
    }
  }
  return { minRatio: Number.isFinite(minRatio) ? minRatio : 0, nonBgCount: bestNonBg };
}

/** Raw pixel change fraction inside a CSS rect (no shift allowance). */
function rawRectDiff(imgA, imgB, rect, { step = 4, channelThreshold = 12 } = {}) {
  if (imgA.width !== imgB.width || imgA.height !== imgB.height) return 1;
  const { x0, y0, x1, y1 } = rectToPixels(imgA, rect);
  let total = 0;
  let changed = 0;
  for (let y = y0; y < y1; y += step) {
    for (let x = x0; x < x1; x += step) {
      const idx = (y * imgA.width + x) * 4;
      const meanDelta = (
        Math.abs(imgA.data[idx] - imgB.data[idx])
        + Math.abs(imgA.data[idx + 1] - imgB.data[idx + 1])
        + Math.abs(imgA.data[idx + 2] - imgB.data[idx + 2])
      ) / 3;
      total += 1;
      if (meanDelta > channelThreshold) changed += 1;
    }
  }
  return total ? changed / total : 0;
}

before(async () => {
  // Start cleanly at 0 projects to guard First-Open 3D motion first; stage tests lazily call ensureSeeded().
  ctx = await startDashboard({ prefix: "kino-motion-guards-", scaleFactor: 2, rateCheckMs: 0 });
  await ctx.browser.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await ctx.open(ctx.appUrl);
  await ctx.browser.setViewport(1440, 900, { scaleFactor: 2 });
  await ctx.browser.setTheme("dark");
});

after(async () => {
  await ctx?.stop();
});

test("2x Retina First-Open 3D chrome loop renders live pixel motion and freezes under hidden/reduced-motion", async (t) => {
  const { browser } = ctx;
  await browser.setViewport(1440, 900, { scaleFactor: 2 });
  await browser.setTheme("dark");
  await browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "no-preference" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  await browser.waitFor(`!!document.querySelector(".chrome-loop-stage .chrome-loop-3d")`,
    { timeout: 8000, what: "First-Open .chrome-loop-3d container" });

  const hasWebgl = await browser.evaluate(`(() => {
    try {
      const probe = document.createElement("canvas");
      const gl = probe.getContext("webgl2") || probe.getContext("webgl");
      if (!gl) return false;
      gl.getExtension("WEBGL_lose_context")?.loseContext();
      return true;
    } catch {
      return false;
    }
  })()`);

  if (hasWebgl) {
    // Wait for Three.js lazy load, studio PMREM build, and first live WebGL draw before recording.
    await browser.waitFor(`document.querySelector(".chrome-loop-stage .chrome-loop-3d")?.getAttribute("data-chrome-state") === "live"`,
      { timeout: 10000, what: "First-Open .chrome-loop-3d live WebGL render" });
  } else {
    await browser.waitFor(`(() => {
      const root = document.querySelector(".chrome-loop-stage .chrome-loop-3d");
      const img = root?.querySelector("img.chrome-loop-3d-fallback");
      return root?.getAttribute("data-chrome-state") === "fallback" && Boolean(img?.complete && img.naturalWidth >= 100);
    })()`, { timeout: 6000, what: "First-Open .chrome-loop-3d static fallback image" });
    t.diagnostic("webgl is not available in this window; verified static fallback and 0-RAF guards");
  }
  // Let initial mount animation settle so .pb-field is completely steady during capture.
  await sleep(250);

  const rects = await browser.evaluate(`(() => {
    const stage = document.querySelector(".chrome-loop-stage")?.getBoundingClientRect();
    const field = document.querySelector(".pb-field")?.getBoundingClientRect();
    if (!stage || !field) return null;
    return {
      stage: { left: stage.left, top: stage.top, width: stage.width, height: stage.height },
      field: { left: field.left, top: field.top, width: field.width, height: field.height },
    };
  })()`);
  assert.ok(rects && rects.stage.width >= 160 && rects.field.width >= 600, `expected sized First-Open rects: ${JSON.stringify(rects)}`);

  if (hasWebgl) {
    // 1. Live 2x Retina motion over 750 ms: shift-invariant internal pixel diff >= 3%, composer stable < 0.5%.
    const frames = await browser.recordFrames(null, { maxFrames: 60, maxMs: 900, settleMs: 750 });
    assert.ok(frames.length >= 6, `expected >= 6 presented 2x frames over 750 ms on First-Open, got ${frames.length}`);
    assert.ok(frames[0].width >= 1440 * 1.5, `expected 2x Retina frame width >= 2160, got ${frames[0].width}`);

    const startImg = await decodePng(Buffer.from(frames[0].pngBase64, "base64"));
    const midImg = await decodePng(Buffer.from(frames[Math.floor(frames.length / 2)].pngBase64, "base64"));
    const endImg = await decodePng(Buffer.from(frames.at(-1).pngBase64, "base64"));

    const diffStartEnd = shiftInvariantRectDiff(startImg, endImg, rects.stage, { step: 4, maxShift: 12 });
    const diffStartMid = shiftInvariantRectDiff(startImg, midImg, rects.stage, { step: 4, maxShift: 12 });
    const diffMidEnd = shiftInvariantRectDiff(midImg, endImg, rects.stage, { step: 4, maxShift: 12 });
    const bestShiftInvariant = Math.max(diffStartEnd.minRatio, diffStartMid.minRatio, diffMidEnd.minRatio);
    assert.ok(diffStartEnd.nonBgCount > 100, `expected rendered non-background 3D chrome loop pixels, got ${diffStartEnd.nonBgCount}`);
    assert.ok(bestShiftInvariant >= 0.03,
      `First-Open 3D chrome loop shift-invariant pixel diff too low (${(bestShiftInvariant * 100).toFixed(2)}%, need >= 3%; start->end=${(diffStartEnd.minRatio * 100).toFixed(2)}%, start->mid=${(diffStartMid.minRatio * 100).toFixed(2)}%, mid->end=${(diffMidEnd.minRatio * 100).toFixed(2)}%)`);

    const fieldDiff = rawRectDiff(startImg, endImg, rects.field, { step: 4 });
    assert.ok(fieldDiff < 0.005, `First-Open .pb-field flickered during idle 3D loop (${(fieldDiff * 100).toFixed(2)}% changed, need < 0.5%)`);
  } else {
    const shot = await browser.send("capture", {}, 5000);
    assert.ok(!shot.empty && shot.data, "expected non-empty First-Open fallback capture");
    const shotImg = await decodePng(Buffer.from(shot.data, "base64"));
    const fallbackStats = shiftInvariantRectDiff(shotImg, shotImg, rects.stage, { step: 4, maxShift: 0 });
    assert.ok(fallbackStats.nonBgCount > 100, `expected visible fallback chrome loop pixels, got ${fallbackStats.nonBgCount}`);
  }

  // 2. Reduced motion: centerpiece pixel diff <= 0.1% over 400 ms and 0 RAF calls.
  await browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "reduce" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  try {
    await browser.waitFor(`matchMedia("(prefers-reduced-motion: reduce)").matches`, { timeout: 2000, what: "reduced motion enabled" });
    await sleep(120);
    const rmBefore = await browser.send("capture", {}, 5000);
    const rmRaf = await browser.evaluate(`(async () => {
      let rafCalls = 0;
      const origRaf = window.requestAnimationFrame;
      window.requestAnimationFrame = function patchedRaf(cb) { rafCalls += 1; return origRaf.call(window, cb); };
      try {
        await new Promise((resolve) => setTimeout(resolve, 400));
      } finally {
        window.requestAnimationFrame = origRaf;
      }
      return rafCalls;
    })()`);
    const rmAfter = await browser.send("capture", {}, 5000);
    const rmBeforeImg = await decodePng(Buffer.from(rmBefore.data, "base64"));
    const rmAfterImg = await decodePng(Buffer.from(rmAfter.data, "base64"));
    const rmDiff = rawRectDiff(rmBeforeImg, rmAfterImg, rects.stage, { step: 4 });
    assert.ok(rmDiff <= 0.001, `centerpiece moved under prefers-reduced-motion: reduce (${(rmDiff * 100).toFixed(3)}% changed, need <= 0.1%)`);
    assert.equal(rmRaf, 0, `First-Open scheduled ${rmRaf} requestAnimationFrame calls under prefers-reduced-motion: reduce`);
  } finally {
    await browser.send("Emulation.setEmulatedMedia", {
      features: [
        { name: "prefers-reduced-motion", value: "no-preference" },
        { name: "prefers-color-scheme", value: "dark" },
      ],
    });
  }
  await browser.waitFor(`!matchMedia("(prefers-reduced-motion: reduce)").matches`, { timeout: 2000, what: "normal motion restored" });

  // 3. Hidden window: spoof document.hidden = true + visibilitychange, count RAF over 400 ms -> assert 0.
  const hiddenRaf = await browser.evaluate(`(async () => {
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
    return rafCalls;
  })()`);
  assert.equal(hiddenRaf, 0, `First-Open 3D chrome loop scheduled ${hiddenRaf} requestAnimationFrame calls while document.hidden=true`);
});

test("2x Retina theme switch expands smoothly from button origin past 50% and completes across all 4 corners", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setTheme("dark");
  // Let transient seed-edit presence markers and the lingering [MCP] Stage pill settle so
  // beforeShot measures only the theme-switch circle rather than a fading seed overlay.
  await browser.waitFor(`!document.querySelector(".stage-work-pill, .presence-mark")`, { timeout: 6500, what: "seed edit stage overlays to settle" }).catch(() => {});
  const btnBox = await browser.box(q(".theme-switch"), "theme switch button");

  for (const target of ["light", "dark"]) {
    // Capture a baseline frame before clicking so we always have start + transition + end.
    const beforeShot = await browser.send("capture", {}, 5000);
    assert.ok(!beforeShot.empty && beforeShot.data, `baseline capture before -> ${target} should not be empty`);

    const frames = await browser.recordFrames(
      async () => {
        await browser.click(q(".theme-switch"), `theme switch to ${target}`);
        await browser.waitFor(`document.documentElement.dataset.theme === ${JSON.stringify(target)}`, { timeout: 3000, what: `theme dataset ${target}` });
      },
      { maxFrames: 80, maxMs: 2600, settleMs: 1100 },
    );

    const afterTheme = await browser.evaluate(`document.documentElement.dataset.theme`);
    assert.equal(afterTheme, target, `clicking .theme-switch should land on ${target}, got ${afterTheme}`);

    const afterShot = await browser.send("capture", {}, 5000);
    assert.ok(!afterShot.empty && afterShot.data, `settled capture after -> ${target} should not be empty`);

    assert.ok(frames.length >= 3, `expected >= 3 presented frames during theme switch to ${target}, got ${frames.length}`);

    const firstImg = await decodePng(Buffer.from(beforeShot.data, "base64"));
    const lastImg = await decodePng(Buffer.from(afterShot.data, "base64"));
    // Verify Retina 2x pixel density on recorded frames.
    assert.ok(frames[0].width >= 1440 * 1.5, `expected 2x Retina frame width >= 2160, got ${frames[0].width}`);

    const scaleX = lastImg.width / 1440;
    const scaleY = lastImg.height / 900;
    const originX = btnBox.x * scaleX;
    const originY = btnBox.y * scaleY;

    const firstGrid = sampleGrid(firstImg, 24);
    const lastGrid = sampleGrid(lastImg, 24);
    const flipping = [];
    for (let i = 0; i < firstGrid.length; i += 1) {
      if (colorDist(firstGrid[i], lastGrid[i]) > 120) flipping.push(i);
    }
    assert.ok(flipping.length > 50, `expected > 50 theme-flipping grid points for -> ${target}, got ${flipping.length}`);

    // Analyze recorded frames (sample up to 40 evenly spaced frames so slow xvfb runs never skip partial frames).
    const stride = Math.max(1, Math.floor(frames.length / 40));
    const sampled = frames.filter((_, idx) => idx % stride === 0 || idx === frames.length - 1);
    const stats = [];
    for (const frame of sampled) {
      const img = await decodePng(Buffer.from(frame.pngBase64, "base64"));
      if (img.width !== lastImg.width || img.height !== lastImg.height) continue;
      const grid = sampleGrid(img, 24);
      let switched = 0;
      let distSwitched = 0;
      let distUnswitched = 0;
      let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
      for (const idx of flipping) {
        const dLast = colorDist(grid[idx], lastGrid[idx]);
        const dFirst = colorDist(grid[idx], firstGrid[idx]);
        const pt = grid[idx];
        const distOrigin = Math.hypot(pt.x - originX, pt.y - originY);
        if (dLast < dFirst * 0.5) {
          switched += 1;
          distSwitched += distOrigin;
          if (pt.x < minX) minX = pt.x;
          if (pt.x > maxX) maxX = pt.x;
          if (pt.y < minY) minY = pt.y;
          if (pt.y > maxY) maxY = pt.y;
        } else {
          distUnswitched += distOrigin;
        }
      }
      const ratio = switched / flipping.length;
      const unswitched = flipping.length - switched;
      stats.push({
        ratio,
        avgSwitchedDist: switched ? distSwitched / switched : 0,
        avgUnswitchedDist: unswitched ? distUnswitched / unswitched : 0,
        spanW: switched ? (maxX - minX) / img.width : 0,
        spanH: switched ? (maxY - minY) / img.height : 0,
      });
    }

    // (a) Early partial frame switches pixels closer to the .theme-switch button origin first.
    const early = stats.find((s) => s.ratio >= 0.05 && s.ratio <= 0.92);
    assert.ok(early, `expected an early partial transition frame for -> ${target}; ratios=${stats.map((s) => s.ratio.toFixed(2)).join(",")}`);
    assert.ok(early.avgSwitchedDist < early.avgUnswitchedDist,
      `early transition pixels for -> ${target} (r=${early.ratio.toFixed(2)}, n=${flipping.length}) should be closer to button origin (${Math.round(early.avgSwitchedDist)} < ${Math.round(early.avgUnswitchedDist)})`);

    // (b) Mid-transition frame expands past 50% width and height (catches 2x half-size circle bug).
    const mid = stats.find((s) => s.ratio >= 0.35 && s.ratio < 0.98 && s.spanW > 0.5 && s.spanH > 0.5);
    assert.ok(mid, `expected mid-transition frame expanding past 50% width & height for -> ${target}; stats=${JSON.stringify(stats.map((s) => ({ r: +s.ratio.toFixed(2), w: +s.spanW.toFixed(2), h: +s.spanH.toFixed(2) })))}`);

    // (c) Final frame reaches >= 98% target theme pixels across all 4 corners.
    const cornerRatio = cornerThemeMatch(lastImg, target);
    assert.ok(cornerRatio >= 0.98, `final frame corner match for -> ${target} was ${(cornerRatio * 100).toFixed(1)}% (need >= 98%)`);
  }
});

test("History toggle at 1440px produces smooth FLIP motion (not a 1-frame teleport)", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900, { scaleFactor: 2 });
  await browser.setTheme("light");

  // Ensure History starts open on 1440px, then toggle it closed and measure FLIP Web Animation + intermediate frames.
  const isOpen = await browser.evaluate(`document.querySelector(".history-toggle")?.getAttribute("aria-pressed") === "true"`);
  if (!isOpen) {
    await browser.click(q(".history-toggle"), "open history");
    await sleep(300);
  }

  // Instrument .screening .stage animate() and also capture presented frames while toggling History.
  await browser.evaluate(`(() => {
    window.__flipCalls = [];
    const stage = document.querySelector(".screening .stage");
    if (stage && !stage.__origAnimate) {
      stage.__origAnimate = stage.animate.bind(stage);
      stage.animate = function wrappedAnimate(keyframes, opts) {
        window.__flipCalls.push({ keyframes, opts });
        return stage.__origAnimate(keyframes, opts);
      };
    }
  })()`);

  const beforeRect = await browser.evaluate(`(() => {
    const r = document.querySelector(".screening .stage").getBoundingClientRect();
    return { left: r.left, top: r.top, width: r.width, height: r.height };
  })()`);

  const historyFrames = await browser.recordFrames(
    async () => { await browser.click(q(".history-toggle"), "toggle history at 1440px"); },
    { maxFrames: 30, maxMs: 500, settleMs: 320 },
  );

  const afterRect = await browser.evaluate(`(() => {
    const r = document.querySelector(".screening .stage").getBoundingClientRect();
    return { left: r.left, top: r.top, width: r.width, height: r.height };
  })()`);
  const flipCalls = await browser.evaluate(`window.__flipCalls || []`);

  const moved = Math.abs(afterRect.left - beforeRect.left) > 4 || Math.abs(afterRect.width - beforeRect.width) > 4;
  assert.ok(moved, `expected stage to move/resize when toggling History at 1440px (${JSON.stringify(beforeRect)} -> ${JSON.stringify(afterRect)})`);
  assert.ok(flipCalls.length > 0, `History toggle at 1440px teleported stage without a FLIP Web Animation (moved from left=${Math.round(beforeRect.left)} w=${Math.round(beforeRect.width)} to left=${Math.round(afterRect.left)} w=${Math.round(afterRect.width)}, captured ${historyFrames.length} frames)`);
});

test("Settings -> Stage return has zero solid-black flash frames", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setViewport(1440, 900, { scaleFactor: 2 });
  await browser.setTheme("light");

  // Settings -> Stage return in light theme must never produce a solid-black flash frame.
  await browser.click(q('.topline button[aria-label="Settings"]'), "open settings");
  await browser.waitFor(`!!${q(".screen-wrap.is-settings")}`, { what: "settings screen" });

  const returnFrames = await browser.recordFrames(
    async () => {
      await browser.click(q('.page-foot[data-view="main"]'), "return to stage from settings");
      await browser.waitFor(`!!${q(".panes.screening:not(.dash-offstage)")}`, { what: "stage after settings" });
    },
    { maxFrames: 30, maxMs: 700, settleMs: 250 },
  );

  let blackFrames = 0;
  for (const frame of returnFrames) {
    const img = await decodePng(Buffer.from(frame.pngBase64, "base64"));
    if (isSolidBlack(img)) blackFrames += 1;
  }
  assert.equal(blackFrames, 0, `Settings -> Stage return flashed ${blackFrames} solid-black frame(s) out of ${returnFrames.length}`);
});

test("prefers-reduced-motion completes theme switch in <= 2 frames and keeps document.getAnimations() empty", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  await browser.setTheme("dark");
  await browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "reduce" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  await browser.waitFor(`matchMedia("(prefers-reduced-motion: reduce)").matches`, { timeout: 2000, what: "reduced motion media query" });
  await sleep(60);

  const beforeShot = await browser.send("capture", {}, 5000);
  const frames = await browser.recordFrames(
    async () => { await browser.click(q(".theme-switch"), "reduced-motion theme switch"); },
    { maxFrames: 20, maxMs: 400, settleMs: 220 },
  );
  const afterShot = await browser.send("capture", {}, 5000);

  const firstImg = await decodePng(Buffer.from(beforeShot.data, "base64"));
  const lastImg = await decodePng(Buffer.from(afterShot.data, "base64"));
  const firstGrid = sampleGrid(firstImg, 32);
  const lastGrid = sampleGrid(lastImg, 32);
  const flipping = [];
  for (let i = 0; i < firstGrid.length; i += 1) {
    if (colorDist(firstGrid[i], lastGrid[i]) > 120) flipping.push(i);
  }

  // Count how many presented frames sit strictly between start and target (partial animation frames).
  let partialFrames = 0;
  for (const frame of frames) {
    const img = await decodePng(Buffer.from(frame.pngBase64, "base64"));
    if (img.width !== lastImg.width || img.height !== lastImg.height) continue;
    const grid = sampleGrid(img, 32);
    let switched = 0;
    for (const idx of flipping) {
      if (colorDist(grid[idx], lastGrid[idx]) < colorDist(grid[idx], firstGrid[idx]) * 0.5) switched += 1;
    }
    const ratio = flipping.length ? switched / flipping.length : 1;
    if (ratio > 0.05 && ratio < 0.95) partialFrames += 1;
  }
  assert.ok(partialFrames <= 2, `reduced-motion theme switch produced ${partialFrames} partial animation frames (expected <= 2)`);

  // Trigger a live agent edit so working chips / presence markers update, and check document.getAnimations() stays empty.
  await agent("edit", { project: "motion", ops: [{ op: "update_layer", layer: "Card", properties: { x: 190 } }] });
  await sleep(100);
  const animations = await browser.evaluate(`document.getAnimations().map((a) => ({ name: a.animationName || a.transitionProperty || a.id || "web", state: a.playState }))`);
  assert.deepEqual(animations, [], `expected empty document.getAnimations() under prefers-reduced-motion: reduce`);
});

test("2x Retina Chat and Stage live-working state reveal animates cleanly and honors prefers-reduced-motion", async () => {
  await ensureSeeded();
  const { browser } = ctx;
  // Restore normal motion first.
  await browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "no-preference" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  await browser.setViewport(1440, 900, { scaleFactor: 2 });
  await browser.setTheme("dark");
  await browser.waitFor(`!matchMedia("(prefers-reduced-motion: reduce)").matches`, { timeout: 2000, what: "normal motion restored" });

  // Ensure Chat panel is open on stage.
  const chatOpen = await browser.evaluate(`document.querySelector(".top-right .history-toggle")?.getAttribute("aria-pressed") === "true"`);
  if (!chatOpen) {
    await browser.click(q(".top-right .history-toggle"), "open chat panel");
    await sleep(300);
  }
  await browser.waitFor(`!!${q("#panel-chat")}`, { what: "Chat panel visible" });

  // Open + Studio picker and trigger a live studio edit (hand-drawn pen stroke) while recording 2x Retina frames.
  const normalFrames = await browser.recordFrames(
    async () => {
      await browser.click(q(".chat-plus-btn"), "open studio picker");
      await browser.waitFor(`!!${q(".studio-popover")}`, { timeout: 2000, what: "studio popover" });
      await agent("edit", {
        project: "motion",
        ops: [{ op: "add_layer", type: "path", name: "InkStroke", penSize: 6, points: [[0, 0], [120, 40]] }],
      });
    },
    { maxFrames: 24, maxMs: 650, settleMs: 320 },
  );
  assert.ok(normalFrames.length >= 2, `expected >= 2 presented 2x Retina frames during live Chat + Stage update, got ${normalFrames.length}`);
  assert.ok(normalFrames[0].width >= 1440 * 1.5, `expected 2x Retina frame width >= 2160, got ${normalFrames[0].width}`);

  let blackCount = 0;
  for (const frame of normalFrames.slice(0, 8)) {
    const img = await decodePng(Buffer.from(frame.pngBase64, "base64"));
    if (isSolidBlack(img)) blackCount += 1;
  }
  assert.equal(blackCount, 0, `Chat + Stage live reveal flashed ${blackCount} solid-black frame(s)`);

  await browser.key("Escape");
  await browser.waitFor(`!${q(".studio-popover")}`, { what: "studio popover closed" });

  // Verify reduced motion suppresses running animations on Studio picker + live edit.
  await browser.send("Emulation.setEmulatedMedia", {
    features: [
      { name: "prefers-reduced-motion", value: "reduce" },
      { name: "prefers-color-scheme", value: "dark" },
    ],
  });
  await browser.waitFor(`matchMedia("(prefers-reduced-motion: reduce)").matches`, { timeout: 2000, what: "reduced motion enabled" });
  await browser.click(q(".chat-plus-btn"), "open studio picker under reduced motion");
  await browser.waitFor(`!!${q(".studio-popover.still")}`, { timeout: 2000, what: "still studio popover" });
  const runningAnims = await browser.evaluate(`document.getAnimations().filter((a) => a.playState === "running").map((a) => a.animationName || a.transitionProperty || a.id || "web")`);
  assert.deepEqual(runningAnims, [], `expected zero running animations under prefers-reduced-motion: reduce`);
  await browser.key("Escape");
});
