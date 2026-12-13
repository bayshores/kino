import { app, BrowserWindow, clipboard, dialog, ipcMain, Menu, nativeImage, nativeTheme, session, shell, utilityProcess } from "electron";
import { randomBytes, randomUUID } from "node:crypto";
import { mkdir, rename, writeFile } from "node:fs/promises";
import { existsSync, readFileSync, unlinkSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createDesktopSettings } from "./settings.mjs";
import { isEditorUrl, serviceRequestAllowed } from "./navigation.mjs";
import { installEditCommands } from "./edit-commands.mjs";
import { allowDesktopPermission, createFileClipboard, installClipboard } from "./clipboard.mjs";
import { installOpenSource } from "./open-source.mjs";
import { installAgentConnect } from "./agent-connect.mjs";
import { outsideShell, revealRender, underAutomation } from "./outside.mjs";
import { installGpuFallback, keepGpuAfterLosses } from "./gpu-fallback.mjs";
import { installUpdater } from "./updater.mjs";
import { desktopLinkUrl, parseDesktopLink } from "../engine/shareUrls.js";
import { SCRIPT_FRAME_PATH } from "../engine/scriptLayer.js";
import { createRestartPolicy, ownerSessionCookie, restartPort, relocatedEditorUrl } from "./service-restart.mjs";
import { askAfterServiceStopped, askWhenWindowDoesNotAnswer } from "./dialogs.mjs";
import { appMenuTemplate } from "./menu.mjs";
import { mcpLaunch } from "./mcp-launch.mjs";
import rasterWorker from "./raster-worker.cjs";
import scriptWorker from "./script-worker.cjs";

