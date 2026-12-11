// The prompt box: where you type what you want while there is no visual video yet.
// kino starts your own agent app with it, in a chat kino runs (backend/agent/chat.mjs): the inline
// composer footer holds Attach, Agent picker, Format picker (aspect ratio + resolution), FPS picker,
// and Send. All three popovers portal into .dash so overflow containers never clip them.
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { agentApps } from "./api.js";
import { copyText } from "./copyText.js";
import { cut } from "./format.js";
import { classifyStudioCall } from "./studioState.js";
import { EXPORT_FPS } from "./words.js";
import { dimensionsForFormat, VIDEO_ASPECTS, VIDEO_RESOLUTIONS } from "../../engine/blocks/formats.js";
import { fpsLabel } from "../../engine/frameRate.js";
import "./promptBox.css";

const APPS_KEPT_MS = 60_000;
const FOCUS_RECHECK_MIN_MS = 2_000;
const LINES_SHOWN = 6;
const POPOVER_GAP = 6;
const POPOVER_EDGE = 8;
const DEFAULT_VIDEO_SPEC = Object.freeze({
  aspect: "16:9",
  resolution: "1080p",
  width: 1920,
  height: 1080,
  fps: 30,
  custom: false,
});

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
  return { command: outdated ? "FFmpeg 5.1+" : "FFmpeg 5.1+", canCopy: false };
}

/** Clickable studio starters under the prompt input: short labels, direct starter asks. */
export const STUDIO_STARTERS = Object.freeze([
  { id: "3d-scene", label: "3D scene", prompt: "Build a 3D scene with lighting and camera motion: " },
  { id: "hand-drawn", label: "Hand-drawn", prompt: "Animate with hand-drawn boiling outlines and sketched marks: " },
  { id: "screen-recording", label: "Screen recording", prompt: "Record my screen and add smooth click zooms for: " },
  { id: "subject-cutout", label: "Subject cut-out", prompt: "Cut out the main subject and layer bold type behind it: " },
  { id: "rive-animation", label: "Rive animation", prompt: "Build around a rigged Rive animation for: " },
]);

const ATTACH_ACCEPT = "video/*,audio/*,image/*,.glb,.gltf,.riv,.cube,.ttf,.otf,.woff2,.m4v,.mov";

/** Prefills an empty prompt, swaps an untouched starter, or appends cleanly to existing words. */
export function applyStarter(current, prompt) {
  const raw = String(current ?? "");
  const trimmed = raw.trim();
  if (!trimmed) return prompt;
  if (STUDIO_STARTERS.some((starter) => starter.prompt.trim() === trimmed)) return prompt;
  return `${raw.trimEnd()} ${prompt}`;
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

/** Classifies PromptBox agent readiness cleanly: checking | none | signed-out | ready. */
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

const alive = (chat) => chat?.state === "starting" || chat?.state === "running";
const sameFps = (a, b) => Math.abs(Number(a) - Number(b)) < 0.002;
const resolutionLabel = (id) => VIDEO_RESOLUTIONS.find((entry) => entry.id === id)?.label ?? id;

function mediaMetaTokens(item) {
  if (item.uploading) return ["Uploading..."];
  if (item.error) return ["Failed"];
  const tokens = [];
  if (item.width && item.height) tokens.push(`${item.width}x${item.height}`);
  if (Number.isFinite(item.duration) && item.duration > 0) tokens.push(`${item.duration.toFixed(1)}s`);
  return tokens;
}

function MediaIcon({ mime = "", name = "" }) {
  const lower = `${mime} ${name}`.toLowerCase();
  if (lower.includes("audio") || /\.(mp3|wav|ogg|m4a|flac|aac)\b/.test(lower)) {
    return (
      <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M3 9v3M6 5v7M9 3v10M12 6v6M14.5 8v4" />
      </svg>
    );
  }
  if (lower.includes("video") || /\.(mp4|mov|webm|m4v)\b/.test(lower)) {
    return (
      <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M2.5 3.5h11v9h-11zM5.5 3.5v9M10.5 3.5v9" />
      </svg>
    );
  }
  return (
    <svg className="ui-icon pb-media-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <path d="M3.5 2.5h6l3 3v8h-9zM9.5 2.5v3h3" />
    </svg>
  );
}

function AspectIcon({ aspect = "16:9" }) {
  if (aspect === "9:16") {
    return (
      <svg className="ui-icon pb-aspect-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <rect x="4.5" y="1.5" width="7" height="13" rx="0.5" />
      </svg>
    );
  }
  if (aspect === "1:1") {
    return (
      <svg className="ui-icon pb-aspect-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <rect x="2.5" y="2.5" width="11" height="11" rx="0.5" />
      </svg>
    );
  }
  if (aspect === "4:5") {
    return (
      <svg className="ui-icon pb-aspect-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <rect x="3.2" y="2" width="9.6" height="12" rx="0.5" />
      </svg>
    );
  }
  return (
    <svg className="ui-icon pb-aspect-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <rect x="1.5" y="4" width="13" height="8" rx="0.5" />
    </svg>
  );
}

function StarterIcon({ id }) {
  if (id === "3d-scene") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M8 1.8L13.4 4.9v6.2L8 14.2 2.6 11.1V4.9z" />
        <path d="M2.6 4.9L8 8l5.4-3.1M8 8v6.2" />
      </svg>
    );
  }
  if (id === "hand-drawn") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M11.6 2.4l2 2-7.8 7.8-2.8.8.8-2.8z" />
        <path d="M9.8 4.2l2 2" />
      </svg>
    );
  }
  if (id === "screen-recording") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <rect x="1.8" y="3" width="12.4" height="8.5" rx="0.5" />
        <path d="M5.5 13.8h5M8 11.5v2.3" />
        <circle cx="8" cy="7.2" r="1.7" />
      </svg>
    );
  }
  if (id === "subject-cutout") {
    return (
      <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
        <path d="M2.5 5V2.5H5M11 2.5h2.5V5M13.5 11v2.5H11M5 13.5H2.5V11" />
        <circle cx="8" cy="6.2" r="1.8" />
        <path d="M5.2 11.8c.5-1.5 1.6-2.3 2.8-2.3s2.3.8 2.8 2.3" />
      </svg>
    );
  }
  return (
    <svg className="ui-icon pb-starter-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      <circle cx="3.5" cy="12" r="1.5" />
      <circle cx="12.5" cy="4" r="1.5" />
      <path d="M4.8 11C6.8 9 7.2 7 11.2 5" />
      <circle cx="8" cy="8" r="1.3" />
    </svg>
  );
}

