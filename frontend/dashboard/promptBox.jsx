// The prompt box: where you type what you want while there is no visual video yet.
// Supports all 5 D03-family Tahoe glass dock layouts (tahoe-glass, split-islands,
// two-tier-console, sculpted-cradle, whisper-rail), inline Attach, Agent picker with
// custom 3-bar kinetic signal mark, Format picker, FPS picker, and dimensional launch keys.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  ffmpegCommandInfo,
  needsReadinessAttention,
  openInstallForAgent,
  openScreenRecordingSettings,
  openSignInTerminal,
  pickedApp,
  readinessState,
  refreshAgentApps,
  useAgentApps,
} from "./agentApps.js";
import { copyText } from "./copyText.js";
import { cut } from "./format.js";
import { portalRootFor, useAnchoredPopover } from "./popover.js";
import { AspectIcon, MediaIcon, mediaMetaTokens, PromptMenus, PromptReadinessBanners, resolutionLabel, StarterIcon } from "./promptMenus.jsx";
import { classifyStudioCall } from "./studioState.js";
import { dimensionsForFormat } from "../../engine/blocks/formats.js";
import { fpsLabel } from "../../engine/frameRate.js";
import "./promptBox.css";

export {
  ffmpegCommandInfo,
  needsReadinessAttention,
  openInstallForAgent,
  openScreenRecordingSettings,
  openSignInTerminal,
  pickedApp,
  readinessState,
  refreshAgentApps,
  useAgentApps,
};

const LINES_SHOWN = 6;
const POPOVER_GAP = 8;
const POPOVER_EDGE = 8;
const DEFAULT_VIDEO_SPEC = Object.freeze({
  aspect: "16:9",
  resolution: "1080p",
  width: 1920,
  height: 1080,
  fps: 30,
  custom: false,
});

const DOCK_DEFAULT_CTA = Object.freeze({
  "tahoe-glass": "Make it",
  "split-islands": "Roll",
  "two-tier-console": "Start",
  "sculpted-cradle": "Go",
  "whisper-rail": "Roll",
});

const BANNED_CTA_GLYPHS = /[\u2190-\u21ff\u25b2-\u25c5\u2726-\u2728\u27a1-\u27af\u2b05-\u2b07]/g;

/** Clean natural launch copy for the primary button (never arrows, triangles, wedges, or sparkles). */
export function resolveSendLabel(dockLayout = "tahoe-glass", editionCta = "") {
  const fallback = DOCK_DEFAULT_CTA[dockLayout] ?? "Make it";
  const cleaned = String(editionCta ?? "").replace(BANNED_CTA_GLYPHS, "").replace(/\s+/g, " ").trim();
  return cleaned || fallback;
}

/** Clickable studio starters: short labels, direct starter asks. */
export const STUDIO_STARTERS = Object.freeze([
  { id: "3d-scene", label: "3D scene", prompt: "Build a 3D scene with lighting and camera motion: " },
  { id: "hand-drawn", label: "Hand-drawn", prompt: "Animate with hand-drawn boiling outlines and sketched marks: " },
  { id: "screen-recording", label: "Screen recording", prompt: "Record my screen and add smooth click zooms for: " },
  { id: "subject-cutout", label: "Subject cut-out", prompt: "Cut out the main subject and layer bold type behind it: " },
  { id: "rive-animation", label: "Rive animation", prompt: "Build around a rigged Rive animation for: " },
]);

const ATTACH_ACCEPT = "video/*,audio/*,image/*,.glb,.gltf,.riv,.cube,.ttf,.otf,.woff2,.m4v,.mov";
const alive = (chat) => chat?.state === "starting" || chat?.state === "running";

/** Prefills an empty prompt, swaps an untouched starter, or appends cleanly to existing words. */
export function applyStarter(current, prompt) {
  const raw = String(current ?? "");
  const trimmed = raw.trim();
  if (!trimmed) return prompt;
  if (STUDIO_STARTERS.some((starter) => starter.prompt.trim() === trimmed)) return prompt;
  return `${raw.trimEnd()} ${prompt}`;
}

