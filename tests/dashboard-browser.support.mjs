// What the dashboard's browser tests share: Electron's Chromium driven over the Chrome DevTools
// Protocol (the Browser class), the page expressions that find things, and startDashboard, which
// starts a real kino server with a temporary data folder, Vite serving the app in front of it, and
// the browser. Each test file then sets up its own project by playing the agent through
// POST /api/agent/<verb>. tests/dashboard-browser.test.mjs is the main one; the LIVE milestone's
// files (dashboard-presence-browser, dashboard-live-browser) use the same setup.
//
// Set KINO_DASHBOARD_SHOTS=<folder> to keep a screenshot of each step and of each timed-out wait,
// or KINO_DASHBOARD_TIMEOUT_SHOTS=<folder> for the timed-out waits only (CI does that).
// Set KINO_TEST_CPU_SLOWDOWN=8 to run the page 8 times slower, as on a busy CI machine.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { createServer as createNetServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";
import { startTestServer } from "../backend/media.test.support.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const electronPath = createRequire(import.meta.url)("electron");
const shots = process.env.KINO_DASHBOARD_SHOTS || "";
const timeoutShots = shots || process.env.KINO_DASHBOARD_TIMEOUT_SHOTS || "";
export const slowdown = Number(process.env.KINO_TEST_CPU_SLOWDOWN) || 1;
export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export function freePort() {
  return new Promise((resolve, reject) => {
    const probe = createNetServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });
}

// ---- the browser --------------------------------------------------------------------------------

// What a key press sends: its code, its Windows key code, the text it types, and Shift.
const KEYS = {
  Enter: ["Enter", 13, "\r"], Escape: ["Escape", 27], Tab: ["Tab", 9], Delete: ["Delete", 46], Backspace: ["Backspace", 8],
  ArrowDown: ["ArrowDown", 40], ArrowUp: ["ArrowUp", 38], ArrowLeft: ["ArrowLeft", 37], ArrowRight: ["ArrowRight", 39],
  Home: ["Home", 36], End: ["End", 35], F1: ["F1", 112], F2: ["F2", 113], F3: ["F3", 114], F4: ["F4", 115], PageUp: ["PageUp", 33], PageDown: ["PageDown", 34],
  " ": ["Space", 32, " "], ",": ["Comma", 188, ","], ".": ["Period", 190, "."], "/": ["Slash", 191, "/"], "?": ["Slash", 191, "?", true],
  "[": ["BracketLeft", 219, "["], "]": ["BracketRight", 221, "]"], "{": ["BracketLeft", 219, "{", true], "}": ["BracketRight", 221, "}", true],
  "+": ["Equal", 187, "+", true], _: ["Minus", 189, "_", true], ":": ["Semicolon", 186, ":", true],
};
function keyInfo(key) {
  if (KEYS[key]) { const [code, vk, text, shift = false] = KEYS[key]; return { code, vk, text, shift }; }
  if (/^[a-z]$/.test(key)) return { code: `Key${key.toUpperCase()}`, vk: key.toUpperCase().charCodeAt(0), text: key, shift: false };
  if (/^[A-Z]$/.test(key)) return { code: `Key${key}`, vk: key.charCodeAt(0), text: key, shift: true };
  if (/^[0-9]$/.test(key)) return { code: `Digit${key}`, vk: key.charCodeAt(0), text: key, shift: false };
  throw new Error(`No key table entry for ${key}`);
}

export class Browser {
  constructor(child, { scaleFactor = 1 } = {}) {
    this.child = child;
    this.scaleFactor = scaleFactor;
    this.next = 1;
    this.waiting = new Map();
    this.listeners = new Set();
    this.output = "";
    readline.createInterface({ input: child.stdout }).on("line", (line) => this.receive(line));
    child.stderr.on("data", (chunk) => { this.output = `${this.output}${chunk}`.slice(-4000); });
    child.once("exit", (code) => {
      for (const { reject } of this.waiting.values()) reject(new Error(`The browser exited (${code}). ${this.output}`));
      this.waiting.clear();
    });
  }

  static async open(profile, { scaleFactor = 1 } = {}) {
    const env = { ...process.env, KINO_TEST_SCALE_FACTOR: String(scaleFactor) };
    delete env.ELECTRON_RUN_AS_NODE;
    const args = [path.join(root, "tests/dashboard-browser.electron.cjs"), `--scale-factor=${scaleFactor}`, profile];
    const child = spawn(electronPath, args, { env, stdio: ["pipe", "pipe", "pipe"] });
    const browser = new Browser(child, { scaleFactor });
    await browser.once((message) => message.ready, 60_000, "the browser to start");
    return browser;
  }

  receive(line) {
    let message;
    try { message = JSON.parse(line); } catch { this.output = `${this.output}${line}\n`.slice(-4000); return; }
    if (message.id && this.waiting.has(message.id)) {
      const { resolve, reject } = this.waiting.get(message.id);
      this.waiting.delete(message.id);
      if (message.error) reject(new Error(message.error));
      else resolve(message.result);
      return;
    }
    for (const listener of this.listeners) listener(message);
  }

