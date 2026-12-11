// The agent's side of a project, saved beside the project store: short codes, the plan, the
// brief from the chat (brief.mjs), the stops and their answers (stops.mjs), the approved
// storyboards (board.mjs), notes for the agent, turns (groups of agent calls), what the agent
// last looked at, and an event log the dashboard reads. One JSON file per project under
// <data>/agent/, written atomically (under <data>/agent/projects/); one event log per project as
// JSON lines.
import { randomUUID } from "node:crypto";
import { appendFile, mkdir, readdir, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { emptyCodes } from "./refs.mjs";

// A new turn starts when the agent has been quiet this long, or after you act in the dashboard.
export const TURN_GAP_MS = 2 * 60 * 1000;
const MAX_TURNS = 200;
const MAX_NOTES = 500;
const MAX_STOPS = 100;
const MAX_BOARDS = 20;
const MAX_EVENTS_KEPT_IN_MEMORY = 500;
// An event log longer than this is cut to its newest half (both on cold read and while running).
export const MAX_EVENT_LINES = 4000;
const MAX_CACHE_PROJECTS = 64;
const MAX_EVENT_PROJECTS = 64;
const MAX_BOOKKEEPING_PROJECTS = 256;
const RECENT_DECKS_KEPT = 16;

export function emptyAgentState() {
  return {
    version: 1,
    codes: emptyCodes(),
    plan: { steps: [], updatedAt: null },
    // The brief the agent saved from the chat (brief.mjs); null until it saves one.
    brief: null,
    // The project's deck of techniques (engine/deck.js, backend/agent/deck.mjs); null until dealt.
    deck: null,
    // The scene length (seconds) kino gave a project made without a duration, or null: while the
    // scene keeps it, the brief does not count the video as short (brief.mjs questionLimit).
    defaultLength: null,
    // The stops asked for this video (stops.mjs): one round per ask, the next round's number,
    // the agent's last full check (a stop shows only checked work) and "stop asking" from the chat.
    stops: [],
    nextStop: 1,
    checked: null,
    stopAsking: null,
    // The approved storyboards (board.mjs): a frozen copy of the board for each approval, what
    // lapsed it and the small changes logged since. An approval adds an entry, never changes one.
    boards: [],
    // The board's open items the person left to the agent ("your call": {open, words, at}).
    leftToAgent: null,
    notes: [],
    // Agent edits refused because they would remove a layer an always note keeps (S1, S2, ...),
    // until the person answers keep or let: {id, noteId, layers, summary, at, agent?}.
    stopped: [],
    nextStopped: 1,
    turns: [],
    nextTurn: 1,
    // Minutes and kino calls per step of the video's making (step-log.mjs); null until a call is logged.
    stepLog: null,
    nextNote: 1,
    looks: {},
    inbox: [],
  };
}

/** How often this process wrote an agent state file (backend/perf-budget.test.mjs). */
export const stateCounters = { writes: 0 };

const fileName = (projectId) => `${encodeURIComponent(projectId)}.json`;

function setLru(map, key, value, limit) {
  map.delete(key);
  map.set(key, value);
  while (map.size > limit) map.delete(map.keys().next().value);
}

function deckSummary(projectId, deck) {
  if (!deck?.dealtAt) return null;
  return {
    projectId,
    cards: [...(deck.cards ?? []).map((card) => card.tag), ...(deck.setPiece ? [deck.setPiece.name] : [])],
    used: deck.used ?? [],
    dealtAt: deck.dealtAt,
    ...(deck.media ? { media: deck.media } : {}),
    ...(deck.story ? { story: deck.story } : {}),
  };
}

const stampOf = (info) => `${info.ino}:${info.size}:${info.mtimeNs}`;

export function createAgentStateStore(dataRoot, { maxEventLines = MAX_EVENT_LINES } = {}) {
  const agentRoot = path.join(dataRoot, "agent");
  const directory = path.join(agentRoot, "projects");
  const recentDecksFile = path.join(agentRoot, "recent-decks.json");
  const halfEventLines = Math.max(1, Math.floor(maxEventLines / 2));
  const cache = new Map();
  const queues = new Map();
  const eventQueues = new Map();
  const recentEvents = new Map();
  const eventLineCounts = new Map();
  const listeners = new Set();
  // How many times each project's agent state was deleted (remove). A file read that began
  // before a delete finished is not kept in memory: it may hold what the delete removed.
  const removals = new Map();
  let recentDecksCache = null;
  let recentDecksQueue = Promise.resolve();

  async function load(projectId) {
    if (cache.has(projectId)) {
      const hit = cache.get(projectId);
      setLru(cache, projectId, hit, MAX_CACHE_PROJECTS);
      return hit;
    }
    const removed = removals.get(projectId) ?? 0;
    let state;
    try {
      state = { ...emptyAgentState(), ...JSON.parse(await readFile(path.join(directory, fileName(projectId)), "utf8")) };
    } catch (error) {
      if (error.code !== "ENOENT") throw new Error(`Could not read the agent state of project ${projectId}: ${error.message}`, { cause: error });
      state = emptyAgentState();
    }
    // An update saved (or another read kept) a state while this one read the file: it is as new.
    if (cache.has(projectId)) return cache.get(projectId);
    if ((removals.get(projectId) ?? 0) === removed) setLru(cache, projectId, state, MAX_CACHE_PROJECTS);
    return state;
  }

  async function save(projectId, text) {
    stateCounters.writes += 1;
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const target = path.join(directory, fileName(projectId));
    const temporary = `${target}.${randomUUID()}.tmp`;
    await writeFile(temporary, text, { mode: 0o600 });
    await rename(temporary, target);
  }

  async function writeRecentDecksIndex(decks) {
    const trimmed = decks.slice().sort((a, b) => b.dealtAt.localeCompare(a.dealtAt)).slice(0, RECENT_DECKS_KEPT);
    await mkdir(agentRoot, { recursive: true, mode: 0o700 });
    const temporary = `${recentDecksFile}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify({ version: 1, decks: trimmed }), { mode: 0o600 });
      await rename(temporary, recentDecksFile);
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => {});
      throw error;
    }
    const info = await stat(recentDecksFile, { bigint: true }).catch(() => null);
    recentDecksCache = info ? { stamp: stampOf(info), decks: trimmed } : null;
    return trimmed;
  }

  async function seedRecentDecks() {
    let names;
    try { names = (await readdir(directory)).filter((name) => name.endsWith(".json")); }
    catch (error) { if (error.code === "ENOENT") return []; throw error; }
    const decks = [];
    for (const name of names) {
      const projectId = decodeURIComponent(name.slice(0, -".json".length));
      let deck;
      try { deck = cache.get(projectId)?.deck ?? JSON.parse(await readFile(path.join(directory, name), "utf8")).deck; }
      catch { continue; }
      const entry = deckSummary(projectId, deck);
      if (entry) decks.push(entry);
    }
    return writeRecentDecksIndex(decks);
  }

  async function readRecentDecksIndex() {
    const info = await stat(recentDecksFile, { bigint: true }).catch((error) => (error.code === "ENOENT" ? null : Promise.reject(error)));
    if (!info) return seedRecentDecks();
    const stamp = stampOf(info);
    if (recentDecksCache && recentDecksCache.stamp === stamp) return recentDecksCache.decks;
    try {
      const parsed = JSON.parse(await readFile(recentDecksFile, "utf8"));
      if (parsed?.version === 1 && Array.isArray(parsed.decks)) {
        const decks = parsed.decks.slice(0, RECENT_DECKS_KEPT);
        recentDecksCache = { stamp, decks };
        return decks;
      }
    } catch { /* corrupt index: rebuild lazily */ }
    return seedRecentDecks();
  }

  function updateRecentDecksIndex(projectId, deck) {
    const entry = deckSummary(projectId, deck);
    const task = recentDecksQueue.catch(() => {}).then(async () => {
      const current = await readRecentDecksIndex();
      const next = current.filter((item) => item.projectId !== projectId);
      if (entry) next.push(entry);
      await writeRecentDecksIndex(next);
    });
    recentDecksQueue = task;
    return task;
  }

  // Runs `change(state)` for one project at a time, then saves. Returns what `change` returns.
  function update(projectId, change) {
    const previous = queues.get(projectId) ?? Promise.resolve();
    const run = previous.catch(() => {}).then(async () => {
      const state = await load(projectId);
      const draft = structuredClone(state);
      const result = await change(draft);
      draft.turns = draft.turns.slice(-MAX_TURNS);
      draft.notes = draft.notes.slice(-MAX_NOTES);
      draft.stopped = (draft.stopped ?? []).slice(-MAX_STOPS);
      draft.stops = (draft.stops ?? []).slice(-MAX_STOPS);
      draft.boards = (draft.boards ?? []).slice(-MAX_BOARDS);
      // A call that changed nothing (most reads) writes nothing (AGENTS.md, Efficiency rules).
      const text = JSON.stringify(draft);
      const changed = text !== JSON.stringify(state);
      if (changed) {
        await save(projectId, text);
        if (JSON.stringify(draft.deck ?? null) !== JSON.stringify(state.deck ?? null)) {
          await updateRecentDecksIndex(projectId, draft.deck);
        }
      }
      setLru(cache, projectId, draft, MAX_CACHE_PROJECTS);
      return result;
    });
    queues.set(projectId, run);
    run.finally(() => { if (queues.get(projectId) === run) queues.delete(projectId); }).catch(() => {});
    return run;
  }

  async function read(projectId) {
    return structuredClone(await load(projectId));
  }

  async function rotateEventLogIfNeeded(projectId, file) {
    const count = eventLineCounts.get(projectId) ?? 0;
    if (count <= maxEventLines) return;
    let lines;
    try { lines = (await readFile(file, "utf8")).trim().split("\n").filter(Boolean); }
    catch (error) { if (error.code === "ENOENT") { setLru(eventLineCounts, projectId, 0, MAX_BOOKKEEPING_PROJECTS); return; } throw error; }
    if (lines.length > maxEventLines) {
      const kept = lines.slice(-halfEventLines);
      const temporary = `${file}.${randomUUID()}.tmp`;
      try {
        await writeFile(temporary, `${kept.join("\n")}\n`, { mode: 0o600 });
        await rename(temporary, file);
      } catch (error) {
        await rm(temporary, { force: true }).catch(() => {});
        throw error;
      }
      setLru(eventLineCounts, projectId, kept.length, MAX_BOOKKEEPING_PROJECTS);
    } else {
      setLru(eventLineCounts, projectId, lines.length, MAX_BOOKKEEPING_PROJECTS);
    }
  }

  // Events are what the dashboard shows: every agent call and its answer size, notes, reverts.
  function record(projectId, event) {
    const previous = eventQueues.get(projectId) ?? Promise.resolve();
    const run = previous.catch(() => {}).then(async () => {
      const entry = { at: new Date().toISOString(), projectId, ...event };
      // After a restart, read the saved events first: otherwise the list in memory would start
      // with this one and the older ones (who made each turn) would never be read back. Calls that
      // come while the file is read all wait for the same read, so they go on in their order.
      const reading = loadEvents(projectId);
      if (reading) await reading;
      await mkdir(directory, { recursive: true, mode: 0o700 });
      const file = path.join(directory, `${encodeURIComponent(projectId)}.events.jsonl`);
      await appendFile(file, `${JSON.stringify(entry)}\n`, { mode: 0o600 });
      setLru(eventLineCounts, projectId, (eventLineCounts.get(projectId) ?? 0) + 1, MAX_BOOKKEEPING_PROJECTS);
      await rotateEventLogIfNeeded(projectId, file);
      const list = recentEvents.get(projectId) ?? [];
      list.push(entry);
      setLru(recentEvents, projectId, list.slice(-MAX_EVENTS_KEPT_IN_MEMORY), MAX_EVENT_PROJECTS);
      for (const listener of listeners) listener(entry);
      return entry;
    });
    eventQueues.set(projectId, run);
    run.finally(() => { if (eventQueues.get(projectId) === run) eventQueues.delete(projectId); }).catch(() => {});
    return run;
  }

  // The one read of a project's saved events in progress, shared by the calls that wait for it.
  const loading = new Map();
  function loadEvents(projectId) {
    if (recentEvents.has(projectId)) return null;
    if (!loading.has(projectId)) loading.set(projectId, events(projectId).finally(() => loading.delete(projectId)));
    return loading.get(projectId);
  }

  async function events(projectId, { limit = 100 } = {}) {
    if (!recentEvents.has(projectId)) {
      const removed = removals.get(projectId) ?? 0;
      let list;
      let lineCount = 0;
      try {
        const file = path.join(directory, `${encodeURIComponent(projectId)}.events.jsonl`);
        const lines = (await readFile(file, "utf8")).trim().split("\n").filter(Boolean);
        // The log keeps its newest lines (AGENTS.md, Efficiency rules: nothing grows on disk
        // without a limit). Only the newest MAX_EVENTS_KEPT_IN_MEMORY are ever read back; this
        // runs before the process appends its first event to the file.
        if (lines.length > maxEventLines) {
          const kept = lines.slice(-halfEventLines);
          const temporary = `${file}.${randomUUID()}.tmp`;
          try {
            await writeFile(temporary, `${kept.join("\n")}\n`, { mode: 0o600 });
            await rename(temporary, file);
          } catch (error) {
            await rm(temporary, { force: true }).catch(() => {});
            throw error;
          }
          lineCount = kept.length;
        } else {
          lineCount = lines.length;
        }
        list = lines.slice(-MAX_EVENTS_KEPT_IN_MEMORY).map((line) => JSON.parse(line));
      } catch (error) {
        if (error.code !== "ENOENT") throw error;
        list = [];
      }
      if ((removals.get(projectId) ?? 0) === removed) {
        setLru(recentEvents, projectId, list, MAX_EVENT_PROJECTS);
        setLru(eventLineCounts, projectId, lineCount, MAX_BOOKKEEPING_PROJECTS);
      }
      return list.slice(-limit);
    }
    const hit = recentEvents.get(projectId);
    setLru(recentEvents, projectId, hit, MAX_EVENT_PROJECTS);
    return hit.slice(-limit);
  }

  function onEvent(listener) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }

  // Deletes a project's agent state and event log (its brief, plan, notes and turns), for a
  // project deleted forever, so a new project with the same id starts empty. It waits for the
  // project's queued updates, so none of them writes the file again afterwards. The files go
  // first and the memory after, and a read that was still reading the old file is not kept
  // (removals), so no later update writes the deleted brief back.
  function remove(projectId) {
    const previous = queues.get(projectId) ?? Promise.resolve();
    const run = previous.catch(() => {}).then(async () => {
      await (eventQueues.get(projectId) ?? Promise.resolve()).catch(() => {});
      await rm(path.join(directory, fileName(projectId)), { force: true });
      await rm(path.join(directory, `${encodeURIComponent(projectId)}.events.jsonl`), { force: true });
      setLru(removals, projectId, (removals.get(projectId) ?? 0) + 1, MAX_BOOKKEEPING_PROJECTS);
      cache.delete(projectId);
      recentEvents.delete(projectId);
      eventLineCounts.delete(projectId);
      await updateRecentDecksIndex(projectId, null).catch(() => {});
    });
    queues.set(projectId, run);
    run.finally(() => { if (queues.get(projectId) === run) queues.delete(projectId); }).catch(() => {});
    return run;
  }

  /**
   * The decks of this machine's other projects, newest deal first (at most `count`): what each
   * was dealt and what its video used ([{ projectId, cards, used, dealtAt, media?, story? }]).
   * Backed by a small bounded index file (recent-decks.json, last 16 deals), seeded lazily once
   * if missing, so reading does not scan every project file on disk.
   */
  async function recentDecks(exceptId, count = 3) {
    await recentDecksQueue.catch(() => {});
    const decks = await readRecentDecksIndex();
    return decks.filter((entry) => entry.projectId !== exceptId).slice(0, count);
  }

  return { read, update, record, events, onEvent, remove, recentDecks };
}

// Whether the agent's turn is over: its next call starts a new one (after a quiet gap, after
// you did something in the dashboard, or after its last turn was reverted).
export function turnOver(state, now = Date.now()) {
  const last = state.turns.at(-1);
  return !last || now - Date.parse(last.lastCallAt) > TURN_GAP_MS || Boolean(state.turnBreak) || Boolean(last.reverted);
}

// The turn an agent call belongs to: the open turn, or a new one after a quiet gap or after
// you did something in the dashboard (state.turnBreak). Mutates state; returns the turn.
export function currentTurn(state, now = Date.now()) {
  const last = state.turns.at(-1);
  if (turnOver(state, now)) {
    const turn = { id: `T${state.nextTurn++}`, startedAt: new Date(now).toISOString(), lastCallAt: new Date(now).toISOString(), calls: 0, edits: [] };
    state.turns.push(turn);
    delete state.turnBreak;
    return turn;
  }
  last.lastCallAt = new Date(now).toISOString();
  return last;
}
