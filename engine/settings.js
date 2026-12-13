// The dashboard's settings, as one schema every layer reads: the server checks and saves them
// (backend/agent/dashboard.mjs), the stops read their rules from them (backend/agent/stops.mjs),
// and the settings screen draws its choices and number limits from them (frontend/dashboard/).
//
// - defaultSettings() is a fresh copy of every default.
// - mergeSettings(current, change) is strict: it applies only the fields `change` names and
//   refuses anything unknown or invalid with a plain message (error.status 400).
// - loadSettings(stored) is forgiving: a saved file is read field by field, every valid field is
//   kept and each unknown or invalid one is dropped, so a file from a newer or older kino keeps
//   everything this version understands.
// - stopRules(approvals, limits) is the stops' view of the settings.
//
// Plain JavaScript only: no Node or browser APIs, so every layer can import it.
import { AGENT_APP_KINDS } from "./agentApps.js";
import { VIDEO_ASPECT_IDS, VIDEO_RESOLUTION_IDS } from "./blocks/formats.js";
import { fpsLabel, parseFps, STANDARD_FPS } from "./frameRate.js";

// D3: what needs your approval, with the words the server's messages use.
export const APPROVAL_KINDS = Object.freeze({
  "final-render": "final renders above the frame limit",
  "delete-scene": "deleting a scene",
  "delete-project": "archiving a project",
  "overwrite-export": "overwriting an export file",
  "large-import": "imports above the size limit",
  "share-link": "creating a share link",
  // An agent past its budget (crew.mjs): allow gives it the start rules' budget again, deny stops it.
  "crew-budget": "agents going past their budget",
});
export const POLICIES = Object.freeze(["ask", "allow", "deny"]);

// The stops (backend/agent/stops.mjs, direction plan §6), in the order a video meets them. Each
// asks or is allowed, never denied, and is skipped for a video shorter than its skip-under length
// (seconds; 0 never skips). The settings save each as approvals["checkpoint-<kind>"] and
// limits[<skip field>].
export const STOP_KINDS = Object.freeze(["board", "rough", "color", "sound"]);
export const STOP_NAMES = Object.freeze({ board: "storyboard", rough: "rough cut", color: "color pass", sound: "sound pass" });
export const STOP_APPROVAL_KINDS = Object.freeze(Object.fromEntries(STOP_KINDS.map((kind) => [`checkpoint-${kind}`, `the ${STOP_NAMES[kind]} stop`])));
export const STOP_POLICIES = Object.freeze(["ask", "allow"]);
export const STOP_SKIP_FIELDS = Object.freeze({ board: "skipBoardUnder", rough: "skipRoughUnder", color: "skipColorUnder", sound: "skipSoundUnder" });
// The person's defaults: every stop asks; the board from 8 s (with or without footage), the others from 15 s.
export const DEFAULT_STOP_RULES = Object.freeze({
  policy: Object.freeze(Object.fromEntries(STOP_KINDS.map((kind) => [kind, "ask"]))),
  skipUnder: Object.freeze({ board: 8, rough: 15, color: 15, sound: 15 }),
});

export const EXPORT_FORMATS = Object.freeze(["mp4", "webm", "mov", "gif"]);
// 23.976 and 29.97 are kept as frames a second (24000/1001, 30000/1001: engine/frameRate.js).
export const EXPORT_FPS = STANDARD_FPS;
export const EXPORT_ASPECTS = VIDEO_ASPECT_IDS;
export const EXPORT_RESOLUTIONS = VIDEO_RESOLUTION_IDS;
export const DRAFT_WIDTHS = Object.freeze([480, 640, 960]);
// Render settings (MP4 only for the encoder and quality). "software" is libx264; the others are
// a hardware encoder family, used only where this computer has it (backend/mp4-encoders.mjs).
export const VIDEO_ENCODERS = Object.freeze(["auto", "software", "videotoolbox", "nvenc", "qsv", "amf", "vaapi"]);
export const VIDEO_QUALITIES = Object.freeze(["small", "standard", "high"]);
// What a chat's agent may use besides kino's tools: "kino" (nothing) or "read" (reading files and
// web search; never a shell).
export const AGENT_TOOLS = Object.freeze(["kino", "read"]);
// First-open stage appearance settings (dock layouts, stage modes, motion, and stage pack ids).
export const DOCK_LAYOUTS = Object.freeze([
  "tahoe-glass",
  "split-islands",
  "two-tier-console",
  "sculpted-cradle",
  "whisper-rail",
]);
export const STAGE_MODES = Object.freeze(["rotate", "pinned", "plain"]);
export const STAGE_MOTIONS = Object.freeze(["ambient", "still"]);
export const STAGE_ID_PATTERN = /^[a-z0-9][a-z0-9-]{0,63}$/;
const MAX_STAGE_LIST = 100;

