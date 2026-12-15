// Real Electron desktop-shell smoke test: boots desktop/main.mjs + desktop/preload.cjs in a
// strictly isolated, hidden, unfocusable test profile and verifies runtime.json, owner-token HTTP
// guards, preload IPC (including file-backed copyText), desktopSession permissions, clean boot,
// and graceful SIGTERM teardown with zero orphaned service processes.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import WebSocket from "ws";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const electronPath = createRequire(import.meta.url)("electron");
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(check, { timeout = 12_000, interval = 40, what = "condition" } = {}) {
  const deadline = Date.now() + timeout;
  let lastError;
  for (;;) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    if (Date.now() > deadline) {
      const detail = lastError ? ` (${lastError.message})` : "";
      throw new Error(`Timed out waiting for ${what}${detail}`);
    }
    await sleep(interval);
  }
}

class CdpClient {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.exceptions = [];
    this.consoleErrors = [];
    ws.on("message", (raw) => {
      const message = JSON.parse(String(raw));
      if (message.id && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(message.error.message || JSON.stringify(message.error)));
        else resolve(message.result);
        return;
      }
      if (message.method === "Runtime.exceptionThrown") {
        const detail = message.params?.exceptionDetails;
        this.exceptions.push(detail?.exception?.description || detail?.text || "uncaught exception");
      } else if (message.method === "Runtime.consoleAPICalled" && message.params?.type === "error") {
        const text = (message.params.args || []).map((arg) => arg.value ?? arg.description ?? "").join(" ");
        this.consoleErrors.push(text);
      }
    });
    ws.on("close", () => {
      for (const { reject } of this.pending.values()) reject(new Error("CDP connection closed."));
      this.pending.clear();
    });
  }

  static connect(wsUrl, timeout = 5000) {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      const timer = setTimeout(() => {
        ws.terminate();
        reject(new Error(`Timed out connecting to CDP at ${wsUrl}`));
      }, timeout);
      timer.unref?.();
      ws.once("open", () => { clearTimeout(timer); resolve(new CdpClient(ws)); });
      ws.once("error", (error) => { clearTimeout(timer); reject(error); });
    });
  }

  send(method, params = {}, timeout = 5000) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP ${method} timed out after ${timeout} ms`));
      }, timeout);
      timer.unref?.();
      this.pending.set(id, {
        resolve: (value) => { clearTimeout(timer); resolve(value); },
        reject: (error) => { clearTimeout(timer); reject(error); },
      });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate(expression, { userGesture = false } = {}) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
      userGesture,
    });
    if (exceptionDetails) {
      throw new Error(`Page evaluation failed: ${exceptionDetails.exception?.description || exceptionDetails.text}`);
    }
    return result?.value;
  }

  close() {
    if (this.ws.readyState === WebSocket.OPEN || this.ws.readyState === WebSocket.CONNECTING) {
      this.ws.close();
    }
  }
}

function waitForExit(child, timeoutMs = 5000) {
  if (child.exitCode !== null || child.signalCode !== null) {
    return Promise.resolve({ code: child.exitCode, signal: child.signalCode });
  }
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Electron did not exit within ${timeoutMs} ms`)), timeoutMs);
    timer.unref?.();
    child.once("exit", (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal });
    });
  });
}