  send(method, params = {}, timeout = 60_000) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.waiting.delete(id); reject(new Error(`The browser did not answer ${method} in ${timeout} ms. ${this.output}`)); }, timeout);
      this.waiting.set(id, { resolve: (value) => { clearTimeout(timer); resolve(value); }, reject: (error) => { clearTimeout(timer); reject(error); } });
      this.child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
    });
  }

  once(predicate, timeout = 15_000, what = "a browser message") {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.listeners.delete(listener); reject(new Error(`Timed out waiting for ${what}. ${this.output}`)); }, timeout);
      const listener = (message) => {
        if (!predicate(message)) return;
        clearTimeout(timer);
        this.listeners.delete(listener);
        resolve(message);
      };
      this.listeners.add(listener);
    });
  }

  async evaluate(expression, timeout = 60_000) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, timeout);
    if (exceptionDetails) throw new Error(`In the page: ${exceptionDetails.exception?.description ?? exceptionDetails.text}`);
    return result.value;
  }

  /** Runs `expression` in the page until it gives something truthy, and returns that. */
  async waitFor(expression, { timeout = 15_000, what } = {}) {
    const deadline = Date.now() + timeout;
    let last;
    for (;;) {
      try {
        last = await this.evaluate(expression);
        if (last) return last;
      } catch (error) {
        last = error.message;
      }
      if (Date.now() > deadline) {
        this.timeouts = (this.timeouts ?? 0) + 1;
        const shown = await this.shown();
        const picture = timeoutShots ? ` ${await this.capture(`timed-out-${this.timeouts}`, timeoutShots)}` : "";
        throw new Error(`Timed out waiting for ${what ?? expression.slice(0, 240)} (last value: ${String(JSON.stringify(last)).slice(0, 300)}). ${shown}${picture}`);
      }
      await sleep(40);
    }
  }

  async key(key) {
    const { code, vk, text, shift } = keyInfo(key);
    const base = { key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers: shift ? 8 : 0 };
    await this.send("Input.dispatchKeyEvent", { ...base, type: text ? "keyDown" : "rawKeyDown", ...(text ? { text, unmodifiedText: text } : {}) });
    await this.send("Input.dispatchKeyEvent", { ...base, type: "keyUp" });
  }

  async keys(...list) {
    for (const key of list) await this.key(key);
  }

  /** Selects everything in the focused field, the way Cmd+A or Ctrl+A does. */
  selectAll() {
    return this.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "a", code: "KeyA", windowsVirtualKeyCode: 65, commands: ["selectAll"] })
      .then(() => this.send("Input.dispatchKeyEvent", { type: "keyUp", key: "a", code: "KeyA", windowsVirtualKeyCode: 65 }));
  }

  type(text) {
    return this.send("Input.insertText", { text });
  }

  /** Where an element is on screen (it is scrolled into view first), once it has stopped moving:
   *  right after a page opens, panes still settle, and a drag measured too early lands off by a few
   *  percent (CI saw a 224-wide note area saved as 212). */
  box(expression, what) {
    return this.waitFor(`(async () => {
      const measure = () => {
        const element = ${expression};
        if (!element) return null;
        element.scrollIntoView({ block: "nearest", inline: "nearest" });
        const rect = element.getBoundingClientRect();
        if (!rect.width || !rect.height) return null;
        return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, left: rect.left, top: rect.top, width: rect.width, height: rect.height };
      };
      const first = measure();
      if (!first) return null;
      await new Promise((resolve) => setTimeout(resolve, 100));
      const second = measure();
      return second && JSON.stringify(second) === JSON.stringify(first) ? second : null;
    })()`, { what: what ?? expression.slice(0, 200) });
  }

  async clickAt(x, y) {
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
  }

  /**
   * Where to click or tap an element: its middle, once nothing is drawn over it there and it has
   * stayed put for 100 ms. A slow page can still be moving things (a stream update adds a row,
   * a turn review switches the scene), and a click measured before the move lands elsewhere.
   */
  target(expression, what) {
    return this.waitFor(`(async () => {
      const measure = () => {
        const element = ${expression};
        if (!element) return null;
        element.scrollIntoView({ block: "nearest", inline: "nearest" });
        const rect = element.getBoundingClientRect();
        if (!rect.width || !rect.height) return null;
        const x = rect.left + rect.width / 2;
        const y = rect.top + rect.height / 2;
        const top = document.elementFromPoint(x, y);
        return top && element.contains(top) ? { x, y } : null;
      };
      const first = measure();
      if (!first) return null;
      await new Promise((resolve) => setTimeout(resolve, 100));
      const second = measure();
      return second && second.x === first.x && second.y === first.y ? second : null;
    })()`, { what: what ?? expression.slice(0, 200) });
  }

  async click(expression, what) {
    const at = await this.target(expression, what);
    await this.clickAt(at.x, at.y);
    return at;
  }

  async drag(from, to, steps = 6) {
    await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: from.x, y: from.y });
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", x: from.x, y: from.y, button: "left", buttons: 1, clickCount: 1 });
    for (let step = 1; step <= steps; step += 1) {
      const x = from.x + ((to.x - from.x) * step) / steps;
      const y = from.y + ((to.y - from.y) * step) / steps;
      await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, button: "left", buttons: 1 });
    }
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: to.x, y: to.y, button: "left", buttons: 0, clickCount: 1 });
  }

  async tap(expression, what) {
    const at = await this.target(expression, what);
    await this.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: at.x, y: at.y }] });
    await this.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  }

  async shot(name) {
    if (!shots) return;
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    await mkdir(shots, { recursive: true });
    await writeFile(path.join(shots, `${name}.png`), Buffer.from(data, "base64"));
  }

  /**
   * What the page shows, for a wait that timed out: the top line (its message usually says what
   * went wrong) and the session pane's render rows. It gives up after 5 s: a stuck page must not
   * hold up the error.
   */
  async shown() {
    try {
      const { top, renders } = await this.evaluate(`(() => {
        const text = (element) => element.innerText.replace(/\\s+/g, " ").trim();
        const top = document.querySelector(".topline");
        return { top: top ? text(top) : "(none)", renders: [...document.querySelectorAll(".p-session div.row")].map(text) };
      })()`, 5000);
      return `The page's top line: ${top}.${renders.length ? ` Render rows: ${renders.join(" | ")}.` : ""}`;
    } catch (error) {
      return `The page did not say what it shows: ${error.message.slice(0, 200)}`;
    }
  }

  /** Saves a picture of the window as <folder>/<name>.png and says how that went, within 5 s. */
  async capture(name, folder) {
    try {
      const { empty, data } = await this.send("capture", {}, 5000);
      if (empty) return "No screenshot: the window had nothing drawn.";
      const file = path.join(folder, `${name}.png`);
      await mkdir(folder, { recursive: true });
      await writeFile(file, Buffer.from(data, "base64"));
      return `Screenshot: ${file}`;
    } catch (error) {
      return `No screenshot: ${error.message.slice(0, 200)}`;
    }
  }

  async setTheme(theme) {
    assert.ok(theme === "dark" || theme === "light", `theme must be "dark" or "light", got ${theme}`);
    await this.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
    await this.evaluate(`(() => {
      const style = document.createElement("style");
      style.textContent = "*, *::before, *::after { transition: none !important; }";
      document.head.appendChild(style);
      try { localStorage.setItem("dashboard.theme", ${JSON.stringify(theme)}); } catch {}
      document.documentElement.dataset.theme = ${JSON.stringify(theme)};
      void document.documentElement.offsetHeight;
      return new Promise((resolve) => requestAnimationFrame(() => {
        style.remove();
        requestAnimationFrame(() => resolve(document.documentElement.dataset.theme));
      }));
    })()`);
  }

  async setZoom(factor) {
    const value = Number(factor) || 1;
    await this.send("setZoom", { factor: value });
    await this.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`);
  }

  async setViewport(width, height, { scaleFactor = this.scaleFactor } = {}) {
    await this.send("setSize", { width, height });
    await this.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: scaleFactor, mobile: false });
    await this.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`);
  }

  /**
   * Records real presented frames via Electron's webContents.beginFrameSubscription(false, cb)
   * while `action` runs and settles, returning [{ ts, width, height, pngBase64 }].
   * Always unsubscribes in `finally`, bounded to at most 60 frames / 2 s.
   */
  async recordFrames(action, { maxFrames = 60, maxMs = 2000, settleMs = 700 } = {}) {
    await this.send("recordFrames", { action: "start", maxFrames, maxMs });
    try {
      if (typeof action === "function") await action();
      if (settleMs > 0) await sleep(settleMs);
    } finally {
      // Stop and unsubscribe even if action threw.
      this._lastRecorded = await this.send("recordFrames", { action: "stop" }).catch(() => ({ frames: [] }));
    }
    return this._lastRecorded?.frames ?? [];
  }

  /** Runs the shared DOM geometry, top-bar, margin, copy and WCAG contrast audit in the page. */
  async auditGeometry(options = {}) {
    return this.evaluate(`(${auditPageGeometry.toString()})(${JSON.stringify(options)})`);
  }

  async quit() {
    if (this.child.exitCode !== null) return;
    const exited = new Promise((resolve) => this.child.once("exit", resolve));
    this.send("quit").catch(() => {});
    // unref: once the browser has exited, this timer must not keep the test process alive 5 s more.
    await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 5000).unref())]);
    if (this.child.exitCode === null) this.child.kill("SIGKILL");
  }
}

