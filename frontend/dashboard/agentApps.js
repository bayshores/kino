// Shared store for built-in agent apps and local tool readiness (Claude Code, Codex, Antigravity,
// FFmpeg, ffprobe, gifski, screen recorder), plus macOS desktop helper openers.
// Shared across PromptBox, ChatView, Voice, Crew, Settings, and Dashboard SSE readiness events so
// a single recheck updates every view immediately with zero idle polling.
import { useCallback, useEffect, useState } from "react";
import { agentApps } from "./api.js";

const APPS_KEPT_MS = 60_000;
const FOCUS_RECHECK_MIN_MS = 2_000;

/** Built-in agent apps kino can launch directly, with official install pages and sign-in commands. */
export const AGENT_APP_DIRECTORY = Object.freeze([
  Object.freeze({ kind: "claude-code", label: "Claude Code", signIn: "claude auth login", installUrl: "https://code.claude.com/docs/en/overview" }),
  Object.freeze({ kind: "codex", label: "Codex", signIn: "codex login", installUrl: "https://github.com/openai/codex" }),
  Object.freeze({ kind: "agy", label: "Antigravity", signIn: "agy", installUrl: "https://antigravity.google/download" }),
]);

let known = null;
let asking = null;
let askingFresh = false;
let fetchSeq = 0;
let appliedSeq = 0;
const appSubscribers = new Set();
let refreshTimer = null;

function notifyAppSubscribers(entry) {
  for (const listener of appSubscribers) {
    try { listener(entry); } catch { /* ignore listener errors */ }
  }
}

function fetchAgentApps(fresh = false) {
  if (!asking || (fresh && !askingFresh)) {
    askingFresh = fresh;
    const seq = ++fetchSeq;
    const request = agentApps(fresh)
      .then((value) => {
        if (seq < appliedSeq) return known;
        appliedSeq = seq;
        known = { at: Date.now(), agents: value?.agents ?? [], tools: value?.tools ?? null };
        notifyAppSubscribers(known);
        return known;
      })
      .finally(() => {
        if (asking === request) {
          asking = null;
          askingFresh = false;
        }
      });
    asking = request;
  }
  return asking;
}

/** Triggers a debounced fresh readiness recheck for every mounted view (e.g. after SSE readiness event). */
export function refreshAgentApps(fresh = true) {
  if (typeof setTimeout !== "function") return fetchAgentApps(fresh).catch(() => null);
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => {
    refreshTimer = null;
    fetchAgentApps(fresh).catch(() => {});
  }, 250);
  return undefined;
}

/** Opens the official install page for a built-in agent app (Mac desktop IPC or browser tab). */
export async function openInstallForAgent(kind) {
  const entry = AGENT_APP_DIRECTORY.find((item) => item.kind === kind);
  if (!entry) return { ok: false, error: "Unknown agent app." };
  if (globalThis.window?.kinoDesktop?.openInstallPage) {
    return globalThis.window.kinoDesktop.openInstallPage(kind);
  }
  globalThis.window?.open?.(entry.installUrl, "_blank", "noopener,noreferrer");
  return { ok: true };
}

/** Opens Terminal on macOS desktop with the allowlisted sign-in command for a built-in agent app. */
export async function openSignInTerminal(kind) {
  if (globalThis.window?.kinoDesktop?.openAgentSignIn) {
    return globalThis.window.kinoDesktop.openAgentSignIn(kind);
  }
  return { ok: false, error: "Copy and run the sign-in command in a terminal." };
}

/** Opens macOS System Settings > Privacy & Security > Screen Recording when running in the Mac app. */
export async function openScreenRecordingSettings() {
  if (globalThis.window?.kinoDesktop?.openSystemSettings) {
    return globalThis.window.kinoDesktop.openSystemSettings("screen-recording");
  }
  return { ok: false, error: "Open System Settings > Privacy & Security > Screen Recording." };
}