// A packaged executable also hosts isolated export workers. Dispatch before the
// editor's single-instance lock and standard user-data settings are touched.
if (process.argv.includes("--kino-raster-worker")) {
  // Electron completes this ES module before emitting ready. Waiting for the
  // worker here would wait on app.whenReady() while preventing that event.
  void rasterWorker.runRasterWorker().catch(error => {
    process.stderr.write(`kino export worker: ${String(error.message).slice(0, 500)}\n`);
    app.exit(1);
  });
} else if (process.argv.includes("--kino-script-worker")) {
  // The same for the worker that runs script layers' drawing modules (backend/script-frames.mjs).
  void scriptWorker.runScriptWorker().catch(error => {
    process.stderr.write(`kino script worker: ${String(error.message).slice(0, 500)}\n`);
    app.exit(1);
  });
} else {
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
app.setName("kino");
keepGpuAfterLosses({ app });
const support = app.getPath("userData");
const runtimeFile = path.join(support, "runtime.json");

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  let service;
  let updater = null;
  let serviceExit = Promise.resolve();
  let origin;
  let desktopSession;
  let stopping = false;
  let quitting = false;
  let serviceStatus = "reconnecting", serviceEnvironment, ownerToken, restartTask;
  let networkOrigin = null;
  const restartPolicy = createRestartPolicy();
  const instanceId = randomUUID();
  const windows = new Set();
  const saveRequests = new Map();
  const reloadRequests = new Map();
  const windowIds = new Map();
  const windowLocations = new Map();
  const closing = new Set();
  const approvedClose = new Set();
  const preload = path.join(root, "desktop/preload.cjs");
  const bootFile = path.join(root, "desktop/boot.html");
  const bootFileUrl = pathToFileURL(bootFile).href;
  let bootWindow = null;
  let bootTask = null;
  let bootState = { state: "starting", message: "Starting kino", detail: "" };
  // Under automation (Playwright, a recorder's temporary profile) nothing opens outside the app.
  const automated = underAutomation({ argv: process.argv, env: process.env, hasSwitch: (name) => app.commandLine.hasSwitch(name) });
  // Isolated desktop-shell tests keep windows hidden, unfocusable, muted and free of OS dialogs.
  const desktopTest = automated && process.env.KINO_DESKTOP_TEST === "1";
  if (desktopTest) {
    app.commandLine.appendSwitch("disable-audio-output");
    for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => { app.quit(); });
  }
  // On a Mac, kino's top line is the title bar: no system title, the traffic lights sit on the
  // left of the top line (the page keeps room for them and makes the line drag the window).
  const macTitleBar = process.platform === "darwin" ? { titleBarStyle: "hidden", trafficLightPosition: { x: 18, y: 19 } } : {};
  // A window's color before its page has drawn: the page color of the kept theme (dashboard.css
  // --bg0), else of the system's, so a light window does not open dark for a moment.
  const PAGE_COLORS = { dark: "#0a0a0a", light: "#f4f2ec" };
  let keptTheme = () => null;
  const activeTheme = () => {
    const stored = keptTheme();
    return PAGE_COLORS[stored] ? stored : (nativeTheme.shouldUseDarkColors ? "dark" : "light");
  };
  const pageColor = () => PAGE_COLORS[activeTheme()];
  const pendingLinks = [];
  let linksReady = false, openingLink = Promise.resolve();

  function queueLink(value) {
    if (!parseDesktopLink(value)) return false;
    if (!linksReady) {
      if (pendingLinks.length < 10 && !pendingLinks.includes(value)) pendingLinks.push(value);
      return true;
    }
    openingLink = openingLink.catch(() => {}).then(async () => {
      if (stopping || quitting) return;
      const destination = desktopLinkUrl(value, origin);
      if (!destination) return;
      const target = new URL(destination);
      // A capability window stays separate from an owner's window. A launch URL
      // cannot borrow the app's owner cookie, even if it guesses a local file ID.
      const window = [...windows].find((candidate) => {
        if (candidate.isDestroyed()) return false;
        try {
          const current = new URL(candidate.webContents.getURL());
          return current.origin === origin && current.searchParams.get("project") === target.searchParams.get("project") &&
            current.hash === target.hash;
        } catch { return false; }
      });
      if (!window) { openEditor(destination); return; }
      if (!desktopTest) {
        if (window.isMinimized()) window.restore();
        window.show(); window.focus();
      }
      if (window.webContents.getURL() === destination || !await readyToLeave(window, "link") || window.isDestroyed()) return;
      await window.loadURL(destination);
    }).catch(() => {
      if (!desktopTest) dialog.showErrorBox("kino could not open the link", "Reopen the file link after kino has finished starting.");
    });
    return true;
  }
  // macOS can deliver a cold-start URL before ready or any async initialization.
  // A bare kino://open (the chat preview's button) carries no file: it only brings kino forward.
  app.on("open-url", (event, value) => { event.preventDefault(); if (!queueLink(value) && value === "kino://open") bringForward(); });
  for (const value of process.argv) if (value.startsWith("kino:")) queueLink(value);

  function isBootUrl(url) {
    return typeof url === "string" && (url === bootFileUrl || url.startsWith(`${bootFileUrl}?`));
  }

  function isBootSender(event) {
    return [...windows].some((window) => window.webContents === event.sender) &&
      event.senderFrame === event.sender.mainFrame &&
      isBootUrl(event.senderFrame?.url);
  }

  function trustedSender(event) {
    return Boolean(origin) &&
      [...windows].some((window) => window.webContents === event.sender) &&
      event.senderFrame === event.sender.mainFrame &&
      event.senderFrame?.url.startsWith(`${origin}/`);
  }

  function sendBootState(next) {
    bootState = next;
    for (const window of windows) {
      if (!window.isDestroyed() && isBootUrl(window.webContents.getURL())) {
        window.webContents.send("kino:boot-state", bootState);
      }
    }
  }

  function triggerManualRestart() {
    // A running service is stopped first and its exit starts the restart, which still counts
    // as one the person asked for, so it goes ahead after the automatic tries are used up.
    if (serviceStatus === "ready") { restartPolicy.personAsked(); service?.kill(); }
    else if (origin) restartService({ manual: true });
    else if (bootState.state === "failed") void bootService();
  }

  ipcMain.on("kino:boot-state", (event) => {
    const window = BrowserWindow.fromWebContents(event.sender);
    event.returnValue = isBootSender(event) ? {
      ...bootState,
      insetTitleBar: Boolean(macTitleBar.titleBarStyle),
      fullScreen: Boolean(window?.isFullScreen()),
    } : null;
  });
  ipcMain.handle("kino:boot-retry", (event) => {
    if (!isBootSender(event) || stopping || quitting) {
      return { ok: false, error: "This request is not allowed." };
    }
    void bootService();
    return { ok: true };
  });
  ipcMain.handle("kino:restart-service", (event) => {
    if (!trustedSender(event) || stopping || quitting) {
      return { ok: false, error: "This request is not allowed." };
    }
    triggerManualRestart();
    return { ok: true };
  });
  installEditCommands({ ipcMain, trustedSender, isClosing: () => stopping || quitting });
  const clipboardSink = desktopTest && process.env.KINO_TEST_CLIPBOARD_FILE
    ? createFileClipboard(process.env.KINO_TEST_CLIPBOARD_FILE)
    : clipboard;
  installClipboard({ ipcMain, clipboard: clipboardSink, trustedSender, isClosing: () => stopping || quitting });
  const outside = outsideShell(shell, automated);
  installOpenSource({ ipcMain, shell: outside, trustedSender, isClosing: () => stopping || quitting });
  const claudeBundle = app.isPackaged ? path.join(process.resourcesPath, "kino.mcpb") : path.join(root, "release/kino.mcpb");
  installAgentConnect({
    ipcMain,
    shell: outside,
    trustedSender,
    isClosing: () => stopping || quitting,
    bundle: claudeBundle,
    scriptDir: path.join(support, "sign-in"),
  });
  // A finished render's "Open" (frontend/dashboard/live.jsx): shown in Finder; its file comes from the local service.
  ipcMain.handle("kino:reveal-render", (event, id) => revealRender({ shell: outside, trusted: trustedSender(event) && !stopping && !quitting, id, exists: existsSync,
    where: async (job) => {
      const response = await fetch(`${origin}/api/dashboard/renders/${encodeURIComponent(job)}/where`, { headers: { "X-Kino-Owner": ownerToken }, signal: AbortSignal.timeout(5000) });
      return response.ok ? (await response.json()).path : null;
    } }));
  // Settings -> Appearance: native folder picker for installing a local Stage Theme pack.
  ipcMain.handle("kino:pick-stage-theme-folder", async (event) => {
    if (!trustedSender(event) || stopping || quitting || desktopTest) return { canceled: true, path: null };
    const window = BrowserWindow.fromWebContents(event.sender);
    const result = await dialog.showOpenDialog(window ?? undefined, {
      title: "Choose a stage theme folder",
      properties: ["openDirectory"],
    });
    if (result.canceled || !result.filePaths?.length) return { canceled: true, path: null };
    return { canceled: false, path: result.filePaths[0] };
  });
  // GPU drawing turned off after the GPU process quit: the dashboard says so and offers a restart.
  installGpuFallback({ app, ipcMain, trustedSender, windows, isClosing: () => stopping || quitting });
  ipcMain.on("kino:window-state", (event) => {
    const window = BrowserWindow.fromWebContents(event.sender);
    event.returnValue = trustedSender(event) ? {
      windowId: windowIds.get(event.sender.id), status: serviceStatus,
      insetTitleBar: Boolean(macTitleBar.titleBarStyle), fullScreen: Boolean(window?.isFullScreen()),
    } : null;
  });
  // The dashboard's count of things that need you (plan §5.13), on the Dock icon.
  ipcMain.on("kino:set-badge", (event, count) => {
    if (!trustedSender(event)) return;
    const value = Number.isSafeInteger(count) && count > 0 && count < 1000 ? count : 0;
    if (!desktopTest) app.setBadgeCount?.(value);
  });
  ipcMain.on("kino:checkpointed-before-reload", (event, result) => {
    if (!trustedSender(event)) return;
    const request = reloadRequests.get(event.sender.id);
    if (request?.id === result?.requestId) request.finish(result.retained === true);
  });

  function announceService(state) {
    serviceStatus = state;
    for (const window of windows) if (!window.isDestroyed()) window.webContents.send("kino:service-status", state);
  }

  function checkpoint(window) {
    const url = window.isDestroyed() ? "" : window.webContents.getURL();
    if (window.isDestroyed() || !url || url === "about:blank" || isBootUrl(url)) return Promise.resolve(true);
    const contents = window.webContents, id = randomUUID();
    return new Promise((resolve) => {
      const timeout = setTimeout(() => finish(false), 5000);
      const finish = (retained) => { clearTimeout(timeout); reloadRequests.delete(contents.id); resolve(retained); };
      reloadRequests.set(contents.id, { id, finish });
      contents.send("kino:checkpoint-before-reload", id);
    });
  }

  ipcMain.on("kino:saved-before-close", (event, result) => {
    if (!trustedSender(event)) return;
    const request = saveRequests.get(event.sender.id);
    if (request && request.id === result?.requestId) request.finish(result.saved === true);
  });

  function requestSave(window) {
    const url = window.isDestroyed() ? "" : window.webContents.getURL();
    if (window.isDestroyed() || !url || url === "about:blank" || isBootUrl(url)) return Promise.resolve(true);
    const contents = window.webContents;
    if (saveRequests.has(contents.id)) return saveRequests.get(contents.id).promise;
    const id = randomUUID();
    let finish;
    const promise = new Promise((resolve) => {
      const timeout = setTimeout(() => finish(false), desktopTest ? 1000 : 15000);
      finish = (saved) => {
        clearTimeout(timeout);
        saveRequests.delete(contents.id);
        resolve(saved);
      };
    });
    saveRequests.set(contents.id, { id, promise, finish });
    contents.send("kino:save-before-close", id);
    return promise;
  }

  // Asks the page before a window closes, quits, reloads or opens a link (`action`). The page
  // answers at once: it keeps no unsaved work, because the local service saves each project. A
  // page that does not answer in 15 s is busy or stuck, and the person chooses: go ahead or wait.
  async function readyToLeave(window, action) {
    if (await requestSave(window)) return true;
    if (window.isDestroyed() || desktopTest) return true;
    window.show();
    return askWhenWindowDoesNotAnswer(dialog, window, action);
  }

  function protectWindow(window) {
    windows.add(window);
    if (desktopTest) {
      window.webContents.setAudioMuted(true);
      window.setFocusable(false);
      window.blur();
    }
    // A crashed or frozen page always goes to the log; with KINO_LOG_CONSOLE=1 the page's console
    // warnings and errors do too (for watching the app while it is in alpha).
    let lastCrashAt = 0;
    let crashReloads = 0;
    window.webContents.on("render-process-gone", (_event, details) => {
      process.stderr.write(`[kino page] gone: ${details.reason} (exit ${details.exitCode})\n`);
      if (stopping || quitting || window.isDestroyed() || details.reason === "clean-exit") return;
      const now = Date.now();
      if (now - lastCrashAt > 30_000) crashReloads = 0;
      lastCrashAt = now;
      const destination = windowLocations.get(window)?.url || origin;
      if (crashReloads < 1 && destination) {
        crashReloads += 1;
        void window.loadURL(destination).catch(() => {});
        return;
      }
      if (desktopTest) {
        approvedClose.add(window);
        window.close();
        return;
      }
      void dialog.showMessageBox(window, {
        type: "error",
        title: "kino window stopped",
        message: "This kino window closed unexpectedly.",
        detail: "Your projects are saved on this Mac by the local kino service. Reload the window to try again, or close it.",
        buttons: ["Reload window", "Close window"],
        defaultId: 0,
        cancelId: 1,
      }).then(({ response }) => {
        if (window.isDestroyed()) return;
        if (response === 0 && destination) {
          crashReloads = 0;
          lastCrashAt = Date.now();
          void window.loadURL(destination).catch(() => {});
        } else {
          approvedClose.add(window);
          window.close();
        }
      }).catch(() => {});
    });
    window.on("unresponsive", () => process.stderr.write("[kino page] not responding\n"));
    window.on("responsive", () => process.stderr.write("[kino page] responding again\n"));
    if (process.env.KINO_LOG_CONSOLE === "1") {
      window.webContents.on("console-message", (event) => {
        if (event.level !== "warning" && event.level !== "error") return;
        const where = event.sourceId ? ` (${String(event.sourceId).split("/").pop()}:${event.lineNumber})` : "";
        process.stderr.write(`[kino page ${event.level}] ${event.message}${where}\n`);
      });
    }
    // Full screen hides the traffic lights, so the page drops the room it keeps for them.
    for (const [name, full] of [["enter-full-screen", true], ["leave-full-screen", false]])
      window.on(name, () => { if (!window.isDestroyed()) window.webContents.send("kino:full-screen", full); });
    windowIds.set(window.webContents.id, randomUUID());
    windowLocations.set(window, { url: origin, frozen: false, reload: false });
    const contentsId = window.webContents.id;
    window.on("closed", () => {
      windows.delete(window);
      closing.delete(window);
      approvedClose.delete(window);
      windowIds.delete(contentsId);
      windowLocations.delete(window);
      reloadRequests.get(contentsId)?.finish(true);
      saveRequests.get(contentsId)?.finish(true);
    });
    window.on("close", (event) => {
      if (stopping || approvedClose.delete(window)) return;
      event.preventDefault();
      if (closing.has(window) || quitting) return;
      closing.add(window);
      readyToLeave(window, "close").then((ready) => {
        if (ready && !window.isDestroyed()) { approvedClose.add(window); window.close(); }
      }).finally(() => closing.delete(window));
    });
    window.webContents.on("will-prevent-unload", () => { stopping = false; });
    const rememberLocation = () => {
      const url = window.webContents.getURL(), location = windowLocations.get(window);
      if (location && url !== "about:blank" && isEditorUrl(url, origin)) location.url = url;
    };
    window.webContents.on("did-navigate-in-page", rememberLocation);
    window.webContents.on("did-finish-load", () => {
      rememberLocation();
      const location = windowLocations.get(window);
      if (location && !location.reload && isEditorUrl(window.webContents.getURL(), origin)) location.frozen = false;
    });
    // A dropped file the page does not take would otherwise load as a file:// page.
    window.webContents.on("will-navigate", (event, url) => {
      if (!isEditorUrl(url, origin)) event.preventDefault();
    });
    window.webContents.setWindowOpenHandler(({ url }) => {
      if (!isEditorUrl(url, origin)) return { action: "deny" };
      return { action: "allow", overrideBrowserWindowOptions: {
        width: 1280, height: 840, backgroundColor: pageColor(), ...macTitleBar,
        ...(desktopTest ? { show: false, focusable: false } : {}),
        webPreferences: { session: desktopSession, preload, nodeIntegration: false, contextIsolation: true, sandbox: true },
      } };
    });
    window.webContents.on("did-create-window", protectWindow);
  }

  function openBootWindow() {
    if (bootWindow && !bootWindow.isDestroyed()) return bootWindow;
    const theme = activeTheme();
    const window = new BrowserWindow({
      title: "kino", width: 1440, height: 960, minWidth: 760, minHeight: 560,
      show: false, ...(desktopTest ? { focusable: false } : {}),
      backgroundColor: PAGE_COLORS[theme], ...macTitleBar,
      webPreferences: { session: desktopSession, preload, nodeIntegration: false, contextIsolation: true, sandbox: true },
    });
    bootWindow = window;
    window.on("closed", () => { if (bootWindow === window) bootWindow = null; });
    protectWindow(window);
    if (!desktopTest) window.once("ready-to-show", () => window.show());
    window.loadFile(bootFile, { query: { theme } }).catch(() => {
      if (desktopTest) process.stderr.write("[kino page] failed to load boot shell\n");
    });
    return window;
  }

  function openEditor(destination = origin) {
    const window = new BrowserWindow({
      title: "kino", width: 1440, height: 960, minWidth: 760, minHeight: 560,
      show: false, ...(desktopTest ? { focusable: false } : {}),
      backgroundColor: pageColor(), ...macTitleBar,
      webPreferences: { session: desktopSession, preload, nodeIntegration: false, contextIsolation: true, sandbox: true },
    });
    protectWindow(window);
    if (!desktopTest) window.once("ready-to-show", () => window.show());
    window.loadURL(destination).catch(() => {
      if (desktopTest) process.stderr.write(`[kino page] failed to load ${destination}\n`);
      else dialog.showErrorBox("kino could not open", "The local kino page could not be loaded. Reopen kino to try again.");
    });
    return window;
  }

  function launchService(port) {
    const child = utilityProcess.fork(path.join(root, "backend/index.mjs"), [], {
      serviceName: "kino renderer", stdio: "pipe",
      env: { ...serviceEnvironment, MOTION_API_PORT: String(port) },
    });
    service = child;
    let resolveServiceExit;
    serviceExit = new Promise((resolve) => { resolveServiceExit = resolve; });
    child.stdout?.on("data", () => {});
    child.stderr?.on("data", (chunk) => process.stderr.write(chunk));
    let ready = false, exited = false;
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => {
        child.kill();
        reject(new Error("The local renderer did not start in time."));
      }, 20000);
      child.on("message", (message) => {
        if (message?.type === "kino-startup-error") {
          clearTimeout(timeout);
          reject(Object.assign(new Error("The local renderer could not start."), { code: message.code }));
          return;
        }
        if (ready || message?.type !== "kino-ready" || message.host !== "127.0.0.1" ||
            !Number.isInteger(message.port) || message.port < 1 || message.port > 65535) return;
        clearTimeout(timeout);
        ready = true;
        resolve({ origin: `http://127.0.0.1:${message.port}`, exited: () => exited });
      });
      child.once("exit", (code) => {
        exited = true;
        resolveServiceExit();
        clearTimeout(timeout);
        if (!ready) reject(new Error(`The local renderer exited (${code}).`));
        // An exit from View > Restart local service was marked with restartPolicy.personAsked().
        else if (service === child && !stopping && serviceStatus === "ready") restartService();
      });
    });
  }

  async function configureService(nextOrigin) {
    desktopSession.webRequest.onHeadersReceived({ urls: [`${nextOrigin}/*`] }, (details, callback) => callback(
      // A script layer's sandboxed frame keeps its own, stricter policy (backend/script-frame-page.mjs).
      new URL(details.url).pathname === SCRIPT_FRAME_PATH ? { responseHeaders: details.responseHeaders } : {
      responseHeaders: { ...details.responseHeaders, "Content-Security-Policy": [
        `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' ${nextOrigin.replace('http:', 'ws:')}; worker-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'self'`,
      ] },
    }));
    // The new process has a new local cookie session even when its port is unchanged.
    const response = await fetch(`${nextOrigin}/api/session`, { method: "POST", headers: { "X-Kino-Owner": ownerToken }, signal: AbortSignal.timeout(15000) });
    const cookie = ownerSessionCookie(response);
    await desktopSession.cookies.set({ url: nextOrigin, name: "kino_owner", value: cookie, httpOnly: true, sameSite: "strict", path: "/" });
    const temporary = `${runtimeFile}.${instanceId}.tmp`;
    await writeFile(temporary, JSON.stringify({ version: 1, instanceId, origin: nextOrigin, ownerToken, pid: process.pid }), { mode: 0o600 });
    await rename(temporary, runtimeFile);
  }

  // `manual`: the person asked for it, so the first try goes ahead even after the automatic
  // tries used up their limit (service-restart.mjs createRestartPolicy).
  function restartService({ manual = false } = {}) {
    if (stopping || restartTask) return restartTask;
    linksReady = false;
    networkOrigin = null;
    announceService("reconnecting");
    restartTask = (async () => {
      let manualTry = manual;
      while (!stopping && restartPolicy.claim({ manual: manualTry })) {
        manualTry = false;
        const previousOrigin = origin;
        const previousPort = Number(new URL(previousOrigin).port);
        try {
          let ready;
          try { ready = await launchService(restartPort(previousPort)); }
          catch (error) {
            if (error.code !== "EADDRINUSE") throw error;
            ready = await launchService(restartPort(previousPort, true));
          }
          await configureService(ready.origin);
          if (ready.exited()) throw new Error("The local renderer stopped during restart.");
          networkOrigin = ready.origin;
          const reloads = [];
          for (const window of windows) {
            if (window.isDestroyed()) continue;
            const location = windowLocations.get(window);
            if (!location?.url) continue;
            const from = new URL(location.url).origin;
            if (from === ready.origin && !location.reload) continue;
            if (!location.frozen) {
              if (!await checkpoint(window)) throw new Error("An open window could not keep its local recovery copy.");
              location.frozen = true;
            }
            const destination = relocatedEditorUrl(location.url, from, ready.origin);
            if (!destination) throw new Error("An open file could not be reconnected.");
            reloads.push({ window, location, destination });
          }
          origin = ready.origin;
          await Promise.all(reloads.map(async ({ window, location, destination }) => {
            if (window.isDestroyed()) return;
            location.reload = true;
            location.url = destination;
            try { await window.loadURL(destination); location.reload = false; location.frozen = false; }
            catch (error) { if (!window.isDestroyed()) throw error; }
          }));
          if (ready.exited()) throw new Error("The local renderer stopped during restart.");
          announceService("ready");
          linksReady = true;
          for (const link of pendingLinks.splice(0)) queueLink(link);
          return;
        } catch {
          networkOrigin = null;
          service?.kill();
          if (!stopping && restartPolicy.remaining()) await new Promise((resolve) => setTimeout(resolve, 1000));
        }
      }
      if (!stopping) {
        announceService("failed");
        if (desktopTest) { app.quit(); return; }
        // The windows stay open and say the service stopped (frontend/useViewerDocument.js). The
        // projects were saved by the service as they changed; the person picks what happens next.
        void askAfterServiceStopped(dialog).then((choice) => {
          if (stopping) return;
          if (choice === "restart" && serviceStatus === "failed") restartService({ manual: true });
          else if (choice === "quit") app.quit();
        });
      }
    })().finally(() => { restartTask = null; });
    return restartTask;
  }

  function bootDiagnostics(error) {
    const lines = [
      error?.message || String(error || "Unknown startup error."),
      ...(error?.code ? [`Code: ${error.code}`] : []),
      `Version: kino ${app.getVersion()} (Electron ${process.versions.electron}, ${process.platform} ${process.arch})`,
      `Data folder: ${serviceEnvironment?.MOTION_DATA_DIR || support}`,
    ];
    return lines.join("\n");
  }

  function bootService() {
    if (stopping || quitting) return Promise.resolve();
    if (bootTask) return bootTask;
    sendBootState({ state: "starting", message: "Starting kino", detail: "" });
    bootTask = (async () => {
      try {
        const ready = await launchService(0);
        origin = ready.origin;
        await configureService(origin);
        if (ready.exited()) throw new Error("The local renderer stopped during startup.");
        networkOrigin = origin;
        announceService("ready");
        linksReady = true;

        const links = pendingLinks.splice(0);
        const target = bootWindow && !bootWindow.isDestroyed() ? bootWindow : null;
        bootWindow = null;

        if (links.length) {
          const firstDestination = desktopLinkUrl(links[0], origin);
          if (target && firstDestination) {
            const location = windowLocations.get(target);
            if (location) location.url = firstDestination;
            void target.loadURL(firstDestination).catch(() => {
              if (desktopTest) process.stderr.write(`[kino page] failed to load ${firstDestination}\n`);
              else dialog.showErrorBox("kino could not open", "The local kino page could not be loaded. Reopen kino to try again.");
            });
            for (const link of links.slice(1)) queueLink(link);
          } else {
            if (target && !target.isDestroyed()) { approvedClose.add(target); target.close(); }
            for (const link of links) queueLink(link);
          }
        } else if (target) {
          const location = windowLocations.get(target);
          if (location) location.url = origin;
          void target.loadURL(origin).catch(() => {
            if (desktopTest) process.stderr.write(`[kino page] failed to load ${origin}\n`);
            else dialog.showErrorBox("kino could not open", "The local kino page could not be loaded. Reopen kino to try again.");
          });
        } else if (!windows.size) {
          openEditor();
        }
      } catch (error) {
        networkOrigin = null;
        origin = undefined;
        service?.kill();
        if (desktopTest) {
          process.stderr.write(`kino could not start: ${error?.message || error}\n`);
          stopping = true;
          app.quit();
          return;
        }
        const target = openBootWindow();
        const failedState = {
          state: "failed",
          message: String(error?.message || "The local service did not start."),
          detail: bootDiagnostics(error),
        };
        sendBootState(failedState);
        target.webContents.once("did-finish-load", () => {
          if (!target.isDestroyed() && isBootUrl(target.webContents.getURL()) && bootState.state === "failed") {
            target.webContents.send("kino:boot-state", bootState);
          }
        });
      }
    })().finally(() => { bootTask = null; });
    return bootTask;
  }

  async function start() {
    await app.whenReady();
    if (desktopTest) app.dock?.hide();
    if (app.isPackaged && !desktopTest) app.setAsDefaultProtocolClient("kino");
    // The packaged app gets its Dock icon from assets/kino-icon.icns; `npm run desktop` would
    // otherwise show Electron's default icon.
    else if (!desktopTest) app.dock?.setIcon(nativeImage.createFromPath(path.join(root, "assets/kino-icon.png")));
    await mkdir(support, { recursive: true, mode: 0o700 });
    const dataRoot = process.env.MOTION_DATA_DIR || path.join(support, "data");
    const settings = createDesktopSettings(path.join(support, "settings"));
    updater = installUpdater({
      ipcMain,
      trustedSender,
      windows,
      settings,
      dialog,
      isPackaged: app.isPackaged,
      disabled: automated || process.env.KINO_DISABLE_UPDATE === "1",
      currentVersion: app.getVersion(),
      isClosing: () => stopping || quitting,
      beforeInstall: async () => {
        if (stopping || quitting) return false;
        quitting = true;
        try {
          for (const window of windows) if (!await readyToLeave(window, "quit")) return false;
          stopping = true;
          await stopServiceGracefully(2500);
          return true;
        } finally {
          quitting = false;
        }
      },
    });
    keptTheme = () => { try { return settings.getItem("kino-dashboard.theme"); } catch { return null; } };
    ipcMain.on("kino:setting", (event, request) => {
      // No filesystem paths, owner credential, or general-purpose IPC are exposed
      // to the renderer. Child frames and other origins cannot access this store.
      if (!trustedSender(event)) { event.returnValue = { ok: false }; return; }
      try {
        let value;
        if (request?.action === "get") value = settings.getItem(request.key);
        else if (request?.action === "set") {
          settings.setItem(request.key, request.value);
          // The theme changed: every window's own color follows (seen while a page loads or resizes).
          if (request.key === "kino-dashboard.theme") for (const window of BrowserWindow.getAllWindows()) window.setBackgroundColor(pageColor());
        }
        else if (request?.action === "remove") settings.removeItem(request.key);
        else if (request?.action === "keys") value = settings.keys(request.key);
        else throw new Error("Unsupported operation.");
        event.returnValue = { ok: true, value };
      } catch { event.returnValue = { ok: false }; }
    });
    const executable = (name) => {
      const configured = process.env[`KINO_${name.toUpperCase()}`];
      if (configured) return configured;
      const candidates = [path.join(process.resourcesPath, "bin", name), `/opt/homebrew/bin/${name}`, `/usr/local/bin/${name}`];
      return candidates.find((candidate) => existsSync(candidate)) || name;
    };
    // Apple voice isolation (isolate_voice, backend/voice/isolate.mjs) runs the kino-voice helper
    // bundled beside FFmpeg. The DPDFNet voice model goes in <dataRoot>/models (backend/index.mjs).
    const voiceHelper = [process.env.KINO_VOICE_HELPER, path.join(process.resourcesPath, "bin", "kino-voice")]
      .find((candidate) => candidate && existsSync(candidate));
    // Subject cut-out (cut_out, backend/cutout/cutout.mjs) runs the kino-cutout helper (Apple Vision).
    const cutoutHelper = [process.env.KINO_CUTOUT_HELPER, path.join(process.resourcesPath, "bin", "kino-cutout")]
      .find((candidate) => candidate && existsSync(candidate));
    // Inspire's fingerprint and check's reference_drift (backend/measure) run kino-measure (Apple Vision).
    const measureHelper = [process.env.KINO_MEASURE_HELPER, path.join(process.resourcesPath, "bin", "kino-measure")]
      .find((candidate) => candidate && existsSync(candidate));
    ownerToken = randomBytes(32).toString("hex");
    const mcp = mcpLaunch({ execPath: process.execPath, root, runtimeFile });
    serviceEnvironment = { ...process.env, MOTION_HOST: "127.0.0.1", MOTION_DATA_DIR: dataRoot,
      KINO_PUBLIC_URL: "", KINO_OWNER_TOKEN: ownerToken, KINO_DESKTOP: "1",
      KINO_FFMPEG: executable("ffmpeg"), KINO_FFPROBE: executable("ffprobe"), KINO_GIFSKI: executable("gifski"),
      ...(voiceHelper ? { KINO_VOICE_HELPER: voiceHelper } : {}),
      ...(cutoutHelper ? { KINO_CUTOUT_HELPER: cutoutHelper } : {}),
      ...(measureHelper ? { KINO_MEASURE_HELPER: measureHelper } : {}),
      KINO_ELECTRON_EXECUTABLE: app.getPath("exe"), KINO_ELECTRON_PACKAGED: app.isPackaged ? "1" : "0",
      KINO_MCP_COMMAND: mcp.command, KINO_MCP_ARGS: JSON.stringify(mcp.args), KINO_MCP_ENV: JSON.stringify(mcp.env),
    };
    desktopSession = session.fromPartition(`kino-${instanceId}`);
    desktopSession.setPermissionRequestHandler((contents, permission, callback, details) => {
      callback(allowDesktopPermission(permission, details?.requestingUrl || contents?.getURL?.() || "", origin));
    });
    desktopSession.setPermissionCheckHandler((_contents, permission, requestingOrigin) => (
      allowDesktopPermission(permission, requestingOrigin || "", origin)
    ));
    desktopSession.webRequest.onBeforeRequest({ urls: ["<all_urls>"] }, (details, callback) => {
      callback({ cancel: !serviceRequestAllowed(details.url, networkOrigin) });
    });
    app.setAboutPanelOptions({
      applicationName: "kino", applicationVersion: app.getVersion(),
      credits: "kino application source and original artwork are licensed under AGPL-3.0-only.\nIncludes Electron/Chromium, FFmpeg with x264 (GPL), libvpx and Opus (BSD), Gifski (AGPL), and open-source fonts (SIL OFL 1.1).\nOpen Help for bundled licenses, THIRD_PARTY_NOTICES.md and complete corresponding source.",
    });
    const openBundledFolder = async (name) => {
      const directory = app.isPackaged ? path.join(process.resourcesPath, name) : path.join(root, ".local/macos-tools/dist", name);
      try {
        const error = existsSync(directory) ? await outside.openPath(directory) : "Build the bundled media tools with npm run desktop:tools.";
        if (error) dialog.showErrorBox("kino could not open the bundled files", error);
      } catch (error) {
        dialog.showErrorBox("kino could not open the bundled files", error.message);
      }
    };
    Menu.setApplicationMenu(Menu.buildFromTemplate(appMenuTemplate({
      packaged: app.isPackaged,
      editCommand: (window, command) => window.webContents.send("kino:edit-command", command),
      reload: async (window) => {
        if (await readyToLeave(window, "reload") && !window.isDestroyed()) window.reload();
      },
      restartService: () => triggerManualRestart(),
      checkForUpdates: () => void updater?.checkFromMenu(),
      openBundledFolder: (name) => void openBundledFolder(name),
    })));
    // Open the themed boot window immediately while the local service starts in parallel.
    openBootWindow();
    await bootService();
  }

  app.on("second-instance", (_event, argv) => {
    const link = argv.find((value) => value.startsWith("kino:"));
    if (link && queueLink(link)) return;
    bringForward();
  });
  // Shows the first window, or opens the editor once the service is ready (as the Dock icon does).
  function bringForward() {
    const window = [...windows][0];
    if (window) {
      if (desktopTest) return;
      if (window.isMinimized()) window.restore();
      window.show(); window.focus();
    } else if (origin && serviceStatus === "ready") openEditor();
  }
  app.on("activate", () => {
    if (windows.size) return;
    if (origin && serviceStatus === "ready") openEditor();
    else if (desktopSession && !stopping && !quitting) openBootWindow();
  });
  app.on("window-all-closed", () => { if (process.platform !== "darwin") app.quit(); });
  function stopServiceGracefully(timeoutMs = 2500) {
    if (!service) return Promise.resolve();
    const wait = serviceExit;
    try { service.kill(); } catch { return Promise.resolve(); }
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, timeoutMs);
      timer.unref?.();
      wait.finally(() => { clearTimeout(timer); resolve(); });
    });
  }

  app.on("before-quit", (event) => {
    if (stopping) return;
    event.preventDefault();
    if (quitting) return;
    quitting = true;
    (async () => {
      for (const window of windows) if (!await readyToLeave(window, "quit")) return;
      stopping = true;
      await stopServiceGracefully(2500);
      app.quit();
    })().finally(() => { quitting = false; });
  });
  app.on("will-quit", () => {
    updater?.dispose();
    service?.kill();
    try {
      if (JSON.parse(readFileSync(runtimeFile, "utf8")).instanceId === instanceId) unlinkSync(runtimeFile);
    } catch { /* A failed startup may never create the connection file. */ }
  });
  start().catch((error) => {
    if (desktopTest) process.stderr.write(`kino could not start: ${error.message}\n`);
    else dialog.showErrorBox("kino could not start", error.message);
    stopping = true;
    app.quit();
  });
}
}
