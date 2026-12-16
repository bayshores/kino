import http from "node:http";
import { existsSync, readFileSync } from "node:fs";
import { mkdir, readFile, readdir } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { analyzeBeats } from "../engine/beatDetection.js";
import { defaultFonts } from "../engine/fonts.js";
import { parseDocument } from "../engine/model.js";
import { SCRIPT_FRAME_PATH, SCRIPT_LIBRARY_PATH } from "../engine/scriptLayer.js";
import { shareUrl } from "../engine/shareUrls.js";
import { APP_VERSION } from "../engine/version.js";
import { createChats } from "./agent/chat.mjs";
import { createCrew } from "./agent/crew.mjs";
import { createDashboard } from "./agent/dashboard.mjs";
import { createLauncher } from "./agent/launcher.mjs";
import { createLiveAgents } from "./agent/live.mjs";
import { createFrameCache, createLook } from "./agent/look.mjs";
import { createReady } from "./agent/ready.mjs";
import { createResumer } from "./agent/resume.mjs";
import { createAgentService } from "./agent/service.mjs";
import { createAgentStateStore } from "./agent/state.mjs";
import { createApiRoutes } from "./api-routes.mjs";
import { decodeMono } from "./audio-analysis.mjs";
import { createAudioPeaksCache } from "./audio-peaks.mjs";
import { loadBulkCreateMediaSources } from "./bulk-create-media.mjs";
import { setProxyCacheDir } from "./check-proxy.mjs";
import { stopChildren } from "./child-exit.mjs";
import { createCollaborationHub } from "./collaboration-ws.mjs";
import { createCutoutMedia } from "./cutout/media.mjs";
import { createDashboardRoutes } from "./dashboard-routes.mjs";
import { renderSceneFrames } from "./export.mjs";
import { createExportBatches } from "./export-batches.mjs";
import { createExportProgressRegistry } from "./export-progress.mjs";
import { createFontCatalog, withoutMachineOnly } from "./font-catalog.mjs";
import { ensureDocumentFonts } from "./font-selection.mjs";
import { loadBundledFonts, loadProjectFonts } from "./fonts.mjs";
import { createFootageFinder } from "./footage-finder/index.mjs";
import { createCommonsSource } from "./footage-finder/licensed.mjs";
import { createGifFrameCache } from "./gif-frame-cache.mjs";
import { createHouseMemory } from "./house-memory.mjs";
import { MIME_TYPES, attachmentName, body, forbidden, json, sendFile } from "./http-utils.mjs";
import { queueImportWork } from "./import-queue.mjs";
import { createInspire, inspireTools } from "./inspire.mjs";
import { onRestartNeeded, pinLaunchFiles } from "./launch-files.mjs";
import { createLookEmbed } from "./look-embed.mjs";
import { createMediaLibrary, MEDIA_FILE_PATTERN } from "./media-library.mjs";
import { createMediaPosterCache } from "./media-posters.mjs";
import { createMusicEmbed } from "./music-embed.mjs";
import { createPieces } from "./pieces.mjs";
import { createPreviewCache } from "./preview-segments.mjs";
import { previewCacheOn } from "./preview-scheduler.mjs";
import { createYouTubeGate } from "./process-slots.mjs";
import { createFileMutationLock } from "./project-media-retention.mjs";
import { createProjectWrites } from "./project-writes.mjs";
import { createRecorder, recorderHelperPath } from "./recorder/recorder.mjs";
import { backgroundStep, onRenderActivity } from "./render-activity.mjs";
import { RENDER_WATCH_MS, renderReports } from "./render-watch.mjs";
import { sendScriptFrame, sendScriptLibrary } from "./script-frame-page.mjs";
import { closeScriptRenderer } from "./script-layer-frames.mjs";
import { accessFor, openShareStore, sameSecret } from "./shares.mjs";
import { createShotFinder } from "./shot-detection.mjs";
import { createSongShapeCache, songVocals, whisperModelReady } from "./song-shape.mjs";
import { createSongTaste } from "./songTaste.mjs";
import { createSoundBandsCache, soundLevelsFor } from "./sound-bands.mjs";
import { createSoundLibrary } from "./sound-library.mjs";
import { createSoundSearch } from "./sound-search.mjs";
import { createSoundtrack } from "./soundtrack.mjs";
import { stopStillWorkers } from "./still-raster.mjs";
import { ConflictError, openStore } from "./store.mjs";
import { sweepSummary, sweepTempFolders } from "./temp-folders.mjs";
import { createVoiceMedia } from "./voice/media.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
if (process.env.KINO_ELECTRON_PACKAGED !== "1") {
  await pinLaunchFiles().catch((error) => console.error(`kino could not copy its worker files: ${error.message}`));
}
const activeExports = new Set();
const dataRoot = path.resolve(process.env.MOTION_DATA_DIR || path.join(root, ".local/data"));
const mediaRoot = path.join(dataRoot, "media");
setProxyCacheDir(path.join(dataRoot, "cache", "check-proxy"));
const audioPeaks = createAudioPeaksCache();
const gifFrames = createGifFrameCache(path.join(dataRoot, "media-frames"));
const mediaPosters = createMediaPosterCache(path.join(dataRoot, "media-posters"));
const safeId = /^[a-zA-Z0-9_.:-]{1,128}$/;