/** True when any agent or required local tool still needs sign-in, install, or permission. */
export function needsReadinessAttention(apps, tools) {
  if (apps === null) return false;
  const installed = (apps ?? []).filter((entry) => entry.state !== "missing");
  if (installed.length === 0) return true;
  if (installed.some((entry) => entry.state === "signed-out" || entry.state === "unknown")) return true;
  if (tools?.ffmpeg?.ok === false || tools?.ffprobe?.ok === false) return true;
  if (tools?.recorder?.screenPermission === false) return true;
  return false;
}

/** Platform-aware FFmpeg install or upgrade command for copy buttons. */
export function ffmpegCommandInfo(tools) {
  const platform = tools?.platform || "darwin";
  const outdated = Boolean(tools?.ffmpeg?.installed);
  if (platform === "darwin") {
    return { command: outdated ? "brew upgrade ffmpeg" : "brew install ffmpeg", canCopy: true };
  }
  return { command: "FFmpeg 5.1+", canCopy: false };
}

/**
 * The agent apps kino can start: [{kind, label, state: "ready"|"signed-out"|"missing"|"unknown",
 * signIn, installUrl}], or null while the first answer is on its way, plus local tool readiness
 * (`tools`: { platform, ffmpeg, ffprobe, gifski, recorder }). Shared across the whole window so
 * a recheck in any screen updates every view immediately, and auto-rechecks on window focus ONLY
 * while something needs sign-in, installation, or permission (zero idle work when ready).
 */
export function useAgentApps(wanted = true) {
  const [apps, setApps] = useState(() => known?.agents ?? null);
  const [tools, setTools] = useState(() => known?.tools ?? null);
  const read = useCallback((fresh = false) => fetchAgentApps(fresh).then(
    (entry) => {
      setApps(entry.agents);
      setTools(entry.tools);
      return entry.agents;
    },
    () => {
      setApps((value) => value ?? []);
      return [];
    },
  ), []);
  useEffect(() => {
    if (!wanted) return undefined;
    const listener = (entry) => {
      setApps(entry.agents);
      setTools(entry.tools);
    };
    appSubscribers.add(listener);
    if (!known || Date.now() - known.at > APPS_KEPT_MS) read();
    else {
      setApps(known.agents);
      setTools(known.tools);
    }
    return () => { appSubscribers.delete(listener); };
  }, [wanted, read]);
  const watchFocus = wanted && needsReadinessAttention(apps, tools);
  useEffect(() => {
    if (!watchFocus || typeof window === "undefined") return undefined;
    const onReturn = () => {
      if (typeof document !== "undefined" && document.hidden) return;
      if (Date.now() - (known?.at ?? 0) < FOCUS_RECHECK_MIN_MS) return;
      read(true);
    };
    window.addEventListener("focus", onReturn);
    document.addEventListener("visibilitychange", onReturn);
    return () => {
      window.removeEventListener("focus", onReturn);
      document.removeEventListener("visibilitychange", onReturn);
    };
  }, [watchFocus, read]);
  return [apps, read, tools];
}

/** The apps that are installed, and the one a new chat starts: the picked one, else the chat's, the setting's, the first ready one. */
export function pickedApp(apps, { picked = null, chat = null, setting = "" } = {}) {
  const found = (apps ?? []).filter((app) => app.state !== "missing");
  const can = (kind) => found.find((app) => app.kind === kind && app.state !== "signed-out")?.kind;
  return { found, app: can(picked) ?? can(chat?.app) ?? can(setting) ?? found.find((app) => app.state === "ready")?.kind ?? found.find((app) => app.state === "unknown")?.kind ?? null };
}

/** Classifies agent readiness cleanly: checking | none | signed-out | ready. */
export function readinessState(apps, { picked = null, chat = null, setting = "" } = {}) {
  if (apps === null) return { kind: "checking", found: [], app: null, signInTarget: null };
  const { found, app } = pickedApp(apps, { picked, chat, setting });
  if (found.length === 0) return { kind: "none", found, app: null, signInTarget: null };
  if (!app) {
    const signInTarget = found.find((entry) => entry.kind === picked) ?? found[0];
    return { kind: "signed-out", found, app: null, signInTarget };
  }
  return { kind: "ready", found, app, signInTarget: null };
}
