// Project-wide rules from AGENTS.md, checked over every file Git tracks.
// 1. No em dash (U+2014) anywhere. A test that needs the character writes it as an escape
//    ("\u2014" in code, \u2014 in JSON), so the file itself has none.
// 2. The folders keep their layers: engine/ imports only engine/, frontend/ only engine/ and
//    itself, and backend/, desktop/ and bin/ never import frontend/. Tests may cross.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const EM_DASH = "\u2014";
// Installed packages are not this project's text.
const SKIPPED_FOLDERS = ["node_modules/"];
// Pictures, sound, video, fonts and archives: not text, so a stray byte is not an em dash.
const BINARY = /\.(png|jpe?g|gif|webp|avif|ico|icns|mp4|mov|webm|mkv|wav|mp3|m4a|aac|ogg|flac|ttf|otf|woff2?|zip|gz|tgz|pdf|lottie|bin)$/i;

function trackedFiles() {
  return execFileSync("git", ["ls-files", "-z"], { cwd: ROOT, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 })
    .split("\0").filter((file) => file && !BINARY.test(file) && !SKIPPED_FOLDERS.some((folder) => file.startsWith(folder)));
}

test("no tracked text file contains an em dash", () => {
  const files = trackedFiles();
  assert.ok(files.length > 100, `git ls-files listed ${files.length} files`);
  const found = [];
  for (const file of files) {
    let bytes;
    try {
      bytes = readFileSync(path.join(ROOT, file));
    } catch {
      continue; // deleted in this checkout but not yet committed
    }
    if (bytes.includes(0)) continue; // a binary file
    const lines = bytes.toString("utf8").split("\n");
    lines.forEach((line, index) => {
      if (line.includes(EM_DASH)) found.push(`${file}:${index + 1}: ${line.trim().slice(0, 120)}`);
    });
  }
  assert.deepEqual(found, [], `Em dashes found (use a colon, comma, parentheses or a new sentence):\n${found.join("\n")}`);
});

