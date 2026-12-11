// The dashboard's side of the server (plan §5): your settings, the approval queue, hold,
// review keys, what you point at, and one numbered event stream that every open dashboard
// reads.
//
// - Settings, approvals and hold are saved in <data>/agent/dashboard.json (written atomically).
//   Reading it is forgiving (loadSettings): an unknown or invalid setting is dropped with one
//   warning and every other setting, approval and the hold are kept. A change you make (PUT) is
//   strict: anything unknown or invalid is refused with a plain message.
// - Events are numbered (seq). The last EVENTS_KEPT stay in memory, so a dashboard that
//   reconnects gets exactly what it missed ("replayed 14 events"). One that missed too much,
//   or that reconnects to a restarted server (a new boot id), re-reads the snapshot instead.
// - A review key is what an open dashboard window holds to answer approvals, hold agent
//   writes and change settings. The agent's MCP tools and the kino command never get one.
// - A share link's URL is a secret. An allowed share-link approval saves, shows and tells the
//   agent's inbox only SHARE_LINK_RESULT; the URL waits in memory for the agent's
//   render {action:"wait", job:"Q…"}, which takes it once.
import { randomBytes, randomUUID } from "node:crypto";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { documentChanges } from "../../engine/documentChanges.js";
import { defaultSettings, loadSettings as loadSchemaSettings, mergeSettings as mergeSchemaSettings } from "../../engine/settings.js";
import { animationTreeEntries } from "../../engine/animationTree.js";
import { hideShareSecrets, sameSecret } from "../shares.mjs";
import { pointingText } from "./labels.mjs";

// The settings schema (choices, number limits, defaults, strict merge, forgiving load) lives in
// engine/settings.js so the dashboard reads the same one. The server checks an export folder with
// its own platform rules (path.isAbsolute).
export { defaultSettings };
const HOST_PATHS = Object.freeze({ isAbsolute: path.isAbsolute });

/** Applies a settings change (only the fields it names) and returns the whole new settings (engine/settings.js). */
export const mergeSettings = (current, change) => mergeSchemaSettings(current, change, HOST_PATHS);

/** Settings read from a saved dashboard.json, field by field: { settings, dropped } (engine/settings.js). */
export const loadSettings = (stored) => loadSchemaSettings(stored, HOST_PATHS);

function settingsError(message) {
  const error = new Error(message);
  error.status = 400;
  return error;
}

const EVENTS_KEPT = 1000;
const APPROVALS_KEPT = 200;
const REVIEW_KEYS_KEPT = 16;
const SHARE_LINK_RESULT = "Created sharing link (secret omitted)";

// What an agent edit was about, for "follow agent": the first scene it touched, the layers it
// created or changed there, and a time when those layers are on screen. `range` is the time the
// changed animations there span ([earliest start, latest end] in scene seconds), or null.
export function editFocus(before, after) {
  if (!after?.scenes?.length) return null;
  const changes = documentChanges(before, after);
  const touched = new Set([...changes.created, ...changes.changed]);
  if (!touched.size) return null;
  for (const scene of after.scenes) {
    const layerIds = [];
    let time = null;
    let range = null;
    for (const layer of scene.layers ?? []) {
      const entries = animationTreeEntries(layer.animations ?? []);
      const touchedAnimation = entries.find(({ stored }) => stored && touched.has(stored.id));
      if (!touched.has(layer.id) && !touchedAnimation) continue;
      layerIds.push(layer.id);
      for (const { stored, offset } of entries) {
        if (!stored || !touched.has(stored.id) || stored.kind === "composed" || !Number.isFinite(stored.start)) continue;
        const start = stored.start + offset;
        const end = start + (Number(stored.duration) || 0);
        range = range ? [Math.min(range[0], start), Math.max(range[1], end)] : [start, end];
      }
      if (time === null) {
        // The end of the changed animation, or of the layer's entrance, or the middle of the scene.
        const entrance = touchedAnimation ?? entries.find(({ stored }) => stored?.kind === "in");
        time = entrance ? (entrance.stored.start ?? 0) + entrance.offset + (entrance.stored.duration ?? 0) : null;
      }
    }
    if (layerIds.length || touched.has(scene.id)) {
      const duration = Number(scene.duration) || 0;
      const at = time === null ? duration / 2 : Math.min(duration, Math.max(0, time + 0.05));
      const span = range && [Math.max(0, Math.round(range[0] * 100) / 100), Math.min(duration, Math.round(range[1] * 100) / 100)];
      return { sceneId: scene.id, layerIds: layerIds.slice(0, 20), time: Math.round(at * 100) / 100, range: span && span[1] > span[0] ? span : null };
    }
  }
  return null;
}