/**
 * Anchors a portaled popover to its trigger button with zero overlap and full viewport clamping.
 * Two-phase layout measurement ensures exact width/height positioning before paint.
 */
function useAnchoredPopover(open, triggerRef, menuRef, onClose) {
  const [place, setPlace] = useState(null);

  useLayoutEffect(() => {
    if (!open) { setPlace(null); return; }
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    setPlace({
      left: Math.max(POPOVER_EDGE, Math.min(rect.left, window.innerWidth - Math.max(rect.width, 160) - POPOVER_EDGE)),
      bottom: Math.max(POPOVER_EDGE, window.innerHeight - rect.top + POPOVER_GAP),
      opacity: 0,
      sized: false,
      above: true,
    });
  }, [open, triggerRef]);

  useLayoutEffect(() => {
    if (!open || !place || place.sized || !menuRef.current || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const menuWidth = Math.ceil(menuRef.current.offsetWidth);
    const menuHeight = Math.ceil(menuRef.current.scrollHeight + 2);
    const roomAbove = rect.top - POPOVER_GAP - POPOVER_EDGE;
    const roomBelow = window.innerHeight - rect.bottom - POPOVER_GAP - POPOVER_EDGE;
    const above = menuHeight <= roomAbove || roomAbove >= roomBelow;
    const left = Math.max(POPOVER_EDGE, Math.min(Math.round(rect.left), window.innerWidth - menuWidth - POPOVER_EDGE));
    const maxHeight = Math.max(80, Math.floor(above ? roomAbove : roomBelow));
    setPlace({
      sized: true,
      above,
      left,
      maxHeight,
      ...(above
        ? { bottom: Math.max(POPOVER_EDGE, Math.round(window.innerHeight - rect.top + POPOVER_GAP)) }
        : { top: Math.max(POPOVER_EDGE, Math.round(rect.bottom + POPOVER_GAP)) }),
    });
  }, [open, place, menuRef, triggerRef]);

  useEffect(() => {
    if (!open) return undefined;
    const initial = triggerRef.current?.getBoundingClientRect();
    const onPointerDown = (event) => {
      if (!menuRef.current?.contains(event.target) && !triggerRef.current?.contains(event.target)) {
        onClose(false);
      }
    };
    const onKeyDown = (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose(true);
      }
    };
    const onScroll = (event) => {
      if (menuRef.current?.contains(event.target)) return;
      const nowRect = triggerRef.current?.getBoundingClientRect();
      if (!initial || !nowRect || Math.abs(nowRect.left - initial.left) > 1 || Math.abs(nowRect.top - initial.top) > 1) {
        onClose(false);
      }
    };
    const shut = () => onClose(false);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", shut);
    window.addEventListener("blur", shut);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", shut);
      window.removeEventListener("blur", shut);
    };
  }, [open, menuRef, triggerRef, onClose]);

  if (!place) return null;
  const style = {
    left: place.left,
    ...(place.top !== undefined ? { top: place.top } : {}),
    ...(place.bottom !== undefined ? { bottom: place.bottom } : {}),
    ...(place.maxHeight !== undefined ? { maxHeight: place.maxHeight } : {}),
    ...(place.opacity !== undefined ? { opacity: place.opacity } : {}),
  };
  return { style, above: place.above };
}