// Which top folders each folder's product code may import from (relative imports only).
const ALLOWED = {
  engine: ["engine"],
  frontend: ["frontend", "engine"],
  backend: ["backend", "engine", "assets"],
  desktop: ["desktop", "backend", "engine", "assets"],
  bin: ["bin", "backend", "engine"],
};
const IMPORT = /(?:\bfrom\s*|\bimport\s*\(\s*|\bimport\s+|\brequire\(\s*)["'](\.{1,2}\/[^"']+)["']/g;

test("product code imports stay inside their layer", () => {
  const found = [];
  for (const file of trackedFiles()) {
    const top = file.split("/")[0];
    if (!ALLOWED[top] || !/\.(m?js|jsx|cjs)$/.test(file) || /\.(test|support)\./.test(file)) continue;
    let text;
    try {
      text = readFileSync(path.join(ROOT, file), "utf8");
    } catch {
      continue;
    }
    for (const [, spec] of text.matchAll(IMPORT)) {
      const target = path.posix.normalize(path.posix.join(path.posix.dirname(file), spec)).split("/")[0];
      if (!ALLOWED[top].includes(target)) found.push(`${file}: ${spec}`);
    }
  }
  assert.deepEqual(found, [], `Imports across layers (see AGENTS.md, Structure):\n${found.join("\n")}`);
});

// The README states how much kino has; these numbers went stale once (43 moves written, 51 built).
test("the README's counts are the code's counts", async () => {
  const { RULES } = await import("../engine/quality/index.js");
  const { RECIPES } = await import("../engine/blocks/recipes/index.js");
  const { TRANSITIONS } = await import("../engine/blocks/recipes/transitions.js");
  const { LOOKS } = await import("../engine/blocks/looks.js");
  const { MOVE_NAMES } = await import("../engine/blocks/moves/index.js");
  const { EFFECTS } = await import("../engine/effects/catalog.js");
  const size = (value) => (Array.isArray(value) ? value.length : Object.keys(value).length);
  const rules = Object.values(RULES);
  const readme = readFileSync(path.join(ROOT, "README.md"), "utf8");
  const counts = [
    [/(\d+) errors that block/, rules.filter((rule) => rule.level === "error").length],
    [/(\d+) warnings/, rules.filter((rule) => rule.level === "warn").length],
    [/(\d+)\s+recipes/, size(RECIPES)],
    [/(\d+) transitions/, size(TRANSITIONS)],
    [/(\d+) looks/, size(LOOKS)],
    [/one of (\d+) designed set pieces/, MOVE_NAMES.length],
    [/(\d+) effects/, EFFECTS.length],
  ];
  for (const [pattern, actual] of counts) {
    assert.equal(Number(pattern.exec(readme)?.[1]), actual, `README.md ${pattern} should say ${actual}`);
  }
});

test("app version in engine/version.js and README.md matches package.json", async () => {
  const { APP_VERSION, APP_STAGE } = await import("../engine/version.js");
  const pkg = JSON.parse(readFileSync(path.join(ROOT, "package.json"), "utf8"));
  const readme = readFileSync(path.join(ROOT, "README.md"), "utf8");
  assert.equal(APP_VERSION, pkg.version, "engine/version.js APP_VERSION must match package.json version");
  assert.ok(APP_STAGE && typeof APP_STAGE === "string", "engine/version.js APP_STAGE must be non-empty");
  assert.ok(
    readme.includes(`v${pkg.version}`) && readme.toLowerCase().includes(APP_STAGE.toLowerCase()),
    `README.md must show v${pkg.version} alongside ${APP_STAGE}`,
  );
});

// ---- UI CSS motion, theme-safety, dual-theme WCAG contrast and copy guards ---------------------

const CSS_MOTION_FILES = () => trackedFiles().filter((file) =>
  (/^frontend\/dashboard\/[^/]+\.css$/.test(file) || file === "frontend/Viewer.css"));

// Layout-thrashing transition properties banned unless explicitly allowlisted with a reason.
const LAYOUT_TRANSITION_PROPS = new Set([
  "all", "left", "top", "right", "bottom",
  "width", "height", "min-width", "max-width", "min-height", "max-height",
  "margin", "margin-top", "margin-right", "margin-bottom", "margin-left",
  "padding", "padding-top", "padding-right", "padding-bottom", "padding-left",
  "flex-grow", "flex-shrink", "flex-basis",
]);
const TRANSITION_ALLOWLIST = new Map([
  // "<file>:<property>" -> "reason"
]);

function stripCssComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

function isLayoutProperty(prop) {
  const name = prop.trim().toLowerCase();
  return LAYOUT_TRANSITION_PROPS.has(name) || name.startsWith("grid-template-");
}

function transitionProperties(value) {
  // Split comma-separated transition shorthands outside parentheses (e.g. cubic-bezier(...)).
  const parts = [];
  let depth = 0;
  let current = "";
  for (const ch of value) {
    if (ch === "(") depth += 1;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    if (ch === "," && depth === 0) { parts.push(current); current = ""; }
    else current += ch;
  }
  if (current.trim()) parts.push(current);
  return parts.map((item) => item.trim().split(/\s+/)[0]).filter(Boolean);
}

test("dashboard and viewer CSS ban layout-thrashing transitions", () => {
  const thrash = [];
  for (const file of CSS_MOTION_FILES()) {
    const clean = stripCssComments(readFileSync(path.join(ROOT, file), "utf8"));
    for (const match of clean.matchAll(/(?:^|[;{}])\s*(transition|transition-property)\s*:\s*([^;{}]+)/gi)) {
      const value = match[2].trim();
      for (const prop of transitionProperties(value)) {
        if (isLayoutProperty(prop) && !TRANSITION_ALLOWLIST.has(`${file}:${prop.toLowerCase()}`)) {
          thrash.push(`${file}: transition on "${prop}" (${value})`);
        }
      }
    }
  }
  assert.deepEqual(thrash, [], `Layout-thrashing CSS transitions found (animate transform/opacity instead):\n${thrash.join("\n")}`);
});

test("every animated dashboard and viewer CSS file honors prefers-reduced-motion", () => {
  const missingReduced = [];
  for (const file of CSS_MOTION_FILES()) {
    const clean = stripCssComments(readFileSync(path.join(ROOT, file), "utf8"));
    let hasActiveMotion = false;
    for (const match of clean.matchAll(/(?:^|[;{}])\s*(transition|transition-property|animation|animation-name)\s*:\s*([^;{}]+)/gi)) {
      const lower = match[2].trim().toLowerCase();
      if (lower !== "none" && !lower.startsWith("none ")) { hasActiveMotion = true; break; }
    }
    if (hasActiveMotion && !/@media\s*\(\s*prefers-reduced-motion\s*:\s*reduce\s*\)/i.test(clean)) {
      missingReduced.push(file);
    }
  }
  assert.deepEqual(missingReduced, [], `CSS files with animations/transitions missing @media (prefers-reduced-motion: reduce):\n${missingReduced.join("\n")}`);
});

test("dashboard CSS never puts theme-flipping text tokens on fixed-hue fills", () => {
  const found = [];
  const files = trackedFiles().filter((file) => /^frontend\/dashboard\/[^/]+\.css$/.test(file));
  for (const file of files) {
    const clean = stripCssComments(readFileSync(path.join(ROOT, file), "utf8"));
    for (const match of clean.matchAll(/([^{}@]+)\{([^{}]+)\}/g)) {
      const selector = match[1].trim().replace(/\s+/g, " ");
      const body = match[2];
      const hasFixedFill = /(?:^|;)\s*background(?:-color)?\s*:[^;]*var\(\s*--(who|yellow|rec)\b/i.test(body);
      const hasFlipColor = /(?:^|;)\s*color\s*:[^;]*var\(\s*--(bg0|bg1|bg2|well)\b/i.test(body);
      if (hasFixedFill && hasFlipColor) {
        found.push(`${file} (${selector}): uses theme-flipping color on fixed-hue background`);
      }
    }
  }
  assert.deepEqual(found, [], `Theme-unsafe CSS rules found (use --on-who, --on-yellow, or fixed ink):\n${found.join("\n")}`);
});

function parseHex(hex) {
  const clean = hex.trim().replace(/^#/, "");
  const full = clean.length === 3 ? clean.split("").map((c) => c + c).join("") : clean;
  if (!/^[0-9a-f]{6}$/i.test(full)) throw new Error(`Expected 6-digit hex color, got ${hex}`);
  return [0, 2, 4].map((offset) => parseInt(full.slice(offset, offset + 2), 16) / 255);
}

function relativeLuminance(hex) {
  const [r, g, b] = parseHex(hex).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function wcagContrast(fg, bg) {
  const [hi, lo] = [relativeLuminance(fg), relativeLuminance(bg)].sort((a, b) => b - a);
  return (hi + 0.05) / (lo + 0.05);
}

function parseCssVars(block) {
  const vars = {};
  for (const match of block.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)) {
    vars[match[1]] = match[2].trim();
  }
  return vars;
}

test("dashboard and base CSS semantic tokens meet WCAG AA contrast in both dark and light themes", async () => {
  const { PALETTE } = await import("../backend/agent/live.mjs");
  const { PRESENCE_COLORS } = await import("../backend/presence.mjs");
  const dashCss = stripCssComments(readFileSync(path.join(ROOT, "frontend/dashboard/dashboard.css"), "utf8"));
  const baseCss = stripCssComments(readFileSync(path.join(ROOT, "frontend/base.css"), "utf8"));

  const dashDarkMatch = dashCss.match(/(?:^|\n)\.dash\s*\{([^}]+)\}/);
  const dashLightMatch = dashCss.match(/:root\[data-theme="light"\]\s+\.dash\s*\{([^}]+)\}/);
  assert.ok(dashDarkMatch && dashLightMatch, "dashboard.css must define .dash and :root[data-theme=\"light\"] .dash");
  const dashDark = parseCssVars(dashDarkMatch[1]);
  const dashLight = { ...dashDark, ...parseCssVars(dashLightMatch[1]) };

  const baseDarkMatch = baseCss.match(/:root\s*\{([^}]+)\}/);
  const baseLightMatch = baseCss.match(/:root\[data-theme="light"\]\s*\{([^}]+)\}/);
  assert.ok(baseDarkMatch && baseLightMatch, "base.css must define :root and :root[data-theme=\"light\"]");
  const baseDark = parseCssVars(baseDarkMatch[1]);
  const baseLight = { ...baseDark, ...parseCssVars(baseLightMatch[1]) };

  const failures = [];
  const check = (label, fg, bg, min) => {
    const ratio = wcagContrast(fg, bg);
    if (ratio < min) failures.push(`${label}: ${fg} on ${bg} is ${ratio.toFixed(2)}:1 (need >= ${min}:1)`);
  };

  for (const [theme, tokens] of [["dashboard dark", dashDark], ["dashboard light", dashLight]]) {
    const textPairs = [
      ["--fg0", "--bg0"], ["--fg-mid", "--bg0"], ["--fg1", "--bg0"], ["--fg2", "--bg0"],
      ["--fg0", "--well"], ["--fg-mid", "--well"], ["--fg1", "--well"],
      ["--fg0", "--bg1"], ["--fg-mid", "--bg1"], ["--fg1", "--bg1"],
      ["--fg0", "--bg2"], ["--fg-mid", "--bg2"], ["--fg1", "--bg2"],
      ["--ok", "--bg0"], ["--warn", "--bg0"], ["--err", "--bg0"],
      ["--accent", "--bg0"], ["--agent", "--bg0"], ["--link", "--bg0"],
      ["--ruler", "--lane"],
      ["--on-yellow", "--yellow"], ["--on-accent", "--accent"], ["--on-solid", "--solid"],
    ];
    for (const [fg, bg] of textPairs) check(`${theme} ${fg} on ${bg}`, tokens[fg], tokens[bg], 4.5);
    const voiceBg = tokens["--voice-bg"] === "transparent" ? tokens["--bg0"] : tokens["--voice-bg"];
    check(`${theme} --voice on voice-bg`, tokens["--voice"], voiceBg, 4.5);
    // Recording button is bold UI text on --rec.
    check(`${theme} #ffffff on --rec`, "#ffffff", tokens["--rec"], 3.0);
    // Focus ring and UI accents.
    check(`${theme} --accent focus on --bg1`, tokens["--accent"], tokens["--bg1"], 3.0);
    // --on-who against all 6 agent colors (5 live PALETTE colors + --yellow).
    for (const color of [...PALETTE, tokens["--yellow"]]) {
      check(`${theme} --on-who on agent ${color}`, tokens["--on-who"], color, 4.5);
    }
  }

  for (const color of PRESENCE_COLORS) {
    check(`presence #ffffff on ${color}`, "#ffffff", color, 4.5);
  }

  for (const [theme, tokens] of [["base dark", baseDark], ["base light", baseLight]]) {
    for (const fg of ["--fg0", "--fg1", "--accent", "--ok", "--warn", "--err"]) {
      check(`${theme} ${fg} on --bg0`, tokens[fg], tokens["--bg0"], 4.5);
    }
  }

  assert.deepEqual(failures, [], `Dual-theme WCAG AA contrast failures:\n${failures.join("\n")}`);
});

function stripJsComments(source) {
  let out = "";
  let i = 0;
  let quote = null;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (quote) {
      out += ch;
      if (ch === "\\" && next !== undefined) { out += next; i += 2; continue; }
      if (ch === quote) quote = null;
      i += 1;
      continue;
    }
    if (ch === "/" && next === "/") {
      while (i < source.length && source[i] !== "\n") i += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      i += 2;
      while (i < source.length && !(source[i] === "*" && source[i + 1] === "/")) i += 1;
      i += 2;
      continue;
    }
    if (ch === "'" || ch === "\"" || ch === "`") quote = ch;
    out += ch;
    i += 1;
  }
  return out;
}

