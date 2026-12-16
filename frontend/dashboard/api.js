// The dashboard's requests to the server (backend/dashboard-routes.mjs). Reads need owner
// access only; changes also send this window's review key (x-kino-review), which the server
// gives to a page of this app and never to an agent.
import { accessHeaders, api } from "../client.js";

let reviewKey = null;
let inflightReviewKey = null;

async function freshReviewKey() {
  if (!inflightReviewKey) {
    inflightReviewKey = api("/dashboard/review-key", { method: "POST", body: {} })
      .then(({ key }) => {
        reviewKey = key;
        return key;
      })
      .finally(() => {
        inflightReviewKey = null;
      });
  }
  return inflightReviewKey;
}

/** A change from the dashboard. Gets a new review key once if the server restarted. */
async function change(path, { method = "POST", body, signal } = {}) {
  const send = async (key) => api(`/dashboard/${path}`, { method, body: body ?? {}, signal, headers: { "x-kino-review": key } });
  const used = reviewKey ?? await freshReviewKey();
  try {
    return await send(used);
  } catch (error) {
    if (error.status !== 403 || signal?.aborted) throw error;
    const next = reviewKey && reviewKey !== used ? reviewKey : await freshReviewKey();
    return send(next);
  }
}

// Owner sessions (the desktop app) use a cookie, so <img> and EventSource are allowed too.
export async function startSession() {
  if (accessHeaders()["X-Kino-Owner"]) await api("/session", { method: "POST", body: {} });
}

export const snapshot = (projectId) => api(`/dashboard/snapshot${projectId ? `?project=${encodeURIComponent(projectId)}` : ""}`);
export const projectRecord = (projectId, options = {}) => api(`/projects/${encodeURIComponent(projectId)}`, options);
export const turnReview = (projectId, turn) => api(`/dashboard/turn?project=${encodeURIComponent(projectId)}&turn=${encodeURIComponent(turn)}`);
export const cacheUsage = () => api("/dashboard/cache");
// The timeline's shots and spoken sentences for a scene (lanes.jsx).
export const sceneLanes = (projectId, sceneId, options = {}) => api(`/dashboard/lanes?project=${encodeURIComponent(projectId)}&scene=${encodeURIComponent(sceneId)}`, options);
// A sound file's waveform peaks ({peaks, secondsPerPeak, duration}).
export const mediaPeaks = (id) => api(`/media/${encodeURIComponent(id)}/peaks`);
export const mcpConfig = () => api("/mcp-config");

// Share links and Trash: owner requests to the project API (backend/index.mjs). Making a link goes
// through the agent verb (act "project" share) so it is logged like everything else.
export const listShares = (projectId) => api(`/projects/${encodeURIComponent(projectId)}/shares`);
export const revokeShare = (projectId, grantId) => api(`/projects/${encodeURIComponent(projectId)}/shares/${encodeURIComponent(grantId)}`, { method: "DELETE" });
export const listTrash = () => api("/trash");
export const restoreProject = (projectId) => api(`/projects/${encodeURIComponent(projectId)}/restore`, { method: "POST", body: {} });