/** The number settings' limits, inclusive: the server refuses outside them and the inputs stop at them. */
export const SETTING_BOUNDS = Object.freeze({
  finalRenderFrames: Object.freeze({ min: 1, max: 100_000 }),
  importMegabytes: Object.freeze({ min: 1, max: 100_000 }),
  skipSeconds: Object.freeze({ min: 0, max: 3600 }),
  cacheMegabytes: Object.freeze({ min: 64, max: 65_536 }),
  framesAtOnce: Object.freeze({ min: 1, max: 8 }),
  keepFreePercent: Object.freeze({ min: 5, max: 60 }),
  graphicsName: Object.freeze({ min: 1, max: 120 }),
  scrimOpacity: Object.freeze({ min: 0, max: 70 }),
});
const counting = ({ min, max }) => Array.from({ length: max - min + 1 }, (_, index) => min + index);
/** The choices for frames at once: 1 to 8, then "auto". */
export const FRAMES_AT_ONCE_CHOICES = Object.freeze([...counting(SETTING_BOUNDS.framesAtOnce), "auto"]);

// The skip-under field of each stop, with the stop's name for messages.
const SKIP_UNDER = Object.freeze(Object.fromEntries(STOP_KINDS.map((kind) => [STOP_SKIP_FIELDS[kind], STOP_NAMES[kind]])));
// The sections and the fields inside each one. A saved file may only hold these.
const SETTING_FIELDS = Object.freeze({
  limits: ["finalRenderFrames", "importMegabytes", ...Object.keys(SKIP_UNDER)],
  exports: ["format", "fps", "aspect", "resolution", "folder", "videoEncoder", "videoQuality"],
  compute: ["draftWidth", "frameCacheMegabytes", "graphics", "framesAtOnce", "keepFreePercent", "renderCacheMegabytes", "previewCache", "previewCacheMegabytes"],
  notify: ["quiet"],
  sounds: ["search", "freesoundKey"],
  agents: ["app", "tools"],
  appearance: ["dockLayout", "stageMode", "pinnedStageId", "scrimOpacity", "stageMotion", "easterEggs", "unlockedStages", "disabledStages"],
});
const SECTIONS = Object.freeze(["approvals", "limits", "exports", "compute", "channels", "notify", "sounds", "agents", "appearance"]);