test("dashboard JSX contains no invented agent names in person-facing UI copy", () => {
  const INVENTED = /\b(Nova|Juno|Atlas|Iris|Orion|Vega)\b/g;
  const found = [];
  const files = trackedFiles().filter((file) => /^frontend\/dashboard\/[^/]+\.jsx$/.test(file) && !/\.test\./.test(file));
  for (const file of files) {
    const clean = stripJsComments(readFileSync(path.join(ROOT, file), "utf8"));
    const lines = clean.split("\n");
    lines.forEach((line, index) => {
      const matches = [...line.matchAll(INVENTED)].map((m) => m[0]);
      if (matches.length) found.push(`${file}:${index + 1}: ${matches.join(", ")} -> ${line.trim().slice(0, 100)}`);
    });
  }
  assert.deepEqual(found, [], `Invented agent names found in dashboard JSX (use "Agent" / agentLabels):\n${found.join("\n")}`);
});

const PRIMARY_FILES = [
  "frontend/dashboard/Dashboard.jsx",
  "frontend/dashboard/FirstOpenCanvas.jsx",
  "frontend/dashboard/agentPane.jsx",
  "frontend/dashboard/chatView.jsx",
  "frontend/dashboard/promptBox.jsx",
  "frontend/dashboard/stops.jsx",
  "frontend/dashboard/screens.jsx",
  "frontend/dashboard/tries.jsx",
  "frontend/dashboard/briefPage.jsx",
  "frontend/dashboard/live.jsx",
  "frontend/dashboard/voice.jsx",
  "frontend/dashboard/panes.jsx",
];