/** Runs an agent verb as you (notes add, check, render, project, history …). */
export const act = (verb, input, options = {}) => change(`act/${encodeURIComponent(verb)}`, { body: input, ...options });
export const answerApproval = (id, answer) => change(`approvals/${encodeURIComponent(id)}`, { body: answer });
export const setHold = (on, note = "") => change("hold", { body: { on, note } });
export const stopRecording = () => change("recording/stop");
// Continue: kino starts your agent again in its last chat, in the background (backend/agent/resume.mjs).
export const continueAgent = (project) => change("resume", { body: { project } });
export const stopContinued = (project) => change("resume/stop", { body: { project } });
// "Start agent": kino starts your own agent app on this project, in a chat kino runs (backend/agent/chat.mjs).
export const startChatHere = (project) => change("resume", { body: { project, start: true } });
// The prompt box: your message to your agent app ({text, project?, chat?, app?}), and Stop. Both answer {chat}.
export const sendChat = (message) => change("chat", { body: message });
export const stopChat = (target) => change("chat/stop", { body: target });
// The agent apps kino can start on this computer: {agents: [{kind, label, state, version, signIn}]}.
export const agentApps = (fresh = false) => api(`/dashboard/agents${fresh ? "?fresh=1" : ""}`);
// The stops (direction plan §6): your answer to a waiting stop (read_as approve, approve with
// notes or redo; words only with a note; on a storyboard, shots: [{id, words}], a note on one
// shot each), reopening an answered one, and undoing "stop asking". The agent hears each in its
// inbox with its next call.
export const answerStop = (project, { id, rev, read_as, words, shots }) => change("stops", {
  body: { project, action: "answer", id, rev, read_as, ...(words ? { words } : {}), ...(Array.isArray(shots) && shots.length ? { shots } : {}) },
});
export const reopenStop = (project, id) => change("stops", { body: { project, action: "reopen", id } });
export const keepAsking = (project) => change("stops", { body: { project, action: "keep_asking" } });
export const undoTurn = (project, turn) => change("undo", { body: { project, turn } });
export const saveSettings = (settings) => change("settings", { method: "PUT", body: settings });
export const clearCache = () => change("cache/clear");
export const clearRenderCache = () => change("render-cache/clear");
/** The graphics cards and video encoders here (backend/dashboard-routes.mjs render/devices); `refresh` detects them again. */
export const renderDevices = (refresh = false) => api(`/dashboard/render/devices${refresh ? "?refresh=1" : ""}`);
export const point = (project, sceneId, layerIds, range = null) => change("point", { body: { project, sceneId, layerIds, ...(range ? { range } : {}) } });

// The crew (backend/agent/crew.mjs, the F2 screen): start an agent, hold, release or stop one,
// free a held part, change who may start agents, add or remove a timer.
export const startAgent = ({ kind, task, may, project, budget }) => change("crew/start", { body: { kind, task, may, ...(project ? { project } : {}), ...(budget ? { budget } : {}) } });
export const holdAgent = (id, on) => change(`crew/${encodeURIComponent(id)}/hold`, { body: { on } });
export const stopAgent = (id) => change(`crew/${encodeURIComponent(id)}/stop`);
export const freePart = (project, part) => change("crew/release", { body: { project, part } });
export const saveCrewRules = (rules) => change("crew/rules", { method: "PUT", body: rules });
export const addTimer = (timer) => change("crew/timers", { body: timer });
export const removeTimer = (id) => change(`crew/timers/${encodeURIComponent(id)}/remove`);

/** Adds a file to the media library (dragged onto the window). */
export async function uploadMedia(file, projectId) {
  const response = await fetch(`/api/media${projectId ? `?project=${encodeURIComponent(projectId)}` : ""}`, {
    method: "POST",
    headers: { ...accessHeaders(), "content-type": file.type || "application/octet-stream", "x-file-name": encodeURIComponent(file.name) },
    body: file,
  });
  const text = await response.text();
  let value = null;
  if (text) {
    try { value = JSON.parse(text); } catch { value = null; }
  }
  if (!response.ok) throw Object.assign(new Error(value?.error ?? `The file was refused (${response.status}).`), { status: response.status });
  return value;
}

/**
 * A stage frame: the export renderer's PNG, cached by content on the server. `low`: a thumbnail,
 * which the server draws only while it draws no other frame (the stage's picture comes first).
 */
// `key`: what the frame shows (frameKeys), in place of `rev`: the address stays the same while an
// edit leaves the frame as it was, so the browser neither fetches nor decodes it again.
export function frameUrl({ projectId, sceneId, time, width, rev = null, key = null, low = false }) {
  const query = new URLSearchParams({ project: projectId, scene: sceneId, t: frameTime(time), w: String(width) });
  if (key) query.set("k", key);
  else if (rev) query.set("rev", String(rev));
  if (low) query.set("low", "1");
  return `/api/dashboard/frame?${query}`;
}

const frameTime = (time) => (Math.round(time * 1000) / 1000).toString();

/** The still keys of the newest revision's frames at `times`, `width` px wide: {revision, keys}. */
export const frameKeys = ({ projectId, sceneId, times, width, signal }) =>
  api(`/dashboard/frame-keys?${new URLSearchParams({ project: projectId, scene: sceneId, w: String(width), t: times.map(frameTime).join(",") })}`, signal ? { signal } : {});