/**
 * `chat` is the chat's view (state.js chat or chatNew) or null. `onSend(text, app, stagedMedia, spec)`
 * sends a message (it rejects with the sentence to show), `onStop()` ends the running turn.
 * `setting` is settings.agents.app. `setup` is kept as a no-op for caller compatibility.
 */
export function PromptBox({
  chat,
  setting = "",
  setup: _setup = false,
  still = false,
  autoFocus = false,
  focusKey = "",
  videoSpec = null,
  onChangeVideoSpec,
  initialPrompt = "",
  onInitialPromptConsumed,
  stagedMedia = [],
  onAttachFiles,
  onRemoveMedia,
  onOpenMcpSettings,
  onStarterFocus,
  initialApps,
  initialTools,
  onSend,
  onStop,
}) {
  const [liveApps, readApps, liveTools] = useAgentApps(initialApps === undefined);
  const apps = initialApps !== undefined ? initialApps : liveApps;
  const tools = initialTools !== undefined ? initialTools : liveTools;
  const [text, setText] = useState("");
  const [picked, setPicked] = useState(null);
  const [openMenu, setOpenMenu] = useState(null);
  const [localSpec, setLocalSpec] = useState(null);
  const [signedOutPrompt, setSignedOutPrompt] = useState(null);
  const [selectedStarter, setSelectedStarter] = useState(null);
  const [sending, setSending] = useState(false);
  const [rechecking, setRechecking] = useState(false);
  const [copiedCmd, setCopiedCmd] = useState("");
  const [actionHint, setActionHint] = useState("");
  const [problem, setProblem] = useState("");
  const field = useRef(null);
  const fileRef = useRef(null);
  const onboardingActionRef = useRef(null);
  const agentTriggerRef = useRef(null);
  const agentMenuRef = useRef(null);
  const formatTriggerRef = useRef(null);
  const formatMenuRef = useRef(null);
  const fpsTriggerRef = useRef(null);
  const fpsMenuRef = useRef(null);
  const sendingRef = useRef(false);

  const propSpecKey = videoSpec
    ? `${videoSpec.aspect}|${videoSpec.resolution}|${videoSpec.width}|${videoSpec.height}|${videoSpec.fps}|${Boolean(videoSpec.custom)}`
    : "";
  useEffect(() => { setLocalSpec(null); }, [propSpecKey]);

  const activeSpec = localSpec ?? videoSpec ?? DEFAULT_VIDEO_SPEC;

  useEffect(() => { if (autoFocus) field.current?.focus(); }, [autoFocus, focusKey]);

  useEffect(() => {
    if (!initialPrompt) return;
    setText(initialPrompt);
    onInitialPromptConsumed?.();
    const input = field.current;
    if (!input) return;
    input.focus();
    const moveEnd = () => { input.setSelectionRange?.(initialPrompt.length, initialPrompt.length); };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(moveEnd);
    else moveEnd();
  }, [initialPrompt, onInitialPromptConsumed]);

  useEffect(() => {
    if (!copiedCmd) return undefined;
    const timer = setTimeout(() => setCopiedCmd(""), 2000);
    return () => clearTimeout(timer);
  }, [copiedCmd]);

  useEffect(() => {
    if (!actionHint) return undefined;
    const timer = setTimeout(() => setActionHint(""), 5000);
    return () => clearTimeout(timer);
  }, [actionHint]);

  const closeAgentMenu = useCallback((refocus = false) => {
    setOpenMenu((current) => (current === "agent" ? null : current));
    if (refocus) agentTriggerRef.current?.focus();
  }, []);
  const closeFormatMenu = useCallback((refocus = false) => {
    setOpenMenu((current) => (current === "format" ? null : current));
    if (refocus) formatTriggerRef.current?.focus();
  }, []);
  const closeFpsMenu = useCallback((refocus = false) => {
    setOpenMenu((current) => (current === "fps" ? null : current));
    if (refocus) fpsTriggerRef.current?.focus();
  }, []);

  const agentPlace = useAnchoredPopover(openMenu === "agent", agentTriggerRef, agentMenuRef, closeAgentMenu);
  const formatPlace = useAnchoredPopover(openMenu === "format", formatTriggerRef, formatMenuRef, closeFormatMenu);
  const fpsPlace = useAnchoredPopover(openMenu === "fps", fpsTriggerRef, fpsMenuRef, closeFpsMenu);

  const running = alive(chat);
  const readiness = readinessState(apps, { picked, chat, setting });
  const { found, app } = readiness;
  const allSignedOut = readiness.kind === "signed-out";
  const activeEntry = found.find((entry) => entry.kind === app) ?? readiness.signInTarget ?? found[0] ?? null;
  const readyFallback = found.find((entry) => entry.state === "ready" || entry.state === "unknown") ?? null;
  const hasAgentMenu = found.length > 1 || Boolean(onOpenMcpSettings);
  const uploadingMedia = stagedMedia.some((item) => item.uploading);
  const readyMedia = stagedMedia.filter((item) => item.src && !item.uploading && !item.error);
  const canSend = (Boolean(text.trim()) || readyMedia.length > 0) && !sending && !uploadingMedia && readiness.kind === "ready";
  const hasDesktopSignIn = Boolean(globalThis.window?.kinoDesktop?.openAgentSignIn);
  const hasSystemSettings = Boolean(globalThis.window?.kinoDesktop?.openSystemSettings);

  useEffect(() => {
    if (readiness.kind === "ready") {
      setProblem((current) => (/Sign in to .* below|Install an agent app or connect via MCP below/.test(current) ? "" : current));
      setActionHint("");
    }
  }, [readiness.kind]);

  const copyCommand = async (key, command) => {
    const ok = await copyText(command);
    if (ok) {
      setCopiedCmd(key);
      if (key.startsWith("signin-")) setActionHint("Copied. Run in Terminal, then switch back to kino.");
    }
  };

  const launchSignIn = async (entry) => {
    setProblem("");
    const result = await openSignInTerminal(entry.kind);
    if (result?.ok) {
      setActionHint(`Terminal opened for ${entry.label}. Switch back to kino after signing in.`);
    } else if (result?.error) {
      setActionHint(result.error);
    }
  };

  const openInstall = async (kind) => {
    const result = await openInstallForAgent(kind);
    if (result?.ok === false && result.error) setActionHint(result.error);
  };

  const openRecordingSettings = async () => {
    const result = await openScreenRecordingSettings();
    if (result?.ok) {
      setActionHint("Enable Screen Recording for kino, then return here.");
    } else if (result?.error) {
      setActionHint(result.error);
    }
  };

  const recheck = async () => {
    if (rechecking) return;
    setRechecking(true);
    setProblem("");
    try { await readApps(true); } finally { setRechecking(false); }
  };

  const applySpecChange = (partial) => {
    const nextAspect = partial.aspect ?? activeSpec.aspect ?? "16:9";
    const nextResolution = partial.resolution ?? activeSpec.resolution ?? "1080p";
    const nextFps = partial.fps ?? activeSpec.fps ?? 30;
    const formatChanged = partial.aspect !== undefined || partial.resolution !== undefined;
    const dims = formatChanged
      ? dimensionsForFormat(nextAspect, nextResolution)
      : { width: activeSpec.width, height: activeSpec.height };
    const next = {
      aspect: nextAspect,
      resolution: nextResolution,
      width: dims.width,
      height: dims.height,
      fps: nextFps,
      custom: formatChanged ? false : Boolean(activeSpec.custom),
    };
    setLocalSpec(next);
    onChangeVideoSpec?.(next);
  };

  const send = async (event) => {
    event?.preventDefault();
    const words = text.trim();
    if ((!words && readyMedia.length === 0) || sendingRef.current || uploadingMedia) return;
    if (readiness.kind !== "ready") {
      if (readiness.kind === "signed-out") {
        setProblem(`Sign in to ${readiness.signInTarget?.label ?? "your agent"} below before sending.`);
        onboardingActionRef.current?.focus();
      } else if (readiness.kind === "none") {
        setProblem("Install an agent app or connect via MCP below before sending.");
        onboardingActionRef.current?.focus();
      } else {
        setProblem("Checking agent apps. Try again in a moment.");
      }
      return;
    }
    sendingRef.current = true;
    setSending(true);
    setProblem("");
    setOpenMenu(null);
    const specPayload = {
      aspect: activeSpec.aspect,
      resolution: activeSpec.resolution,
      width: activeSpec.width,
      height: activeSpec.height,
      fps: activeSpec.fps,
    };
    try {
      await onSend(words, app, readyMedia, specPayload);
      setText("");
      setSelectedStarter(null);
      onStarterFocus?.(null);
    } catch (cause) {
      setProblem(cause?.message ?? String(cause));
    } finally {
      sendingRef.current = false;
      setSending(false);
    }
  };

  const pick = (entry) => {
    setOpenMenu(null);
    if (entry.state === "signed-out") {
      setSignedOutPrompt(entry);
      setProblem("");
      readApps(true);
      return;
    }
    setSignedOutPrompt(null);
    setProblem("");
    setPicked(entry.kind);
  };

  const pickStarter = (starter) => {
    const next = applyStarter(text, starter.prompt);
    setText(next);
    setSelectedStarter(starter.id);
    onStarterFocus?.(starter.id);
    const input = field.current;
    if (!input) return;
    input.focus();
    const moveEnd = () => { input.setSelectionRange?.(next.length, next.length); };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(moveEnd);
    else moveEnd();
  };

  const onMenuKeyDown = (menuEl, close) => (event) => {
    const items = [...(menuEl?.querySelectorAll('[role="menuitem"], [role="menuitemradio"]') ?? [])];
    if (!items.length) return;
    const at = items.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: items.length - 1 }[event.key];
    if (to !== undefined) {
      event.preventDefault();
      event.stopPropagation();
      items[(to + items.length) % items.length]?.focus();
    } else if (event.key === "Tab") {
      close(false);
    }
  };

  const lines = (chat?.messages ?? []).slice(-LINES_SHOWN);
  const label = chat?.label ?? "your agent";
  const toolActivity = running && chat?.tool ? classifyStudioCall({ verb: chat.tool, label: chat.tool }) : null;
  const now = running ? (chat.words || (chat.state === "starting" || !chat.tool ? `Starting ${label}.` : toolActivity?.headline || "Working in kino.")) : "";
  const failed = problem || (chat?.state === "failed" && !chat.stopped ? chat.error : "");
  const signInRow = allSignedOut
    ? readiness.signInTarget
    : signedOutPrompt && found.some((entry) => entry.kind === signedOutPrompt.kind && entry.state === "signed-out")
      ? signedOutPrompt
      : null;
  const ffmpegProblem = tools?.ffmpeg?.ok === false;
  const ffmpegOutdated = ffmpegProblem && Boolean(tools?.ffmpeg?.installed);
  const ffmpegCmd = ffmpegCommandInfo(tools);
  const ffprobeMissing = !ffmpegProblem && tools?.ffprobe?.ok === false;
  const screenPermNeeded = selectedStarter === "screen-recording" && tools?.recorder?.screenPermission === false;

  const formatTriggerText = activeSpec.custom
    ? `${activeSpec.width}x${activeSpec.height}`
    : `${activeSpec.aspect} ${resolutionLabel(activeSpec.resolution)}`;
  const fpsTriggerText = `${fpsLabel(activeSpec.fps)} fps`;

  const portalRoot = typeof document !== "undefined"
    ? (field.current?.closest(".dash") ?? document.querySelector(".dash") ?? document.body)
    : null;

  return (
    <form className="prompt-box" onSubmit={send} aria-label="Ask your agent for a video">
      {lines.length || running ? (
        <div className="pb-chat" role="log" aria-live="polite" aria-label="The chat with your agent">
          {lines.map((line) => <p key={line.id} className={`pb-line from-${line.from}`}>{line.text}</p>)}
          {running ? (
            <p className="pb-line from-agent now">
              <span className="pb-pulse" aria-hidden="true" />
              {toolActivity ? <span className="pb-tool-tag">{toolActivity.tag}</span> : null}
              <span className="pb-now-text">{now}</span>
              <button type="button" className="pb-stop" onClick={() => onStop()} title="Stop your agent">Stop</button>
            </p>
          ) : null}
        </div>
      ) : null}

      <div className="pb-field">
        {stagedMedia.length > 0 ? (
          <ul className="pb-media-row" aria-label="Attached media">
            {stagedMedia.map((item) => {
              const isImage = item.mime?.startsWith("image/") && item.src && !item.uploading && !item.error;
              const tokens = mediaMetaTokens(item);
              return (
                <li key={item.id} className={`pb-media-chip${item.uploading ? " is-uploading" : ""}${item.error ? " is-error" : ""}`}>
                  {isImage ? <img className="pb-media-thumb" src={item.src} alt="" /> : <MediaIcon mime={item.mime} name={item.name} />}
                  <span className="pb-media-name" title={item.name}>{cut(item.name, 24)}</span>
                  {tokens.length > 0 ? (
                    <span className="pb-media-meta">
                      {tokens.map((token, idx) => <span key={idx} className="pb-media-token">{token}</span>)}
                    </span>
                  ) : null}
                  <button type="button" className="pb-media-remove" aria-label={`Remove ${item.name}`} onClick={() => onRemoveMedia?.(item.id)}>
                    <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M4 4l8 8M12 4l-8 8" /></svg>
                  </button>
                </li>
              );
            })}
          </ul>
        ) : null}

        <textarea
          ref={field}
          value={text}
          rows={2}
          maxLength={8000}
          placeholder={chat?.messages?.length ? "Reply" : "Describe your video, or drop footage..."}
          aria-label="What you want"
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) send(event); }}
        />

        <div className="pb-field-rail">
          <div className="pb-rail-left">
            <button
              type="button"
              className="pb-attach"
              disabled={!onAttachFiles}
              aria-label="Attach media files"
              onClick={() => fileRef.current?.click()}
              title="Attach video, audio, images, fonts, or 3D models"
            >
              <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 3v10M3 8h10" /></svg>
              <span className="pb-attach-label">Attach</span>
            </button>
            <input
              ref={fileRef}
              type="file"
              multiple
              accept={ATTACH_ACCEPT}
              hidden
              aria-label="Attach media files"
              onChange={(event) => {
                const files = [...(event.target.files ?? [])];
                event.target.value = "";
                if (files.length) onAttachFiles?.(files);
              }}
            />

            {readiness.kind === "checking" ? (
              <span className="pb-agent-checking">Checking agents...</span>
            ) : activeEntry ? (
              <div className="pb-agent-wrap">
                <button
                  ref={agentTriggerRef}
                  type="button"
                  className={`pb-app pb-agent-trigger is-${activeEntry.state}${activeEntry.kind === app ? " on" : ""}${openMenu === "agent" ? " is-open" : ""}`}
                  aria-haspopup={hasAgentMenu ? "menu" : undefined}
                  aria-expanded={hasAgentMenu ? openMenu === "agent" : undefined}
                  disabled={running}
                  title={activeEntry.state === "signed-out" ? `Sign in required: ${activeEntry.signIn}` : `kino runs your ${activeEntry.label}`}
                  onClick={() => {
                    if (hasAgentMenu) setOpenMenu((current) => (current === "agent" ? null : "agent"));
                    else pick(activeEntry);
                  }}
                >
                  <span className="pb-dot" aria-hidden="true" />
                  <span>{activeEntry.label}</span>
                  {activeEntry.state === "signed-out" ? <span className="pb-tag-note">Signed out</span> : null}
                  {hasAgentMenu ? (
                    <svg className={`ui-icon pb-chevron${openMenu === "agent" ? " open" : ""}`} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                      <path d="M4.5 6.5L8 10l3.5-3.5" />
                    </svg>
                  ) : null}
                </button>
              </div>
            ) : readiness.kind === "none" ? (
              <div className="pb-agent-wrap">
                <button
                  type="button"
                  className="pb-app pb-agent-trigger is-missing"
                  title="No agent app found. Install an agent or connect via MCP."
                  onClick={() => {
                    if (onOpenMcpSettings) onOpenMcpSettings();
                    else onboardingActionRef.current?.focus();
                  }}
                >
                  <span className="pb-dot" aria-hidden="true" />
                  <span>No agent</span>
                </button>
              </div>
            ) : null}

            <button
              ref={formatTriggerRef}
              type="button"
              className={`pb-format-trigger${openMenu === "format" ? " is-open" : ""}`}
              aria-haspopup="dialog"
              aria-expanded={openMenu === "format"}
              aria-label={`Video format: ${formatTriggerText}`}
              disabled={running}
              title={`Video format (${activeSpec.width} x ${activeSpec.height})`}
              onClick={() => setOpenMenu((current) => (current === "format" ? null : "format"))}
            >
              <AspectIcon aspect={activeSpec.aspect} />
              <span>{formatTriggerText}</span>
              <svg className={`ui-icon pb-chevron${openMenu === "format" ? " open" : ""}`} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                <path d="M4.5 6.5L8 10l3.5-3.5" />
              </svg>
            </button>

            <button
              ref={fpsTriggerRef}
              type="button"
              className={`pb-fps-trigger${openMenu === "fps" ? " is-open" : ""}`}
              aria-haspopup="menu"
              aria-expanded={openMenu === "fps"}
              aria-label={`Frame rate: ${fpsTriggerText}`}
              disabled={running}
              title="Frame rate"
              onClick={() => setOpenMenu((current) => (current === "fps" ? null : "fps"))}
            >
              <span>{fpsTriggerText}</span>
              <svg className={`ui-icon pb-chevron${openMenu === "fps" ? " open" : ""}`} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                <path d="M4.5 6.5L8 10l3.5-3.5" />
              </svg>
            </button>
          </div>

          <button
            type="submit"
            className={`pb-send${canSend ? " is-ready" : ""}`}
            disabled={!canSend}
            aria-label="Send"
            title={uploadingMedia ? "Waiting for upload" : allSignedOut ? "Sign in to an agent app first" : "Send (Enter)"}
          >
            <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 13V3M3.5 7.5L8 3l4.5 4.5" /></svg>
          </button>
        </div>
      </div>

      {failed ? <p className="pb-problem" role="alert">{failed}</p> : null}

      {readiness.kind === "none" ? (
        <div className="pb-ready pb-setup-card pb-warn" role="region" aria-label="Agent setup">
          <div className="pb-ready-head">
            <span className="pb-ready-dot" aria-hidden="true" />
            <span className="pb-ready-title">No agent app found. Install one to start, or connect via MCP.</span>
          </div>
          <div className="pb-ready-actions">
            {AGENT_APP_DIRECTORY.map((entry, idx) => (
              <button
                key={entry.kind}
                ref={idx === 0 ? onboardingActionRef : undefined}
                type="button"
                className="pb-action pb-install-btn"
                onClick={() => openInstall(entry.kind)}
              >
                <span>Get {entry.label}</span>
              </button>
            ))}
            {onOpenMcpSettings ? (
              <button type="button" className="pb-action" onClick={onOpenMcpSettings}>Connect external agent (MCP)</button>
            ) : null}
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </div>
          {actionHint ? <p className="pb-ready-note" role="status">{actionHint}</p> : null}
        </div>
      ) : null}

      {signInRow ? (
        <div className="pb-ready pb-signin pb-warn" role="status">
          <div className="pb-ready-head">
            <span className="pb-ready-dot" aria-hidden="true" />
            <span className="pb-ready-title">Sign in to {signInRow.label}:</span>
          </div>
          <div className="pb-ready-actions">
            {hasDesktopSignIn ? (
              <button
                ref={onboardingActionRef}
                type="button"
                className="pb-action is-primary"
                onClick={() => launchSignIn(signInRow)}
              >
                Open Terminal
              </button>
            ) : null}
            {signInRow.signIn ? (
              <button
                ref={!hasDesktopSignIn ? onboardingActionRef : undefined}
                type="button"
                className="pb-copy-cmd"
                onClick={() => copyCommand(`signin-${signInRow.kind}`, signInRow.signIn)}
                title="Copy sign-in command"
              >
                <code>{signInRow.signIn}</code>
                <span>{copiedCmd === `signin-${signInRow.kind}` ? "Copied" : "Copy"}</span>
              </button>
            ) : null}
            {!allSignedOut && readyFallback ? (
              <button
                type="button"
                className="pb-action"
                onClick={() => { setSignedOutPrompt(null); setPicked(readyFallback.kind); }}
              >
                Use {readyFallback.label}
              </button>
            ) : null}
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </div>
          {actionHint ? <p className="pb-ready-note">{actionHint}</p> : null}
        </div>
      ) : null}

      {ffmpegProblem ? (
        <div className="pb-ready pb-warn" role="status">
          <div className="pb-ready-head">
            <span className="pb-ready-dot" aria-hidden="true" />
            <span className="pb-ready-title">
              {ffmpegOutdated
                ? `FFmpeg ${tools.ffmpeg.version ? `${tools.ffmpeg.version} ` : ""}needs an update (${(tools.ffmpeg.missingFilters ?? []).join(", ") || "5.1+"}) for video import and export:`
                : "FFmpeg missing: video import and export need"}
            </span>
          </div>
          <div className="pb-ready-actions">
            {ffmpegCmd.canCopy ? (
              <button type="button" className="pb-copy-cmd" onClick={() => copyCommand("ffmpeg", ffmpegCmd.command)}>
                <code>{ffmpegCmd.command}</code>
                <span>{copiedCmd === "ffmpeg" ? "Copied" : "Copy"}</span>
              </button>
            ) : (
              <code className="pb-inline-code">{ffmpegCmd.command}</code>
            )}
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </div>
        </div>
      ) : null}

      {ffprobeMissing ? (
        <div className="pb-ready pb-warn" role="status">
          <div className="pb-ready-head">
            <span className="pb-ready-dot" aria-hidden="true" />
            <span className="pb-ready-title">ffprobe missing: media import needs FFmpeg with ffprobe</span>
          </div>
          <div className="pb-ready-actions">
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </div>
        </div>
      ) : null}

      {screenPermNeeded ? (
        <div className="pb-ready pb-warn" role="status">
          <div className="pb-ready-head">
            <span className="pb-ready-dot" aria-hidden="true" />
            <span className="pb-ready-title">Screen Recording permission needed in System Settings</span>
          </div>
          <div className="pb-ready-actions">
            {hasSystemSettings ? (
              <button type="button" className="pb-action is-primary" onClick={openRecordingSettings}>
                Open System Settings
              </button>
            ) : null}
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Check again"}
            </button>
          </div>
        </div>
      ) : null}

      <div className="pb-starters" role="group" aria-label="Studio starters">
        {STUDIO_STARTERS.map((starter) => (
          <button
            key={starter.id}
            type="button"
            className={`pb-starter${selectedStarter === starter.id ? " on" : ""}`}
            onMouseEnter={() => onStarterFocus?.(starter.id)}
            onMouseLeave={() => onStarterFocus?.(selectedStarter)}
            onFocus={() => onStarterFocus?.(starter.id)}
            onBlur={() => onStarterFocus?.(selectedStarter)}
            onClick={() => pickStarter(starter)}
          >
            <StarterIcon id={starter.id} />
            <span>{starter.label}</span>
          </button>
        ))}
      </div>

      {openMenu === "agent" && agentPlace && portalRoot ? createPortal(
        <div
          ref={agentMenuRef}
          className={`pb-agent-menu${agentPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="menu"
          aria-label="The agent app kino starts"
          style={agentPlace.style}
          onKeyDown={onMenuKeyDown(agentMenuRef.current, closeAgentMenu)}
        >
          {found.map((entry) => (
            <button
              key={entry.kind}
              type="button"
              role="menuitemradio"
              aria-checked={entry.kind === app}
              className={`pb-agent-option is-${entry.state}${entry.kind === app ? " on" : ""}`}
              onClick={() => pick(entry)}
            >
              <span className="pb-dot" aria-hidden="true" />
              <span className="pb-agent-option-name">{entry.label}</span>
              {entry.state === "signed-out" ? <span className="pb-tag-note">Signed out</span> : null}
              {entry.kind === app ? (
                <svg className="ui-icon pb-check" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                  <path d="M3.5 8.5L6.5 11.5L12.5 4.5" />
                </svg>
              ) : null}
            </button>
          ))}
          {onOpenMcpSettings ? (
            <>
              <div className="pb-menu-sep" role="separator" />
              <button
                type="button"
                role="menuitem"
                className="pb-agent-option pb-menu-mcp"
                onClick={() => { setOpenMenu(null); onOpenMcpSettings(); }}
              >
                <svg className="ui-icon pb-menu-ico" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                  <path d="M6.5 9.5l3-3M5.2 7.2L3.5 8.9a2.4 2.4 0 003.4 3.4l1.7-1.7M10.8 8.8l1.7-1.7a2.4 2.4 0 00-3.4-3.4L7.4 5.4" />
                </svg>
                <span className="pb-agent-option-name">Connect external agent (MCP)</span>
              </button>
            </>
          ) : null}
        </div>,
        portalRoot,
      ) : null}

      {openMenu === "format" && formatPlace && portalRoot ? createPortal(
        <div
          ref={formatMenuRef}
          className={`pb-picker-menu pb-format-menu${formatPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="dialog"
          aria-label="Video format"
          style={formatPlace.style}
        >
          <div className="pb-picker-head">
            <span className="pb-picker-title">Format</span>
            <span className="pb-picker-dims">{activeSpec.width} x {activeSpec.height}</span>
          </div>
          <div className="pb-picker-section">
            <span className="pb-picker-section-label">Aspect ratio</span>
            <div className="pb-seg-row pb-seg-aspect" role="group" aria-label="Aspect ratio">
              {VIDEO_ASPECTS.map((entry) => {
                const selected = !activeSpec.custom && activeSpec.aspect === entry.id;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    className={`pb-seg-btn${selected ? " is-active" : ""}`}
                    aria-pressed={selected}
                    title={entry.label}
                    onClick={() => applySpecChange({ aspect: entry.id })}
                  >
                    <AspectIcon aspect={entry.id} />
                    <span>{entry.id}</span>
                  </button>
                );
              })}
            </div>
          </div>
          <div className="pb-picker-section">
            <span className="pb-picker-section-label">Resolution</span>
            <div className="pb-seg-row pb-seg-res" role="group" aria-label="Resolution">
              {VIDEO_RESOLUTIONS.map((entry) => {
                const selected = !activeSpec.custom && activeSpec.resolution === entry.id;
                return (
                  <button
                    key={entry.id}
                    type="button"
                    className={`pb-seg-btn${selected ? " is-active" : ""}`}
                    aria-pressed={selected}
                    onClick={() => applySpecChange({ resolution: entry.id })}
                  >
                    <span>{entry.label}</span>
                  </button>
                );
              })}
            </div>
          </div>
        </div>,
        portalRoot,
      ) : null}

      {openMenu === "fps" && fpsPlace && portalRoot ? createPortal(
        <div
          ref={fpsMenuRef}
          className={`pb-picker-menu pb-fps-menu${fpsPlace.above ? " is-above" : ""}${still ? " still" : ""}`}
          role="menu"
          aria-label="Frame rate"
          style={fpsPlace.style}
          onKeyDown={onMenuKeyDown(fpsMenuRef.current, closeFpsMenu)}
        >
          {EXPORT_FPS.map((rate) => {
            const selected = sameFps(activeSpec.fps, rate);
            return (
              <button
                key={rate}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                className={`pb-picker-option${selected ? " is-active" : ""}`}
                onClick={() => {
                  applySpecChange({ fps: rate });
                  setOpenMenu(null);
                }}
              >
                <span className="pb-picker-option-label">{fpsLabel(rate)} fps</span>
                {selected ? (
                  <svg className="ui-icon pb-check" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                    <path d="M3.5 8.5L6.5 11.5L12.5 4.5" />
                  </svg>
                ) : null}
              </button>
            );
          })}
        </div>,
        portalRoot,
      ) : null}
    </form>
  );
}
