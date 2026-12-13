// Renderer hook and plain formatting helpers for the Mac app auto-updater (desktop/updater.mjs).
// Outside the Electron desktop app, reports an honest browser-only state with no network calls.
import { useCallback, useEffect, useState } from "react";
import { APP_VERSION } from "../../engine/version.js";

export function defaultUpdateState(desktop = globalThis.kinoDesktop) {
  if (!desktop?.updates) {
    return {
      status: "browser",
      currentVersion: APP_VERSION,
      availableVersion: null,
      percent: null,
      autoCheck: false,
      checkedAt: null,
      error: null,
      canCheck: false,
    };
  }
  try {
    const initial = desktop.updates.getState?.();
    if (initial && typeof initial === "object") return initial;
  } catch { /* Fall back to safe idle state if preload bridge is unavailable. */ }
  return {
    status: "idle",
    currentVersion: APP_VERSION,
    availableVersion: null,
    percent: null,
    autoCheck: true,
    checkedAt: null,
    error: null,
    canCheck: false,
  };
}

/** Short human-readable status label for Settings > Updates. */
export function updateStatusLabel(state) {
  switch (state?.status) {
    case "checking":
      return "Checking...";
    case "up-to-date":
      return "Up to date";
    case "available":
      return state.availableVersion ? `v${state.availableVersion} available` : "Update available";
    case "downloading":
      return `Downloading ${Number.isFinite(state.percent) ? state.percent : 0}%`;
    case "downloaded":
      return state.availableVersion ? `v${state.availableVersion} ready to install` : "Ready to install";
    case "error":
      return "Check failed";
    case "dev":
      return "Installed Mac app only";
    case "disabled":
      return "Disabled in this session";
    case "browser":
      return "Mac app only";
    default:
      return "Ready to check";
  }
}

/** Quiet explanatory footnote under Settings > Updates. */
export function updateStatusNote(state) {
  switch (state?.status) {
    case "dev":
      return "Automatic updates run in the installed Mac app. Running from source: update with git pull.";
    case "disabled":
      return "Updates are disabled in this session (KINO_DISABLE_UPDATE=1).";
    case "browser":
      return "Automatic updates run in the installed Mac app.";
    case "downloaded":
      return "Your projects are saved on this Mac. Restart now or install next time you quit.";
    default:
      return "Signed updates come from GitHub Releases and wait for your approval before downloading or restarting.";
  }
}

/** Subscribes to live updater state from window.kinoDesktop.updates. */
export function useAppUpdates(desktop = globalThis.kinoDesktop) {
  const inDesktop = Boolean(desktop?.updates);
  const [state, setState] = useState(() => defaultUpdateState(desktop));

  useEffect(() => {
    if (!desktop?.updates?.onState) return undefined;
    let stop;
    try {
      stop = desktop.updates.onState((next) => {
        if (next && typeof next === "object") setState(next);
      });
    } catch { /* No desktop bridge. */ }
    return () => { if (typeof stop === "function") stop(); };
  }, [desktop]);

  const check = useCallback(() => desktop?.updates?.check?.(), [desktop]);
  const download = useCallback(() => desktop?.updates?.download?.(), [desktop]);
  const install = useCallback(() => desktop?.updates?.install?.(), [desktop]);
  const setAutoCheck = useCallback((enabled) => desktop?.updates?.setAutoCheck?.(Boolean(enabled)), [desktop]);

  return { state, inDesktop, check, download, install, setAutoCheck };
}
