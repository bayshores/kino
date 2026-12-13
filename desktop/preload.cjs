const { contextBridge, ipcRenderer } = require("electron");

// A Mac window without a system title bar: the page marks <html> so its top line keeps room for
// the traffic lights and drags the window (dashboard.css, "mac title bar"); none in full screen.
function markTitleBar(state) {
  const root = document.documentElement;
  if (!root || !state?.insetTitleBar) return;
  root.classList.add("mac-titlebar");
  root.classList.toggle("full-screen", Boolean(state.fullScreen));
}

if (location.protocol === "file:") {
  // The local cold-start boot shell (desktop/boot.html) gets only its minimal boot-state and
  // retry bridge, never settings, clipboard, or shell openers.
  window.addEventListener("DOMContentLoaded", () => markTitleBar(ipcRenderer.sendSync("kino:boot-state")));
  ipcRenderer.on("kino:full-screen", (_event, fullScreen) => markTitleBar({ insetTitleBar: true, fullScreen }));
  contextBridge.exposeInMainWorld("kinoBoot", {
    getState: () => ipcRenderer.sendSync("kino:boot-state") || { state: "starting", message: "Starting kino", detail: "" },
    onState: (callback) => {
      const listener = (_event, state) => callback(state);
      ipcRenderer.on("kino:boot-state", listener);
      return () => ipcRenderer.removeListener("kino:boot-state", listener);
    },
    retry: () => ipcRenderer.invoke("kino:boot-retry"),
  });
} else {
  function setting(action, key, value) {
    const result = ipcRenderer.sendSync("kino:setting", { action, key, value });
    if (!result?.ok) throw new Error("The local recovery store is unavailable.");
    return result.value;
  }

  let beforeClose = async () => true;
  let beforeServiceReload = async () => true;
  ipcRenderer.on("kino:save-before-close", async (_event, requestId) => {
    let saved = false;
    try { saved = (await beforeClose()) === true; } catch { /* The main process keeps the window open on failure. */ }
    ipcRenderer.send("kino:saved-before-close", { requestId, saved });
  });
  ipcRenderer.on("kino:checkpoint-before-reload", async (_event, requestId) => {
    let retained = false;
    try { retained = (await beforeServiceReload()) === true; } catch { /* Keep the original page on failure. */ }
    ipcRenderer.send("kino:checkpointed-before-reload", { requestId, retained });
  });

  window.addEventListener("DOMContentLoaded", () => markTitleBar(ipcRenderer.sendSync("kino:window-state")));
  ipcRenderer.on("kino:full-screen", (_event, fullScreen) => markTitleBar({ insetTitleBar: true, fullScreen }));

  contextBridge.exposeInMainWorld("kinoDesktop", {
    windowId: () => ipcRenderer.sendSync("kino:window-state")?.windowId,
    setBadge: (count) => ipcRenderer.send("kino:set-badge", count),
    onServiceStatus: (callback) => {
      const listener = (_event, state) => callback(state);
      ipcRenderer.on("kino:service-status", listener);
      callback(ipcRenderer.sendSync("kino:window-state")?.status || "reconnecting");
      return () => ipcRenderer.removeListener("kino:service-status", listener);
    },
    restartService: () => ipcRenderer.invoke("kino:restart-service"),
    onBeforeServiceReload: (callback) => {
      beforeServiceReload = callback;
      return () => { if (beforeServiceReload === callback) beforeServiceReload = async () => true; };
    },
    // GPU drawing turned off for this session (desktop/gpu-fallback.mjs): {software}; relaunch restarts kino.
    onGpuState: (callback) => {
      const listener = (_event, state) => callback(state);
      ipcRenderer.on("kino:gpu-state", listener);
      callback(ipcRenderer.sendSync("kino:gpu-state") || { software: false });
      return () => ipcRenderer.removeListener("kino:gpu-state", listener);
    },
    relaunch: () => ipcRenderer.invoke("kino:relaunch"),
    // In-app auto-updater (desktop/updater.mjs): checks GitHub Releases, downloads with consent, installs cleanly.
    updates: {
      getState: () => ipcRenderer.sendSync("kino:update-state"),
      onState: (callback) => {
        const listener = (_event, state) => callback(state);
        ipcRenderer.on("kino:update-state", listener);
        const current = ipcRenderer.sendSync("kino:update-state");
        if (current) callback(current);
        return () => ipcRenderer.removeListener("kino:update-state", listener);
      },
      check: () => ipcRenderer.invoke("kino:update-check"),
      download: () => ipcRenderer.invoke("kino:update-download"),
      install: () => ipcRenderer.invoke("kino:update-install"),
      setAutoCheck: (enabled) => ipcRenderer.invoke("kino:update-auto-check", Boolean(enabled)),
    },
    editText: (action) => ipcRenderer.invoke("kino:edit-text", action),
    copyText: (text) => ipcRenderer.invoke("kino:copy-text", text),
    // Inspire's "o open the source": trusted reference/sound pages in the default browser (desktop/open-source.mjs).
    openSource: (url) => ipcRenderer.invoke("kino:open-source", url),
    // A finished render's "Open": shown in Finder by its id (desktop/outside.mjs revealRender).
    revealRender: (id) => ipcRenderer.invoke("kino:reveal-render", id),
    // Settings -> Appearance: native folder picker for local Stage Theme packs (macOS, Windows, Linux).
    pickStageThemeFolder: () => ipcRenderer.invoke("kino:pick-stage-theme-folder"),
    // Settings & onboarding: Cursor/VS Code install links, official agent install pages,
    // macOS System Settings panes, Terminal sign-in helper, and Claude Desktop extension.
    openAgentLink: (url) => ipcRenderer.invoke("kino:agent-link", url),
    openInstallPage: (kind) => ipcRenderer.invoke("kino:install-page", kind),
    openSystemSettings: (pane) => ipcRenderer.invoke("kino:system-settings", pane),
    openAgentSignIn: (kind) => ipcRenderer.invoke("kino:agent-signin", kind),
    claudeDesktop: (action) => ipcRenderer.invoke("kino:claude-desktop", action),
    onEditCommand: (callback) => {
      const listener = (_event, action) => callback(action);
      ipcRenderer.on("kino:edit-command", listener);
      return () => ipcRenderer.removeListener("kino:edit-command", listener);
    },
    storage: {
      getItem: (key) => setting("get", key),
      setItem: (key, value) => setting("set", key, value),
      removeItem: (key) => setting("remove", key),
      keys: (prefix) => setting("keys", prefix),
    },
    onBeforeClose: (callback) => {
      beforeClose = callback;
      return () => { if (beforeClose === callback) beforeClose = async () => true; };
    },
  });
}