/** Custom minimal 3-bar kinetic signal mark (replaces circular green status dots). */
function AgentSignalMark({ state = "unknown", running = false }) {
  return (
    <svg
      className={`pb-signal is-${state}${running ? " is-running" : ""}`}
      viewBox="0 0 14 14"
      aria-hidden="true"
      focusable="false"
    >
      <rect className="pb-signal-bar b1" x="1.5" y="7.5" width="2.3" height="5" rx="1.15" />
      <rect className="pb-signal-bar b2" x="5.85" y="4.5" width="2.3" height="8" rx="1.15" />
      <rect className="pb-signal-bar b3" x="10.2" y="1.5" width="2.3" height="11" rx="1.15" />
    </svg>
  );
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
  onPromptTextChange,
  dockLayout = "tahoe-glass",
  ctaLabel = "",
  placeholder = "",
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

  const activeDock = DOCK_DEFAULT_CTA[dockLayout] ? dockLayout : "tahoe-glass";

  const propSpecKey = videoSpec
    ? `${videoSpec.aspect}|${videoSpec.resolution}|${videoSpec.width}|${videoSpec.height}|${videoSpec.fps}|${Boolean(videoSpec.custom)}`
    : "";
  useEffect(() => { setLocalSpec(null); }, [propSpecKey]);

  const activeSpec = localSpec ?? videoSpec ?? DEFAULT_VIDEO_SPEC;

  useEffect(() => { if (autoFocus) field.current?.focus(); }, [autoFocus, focusKey]);

  useEffect(() => {
    if (!initialPrompt) return;
    setText(initialPrompt);
    onPromptTextChange?.(initialPrompt);
    onInitialPromptConsumed?.();
    const input = field.current;
    if (!input) return;
    input.focus();
    const moveEnd = () => { input.setSelectionRange?.(initialPrompt.length, initialPrompt.length); };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(moveEnd);
    else moveEnd();
  }, [initialPrompt, onInitialPromptConsumed, onPromptTextChange]);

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

  const agentPlace = useAnchoredPopover({ open: openMenu === "agent", triggerRef: agentTriggerRef, menuRef: agentMenuRef, onClose: closeAgentMenu, prefer: "above", gap: POPOVER_GAP, edge: POPOVER_EDGE });
  const formatPlace = useAnchoredPopover({ open: openMenu === "format", triggerRef: formatTriggerRef, menuRef: formatMenuRef, onClose: closeFormatMenu, prefer: "above", gap: POPOVER_GAP, edge: POPOVER_EDGE });
  const fpsPlace = useAnchoredPopover({ open: openMenu === "fps", triggerRef: fpsTriggerRef, menuRef: fpsMenuRef, onClose: closeFpsMenu, prefer: "above", gap: POPOVER_GAP, edge: POPOVER_EDGE });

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
    if (result?.ok) setActionHint(`Terminal opened for ${entry.label}. Switch back to kino after signing in.`);
    else if (result?.error) setActionHint(result.error);
  };

  const openInstall = async (kind) => {
    const result = await openInstallForAgent(kind);
    if (result?.ok === false && result.error) setActionHint(result.error);
  };

  const openRecordingSettings = async () => {
    const result = await openScreenRecordingSettings();
    if (result?.ok) setActionHint("Enable Screen Recording for kino, then return here.");
    else if (result?.error) setActionHint(result.error);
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
    onPromptTextChange?.(next);
    setSelectedStarter(starter.id);
    onStarterFocus?.(starter.id);
    const input = field.current;
    if (!input) return;
    input.focus();
    const moveEnd = () => { input.setSelectionRange?.(next.length, next.length); };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(moveEnd);
    else moveEnd();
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

  const formatTriggerText = activeSpec.custom
    ? `${activeSpec.width}x${activeSpec.height}`
    : `${activeSpec.aspect} ${resolutionLabel(activeSpec.resolution)}`;
  const fpsTriggerText = `${fpsLabel(activeSpec.fps)} fps`;
  const portalRoot = portalRootFor(field.current);
  const sendText = resolveSendLabel(activeDock, ctaLabel);
  const showKeycap = activeDock === "sculpted-cradle" || activeDock === "whisper-rail";
  const showSlit = activeDock === "split-islands";
  const showAttachWord = activeDock === "two-tier-console" || activeDock === "sculpted-cradle";
  const promptPlaceholder = chat?.messages?.length
    ? "Reply"
    : (placeholder || "Describe your video, or drop footage...");

  const stagedMediaList = stagedMedia.length > 0 ? (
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
  ) : null;

  const textareaEl = (
    <textarea
      ref={field}
      value={text}
      rows={activeDock === "sculpted-cradle" ? 2 : 1}
      maxLength={8000}
      placeholder={promptPlaceholder}
      aria-label="What you want"
      onChange={(event) => {
        const nextVal = event.target.value;
        setText(nextVal);
        onPromptTextChange?.(nextVal);
      }}
      onKeyDown={(event) => {
        if (event.nativeEvent?.isComposing) return;
        if (event.key === "Enter" && (!event.shiftKey || event.metaKey || event.ctrlKey)) {
          send(event);
        }
      }}
    />
  );

  const attachButtonEl = (
    <>
      <button
        type="button"
        className={`pb-attach${showAttachWord ? " has-label" : " is-compact"}`}
        disabled={!onAttachFiles}
        aria-label="Attach media files"
        onClick={() => fileRef.current?.click()}
        title="Attach video, audio, images, fonts, or 3D models"
      >
        <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 3.2v9.6M3.2 8h9.6" /></svg>
        {showAttachWord ? <span className="pb-attach-label">Attach</span> : null}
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
    </>
  );

  const formatButtonEl = (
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
  );

  const fpsButtonEl = (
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
  );

  const agentButtonEl = readiness.kind === "checking" ? (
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
        <AgentSignalMark state={activeEntry.state} running={running && !still} />
        <span className="pb-agent-name">{activeEntry.label}</span>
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
        <AgentSignalMark state="missing" running={false} />
        <span>No agent</span>
      </button>
    </div>
  ) : null;

  const sendButtonEl = (
    <button
      type="submit"
      className={`pb-send pb-send-${activeDock}${canSend ? " is-ready" : ""}`}
      disabled={!canSend}
      aria-label={sendText}
      title={uploadingMedia ? "Waiting for upload" : allSignedOut ? "Sign in to an agent app first" : `${sendText} (Enter)`}
    >
      {showSlit ? <span className="pb-send-slit" aria-hidden="true" /> : null}
      <span className="pb-send-label">{sendText}</span>
      {showKeycap ? <span className="pb-send-kbd" aria-hidden="true">⌘↩</span> : null}
    </button>
  );

  const startersEl = (
    <div
      className={`pb-starters pb-starters-${activeDock}`}
      role="group"
      aria-label="Studio starters"
    >
      {STUDIO_STARTERS.map((starter) => (
        <button
          key={starter.id}
          type="button"
          className={`pb-starter${selectedStarter === starter.id ? " on" : ""}`}
          aria-pressed={selectedStarter === starter.id}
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
  );

  return (
    <form className="prompt-box" data-dock={activeDock} onSubmit={send} aria-label="Ask your agent for a video">
      {lines.length || running ? (
        <div className="pb-chat" role="log" aria-live="polite" aria-label="The chat with your agent">
          {lines.map((line) => <p key={line.id} className={`pb-line from-${line.from}`}>{line.text}</p>)}
          {running ? (
            <p className="pb-line from-agent now">
              <AgentSignalMark state="ready" running={!still} />
              {toolActivity ? <span className="pb-tool-tag">{toolActivity.tag}</span> : null}
              <span className="pb-now-text">{now}</span>
              <button type="button" className="pb-stop" onClick={() => onStop()} title="Stop your agent">Stop</button>
            </p>
          ) : null}
        </div>
      ) : null}

      {activeDock !== "two-tier-console" ? startersEl : null}

      {activeDock === "split-islands" ? (
        <div className="pb-field pb-split-wrap">
          <div className="pb-island pb-island-prompt">
            {stagedMediaList}
            <div className="pb-inline-input">
              {attachButtonEl}
              {textareaEl}
            </div>
          </div>
          <div className="pb-island pb-island-controls pb-field-rail">
            <div className="pb-rail-left">
              {formatButtonEl}
              {fpsButtonEl}
              {agentButtonEl}
            </div>
            {sendButtonEl}
          </div>
        </div>
      ) : activeDock === "two-tier-console" ? (
        <div className="pb-field pb-two-tier">
          <div className="pb-tier-top">
            {stagedMediaList}
            <div className="pb-inline-input">
              {textareaEl}
              {sendButtonEl}
            </div>
          </div>
          <div className="pb-tier-shelf pb-field-rail">
            <div className="pb-rail-left">
              {attachButtonEl}
              {formatButtonEl}
              {fpsButtonEl}
              {agentButtonEl}
            </div>
            {startersEl}
          </div>
        </div>
      ) : activeDock === "sculpted-cradle" ? (
        <div className="pb-field pb-cradle">
          {stagedMediaList}
          {textareaEl}
          <div className="pb-field-rail">
            <div className="pb-rail-left">
              {attachButtonEl}
              {formatButtonEl}
              {fpsButtonEl}
              {agentButtonEl}
            </div>
            {sendButtonEl}
          </div>
        </div>
      ) : (
        <div className={`pb-field pb-single-dock pb-dock-${activeDock}`}>
          {stagedMediaList}
          <div className="pb-field-rail pb-single-row">
            <div className="pb-inline-input">
              {attachButtonEl}
              {textareaEl}
            </div>
            <div className="pb-rail-left">
              {formatButtonEl}
              {fpsButtonEl}
              {agentButtonEl}
            </div>
            {sendButtonEl}
          </div>
        </div>
      )}

      {failed ? <p className="pb-problem" role="alert">{failed}</p> : null}

      <PromptReadinessBanners
        readiness={readiness}
        signInRow={signInRow}
        allSignedOut={allSignedOut}
        readyFallback={readyFallback}
        tools={tools}
        selectedStarter={selectedStarter}
        hasDesktopSignIn={hasDesktopSignIn}
        hasSystemSettings={hasSystemSettings}
        onboardingActionRef={onboardingActionRef}
        copiedCmd={copiedCmd}
        actionHint={actionHint}
        rechecking={rechecking}
        onOpenInstall={openInstall}
        onOpenMcpSettings={onOpenMcpSettings}
        onLaunchSignIn={launchSignIn}
        onCopyCommand={copyCommand}
        onUseFallback={(kind) => { setSignedOutPrompt(null); setPicked(kind); }}
        onOpenRecordingSettings={openRecordingSettings}
        onRecheck={recheck}
      />

      <PromptMenus
        openMenu={openMenu}
        portalRoot={portalRoot}
        still={still}
        found={found}
        app={app}
        activeSpec={activeSpec}
        agentMenuRef={agentMenuRef}
        agentPlace={agentPlace}
        closeAgentMenu={closeAgentMenu}
        formatMenuRef={formatMenuRef}
        formatPlace={formatPlace}
        fpsMenuRef={fpsMenuRef}
        fpsPlace={fpsPlace}
        closeFpsMenu={closeFpsMenu}
        onPickAgent={pick}
        onOpenMcpSettings={onOpenMcpSettings}
        onApplySpec={applySpecChange}
        onCloseAll={() => setOpenMenu(null)}
      />
    </form>
  );
}