// Existing centered leaf/card CSS Grid blocks audited as non-shrinking (no min(..., 100%) track collapse).
const GRID_CENTER_ALLOWLIST = new Set([
  "frontend/dashboard/board.css:.board-head",
  "frontend/dashboard/board.css:.stop-answer",
  "frontend/dashboard/board.css:.board-calls-box[open]",
  "frontend/dashboard/inspire.css:.iv-wave-wait",
  "frontend/dashboard/screens.css:.proj-new > button",
]);

function extractBalancedCalls(source, fnName) {
  const results = [];
  const token = `${fnName}(`;
  const lower = source.toLowerCase();
  let at = 0;
  while ((at = lower.indexOf(token, at)) !== -1) {
    let depth = 1;
    let i = at + token.length;
    while (i < source.length && depth > 0) {
      if (source[i] === "(") depth += 1;
      else if (source[i] === ")") depth -= 1;
      i += 1;
    }
    results.push(source.slice(at, i));
    at = i;
  }
  return results;
}

test("primary dashboard JSX stays chat-first with no stale MCP-first primary copy", () => {
  const STALE_COPY = /Note for the agent|Note to the agent|Leave a note|Send my notes|Not connected/g;
  const found = [];
  for (const file of PRIMARY_FILES) {
    const clean = stripJsComments(readFileSync(path.join(ROOT, file), "utf8"));
    const lines = clean.split("\n");
    lines.forEach((line, index) => {
      const matches = [...line.matchAll(STALE_COPY)].map((m) => m[0]);
      if (matches.length) found.push(`${file}:${index + 1}: ${matches.join(", ")} -> ${line.trim().slice(0, 100)}`);
    });
  }
  const promptClean = stripJsComments(readFileSync(path.join(ROOT, "frontend/dashboard/promptBox.jsx"), "utf8"));
  if (/kino setup/i.test(promptClean)) {
    found.push("frontend/dashboard/promptBox.jsx: surfaces \"kino setup\" on empty PromptBox");
  }
  assert.deepEqual(found, [], `Stale MCP-first copy found in primary dashboard JSX:\n${found.join("\n")}`);
});

