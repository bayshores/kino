// The prompt box: where you type what you want while there is no visual video yet.
// kino starts your own agent app with it, in a chat kino runs (backend/agent/chat.mjs): the inline
// agent picker inside the composer footer shows the installed agent apps (GET agents), and the
// lines above the box show the chat so far. Once frame 1 lands, the stage takes over.
import { useCallback, useEffect, useRef, useState } from "react";
import { agentApps } from "./api.js";
import { copyText } from "./copyText.js";
import { cut } from "./format.js";
import { classifyStudioCall } from "./studioState.js";
import "./promptBox.css";

const APPS_KEPT_MS = 60_000;
const LINES_SHOWN = 6;
let known = null;
let asking = null;
let askingFresh = false;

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
 * signIn}], or null while the first answer is on its way, plus optional local tool readiness
 * (`tools`: { ffmpeg, ffprobe, gifski, recorder }). Asked once a minute at most for the whole
 * window, and only while `wanted`. `read(true)` looks again now.
 */
export function useAgentApps(wanted = true) {
  const [apps, setApps] = useState(() => known?.agents ?? null);
  const [tools, setTools] = useState(() => known?.tools ?? null);
  const read = useCallback((fresh = false) => {
    if (!asking || (fresh && !askingFresh)) {
      askingFresh = fresh;
      const request = agentApps(fresh)
        .then((value) => {
          known = { at: Date.now(), agents: value?.agents ?? [], tools: value?.tools ?? null };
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
    return asking.then(
      (entry) => {
        setApps(entry.agents);
        setTools(entry.tools);
        return entry.agents;
      },
      () => {
        setApps((value) => value ?? []);
        return [];
      },
    );
  }, []);
  useEffect(() => {
    if (wanted && (!known || Date.now() - known.at > APPS_KEPT_MS)) read();
    else if (wanted && known) {
      setApps(known.agents);
      setTools(known.tools);
    }
  }, [wanted, read]);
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

function mediaMetaText(item) {
  if (item.uploading) return "Uploading...";
  if (item.error) return "Failed";
  const parts = [];
  if (item.width && item.height) parts.push(`${item.width}x${item.height}`);
  if (Number.isFinite(item.duration) && item.duration > 0) parts.push(`${item.duration.toFixed(1)}s`);
  return parts.join(" · ");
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

/**
 * `chat` is the chat's view (state.js chat or chatNew) or null. `onSend(text, app, stagedMedia)`
 * sends a message (it rejects with the sentence to show), `onStop()` ends the running turn.
 * `setting` is settings.agents.app. `setup` is kept as a no-op for caller compatibility.
 */
export function PromptBox({
  chat,
  setting = "",
  setup: _setup = false,
  autoFocus = false,
  specBadge = "",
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
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const [signedOutPrompt, setSignedOutPrompt] = useState(null);
  const [selectedStarter, setSelectedStarter] = useState(null);
  const [sending, setSending] = useState(false);
  const [rechecking, setRechecking] = useState(false);
  const [copiedCmd, setCopiedCmd] = useState("");
  const [problem, setProblem] = useState("");
  const field = useRef(null);
  const fileRef = useRef(null);
  const agentMenuRef = useRef(null);
  const sendingRef = useRef(false);

  useEffect(() => { if (autoFocus) field.current?.focus(); }, [autoFocus]);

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
    if (!agentMenuOpen) return undefined;
    const onPointerDown = (event) => {
      if (!agentMenuRef.current?.contains(event.target)) setAgentMenuOpen(false);
    };
    const onKeyDown = (event) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setAgentMenuOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [agentMenuOpen]);

  const running = alive(chat);
  const readiness = readinessState(apps, { picked, chat, setting });
  const { found, app } = readiness;
  const allSignedOut = readiness.kind === "signed-out";
  const activeEntry = found.find((entry) => entry.kind === app) ?? readiness.signInTarget ?? found[0] ?? null;
  const uploadingMedia = stagedMedia.some((item) => item.uploading);
  const readyMedia = stagedMedia.filter((item) => item.src && !item.uploading && !item.error);
  const canSend = (Boolean(text.trim()) || readyMedia.length > 0) && !sending && !uploadingMedia && readiness.kind === "ready";

  const copyCommand = async (key, command) => {
    const ok = await copyText(command);
    if (ok) setCopiedCmd(key);
  };

  const recheck = async () => {
    if (rechecking) return;
    setRechecking(true);
    setProblem("");
    try { await readApps(true); } finally { setRechecking(false); }
  };

  const send = async (event) => {
    event?.preventDefault();
    const words = text.trim();
    if ((!words && readyMedia.length === 0) || sendingRef.current || uploadingMedia || readiness.kind !== "ready") return;
    sendingRef.current = true;
    setSending(true);
    setProblem("");
    try {
      await onSend(words, app, readyMedia);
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
    setAgentMenuOpen(false);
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
  const ffmpegMissing = tools?.ffmpeg?.ok === false;
  const screenPermNeeded = selectedStarter === "screen-recording" && tools?.recorder?.screenPermission === false;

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
              const meta = mediaMetaText(item);
              return (
                <li key={item.id} className={`pb-media-chip${item.uploading ? " is-uploading" : ""}${item.error ? " is-error" : ""}`}>
                  {isImage ? <img className="pb-media-thumb" src={item.src} alt="" /> : <MediaIcon mime={item.mime} name={item.name} />}
                  <span className="pb-media-name" title={item.name}>{cut(item.name, 24)}</span>
                  {meta ? <span className="pb-media-meta">{meta}</span> : null}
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
              onClick={() => fileRef.current?.click()}
              title="Attach video, audio, images, fonts, or 3D models"
            >
              <svg className="ui-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 3v10M3 8h10" /></svg>
              <span>Attach</span>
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
              <div className="pb-agent-wrap" ref={agentMenuRef}>
                <button
                  type="button"
                  className={`pb-app pb-agent-trigger is-${activeEntry.state}${activeEntry.kind === app ? " on" : ""}`}
                  aria-haspopup={found.length > 1 ? "menu" : undefined}
                  aria-expanded={found.length > 1 ? agentMenuOpen : undefined}
                  disabled={running}
                  title={activeEntry.state === "signed-out" ? activeEntry.signIn : `kino runs your ${activeEntry.label}`}
                  onClick={() => {
                    if (found.length > 1) setAgentMenuOpen((open) => !open);
                    else pick(activeEntry);
                  }}
                >
                  <span className="pb-dot" aria-hidden="true" />
                  <span>{activeEntry.label}</span>
                  {activeEntry.state === "signed-out" ? <span className="pb-tag-note">sign in</span> : null}
                  {found.length > 1 ? (
                    <svg className={`ui-icon pb-chevron${agentMenuOpen ? " open" : ""}`} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                      <path d="M4.5 6.5L8 10l3.5-3.5" />
                    </svg>
                  ) : null}
                </button>
                {agentMenuOpen && found.length > 1 ? (
                  <div className="pb-agent-menu" role="menu" aria-label="The agent app kino starts">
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
                        {entry.state === "signed-out" ? <span className="pb-tag-note">sign in</span> : null}
                        {entry.kind === app ? (
                          <svg className="ui-icon pb-check" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
                            <path d="M3.5 8.5L6.5 11.5L12.5 4.5" />
                          </svg>
                        ) : null}
                      </button>
                    ))}
                  </div>
                ) : null}
              </div>
            ) : null}

            {specBadge ? <span className="pb-spec">{specBadge}</span> : null}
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

      <div className="pb-starters" role="group" aria-label="Studio starters">
        {STUDIO_STARTERS.map((starter, index) => (
          <button
            key={starter.id}
            type="button"
            className={`pb-starter${selectedStarter === starter.id ? " on" : ""}`}
            style={{ "--i": index }}
            onMouseEnter={() => onStarterFocus?.(starter.id)}
            onMouseLeave={() => onStarterFocus?.(selectedStarter)}
            onFocus={() => onStarterFocus?.(starter.id)}
            onBlur={() => onStarterFocus?.(selectedStarter)}
            onClick={() => pickStarter(starter)}
          >
            {starter.label}
          </button>
        ))}
      </div>

      {readiness.kind === "none" ? (
        <div className="pb-ready" role="region" aria-label="Agent readiness">
          <span className="pb-quiet">No agent app found. Install Claude Code, Codex, or Antigravity, or connect via MCP.</span>
          <span className="pb-ready-actions">
            {onOpenMcpSettings ? (
              <button type="button" className="pb-action" onClick={onOpenMcpSettings}>Connect external agent (MCP)</button>
            ) : null}
            <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </span>
        </div>
      ) : null}

      {signInRow ? (
        <div className="pb-ready pb-signin" role="status">
          <span className="pb-quiet">Sign in to {signInRow.label}:</span>
          {signInRow.signIn ? (
            <button
              type="button"
              className="pb-copy-cmd"
              onClick={() => copyCommand(`signin-${signInRow.kind}`, signInRow.signIn)}
              title="Copy sign-in command"
            >
              <code>{signInRow.signIn}</code>
              <span>{copiedCmd === `signin-${signInRow.kind}` ? "Copied" : "Copy"}</span>
            </button>
          ) : null}
          <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
            {rechecking ? "Checking..." : "Recheck"}
          </button>
        </div>
      ) : null}

      {ffmpegMissing ? (
        <div className="pb-ready pb-warn" role="status">
          <span className="pb-quiet">FFmpeg missing: video import and export need</span>
          <button type="button" className="pb-copy-cmd" onClick={() => copyCommand("ffmpeg", "brew install ffmpeg")}>
            <code>brew install ffmpeg</code>
            <span>{copiedCmd === "ffmpeg" ? "Copied" : "Copy"}</span>
          </button>
        </div>
      ) : null}

      {screenPermNeeded ? (
        <div className="pb-ready pb-warn" role="status">
          <span className="pb-quiet">Screen Recording permission needed in System Settings</span>
          <button type="button" className="pb-action" disabled={rechecking} onClick={recheck}>
            {rechecking ? "Checking..." : "Check again"}
          </button>
        </div>
      ) : null}
    </form>
  );
}
