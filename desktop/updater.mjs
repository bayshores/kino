// In-app auto-updater for the packaged macOS desktop app (electron-updater + GitHub Releases).
// Checks never download or restart without explicit user approval (autoDownload = false),
// automatic startup checks can be turned off in Settings, and running from source or under
// automation stays completely offline and reports its state honestly.
import { APP_VERSION } from "../engine/version.js";

export const AUTO_CHECK_KEY = "kino-updates.auto-check";
const DEFAULT_STARTUP_DELAY_MS = 8000;

/** Maps raw electron-updater / network errors into a short, plain-English message. */
export function formatUpdateError(error) {
  const raw = String(error?.message || error || "Update check failed.").trim();
  const firstLine = raw.split(/\r?\n/)[0] || "Update check failed.";
  if (/ENOTFOUND|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|ERR_INTERNET_DISCONNECTED|ERR_NETWORK|net::/i.test(raw)) {
    return "Could not reach GitHub Releases. Check your internet connection.";
  }
  if (/404|Cannot find latest-mac\.yml|No published versions/i.test(raw)) {
    return "No macOS update feed is published for this release yet.";
  }
  if (/code signature|signature|sha512|checksum/i.test(raw)) {
    return "The downloaded update failed verification and was rejected.";
  }
  return firstLine.length > 160 ? `${firstLine.slice(0, 157)}...` : firstLine;
}

function readAutoCheck(settings) {
  if (!settings) return true;
  try {
    return settings.getItem(AUTO_CHECK_KEY) !== "false";
  } catch {
    return true;
  }
}

function writeAutoCheck(settings, enabled) {
  if (!settings) return;
  try {
    settings.setItem(AUTO_CHECK_KEY, enabled ? "true" : "false");
  } catch { /* Non-fatal: keep the in-memory preference for this session. */ }
}

async function defaultLoadUpdater() {
  const mod = await import("electron-updater");
  return mod?.default?.autoUpdater ?? mod?.autoUpdater ?? null;
}

/**
 * Installs the IPC bridge and manages auto-updater state for all open desktop windows.
 *
 * `beforeInstall` runs before `quitAndInstall()` so main.mjs can confirm window close and stop
 * the local backend service cleanly; returning `false` cancels the restart.
 */