const machineSettings = () => {
  const { graphics, framesAtOnce, keepFreePercent } = dashboard.settings().compute;
  return { graphics, framesAtOnce, keepFreePercent };
};
const videoDefaults = () => {
  const { videoEncoder, videoQuality } = dashboard.settings().exports;
  return { videoEncoder, videoQuality };
};

let lastRender = null;
const noteRender = (result) => {
  if (result?.graphics || result?.videoEncoder) lastRender = { at: new Date().toISOString(), graphics: result.graphics ?? null, videoEncoder: result.videoEncoder ?? null };
};

const exportBatches = createExportBatches({
  mediaRoot, cacheDirectory: path.join(dataRoot, "render-segments"),
  maxConcurrent: 1, renderSettings: machineSettings, exportDefaults: videoDefaults, onRendered: noteRender,
});
const exportProgress = createExportProgressRegistry();
const host = process.env.MOTION_HOST || "127.0.0.1";
const port = Number(process.env.MOTION_API_PORT || 4781);
const publicOrigin = process.env.KINO_PUBLIC_URL ? new URL(process.env.KINO_PUBLIC_URL).origin : null;
const ownerToken = process.env.KINO_OWNER_TOKEN || null;
const localMode = ["127.0.0.1", "localhost", "::1"].includes(host) && !publicOrigin;
if (!localMode && !ownerToken) throw new Error("Set KINO_OWNER_TOKEN before serving kino beyond localhost.");

const store = await openStore(dataRoot);
const fontCatalog = await createFontCatalog({ dataRoot });
const bundledFontRegistry = await loadBundledFonts();
defaultFonts.replace(bundledFontRegistry);
const shares = await openShareStore(dataRoot);
const ownerSessions = new Set();
await mkdir(mediaRoot, { recursive: true, mode: 0o700 });
const acquireFileMutation = createFileMutationLock();
const OWNER_ACCESS = accessFor();

const agentDirectory = path.join(dataRoot, "agent");
const agentState = createAgentStateStore(dataRoot);
const dashboard = await createDashboard({ agentDirectory, agentState });
onRestartNeeded(() => dashboard.publish({ type: "restart", restart: true }));

function acceptableOrigin(origin) {
  if (!origin) return true;
  try {
    const url = new URL(origin);
    if (process.env.KINO_DESKTOP === "1") return url.origin === `http://${host}:${server.address().port}`;
    if (publicOrigin && url.origin === publicOrigin) return true;
    return url.protocol === "http:" && ["127.0.0.1", "localhost", "[::1]", host].includes(url.hostname);
  } catch {
    return false;
  }
}

async function authorize(req, url) {
  const token = req.headers["x-kino-share"] || url.searchParams.get("share");
  if (token) {
    const grant = await shares.authorize(token);
    if (!grant) forbidden("This sharing link was revoked or is invalid.");
    const project = await store.getProjectReadonly(grant.projectId);
    if (!project || project.trashedAt) forbidden("This shared file is unavailable.");
    return { ...accessFor(grant.role), projectId: grant.projectId, grantId: grant.id };
  }
  const session = req.headers.cookie?.match(/(?:^|;\s*)kino_owner=([a-f0-9-]{36})(?:;|$)/)?.[1];
  if (ownerToken && session && ownerSessions.has(session)) {
    ownerSessions.delete(session);
    ownerSessions.add(session);
    return accessFor();
  }
  if (ownerToken && sameSecret(req.headers["x-kino-owner"], ownerToken)) return accessFor();
  const requestHost = new URL(`http://${req.headers.host || host}`).hostname;
  if (!ownerToken && localMode && ["127.0.0.1", "localhost", "[::1]"].includes(requestHost) && !req.headers["x-forwarded-for"] && !req.headers.forwarded) return accessFor();
  forbidden("Open a sharing link or use the host's workspace key.");
}