export function defaultSettings() {
  return {
    approvals: Object.fromEntries([...Object.keys(APPROVAL_KINDS), ...Object.keys(STOP_APPROVAL_KINDS)].map((kind) => [kind, "ask"])),
    // The stops ask for videos of 15 s or more; the storyboard (footage only) from 8 s.
    limits: { finalRenderFrames: 600, importMegabytes: 200, ...Object.fromEntries(STOP_KINDS.map((kind) => [STOP_SKIP_FIELDS[kind], DEFAULT_STOP_RULES.skipUnder[kind]])) },
    exports: { format: "mp4", fps: 30, aspect: "16:9", resolution: "1080p", folder: "", videoEncoder: "auto", videoQuality: "standard" },
    // graphics: "auto", "processor" (no graphics card) or a card's name. framesAtOnce: how many
    // raster workers draw at once (1 to 8, or "auto"). keepFreePercent: the memory a render
    // leaves free. renderCacheMegabytes: the most the render cache (finished segments) holds.
    // previewCache: draw draft segments while idle for smooth playback (backend/preview-scheduler.mjs);
    // previewCacheMegabytes: the most they hold on disk.
    compute: { draftWidth: 960, frameCacheMegabytes: 1024, graphics: "auto", framesAtOnce: "auto", keepFreePercent: 20, renderCacheMegabytes: 512,
      previewCache: true, previewCacheMegabytes: 2048 },
    // D5: push notes into a Claude Code session started with the channel flag. Off by default.
    channels: false,
    // quiet: a silent notification when an agent goes quiet for 30 s while the dashboard window
    // is in the background (milestone LIVE). Off by default; the agent never sees it.
    notify: { quiet: false },
    // search: the "web search" switch in Settings: library sounds and Openverse imports
    // (backend/sound-search.mjs), songs (soundtrack.mjs) and Commons footage
    // (footage-finder/licensed.mjs). Off by default: it sends the agent's search words to those
    // sites (direction plan fix 8).
    sounds: { search: false },
    // app: the agent app the prompt box starts ("" picks the first one that is ready).
    // tools: "kino" (kino's tools only) or "read" (reading files and web search too).
    agents: { app: "", tools: "kino" },
    // Stage theme and dock layout preferences for the first-open screen.
    // Dark/light theme stays in browserStorage ("dashboard.theme") so stage rotations never flip it.
    appearance: {
      dockLayout: "tahoe-glass",
      stageMode: "rotate",
      pinnedStageId: "rain-glass",
      scrimOpacity: 22,
      stageMotion: "ambient",
      easterEggs: true,
      unlockedStages: [],
      disabledStages: [],
    },
  };
}

function settingsError(message) {
  const error = new Error(message);
  error.status = 400;
  return error;
}

function wholeNumber(value, { min, max }, label) {
  if (!Number.isSafeInteger(value) || value < min || value > max) throw settingsError(`${label} must be a whole number from ${min} to ${max}.`);
  return value;
}

const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);

/**
 * True when `text` is an absolute path on macOS, Linux or Windows ("/Users/me", "C:\\Videos",
 * "\\\\server\\share"). The server passes its own platform's check instead (path.isAbsolute).
 */
export function isAbsolutePath(text) {
  return typeof text === "string" && (text.startsWith("/") || /^[A-Za-z]:[\\/]/.test(text) || text.startsWith("\\\\"));
}

// A graphics card setting: "auto", "processor", or a card's name as the device list shows it.
function graphicsSetting(value) {
  const { max } = SETTING_BOUNDS.graphicsName;
  if (typeof value !== "string" || !value.trim() || value.length > max || /[\u0000-\u001f\u007f-\u009f]/.test(value))
    throw settingsError(`The graphics card is "auto", "processor", or a card's name (1 to ${max} characters, on one line).`);
  return value;
}

function stageIdList(value, field) {
  if (!Array.isArray(value) || value.length > MAX_STAGE_LIST)
    throw settingsError(`appearance.${field} must be a list of at most ${MAX_STAGE_LIST} stage theme ids.`);
  const seen = new Set();
  const cleaned = [];
  for (const entry of value) {
    if (typeof entry !== "string" || !STAGE_ID_PATTERN.test(entry))
      throw settingsError(`appearance.${field} entries must be stage theme ids (lowercase letters, digits and hyphens).`);
    if (!seen.has(entry)) {
      seen.add(entry);
      cleaned.push(entry);
    }
  }
  return cleaned;
}

/**
 * Applies a settings change (only the fields it names) and returns the whole new settings.
 * `isAbsolute(folder)` decides an export folder (default isAbsolutePath).
 */
