// Built-in Chat panel for kino: quiet active agent header with Stop, chronological conversation
// stream merging chat messages, frame-pinned user comments, and collapsible inline work-step
// groups, plus a bottom chat composer with 1-click "+" Studio Picker and "Comment on frame".
import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { agentLog, boxChat, isWorking, rowSentence } from "./agentView.js";
import { AGENT_APP_DIRECTORY, openSignInTerminal, pickedApp, useAgentApps } from "./promptBox.jsx";
import { copyText } from "./copyText.js";
import { noteState, timeOfDay } from "./format.js";
import { needsYouRows } from "./state.js";
import * as server from "./api.js";
import { Glyph } from "./live.jsx";
import { ToolIcon } from "./voice.jsx";
import { Tooltip } from "./tooltip.jsx";
import { classifyStudioCall, externalMcpSession, MCP_LINGER_MS, STUDIO_PICKER_TOOLS } from "./studioState.js";
import "./chatView.css";

export { externalMcpSession };

const APP_KIND_LABELS = {
  "claude-code": "Claude Code",
  codex: "Codex",
  antigravity: "Antigravity",
  "claude-desktop": "Claude",
  cursor: "Cursor",
  vscode: "VS Code",
};

const normalizeText = (text) => String(text ?? "").replace(/\s+/g, " ").trim().toLowerCase();