const requireOwner = (access) => { if (!access.manageShares) forbidden(); };
const requireProject = (access, id) => { if (access.projectId && access.projectId !== id) forbidden(); };
const requireEdit = (access) => { if (!access.canEdit) forbidden("This file is read-only for this link."); };

const collaboration = createCollaborationHub({
  store, agentState, dashboard, authorize, requireProject, acceptableOrigin, host, port, safeId,
});

let agentService = null;
const media = createMediaLibrary({
  mediaRoot, store, fontCatalog, audioPeaks, gifFrames, acquireFileMutation,
  prepareImported: (...args) => agentService.prepareImported(...args),
});

let crew = null;
const liveAgents = createLiveAgents({
  publish: (event) => dashboard.publish(event), boot: dashboard.boot,
  known: (session) => crew?.identityFor(session) ?? null, takenNames: () => crew?.names() ?? [],
});
const crewLauncher = createLauncher({
  directory: path.join(agentDirectory, "crew"),
  connection: () => ({ url: `http://127.0.0.1:${server.address().port}`, ownerToken }),
  onExit: (id, result) => crew?.exited(id, result),
});
crew = await createCrew({
  directory: agentDirectory,
  publish: (event) => dashboard.publish(event),
  launcher: crewLauncher,
  approvals: {
    request: (request) => dashboard.request(request),
    pendingFor: (id) => dashboard.approvals().some((entry) => entry.status === "pending" && entry.agent?.id === id && (!entry.agent.boot || entry.agent.boot === dashboard.boot)),
  },
  inbox: (projectId, item) => (projectId ? agentState.update(projectId, (state) => { state.inbox.push(item); }) : null),
  liveNames: () => liveAgents.names(),
  hold: () => dashboard.hold(),
});
dashboard.onEvent((event) => { if (event.type === "approval") crew.changed(); });

const resumer = createResumer({
  agentState, directory: path.join(agentDirectory, "resume"), publish: (event) => dashboard.publish(event),
  projectName: async (id) => (await store.getProject(id))?.document?.name ?? "",
});

let recorder = null;
const agentReady = createReady({
  directory: path.join(agentDirectory, "ready"),
  async checkRecorder() {
    const supported = process.platform === "darwin" || Boolean(process.env.KINO_RECORDER_HELPER);
    if (!supported) return { supported: false, helper: false, screenPermission: null };
    const helper = await recorderHelperPath({ build: false }).catch(() => null);
    if (!helper) return { supported: true, helper: false, screenPermission: null };
    try {
      const permissions = await recorder?.step({ step: "permissions" });
      return { supported: true, helper: true, screenPermission: typeof permissions?.screen === "boolean" ? permissions.screen : null };
    } catch {
      return { supported: true, helper: true, screenPermission: null };
    }
  },
});

const chats = createChats({
  directory: path.join(agentDirectory, "chat"), agentState, ready: agentReady,
  connection: () => ({ url: `http://127.0.0.1:${server.address().port}`, ownerToken }),
  publish: (event, options) => dashboard.publish(event, options),
  settings: () => dashboard.settings(),
  projectName: async (id) => (await store.getProject(id))?.document?.name ?? "",
  noteMediaUse: (projectId, ids) => media.noteMediaUse(projectId, ids),
});
process.on("exit", () => { crewLauncher.stopAll(); resumer.stopAll(); chats.stopAll(); stopChildren(); });

const frameCache = createFrameCache(path.join(agentDirectory, "frames"));
await frameCache.limit(dashboard.settings().compute.frameCacheMegabytes * 1024 * 1024).catch(() => {});
await exportBatches.renderCache?.limit(dashboard.settings().compute.renderCacheMegabytes * 1024 * 1024).catch(() => {});
const agentLook = createLook({ cache: frameCache, outDirectory: path.join(agentDirectory, "out"), mediaRoot, renderSettings: machineSettings });
const shotFinder = createShotFinder({ mediaRoot, saveRecord: media.saveMediaRecord });

const inspireDeps = await inspireTools();
const youtubeGate = createYouTubeGate(process.env.KINO_YOUTUBE_GAP_MS ? { gapMs: Math.max(0, Number(process.env.KINO_YOUTUBE_GAP_MS) || 0) } : {});
const lookEmbed = process.env.KINO_LOOK_DOWNLOAD === "off" ? null : createLookEmbed({ modelDir: path.join(dataRoot, "models"), download: process.env.KINO_LOOK_DOWNLOAD !== "0" });
const musicEmbed = createMusicEmbed({ modelDir: path.join(dataRoot, "models"), download: process.env.KINO_MUSIC_DOWNLOAD !== "0" });
const soundTaste = createSongTaste({ file: path.join(dataRoot, "sound-taste.json") });