export function mergeSettings(current, change, { isAbsolute = isAbsolutePath } = {}) {
  if (!isObject(change)) throw settingsError("Settings must be a JSON object.");
  const next = structuredClone(current);
  for (const key of Object.keys(change))
    if (!SECTIONS.includes(key)) throw settingsError(`Unknown setting "${key}".`);
  for (const [section, fields] of Object.entries(SETTING_FIELDS)) {
    if (change[section] === undefined) continue;
    if (!isObject(change[section])) throw settingsError(`"${section}" must be an object of settings.`);
    for (const key of Object.keys(change[section]))
      if (!fields.includes(key)) throw settingsError(`Unknown setting "${section}.${key}". The ${section} settings are ${fields.join(", ")}.`);
  }
  if (change.approvals !== undefined && !isObject(change.approvals)) throw settingsError('"approvals" must be an object of approval rules.');
  for (const [kind, policy] of Object.entries(change.approvals ?? {})) {
    if (Object.hasOwn(STOP_APPROVAL_KINDS, kind)) {
      if (!STOP_POLICIES.includes(policy)) throw settingsError("A stop is ask or allow.");
    } else if (!Object.hasOwn(APPROVAL_KINDS, kind)) throw settingsError(`Unknown approval kind "${kind}".`);
    else if (!POLICIES.includes(policy)) throw settingsError("An approval rule is ask, allow or deny.");
    next.approvals[kind] = policy;
  }
  if (change.limits) {
    if (change.limits.finalRenderFrames !== undefined) next.limits.finalRenderFrames = wholeNumber(change.limits.finalRenderFrames, SETTING_BOUNDS.finalRenderFrames, "The final-render frame limit");
    if (change.limits.importMegabytes !== undefined) next.limits.importMegabytes = wholeNumber(change.limits.importMegabytes, SETTING_BOUNDS.importMegabytes, "The import size limit");
    const { min, max } = SETTING_BOUNDS.skipSeconds;
    for (const [field, label] of Object.entries(SKIP_UNDER)) {
      if (change.limits[field] === undefined) continue;
      const value = change.limits[field];
      if (!Number.isSafeInteger(value) || value < min || value > max)
        throw settingsError(`The ${label} skip-under length is a whole number of seconds from ${min} to ${max}.`);
      next.limits[field] = value;
    }
  }
  if (change.exports) {
    const { format, fps, aspect, resolution, folder, videoEncoder, videoQuality } = change.exports;
    if (format !== undefined) {
      if (!EXPORT_FORMATS.includes(format)) throw settingsError(`The export format is one of ${EXPORT_FORMATS.join(", ")}.`);
      next.exports.format = format;
    }
    if (fps !== undefined) {
      const rate = parseFps(fps);
      if (!EXPORT_FPS.includes(rate)) throw settingsError(`The export frame rate is one of ${EXPORT_FPS.map(fpsLabel).join(", ")}.`);
      next.exports.fps = rate;
    }
    if (aspect !== undefined) {
      if (!EXPORT_ASPECTS.includes(aspect)) throw settingsError(`The aspect ratio is one of ${EXPORT_ASPECTS.join(", ")}.`);
      next.exports.aspect = aspect;
    }
    if (resolution !== undefined) {
      const res = typeof resolution === "string" ? resolution.trim().toLowerCase() : resolution;
      if (!EXPORT_RESOLUTIONS.includes(res)) throw settingsError(`The resolution is one of ${EXPORT_RESOLUTIONS.join(", ")}.`);
      next.exports.resolution = res;
    }
    if (folder !== undefined) {
      if (typeof folder !== "string" || folder.length > 1024 || /[\u0000-\u001f]/.test(folder) || (folder && !isAbsolute(folder)))
        throw settingsError("The output folder is an absolute path, or empty for kino's own folder.");
      next.exports.folder = folder;
    }
    if (videoEncoder !== undefined) {
      if (!VIDEO_ENCODERS.includes(videoEncoder)) throw settingsError(`The video encoder is one of ${VIDEO_ENCODERS.join(", ")}.`);
      next.exports.videoEncoder = videoEncoder;
    }
    if (videoQuality !== undefined) {
      if (!VIDEO_QUALITIES.includes(videoQuality)) throw settingsError(`The video quality is one of ${VIDEO_QUALITIES.join(", ")}.`);
      next.exports.videoQuality = videoQuality;
    }
  }
  if (change.compute) {
    const { draftWidth, frameCacheMegabytes, graphics, framesAtOnce, keepFreePercent, renderCacheMegabytes, previewCache, previewCacheMegabytes } = change.compute;
    if (draftWidth !== undefined) {
      if (!DRAFT_WIDTHS.includes(draftWidth)) throw settingsError(`The draft width is one of ${DRAFT_WIDTHS.join(", ")}.`);
      next.compute.draftWidth = draftWidth;
    }
    if (frameCacheMegabytes !== undefined) next.compute.frameCacheMegabytes = wholeNumber(frameCacheMegabytes, SETTING_BOUNDS.cacheMegabytes, "The frame cache size");
    if (graphics !== undefined) next.compute.graphics = graphicsSetting(graphics);
    if (framesAtOnce !== undefined) {
      const { min, max } = SETTING_BOUNDS.framesAtOnce;
      if (framesAtOnce !== "auto" && (!Number.isSafeInteger(framesAtOnce) || framesAtOnce < min || framesAtOnce > max))
        throw settingsError(`Frames at once is a whole number from ${min} to ${max}, or "auto".`);
      next.compute.framesAtOnce = framesAtOnce;
    }
    if (keepFreePercent !== undefined) next.compute.keepFreePercent = wholeNumber(keepFreePercent, SETTING_BOUNDS.keepFreePercent, "The memory to leave free (a percent)");
    if (renderCacheMegabytes !== undefined) next.compute.renderCacheMegabytes = wholeNumber(renderCacheMegabytes, SETTING_BOUNDS.cacheMegabytes, "The render cache size (in megabytes)");
    if (previewCache !== undefined) {
      if (typeof previewCache !== "boolean") throw settingsError("compute.previewCache is true or false.");
      next.compute.previewCache = previewCache;
    }
    if (previewCacheMegabytes !== undefined) next.compute.previewCacheMegabytes = wholeNumber(previewCacheMegabytes, SETTING_BOUNDS.cacheMegabytes, "The preview cache size (in megabytes)");
  }
  if (change.channels !== undefined) {
    if (typeof change.channels !== "boolean") throw settingsError("channels is true or false.");
    next.channels = change.channels;
  }
  if (change.notify?.quiet !== undefined) {
    if (typeof change.notify.quiet !== "boolean") throw settingsError("notify.quiet is true or false.");
    next.notify.quiet = change.notify.quiet;
  }
  if (change.sounds?.search !== undefined) {
    if (typeof change.sounds.search !== "boolean") throw settingsError("sounds.search is true or false.");
    next.sounds.search = change.sounds.search;
  }
  if (change.agents?.app !== undefined) {
    if (change.agents.app !== "" && !AGENT_APP_KINDS.includes(change.agents.app)) throw settingsError(`agents.app is one of ${AGENT_APP_KINDS.join(", ")}, or "" for the first one that is ready.`);
    next.agents.app = change.agents.app;
  }
  if (change.agents?.tools !== undefined) {
    if (!AGENT_TOOLS.includes(change.agents.tools)) throw settingsError(`agents.tools is ${AGENT_TOOLS.join(" or ")}.`);
    next.agents.tools = change.agents.tools;
  }
  // An optional free Freesound API key (backend/sound-search.mjs); "" removes it.
  if (change.sounds?.freesoundKey !== undefined) {
    const key = change.sounds.freesoundKey;
    if (typeof key !== "string" || (key !== "" && !/^[A-Za-z0-9]{8,64}$/.test(key))) throw settingsError("sounds.freesoundKey is a Freesound API key (letters and digits) or \"\" to remove it.");
    if (key) next.sounds.freesoundKey = key; else delete next.sounds.freesoundKey;
  }
  if (change.appearance) {
    if (!next.appearance) next.appearance = defaultSettings().appearance;
    const { dockLayout, stageMode, pinnedStageId, scrimOpacity, stageMotion, easterEggs, unlockedStages, disabledStages } = change.appearance;
    if (dockLayout !== undefined) {
      if (!DOCK_LAYOUTS.includes(dockLayout)) throw settingsError(`appearance.dockLayout is one of ${DOCK_LAYOUTS.join(", ")}.`);
      next.appearance.dockLayout = dockLayout;
    }
    if (stageMode !== undefined) {
      if (!STAGE_MODES.includes(stageMode)) throw settingsError(`appearance.stageMode is one of ${STAGE_MODES.join(", ")}.`);
      next.appearance.stageMode = stageMode;
    }
    if (pinnedStageId !== undefined) {
      if (typeof pinnedStageId !== "string" || !STAGE_ID_PATTERN.test(pinnedStageId))
        throw settingsError("appearance.pinnedStageId must be a stage theme id (lowercase letters, digits and hyphens).");
      next.appearance.pinnedStageId = pinnedStageId;
    }
    if (scrimOpacity !== undefined)
      next.appearance.scrimOpacity = wholeNumber(scrimOpacity, SETTING_BOUNDS.scrimOpacity, "The dark layer opacity");
    if (stageMotion !== undefined) {
      if (!STAGE_MOTIONS.includes(stageMotion)) throw settingsError(`appearance.stageMotion is ${STAGE_MOTIONS.join(" or ")}.`);
      next.appearance.stageMotion = stageMotion;
    }
    if (easterEggs !== undefined) {
      if (typeof easterEggs !== "boolean") throw settingsError("appearance.easterEggs is true or false.");
      next.appearance.easterEggs = easterEggs;
    }
    if (unlockedStages !== undefined) next.appearance.unlockedStages = stageIdList(unlockedStages, "unlockedStages");
    if (disabledStages !== undefined) next.appearance.disabledStages = stageIdList(disabledStages, "disabledStages");
  }
  return next;
}