test("real desktop Electron shell boots isolated, bridges preload copyText and permissions, and exits cleanly", async () => {
  const tempDir = await mkdtemp(path.join(tmpdir(), "kino-desktop-shell-"));
  const userDataDir = path.join(tempDir, "profile");
  const dataDir = path.join(tempDir, "data");
  const clipboardFile = path.join(tempDir, "clipboard.txt");
  const runtimeFile = path.join(userDataDir, "runtime.json");
  const hasBuiltClient = existsSync(path.join(root, "dist/client/index.html"));

  const env = {
    ...process.env,
    MOTION_DATA_DIR: dataDir,
    KINO_DESKTOP_TEST: "1",
    KINO_TEST_CLIPBOARD_FILE: clipboardFile,
    KINO_DISABLE_UPDATE: "1",
    KINO_LOG_CONSOLE: "1",
  };
  delete env.ELECTRON_RUN_AS_NODE;

  const args = [
    root,
    `--user-data-dir=${userDataDir}`,
    "--remote-debugging-port=0",
    ...(process.platform === "linux" ? ["--no-sandbox"] : []),
  ];

  const child = spawn(electronPath, args, { env, stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  let debugPort = null;
  const pageErrorLines = [];
  let cdp = null;

  child.stderr.on("data", (chunk) => {
    const text = String(chunk);
    stderr = `${stderr}${text}`.slice(-16_000);
    const match = /DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)\//.exec(stderr);
    if (match) debugPort = Number(match[1]);
    for (const line of text.split(/\r?\n/)) {
      if (line.includes("[kino page error]") || line.includes("[kino page] gone:")) {
        pageErrorLines.push(line.trim());
      }
    }
  });

  const assertAlive = () => {
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`Electron exited early (code=${child.exitCode}, signal=${child.signalCode}).\n${stderr}`);
    }
  };

  try {
    // 1. Wait for runtime.json in the isolated temp profile (never the user's real Application Support).
    // A cold start on a shared CI Mac measured 6 to over 12 s, so the limit leaves room: a healthy
    // start returns as soon as the file is there.
    const runtime = await waitFor(async () => {
      assertAlive();
      if (!existsSync(runtimeFile)) return null;
      return JSON.parse(await readFile(runtimeFile, "utf8"));
    }, { timeout: 30_000, what: "isolated runtime.json" });

    assert.equal(runtime.version, 1, "runtime.json version must be 1");
    assert.match(runtime.origin, /^http:\/\/127\.0\.0\.1:\d+$/, "runtime.json origin must be local loopback");
    assert.match(runtime.ownerToken, /^[0-9a-f]{64}$/, "runtime.json ownerToken must be a 64-char hex token");
    assert.equal(runtime.pid, child.pid, "runtime.json pid must match the spawned Electron process");

    // 2. Verify live local server endpoints and owner-token access control.
    const healthRes = await fetch(`${runtime.origin}/api/health`);
    assert.equal(healthRes.status, 200, "GET /api/health must return 200");
    assert.equal((await healthRes.json()).ready, true);

    const rootRes = await fetch(`${runtime.origin}/`);
    if (hasBuiltClient) {
      assert.equal(rootRes.status, 200, "GET / must return 200 when dist/client is built");
      assert.match(rootRes.headers.get("content-type") || "", /text\/html/i);
    } else {
      assert.equal(rootRes.status, 503, "GET / returns 503 when dist/client is not built");
    }

    const authedSnapshot = await fetch(`${runtime.origin}/api/dashboard/snapshot`, {
      headers: { "X-Kino-Owner": runtime.ownerToken },
    });
    assert.equal(authedSnapshot.status, 200, "GET /api/dashboard/snapshot with X-Kino-Owner must return 200");
    const snapshotJson = await authedSnapshot.json();
    assert.equal(typeof snapshotJson, "object");

    const unauthedSnapshot = await fetch(`${runtime.origin}/api/dashboard/snapshot`);
    assert.equal(unauthedSnapshot.status, 403, "GET /api/dashboard/snapshot without X-Kino-Owner must return 403");

    // 3. Attach over CDP to the REAL renderer window running with desktop/preload.cjs.
    const resolvedDebugPort = await waitFor(async () => {
      assertAlive();
      if (debugPort) return debugPort;
      const activePortFile = path.join(userDataDir, "DevToolsActivePort");
      if (!existsSync(activePortFile)) return null;
      const firstLine = (await readFile(activePortFile, "utf8")).split(/\r?\n/)[0]?.trim();
      const parsed = Number(firstLine);
      return Number.isInteger(parsed) && parsed > 0 ? parsed : null;
    }, { timeout: 8000, what: "Electron DevTools port" });

    const pageTarget = await waitFor(async () => {
      assertAlive();
      const res = await fetch(`http://127.0.0.1:${resolvedDebugPort}/json/list`);
      if (!res.ok) return null;
      const targets = await res.json();
      return targets.find((target) => target.type === "page" && target.url?.startsWith(runtime.origin) && target.webSocketDebuggerUrl);
    }, { timeout: 10_000, what: "real desktop renderer target" });

    cdp = await CdpClient.connect(pageTarget.webSocketDebuggerUrl);
    await cdp.send("Runtime.enable");

    // Wait for preload and document load (plus React mount when dist/client is built) to settle.
    const preloadSurface = await waitFor(async () => {
      assertAlive();
      return cdp.evaluate(`(() => {
        if (document.readyState !== "complete" || !window.kinoDesktop) return null;
        if (${JSON.stringify(hasBuiltClient)} && !(document.querySelector("#root")?.childElementCount > 0)) return null;
        return {
          copyText: typeof window.kinoDesktop.copyText,
          editText: typeof window.kinoDesktop.editText,
          storageGetItem: typeof window.kinoDesktop.storage?.getItem,
          storageSetItem: typeof window.kinoDesktop.storage?.setItem,
          onServiceStatus: typeof window.kinoDesktop.onServiceStatus,
          restartService: typeof window.kinoDesktop.restartService,
          updatesCheck: typeof window.kinoDesktop.updates?.check,
          updatesOnState: typeof window.kinoDesktop.updates?.onState,
          updatesSetAutoCheck: typeof window.kinoDesktop.updates?.setAutoCheck,
          hasFocus: document.hasFocus(),
          href: location.href,
        };
      })()`);
    }, { timeout: 8000, what: "window.kinoDesktop preload bridge" });

    assert.equal(preloadSurface.copyText, "function");
    assert.equal(preloadSurface.editText, "function");
    assert.equal(preloadSurface.storageGetItem, "function");
    assert.equal(preloadSurface.storageSetItem, "function");
    assert.equal(preloadSurface.onServiceStatus, "function");
    assert.equal(preloadSurface.restartService, "function");
    assert.equal(preloadSurface.updatesCheck, "function");
    assert.equal(preloadSurface.updatesOnState, "function");
    assert.equal(preloadSurface.updatesSetAutoCheck, "function");
    assert.equal(preloadSurface.hasFocus, false, "hidden test BrowserWindow must never steal focus");
    assert.ok(preloadSurface.href.startsWith(`${runtime.origin}/`));

    // Confirm onServiceStatus reports ready and isolated settings storage persists theme/prefs while enforcing its allowlist.
    const bridgeRoundtrip = await cdp.evaluate(`(() => {
      let status = null;
      const off = window.kinoDesktop.onServiceStatus((value) => { status = value; });
      off();
      window.kinoDesktop.storage.setItem("kino-last-project", "smoke-project");
      const readBack = window.kinoDesktop.storage.getItem("kino-last-project");
      window.kinoDesktop.storage.removeItem("kino-last-project");
      window.kinoDesktop.storage.setItem("kino-dashboard.theme", "light");
      const themeReadBack = window.kinoDesktop.storage.getItem("kino-dashboard.theme");
      window.kinoDesktop.storage.setItem("kino-dashboard.history", "closed");
      const historyReadBack = window.kinoDesktop.storage.getItem("kino-dashboard.history");
      window.kinoDesktop.storage.removeItem("kino-dashboard.history");
      let disallowedBlocked = false;
      try { window.kinoDesktop.storage.setItem("smoke.disallowed", "nope"); } catch { disallowedBlocked = true; }
      const apiPopup = window.open("/api/health", "_blank");
      const renderFilePopup = window.open("/api/dashboard/renders/R1/file", "_blank");
      return { status, readBack, themeReadBack, historyReadBack, disallowedBlocked, apiPopupBlocked: apiPopup === null, renderFilePopupBlocked: renderFilePopup === null };
    })()`);
    assert.equal(bridgeRoundtrip.status, "ready");
    assert.equal(bridgeRoundtrip.readBack, "smoke-project");
    assert.equal(bridgeRoundtrip.themeReadBack, "light", "kino-dashboard.theme must persist across IPC bridge");
    assert.equal(bridgeRoundtrip.historyReadBack, "closed", "dashboard UI prefs must persist across IPC bridge");
    assert.equal(bridgeRoundtrip.disallowedBlocked, true);
    assert.equal(bridgeRoundtrip.apiPopupBlocked, true, "window.open on /api/... must be denied");
    assert.equal(bridgeRoundtrip.renderFilePopupBlocked, true, "window.open on finished render /api/.../file must be denied");

    // Confirm updates bridge reports offline disabled state in test mode and persists autoCheck preference.
    const updateRoundtrip = await cdp.evaluate(`(async () => {
      const initial = window.kinoDesktop.updates.getState();
      const offResult = await window.kinoDesktop.updates.setAutoCheck(false);
      const afterOff = window.kinoDesktop.updates.getState();
      const onResult = await window.kinoDesktop.updates.setAutoCheck(true);
      const afterOn = window.kinoDesktop.updates.getState();
      return { initial, offOk: offResult.ok, afterOff, onOk: onResult.ok, afterOn };
    })()`);
    assert.equal(updateRoundtrip.initial.status, "disabled");
    assert.equal(updateRoundtrip.initial.canCheck, false);
    assert.equal(updateRoundtrip.offOk, true);
    assert.equal(updateRoundtrip.afterOff.autoCheck, false);
    assert.equal(updateRoundtrip.onOk, true);
    assert.equal(updateRoundtrip.afterOn.autoCheck, true);

    // 4. Prove real IPC copyText -> desktop/main.mjs -> desktop/clipboard.mjs -> temp file sink.
    const smokeShareUrl = "http://127.0.0.1:12345/?project=smoke#share=ok";
    const copyResult = await cdp.evaluate(`window.kinoDesktop.copyText(${JSON.stringify(smokeShareUrl)})`);
    assert.deepEqual(copyResult, { ok: true }, "window.kinoDesktop.copyText must succeed");
    assert.equal(await readFile(clipboardFile, "utf8"), smokeShareUrl, "file-backed clipboard sink must contain exact copied text");

    const invalidCopy = await cdp.evaluate(`window.kinoDesktop.copyText("")`);
    assert.equal(invalidCopy.ok, false, "empty clipboard copy must be rejected");
    assert.equal(await readFile(clipboardFile, "utf8"), smokeShareUrl, "rejected copy must leave clipboard sink unchanged");

    // 5. Verify desktopSession permissions without touching the user's real OS clipboard.
    const permissions = await cdp.evaluate(`(async () => {
      const query = async (name) => {
        try { return (await navigator.permissions.query({ name })).state; }
        catch (error) { return "error:" + error.name; }
      };
      const notificationRequest = await Notification.requestPermission();
      let readRejected = false;
      try { await navigator.clipboard.readText(); } catch { readRejected = true; }
      return {
        clipboardWrite: await query("clipboard-write"),
        clipboardRead: await query("clipboard-read"),
        notifications: await query("notifications"),
        notificationRequest,
        camera: await query("camera"),
        microphone: await query("microphone"),
        geolocation: await query("geolocation"),
        readRejected,
      };
    })()`, { userGesture: true });

    assert.equal(permissions.clipboardWrite, "granted", "local origin must allow clipboard-write");
    assert.equal(permissions.notifications, "granted", "local origin must allow notifications");
    assert.equal(permissions.notificationRequest, "granted", "Notification.requestPermission() must resolve granted on local origin");
    assert.equal(permissions.clipboardRead, "denied", "clipboard-read must remain denied");
    assert.equal(permissions.camera, "denied", "camera must remain denied");
    assert.equal(permissions.microphone, "denied", "microphone must remain denied");
    assert.equal(permissions.geolocation, "denied", "geolocation must remain denied");
    assert.equal(permissions.readRejected, true, "navigator.clipboard.readText() must be rejected");

    // 6. Verify zero uncaught page errors or unexpected console errors on boot.
    const unexpectedPageErrors = pageErrorLines.filter((line) => (
      hasBuiltClient || !line.includes("status of 503")
    ));
    assert.deepEqual(cdp.exceptions, [], `Uncaught page exceptions: ${cdp.exceptions.join("; ")}`);
    assert.deepEqual(cdp.consoleErrors, [], `CDP console errors: ${cdp.consoleErrors.join("; ")}`);
    assert.deepEqual(unexpectedPageErrors, [], `Boot console errors: ${unexpectedPageErrors.join("; ")}`);

    // 7. Send SIGTERM and confirm clean shutdown within 5 s with no surviving child service.
    cdp.close();
    cdp = null;
    child.kill("SIGTERM");
    const exited = await waitForExit(child, 5000);
    assert.ok(
      exited.code === 0 || exited.signal === "SIGTERM",
      `Expected clean exit (code 0 or SIGTERM), got code=${exited.code} signal=${exited.signal}\n${stderr}`,
    );
    assert.equal(existsSync(runtimeFile), false, "runtime.json must be removed on clean exit");

    // Confirm the utilityProcess local server stopped and is no longer accepting connections.
    const serviceClosed = await waitFor(async () => {
      try {
        await fetch(`${runtime.origin}/api/health`, { signal: AbortSignal.timeout(400) });
        return false;
      } catch {
        return true;
      }
    }, { timeout: 2000, interval: 50, what: "local service port to close" });
    assert.equal(serviceClosed, true, "local service must not survive Electron exit");
  } finally {
    cdp?.close();
    if (child.exitCode === null && child.signalCode === null) {
      child.kill("SIGTERM");
      try {
        await waitForExit(child, 5000);
      } catch {
        child.kill("SIGKILL");
        await waitForExit(child, 2000).catch(() => {});
      }
    }
    await rm(tempDir, { recursive: true, force: true, maxRetries: 5 });
  }
});