/** Formats seconds for a clickable frame timestamp chip (e.g. 4.2 -> "0:04"). */
export function frameTimestamp(seconds) {
  const whole = Math.max(0, Math.floor(Number(seconds) || 0));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

function parseTimeMs(iso, fallback = 0) {
  const ms = Date.parse(iso ?? "");
  return Number.isFinite(ms) ? ms : fallback;
}

const SIGN_IN_ERROR_TEXT = /not (logged|signed) in|logged out|sign in|log ?in|unauthenticated|authentication/i;

function signInMetaFor(kind, label = "") {
  const known = AGENT_APP_DIRECTORY.find((entry) => entry.kind === kind);
  if (known) return { kind: known.kind, label: label || known.label, signIn: known.signIn };
  return { kind: kind || null, label: label || "Agent", signIn: "" };
}

/**
 * Quiet active agent bar state: active app name ("Claude Code", "Codex", "Antigravity", or "Agent"),
 * connection mode ("mcp" | "builtin" | "none"), plain status ("Ready", "Working", "Connected",
 * "Paused", "Stopped", "Sign in", or "No agent"), and whether Stop, Pause/Resume, or Sign-in
 * guidance is shown.
 */
export function chatAgentStatus(data, agent, apps = null, now = Date.now()) {
  const chat = boxChat(data);
  const picked = pickedApp(apps, { chat, setting: data?.settings?.agents?.app ?? "" });
  const pickedEntry = picked.found.find((entry) => entry.kind === picked.app) ?? null;
  const kindKey = String(agent?.kind ?? "").toLowerCase();
  const mcp = externalMcpSession(data, agent, now);
  const chatRunning = chat?.state === "starting" || chat?.state === "running";
  const agentBusy = Boolean(agent && isWorking(data, agent, now));
  const stopped = Boolean(chat && (chat.stopped || chat.state === "failed") && !chatRunning && !agentBusy);
  const failedSignedOut = Boolean(chat && chat.state === "failed" && !chat.stopped && SIGN_IN_ERROR_TEXT.test(chat.error ?? ""));

  const connectionMode = mcp.active ? "mcp" : (chat || picked.app) ? "builtin" : "none";
  let appLabel = connectionMode === "mcp"
    ? mcp.appLabel
    : (chat?.label || pickedEntry?.label || APP_KIND_LABELS[kindKey] || "Agent");

  let status = "Ready";
  let statusKind = "ready";
  let needsSignIn = false;
  let needsSetup = false;
  let signInTarget = null;

  if (connectionMode === "mcp") {
    if (mcp.paused) {
      status = "Paused";
      statusKind = "paused";
    } else if (mcp.working || agentBusy) {
      status = "Working";
      statusKind = "working";
    } else {
      status = "Connected";
      statusKind = "ready";
    }
  } else if (chatRunning || agentBusy) {
    status = "Working";
    statusKind = "working";
  } else if (apps !== null && picked.found.length === 0) {
    status = "No agent";
    statusKind = "missing";
    needsSetup = true;
  } else if (
    (apps !== null && !picked.app && picked.found.length > 0)
    || (apps !== null && chat?.app && picked.found.some((entry) => entry.kind === chat.app && entry.state === "signed-out"))
    || failedSignedOut
  ) {
    const signedOutEntry = (chat?.app && picked.found.find((entry) => entry.kind === chat.app && entry.state === "signed-out"))
      ?? picked.found.find((entry) => entry.state === "signed-out")
      ?? null;
    signInTarget = signedOutEntry
      ? { kind: signedOutEntry.kind, label: signedOutEntry.label, signIn: signedOutEntry.signIn || signInMetaFor(signedOutEntry.kind).signIn }
      : signInMetaFor(chat?.app, chat?.label);
    if (signInTarget?.label) appLabel = signInTarget.label;
    status = "Sign in";
    statusKind = "signed-out";
    needsSignIn = true;
  } else if (stopped) {
    status = "Stopped";
    statusKind = "stopped";
  }

  return {
    appLabel,
    appKind: connectionMode === "mcp" ? (agent?.kind ?? null) : (signInTarget?.kind ?? chat?.app ?? picked.app ?? null),
    connectionMode,
    status,
    statusKind,
    needsSignIn,
    needsSetup,
    signInTarget,
    paused: Boolean(data?.hold?.on),
    canStop: chatRunning,
    canToggleHold: connectionMode === "mcp",
  };
}

/**
 * Picks the most informative studio tag & summary for a collapsible group of tool calls.
 * Studio-specific calls (3D, Rive, Hand-drawn, Cut-out, Line art, Tracking, Recording, Audio,
 * Beat sync) take priority over generic Look/Inspect calls so the user sees the real craft step.
 */
function summarizeWorkGroup(steps) {
  const CRAFT_PRIORITY = new Set([
    "3d-scene", "rive", "hand-drawn", "line-art-trace", "cut-out",
    "object-track", "screen-recording", "optical-flow", "voice-isolation",
    "beat-sync", "color-grade", "particles-light",
  ]);
  const ACTION_PRIORITY = new Set(["render", "check"]);
  const classified = steps.map((step) => ({
    step,
    info: classifyStudioCall({ verb: step.verb, label: step.text, why: step.said }),
  }));
  const primary = classified.findLast((entry) => CRAFT_PRIORITY.has(entry.info.id))
    ?? classified.findLast((entry) => entry.step.kind === "write")
    ?? classified.findLast((entry) => ACTION_PRIORITY.has(entry.info.id))
    ?? classified.at(-1);
  const headline = primary ? rowSentence(primary.step, Boolean(primary.step.current)).replace(/\.$/, "") : "Updated video";
  const tag = primary?.info?.tag ?? "Work";
  return { tag, headline };
}

/**
 * Builds the chronological Chat timeline by merging:
 * 1. Built-in chat messages (`data.chat.messages`),
 * 2. User notes & frame-pinned comments (`data.agent.notes`, deduplicated against matching chat messages),
 * 3. Collapsible inline work-step groups from `agentLog(data, agent)` anchored between messages.
 */
export function buildChatTimeline(data, agent) {
  const chat = boxChat(data);
  const chatMessages = Array.isArray(chat?.messages) ? chat.messages : [];
  const rawNotes = Array.isArray(data?.agent?.notes) ? data.agent.notes : [];
  const logRows = agent ? agentLog(data, agent, 60) : [];
  const rawCalls = Array.isArray(data?.calls) ? data.calls : [];

  // Map logRow keys back to full ISO timestamps when available so chronological merging is exact.
  const callTimesByKey = new Map();
  let callIdx = 0;
  for (const call of rawCalls) {
    if (call.by === "you" || call.approved) continue;
    callTimesByKey.set(`${call.at ?? ""}/${callIdx}`, call.at ?? null);
    callIdx += 1;
  }

  // Build user + agent chat messages first.
  const events = [];
  const userChatFingerprints = [];
  let order = 0;

  for (const msg of chatMessages) {
    if (!msg || typeof msg.text !== "string" || !msg.text.trim()) continue;
    const ms = parseTimeMs(msg.at, 0);
    const from = msg.from === "you" ? "you" : "agent";
    if (from === "you") {
      userChatFingerprints.push({ norm: normalizeText(msg.text), ms });
    }
    events.push({
      kind: "message",
      id: `chat-${msg.id ?? order}`,
      from,
      text: msg.text.trim(),
      at: msg.at ? timeOfDay(msg.at) : "",
      ms,
      rank: from === "you" ? 0 : 2,
      order: order++,
    });
  }

  // Merge user notes & frame-pinned comments, skipping duplicates already represented in chat messages.
  for (const note of rawNotes) {
    if (!note || typeof note.text !== "string" || !note.text.trim()) continue;
    const norm = normalizeText(note.text);
    const ms = parseTimeMs(note.createdAt ?? note.at, 0);
    const isPinned = note.time != null || Boolean(note.area) || Boolean(note.layer);
    const dup = userChatFingerprints.some((fp) => (
      fp.norm === norm && (!isPinned || (ms > 0 && fp.ms > 0 && Math.abs(fp.ms - ms) <= 60_000))
    ));
    if (dup && !isPinned) continue;
    if (dup && isPinned) {
      // Attach frame-pin metadata onto the matching chat message rather than showing two bubbles.
      const existing = events.find((ev) => ev.kind === "message" && ev.from === "you" && normalizeText(ev.text) === norm);
      if (existing) {
        existing.time = note.time;
        existing.sceneId = note.sceneId ?? null;
        existing.layer = note.layer ?? null;
        existing.noteStatus = note.status ?? null;
        continue;
      }
    }
    const stateInfo = noteState(note);
    events.push({
      kind: "note",
      id: `note-${note.id ?? order}`,
      noteId: note.id ?? null,
      from: "you",
      text: note.text.trim(),
      at: (note.createdAt ?? note.at) ? timeOfDay(note.createdAt ?? note.at) : "",
      ms,
      time: note.time ?? null,
      sceneId: note.sceneId ?? null,
      layer: note.layer ?? null,
      urgent: Boolean(note.urgent),
      statusWord: stateInfo.word,
      reply: note.reply ?? null,
      rank: 0,
      order: order++,
    });
  }

  // Convert agent log rows into timestamped step items before grouping into work bursts.
  const stepEntries = logRows.map((row, idx) => {
    let iso = callTimesByKey.get(row.key) ?? null;
    if (!iso && row.key && row.key.includes("/")) {
      const prefix = row.key.slice(0, row.key.lastIndexOf("/"));
      if (prefix && prefix !== "running" && Number.isFinite(Date.parse(prefix))) iso = prefix;
    }
    if (!iso && row.current) {
      iso = data?.live?.latest?.[agent?.id]?.at ?? new Date().toISOString();
    }
    const ms = parseTimeMs(iso, 0);
    return { row, ms, order: idx };
  });

  // Sort messages/notes first so we can bucket work steps cleanly between them.
  events.sort((a, b) => {
    if (a.ms && b.ms && a.ms !== b.ms) return a.ms - b.ms;
    if (a.rank !== b.rank) return a.rank - b.rank;
    return a.order - b.order;
  });

  // Group consecutive work steps: start a new group whenever a chat message falls in between
  // or when there is a > 5 min gap between steps.
  const workGroups = [];
  const messageTimes = events.map((ev) => ev.ms).filter((ms) => ms > 0);
  const GAP_MS = 5 * 60 * 1000;

  let current = null;
  for (const entry of stepEntries) {
    const prev = current?.entries.at(-1) ?? null;
    const messageBetween = Boolean(
      prev && prev.ms > 0 && entry.ms > 0 &&
      messageTimes.some((mt) => mt > prev.ms && mt < entry.ms)
    );
    const bigGap = Boolean(prev && prev.ms > 0 && entry.ms > 0 && (entry.ms - prev.ms) > GAP_MS);
    if (!current || messageBetween || bigGap) {
      current = { entries: [entry] };
      workGroups.push(current);
    } else {
      current.entries.push(entry);
    }
  }

  for (let g = 0; g < workGroups.length; g += 1) {
    const steps = workGroups[g].entries.map((e) => e.row);
    const firstMs = workGroups[g].entries.find((e) => e.ms > 0)?.ms ?? 0;
    const lastEntry = workGroups[g].entries.at(-1);
    const { tag, headline } = summarizeWorkGroup(steps);
    const hasRunning = steps.some((s) => s.current || s.result?.mark === "running");
    const hasSee = steps.some((s) => s.images > 0);
    const lastUndo = [...steps].reverse().find((s) => s.rev != null)?.rev ?? null;
    events.push({
      kind: "work",
      id: `work-${steps[0]?.key ?? g}`,
      tag,
      headline,
      count: steps.length,
      running: hasRunning,
      steps,
      hasSee,
      undoRev: lastUndo,
      at: lastEntry?.row?.at ?? "",
      ms: firstMs || (lastEntry?.ms ?? 0),
      rank: 1,
      order: order++,
    });
  }

  events.sort((a, b) => {
    if (a.ms && b.ms && a.ms !== b.ms) return a.ms - b.ms;
    if (a.ms === b.ms && a.rank !== b.rank) return a.rank - b.rank;
    return a.order - b.order;
  });

  return events;
}

/** One collapsible inline work-step group inside the Chat stream. */
function WorkGroupRow({ group, defaultOpen = false, undoBusy = false, onSee, onUndo }) {
  const [open, setOpen] = useState(Boolean(defaultOpen));
  const toggledRef = useRef(false);
  useEffect(() => {
    if (defaultOpen && !toggledRef.current) setOpen(true);
  }, [defaultOpen]);
  const extraCount = group.count > 1 ? group.count - 1 : 0;
  return (
    <div className={`chat-item chat-work${open ? " open" : ""}${group.running ? " is-running" : ""}`}>
      <button
        type="button"
        className="chat-work-toggle"
        aria-expanded={open}
        onClick={() => { toggledRef.current = true; setOpen((value) => !value); }}
      >
        <span className="chat-work-tag">{group.tag}</span>
        <span className="chat-work-summary" title={group.headline}>
          {group.headline}
          {extraCount > 0 ? <span className="chat-work-more"> +{extraCount} {extraCount === 1 ? "step" : "steps"}</span> : null}
        </span>
        {group.at ? <span className="chat-work-at">{group.at}</span> : null}
        <span className="chat-work-chevron" aria-hidden="true"><ToolIcon name="down" /></span>
      </button>
      {open ? (
        <ul className="chat-work-steps" role="list">
          {group.steps.map((step) => (
            <li key={step.key} className={`chat-step${step.current ? " is-current" : ""}`}>
              <span className={`chat-step-icon v-${step.kind}`} aria-hidden="true"><ToolIcon name={step.verb} /></span>
              <span className="chat-step-text" title={step.text}>
                {rowSentence(step, Boolean(step.current))}
                {step.count > 1 ? <span className="chat-step-count"> ×{step.count}</span> : null}
              </span>
              {step.images > 0 || step.rev != null ? (
                <span className="chat-step-actions">
                  {step.images > 0 ? (
                    <Tooltip label="See the frames inspected">
                      <button type="button" className="tb chat-step-btn" onClick={() => onSee?.()}>
                        <Glyph name="eye" /> See
                      </button>
                    </Tooltip>
                  ) : null}
                  {step.rev != null ? (
                    <Tooltip label="Undo this edit">
                      <button type="button" className="tb chat-step-btn" disabled={undoBusy} onClick={() => onUndo?.(step.rev)}>
                        <Glyph name="undo" /> Undo
                      </button>
                    </Tooltip>
                  ) : null}
                </span>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

/**
 * The built-in Chat panel: active agent header, chronological conversation stream with inline
 * collapsible work steps, live streaming reply indicator, and composer with "+" Studio Picker.
 */
export function ChatView({
  data,
  agent,
  still = false,
  now,
  undoBusy = false,
  onSendChat,
  onStopChat,
  onToggleHold,
  onNoteSent,
  onPoint,
  onSeek,
  onSee,
  onUndo,
  onOpenLibrary,
  onOpenAgentSettings,
  initialApps,
  dimmed = false,
}) {
  const [liveApps, readApps] = useAgentApps(initialApps === undefined);
  const apps = initialApps !== undefined ? initialApps : liveApps;
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [rechecking, setRechecking] = useState(false);
  const [copiedCmd, setCopiedCmd] = useState(false);
  const [statusNote, setStatusNote] = useState(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerPos, setPickerPos] = useState(null);
  const [mcpTick, setMcpTick] = useState(0);
  const streamRef = useRef(null);
  const stickRef = useRef(true);
  const inputRef = useRef(null);
  const pickerRef = useRef(null);
  const plusRef = useRef(null);
  const composerRef = useRef(null);

  const chat = boxChat(data);
  const effectiveNow = now ?? Date.now();
  const mcp = useMemo(() => externalMcpSession(data, agent, effectiveNow), [data, agent, effectiveNow, mcpTick]);
  const header = useMemo(() => chatAgentStatus(data, agent, apps, effectiveNow), [data, agent, apps, effectiveNow, mcpTick]);
  const timeline = useMemo(() => buildChatTimeline(data, agent), [data, agent]);
  const streaming = chat?.state === "starting" || chat?.state === "running";
  const waitingForYou = needsYouRows(data).length > 0;
  const streamingWords = streaming
    ? (String(chat?.words ?? "").trim() || (chat?.state === "starting" ? `Starting ${header.appLabel}...` : "Working in kino..."))
    : "";

  // External MCP live mode: expand the newest work group when no built-in chat messages exist,
  // and show a live breathing row while an MCP call runs or within MCP_LINGER_MS (4 s) after.
  const mcpLiveMode = header.connectionMode === "mcp" && !timeline.some((item) => item.kind === "message");
  const lastWorkIndex = useMemo(() => {
    for (let i = timeline.length - 1; i >= 0; i -= 1) {
      if (timeline[i].kind === "work") return i;
    }
    return -1;
  }, [timeline]);
  const mcpCallAge = mcp.lastCallAt != null ? effectiveNow - mcp.lastCallAt : Infinity;
  const mcpRecentCall = Boolean(
    header.connectionMode === "mcp"
    && !streaming
    && !mcp.paused
    && (mcp.running || (mcpCallAge >= -5000 && mcpCallAge < MCP_LINGER_MS))
    && mcp.lastCallLabel,
  );
  const mcpLiveExpiresAt = mcpRecentCall && !mcp.running && mcp.lastCallAt != null ? mcp.lastCallAt + MCP_LINGER_MS : null;

  // Single timer wake to clear the live MCP breathing row cleanly after 4 s (zero idle CPU).
  useEffect(() => {
    if (!Number.isFinite(mcpLiveExpiresAt)) return undefined;
    const wait = Math.max(0, mcpLiveExpiresAt - Date.now()) + 15;
    const timer = setTimeout(() => setMcpTick((count) => count + 1), wait);
    return () => clearTimeout(timer);
  }, [mcpLiveExpiresAt]);

  // Keep the newest message or streaming reply in view while scrolled to bottom.
  useLayoutEffect(() => {
    const box = streamRef.current;
    if (box && stickRef.current) box.scrollTop = box.scrollHeight;
  }, [timeline.length, streamingWords, streaming, mcpRecentCall, mcp.lastCallLabel]);

  // Clear transient composer feedback after 5 s.
  useEffect(() => {
    if (!statusNote) return undefined;
    const timer = setTimeout(() => setStatusNote(null), 5000);
    return () => clearTimeout(timer);
  }, [statusNote]);

  useEffect(() => {
    if (!copiedCmd) return undefined;
    const timer = setTimeout(() => setCopiedCmd(false), 2000);
    return () => clearTimeout(timer);
  }, [copiedCmd]);

  const hasDesktopSignIn = Boolean(globalThis.window?.kinoDesktop?.openAgentSignIn);

  const recheckAgents = async () => {
    if (rechecking) return;
    setRechecking(true);
    try { await readApps(true); } finally { setRechecking(false); }
  };

  const copySignIn = async (command) => {
    const ok = await copyText(command);
    if (ok) {
      setCopiedCmd(true);
      setStatusNote({ kind: "info", text: "Copied. Run in Terminal, then switch back to kino." });
    }
  };

  const launchTerminalSignIn = async (target) => {
    if (!target?.kind) return;
    const result = await openSignInTerminal(target.kind);
    if (result?.ok) {
      setStatusNote({ kind: "info", text: `Terminal opened for ${target.label}. Switch back to kino after signing in.` });
    } else if (result?.error) {
      setStatusNote({ kind: "error", text: result.error });
    }
  };

  // Position the portaled "+" Studio Picker upward right above the composer, clamped inside the window.
  useLayoutEffect(() => {
    if (!pickerOpen) { setPickerPos(null); return undefined; }
    const update = () => {
      const anchor = composerRef.current ?? plusRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const width = Math.min(Math.max(rect.width, 280), window.innerWidth - 16);
      const left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8));
      const bottom = Math.max(8, window.innerHeight - rect.top + 6);
      const maxHeight = Math.max(160, Math.min(380, rect.top - 16));
      setPickerPos({ left, bottom, width, maxHeight });
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [pickerOpen]);

  // Close the "+" Studio Picker on outside click or Escape.
  useEffect(() => {
    if (!pickerOpen) return undefined;
    const onPointerDown = (event) => {
      if (!pickerRef.current?.contains(event.target) && !plusRef.current?.contains(event.target)) {
        setPickerOpen(false);
      }
    };
    const onKeyDown = (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setPickerOpen(false);
        plusRef.current?.focus();
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [pickerOpen]);

  const toggleHold = () => {
    if (onToggleHold) { onToggleHold(); return; }
    server.setHold(!data?.hold?.on).catch((cause) => setStatusNote({ kind: "error", text: cause?.message || "Could not update hold." }));
  };

  const sendMessage = async (urgent = false) => {
    const words = text.trim();
    if (!words || sending || !data?.projectId) return;
    if (header.connectionMode !== "mcp") {
      if (header.needsSignIn) {
        setStatusNote({ kind: "error", text: `Sign in to ${header.signInTarget?.label ?? "your agent"} above, then send again.` });
        return;
      }
      if (header.needsSetup) {
        setStatusNote({ kind: "error", text: "Install an agent app or connect via MCP in Settings before messaging." });
        return;
      }
    }
    setSending(true);
    setStatusNote(null);
    try {
      const picked = pickedApp(apps, { chat, setting: data?.settings?.agents?.app ?? "" });
      const hasExternalOnly = header.connectionMode === "mcp" || Boolean((data?.agents?.length ?? 0) > 0 && !chat && !data?.resume?.chat);
      const useBuiltInChat = Boolean(onSendChat && !urgent && (chat || data?.resume?.chat || (!hasExternalOnly && picked.app)));

      if (useBuiltInChat) {
        try {
          await onSendChat(words, picked.app ?? chat?.app ?? undefined);
          setText("");
          return;
        } catch (chatError) {
          // If built-in chat could not run and an external MCP session or project inbox is available, fall back to notes.
          if (!hasExternalOnly && (chat || picked.app)) {
            setStatusNote({ kind: "error", text: chatError?.message || "Could not send message." });
            return;
          }
        }
      }

      const reply = await server.act("notes", {
        action: "add",
        project: data.projectId,
        text: words,
        ...(urgent ? { urgent: true } : {}),
      });
      if (reply.isError) throw new Error(reply.text);
      setText("");
      if (header.connectionMode === "mcp") {
        setStatusNote({ kind: "info", text: `Sent to ${header.appLabel} (MCP). It reads this on its next kino call.` });
      }
      onNoteSent?.(reply.data?.note);
    } catch (cause) {
      setStatusNote({ kind: "error", text: cause?.message || "Could not send message." });
    } finally {
      setSending(false);
    }
  };

  const pickStudioTool = (tool) => {
    setPickerOpen(false);
    setText((prev) => {
      const trimmed = prev.trim();
      if (!trimmed) return tool.prompt;
      return `${trimmed} ${tool.prompt}`;
    });
    requestAnimationFrame(() => {
      const el = inputRef.current;
      if (!el) return;
      el.focus();
      el.selectionStart = el.selectionEnd = el.value.length;
    });
  };

  const placeholder = header.connectionMode === "mcp"
    ? (waitingForYou ? `Reply to ${header.appLabel} (MCP)` : `Message ${header.appLabel} (MCP)`)
    : header.needsSignIn
      ? `Sign in to ${header.appLabel} to send a message`
      : header.needsSetup
        ? "Install an agent app or connect via MCP"
        : (waitingForYou ? "Reply to Agent" : "Message Agent");
  const hasQueuedMcpNote = header.connectionMode === "mcp" && (data?.agent?.notes ?? []).some((entry) => entry?.status === "new");
  const composerCue = statusNote
    ? statusNote
    : hasQueuedMcpNote
      ? { kind: "info", text: `Sent to ${header.appLabel} (MCP). It reads this on its next kino call.` }
      : null;

  const showReadinessBar = header.needsSignIn || header.needsSetup;

  return (
    <div role="tabpanel" id="panel-chat" aria-labelledby="tab-chat" className={`chat-view${showReadinessBar ? " has-readiness" : ""}${still ? " still" : ""}`}>
      {/* Quiet active agent bar */}
      <header className="chat-agent-bar" aria-label="Active agent">
        <span className={`chat-dot is-${header.statusKind}`} aria-hidden="true" />
        <span className="chat-app-name">{header.appLabel}</span>
        {header.connectionMode === "mcp" ? <span className="chat-mcp-badge">External MCP</span> : null}
        <span className={`chat-status-pill is-${header.statusKind}`}>{header.status}</span>
        <span className="chat-bar-gap" aria-hidden="true" />
        {header.canStop ? (
          <Tooltip label="Stop the active agent turn">
            <button type="button" className="tb chat-stop-btn" onClick={() => onStopChat?.()}>
              <Glyph name="stop" /> Stop
            </button>
          </Tooltip>
        ) : header.canToggleHold ? (
          <Tooltip label={header.paused ? "Allow external MCP edits again" : "Pause external MCP edits"} shortcut="h">
            <button
              type="button"
              className={`tb chat-stop-btn chat-hold-btn${header.paused ? " is-paused" : ""}`}
              aria-pressed={header.paused}
              onClick={toggleHold}
            >
              <ToolIcon name="hold" /> {header.paused ? "Resume edits" : "Pause edits"}
            </button>
          </Tooltip>
        ) : null}
      </header>

      {showReadinessBar ? (
        <div className="chat-readiness-bar" role="status">
          <p className="chat-readiness-title">
            {header.needsSignIn
              ? `${header.signInTarget?.label ?? "Your agent"} is signed out.`
              : "No agent app installed."}
          </p>
          <div className="chat-readiness-actions">
            {header.needsSignIn ? (
              <>
                {hasDesktopSignIn && header.signInTarget?.kind ? (
                  <button type="button" className="tb chat-ready-btn is-primary" onClick={() => launchTerminalSignIn(header.signInTarget)}>
                    Open Terminal
                  </button>
                ) : null}
                {header.signInTarget?.signIn ? (
                  <button type="button" className="tb chat-ready-cmd" onClick={() => copySignIn(header.signInTarget.signIn)} title="Copy sign-in command">
                    <code>{header.signInTarget.signIn}</code>
                    <span>{copiedCmd ? "Copied" : "Copy"}</span>
                  </button>
                ) : null}
              </>
            ) : onOpenAgentSettings ? (
              <button type="button" className="tb chat-ready-btn is-primary" onClick={onOpenAgentSettings}>
                Set up agent
              </button>
            ) : null}
            <button type="button" className="tb chat-ready-btn" disabled={rechecking} onClick={recheckAgents}>
              {rechecking ? "Checking..." : "Recheck"}
            </button>
          </div>
        </div>
      ) : null}

      {/* Chronological conversation stream */}
      <div
        ref={streamRef}
        className="chat-stream"
        role="log"
        aria-live="polite"
        aria-label="Conversation with Agent"
        onScroll={(event) => {
          const box = event.currentTarget;
          stickRef.current = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
        }}
      >
        {timeline.length === 0 && !streaming && !mcpRecentCall ? (
          <p className="chat-empty">
            {header.connectionMode === "mcp"
              ? `${header.appLabel} is connected over MCP. Live tool steps will appear here as it works.`
              : header.needsSignIn
                ? `Sign in to ${header.appLabel} above to message it about this video.`
                : header.needsSetup
                  ? "Install an agent app or connect via MCP above to message it about this video."
                  : "Ask Agent to adjust timing, add a 3D scene, or refine a shot."}
          </p>
        ) : null}

        {timeline.map((item, index) => {
          if (item.kind === "work") {
            return (
              <WorkGroupRow
                key={item.id}
                group={item}
                defaultOpen={mcpLiveMode && index === lastWorkIndex}
                undoBusy={undoBusy}
                onSee={onSee}
                onUndo={onUndo}
              />
            );
          }
          const isYou = item.from === "you";
          const hasPin = item.time != null;
          return (
            <article key={item.id} className={`chat-item chat-msg from-${item.from}${hasPin ? " is-pinned" : ""}`}>
              <div className="chat-msg-head">
                <span className="chat-msg-who">{isYou ? "You" : "Agent"}</span>
                {hasPin ? (
                  <Tooltip label={`Jump video to ${frameTimestamp(item.time)}`}>
                    <button
                      type="button"
                      className="tb chat-time-chip"
                      onClick={() => onSeek?.(item.time, item.sceneId)}
                    >
                      <ToolIcon name="pin" />{frameTimestamp(item.time)}
                    </button>
                  </Tooltip>
                ) : null}
                {item.urgent ? <span className="chat-urgent-tag">Urgent</span> : null}
                {item.at ? <span className="chat-msg-at">{item.at}</span> : null}
              </div>
              <p className="chat-msg-text">{item.text}</p>
              {item.reply ? (
                <p className="chat-msg-reply">
                  <span className="chat-msg-who">Agent</span> {item.reply}
                </p>
              ) : null}
            </article>
          );
        })}

        {streaming ? (
          <article className="chat-item chat-msg from-agent is-streaming" aria-label="Agent is responding">
            <div className="chat-msg-head">
              <span className="chat-msg-who">Agent</span>
              <span className="chat-streaming-label">Working</span>
            </div>
            <p className="chat-msg-text">
              {streamingWords}
              <span className="chat-cursor" aria-hidden="true" />
            </p>
          </article>
        ) : null}

        {mcpRecentCall ? (
          <div className={`chat-item chat-mcp-live${mcp.running ? " is-running" : ""}`} role="status" aria-label={`${header.appLabel} MCP activity`}>
            <span className="chat-work-tag">{mcp.lastCallTag || "MCP"}</span>
            <span className="chat-mcp-live-text">
              {mcp.lastCallLabel}{mcp.running ? " ..." : ""}
            </span>
            <span className="chat-cursor" aria-hidden="true" />
          </div>
        ) : null}
      </div>

      {/* Bottom Chat composer + 1-click "+" Studio Picker popover */}
      <div ref={composerRef} className={`chat-composer-wrap${dimmed ? " is-dimmed" : ""}`} inert={dimmed || undefined}>
        {pickerOpen && pickerPos && typeof document !== "undefined" ? createPortal(
          <div
            ref={pickerRef}
            className={`studio-popover${still ? " still" : ""}`}
            role="menu"
            aria-label="Studio tools"
            style={{ left: pickerPos.left, bottom: pickerPos.bottom, width: pickerPos.width, maxHeight: pickerPos.maxHeight }}
          >
            <p className="studio-popover-head">Studio tools</p>
            <ul className="studio-popover-list">
              {STUDIO_PICKER_TOOLS.map((tool) => (
                <li key={tool.id}>
                  <button
                    type="button"
                    role="menuitem"
                    className="tb studio-popover-item"
                    onClick={() => pickStudioTool(tool)}
                  >
                    <span className="studio-popover-label">{tool.label}</span>
                    <span className="studio-popover-hint">{tool.hint}</span>
                  </button>
                </li>
              ))}
            </ul>
            <div className="studio-popover-foot">
              <button
                type="button"
                role="menuitem"
                className="tb studio-popover-library"
                onClick={() => { setPickerOpen(false); onOpenLibrary?.(); }}
              >
                <ToolIcon name="library" />
                <span>Browse full Library</span>
                <span className="studio-popover-key">F4</span>
              </button>
            </div>
          </div>,
          composerRef.current?.closest(".dash") ?? document.body
        ) : null}

        <form
          className="chat-composer"
          aria-label="Message Agent"
          onSubmit={(event) => { event.preventDefault(); sendMessage(false); }}
        >
          <textarea
            id="message-text"
            ref={inputRef}
            rows={1}
            value={text}
            maxLength={4000}
            disabled={dimmed}
            placeholder={placeholder}
            aria-label={placeholder}
            onChange={(event) => setText(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault();
                sendMessage(event.metaKey || event.ctrlKey);
              }
            }}
          />
          <div className="chat-composer-bar">
            <Tooltip label="Add a studio tool or open Library" side="top" disabled={pickerOpen}>
              <button
                ref={plusRef}
                type="button"
                className={`tb chat-tool-btn chat-plus-btn${pickerOpen ? " on" : ""}`}
                disabled={dimmed}
                aria-haspopup="menu"
                aria-expanded={pickerOpen}
                aria-label="Studio tools"
                onClick={() => setPickerOpen((open) => !open)}
              >
                <span className="chat-plus-mark" aria-hidden="true">+</span>
                <span>Studio</span>
              </button>
            </Tooltip>
            <Tooltip label="Comment on a spot in the frame" shortcut="n" side="top">
              <button
                type="button"
                className="tb chat-tool-btn chat-pin-btn"
                disabled={dimmed}
                aria-keyshortcuts="n"
                onClick={() => onPoint?.()}
              >
                <ToolIcon name="pin" />
                <span>Comment on frame</span>
              </button>
            </Tooltip>
            <span className="chat-bar-gap" aria-hidden="true" />
            <Tooltip label="Send message" shortcut="Enter" side="top">
              <button
                type="submit"
                className="tb chat-send-btn"
                disabled={dimmed || !text.trim() || sending}
                aria-label="Send"
              >
                <Glyph name="send" />
                <span>Send</span>
              </button>
            </Tooltip>
          </div>
          {composerCue ? (
            <p className={`chat-composer-status${composerCue.kind === "info" ? " is-info" : ""}`} role="status">
              {composerCue.text}
            </p>
          ) : null}
        </form>
      </div>
    </div>
  );
}