/**
 * Settings read from a saved dashboard.json, field by field: every valid field is kept, and each
 * unknown or invalid one is dropped (its default stays). Returns { settings, dropped }, where
 * dropped lists "<field>: <why>" for the one warning the caller prints. `options` go to mergeSettings.
 */
export function loadSettings(stored, options = {}) {
  let settings = defaultSettings();
  const dropped = [];
  const take = (name, change) => {
    try { settings = mergeSettings(settings, change, options); }
    catch (error) { dropped.push(`${name}: ${error.message.replace(/\.$/, "")}`); }
  };
  if (stored === undefined || stored === null) return { settings, dropped };
  if (!isObject(stored)) return { settings, dropped: ["settings: not a JSON object"] };
  for (const [key, value] of Object.entries(stored)) {
    if (key === "channels") take(key, { channels: value });
    else if (key === "approvals" || Object.hasOwn(SETTING_FIELDS, key)) {
      if (!isObject(value)) { dropped.push(`${key}: not an object of settings`); continue; }
      for (const [field, fieldValue] of Object.entries(value)) {
        if (key !== "approvals" && !SETTING_FIELDS[key].includes(field)) dropped.push(`${key}.${field}: not a setting this version of kino knows`);
        else take(`${key}.${field}`, { [key]: { [field]: fieldValue } });
      }
    } else dropped.push(`${key}: not a setting this version of kino knows`);
  }
  return { settings, dropped };
}

/** The person's stop rules from their settings ({approvals, limits}); missing values take the defaults. */
export function stopRules(approvals = {}, limits = {}) {
  const policy = {}, skipUnder = {};
  for (const kind of STOP_KINDS) {
    policy[kind] = approvals?.[`checkpoint-${kind}`] === "allow" ? "allow" : "ask";
    const value = limits?.[STOP_SKIP_FIELDS[kind]];
    skipUnder[kind] = Number.isSafeInteger(value) && value >= 0 ? value : DEFAULT_STOP_RULES.skipUnder[kind];
  }
  return { policy, skipUnder };
}