const inspire = createInspire({
  directory: path.join(dataRoot, "inspire"),
  ...inspireDeps,
  look: lookEmbed,
  youtube: youtubeGate,
  projectState: {
    read: async (projectId) => (await agentState.read(projectId))?.inspire ?? null,
    update: (projectId, change) => agentState.update(projectId, (state) => {
      const { state: next, value } = change(state.inspire ?? null);
      state.inspire = next;
      return value;
    }),
  },
  publish: (event) => dashboard.publish(event),
  addMedia: (...args) => media.addGeneratedMedia(...args),
  embedSound: (samples, rate) => musicEmbed.audio(samples, rate),
  embedText: (prompts) => musicEmbed.text(prompts),
  embedModel: musicEmbed.model,
  soundTaste,
});
inspire.start().catch((error) => console.warn(`Inspire could not clear its work folder: ${error.message}`));

const soundtrack = createSoundtrack({
  embed: (samples, rate) => musicEmbed.audio(samples, rate),
  directory: path.join(dataRoot, "soundtrack"),
  enabled: () => dashboard.settings().sounds?.search === true,
  ...(process.env.KINO_OPENVERSE_API ? { api: process.env.KINO_OPENVERSE_API } : {}),
  ...(process.env.KINO_ARCHIVE_API ? { archiveApi: process.env.KINO_ARCHIVE_API } : {}),
  searchYouTube: (words, options) => inspireDeps.search(words, options),
  mixYouTube: (videoId, options) => inspireDeps.mix(videoId, options),
  downloadYouTube: (videoId, folder, options) => inspireDeps.downloadAudio(videoId, folder, options),
  youtube: youtubeGate,
  decode: (file) => decodeMono(file),
  analyze: (samples, rate) => analyzeBeats(samples, rate),
  vocals: (file, seconds) => songVocals(file, { seconds }),
  preview: (file, target, options) => inspireDeps.songPreview(file, target, options),
  addMedia: (...args) => media.addGeneratedMedia(...args),
});
soundtrack.sweep().catch(() => {});

const footageFinder = createFootageFinder({
  directory: path.join(dataRoot, "footage"),
  dataRoot,
  youtube: youtubeGate,
  embed: lookEmbed,
  commons: createCommonsSource({ enabled: () => dashboard.settings().sounds?.search === true, directory: path.join(dataRoot, "footage", "commons") }),
  modelReady: () => !lookEmbed || process.env.KINO_LOOK_DOWNLOAD === "0" || lookEmbed.ready(),
  addMedia: (...args) => media.addGeneratedMedia(...args),
});

recorder = createRecorder({
  dataRoot, mediaRoot, addMedia: (...args) => media.addGeneratedMedia(...args),
  onChange: (recording) => dashboard.publish({ type: "recording", recording }),
});
const pieces = createPieces({
  directory: path.join(dataRoot, "pieces"), mediaRoot, workDirectory: path.join(agentDirectory, "tmp"),
  importMedia: (files) => media.importPieceMedia(files),
});
const soundBands = createSoundBandsCache();

const OPERATIONS_NEEDING_FONTS = new Set([
  "create_component_from_layers", "outline_text", "detach_component", "align_layers", "group_layers", "ungroup_layer",
  "create_mask", "remove_mask", "move_layers", "update_layers", "stagger_animations", "add_animation", "update_animation", "update_animations",
]);

async function operationContext(document, operations, access) {
  const list = Array.isArray(operations) ? operations : [];
  const fonts = list.some((operation) => OPERATIONS_NEEDING_FONTS.has(operation?.type) || operation?.properties?.axes !== undefined)
    ? await loadProjectFonts({ catalog: fontCatalog, mediaRoot, allowedIds: await media.allowedMedia(access) }) : undefined;
  const mediaBySrc = list.some((operation) => operation?.type === "bulk_create")
    ? await loadBulkCreateMediaSources(list, { mediaRoot, allowedIds: await media.allowedMedia(access), document }) : undefined;
  const mediaById = list.some((operation) => operation?.type === "replace_media")
    ? await media.replacementMediaRecords(document, list, access) : undefined;
  const soundLevels = await soundLevelsFor(document, list, { mediaRoot, cache: soundBands });
  return { fonts, mediaBySrc, mediaById, soundLevels };
}

const projectWrites = createProjectWrites({
  store, shares, media, collaboration, dashboard, agentState, liveAgents, pieces, fontCatalog, mediaRoot, acquireFileMutation,
  cancelProjectRenders: (id) => agentService.cancelProjectRenders(id),
  operationContext,
});