// ---- finding things in the page (each is an expression evaluated in the page) ------------------

export const q = (selector) => `document.querySelector(${JSON.stringify(selector)})`;
export const textOf = (selector) => `(${q(selector)}?.innerText ?? "")`;
/** The first visible button, link or tab under `scope` whose text contains `text`. */
export const button = (text, scope = "body") =>
  `[...document.querySelectorAll(${JSON.stringify(`${scope} button, ${scope} a, ${scope} [role=tab]`)})].find((element) => element.textContent.replace(/\\s+/g, " ").trim().includes(${JSON.stringify(text)}) && element.getClientRects().length)`;
export const layerButton = (name) => `[...document.querySelectorAll(".p-timeline .row-button")].find((element) => element.innerText.trim() === ${JSON.stringify(name)})`;
/**
 * The timeline shows every lane and layer (the layer rows, the agent's lane, the zoom buttons)
 * unless "Timeline" on the top line folded it to the shot strip. Opens it, or does nothing if open.
 */
export async function showLanes(browser) {
  const toggle = q('.top-right .timeline-toggle[aria-pressed="false"]');
  if (await browser.evaluate(`!!${toggle}`)) await browser.click(toggle);
  await browser.waitFor(`!!${q(".p-timeline .row-button")}`, { what: "the layer rows" });
}
export const pageHas = (text, selector = "body") => `${textOf(selector)}.includes(${JSON.stringify(text)})`;

