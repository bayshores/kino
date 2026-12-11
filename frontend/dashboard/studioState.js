// Frontend studio state helpers: single source of truth from engine/studioCapabilities.js
// for canonical capability metadata, real document detection, and tool-call activity, plus
// frontend-only live Stage pill classification and 1-click Chat Studio Picker entries.
import {
  STUDIO_CAPABILITIES,
  projectStudioCapabilities,
  studioActivityOfCall,
  studioCapabilityById,
} from "../../engine/studioCapabilities.js";
import { waitingFor } from "./state.js";

export {
  STUDIO_CAPABILITIES,
  projectStudioCapabilities,
  studioActivityOfCall,
  studioCapabilityById,
};

/** Studio tools offered in the Chat composer's 1-click "+" Studio Picker popover. */
export const STUDIO_PICKER_TOOLS = Object.freeze([
  Object.freeze({ id: "3d-scene", label: "3D scene", hint: "Three.js scenes and 3D models", prompt: "Add a 3D scene for " }),
  Object.freeze({ id: "rive", label: "Rive animation", hint: "Rigged vector motion and icons", prompt: "Add a Rive animation for " }),
  Object.freeze({ id: "hand-drawn", label: "Hand-drawn", hint: "Pen strokes, hatching, and poses", prompt: "Draw a hand-drawn illustration of " }),
  Object.freeze({ id: "line-art-trace", label: "Line-art trace", hint: "Trace clean line art from footage", prompt: "Trace line art from " }),
  Object.freeze({ id: "cut-out", label: "Subject cut-out", hint: "Isolate a subject with an outline", prompt: "Cut out the subject in " }),
  Object.freeze({ id: "object-track", label: "Object tracking", hint: "Pin labels to moving objects", prompt: "Track and pin a callout to " }),
  Object.freeze({ id: "screen-recording", label: "Screen recording", hint: "Capture screen with click zoom", prompt: "Record my screen showing " }),
  Object.freeze({ id: "voice-and-beats", label: "Voice & beat sync", hint: "Clean dialogue and cut to the beat", prompt: "Sync cuts to the music beat and clean the voice in " }),
]);

function cleanHeadline(raw, fallback) {
  const text = String(raw ?? "").replace(/\s+/g, " ").trim().replace(/[.]+$/, "");
  if (!text) return fallback;
  const capped = text.charAt(0).toUpperCase() + text.slice(1);
  return capped.length > 56 ? `${capped.slice(0, 55).trimEnd()}…` : capped;
}

/**
 * Classifies an agent call into a plain-English studio activity badge `{ id, tag, headline }`.
 * Delegates to engine/studioCapabilities.js when structured tool input is present, and matches
 * every plain-English studio headline emitted by backend/agent/labels.mjs.
 */