export function installUpdater({
  ipcMain,
  trustedSender,
  windows,
  settings = null,
  dialog = null,
  isPackaged = false,
  disabled = false,
  currentVersion = APP_VERSION,
  isClosing = () => false,
  beforeInstall = async () => true,
  loadUpdater = defaultLoadUpdater,
  startupDelayMs = DEFAULT_STARTUP_DELAY_MS,
}) {
  const canCheck = Boolean(isPackaged) && !disabled;
  let state = {
    status: disabled ? "disabled" : isPackaged ? "idle" : "dev",
    currentVersion: String(currentVersion || APP_VERSION),
    availableVersion: null,
    percent: null,
    autoCheck: readAutoCheck(settings),
    checkedAt: null,
    error: null,
    canCheck,
  };

  let updater = null;
  let updaterPromise = null;
  let activeCheck = null;
  let activeDownload = null;
  let installing = false;
  let startupTimer = null;

  const snapshot = () => ({ ...state });

  const broadcast = (patch) => {
    state = { ...state, ...patch };
    const payload = snapshot();
    for (const window of windows) {
      if (!window.isDestroyed()) window.webContents.send("kino:update-state", payload);
    }
    return payload;
  };

  async function ensureUpdater() {
    if (!canCheck) return null;
    if (updater) return updater;
    if (!updaterPromise) {
      updaterPromise = Promise.resolve(loadUpdater()).then((instance) => {
        if (!instance) throw new Error("Auto-updater module could not be loaded.");
        instance.autoDownload = false;
        instance.autoInstallOnAppQuit = true;
        instance.allowPrerelease = false;
        if ("logger" in instance) instance.logger = null;

        instance.on("checking-for-update", () => {
          broadcast({ status: "checking", error: null, percent: null });
        });
        instance.on("update-available", (info) => {
          broadcast({
            status: "available",
            availableVersion: info?.version ? String(info.version) : state.availableVersion,
            percent: null,
            checkedAt: new Date().toISOString(),
            error: null,
          });
        });
        instance.on("update-not-available", () => {
          broadcast({
            status: "up-to-date",
            availableVersion: null,
            percent: null,
            checkedAt: new Date().toISOString(),
            error: null,
          });
        });
        instance.on("download-progress", (progress) => {
          const raw = Number(progress?.percent);
          const percent = Number.isFinite(raw) ? Math.max(0, Math.min(100, Math.round(raw))) : state.percent ?? 0;
          broadcast({ status: "downloading", percent, error: null });
        });
        instance.on("update-downloaded", (info) => {
          broadcast({
            status: "downloaded",
            availableVersion: info?.version ? String(info.version) : state.availableVersion,
            percent: 100,
            error: null,
          });
        });
        instance.on("error", (error) => {
          if (installing) return;
          broadcast({
            status: "error",
            percent: null,
            error: formatUpdateError(error),
          });
        });

        updater = instance;
        return updater;
      }).catch((error) => {
        updaterPromise = null;
        throw error;
      });
    }
    return updaterPromise;
  }

  async function checkForUpdates() {
    if (!canCheck) return { ok: false, state: snapshot(), error: disabled ? "Updates are disabled in this session." : "Automatic updates run in the installed Mac app." };
    if (state.status === "downloading" || state.status === "downloaded") {
      return { ok: true, state: snapshot() };
    }
    if (activeCheck) return activeCheck;
    activeCheck = (async () => {
      try {
        const instance = await ensureUpdater();
        broadcast({ status: "checking", error: null, percent: null });
        await instance.checkForUpdates();
        return { ok: state.status !== "error", state: snapshot(), ...(state.error ? { error: state.error } : {}) };
      } catch (error) {
        const message = formatUpdateError(error);
        broadcast({ status: "error", percent: null, error: message });
        return { ok: false, state: snapshot(), error: message };
      } finally {
        activeCheck = null;
      }
    })();
    return activeCheck;
  }

  async function downloadUpdate() {
    if (!canCheck) return { ok: false, state: snapshot(), error: "Automatic updates run in the installed Mac app." };
    if (state.status === "downloaded") return { ok: true, state: snapshot() };
    if (state.status !== "available" && state.status !== "error") {
      return { ok: false, state: snapshot(), error: "Check for updates before downloading." };
    }
    if (activeDownload) return activeDownload;
    activeDownload = (async () => {
      try {
        const instance = await ensureUpdater();
        broadcast({ status: "downloading", percent: 0, error: null });
        await instance.downloadUpdate();
        return { ok: state.status === "downloaded", state: snapshot(), ...(state.error ? { error: state.error } : {}) };
      } catch (error) {
        const message = formatUpdateError(error);
        broadcast({ status: "error", percent: null, error: message });
        return { ok: false, state: snapshot(), error: message };
      } finally {
        activeDownload = null;
      }
    })();
    return activeDownload;
  }

  async function installUpdate() {
    if (!canCheck || state.status !== "downloaded") {
      return { ok: false, state: snapshot(), error: "No downloaded update is ready to install." };
    }
    if (installing) return { ok: true, state: snapshot() };
    installing = true;
    try {
      const instance = await ensureUpdater();
      const ready = await beforeInstall();
      if (ready === false) {
        installing = false;
        return { ok: false, cancelled: true, state: snapshot() };
      }
      instance.quitAndInstall(false, true);
      return { ok: true, state: snapshot() };
    } catch (error) {
      installing = false;
      const message = formatUpdateError(error);
      broadcast({ status: "error", error: message });
      return { ok: false, state: snapshot(), error: message };
    }
  }

  function setAutoCheck(enabled) {
    const next = Boolean(enabled);
    writeAutoCheck(settings, next);
    broadcast({ autoCheck: next });
    return { ok: true, state: snapshot() };
  }

  async function checkFromMenu() {
    const parent = [...windows].find((candidate) => !candidate.isDestroyed()) ?? undefined;
    const showBox = (options) => (dialog ? (parent ? dialog.showMessageBox(parent, options) : dialog.showMessageBox(options)) : Promise.resolve({ response: 1 }));

    if (!canCheck) {
      await showBox({
        type: "info",
        title: "Updates",
        message: disabled ? "Updates are disabled for this session." : "Automatic updates run in the installed Mac app.",
        detail: disabled
          ? `kino v${state.currentVersion} was started with KINO_DISABLE_UPDATE=1.`
          : `You are running kino v${state.currentVersion} from source. Pull the latest changes with git pull.`,
        buttons: ["OK"],
      });
      return snapshot();
    }

    if (state.status === "downloaded") {
      const { response } = await showBox({
        type: "info",
        title: "Update ready",
        message: `kino v${state.availableVersion} is downloaded and ready to install.`,
        detail: "Your projects are saved on this Mac. Restart kino now to apply the update, or install it next time you quit.",
        buttons: ["Restart to install", "Later"],
        defaultId: 0,
        cancelId: 1,
      });
      if (response === 0) await installUpdate();
      return snapshot();
    }

    const result = await checkForUpdates();
    if (result.state.status === "available") {
      const { response } = await showBox({
        type: "info",
        title: "Update available",
        message: `kino v${result.state.availableVersion} is available.`,
        detail: `You are running v${state.currentVersion}. Download the signed update now?`,
        buttons: ["Download update", "Later"],
        defaultId: 0,
        cancelId: 1,
      });
      if (response === 0) void downloadUpdate();
    } else if (result.state.status === "up-to-date") {
      await showBox({
        type: "info",
        title: "Up to date",
        message: `kino v${state.currentVersion} is up to date.`,
        buttons: ["OK"],
      });
    } else if (result.state.status === "error") {
      await showBox({
        type: "warning",
        title: "Could not check for updates",
        message: result.state.error || "Update check failed.",
        buttons: ["OK"],
      });
    }
    return snapshot();
  }

  ipcMain.on("kino:update-state", (event) => {
    event.returnValue = trustedSender(event) ? snapshot() : null;
  });
  ipcMain.handle("kino:update-check", (event) => {
    if (!trustedSender(event) || isClosing()) return { ok: false, error: "This request is not allowed." };
    return checkForUpdates();
  });
  ipcMain.handle("kino:update-download", (event) => {
    if (!trustedSender(event) || isClosing()) return { ok: false, error: "This request is not allowed." };
    return downloadUpdate();
  });
  ipcMain.handle("kino:update-install", (event) => {
    if (!trustedSender(event) || isClosing()) return { ok: false, error: "This request is not allowed." };
    return installUpdate();
  });
  ipcMain.handle("kino:update-auto-check", (event, enabled) => {
    if (!trustedSender(event) || isClosing()) return { ok: false, error: "This request is not allowed." };
    return setAutoCheck(enabled);
  });

  if (canCheck && state.autoCheck && Number.isFinite(startupDelayMs) && startupDelayMs >= 0) {
    startupTimer = setTimeout(() => {
      startupTimer = null;
      if (!isClosing() && state.autoCheck) void checkForUpdates();
    }, startupDelayMs);
    startupTimer.unref?.();
  }

  return {
    state: snapshot,
    checkForUpdates,
    downloadUpdate,
    installUpdate,
    setAutoCheck,
    checkFromMenu,
    dispose() {
      if (startupTimer) {
        clearTimeout(startupTimer);
        startupTimer = null;
      }
    },
  };
}