const RANGE_LIMIT = 36_000;
// A pointed time range: null when none is given, [start, end] rounded to 0.01 s, or a refusal.
function pointedRange(value) {
  if (value === undefined || value === null) return null;
  const valid = Array.isArray(value) && value.length === 2 && value.every(Number.isFinite);
  const [start, end] = valid ? value.map((seconds) => Math.round(seconds * 100) / 100) : [];
  if (!valid || start < 0 || end > RANGE_LIMIT || start >= end) throw settingsError("range is [start, end] in seconds, start before end.");
  return [start, end];
}

/**
 * The dashboard state. `agentDirectory` holds dashboard.json; `agentState` (state.mjs) is used
 * to hand approval answers and hold notices to the agent through its inbox.
 */
export async function createDashboard({ agentDirectory, agentState, now = Date.now }) {
  const file = path.join(agentDirectory, "dashboard.json");
  let saved = { settings: defaultSettings(), approvals: [], nextApproval: 1, hold: { on: false, since: null, note: "" } };
  let recoveredApprovals = false;
  try {
    const stored = JSON.parse(await readFile(file, "utf8"));
    // Settings are read field by field, so one bad or unknown field never costs the approvals,
    // the approval numbers or the hold.
    const { settings, dropped } = loadSettings(stored?.settings);
    if (dropped.length) console.warn(`[kino] Some saved dashboard settings were not used, so their defaults apply: ${dropped.join("; ")}`);
    const approvals = Array.isArray(stored?.approvals) ? stored.approvals : [];
    for (const entry of approvals) {
      if (entry && entry.status === "allowed" && !entry.resend && entry.result === null) {
        entry.result = { text: "The app stopped before the approved action finished.", isError: true, job: null };
        recoveredApprovals = true;
      }
    }
    // The next approval number never reuses one already in the list.
    const highest = Math.max(0, ...approvals.map((entry) => Number(/^Q(\d+)$/.exec(entry?.id ?? "")?.[1] ?? 0)));
    saved = {
      settings,
      approvals,
      nextApproval: Math.max(Number.isSafeInteger(stored?.nextApproval) ? stored.nextApproval : 1, highest + 1),
      hold: { on: stored?.hold?.on === true, since: stored?.hold?.since ?? null, note: String(stored?.hold?.note ?? "") },
    };
  } catch (error) {
    if (error.code !== "ENOENT") console.warn(`[kino] The dashboard settings could not be read, so the defaults are used: ${error.message}`);
  }
  let writing = Promise.resolve();
  function persist() {
    const snapshot = JSON.stringify(saved);
    writing = writing.catch(() => {}).then(async () => {
      await mkdir(agentDirectory, { recursive: true, mode: 0o700 });
      const temporary = `${file}.${randomUUID()}.tmp`;
      await writeFile(temporary, snapshot, { mode: 0o600 });
      await rename(temporary, file);
    });
    return writing;
  }
  if (recoveredApprovals) await persist().catch(() => {});

  // ---- the event stream -------------------------------------------------------------------
  const boot = randomUUID().slice(0, 8);
  const events = [];
  const listeners = new Set();
  let seq = 0;
  // The newest seq dropped from `events`: a window behind it must read everything again.
  let droppedThrough = 0;
  // `keep: false` sends an event to open streams only: one the next event replaces (a render's
  // frame count, backend/render-watch.mjs) need not be replayed to a window that reconnects.
  function publish(event, { keep = true } = {}) {
    const entry = { seq: ++seq, at: new Date(now()).toISOString(), ...event };
    if (keep) {
      events.push(entry);
      if (events.length > EVENTS_KEPT) droppedThrough = events.shift().seq;
    }
    for (const listener of listeners) {
      try { listener(entry); } catch { /* one broken stream must not stop the others */ }
    }
    return entry;
  }
  // The kept events after `since`, or null when some are no longer kept (or the server restarted).
  function replay(since, bootId) {
    if (bootId !== boot || !Number.isSafeInteger(since) || since < 0 || since > seq) return null;
    if (since < droppedThrough) return null;
    return events.filter((entry) => entry.seq > since);
  }
  function onEvent(listener) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }

  // ---- review keys ------------------------------------------------------------------------
  const reviewKeys = [];
  function mintReviewKey() {
    const key = randomBytes(32).toString("base64url");
    reviewKeys.push(key);
    if (reviewKeys.length > REVIEW_KEYS_KEPT) reviewKeys.shift();
    return key;
  }
  const validReviewKey = (value) => typeof value === "string" && reviewKeys.some((key) => sameSecret(key, value));

  // ---- approvals --------------------------------------------------------------------------
  // The dashboard and its stream get neither the stored call nor the ids a delete names.
  const publicApproval = ({ input, targets, ...approval }) => approval;
  // Approval id → the share link an allowed approval made ({url, desktopUrl}), in memory only.
  const shareLinks = new Map();
  const sameCall = (approval, { kind, projectId, match }) => approval.kind === kind && approval.projectId === projectId && approval.match === match;

  /**
   * Asks for an approval. `kinds` lists what the call does that may need one ({kind, summary,
   * targets?}). `targets` are the ids of the scenes or projects a delete names; they are kept
   * with the approval, so the approved call can check it deletes nothing else. `rev` is the
   * project revision a render would draw: the same call at a newer revision replaces the
   * request still waiting for the older one (its status becomes "replaced").
   * Returns { status: "allowed" } to go ahead, { status: "denied", kind } when your rules deny
   * it, or { status: "pending", id, rev?, replaced? } (one approval for the whole call).
   */
  async function request({ kinds, projectId, verb, input, client, agent, rev }) {
    const settings = saved.settings;
    const denied = kinds.find((entry) => settings.approvals[entry.kind] === "deny");
    if (denied) return { status: "denied", kind: denied.kind, summary: denied.summary };
    const asking = kinds.filter((entry) => settings.approvals[entry.kind] !== "allow");
    if (!asking.length) return { status: "allowed" };
    const kind = asking[0].kind;
    const match = JSON.stringify([verb, input]);
    // An allowed import is used once: the agent sends the same import again after you allow it.
    const allowed = saved.approvals.find((approval) => approval.status === "allowed" && !approval.used && approval.resend && sameCall(approval, { kind, projectId, match }));
    if (allowed) {
      allowed.used = true;
      await persist();
      return { status: "allowed", id: allowed.id };
    }
    const pending = saved.approvals.find((approval) => approval.status === "pending" && sameCall(approval, { kind, projectId, match }));
    if (pending && pending.rev === rev) return { status: "pending", id: pending.id, summary: pending.summary, ...(rev === undefined ? {} : { rev }) };
    const targets = Object.fromEntries(asking.filter((entry) => Array.isArray(entry.targets)).map((entry) => [entry.kind, entry.targets]));
    const approval = {
      id: `Q${saved.nextApproval++}`, kind, kinds: asking.map((entry) => entry.kind), projectId, verb, input, match, client: client ?? null, agent: agent ?? null,
      ...(Object.keys(targets).length ? { targets } : {}), ...(rev === undefined ? {} : { rev }),
      summary: asking.map((entry) => entry.summary).join("; ").slice(0, 300), status: "pending",
      // A render's facts for the dashboard (seconds, frames, fps, format, size), when it has them.
      ...(asking.find((entry) => entry.spec)?.spec ? { spec: asking.find((entry) => entry.spec).spec } : {}),
      resend: verb === "project" && input?.action === "import", createdAt: new Date(now()).toISOString(), answeredAt: null, note: "", result: null,
    };
    // The same call for an older revision no longer waits for you: this one replaces it.
    if (pending) close(pending, "replaced", `${approval.id} asks ${rev === undefined ? "again" : `for rev ${rev}`} instead`);
    saved.approvals.push(approval);
    saved.approvals = saved.approvals.slice(-APPROVALS_KEPT);
    await persist();
    if (pending) publish({ type: "approval", projectId, approval: publicApproval(pending) });
    publish({ type: "approval", projectId, approval: publicApproval(approval) });
    return { status: "pending", id: approval.id, summary: approval.summary, ...(rev === undefined ? {} : { rev }), ...(pending ? { replaced: pending.id } : {}) };
  }

  // Ends a request nobody answered: "canceled" (the agent withdrew it) or "replaced".
  function close(approval, status, text) {
    approval.status = status;
    approval.answeredAt = new Date(now()).toISOString();
    approval.result = { text, isError: false, job: null };
  }

  /** The agent withdraws a request still waiting for you. Returns it, or null when it was not waiting. */
  async function cancel(id) {
    const approval = saved.approvals.find((entry) => entry.id.toLowerCase() === String(id).toLowerCase());
    if (approval?.status !== "pending") return null;
    close(approval, "canceled", "the agent withdrew it");
    await persist();
    publish({ type: "approval", projectId: approval.projectId, approval: publicApproval(approval) });
    return publicApproval(approval);
  }

  function getApproval(id) {
    const approval = saved.approvals.find((entry) => entry.id.toLowerCase() === String(id).toLowerCase());
    return approval ? structuredClone(approval) : null;
  }

  async function tellAgent(projectId, text) {
    // An agent past its budget before it opened a project has no project inbox.
    if (!projectId) return;
    await agentState.update(projectId, (state) => { state.inbox.push({ kind: "approval", text }); }).catch(() => {});
  }

  /**
   * Your answer to an approval. `run(approval)` makes the approved call (not for imports, which
   * the agent sends again) and returns the reply. The agent hears the answer in its inbox.
   */
  async function answer(id, { decision, always = false, note = "", via = "dashboard", words = "" }, run) {
    if (!["allow", "deny"].includes(decision)) throw settingsError("decision is allow or deny.");
    // Told to the agent in the chat: the person's own words are kept with the answer, and only
    // the dashboard changes a rule for good (always).
    const chat = via === "chat";
    if (chat && !String(words ?? "").trim()) throw settingsError("An answer from the chat keeps the person's words: give words.");
    if (chat) always = false;
    const text = String(note ?? "").trim().slice(0, 500);
    const approval = saved.approvals.find((entry) => entry.id === id);
    if (!approval) { const error = new Error(`No approval ${id}.`); error.status = 404; throw error; }
    if (approval.status !== "pending") {
      const why = ["canceled", "replaced"].includes(approval.status) ? `no longer waits: ${approval.result.text}` : `was already answered (${approval.status})`;
      const error = new Error(`${id} ${why}.`); error.status = 409; throw error;
    }
    approval.status = decision === "allow" ? "allowed" : "denied";
    approval.answeredAt = new Date(now()).toISOString();
    approval.note = text;
    approval.always = always === true;
    approval.via = chat ? "chat" : "dashboard";
    if (chat) approval.words = String(words).trim().slice(0, 500);
    if (always === true) {
      for (const kind of approval.kinds ?? [approval.kind]) saved.settings.approvals[kind] = decision;
      publish({ type: "settings", settings: structuredClone(saved.settings) });
    }
    await persist();
    publish({ type: "approval", projectId: approval.projectId, approval: publicApproval(approval) });
    const yourNote = (chat ? ` in the chat ("${approval.words}")` : "") + (text ? ` · your note: "${text}"` : "");
    if (approval.status === "denied") {
      await tellAgent(approval.projectId, `${approval.id} denied by the person${yourNote}: ${approval.summary}. Do not send it again; ask in a note if you need it.`);
      return publicApproval(approval);
    }
    if (approval.resend) {
      await tellAgent(approval.projectId, `${approval.id} allowed${yourNote}: send the same import again (project {action:"import", file}).`);
      return publicApproval(approval);
    }
    let reply;
    try { reply = await run(approval); }
    catch (error) { reply = { isError: true, text: error.message }; }
    const madeLink = !reply.isError && (approval.kinds ?? [approval.kind]).includes("share-link");
    if (madeLink && typeof reply.data?.url === "string") {
      shareLinks.set(approval.id, { url: reply.data.url, ...(reply.data.desktopUrl ? { desktopUrl: reply.data.desktopUrl } : {}) });
      if (shareLinks.size > APPROVALS_KEPT) shareLinks.delete(shareLinks.keys().next().value);
    }
    const resultText = madeLink ? SHARE_LINK_RESULT : hideShareSecrets(String(reply.text ?? "").split("\n")[0].slice(0, 400));
    approval.result = { text: resultText, isError: Boolean(reply.isError), job: reply.data?.job ?? null };
    await persist();
    publish({ type: "approval", projectId: approval.projectId, approval: publicApproval(approval) });
    const howToGetIt = madeLink ? `; render {action:"wait", job:"${approval.id}"} gives you its URL, once` : "";
    await tellAgent(approval.projectId, `${approval.id} allowed${yourNote}: ${approval.result.text}${howToGetIt}`);
    return publicApproval(approval);
  }

  // The share link an allowed approval made, for the agent's own wait answer: given once.
  function takeShareLink(id) {
    const link = shareLinks.get(id) ?? null;
    shareLinks.delete(id);
    return link;
  }

  const approvals = (projectId) => saved.approvals.filter((entry) => !projectId || entry.projectId === projectId).map(publicApproval);
  const pendingCount = () => saved.approvals.filter((entry) => entry.status === "pending").length;

  // ---- hold ---------------------------------------------------------------------------------
  const heldProjects = new Set();
  async function setHold(on, note = "") {
    const wasOn = saved.hold.on;
    saved.hold = on ? { on: true, since: saved.hold.on ? saved.hold.since : new Date(now()).toISOString(), note: String(note ?? "").slice(0, 300) } : { on: false, since: null, note: "" };
    await persist();
    publish({ type: "hold", hold: { ...saved.hold } });
    // The agent's held writes said "try again after the hold is released": tell it when.
    if (wasOn && !on) {
      const list = [...heldProjects];
      heldProjects.clear();
      for (const projectId of list)
        await agentState.update(projectId, (state) => { state.inbox.push({ kind: "hold", text: "hold released: agent writes work again" }); }).catch(() => {});
    }
    return { ...saved.hold };
  }

  // ---- pointing -----------------------------------------------------------------------------
  // What you selected in the dashboard: layers, a time range in a scene ([start, end] seconds),
  // or both. `line` is the exact text the agent's status shows after "pointing " (labels.mjs
  // pointingText, with the project's codes): the dashboard shows that same line.
  const pointing = new Map();
  function point(projectId, selection, { codes } = {}) {
    const layerIds = Array.isArray(selection?.layerIds) ? selection.layerIds.filter((id) => typeof id === "string" && id.length <= 128).slice(0, 20) : [];
    const range = pointedRange(selection?.range);
    const sceneId = typeof selection?.sceneId === "string" ? selection.sceneId : null;
    if (range && !sceneId) throw settingsError("A time range needs sceneId, the scene it is in.");
    if (!layerIds.length && !range) pointing.delete(projectId);
    else {
      const selected = { sceneId, layerIds, range, where: "dashboard" };
      pointing.set(projectId, { ...selected, line: pointingText(selected, { codes }) });
    }
    publish({ type: "pointing", projectId, pointing: pointing.get(projectId) ?? null });
  }

  return {
    boot,
    seq: () => seq,
    publish,
    replay,
    recent: (limit = 200) => events.slice(-limit),
    onEvent,
    mintReviewKey,
    validReviewKey,
    settings: () => structuredClone(saved.settings),
    async updateSettings(change) {
      saved.settings = mergeSettings(saved.settings, change);
      await persist();
      publish({ type: "settings", settings: structuredClone(saved.settings) });
      return structuredClone(saved.settings);
    },
    request,
    answer,
    cancel,
    approval: getApproval,
    takeShareLink,
    approvals,
    pendingCount,
    hold: () => ({ ...saved.hold }),
    setHold,
    heldCall(projectId) { if (projectId) heldProjects.add(projectId); },
    point,
    pointing: (projectId) => pointing.get(projectId) ?? null,
    flush: () => writing,
  };
}