export function classifyStudioCall({ verb = "", label = "", why = "", studio = null, input = null, document = null, codes = null } = {}) {
  if (studio && typeof studio === "object" && studio.tag) {
    return {
      id: studio.id ?? verb ?? "working",
      tag: String(studio.tag),
      headline: cleanHeadline(studio.headline || label || why, "Working in kino"),
    };
  }
  if (input && typeof input === "object" && verb) {
    const exact = studioActivityOfCall(verb, input, { document, codes });
    if (exact) {
      return {
        id: exact.id,
        tag: exact.tag,
        headline: cleanHeadline(exact.headline || label || why, exact.headline),
      };
    }
  }

  const v = String(verb ?? "").toLowerCase();
  const combined = `${label ?? ""} ${why ?? ""}`.trim();
  const lower = combined.toLowerCase();

  if (/\b(3d|three\.?js|glb|gltf|turntable|mesh|orbit\s+camera)\b/i.test(lower)) {
    return { id: "3d-scene", tag: "3D", headline: cleanHeadline(label || why, "Building 3D scene") };
  }
  if (/\bcustom\s+graphic\b/i.test(lower)) {
    return { id: "3d-scene", tag: "Custom", headline: cleanHeadline(label || why, "Coding custom graphic") };
  }
  if (/\b(rive|\.riv|state\s+machine|rigged)\b/i.test(lower)) {
    return { id: "rive", tag: "Rive", headline: cleanHeadline(label || why, "Adding Rive animation") };
  }
  if (/\b(trac(?:e|ing)|line[\s-]art|edge[\s-]lines|contour)\b/i.test(lower)) {
    return { id: "line-art-trace", tag: "Line art", headline: cleanHeadline(label || why, "Tracing line art") };
  }
  if (/\b(cut(?:ting)?[\s-]?out|isolat(?:e|ing)\s+subject|subject\s+matte|remove\s+background)\b/i.test(lower)) {
    return { id: "cut-out", tag: "Cut-out", headline: cleanHeadline(label || why, "Cutting out subject") };
  }
  if (/\b(hand[\s-](?:drawn|made)|crosshatch|hatch|pen\s*boil|doodle|poses|wiggle\s+pose|sketch\s+stroke)\b/i.test(lower)) {
    return { id: "hand-drawn", tag: "Hand-drawn", headline: cleanHeadline(label || why, "Drawing hand-made art") };
  }
  if (/\b(track(?:ing)?|stabiliz\w*|pin\s+to)\b/i.test(lower)) {
    const tag = /stabiliz/i.test(lower) ? "Stabilize" : "Tracking";
    return { id: "object-track", tag, headline: cleanHeadline(label || why, tag === "Stabilize" ? "Stabilizing footage" : "Tracking object") };
  }
  if (/\b(record(?:ing)?\s+(?:your\s+)?screen|screen\s+(?:record(?:ing)?|capture))\b/i.test(lower) || v === "record") {
    return { id: "screen-recording", tag: "Recording", headline: cleanHeadline(label || why, "Recording your screen") };
  }
  if (/\b(optical[\s-]flow|slow[\s-]mo|motion\s+blur|frame\s+blend)\b/i.test(lower)) {
    return { id: "optical-flow", tag: "Slow-mo", headline: cleanHeadline(label || why, "Applying optical-flow slow-mo") };
  }
  if (/\b(isolat(?:e|ing)[\s_]voice|voice\s+isolation|clean(?:ing)?\s+voice|dialogue)\b/i.test(lower)) {
    return { id: "voice-isolation", tag: "Audio", headline: cleanHeadline(label || why, "Isolating voice") };
  }
  if (/\b(fit[\s_]music|beat[\s-]sync|music\s+beat|sync(?:ing)?\s+cuts)\b/i.test(lower)) {
    return { id: "beat-sync", tag: "Beat sync", headline: cleanHeadline(label || why, "Syncing cuts to music") };
  }
  if (/\b(color[\s-]look|color[\s-]grade|grad(?:e|ing)\s+color|lut|film\s+(?:look|finish))\b/i.test(lower)) {
    return { id: "color-grade", tag: "Color", headline: cleanHeadline(label || why, "Grading color") };
  }
  if (/\b(particles?|light\s*(?:&|and)\s*particles?|light[\s-]rays?|film[\s-]burn|lens[\s-]flare)\b/i.test(lower)) {
    return { id: "particles-light", tag: "Particles", headline: cleanHeadline(label || why, "Adding light & particles") };
  }

  if (v === "check") return { id: "check", tag: "Checking", headline: cleanHeadline(label || why, "Checking video quality") };
  if (v === "render") return { id: "render", tag: "Rendering", headline: cleanHeadline(label || why, "Rendering video") };
  if (v === "look") return { id: "look", tag: "Looking", headline: cleanHeadline(label || why, "Inspecting frame") };
  if (v === "edit") return { id: "edit", tag: "Editing", headline: cleanHeadline(label || why, "Updating scene") };
  if (v === "library") return { id: "library", tag: "Library", headline: cleanHeadline(label || why, "Checking studio library") };
  if (v === "inspect") return { id: "inspect", tag: "Inspecting", headline: cleanHeadline(label || why, "Inspecting project") };
  if (v === "project") return { id: "project", tag: "Project", headline: cleanHeadline(label || why, "Updating project") };
  if (v === "notes") return { id: "notes", tag: "Notes", headline: cleanHeadline(label || why, "Updating plan") };
  if (v === "history") return { id: "history", tag: "History", headline: cleanHeadline(label || why, "Restoring revision") };

  return { id: v || "working", tag: "Working", headline: cleanHeadline(label || why, "Working in kino") };
}

/** How long an external MCP tool-call pill lingers on Stage after finishing (ms). */
export const MCP_LINGER_MS = 4000;
/** How long an external MCP client stays in its active "working" pulse after a call (ms). */
export const MCP_WORKING_MS = 8000;

/** Maps an agent client kind string to its plain app name, never inventing an agent name. */
export function mcpAppLabel(kind) {
  const raw = String(kind ?? "").trim();
  if (!raw) return "MCP agent";
  if (/claude[ _-]?code/i.test(raw)) return "Claude Code";
  if (/codex/i.test(raw)) return "Codex";
  if (/antigravity/i.test(raw)) return "Antigravity";
  if (/cursor/i.test(raw)) return "Cursor";
  if (/vs[ _-]?code|visual[ _-]?studio[ _-]?code/i.test(raw)) return "VS Code";
  if (/claude[ _-]?(ai|desktop)/i.test(raw)) return "Claude";
  return "MCP agent";
}

function parseAtMs(value) {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  const ms = Date.parse(value ?? "");
  return Number.isFinite(ms) ? ms : 0;
}

