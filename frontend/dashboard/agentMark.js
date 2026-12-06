// Pure state derivation for kino's <AgentMark />: maps an agent row, its live presence call,
// and hold/needs flags into one geometric status state. Zero DOM, zero timers, zero RAF loops.
//
// States, checked in this order:
//   wait   it needs you (an approval or a stop waits for it)
//   held   you pressed hold (agent writes are paused)
//   work   an edit, render or project call runs or ran in the last 20 s
//   look   a look, inspect, check, status or library call runs or ran in the last 20 s
//   error  its last call failed, less than 20 s ago
//   done   its turn went quiet: its last call finished well, 20 to 40 s ago
//   sleep  no call for over 2 min
//   idle   anything else
import { TURN_GAP_MS, WORKING_MS } from "./state.js";
import { DEFAULT_COLOR, START_MS } from "./presence.js";

export const AGENT_STATES = ["idle", "look", "work", "wait", "done", "held", "error", "sleep"];
const STATE_SET = new Set(AGENT_STATES);

/** How long "done" shows after the agent stops working. */
export const DONE_MS = 20_000;
/** No call for this long and the agent mark settles into sleep. */
export const SLEEP_MS = TURN_GAP_MS;

// Calls that read (viewfinder look) and calls that write or make (active work).
export const LOOK_VERBS = new Set(["look", "inspect", "check", "status", "library"]);
export const WORK_VERBS = new Set(["edit", "render", "project"]);

const SAFE_COLOR = /^(#[0-9a-f]{3,8}|[a-z]{3,20}|(?:rgb|hsl)a?\([^;{}]+\)|var\(--[a-z0-9-]+(?:\s*,\s*[^;{}]+)?\))$/i;

/** Returns a safe CSS color string for `--who`, falling back to kino's default agent color. */
export function agentMarkColor(color) {
  if (typeof color !== "string") return DEFAULT_COLOR;
  const trimmed = color.trim();
  return trimmed && SAFE_COLOR.test(trimmed) ? trimmed : DEFAULT_COLOR;
}

/** Normalizes any state or legacy mood value to one of AGENT_STATES. */
export function normalizeAgentState(value) {
  const key = String(value ?? "").trim().toLowerCase();
  return STATE_SET.has(key) ? key : "idle";
}

/** "work" or "look" for one call: by its verb, else by whether it writes. */
export function verbState(presence) {
  const verb = String(presence?.verb ?? "");
  if (LOOK_VERBS.has(verb)) return "look";
  if (WORK_VERBS.has(verb)) return "work";
  return presence?.write ? "work" : "look";
}

const timeOf = (at) => (typeof at === "number" ? at : Date.parse(at));
const ageAt = (at, now) => {
  const time = timeOf(at);
  return Number.isFinite(time) ? Math.max(0, now - time) : null;
};

function isPresenceObject(value) {
  return Boolean(value && typeof value === "object" && ("phase" in value || "verb" in value || ("agent" in value && "at" in value)));
}

function isRowObject(value) {
  return Boolean(value && typeof value === "object" && ("id" in value || "status" in value || "lastAt" in value));
}

function isOptionsObject(value) {
  return Boolean(value && typeof value === "object" && !isPresenceObject(value) && !isRowObject(value));
}

function computeState({ row = null, presence = null, hold = false, needs = false, now = Date.now(), skew = 0, turn = null } = {}) {
  const serverNow = now - (Number(skew) || 0);
  const callAge = presence ? ageAt(presence.at, serverNow) : null;
  const running = Boolean(presence) && (presence.phase === "start" || presence.running > 0) && callAge != null && callAge < START_MS;
  // How long since the agent's last call: the row's lastAt (agentRows uses this computer's clock), else the call's.
  const quietFor = row ? ageAt(row.lastAt, now) : callAge;
  const recent = quietFor != null && quietFor < WORKING_MS;

  const waitsForApproval = presence?.phase === "done" && Boolean(presence.approval) && callAge != null && callAge < TURN_GAP_MS;
  if (needs || row?.status === "needs-you" || (!row && waitsForApproval)) return "wait";
  if (hold) return "held";
  if (running) return verbState(presence);
  const failed = row ? row.status === "failed" : Boolean(presence?.isError) && recent;
  if (failed) return "error";
  if (recent) return presence ? verbState(presence) : "work";
  const finishedWell = presence?.phase === "done" && !presence.isError && (turn == null || presence.turn === turn);
  if (finishedWell && quietFor != null && quietFor < WORKING_MS + DONE_MS) return "done";
  if (quietFor != null && quietFor > SLEEP_MS) return "sleep";
  return "idle";
}

/**
 * Derives one agent's state.
 * Accepts either:
 *   agentState(agentOrPresence, now, { hold, needs, presence, skew, turn })
 * or the options form:
 *   agentState({ row, presence, hold, needs, now, skew, turn })
 */
export function agentState(agent = null, now, options = {}) {
  if (isOptionsObject(agent) && now === undefined) {
    return computeState(agent);
  }
  const opts = options && typeof options === "object" ? options : {};
  const at = typeof now === "number" ? now : (typeof opts.now === "number" ? opts.now : Date.now());
  if (isPresenceObject(agent)) {
    return computeState({
      row: opts.row ?? null,
      presence: agent,
      hold: Boolean(opts.hold),
      needs: Boolean(opts.needs),
      now: at,
      skew: opts.skew ?? 0,
      turn: opts.turn ?? null,
    });
  }
  return computeState({
    row: agent ?? null,
    presence: opts.presence ?? null,
    hold: Boolean(opts.hold),
    needs: Boolean(opts.needs),
    now: at,
    skew: opts.skew ?? 0,
    turn: opts.turn ?? null,
  });
}

function isDashboardData(value) {
  return Boolean(value && typeof value === "object" && !isRowObject(value) && ("live" in value || "hold" in value || "agents" in value || "agent" in value || "projectId" in value));
}

/**
 * The state of one agentRows() row.
 * Supports both stateOfRow(data, row, now) and stateOfRow(row, now).
 */
export function stateOfRow(first, second, third) {
  if (isDashboardData(first) || (second !== undefined && typeof second !== "number")) {
    const data = first;
    const row = second ?? null;
    const now = typeof third === "number" ? third : Date.now();
    return computeState({
      row,
      presence: data?.live?.latest?.[row?.id] ?? null,
      hold: Boolean(data?.hold?.on),
      now,
      skew: data?.live?.skew ?? 0,
      turn: data?.agent?.turns?.at(-1)?.id ?? null,
    });
  }
  const row = first ?? null;
  const now = typeof second === "number" ? second : Date.now();
  return computeState({ row, now });
}

function boundariesFor(at) {
  return [at + WORKING_MS, at + WORKING_MS + DONE_MS, at + SLEEP_MS + 1];
}

/**
 * State transition timestamps for one timestamp `at` (number) or a list/map of agents/presences.
 * When `now` is passed with a collection, returns only timestamps strictly after `now`, sorted.
 */
export function stateTimes(agents, now) {
  if (typeof agents === "number") {
    return Number.isFinite(agents) ? boundariesFor(agents) : [];
  }
  const items = Array.isArray(agents)
    ? agents
    : agents && typeof agents === "object"
      ? Object.values(agents)
      : [];
  const times = [];
  for (const item of items) {
    const raw = typeof item === "number" ? item : (item?.at ?? item?.lastAt ?? null);
    const at = timeOf(raw);
    if (!Number.isFinite(at)) continue;
    for (const boundary of boundariesFor(at)) {
      if (typeof now !== "number" || boundary > now) times.push(boundary);
    }
  }
  return times.sort((a, b) => a - b);
}