/** Calls `check` until it gives something truthy. */
export async function until(check, what = "the server", timeout = 15_000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}`);
    await sleep(50);
  }
}

// ---- the server, Vite and the browser ----------------------------------------------------------

/**
 * Starts a test server (no owner key), Vite in front of it on a free port, and the browser, with
 * the window checked and set up the way every dashboard test expects (1440×900, focus emulation
 * on). The project is the caller's: play the agent with
 * `server.api("/api/agent/<verb>", { method: "POST", body })`, and add
 * `headers: { "x-kino-session": "test-nova-1" }` to act as another connected agent.
 * Returns { server, browser, appUrl, folder, open(url?), reviewKey(), stop() }: `folder` is a
 * temporary folder of the test's own (deleted by stop), open() loads the dashboard fresh and waits
 * for its first real stage frame, and reviewKey() asks for a new review key the way a dashboard
 * page asks (send it as x-kino-review to change things as the dashboard).
 */
export async function startDashboard({ prefix = "kino-dashboard-browser-", env, scaleFactor = 1, rateCheckMs = 1000 } = {}) {
  const folder = await mkdtemp(path.join(tmpdir(), prefix));
  let server;
  let vite;
  let browser;
  const stop = async () => {
    await browser?.quit();
    await vite?.close();
    await server?.stop();
    await rm(folder, { recursive: true, force: true });
  };
  try {
    // `env` adds to the server's environment (the crew test's stub claude and temporary HOME).
    server = await startTestServer({ ownerToken: "", ...(env ? { env } : {}) });

    // Vite serves the app and passes /api to the test server, as `npm run dev` does.
    process.env.MOTION_API_PORT = new URL(server.baseUrl).port;
    process.env.KINO_DEV_PORT = String(await freePort());
    const { createServer } = await import("vite");
    vite = await createServer({ root, logLevel: "error", cacheDir: path.join(folder, "vite"), server: { hmr: false } });
    await vite.listen();
    const appUrl = `http://127.0.0.1:${process.env.KINO_DEV_PORT}/`;

    browser = await Browser.open(path.join(folder, "electron"), { scaleFactor });
    // The playback tests count display frames. A window that paints about once a second (a hidden
    // window on Linux, see tests/dashboard-browser.electron.cjs) fails them with timeouts that do
    // not say why, so the rate is checked here first: for one second the blank page draws a new
    // number in every display frame (with nothing to draw, even that window gets 60 a second).
    if (rateCheckMs > 0) {
      const displayRate = await browser.evaluate(`new Promise((done) => requestAnimationFrame((start) => {
        let count = 0;
        const tick = (now) => {
          count += 1;
          document.body.textContent = count;
          if (now - start < ${Number(rateCheckMs)}) requestAnimationFrame(tick);
          else { document.body.textContent = ""; done(Math.round((count * 1000) / (now - start))); }
        };
        requestAnimationFrame(tick);
      }))`);
      assert.ok(displayRate >= 20, `the test window paints ${displayRate} display frames a second; the playback tests need the screen's rate`);
    }
    await browser.send("Page.enable");
    await browser.send("Accessibility.enable");
    await browser.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await browser.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: scaleFactor, mobile: false });
    if (slowdown > 1) await browser.send("Emulation.setCPUThrottlingRate", { rate: slowdown });

    /** Loads the dashboard fresh and waits for its first real stage frame or First-Open canvas. */
    const open = async (url = appUrl) => {
      await browser.send("Page.navigate", { url });
      await browser.waitFor(`(() => { const image = document.querySelector(".stage img"); return !!(image && image.complete && image.naturalWidth); })() || !!document.querySelector(".phone-stack .stage img") || !!document.querySelector(".first-open-canvas .projection-gate, .first-open-canvas .chrome-loop-stage")`,
        { timeout: 30_000, what: "the dashboard's first stage frame or First-Open canvas" });
    };
    const reviewKey = async () => {
      const response = await server.api("/api/dashboard/review-key", { method: "POST", headers: { "sec-fetch-site": "same-origin", origin: server.baseUrl } });
      return (await response.json()).key;
    };
    return { server, browser, appUrl, folder, open, reviewKey, stop };
  } catch (error) {
    await stop();
    throw error;
  }
}

/**
 * Self-contained DOM geometry, layout, copy and rendered WCAG AA contrast audit.
 * Evaluable directly in CDP Runtime.evaluate or Playwright page.evaluate(auditPageGeometry, opts).
 */