const SETTLED_VERBS = {
  building: "Updated",
  build: "Built",
  editing: "Updated",
  edit: "Edited",
  updating: "Updated",
  update: "Updated",
  coding: "Updated",
  working: "Updated",
  changing: "Changed",
  change: "Changed",
  moving: "Moved",
  move: "Moved",
  resizing: "Resized",
  resize: "Resized",
  retiming: "Retimed",
  retime: "Retimed",
  adding: "Added",
  add: "Added",
  creating: "Created",
  create: "Created",
  deleting: "Deleted",
  delete: "Deleted",
  removing: "Removed",
  remove: "Removed",
  checking: "Checked",
  check: "Checked",
  looking: "Looked",
  look: "Looked",
  inspecting: "Inspected",
  inspect: "Inspected",
  tracing: "Traced",
  trace: "Traced",
  cutting: "Cut",
  cut: "Cut",
  isolating: "Isolated",
  isolate: "Isolated",
  syncing: "Synced",
  sync: "Synced",
  grading: "Graded",
  grade: "Graded",
  drawing: "Drew",
  draw: "Drew",
  tracking: "Tracked",
  track: "Tracked",
  stabilizing: "Stabilized",
  stabilize: "Stabilized",
  applying: "Applied",
  apply: "Applied",
  restoring: "Restored",
  restore: "Restored",
  rendering: "Rendered",
  render: "Rendered",
  polishing: "Polished",
  polish: "Polished",
  recording: "Recorded",
  record: "Recorded",
};

function settledHeadline(headline) {
  const clean = String(headline ?? "").trim();
  if (!clean) return "Updated scene";
  const match = clean.match(/^([A-Za-z]+)(\s+.*)?$/);
  if (!match) return clean;
  const mapped = SETTLED_VERBS[match[1].toLowerCase()];
  return mapped ? `${mapped}${match[2] ?? ""}` : clean;
}

/**
 * Detects whether an external MCP client (Claude Code, Codex, Cursor, VS Code, etc.) is actively
 * connected and driving the open project instead of kino's built-in Chat process.
 */
export function externalMcpSession(data, agent = null, now = Date.now()) {
  const paused = Boolean(data?.hold?.on);
  const chat = (data?.projectId ? data?.chat : data?.chatNew) ?? null;
  const builtInRunning = Boolean(chat && (chat.state === "starting" || chat.state === "running"));
  const builtInMessages = Array.isArray(chat?.messages) ? chat.messages : [];
  const builtInActive = Boolean(chat && (builtInRunning || builtInMessages.length > 0));

  const connected = Array.isArray(data?.agents) ? data.agents : [];
  const projectId = data?.projectId ?? null;
  const liveAgent = (agent?.id ? connected.find((entry) => entry.id === agent.id) : null)
    ?? (projectId ? connected.find((entry) => entry.projectId === projectId) : null)
    ?? connected[0]
    ?? null;

  const presences = Object.values(data?.live?.latest ?? {})
    .filter((entry) => entry?.agent)
    .sort((a, b) => parseAtMs(b.at) - parseAtMs(a.at) || (Number(b.seq) || 0) - (Number(a.seq) || 0));
  const targetPresence = (liveAgent ? presences.find((entry) => entry.agent.id === liveAgent.id) : null)
    ?? presences[0]
    ?? null;

  const presenceMs = parseAtMs(targetPresence?.at);
  const presenceRecent = Boolean(
    targetPresence && (targetPresence.phase === "start" || (presenceMs > 0 && now - presenceMs < 120_000)),
  );
  const newestChatMs = builtInMessages.reduce((max, msg) => Math.max(max, parseAtMs(msg?.at)), 0);
  const externalOvertookIdleChat = Boolean(
    !builtInRunning && presenceRecent && (targetPresence.phase === "start" || (newestChatMs > 0 && presenceMs > newestChatMs + 5000)),
  );

  const active = Boolean(
    !builtInRunning && ((Boolean(liveAgent) && !builtInActive) || (!builtInActive && presenceRecent) || externalOvertookIdleChat),
  );
  if (!active) {
    return {
      active: false,
      working: false,
      paused,
      running: false,
      appLabel: "MCP agent",
      agentId: null,
      lastCallAt: null,
      lastCallLabel: "",
      lastCallTag: "",
    };
  }

  const agentId = liveAgent?.id ?? targetPresence?.agent?.id ?? agent?.id ?? null;
  const appLabel = mcpAppLabel(liveAgent?.kind ?? targetPresence?.agent?.kind ?? agent?.kind);

  const rawCalls = Array.isArray(data?.calls) ? data.calls : [];
  const matchingCall = [...rawCalls].reverse().find((call) => (
    call && call.by !== "you" && !call.approved && (!agentId || call.agent?.id === agentId || !call.agent?.id)
  )) ?? null;
  const callMs = parseAtMs(matchingCall?.at);
  const agentLastMs = parseAtMs(liveAgent?.lastAt);

  const usePresence = Boolean(targetPresence && (targetPresence.phase === "start" || presenceMs >= callMs));
  const lastCallAt = Math.max(presenceMs, callMs, agentLastMs) || null;
  const sourceCall = usePresence
    ? { verb: targetPresence.verb, label: targetPresence.label, why: targetPresence.why, studio: targetPresence.studio, input: targetPresence.input }
    : matchingCall
      ? { verb: matchingCall.verb, label: matchingCall.label, why: matchingCall.why, studio: matchingCall.studio }
      : null;
  const classified = sourceCall ? classifyStudioCall(sourceCall) : null;

  const waiting = waitingFor(data);
  const isWaiting = Boolean(
    (liveAgent && waiting.has(liveAgent))
    || (agent && waiting.has(agent))
    || (targetPresence?.agent && waiting.has(targetPresence.agent))
  );
  const running = Boolean(targetPresence?.phase === "start");
  const recentCall = lastCallAt != null && now - lastCallAt >= -5000 && now - lastCallAt < MCP_WORKING_MS;
  const working = Boolean(!paused && !isWaiting && (running || recentCall));

  return {
    active: true,
    working,
    paused,
    running,
    appLabel,
    agentId,
    lastCallAt,
    lastCallLabel: classified?.headline ?? "",
    lastCallTag: classified?.tag ?? "",
  };
}