/** One page of the storyboard of revision `rev` (4 shots a page), as the agent's look {mode:"board"} draws it. */
export function boardPageUrl({ projectId, rev, page }) {
  return `/api/dashboard/board?${new URLSearchParams({ project: projectId, rev: String(rev), page: String(page) })}`;
}

/**
 * The storyboard screen's data (backend/agent/board-data.mjs): the board a stop showed (`stop`,
 * "C1"), the board of revision `rev`, or with neither the newest board stop's, else the board
 * now (status "not asked yet").
 */
export function boardData(projectId, { stop = null, rev = null } = {}) {
  const query = new URLSearchParams({ project: projectId });
  if (stop) query.set("stop", stop);
  else if (rev) query.set("rev", String(rev));
  return api(`/dashboard/board-data?${query}`);
}

/** One shot's picture of revision `rev`: its source frame (`part` "source") or its cropped still ("still"), `width` 240, 480 or 960 px. */
export function boardShotUrl({ projectId, rev, shot, part, width }) {
  return `/api/dashboard/board-shot?${new URLSearchParams({ project: projectId, rev: String(rev), shot, part, w: String(width) })}`;
}

/** An image kino returned to the agent. */
export function seenUrl(projectId, file) {
  return `/api/dashboard/seen/${encodeURIComponent(projectId)}/${encodeURIComponent(String(file).split(/[\\/]/).pop())}`;
}

export const renderFileUrl = (jobId) => `/api/dashboard/renders/${encodeURIComponent(jobId)}/file`;
/** A frame of finished render `jobId` (JPEG, 320 px wide; backend/posters.mjs). */
export const renderPosterUrl = (jobId) => `/api/dashboard/renders/${encodeURIComponent(jobId)}/poster`;
/** A project card's poster at `rev`, from its newest render or look frame (JPEG; 404 when it has none). */
export const projectPosterUrl = (projectId, rev) => `/api/dashboard/project-poster?${new URLSearchParams({ project: projectId, rev: String(rev ?? 0) })}`;
/** A measured reference's kept small copy (backend/inspire.mjs clipFile), by its YouTube id. */
export const referenceClipUrl = (refId) => `/api/dashboard/inspire/clip/${encodeURIComponent(String(refId).replace(/^yt:/, ""))}`;

/** Shows finished render `jobId`'s file: in Finder in the Mac app, else the file in a new tab. */
export async function openRender(jobId) {
  if (window.kinoDesktop?.revealRender) return window.kinoDesktop.revealRender(jobId);
  window.open(renderFileUrl(jobId), "_blank", "noopener");
  return { ok: true };
}

/** The library screen's catalog (backend/agent/library-catalog.mjs): every entry, the kinds and the technique groups. */
export function libraryCatalog() {
  return api("/dashboard/library");
}

/** One library entry's sample: {document, still} (a short document and the moment its card shows), or {document: null}. */
export function librarySample(kind, name) {
  return api(`/dashboard/library-sample?${new URLSearchParams({ kind, name })}`);
}

/** One library card's still (PNG, 480 px wide); 404 when the entry has no sample. */
export function libraryStillUrl(kind, name) {
  return `/api/dashboard/library-still?${new URLSearchParams({ kind, name })}`;
}

/** Stage Theme packs (backend/stage-themes.mjs): list installed packs, registry, install, uninstall, and asset URLs. */
export const listStageThemes = () => api("/stage-themes");
export const stageThemeRegistry = () => api("/stage-themes/registry");
export function stageThemeAssetUrl(id, file) {
  return `/api/stage-themes/${encodeURIComponent(id)}/${encodeURIComponent(file)}`;
}
export const installStageThemeFolder = (folderPath) =>
  api("/stage-themes/install-folder", { method: "POST", body: { path: folderPath } });
export const installStageThemePack = (pack) =>
  api("/stage-themes/install-pack", { method: "POST", body: pack });
export const uninstallStageTheme = (id) =>
  api(`/stage-themes/${encodeURIComponent(id)}`, { method: "DELETE" });