export function auditPageGeometry(options = {}) {
  const { checkContrast = true, minTextContrast = 4.5, minLargeContrast = 3.0 } = options ?? {};

  const parseColor = (raw) => {
    if (!raw || raw === "transparent") return [0, 0, 0, 0];
    const srgb = raw.match(/^color\(\s*srgb\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)(?:\s*\/\s*([\d.]+%?))?\s*\)$/i);
    if (srgb) {
      const alpha = srgb[4] === undefined ? 1 : srgb[4].endsWith("%") ? parseFloat(srgb[4]) / 100 : parseFloat(srgb[4]);
      return [Math.round(parseFloat(srgb[1]) * 255), Math.round(parseFloat(srgb[2]) * 255), Math.round(parseFloat(srgb[3]) * 255), alpha];
    }
    const rgb = raw.match(/^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/i);
    if (rgb) {
      const alpha = rgb[4] === undefined ? 1 : rgb[4].endsWith("%") ? parseFloat(rgb[4]) / 100 : parseFloat(rgb[4]);
      return [parseFloat(rgb[1]), parseFloat(rgb[2]), parseFloat(rgb[3]), alpha];
    }
    return null;
  };
  const blend = (top, bottom) => {
    const a = top[3];
    if (a >= 0.999) return [top[0], top[1], top[2], 1];
    if (a <= 0.001) return bottom;
    return [
      top[0] * a + bottom[0] * (1 - a),
      top[1] * a + bottom[1] * (1 - a),
      top[2] * a + bottom[2] * (1 - a),
      1,
    ];
  };
  const luminance = ([r, g, b]) => {
    const lin = (v) => { const n = v / 255; return n <= 0.03928 ? n / 12.92 : ((n + 0.055) / 1.055) ** 2.4; };
    return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
  };
  const contrast = (fg, bg) => {
    const [hi, lo] = [luminance(fg), luminance(bg)].sort((a, b) => b - a);
    return (hi + 0.05) / (lo + 0.05);
  };
  const effectiveBg = (el) => {
    const layers = [];
    for (let node = el; node && node.nodeType === 1; node = node.parentElement) {
      const c = parseColor(getComputedStyle(node).backgroundColor);
      if (c && c[3] > 0) layers.push(c);
    }
    const theme = document.documentElement.dataset.theme;
    let base = theme === "light" ? [244, 242, 236, 1] : [10, 10, 10, 1];
    for (let i = layers.length - 1; i >= 0; i -= 1) base = blend(layers[i], base);
    return base;
  };
  const isVisible = (el) => {
    if (!el || el.closest("[inert]")) return false;
    for (let node = el; node && node.nodeType === 1; node = node.parentElement) {
      const st = getComputedStyle(node);
      if (st.display === "none" || st.visibility === "hidden" || parseFloat(st.opacity) < 0.05) return false;
      if (node === document.body) break;
    }
    const rect = el.getBoundingClientRect();
    if (rect.width < 2 || rect.height < 2) return false;
    if (rect.bottom < 0 || rect.top > window.innerHeight || rect.right < 0 || rect.left > window.innerWidth) return false;
    return true;
  };
  const round1 = (value) => Math.round(value * 10) / 10;
  const rectInfo = (el) => {
    if (!el || !isVisible(el)) return null;
    const r = el.getBoundingClientRect();
    return {
      left: round1(r.left),
      top: round1(r.top),
      right: round1(r.right),
      bottom: round1(r.bottom),
      width: round1(r.width),
      height: round1(r.height),
      centerX: round1(r.left + r.width / 2),
      centerY: round1(r.top + r.height / 2),
    };
  };
  const overlapArea = (a, b) => {
    const ox = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left));
    const oy = Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
    return ox * oy;
  };
  const visibleText = (el) => {
    let text = "";
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const parent = node.parentElement;
      if (!parent) continue;
      if (parent.closest(".sr-only, [aria-hidden='true']")) continue;
      const st = getComputedStyle(parent);
      if (st.display === "none" || st.visibility === "hidden" || parseFloat(st.opacity) < 0.05) continue;
      const r = parent.getBoundingClientRect();
      if (r.width <= 1.5 && r.height <= 1.5) continue;
      text += node.nodeValue || "";
    }
    return text.replace(/\s+/g, " ").trim();
  };
  const describeEl = (el) => {
    const cls = typeof el.className === "string" ? el.className.trim().split(/\s+/).slice(0, 3).join(".") : "";
    const txt = visibleText(el).slice(0, 36);
    return `${el.tagName.toLowerCase()}${el.id ? `#${el.id}` : ""}${cls ? `.${cls}` : ""}${txt ? `("${txt}")` : ""}`;
  };

  const innerWidth = window.innerWidth;
  const innerHeight = window.innerHeight;
  const scrollHeight = document.documentElement.scrollHeight;
  const scrollWidth = document.documentElement.scrollWidth;
  const theme = document.documentElement.dataset.theme || "unknown";

  const scrollOverflow = {
    x: Math.max(0, scrollWidth - innerWidth),
    y: Math.max(0, scrollHeight - innerHeight),
    innerWidth,
    innerHeight,
    scrollWidth,
    scrollHeight,
  };

  // Top-bar clipping and overlaps.
  const topBarClips = [];
  const topBarOverlaps = [];
  const topline = document.querySelector(".topline");
  if (topline && isVisible(topline)) {
    const topRect = topline.getBoundingClientRect();
    const items = [...topline.querySelectorAll("button, a, [role='tab'], [role='button'], input, select")]
      .filter((el) => isVisible(el))
      .map((el) => ({ el, rect: el.getBoundingClientRect() }));
    for (const { el, rect } of items) {
      if (rect.left < -1 || rect.right > innerWidth + 1 || rect.top < topRect.top - 1 || rect.bottom > topRect.bottom + 1) {
        topBarClips.push({ element: describeEl(el), rect: { left: Math.round(rect.left), right: Math.round(rect.right), top: Math.round(rect.top), bottom: Math.round(rect.bottom) }, viewport: { innerWidth, topBottom: Math.round(topRect.bottom) } });
      }
    }
    for (let i = 0; i < items.length; i += 1) {
      for (let j = i + 1; j < items.length; j += 1) {
        const a = items[i];
        const b = items[j];
        if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
        const ox = Math.max(0, Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left));
        const oy = Math.max(0, Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top));
        if (ox * oy > 2) {
          topBarOverlaps.push({ a: describeEl(a.el), b: describeEl(b.el), area: Math.round(ox * oy) });
        }
      }
    }
  }

  // Primary, top-bar, voice, composer and menu button minimum height (>= 31.5 px).
  const smallButtons = [];
  let minButtonHeight = null;
  for (const el of document.querySelectorAll(
    ".topline button:not(.brand):not(.message-undo), .voice button, .ui-btn.primary, .prompt-box button:not(.pb-media-remove), .pb-agent-menu button, .pb-picker-menu button, .project-switcher-menu [role='menuitem'], .project-switcher-menu [role='menuitemradio'], .studio-popover [role='menuitem'], [role='menu']:not(.menu) [role='menuitem'], [role='menu']:not(.menu) [role='menuitemradio'], [role='listbox']:not(#command-list) [role='option']:not(.voice-block)"
  )) {
    if (!isVisible(el) || el.disabled) continue;
    const rect = el.getBoundingClientRect();
    const h = round1(rect.height);
    if (minButtonHeight === null || h < minButtonHeight) minButtonHeight = h;
    if (rect.height < 31.5) {
      smallButtons.push({ element: describeEl(el), height: h });
    }
  }

  // Zero-width topbar label collapse: visible project switcher button whose label collapsed < 24 px.
  const collapsedLabels = [];
  for (const labelEl of document.querySelectorAll(".topline .project-name-text")) {
    const owner = labelEl.closest(".project-name") || labelEl.parentElement;
    if (!owner || !isVisible(owner)) continue;
    if (getComputedStyle(labelEl).display === "none") continue;
    if (!(labelEl.textContent || "").trim()) continue;
    const rect = labelEl.getBoundingClientRect();
    if (rect.width < 24) {
      collapsedLabels.push({
        element: describeEl(labelEl),
        text: (labelEl.textContent || "").trim().slice(0, 40),
        width: round1(rect.width),
      });
    }
  }

  // Stage controls must stay aligned with the stage center column (no side-margin leaks).
  const marginLeaks = [];
  const stageHudIssues = [];
  const screening = document.querySelector(".panes.screening");
  const well = screening?.querySelector(".stage-well");
  if (screening && well && !document.querySelector(".dash.phone") && isVisible(well)) {
    const wellRect = well.getBoundingClientRect();
    for (const sel of [".transport-buttons", ".transport-marks", ".voice"]) {
      const el = screening.querySelector(sel);
      if (!el || !isVisible(el)) continue;
      const rect = el.getBoundingClientRect();
      if (rect.left < wellRect.left - 16 || rect.right > wellRect.right + 16 || rect.left < -1 || rect.right > innerWidth + 1) {
        marginLeaks.push({ element: sel, rect: { left: Math.round(rect.left), right: Math.round(rect.right) }, well: { left: Math.round(wellRect.left), right: Math.round(wellRect.right) } });
      }
    }

    // Stage HUD containment inside .stage and pairwise collision checks across .stage-well overlays.
    const stageEl = well.querySelector(".stage");
    if (stageEl && isVisible(stageEl)) {
      const stageRect = stageEl.getBoundingClientRect();
      const hudItems = [];
      for (const el of well.querySelectorAll(".live-dock, .stage-work-pill-anchor, .rendering, .stage-agent-mark")) {
        if (!isVisible(el)) continue;
        let rect = el.getBoundingClientRect();
        // Include visible agent-mark name tag below the 28x28 mark for collision detection.
        if (el.classList.contains("stage-agent-mark")) {
          const nameEl = el.querySelector(".stage-agent-mark-name");
          if (nameEl && isVisible(nameEl)) {
            const nr = nameEl.getBoundingClientRect();
            rect = {
              left: Math.min(rect.left, nr.left),
              top: Math.min(rect.top, nr.top),
              right: Math.max(rect.right, nr.right),
              bottom: Math.max(rect.bottom, nr.bottom),
            };
          }
        }
        const isMarginRestMark = el.classList.contains("stage-agent-mark")
          && !el.classList.contains("is-over")
          && !el.classList.contains("is-riding");
        const bounds = isMarginRestMark ? wellRect : stageRect;
        const tol = 2;
        if (rect.left < bounds.left - tol || rect.right > bounds.right + tol || rect.top < bounds.top - tol || rect.bottom > bounds.bottom + tol) {
          stageHudIssues.push({
            kind: isMarginRestMark ? "well-overflow" : "stage-overflow",
            element: describeEl(el),
            rect: { left: Math.round(rect.left), top: Math.round(rect.top), right: Math.round(rect.right), bottom: Math.round(rect.bottom) },
            bounds: { left: Math.round(bounds.left), top: Math.round(bounds.top), right: Math.round(bounds.right), bottom: Math.round(bounds.bottom) },
          });
        }
        // Riding marks follow an arbitrary edited layer's cursor on the video canvas (like
        // .presence-cursor), so they must stay contained in .stage above but are not corner HUD.
        if (!el.classList.contains("is-riding")) hudItems.push({ el, rect });
      }
      for (let i = 0; i < hudItems.length; i += 1) {
        for (let j = i + 1; j < hudItems.length; j += 1) {
          const a = hudItems[i];
          const b = hudItems[j];
          if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
          const area = overlapArea(a.rect, b.rect);
          if (area > 2) {
            stageHudIssues.push({
              kind: "hud-overlap",
              a: describeEl(a.el),
              b: describeEl(b.el),
              area: Math.round(area),
            });
          }
        }
      }
    }
  }

  // Open popover clamping (viewport + overflow ancestors), trigger non-overlap, and item truncation.
  const popoverIssues = [];
  const openMenuEls = [];
  const popoverCandidates = new Set(document.querySelectorAll(
    ".pb-agent-menu, .pb-picker-menu, [role='menu'], .studio-popover, .project-switcher-menu, .menu"
  ));
  for (const lb of document.querySelectorAll("[role='listbox']")) {
    const pos = getComputedStyle(lb).position;
    if (pos === "fixed" || pos === "absolute") popoverCandidates.add(lb);
  }
  const expandedTriggers = [...document.querySelectorAll(
    "button[aria-expanded='true'][aria-haspopup], .pb-agent-trigger[aria-expanded='true'], .pb-format-trigger[aria-expanded='true'], .pb-fps-trigger[aria-expanded='true'], #project-name[aria-expanded='true'], .chat-plus-btn[aria-expanded='true'], .menu-button[aria-expanded='true']"
  )].filter((el) => isVisible(el));

  for (const pop of popoverCandidates) {
    if (!isVisible(pop)) continue;
    const r = pop.getBoundingClientRect();
    openMenuEls.push(pop);
    if (r.left < -1 || r.right > innerWidth + 1 || r.top < -1 || r.bottom > innerHeight + 1) {
      popoverIssues.push({
        kind: "viewport-clip",
        element: describeEl(pop),
        rect: { left: Math.round(r.left), top: Math.round(r.top), right: Math.round(r.right), bottom: Math.round(r.bottom) },
        viewport: { innerWidth, innerHeight },
      });
    }
    const popPos = getComputedStyle(pop).position;
    for (let anc = pop.parentElement; anc && anc !== document.documentElement; anc = anc.parentElement) {
      const ast = getComputedStyle(anc);
      const clips = /(hidden|auto|clip|scroll)/.test(ast.overflowX) || /(hidden|auto|clip|scroll)/.test(ast.overflowY);
      if (!clips) continue;
      if (popPos === "fixed") {
        const createsContainingBlock = ast.transform !== "none" || ast.perspective !== "none" || ast.filter !== "none";
        if (!createsContainingBlock) continue;
      }
      const ar = anc.getBoundingClientRect();
      if (r.left < ar.left - 1 || r.right > ar.right + 1 || r.top < ar.top - 1 || r.bottom > ar.bottom + 1) {
        popoverIssues.push({
          kind: "ancestor-clip",
          element: describeEl(pop),
          ancestor: describeEl(anc),
          rect: { left: Math.round(r.left), top: Math.round(r.top), right: Math.round(r.right), bottom: Math.round(r.bottom) },
          ancestorRect: { left: Math.round(ar.left), top: Math.round(ar.top), right: Math.round(ar.right), bottom: Math.round(ar.bottom) },
        });
        break;
      }
    }
    for (const trig of expandedTriggers) {
      if (pop.contains(trig) || trig.contains(pop)) continue;
      const tr = trig.getBoundingClientRect();
      const area = overlapArea(r, tr);
      if (area > 2) {
        popoverIssues.push({
          kind: "trigger-overlap",
          element: describeEl(pop),
          trigger: describeEl(trig),
          area: Math.round(area),
        });
      }
    }
    for (const item of pop.querySelectorAll("button, [role='menuitem'], [role='menuitemradio'], [role='option']")) {
      if (!isVisible(item)) continue;
      if (item.scrollWidth > item.clientWidth + 1) {
        popoverIssues.push({
          kind: "text-truncation",
          element: describeEl(item),
          scrollWidth: item.scrollWidth,
          clientWidth: item.clientWidth,
        });
      }
    }
  }

  // Horizontal rail baseline alignment (vertical center within <= 2.5 px) and zero overlap.
  const railMisalignments = [];
  for (const railSel of [".pb-rail-left", ".pb-starters", ".top-right"]) {
    const rail = document.querySelector(railSel);
    if (!rail || !isVisible(rail)) continue;
    const rawChildren = [];
    for (const child of rail.children) {
      if (getComputedStyle(child).display === "contents") {
        for (const sub of child.children) rawChildren.push(sub);
      } else {
        rawChildren.push(child);
      }
    }
    const items = rawChildren
      .map((el) => {
        const target = el.matches("button, a, [role='button']") ? el : (el.querySelector(":scope > button") || el);
        return target;
      })
      .filter((el) => isVisible(el))
      .map((el) => ({ el, rect: el.getBoundingClientRect() }));
    for (let i = 0; i < items.length; i += 1) {
      for (let j = i + 1; j < items.length; j += 1) {
        const a = items[i];
        const b = items[j];
        if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
        if (Math.abs(a.rect.top - b.rect.top) >= 12) continue;
        const cyDiff = Math.abs((a.rect.top + a.rect.height / 2) - (b.rect.top + b.rect.height / 2));
        if (cyDiff > 2.5) {
          railMisalignments.push({
            kind: "baseline",
            rail: railSel,
            a: describeEl(a.el),
            b: describeEl(b.el),
            centerYDiff: round1(cyDiff),
          });
        }
        const area = overlapArea(a.rect, b.rect);
        if (area > 2) {
          railMisalignments.push({
            kind: "overlap",
            rail: railSel,
            a: describeEl(a.el),
            b: describeEl(b.el),
            area: Math.round(area),
          });
        }
      }
    }
  }

  // Invented agent names anywhere in visible body text.
  const bodyText = document.body?.innerText ?? "";
  const leakedNames = [...new Set(bodyText.match(/\b(Nova|Juno|Atlas|Iris|Orion|Vega)\b/g) ?? [])];

  // Raw JSON or stack trace errors in Voice banner.
  const voiceEl = document.querySelector(".voice");
  const voiceText = voiceEl ? visibleText(voiceEl) : "";
  const rawVoiceErrors = [];
  if (/\{"(?:error|isError|code|stack)"\s*:|^\s*\{[\s\S]{10,}\}\s*$|\b(?:TypeError|ReferenceError|SyntaxError):/.test(voiceText)) {
    rawVoiceErrors.push(voiceText.slice(0, 160));
  }

  // Rendered WCAG contrast check across visible controls, chips, labels, First-Open, menus and icon-only buttons.
  const contrastFailures = [];
  let minContrastRatio = null;
  if (checkContrast) {
    const targets = document.querySelectorAll(
      ".topline button, .topline .brand-release, .voice-line, .voice-button, .voice-facts > span, .tl-label, .tl-content .lane-now, .tl-content .lane-render-text, .presence-tag, .chip, .set-label, .set-nav-item, .set-note, .ui-btn, .view-tab, .statusline, .statusline button, .note-chip, .agent-chip, .needs-chip, .first-open-canvas, .prompt-box, .pb-field, .pb-starters, [role='menu'], [role='listbox'], .pb-agent-menu, .pb-picker-menu, .studio-popover"
    );
    const seen = new Set();
    for (const rootEl of targets) {
      if (!isVisible(rootEl)) continue;
      if (rootEl.disabled || rootEl.getAttribute("aria-disabled") === "true" || rootEl.querySelector(":scope > input:disabled")) continue;
      const walker = document.createTreeWalker(rootEl, NodeFilter.SHOW_TEXT);
      let node;
      while ((node = walker.nextNode())) {
        if (!(node.nodeValue || "").trim()) continue;
        const el = node.parentElement;
        if (!el || seen.has(el)) continue;
        if (el.closest(".sr-only, [aria-hidden='true'], [inert], :disabled, [aria-disabled='true']")) continue;
        if (!isVisible(el)) continue;
        seen.add(el);
        const style = getComputedStyle(el);
        const fgRaw = parseColor(style.color);
        if (!fgRaw) continue;
        const bg = effectiveBg(el);
        const fg = blend(fgRaw, bg);
        const ratio = contrast(fg, bg);
        const rounded = Math.round(ratio * 100) / 100;
        if (minContrastRatio === null || rounded < minContrastRatio) minContrastRatio = rounded;
        const fontSize = parseFloat(style.fontSize) || 14;
        const fontWeight = parseInt(style.fontWeight, 10) || 400;
        const isLarge = fontSize >= 24 || (fontSize >= 18.66 && fontWeight >= 700) || Boolean(el.closest(".recording, .rec"));
        const min = isLarge ? minLargeContrast : minTextContrast;
        if (ratio < min) {
          contrastFailures.push({
            element: describeEl(el),
            ratio: rounded,
            min,
            fg: style.color,
            bg: `rgb(${Math.round(bg[0])}, ${Math.round(bg[1])}, ${Math.round(bg[2])})`,
          });
        }
      }
    }

    // SVG icon-only enabled buttons (e.g. .pb-send): foreground stroke/fill/color vs button bg >= 3.0:1.
    for (const btn of document.querySelectorAll("button:not(:disabled)")) {
      if (btn.getAttribute("aria-disabled") === "true" || !isVisible(btn)) continue;
      if (visibleText(btn).length > 0) continue;
      const svg = btn.querySelector("svg");
      if (!svg || !isVisible(svg)) continue;
      const btnBg = effectiveBg(btn);
      const btnStyle = getComputedStyle(btn);
      const svgStyle = getComputedStyle(svg);
      const pickColor = (...values) => {
        for (const raw of values) {
          if (!raw || raw === "none" || raw === "transparent") continue;
          const parsed = parseColor(raw);
          if (parsed && parsed[3] > 0.05) return { raw, parsed };
        }
        return null;
      };
      let picked = null;
      for (const graphic of svg.querySelectorAll("path, line, polyline, polygon, rect, circle, ellipse")) {
        const gStyle = getComputedStyle(graphic);
        picked = pickColor(gStyle.stroke, gStyle.fill);
        if (picked) break;
      }
      if (!picked) picked = pickColor(svgStyle.stroke, svgStyle.fill, svgStyle.color, btnStyle.color);
      if (!picked) continue;
      const factorOpacity = !btn.closest(".transport-buttons");
      const op = factorOpacity ? Math.min(parseFloat(btnStyle.opacity) || 1, parseFloat(svgStyle.opacity) || 1) : 1;
      const fgRaw = [picked.parsed[0], picked.parsed[1], picked.parsed[2], picked.parsed[3] * op];
      const fg = blend(fgRaw, btnBg);
      const ratio = contrast(fg, btnBg);
      const rounded = Math.round(ratio * 100) / 100;
      if (minContrastRatio === null || rounded < minContrastRatio) minContrastRatio = rounded;
      if (ratio < minLargeContrast) {
        contrastFailures.push({
          element: `${describeEl(btn)} [svg-icon]`,
          ratio: rounded,
          min: minLargeContrast,
          fg: picked.raw,
          bg: `rgb(${Math.round(btnBg[0])}, ${Math.round(btnBg[1])}, ${Math.round(btnBg[2])})`,
        });
      }
    }
  }

  // Structured geometry telemetry for automated assertions and qa:visual reports.
  const canvasEl = document.querySelector(".first-open-canvas");
  const canvasRect = canvasEl && isVisible(canvasEl) ? canvasEl.getBoundingClientRect() : null;
  const fieldEl = document.querySelector(".pb-field");
  const fieldRect = fieldEl && isVisible(fieldEl) ? fieldEl.getBoundingClientRect() : null;
  const fieldStyle = fieldEl ? getComputedStyle(fieldEl) : null;
  const composerBorders = fieldStyle ? {
    top: round1(parseFloat(fieldStyle.borderTopWidth) || 0),
    right: round1(parseFloat(fieldStyle.borderRightWidth) || 0),
    bottom: round1(parseFloat(fieldStyle.borderBottomWidth) || 0),
    left: round1(parseFloat(fieldStyle.borderLeftWidth) || 0),
  } : null;
  const composerBorderWidth = composerBorders
    ? Math.min(composerBorders.top, composerBorders.right, composerBorders.bottom, composerBorders.left)
    : null;
  const centerRefX = canvasRect ? canvasRect.left + canvasRect.width / 2 : innerWidth / 2;
  const composerCenterOffsetPx = fieldRect ? round1(Math.abs((fieldRect.left + fieldRect.width / 2) - centerRefX)) : null;

  const metrics = {
    composerWidth: fieldRect ? round1(fieldRect.width) : null,
    composerCenterOffsetPx,
    composerBorderWidth,
    composerBorders,
    centerpieceRect: rectInfo(document.querySelector(".chrome-loop-stage")),
    headlineRect: rectInfo(document.querySelector(".first-open-canvas .gate-title")),
    railButtons: [...document.querySelectorAll(".pb-field-rail button")]
      .filter((el) => isVisible(el))
      .map((el) => ({ element: describeEl(el), text: visibleText(el), ...rectInfo(el) })),
    openMenus: openMenuEls.map((pop) => ({
      element: describeEl(pop),
      rect: rectInfo(pop),
      itemCount: pop.querySelectorAll("button, [role='menuitem'], [role='menuitemradio'], [role='option']").length,
    })),
    minButtonHeight,
    minContrastRatio,
  };

  const ok = scrollOverflow.x <= 1
    && scrollOverflow.y <= 1
    && topBarClips.length === 0
    && topBarOverlaps.length === 0
    && smallButtons.length === 0
    && marginLeaks.length === 0
    && leakedNames.length === 0
    && rawVoiceErrors.length === 0
    && contrastFailures.length === 0
    && popoverIssues.length === 0
    && collapsedLabels.length === 0
    && stageHudIssues.length === 0
    && railMisalignments.length === 0;

  return {
    ok,
    theme,
    scrollOverflow,
    topBarClips,
    topBarOverlaps,
    smallButtons,
    marginLeaks,
    leakedNames,
    rawVoiceErrors,
    contrastFailures,
    popoverIssues,
    collapsedLabels,
    stageHudIssues,
    railMisalignments,
    metrics,
  };
}