agentService = createAgentService({
  store,
  pieces,
  soundBands,
  songShapes: createSongShapeCache({ vocals: (file, seconds) => songVocals(file, { seconds }), vocalsReady: whisperModelReady }),
  videoFacts: (id) => media.videoFactsOf(id),
  ...(process.env.KINO_PREPARE_IMPORTS !== "0" ? { backgroundQueue: (key, work) => queueImportWork(key, () => work(backgroundStep)) } : {}),
  house: createHouseMemory(path.join(dataRoot, "house")),
  recorder,
  audioPeaks,
  renderFrames: (scene, times, options) => renderSceneFrames(scene, times, { ...options, render: machineSettings() }),
  agentState,
  agentDirectory,
  tasteDirectory: path.join(dataRoot, "taste"),
  mediaRoot,
  live: liveAgents,
  resume: resumer,
  chat: chats,
  crew,
  voiceMedia: createVoiceMedia({
    mediaRoot, cacheDir: path.join(dataRoot, "voice"), modelDir: path.join(dataRoot, "models"),
    addMedia: media.addGeneratedMedia, download: process.env.KINO_VOICE_DOWNLOAD !== "0",
  }),
  cutoutMedia: createCutoutMedia({
    mediaRoot, cacheDir: path.join(dataRoot, "cutout"), addMedia: media.addGeneratedMedia,
    waitSeconds: Number.isFinite(Number(process.env.KINO_CUTOUT_WAIT_S)) && process.env.KINO_CUTOUT_WAIT_S !== "" ? Math.max(0, Number(process.env.KINO_CUTOUT_WAIT_S)) : 50,
    graceSeconds: Number.isFinite(Number(process.env.KINO_CUTOUT_GRACE_S)) && process.env.KINO_CUTOUT_GRACE_S !== "" ? Math.max(0, Number(process.env.KINO_CUTOUT_GRACE_S)) : 30,
  }),
  fontCatalog,
  exportBatches,
  // Sound effects from Openverse, behind the Settings switch (backend/sound-search.mjs).
  soundSearch: createSoundSearch({ enabled: () => dashboard.settings().sounds?.search === true, addMedia: media.addGeneratedMedia,
    freesoundKey: () => dashboard.settings().sounds?.freesoundKey ?? null,
    ...(process.env.KINO_OPENVERSE_API ? { api: process.env.KINO_OPENVERSE_API } : {}) }),
  // The built-in CC0 effects and CC BY music (backend/sound-library.mjs): files download on first
  // use into <data>/sound-library. Tests pass a stub catalog (KINO_SOUND_LIBRARY_CATALOG).
  soundLibrary: createSoundLibrary({ directory: path.join(dataRoot, "sound-library"), addMedia: media.addGeneratedMedia,
    ...(process.env.KINO_SOUND_LIBRARY_CATALOG ? { catalog: JSON.parse(readFileSync(process.env.KINO_SOUND_LIBRARY_CATALOG, "utf8")) } : {}) }),
  look: agentLook,
  inspire,
  soundtrack,
  // Song search follows the web search switch in Settings (Openverse and Internet Archive).
  songSearch: () => process.env.KINO_SONG_SEARCH === "1" || (process.env.KINO_SONG_SEARCH !== "0" && dashboard.settings().sounds?.search === true),
  footage: footageFinder,
  songTaste: createSongTaste({ file: path.join(dataRoot, "song-taste.json") }),
  musicEmbed,
  soundTaste,
  measureRender: async (pairs, options) => (await import("./measure/measure.mjs")).measureRendered(pairs, options),
  loadFonts: () => loadProjectFonts({ catalog: fontCatalog, mediaRoot }),
  operationContext: (document, operations) => operationContext(document, operations, OWNER_ACCESS),
  saveDocument: projectWrites.saveAgentDocument,
  createProject: (document, { folderId = null } = {}) => projectWrites.createProject(document, { folderId, access: OWNER_ACCESS, publishProjects: true }),
  duplicateProject: (id, name) => projectWrites.duplicateProject(id, { name, access: OWNER_ACCESS, publishProjects: true }),
  archiveProject: (id) => projectWrites.archiveProject(id),
  listMedia: () => media.readMediaRecords(),
  async updateMedia(id, fields) {
    if (!MEDIA_FILE_PATTERN.test(id) || !existsSync(path.join(mediaRoot, `${id}.json`))) throw new Error(`No media file ${id}.`);
    await media.saveMediaRecord(id, fields);
  },
  noteMediaUse: (projectId, ids) => media.noteMediaUse(projectId, ids),
  commentsChanged: collaboration.broadcastComments,
  origin: () => `http://127.0.0.1:${server.address().port}`,
  mediaPeaks: (id) => media.mediaPeaks(id),
  mediaShots: (src, options) => shotFinder.forSource(src, options),
  deleteFolder: (id) => projectWrites.deleteFolder(id),
  async manageShares(id, input) {
    if (input.action === "revoke") return projectWrites.revokeShare(id, input.id);
    const release = await acquireFileMutation();
    try {
      if (input.action === "create") return await shares.create(id, { role: input.role, label: input.label });
      if (!input.action || input.action === "list") return { shares: await shares.list(id) };
      throw new Error("Sharing action is list, create or revoke.");
    } finally { release(); }
  },
  deleteProjectForever: (id, confirm) => projectWrites.deleteProjectForever(id, confirm),
  pointing: (projectId) => collaboration.pointing(projectId),
  async emit(projectId, event) {
    if (event.kind === "picks") { dashboard.publish({ type: "picks", picks: event.picks }); return; }
    if (event.kind === "stops") { dashboard.publish({ type: "stops", projectId, stops: event.stops }); return; }
    collaboration.broadcast(projectId, { type: "agent-event", ...event });
    if (event.kind === "call") dashboard.publish({ type: "call", projectId, event: event.event, agent: await dashboardRoutes.agentSlice(projectId).catch(() => null) });
    if (event.kind === "note") dashboard.publish({ type: "note", projectId, note: event.note });
    if (event.kind === "stopped") dashboard.publish({ type: "stopped", projectId, stopped: event.stopped });
    if (event.kind === "judge") dashboard.publish({ type: "judge", projectId, judge: event.judge });
    if (event.kind === "tries") dashboard.publish({ type: "tries", projectId, tries: event.tries });
  },
  approvals: {
    request: (request) => dashboard.request(request),
    limits: () => dashboard.settings().limits,
    rules: () => dashboard.settings().approvals,
    get: (id) => dashboard.approval(id),
    answer: (id, input) => dashboardRoutes.answerApproval(id, input),
    cancel: (id) => dashboard.cancel(id),
    takeShareLink: (id) => dashboard.takeShareLink(id),
    pending: (projectId) => dashboard.approvals(projectId).filter((entry) => entry.status === "pending"),
  },
  hold: () => dashboard.hold(),
  heldCall: (projectId) => dashboard.heldCall(projectId),
  renderDefaults() {
    const { exports, compute } = dashboard.settings();
    return { format: exports.format, fps: exports.fps, folder: exports.folder || null, draftWidth: compute.draftWidth };
  },
  onRenderChange() { kickWatchRenders(0); },
  async createShare(projectId, { role, label }) {
    const { grant, token } = await shares.create(projectId, { role, label });
    const origin = publicOrigin ?? `http://${host}:${server.address().port}`;
    return { id: grant.id, url: shareUrl(`${origin}/`, projectId, {}, { token }) };
  },
  async guideText(name) {
    const folder = path.join(root, "skills", "kino");
    if (!name) return (await readFile(path.join(folder, "SKILL.md"), "utf8")).replace(/^---[\s\S]*?---\s*/, "");
    const names = (await readdir(path.join(folder, "references"))).filter((file) => file.endsWith(".md")).map((file) => file.slice(0, -3));
    const wanted = String(name).replace(/^references\//, "").replace(/\.md$/, "");
    if (!names.includes(wanted)) throw Object.assign(new Error(`No guide "${name}". Guides: ${names.join(", ")}.`), { guides: names });
    return readFile(path.join(folder, "references", `${wanted}.md`), "utf8");
  },
});

const dashboardRoutes = createDashboardRoutes({
  store, agentService, agentState, dashboard, live: liveAgents, resume: resumer, chat: chats, ready: agentReady,
  crew, launcher: crewLauncher, look: agentLook, frameCache, inspire, soundtrack, recorder,
  renderCache: exportBatches.renderCache, fontCatalog, agentDirectory, dataDirectory: dataRoot, mediaRoot,
  lastRender: () => lastRender,
  loadFonts: () => loadProjectFonts({ catalog: fontCatalog, mediaRoot }),
  json, body, sendFile, attachmentName,
  previewCache: createPreviewCache({ dataDirectory: dataRoot, maxBytes: dashboard.settings().compute.previewCacheMegabytes * 1024 * 1024 }),
  previewEnabled: () => previewCacheOn() && dashboard.settings().compute.previewCache !== false, renderSettings: machineSettings,
});

const renderStates = new Map();
let renderWatchTimer = null;
let renderWatchChecking = false;
let renderWatchQueued = false;
async function watchRenders() {
  renderWatchTimer = null;
  if (renderWatchChecking) { renderWatchQueued = true; return; }
  renderWatchChecking = true;
  let running = false;
  try {
    const check = renderReports(renderStates, await agentService.renderJobs());
    running = check.running;
    for (const { job, keep } of check.reports) dashboard.publish({ type: "render", projectId: job.projectId, job }, { keep });
  } catch (error) { console.warn(`[kino] The render queue could not be read: ${error.message}`); }
  finally { renderWatchChecking = false; }
  if (renderWatchQueued) {
    renderWatchQueued = false;
    kickWatchRenders(0);
  } else if (running) {
    renderWatchTimer = setTimeout(watchRenders, RENDER_WATCH_MS.running);
    renderWatchTimer.unref?.();
  }
}
function kickWatchRenders(delay = 0) {
  if (renderWatchTimer && delay > 0) return;
  if (renderWatchTimer) clearTimeout(renderWatchTimer);
  renderWatchTimer = setTimeout(watchRenders, delay);
  renderWatchTimer.unref?.();
}
dashboard.onEvent((event) => {
  if ((event.type === "call" && event.event?.verb === "render") || event.type === "approval") kickWatchRenders(0);
});
onRenderActivity((kind) => { if (kind === "start" || kind === "end") kickWatchRenders(0); });

const apiRoutes = createApiRoutes({
  root, dataRoot, host, publicOrigin, getPort: () => server.address().port, store, shares, fontCatalog, bundledFontRegistry, mediaRoot,
  media, projectWrites, collaboration, dashboard, dashboardRoutes, agentService,
  exportBatches, exportProgress, activeExports, audioPeaks, mediaPosters, ownerSessions,
  machineSettings, videoDefaults, noteRender,
  authorize, requireOwner, requireProject, requireEdit, safeId,
});

const server = http.createServer(async (req, res) => {
  let url;
  try { url = new URL(req.url || "/", `http://${host}:${port}`); } catch { return json(res, 400, { error: "Invalid request URL." }); }
  const parts = url.pathname.split("/").filter(Boolean);
  try {
    if (parts[0] === "api") {
      if (url.pathname === SCRIPT_FRAME_PATH && ["GET", "HEAD"].includes(req.method)) return sendScriptFrame(req, res);
      if (url.pathname === SCRIPT_LIBRARY_PATH && ["GET", "HEAD"].includes(req.method)) return sendScriptLibrary(req, res, url.searchParams.get("name"));
      if (!acceptableOrigin(req.headers.origin))
        return json(res, 403, { error: "This server accepts requests only from its own editor." });
      const method = req.method;
      if (url.pathname === "/api/health")
        return json(res, 200, { ready: true, version: APP_VERSION, storage: "persistent", rendering: "ffmpeg" });
      let access = await authorize(req, url);
      if (url.pathname === "/api/access" && method === "GET") return json(res, 200, { access });
      const upload = parts[1] === "media" && parts.length === 2 && method === "POST";
      const runApi = async () => {
        if (parts[1] === "fonts" && parts[2] === "ensure" && parts.length === 3 && method === "POST") {
          const input = await body(req);
          let document;
          if (access.projectId && !access.canEdit) document = (await store.getProject(access.projectId)).document;
          else document = parseDocument(input.document);
          requireProject(access, document.id);
          const fonts = await loadProjectFonts({ catalog: fontCatalog, mediaRoot, allowedIds: await media.allowedMedia(access) });
          const errors = await ensureDocumentFonts(document, fontCatalog, { allowMissing: input.allowMissing === true, fonts });
          return json(res, 200, { ready: errors.length === 0, errors });
        }
        if (parts[1] === "fonts" && parts.length === 2 && method === "GET") {
          const fonts = await loadProjectFonts({catalog: fontCatalog, mediaRoot, allowedIds: await media.allowedMedia(access)});
          // A share link's viewer gets no legacy machine-only cached face; the owner's own window gets all.
          return json(res, 200, access.projectId ? withoutMachineOnly(fonts.entries(), fonts.errors) : {fonts: fonts.entries(), errors: fonts.errors});
        }
        if (parts[1] === "fonts" && parts.length === 3 && ["GET", "HEAD"].includes(method)) {
          const name = parts[2];
          const entry = bundledFontRegistry.entries().find((font) => font.src === `/api/fonts/${encodeURIComponent(name)}`);
          if (entry) return await sendFile(req, res, path.join(root, "assets/fonts", name), MIME_TYPES[path.extname(name)], false);
          if (access.projectId && await fontCatalog.machineOnly(name)) return json(res, 403, {error: "This font is licensed for use on the owner's machine only, so it is not sent to a share link."});
          const cached = await fontCatalog.file(name);
          if (cached) return await sendFile(req, res, cached.path, cached.mime, false);
          return json(res, 404, {error: "This local font was not found."});
        }
        const handled = await apiRoutes.handle(req, res, url, parts, access);
        if (handled !== false) return;
        return json(res, 404, { error: "This endpoint could not be found." });
      };
      if (["projects", "folders", "media"].includes(parts[1]) && ["POST", "PUT", "PATCH", "DELETE"].includes(method) && !upload) {
        return await projectWrites.runLocked(async () => {
          access = await authorize(req, url);
          return await runApi();
        });
      }
      return await runApi();
    }
    const dist = path.join(root, "dist/client");
    const relative = decodeURIComponent(url.pathname).replace(/^\/+/, "");
    let filename = path.resolve(dist, relative || "index.html");
    if (!filename.startsWith(dist + path.sep) && filename !== path.join(dist, "index.html"))
      return json(res, 403, { error: "Invalid path." });
    if (!existsSync(filename) || url.pathname.endsWith("/")) filename = path.join(dist, "index.html");
    if (!existsSync(filename)) return json(res, 503, { error: "Build the app with npm run build, or use npm run dev." });
    await sendFile(req, res, filename, MIME_TYPES[path.extname(filename)] || "application/octet-stream");
  } catch (error) {
    if (res.headersSent) { res.destroy(); return; }
    if (error instanceof ConflictError)
      return json(res, 409, { error: "This project changed in another session.", current: error.current });
    console.error(`[kino] ${error.message}`);
    if (!error.status && (error.syscall || error.path))
      return json(res, 500, { error: "The server could not read a file it needed." });
    const storeStatus = ["ERR_STORE_IO", "ERR_CORRUPT_STORE"].includes(error.code) ? 500 : error.code === "ERR_PROJECT_TRASHED" ? 410
      : ["ERR_PROJECT_NOT_FOUND", "ERR_FOLDER_NOT_FOUND", "ERR_EASING_NOT_FOUND", "ERR_TEXT_EFFECT_NOT_FOUND"].includes(error.code) ? 404 : 400;
    json(res, error.status || storeStatus, { error: error.message || "The operation could not be completed." });
  }
});

server.keepAliveTimeout = 65_000;
server.headersTimeout = 66_000;
collaboration.attach(server);

server.once("error", (error) => {
  const message = { type: "kino-startup-error", code: error.code === "EADDRINUSE" ? "EADDRINUSE" : "START_FAILED" };
  process.parentPort?.postMessage(message);
  if (process.send) process.send(message, () => process.exit(1));
  else {
    console.error(`kino service could not start (${message.code}).`);
    setTimeout(() => process.exit(1), 10);
  }
});

server.listen(port, host, () => {
  const actualPort = server.address().port;
  console.log(`kino service: http://${host}:${actualPort}`);
  const ready = { type: "kino-ready", host, port: actualPort };
  process.send?.(ready);
  process.parentPort?.postMessage(ready);
  agentService.prepareOpened().catch(() => {});
  if (process.env.KINO_TEMP_SWEEP !== "off") {
    sweepTempFolders().then((result) => {
      const line = sweepSummary(result);
      if (line) console.log(line);
    }).catch(() => {});
  }
  if (!process.env.NODE_TEST_CONTEXT) {
    const warmReady = setTimeout(() => {
      agentReady.all().catch(() => {});
      agentReady.tools?.().catch(() => {});
    }, 250);
    warmReady.unref?.();
  }
});

if (process.env.KINO_EXIT_WITH_PARENT === "1" || process.env.NODE_TEST_CONTEXT) {
  const parent = process.ppid;
  setInterval(() => {
    let alive = process.ppid === parent;
    try { if (alive) process.kill(parent, 0); } catch { alive = false; }
    if (!alive) process.kill(process.pid, "SIGTERM");
  }, 1000).unref();
}

let shuttingDown = false;
async function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  setTimeout(() => process.exit(0), 30_000).unref();
  clearTimeout(renderWatchTimer);
  crewLauncher.stopAll();
  resumer.stopAll();
  chats.stopAll();
  for (const controller of activeExports) controller.abort();
  exportProgress.clear();
  dashboardRoutes.preview?.close();
  await exportBatches.close().catch(() => {});
  await stopStillWorkers().catch(() => {});
  await closeScriptRenderer().catch(() => {});
  await recorder.close().catch(() => {});
  stopChildren();
  await crew.flush().catch(() => {});
  await dashboard.flush().catch(() => {});
  collaboration.closeAll();
  server.close(() => process.exit(0));
  server.closeAllConnections();
  setTimeout(() => process.exit(0), 2000).unref();
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