/**
 * Computes the live studio activity pill for the Stage overlay from real live state:
 * `presence` (the newest active/recent presence entry), `chat` (`data.chat`), `recording`
 * (`data.recording`), and `renders` (`data.renders`). For fast external MCP calls, lingers
 * smoothly for MCP_LINGER_MS (4 s) after completion so the user can read what just ran.
 */
export function studioActivityOfLive({
  presence = null,
  chat = null,
  recording = null,
  renders = null,
  projectId = null,
  isExternalMcp = false,
  now = Date.now(),
  document = null,
  codes = null,
} = {}) {
  if (recording) {
    return { id: "screen-recording", tag: "Recording", headline: "Recording your screen", active: true };
  }
  if (presence?.phase === "start") {
    const info = classifyStudioCall({
      verb: presence.verb,
      label: presence.label,
      why: presence.why,
      studio: presence.studio,
      input: presence.input,
      document,
      codes,
    });
    return isExternalMcp ? { ...info, active: true, source: "mcp" } : { ...info, active: true };
  }
  if (chat?.state === "running" || chat?.state === "starting") {
    if (chat.tool) {
      const info = classifyStudioCall({ verb: chat.tool, label: chat.tool });
      return { ...info, active: true };
    }
    if (chat.words && String(chat.words).trim()) {
      return { id: "thinking", tag: "Thinking", headline: "Writing reply", active: true };
    }
    if (chat.state === "starting") {
      return { id: "starting", tag: "Starting", headline: `Starting ${chat.label || "Agent"}`, active: true };
    }
    return { id: "thinking", tag: "Thinking", headline: "Working on request", active: true };
  }
  if (isExternalMcp && (presence?.phase === "done" || presence?.phase === "end")) {
    const atMs = parseAtMs(presence.at);
    const age = atMs > 0 ? now - atMs : Infinity;
    if (age >= -5000 && age < MCP_LINGER_MS) {
      const info = classifyStudioCall({
        verb: presence.verb,
        label: presence.label,
        why: presence.why,
        studio: presence.studio,
        input: presence.input,
        document,
        codes,
      });
      return {
        ...info,
        headline: settledHeadline(info.headline),
        active: false,
        settled: true,
        source: "mcp",
        expiresAt: atMs + MCP_LINGER_MS,
      };
    }
  }
  if (Array.isArray(renders) && renders.length > 0) {
    const job = [...renders].reverse().find((entry) => (
      (entry?.status === "inProgress" || entry?.status === "queued")
      && (!projectId || !entry.projectId || entry.projectId === projectId)
    ));
    if (job) {
      const quality = job.quality === "final" ? "Final" : "Draft";
      const idPart = job.id ? ` ${job.id}` : "";
      const pct = Math.round(Math.max(0, Math.min(1, Number(job.progress) || 0)) * 100);
      const headline = job.status === "queued" ? `${quality}${idPart}, queued` : `${quality}${idPart}, ${pct}%`;
      return { id: "render", tag: "Rendering", headline, active: true, render: true };
    }
  }
  return null;
}

/** Looks up a capability record by id (used by "Using:" strips). */
export const capabilityById = studioCapabilityById;