test("primary dashboard JSX contains no dot-separated metadata strings", () => {
  const SANITIZER = /\.(?:replaceAll|replace|split)\s*\(\s*(?:["'`][^"'`]*·|\/[^/]*·)/;
  const found = [];
  for (const file of PRIMARY_FILES) {
    const clean = stripJsComments(readFileSync(path.join(ROOT, file), "utf8"));
    const lines = clean.split("\n");
    lines.forEach((line, index) => {
      if (!line.includes("·")) return;
      if (SANITIZER.test(line)) return;
      // panes.jsx builds the stage tooltip title (split into separate spans at render time).
      if (file === "frontend/dashboard/panes.jsx" && (/const liveLabel\s*=/.test(line) || /exact frame/.test(line))) return;
      const hasDotPair = line.includes(" · ") || />\s*·\s*</.test(line);
      if (hasDotPair) {
        found.push(`${file}:${index + 1}: ${line.trim().slice(0, 120)}`);
      }
    });
  }
  assert.deepEqual(found, [], `Dot-separated (" · ") metadata strings found in primary dashboard JSX (use spaced tokens or separate controls):\n${found.join("\n")}`);
});

test("dashboard CSS has valid color-mix percentages, no undefined --danger token, and no implicit grid shrink trap", () => {
  const invalidMix = [];
  const badDanger = [];
  const gridTraps = [];
  const files = trackedFiles().filter((file) => /^frontend\/dashboard\/[^/]+\.css$/.test(file));
  for (const file of files) {
    const clean = stripCssComments(readFileSync(path.join(ROOT, file), "utf8"));
    for (const call of extractBalancedCalls(clean, "color-mix")) {
      for (const match of call.matchAll(/(-?\d+(?:\.\d+)?)%/g)) {
        const pct = Number(match[1]);
        if (!Number.isFinite(pct) || pct < 0 || pct > 100) {
          invalidMix.push(`${file}: invalid percentage ${match[0]} in ${call.replace(/\s+/g, " ")}`);
        }
      }
    }
    if (/var\(\s*--danger\b/i.test(clean)) {
      badDanger.push(`${file}: references undefined var(--danger) (use var(--err))`);
    }
    for (const match of clean.matchAll(/([^{}@]+)\{([^{}]+)\}/g)) {
      const selector = match[1].trim().replace(/\s+/g, " ");
      const body = match[2];
      const hasGrid = /(?:^|;)\s*display\s*:\s*(?:inline-)?grid\b/i.test(body);
      const hasJustifyCenter = /(?:^|;)\s*justify-items\s*:\s*center\b/i.test(body);
      const hasCols = /(?:^|;)\s*grid-template(?:-columns)?\s*:/i.test(body);
      const hasAutoCol = /(?:^|;)\s*grid-auto-flow\s*:\s*column\b/i.test(body);
      if (hasGrid && hasJustifyCenter && !hasCols && !hasAutoCol && !GRID_CENTER_ALLOWLIST.has(`${file}:${selector}`)) {
        gridTraps.push(`${file} (${selector}): display: grid + justify-items: center without grid-template-columns`);
      }
    }
  }
  assert.deepEqual(invalidMix, [], `Invalid color-mix() percentages found (CSS Color 5 requires 0%..100%):\n${invalidMix.join("\n")}`);
  assert.deepEqual(badDanger, [], `Undefined CSS token references found:\n${badDanger.join("\n")}`);
  assert.deepEqual(gridTraps, [], `CSS Grid implicit auto-column shrink traps found (declare grid-template-columns: minmax(0, 1fr)):\n${gridTraps.join("\n")}`);
});

test("First-Open files ban legacy .chrome-loop-orbit, .chrome-loop-sheen and dead .pb-spec", () => {
  const FIRST_OPEN_FILES = [
    "frontend/dashboard/FirstOpenCanvas.jsx",
    "frontend/dashboard/promptBox.jsx",
    "frontend/dashboard/promptBox.css",
    "frontend/dashboard/ChromeLoop3D.jsx",
    "frontend/dashboard/chromeLoop3D.css",
  ];
  const BANNED = /\b(?:chrome-loop-orbit|chrome-loop-sheen|pb-spec)\b/g;
  const found = [];
  for (const file of FIRST_OPEN_FILES) {
    let raw;
    try { raw = readFileSync(path.join(ROOT, file), "utf8"); } catch { continue; }
    const clean = file.endsWith(".css") ? stripCssComments(raw) : stripJsComments(raw);
    const lines = clean.split("\n");
    lines.forEach((line, index) => {
      const matches = [...line.matchAll(BANNED)].map((m) => m[0]);
      if (matches.length) found.push(`${file}:${index + 1}: ${matches.join(", ")} -> ${line.trim().slice(0, 100)}`);
    });
  }
  assert.deepEqual(found, [], `Banned legacy First-Open selectors found:\n${found.join("\n")}`);
});

test("studio capabilities lead the Library catalog with playable preview definitions", async () => {
  const { LIBRARY_KINDS, libraryCatalog, sampleOps } = await import("../backend/agent/library-catalog.mjs");
  assert.equal(LIBRARY_KINDS[0]?.kind, "studio", "studio must be first in LIBRARY_KINDS");
  const catalog = libraryCatalog();
  const studioByName = new Map(
    catalog.entries.filter((entry) => entry.kind === "studio").map((entry) => [entry.name, entry]),
  );
  const CORE_STUDIO = [
    "3d-scene",
    "3d-model",
    "rive-animation",
    "hand-drawn-pen",
    "line-art-trace",
    "subject-cutout",
    "object-tracking",
    "screen-recording",
    "optical-flow",
    "voice-and-beats",
  ];
  for (const name of CORE_STUDIO) {
    const entry = studioByName.get(name);
    assert.ok(entry, `studio capability "${name}" missing from libraryCatalog()`);
    assert.ok(entry.words && entry.line && entry.fits, `studio:${name} missing plain-English copy`);
    const sample = sampleOps("studio", name);
    assert.ok(sample && Array.isArray(sample.ops) && sample.ops.length > 0, `studio:${name} missing non-empty sampleOps`);
  }
});
