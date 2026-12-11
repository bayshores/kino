// Inspire (F3): look at how other edits are cut. kino searches YouTube with yt-dlp (no key, no
// account, no cookies), then measures each result: it downloads a small copy (360p at most, the
// first 90 s at most) into <data>/inspire/work, finds the cuts (shot-detection.mjs) and the beat
// (audio-analysis.mjs), measures its fingerprint (backend/measure: motion, camera moves, text on
// screen and how it appears, transitions, palette; Apple Vision on a Mac), keeps small frame
// strips around the moments worth seeing, and deletes the copy. What stays, in <data>/inspire:
// <video id>.json (the numbers and the fingerprint), .jpg (the thumbnail), .prints.json (one
// feature print a shot, for "how alike") and strips/<video id>/ (6 frames 240 px wide around each
// cut, motion peak and text entrance, at most 24 small JPEGs) and stills/<video id>/ (10 frames at
// the copy's own size, for judge rounds: agent/judge.mjs). The footage never goes into a project.
//
// Each project keeps its own searches (query, how many found, who searched) and saved references
// in its agent state (agent/state.mjs, the `inspire` key), so they go when the project is deleted.
//
// One measuring job runs at a time (a download, then FFmpeg twice), in a queue that can be
// cancelled. Every change is published to the dashboard: {type:"inspire", projectId, inspire}
// when a project's searches or saved list change, {type:"inspire-ref", ref} when a reference's
// measuring moves on (with its cuts and beat as soon as they are found), and
// {type:"inspire-live", live} about 4 times a second while its motion and text are read: the frame
// being measured (a small JPEG), its flow arrows and the text Vision read on it. Live frames are
// only sent, never saved.
import { existsSync } from "node:fs";
import { mkdir, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { randomUUID } from "node:crypto";
import { beatFitLine } from "./measure/beat-fit.mjs";
import { replayLines } from "./measure/replay-graph.mjs";
import { ONSCREEN_KINDS, onscreenMoments } from "./measure/suggest.mjs";
import { backgroundStep } from "./render-activity.mjs";
import { createSlots, createYouTubeGate } from "./process-slots.mjs";
import { SEARCH_KINDS } from "./agent/actions.mjs";
import { lookVector, rankLooks } from "./look-embed.mjs";
import { junkSound, rankSounds, sfxPrompt, soundVector } from "./sfx-rank.mjs";
import { numbersWithMedian } from "../engine/footage/refPace.js";
import { call, callText } from "./agent/next-call.mjs";
import { referenceSkeleton, skeletonLine } from "./skeleton.mjs";
import {
  COMPILATION_SECONDS, FAR_LONGER, FEW_VIEWS, IDEA_LIMITS, LEND_MIN_FRAMES, LONG_ENOUGH, MAX_IDEAS, MAX_SKIPPED, MAX_SOUND_SECONDS,
  ON_BEAT_SECONDS, ORIGIN_MAX_WORDS, ORIGIN_MIN_TITLES, ORIGIN_PHRASE_WORDS, ORIGIN_QUERY_LENGTH, ORIGIN_SHARE, ORIGIN_TOP,
  ORIGIN_VIEWED, ORIGIN_VIEWED_IN, ORIGIN_VIEWED_SHARE, PER_CHANNEL, PLAIN_TEXT, RAW_CUTS, RAW_SECONDS, SHORT_SECONDS, SMALL_MARK,
  SOUND_PEAKS, SOUND_SEARCH_COUNT, STAYS_SHARE, TAKE_LIMIT, VERY_SHORT,
  cleanIdeas, cleanTake, clock, countOnsets, doubtOf, dropNonEdits, dropReason, droppedText, fitNote, lendLine, lentCuts,
  lentSections, measureNumbers, measuredDoubt, originOf, originPhrase, originQuery, quietDoubt, rankResults, rhythmCues,
  round, sharedLine, sharedWords, soundShape, stem, takeCutNote, takeSaysWhat, takeStretch, takeWithoutStretch,
} from "./inspire-vetting.mjs";
import {
  BOT_CHECK, BOT_CHECK_PAUSE_MS, CLOSED_PLATFORM, JS_RUNTIMES, LIVE_WIDTH, MAX_HEIGHT, MAX_QUERY_LENGTH, MAX_SEARCH_COUNT,
  MEASURE_SECONDS, NO_JS_RUNTIME, NO_YTDLP, SEARCH_COUNT,
  cannotPlayLine, cannotPlayReason, closedPlatform, downloadArgs, encodeLiveFrame, fileRefId, inspireTools, isYouTubeUrl,
  jsRuntime, liveFlow, lookupYouTube, mixYouTube, parseSearchLines, parseVideoInfo, refId, runYtDlp, screenNumbers,
  searchYouTube, shortsSearchUrl, soundDownloadArgs, toolPath, ytDlpCommand,
} from "./inspire-ytdlp.mjs";
import {
  fingerprintLines, ideasAnswerText, ideasProposedText, medianBeatWords, numbersLine, projectText, quoted, rankedSoundsText,
  searchText, shapeWords, soundLine, soundResultLine, soundView, sourceWords, viewsShort,
} from "./inspire-text.mjs";
import { createInspireMeasurer } from "./inspire-measure.mjs";

/** Spoken lines a measured reference keeps (the first ones in time). */
export const HEARD_LINES_KEPT = 12;
/** Lines the save and read answers print, and the longest line printed (characters). */
export const HEARD_LINES_SHOWN = 4;
const HEARD_LINE_CHARS = 60;
const HEARD_SAID_WORDS = 6;

const heardKey = (text) => String(text).toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();

/**
 * A reference's heard lines, each text once: [{at, text, times}] in time order. The voice measure
 * hears song lyrics as well as speech, and a sung hook (or whisper repeating itself) comes back as
 * the same text again and again: run 8's song gave one hook 8 times in 30 s
 *.
 */
export function heardLinesOnce(lines = []) {
  const byText = new Map();
  for (const line of lines) {
    if (!line?.text) continue;
    const key = heardKey(line.text);
    if (byText.has(key)) byText.get(key).times += 1;
    else byText.set(key, { at: line.at, text: line.text, times: 1 });
  }
  return [...byText.values()];
}

// A line that repeats three words or more inside itself ("in love with you I'm going to be in love with you").
function loops(text) {
  const words = heardKey(text).split(" ");
  const seen = new Set();
  for (let at = 0; at + 3 <= words.length; at += 1) {
    const three = words.slice(at, at + 3).join(" ");
    if (seen.has(three)) return true;
    seen.add(three);
  }
  return false;
}

/** The words a said: takes from a line: its first clause of 3 words or more, at most six words, no ellipsis (said: matches words, a cut "e…" matches nothing). */
export function saidWords(text) {
  const words = String(text).replace(/"/g, "'").split(/\s+/).filter(Boolean).slice(0, HEARD_SAID_WORDS);
  const stop = words.findIndex((word, index) => index >= 2 && /[,;:.!?]$/.test(word));
  return (stop >= 0 ? words.slice(0, stop + 1) : words).join(" ").replace(/[\s,;:.!?]+$/, "");
}

/**
 * The line of these a footage said: can look for, or null: the first one said once, of three
 * words or more and not looping (a short "No." matches every video; a repeated or looping line is
 * most likely the song's hook, which no found video says). lines: heardLinesOnce's.
 */
export function offeredLine(lines = []) {
  return lines.find((line) => (line.times ?? 1) === 1 && line?.text && line.text.split(/\s+/).length >= 3 && !loops(line.text)) ?? null;
}

/**
 * The words kino already holds for a measured reference, and a footage call that looks for the
 * picture that says one of them, or "". The lines are what the voice measure (heard.lines) wrote
 * while it found where a voice plays: nothing is transcribed for this. That measure hears singing
 * too, so the head says "a voice or the song", a repeated text is shown once with its count, and
 * the call is offered only for a line offeredLine accepts. The slot names the source of the
 * footage, not the reference.
 */
export function heardLinesText(ref) {
  const lines = heardLinesOnce(ref?.heard?.lines);
  if (!lines.length) return "";
  const clip = (text) => (text.length > HEARD_LINE_CHARS ? `${text.slice(0, HEARD_LINE_CHARS - 1).trimEnd()}…` : text).replaceAll('"', "'");
  const shown = lines.slice(0, HEARD_LINES_SHOWN);
  const offered = offeredLine(shown);
  return [`words heard in it (a voice or the song): ${shown.map((line) => `${Number(line.at).toFixed(1)} "${clip(line.text)}"${line.times > 1 ? ` (${line.times} times)` : ""}`).join(", ")}${lines.length > shown.length ? `, … (${lines.length} in all)` : ""}`,
    offered ? `footage that says one: ${callText(call("library", { topic: "footage", search: "<series or subject>", said: saidWords(offered.text) }))}` : ""].filter(Boolean).join("\n");
}

// Public re-exports from extracted Inspire modules (preserving 100% backwards compatibility).
export {
  BOT_CHECK, BOT_CHECK_PAUSE_MS, CLOSED_PLATFORM, COMPILATION_SECONDS, FAR_LONGER, FEW_VIEWS, JS_RUNTIMES, LIVE_WIDTH,
  LONG_ENOUGH, MAX_HEIGHT, MAX_IDEAS, MAX_QUERY_LENGTH, MAX_SEARCH_COUNT, MAX_SKIPPED, MAX_SOUND_SECONDS, MEASURE_SECONDS,
  NO_JS_RUNTIME, NO_YTDLP, ON_BEAT_SECONDS, ORIGIN_MAX_WORDS, ORIGIN_MIN_TITLES, ORIGIN_PHRASE_WORDS, ORIGIN_QUERY_LENGTH,
  ORIGIN_SHARE, ORIGIN_TOP, ORIGIN_VIEWED, ORIGIN_VIEWED_IN, ORIGIN_VIEWED_SHARE, PER_CHANNEL, PLAIN_TEXT, RAW_CUTS,
  RAW_SECONDS, SEARCH_COUNT, SEARCH_KINDS, SHORT_SECONDS, SMALL_MARK, SOUND_PEAKS, SOUND_SEARCH_COUNT, STAYS_SHARE,
  TAKE_LIMIT, VERY_SHORT,
  cannotPlayLine, cannotPlayReason, cleanIdeas, cleanTake, clock, closedPlatform, countOnsets, doubtOf, downloadArgs,
  dropNonEdits, dropReason, droppedText, encodeLiveFrame, fileRefId, fingerprintLines, fitNote, ideasAnswerText,
  ideasProposedText, inspireTools, isYouTubeUrl, jsRuntime, lendLine, lentCuts, lentSections, liveFlow, lookupYouTube,
  measureNumbers, measuredDoubt, mixYouTube, numbersLine, originOf, originPhrase, originQuery, parseSearchLines,
  parseVideoInfo, projectText, quietDoubt, rankResults, rankedSoundsText, refId, rhythmCues, runYtDlp, screenNumbers,
  searchText, searchYouTube, sharedLine, sharedWords, shortsSearchUrl, soundDownloadArgs, soundLine, soundResultLine,
  soundShape, takeCutNote, takeSaysWhat, takeStretch, takeWithoutStretch, toolPath, viewsShort, ytDlpCommand,
};

/** A search measures this many of its best results by itself; the others when read, saved or asked for. */
export const AUTO_MEASURE = 3;
export const CLIPS_KEPT_BYTES = 512 * 1024 * 1024;
/** Searches a project keeps (oldest dropped first) and references it may save. */
export const MAX_SEARCHES = 30;
export const MAX_SAVED = 100;
export const INSPIRE_VERSION = 3;
/** The shortest shot a reference keeps, in frames: an edit cut in 2-frame shots keeps every cut. */
export const REFERENCE_MIN_SHOT_FRAMES = 2;
/** Live frames: at most one this often (ms). */
export const LIVE_EVERY_MS = 250;

const STILLS_EACH = 1;
const REPLAY_WAIT_MS = 10_000;
const SOUND_SEARCH_SPARE = 8;

const emptyProject = () => ({ searches: [], saved: [], rejected: [], nextSearch: 1, ideas: null, nextIdeas: 1, seen: {} });

/** Creates the Inspire service managing per-project searches, saved references, and the measure queue. */
export function createInspire(deps) {
  const { directory, projectState, publish = () => {} } = deps;
  const now = deps.now ?? Date.now;
  const workRoot = path.join(directory, "work");
  const refs = new Map();
  const queue = [];
  let running = null;
  const waiters = new Map();
  const wanted = new Map();
  const step = deps.backgroundStep ?? backgroundStep;
  const youtube = deps.youtube ?? createYouTubeGate({ gapMs: 0, now, slot: createSlots(1) });
  const downloads = new Set(["download", "downloadSound"]);
  const heavy = {};
  for (const name of ["download", "probe", "findShots", "findBeats", "heard", "fingerprint", "strips", "stills", "downloadSound", "decodeSound", "soundPreview", "soundLoudness"]) {
    if (typeof deps[name] !== "function") continue;
    const work = downloads.has(name)
      ? (videoId, folder, { force, ...options } = {}) => youtube(() => deps[name](videoId, folder, options), { force, signal: options.signal })
      : deps[name];
    heavy[name] = (...args) => step(() => work(...args), { urgent: () => wanted.size > 0, signal: running?.controller.signal });
  }
  let started = null;
  const inFlight = new Set();
  const forced = new Set();
  const heardTried = new Set();
  const heardPending = new Set();
  const heardOnly = new Set();
  const voiceWanted = new Set();

  async function start() {
    started ??= (async () => {
      await rm(workRoot, { recursive: true, force: true }).catch(() => {});
      await mkdir(directory, { recursive: true, mode: 0o700 });
    })();
    return started;
  }

  const keyOf = (id) => (id.startsWith("file:") ? `file.${id.slice(5)}` : id.slice(3));
  const fileOf = (id, ext) => path.join(directory, `${keyOf(id)}.${ext}`);
  const stripsOf = (id) => path.join(directory, "strips", keyOf(id));
  const stillsOf = (id) => path.join(directory, "stills", keyOf(id));
  const soundOf = (id) => path.join(directory, "sounds", `${keyOf(id)}.m4a`);
  const clipsRoot = path.join(directory, "clips");
  const clipOf = (id, ext = "mp4") => path.join(clipsRoot, `${keyOf(id)}.${ext}`);

  const readProject = async (projectId) => ({ ...emptyProject(), ...(await projectState.read(projectId)) });
  const isSound = (record) => record?.kind === "sound";
  const needsStills = (record) => record?.state === "measured" && !record.stills?.length && Boolean(deps.stills);
  const sparseStills = (record) => record?.state === "measured" && record.stills?.length > 0 && record.stillsEach !== STILLS_EACH && Boolean(deps.stills);
  const outdated = (record) => !isSound(record) && record?.state === "measured" && (record.version ?? 1) < INSPIRE_VERSION && Boolean(deps.fingerprint);
  const unmeasured = (record) => (isSound(record) ? !record.sound && record.state !== "failed" : (record.state !== "measured" && record.state !== "failed") || outdated(record));

  async function load(id) {
    if (refs.has(id)) return refs.get(id);
    try {
      const saved = JSON.parse(await readFile(fileOf(id, "json"), "utf8"));
      if (saved?.id === id) {
        const record = saved.state === "measured" || saved.state === "failed" ? saved : { ...saved, state: "found" };
        if (!refs.has(id)) refs.set(id, record);
        return refs.get(id);
      }
    } catch { /* not measured yet */ }
    return null;
  }

  async function save(record) {
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const { phase, ...kept } = record;
    const temporary = `${fileOf(record.id, "json")}.${randomUUID()}.tmp`;
    await writeFile(temporary, JSON.stringify(kept), { mode: 0o600 });
    await rename(temporary, fileOf(record.id, "json"));
  }

  async function clipFile(id) {
    const record = await load(id);
    if (!record?.clip) return null;
    const file = clipOf(id, record.clip);
    return existsSync(file) ? file : null;
  }

  function summary(record, { full = false, look: withLook = false } = {}) {
    if (!record) return null;
    const waiting = queue.indexOf(record.id);
    const measured = record.state === "measured" ? measuredDoubt(record) : "";
    return {
      id: record.id, title: record.title, channel: record.channel, duration: record.duration, url: record.url,
      thumb: Boolean(record.thumb), kind: isSound(record) ? "sound" : "video",
      ...(record.vertical ? { vertical: true } : record.vertical === false ? { vertical: false } : {}),
      ...(record.clip ? { clip: true } : {}), ...(record.local ? { local: true } : {}),
      ...(record.views != null ? { views: record.views } : {}), ...(record.verified ? { verified: true } : {}), ...(record.followers != null ? { followers: record.followers } : {}),
      ...(record.doubt ? { doubt: record.doubt } : {}), ...(measured ? { measuredDoubt: measured } : {}), ...(record.same ? { same: true } : {}), ...(record.copies?.length ? { copies: record.copies } : {}),
      state: running?.id === record.id ? "measuring" : waiting >= 0 ? "queued" : isSound(record) && !record.sound && record.state === "measured" ? "found" : record.state,
      ...(running?.id === record.id ? { phase: running.phase, ...(running.partial ? { partial: running.partial } : {}) } : {}),
      ...(waiting >= 0 ? { place: waiting + 1 } : {}),
      ...(record.sound ? { sound: soundView(record.sound) } : {}),
      ...(record.numbers ? { numbers: record.numbers } : {}),
      ...(record.bpm ? { bpm: record.bpm } : {}),
      ...(record.error ? { error: record.error } : {}),
      ...(record.measuredAt ? { measuredAt: record.measuredAt } : {}),
      ...(record.fingerprint ? { print: screenNumbers(record.fingerprint), strips: record.strips?.length ?? 0 } : {}),
      ...(record.fingerprintError ? { fingerprintError: record.fingerprintError } : {}),
      ...(full && record.fingerprint ? { fingerprint: record.fingerprint, stripList: record.strips ?? [] } : {}),
      ...(withLook && record.look ? { look: record.look } : {}),
      ...(full && record.heard ? { heard: record.heard } : {}),
      ...(full && record.replay ? { replay: record.replay } : {}),
    };
  }

  function changed(record) {
    try { publish({ type: "inspire-ref", ref: summary(record) }); } catch { /* the dashboard may be gone */ }
  }

  function setPhase(record, phase) {
    if (running?.id !== record.id) return;
    running.phase = phase;
    changed(record);
  }

  const measurer = createInspireMeasurer({
    deps, heavy, directory, workRoot, clipsRoot, youtube, now,
    forced, heardOnly, voiceWanted,
    paths: { keyOf, fileOf, stripsOf, stillsOf, soundOf, clipOf },
    getRunning: () => running, setPhase, load, save, changed, isSound, unmeasured, start, publish,
    constants: { CLIPS_KEPT_BYTES, INSPIRE_VERSION, LIVE_EVERY_MS, REFERENCE_MIN_SHOT_FRAMES, STILLS_EACH },
  });

  async function projectView(projectId) {
    const state = await readProject(projectId);
    const ids = new Set([...state.searches.flatMap((search) => search.ids ?? []), ...state.saved]);
    const refList = {};
    for (const id of ids) {
      const record = await load(id);
      if (record) refList[id] = { ...summary(record), ...(record.heard?.lines?.length ? { lines: heardLinesOnce(record.heard.lines).slice(0, HEARD_LINES_SHOWN) } : {}) };
    }
    const searches = [];
    for (const search of state.searches) {
      const shown = search.state === "searching" && !inFlight.has(`${projectId}/${search.n}`)
        ? { ...search, state: "failed", error: "kino stopped before this search finished" } : search;
      searches.push(search.kind === "sounds" && search.state === "done" ? { ...shown, ranks: await soundRanks(search) } : shown);
    }
    return {
      searches, saved: state.saved, keys: state.keys ?? {}, looking: state.looking ?? null, refs: refList,
      queue: { running: running?.id ?? null, phase: running?.phase ?? null, waiting: queue.length },
      live: running?.live ?? null,
      ideas: state.ideas ? await ideasView(state.ideas) : null,
    };
  }

  async function soundRanks(search) {
    try {
      const entries = [];
      for (const id of search.ids ?? []) {
        const record = await load(id);
        if (record?.sound) entries.push({ id, title: record.title, vector: soundVector(record.sound, deps.embedModel), seconds: record.sound.length, onsets: record.sound.onsets });
      }
      if (!entries.some((entry) => entry.vector)) return {};
      const [query] = deps.embedText ? (await deps.embedText([sfxPrompt(search.query)])) ?? [null] : [null];
      const taste = deps.soundTaste ? await deps.soundTaste.read() : null;
      const ranked = rankSounds(entries, { query, taste, model: deps.embedModel, words: search.query });
      return Object.fromEntries(ranked.filter((row) => row.score !== null).map((row, index) => [row.id, { ...row, order: index + 1 }]));
    } catch { return {}; }
  }

  async function soundTasteEntry(id) {
    const record = await load(id);
    if (!isSound(record) || !record.sound) return null;
    return { id, title: record.title, creator: record.channel ?? "YouTube", source: "youtube", measure: { embedding: record.sound.embedding ?? null } };
  }

  async function searchView(projectId, n) {
    const state = await readProject(projectId);
    const search = state.searches.find((item) => item.n === n);
    if (!search) return null;
    const results = [];
    for (const id of search.ids ?? []) { const record = await load(id); if (record) results.push(summary(record)); }
    return { search, ranks: search.kind === "sounds" ? await soundRanks(search) : {}, results };
  }

  async function ideasView(ideas) {
    const record = await load(ideas.ref);
    return { ...ideas, title: record?.title ?? ideas.ref, seconds: record?.numbers?.seconds ?? record?.duration ?? null, thumb: Boolean(record?.thumb),
      strips: (record?.strips ?? []).map((strip) => ({ at: strip.at, file: strip.file })) };
  }

  async function updateProject(projectId, change) {
    const result = await projectState.update(projectId, (current) => {
      const state = { ...emptyProject(), ...current };
      const value = change(state);
      return { state, value };
    });
    try { publish({ type: "inspire", projectId, inspire: await projectView(projectId) }); } catch { /* the dashboard may be gone */ }
    return result;
  }

  async function recordSingleSearch(projectId, { query, id, by }) {
    await updateProject(projectId, (state) => {
      const made = { n: state.nextSearch, query, by: by ?? "you", at: new Date(now()).toISOString(), state: "done", wanted: 1, ids: [id], count: 1 };
      state.nextSearch += 1;
      state.searches = [...state.searches, made].slice(-MAX_SEARCHES);
    });
  }

  function enqueue(id, { first = false } = {}) {
    if (running?.id === id) return;
    const at = queue.indexOf(id);
    if (at >= 0) {
      if (!first) return;
      queue.splice(at, 1);
    }
    const sound = isSound(refs.get(id));
    const firstVideo = sound ? queue.findIndex((other) => !isSound(refs.get(other))) : -1;
    if (first) voiceWanted.add(id);
    if (first) queue.unshift(id); else if (firstVideo >= 0) queue.splice(firstVideo, 0, id); else queue.push(id);
    if (refs.has(id)) changed(refs.get(id));
    pump();
  }

  function queueHeard(id, opts) {
    heardPending.add(id);
    heardOnly.add(id);
    enqueue(id, opts);
  }

  function settle(id) {
    for (const resolve of waiters.get(id) ?? []) resolve();
    waiters.delete(id);
  }

  function pump() {
    if (running || !queue.length) return;
    const id = queue.shift();
    const controller = new AbortController();
    running = { id, controller, phase: "fetching" };
    measurer.measure(id, controller.signal)
      .catch(() => {})
      .finally(() => {
        running = null;
        heardPending.delete(id);
        voiceWanted.delete(id);
        if (forced.has(id)) queue.unshift(id);
        if (refs.has(id)) changed(refs.get(id));
        if (!forced.has(id)) settle(id);
        pump();
      });
  }

  async function search(projectId, query, { by, count = SEARCH_COUNT, signal, kind = "videos", seconds } = {}) {
    await start();
    const words = String(query ?? "").replace(/\s+/g, " ").trim().slice(0, MAX_QUERY_LENGTH);
    if (!words) throw new Error("A search needs words, such as walking tour edit.");
    if (!SEARCH_KINDS.includes(kind)) throw new Error(`kind is "videos", "shorts" or "sounds" (got ${JSON.stringify(kind)}).`);
    const sounds = kind === "sounds";
    const wantedCount = sounds ? SOUND_SEARCH_COUNT : Math.max(1, Math.min(MAX_SEARCH_COUNT, Math.round(Number(count)) || SEARCH_COUNT));
    const entry = await updateProject(projectId, (state) => {
      const made = { n: state.nextSearch, query: words, kind, by: by ?? "you", at: new Date(now()).toISOString(), state: "searching", wanted: wantedCount, ids: [] };
      inFlight.add(`${projectId}/${made.n}`);
      state.nextSearch += 1;
      state.searches = [...state.searches, made].slice(-MAX_SEARCHES);
      return made;
    });
    let results;
    const dropped = {};
    const droppedItems = [];
    try {
      results = sounds ? (await deps.search(`${words} sound effect`, { count: wantedCount + SOUND_SEARCH_SPARE, signal }))
        .filter((result) => result.duration <= MAX_SOUND_SECONDS && !junkSound(result.title, { words, seconds: result.duration })).slice(0, wantedCount)
        : await deps.search(words, { count: wantedCount, signal, vet: true, dropped, droppedItems, seconds, ...(kind === "shorts" ? { shorts: true } : {}) });
    } catch (error) {
      inFlight.delete(`${projectId}/${entry.n}`);
      await updateProject(projectId, (state) => {
        const found = state.searches.find((item) => item.n === entry.n);
        if (found) Object.assign(found, { state: "failed", error: String(error.message).slice(0, 200) });
      });
      throw error;
    }
    inFlight.delete(`${projectId}/${entry.n}`);
    for (const result of results) {
      const known = await load(result.id);
      if (known) {
        if (result.vertical && known.vertical === undefined) Object.assign(known, { vertical: true, thumb: false });
        Object.assign(known, { title: result.title, channel: result.channel, duration: result.duration, views: result.views, verified: result.verified, doubt: result.doubt },
          known.vertical === false ? {} : { url: result.url, thumbnail: result.thumbnail });
      } else refs.set(result.id, { ...result, state: "found", thumb: false });
      if (sounds) refs.get(result.id).kind = "sound";
    }
    let collapsed = [];
    if (!sounds && deps.look && !deps.look.failed?.()) {
      try { ({ results, collapsed } = await rankByLook(projectId, words, results, signal)); }
      catch { /* kino's views-and-slop order stands */ }
    }
    const done = await updateProject(projectId, (state) => {
      const found = state.searches.find((item) => item.n === entry.n);
      const made = { state: "done", ids: results.map((result) => result.id), count: results.length, ...(collapsed.length ? { collapsed } : {}) };
      if (found) Object.assign(found, made);
      return found ?? { ...entry, ...made };
    });
    let autoLeft = AUTO_MEASURE;
    for (const result of results) {
      const record = refs.get(result.id);
      measurer.fetchThumb(record).catch(() => {});
      if (isSound(record)) { if (!record.sound) enqueue(record.id); continue; }
      if (record.state === "measured" || autoLeft <= 0) continue;
      autoLeft -= 1;
      enqueue(record.id);
    }
    return { search: done, results: results.map((result) => summary(refs.get(result.id))), collapsed, dropped, droppedItems };
  }

  async function origin(about, { ask = [], signal } = {}) {
    const query = originQuery(about?.quote ?? about?.text);
    if (!query) return { skipped: "the about line has no words to search" };
    const phrase = originPhrase(about?.quote ?? about?.text, ask);
    const searches = await Promise.allSettled([query, ...(phrase ? [phrase] : [])].map((words) => deps.search(words, { count: MAX_SEARCH_COUNT, signal })));
    const failed = searches.find((one) => one.status === "rejected");
    if (failed && searches.every((one) => one.status === "rejected")) {
      const error = failed.reason;
      return { query, ...(phrase ? { phrase } : {}), skipped: error?.code === "NO_YTDLP" ? "yt-dlp is not installed" : `the search failed: ${String(error?.message).replace(/\s+/g, " ").slice(0, 80)}` };
    }
    const [named, beside] = searches.map((one) => (one.status === "fulfilled" ? originOf(one.value, about, { ask }) : null));
    if (!phrase) return { query, ...named };
    const first = new Set((beside?.words ?? []).map(({ word }) => stem(word.toLowerCase())));
    const words = [...(beside?.words ?? []).map((entry) => ({ ...entry, query: phrase })), ...(named?.words ?? []).filter(({ word }) => !first.has(stem(word.toLowerCase())))].slice(0, ORIGIN_MAX_WORDS);
    const top = [...(beside?.top ?? []), ...(named?.top ?? [])].filter((item, k, all) => all.findIndex((other) => other.id === item.id) === k).slice(0, ORIGIN_TOP);
    return { query, phrase, words, top };
  }

  async function rankByLook(projectId, words, results, signal) {
    const records = results.map((result) => refs.get(result.id));
    await Promise.all(records.map((record) => Promise.race([measurer.fetchThumb(record, signal), new Promise((resolve) => { setTimeout(resolve, 8000).unref?.(); })])));
    const thumbs = records.filter((record) => record.thumb && !lookVector(record, deps.look.model));
    const embedded = thumbs.length ? await deps.look.images(thumbs.map((record) => fileOf(record.id, "jpg"))) : null;
    thumbs.forEach((record, k) => { if (embedded?.vectors[k]) record.thumbLook = { model: embedded.model, vector: embedded.vectors[k] }; });
    await Promise.all(thumbs.map((record) => save(record).catch(() => {})));
    const state = await readProject(projectId);
    const vectorsOf = async (ids) => (await Promise.all(ids.map(load))).map((record) => lookVector(record, deps.look.model)).filter(Boolean);
    const [query] = records.some((record) => lookVector(record, deps.look.model)) ? (await deps.look.text([words])) ?? [null] : [null];
    const ranked = rankLooks(records, { query, liked: await vectorsOf(state.saved), rejected: await vectorsOf(state.rejected ?? []), model: deps.look.model });
    for (const { id, into } of ranked.collapsed) {
      const keeper = refs.get(into);
      keeper.copies = [...new Set([...(keeper.copies ?? []), id])].slice(-5);
      await save(keeper).catch(() => {});
    }
    const place = new Map(ranked.results.map((record, index) => [record.id, index]));
    return { results: results.filter((result) => place.has(result.id)).sort((a, b) => place.get(a.id) - place.get(b.id)), collapsed: ranked.collapsed };
  }

  async function add(projectId, id, { by, signal } = {}) {
    const known = await load(id);
    if (known) return summary(known);
    await start();
    const result = await deps.lookup(id.slice(3), { signal });
    if (!refs.has(id)) refs.set(id, { ...result, state: "found", thumb: false, replayAt: new Date(now()).toISOString() });
    const record = refs.get(id);
    await recordSingleSearch(projectId, { query: record.url, id, by });
    measurer.fetchThumb(record).catch(() => {});
    return summary(record);
  }

  async function addFile(projectId, file, { by, signal } = {}) {
    const id = await fileRefId(file);
    const known = await load(id);
    if (known) {
      if (known.local && known.local.path !== file) { known.local.path = file; await save(known).catch(() => {}); }
      return summary(known);
    }
    await start();
    const probed = deps.probe ? await deps.probe(file, { signal }) : null;
    if (probed && !(probed.width > 0 && probed.height > 0)) throw new Error(`${path.basename(file)} has no picture.`);
    const title = path.basename(file, path.extname(file)).slice(0, 100) || "local video";
    const record = {
      id, title, channel: "local file", duration: Number(probed?.duration) > 0 ? probed.duration : 0,
      state: "found", thumb: false, local: { path: file }, replayAt: new Date(now()).toISOString(),
      ...(probed?.width > 0 ? { vertical: probed.height > probed.width } : {}),
    };
    refs.set(id, record);
    await save(record);
    await recordSingleSearch(projectId, { query: `file ${title}`, id, by });
    return summary(record);
  }

  async function reference(id, { wait = 0, full = false, look = false, replay = false } = {}) {
    const record = await load(id);
    if (!record) return null;
    const graph = replay ? fillReplay(record) : null;
    if (wait > 0 && unmeasured(record)) {
      voiceWanted.add(id);
      enqueue(id, { first: true });
      await waitFor(id, wait);
    }
    if (graph) await Promise.race([graph, new Promise((resolve) => { const timer = setTimeout(resolve, deps.replayWaitMs ?? REPLAY_WAIT_MS); timer.unref?.(); })]);
    const latest = refs.get(id) ?? record;
    const view = summary(latest, { full, look });
    wantVoice(latest);
    return view;
  }

  const replayAsks = new Map();
  function fillReplay(record) {
    if (!deps.replay || isSound(record) || record.local || record.replayAt || youtube.paused()) return null;
    if (!replayAsks.has(record.id)) {
      replayAsks.set(record.id, (async () => {
        try {
          const graph = await deps.replay(record.id.slice(3));
          record.replayAt = new Date(now()).toISOString();
          if (graph) record.replay = graph;
          if (record.state === "measured" || record.state === "failed") await save(record).catch(() => {});
        } catch { /* the graph is extra: the read goes on without it */ }
      })());
      replayAsks.get(record.id).then(() => replayAsks.delete(record.id));
    }
    return replayAsks.get(record.id);
  }

  function wantVoice(record) {
    if (!record?.heard?.voiceLater || isSound(record) || record.state !== "measured" || !heavy.heard || !(heavy.download || record.local) || heardOnly.has(record.id)) return;
    queueHeard(record.id, { first: true });
  }

  async function remeasure(id) {
    const record = await load(id);
    if (!record) return null;
    if (record.state === "failed") record.state = "found";
    if (unmeasured(record)) {
      forced.add(id);
      enqueue(id, { first: true });
    } else if (record.heard?.voiceLater) {
      wantVoice(record);
    } else if (!isSound(record) && record.state === "measured" && !Number.isFinite(record.heard?.lufs) && heavy.heard && (heavy.download || record.local) && !heardOnly.has(id)) {
      queueHeard(id, { first: true });
    }
    return summary(record);
  }

  function cancel(id = null) {
    let stopped = 0;
    for (let index = queue.length - 1; index >= 0; index -= 1) {
      if (id && queue[index] !== id) continue;
      const [gone] = queue.splice(index, 1);
      stopped += 1;
      heardPending.delete(gone);
      heardOnly.delete(gone);
      settle(gone);
      if (refs.has(gone)) changed(refs.get(gone));
    }
    if (running && (!id || running.id === id)) {
      running.controller.abort();
      stopped += 1;
    }
    return stopped;
  }

  async function forget(projectId, n) {
    return updateProject(projectId, (state) => {
      const found = state.searches.find((item) => item.n === n);
      if (!found) throw new Error(`There is no search ${n} in this project${state.searches.length ? `: they are ${state.searches.map((item) => item.n).join(", ")}` : ""}.`);
      state.searches = state.searches.filter((item) => item.n !== n);
      inFlight.delete(`${projectId}/${n}`);
      return found;
    });
  }

  async function importSound(id) {
    const record = await load(id);
    if (!isSound(record) || !record.sound || !existsSync(soundOf(id))) return null;
    if (!deps.addMedia) throw new Error("kino cannot import sounds here.");
    await start();
    const folder = path.join(workRoot, `import-${randomUUID().slice(0, 8)}`);
    await mkdir(folder, { recursive: true, mode: 0o700 });
    try {
      const copy = path.join(folder, "sound.m4a");
      await writeFile(copy, await readFile(soundOf(id)), { mode: 0o600 });
      const credit = {
        source: "youtube", id, title: record.title, channel: record.channel, url: record.url, license: "unknown",
        ...(record.verified ? { verified: true } : {}),
        line: `"${record.title}" by ${record.channel || "unknown"} (YouTube) ${record.url}`, file: "AAC from YouTube",
      };
      return await deps.addMedia(copy, { name: `${record.title}.m4a`.slice(0, 200), mime: "audio/mp4", extra: { credit } });
    } finally {
      await rm(folder, { recursive: true, force: true }).catch(() => {});
    }
  }

  async function soundFile(id) {
    const record = await load(id);
    return record?.sound && existsSync(soundOf(id)) ? soundOf(id) : null;
  }

  const savedIds = async (projectId) => (await readProject(projectId)).saved;
  const savedKeys = async (projectId) => {
    const state = await readProject(projectId);
    return state.saved.map((id) => ({ id, keys: Object.keys(state.keys ?? {}).filter((key) => state.keys[key] === id) }));
  };
  const savedCount = async (projectId) => (await savedIds(projectId)).length;
  const labelsRevision = async (projectId) => (await readProject(projectId)).labelsRev ?? 0;

  async function setTake(projectId, id, text) {
    const take = cleanTake(text);
    return updateProject(projectId, (state) => {
      const takes = { ...(state.takes ?? {}) };
      if (take) takes[id] = take; else delete takes[id];
      state.takes = takes;
      return take;
    });
  }

  async function savedTakes(projectId) {
    const state = await readProject(projectId);
    return Object.fromEntries(Object.entries(state.takes ?? {}).filter(([id]) => state.saved.includes(id)));
  }

  async function setSaved(projectId, id, on = true, { key = null } = {}) {
    const record = await load(id);
    if (!record) throw new Error(`No reference ${id}: search first.`);
    if (on && record.state === "failed") record.state = "found";
    if (on && unmeasured(record)) voiceWanted.add(id);
    if (on && (unmeasured(record) || sparseStills(record))) enqueue(id, { first: true });
    else if (on) wantVoice(record);
    return updateProject(projectId, (state) => {
      const without = state.saved.filter((entry) => entry !== id);
      state.saved = on ? [...without, id].slice(-MAX_SAVED) : without;
      const rejected = (state.rejected ?? []).filter((entry) => entry !== id);
      state.rejected = on ? rejected : [...rejected, id].slice(-MAX_SAVED);
      const keys = Object.fromEntries(Object.entries(state.keys ?? {}).filter(([, ref]) => state.saved.includes(ref)));
      if (on && key) keys[key.toLowerCase()] = id;
      state.keys = keys;
      state.labelsRev = (state.labelsRev ?? 0) + 1;
      return state.saved.length;
    });
  }

  async function momentsOf(id) {
    const record = await load(id);
    return onscreenMoments({ stripList: record?.strips, numbers: record?.numbers });
  }

  async function setSeen(projectId, id, { at, kinds, words, strip: shownStrip = false }) {
    const state = await readProject(projectId);
    if (!state.saved.includes(id)) throw new Error(`${id} is not saved in this project`);
    const record = await load(id);
    const moments = onscreenMoments({ stripList: record?.strips, numbers: record?.numbers });
    let moment = moments.find((candidate) => Math.abs(candidate - at) <= 0.5);
    let offList = false;
    const seconds = Number.isFinite(record?.numbers?.seconds) ? record.numbers.seconds
      : Math.max(0, ...(record?.strips ?? []).map((strip) => strip.at).filter(Number.isFinite));
    if (moment === undefined && moments.length && (shownStrip || new Set(kinds).has("type")) && Number.isFinite(at) && at >= 0 && at <= seconds) {
      moment = shownStrip ? Math.round(at * 100) / 100 : Math.round(at * 10) / 10;
      offList = true;
    }
    if (moment === undefined) throw new Error(moments.length ? `${at} s is not one of its moments (${moments.join(", ")}); kind type may be at any time from 0 to ${Math.round(seconds * 10) / 10} s, and any kind at a strip time a look of this reference printed` : `${id} has no frame strips to label`);
    const kept = [...new Set(kinds)];
    if (!kept.length || kept.some((kind) => !ONSCREEN_KINDS.includes(kind))) throw new Error(`kinds are ${ONSCREEN_KINDS.join(", ")}`);
    const text = String(words ?? "").replace(/\s+/g, " ").trim();
    if (!text || text.length > 120) throw new Error("the words you see are 1 to 120 characters");
    const seen = await updateProject(projectId, (current) => {
      const others = (current.seen?.[id] ?? []).filter((entry) => entry.at !== moment);
      current.seen = { ...(current.seen ?? {}), [id]: [...others, { at: moment, kinds: kept, words: text }].sort((a, b) => a.at - b.at) };
      current.labelsRev = (current.labelsRev ?? 0) + 1;
      return current.seen[id];
    });
    const strips = (record?.strips ?? []).map((strip) => strip.at).filter(Number.isFinite);
    const frameAt = offList && strips.length ? strips.reduce((best, value) => (Math.abs(value - moment) < Math.abs(best - moment) ? value : best)) : undefined;
    return { moments, seen, at: moment, ...(offList ? { offList, frameAt } : {}) };
  }

  async function typeLabels(projectId) {
    const state = await readProject(projectId);
    return state.saved.flatMap((id) => (state.seen?.[id] ?? []).filter((entry) => entry.kinds?.includes("type")).map((entry) => ({ id, at: entry.at, words: entry.words })));
  }

  async function seenStatus(projectId) {
    const state = await readProject(projectId);
    const found = {};
    for (const id of state.saved) {
      const moments = await momentsOf(id);
      const have = new Set((state.seen?.[id] ?? []).map((entry) => entry.at));
      const left = moments.filter((at) => !have.has(at));
      found[id] = { moments, labeled: moments.length - left.length, open: left[0] ?? null, left };
    }
    return found;
  }

  async function setIdeas(projectId, input, by) {
    const id = refId(input?.ref);
    if (!id) throw new Error("ref is the reference the ideas come from, such as yt:dQw4w9WgXcQ");
    const record = await load(id);
    if (!record?.numbers) throw new Error(`${id} is not measured yet: read it first (library {topic:"inspire", name:"${id}"})`);
    const { take, skip } = cleanIdeas(input, record.numbers.seconds);
    return updateProject(projectId, (state) => {
      state.ideas = { id: `I${state.nextIdeas}`, ref: id, by: by ?? "you", at: new Date(now()).toISOString(), status: "waiting", take, skip };
      state.nextIdeas += 1;
      return state.ideas;
    });
  }

  async function toggleIdea(projectId, n, on) {
    return updateProject(projectId, (state) => {
      const ideas = state.ideas;
      if (!ideas || ideas.status !== "waiting") throw new Error("No ideas wait for you now.");
      const idea = [...ideas.take, ...ideas.skip].find((entry) => entry.n === n);
      if (!idea) throw new Error(`There is no idea ${n}: they go 1 to ${ideas.take.length + ideas.skip.length}.`);
      idea.on = on ?? !idea.on;
      return ideas;
    });
  }

  async function answerIdeas(projectId, decision, note = "") {
    return updateProject(projectId, (state) => {
      const ideas = state.ideas;
      if (!ideas || ideas.status !== "waiting") throw new Error("No ideas wait for you now.");
      if (decision === "allowed" && ![...ideas.take, ...ideas.skip].some((idea) => idea.on)) throw new Error("Every idea is off: turn one on (1, 2, …) or press d for not yet.");
      ideas.status = decision;
      ideas.answeredAt = new Date(now()).toISOString();
      const words = String(note ?? "").replace(/\s+/g, " ").trim().slice(0, IDEA_LIMITS.note);
      if (words) ideas.note = words;
      return ideas;
    });
  }

  async function setLooking(projectId, id, by) {
    return updateProject(projectId, (state) => { state.looking = { id, by, at: new Date(now()).toISOString() }; });
  }

  function waitFor(id, ms) {
    wanted.set(id, (wanted.get(id) ?? 0) + 1);
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, ms);
      timer.unref?.();
      waiters.set(id, [...(waiters.get(id) ?? []), () => { clearTimeout(timer); resolve(); }]);
    }).finally(() => {
      const left = (wanted.get(id) ?? 1) - 1;
      if (left > 0) wanted.set(id, left); else wanted.delete(id);
    });
  }

  async function savedStills(projectId, { wait = 0, most = 5, ids = null, bare = false } = {}) {
    const state = await readProject(projectId);
    const found = [];
    for (const id of ids ? state.saved.filter((saved) => ids.includes(saved)) : state.saved.slice(0, most)) {
      let record = await load(id);
      if (!record) continue;
      if (wait > 0 && deps.stills && !record.stills?.length && record.state !== "failed") {
        if (needsStills(record)) forced.add(id);
        enqueue(id, { first: true });
        await waitFor(id, wait);
        record = await load(id);
      }
      const keys = Object.keys(state.keys ?? {}).filter((key) => state.keys[key] === id);
      if (record?.stills?.length || (bare && record)) found.push({
        id, keys, title: record.title, channel: record.channel ?? null, seconds: record.seconds ?? record.numbers?.seconds ?? null, folder: stillsOf(id), stills: record.stills ?? [],
        ...(record.heard ? { heard: record.heard } : {}), ...(Array.isArray(record.seen) ? { seen: record.seen } : {}),
      });
    }
    return found;
  }

  async function stripsFor(id) {
    const record = await load(id);
    return record?.strips?.length ? { folder: stripsOf(id), strips: record.strips, stillsFolder: stillsOf(id), stills: record.stills ?? [] } : null;
  }

  function measureHeardLater(record) {
    if (heardTried.has(record.id) || !heavy.heard || !(heavy.download || record.local)) return;
    heardTried.add(record.id);
    queueHeard(record.id);
  }

  async function savedFingerprints(projectId, { heardLater = false, labeled = false } = {}) {
    const state = await readProject(projectId);
    const found = [];
    for (const id of state.saved) {
      const record = await load(id);
      if (!record?.fingerprint) {
        if (labeled && state.seen?.[id]?.length) found.push({ id, title: record?.title, fingerprint: null, prints: [], seen: state.seen[id], moments: (await momentsOf(id)).length });
        continue;
      }
      if (heardLater && (!record.heard || record.heard.voiceLater)) measureHeardLater(record);
      let prints = [];
      try { prints = JSON.parse(await readFile(fileOf(id, "prints.json"), "utf8")); } catch { /* none kept */ }
      found.push({
        id, title: record.title, measuredAt: record.measuredAt, fingerprint: await measurer.withStillContrast(record, id),
        prints, seen: state.seen?.[id] ?? [], ...(labeled ? { moments: (await momentsOf(id)).length } : {}),
        ...(record.heard ? { heard: record.heard } : heardPending.has(id) ? { heardPending: true } : {}),
      });
    }
    return found;
  }

  async function savedLoudness(projectId) {
    const state = await readProject(projectId);
    const found = [];
    for (const id of state.saved) {
      const record = await load(id);
      const lufs = record?.heard?.lufs;
      if (Number.isFinite(lufs)) found.push({ id, lufs });
      else if (record?.state === "measured" && !isSound(record)) found.push({ id, lufs: null });
    }
    return found;
  }

  async function savedPace(projectId) {
    const state = await readProject(projectId);
    const found = [];
    for (const id of state.saved) {
      const numbers = numbersWithMedian((await load(id))?.numbers);
      if (numbers?.median > 0) found.push({ id, median: numbers.median, cutsPerSecond: Number.isFinite(numbers.cutsPerSecond) ? numbers.cutsPerSecond : null });
    }
    return found;
  }

  async function savedRhythms(projectId) {
    const state = await readProject(projectId);
    const found = [];
    for (const id of state.saved) {
      const numbers = (await load(id))?.numbers;
      if (!numbers?.cuts?.length) continue;
      found.push({ id, seconds: numbers.seconds, cuts: lentCuts(numbers).map((index) => numbers.cuts[index]), fps: numbers.fps ?? 24, allCuts: numbers.cuts, ...(Number.isFinite(numbers.flashes) ? { flashes: numbers.flashes } : {}) });
    }
    return found;
  }

  async function thumbFile(id) {
    const record = await load(id);
    return record?.thumb ? fileOf(id, "jpg") : null;
  }

  async function cachedIds() {
    try { return (await readdir(directory)).filter((name) => name.endsWith(".json")).map((name) => (name.startsWith("file.") ? `file:${name.slice(5, -5)}` : `yt:${name.slice(0, -5)}`)); }
    catch { return []; }
  }

  return {
    start, search, origin, searchView, soundTasteEntry, add, addFile, forget, importSound, soundFile, reference, remeasure,
    cancel, setSaved, setSeen, typeLabels, seenStatus, setTake, savedTakes, savedCount, labelsRevision, savedIds, savedKeys,
    setLooking, setIdeas, toggleIdea, answerIdeas, projectView, thumbFile, clipFile, stripsFor, savedStills, savedFingerprints,
    savedRhythms, savedLoudness, savedPace, cachedIds, summary: (id) => summary(refs.get(id)),
  };
}

/** One reference in full: its numbers, where the longest shot is and its cut times. */
export function referenceText(ref, { full = false } = {}) {
  const head = `${ref.id} ${quoted(ref.title)} · ${ref.channel || "?"} · ${clock(ref.duration)}${shapeWords(ref)}${sourceWords(ref)}${ref.local ? "" : ` · ${ref.url}`}`;
  if (ref.kind === "sound") {
    if (!ref.sound) return `${head}\nsound effect: ${numbersLine(ref)}`;
    const s = ref.sound;
    return [head, `sound effect: ${soundLine(s)} · sounds from ${s.start} s to ${s.end} s of the upload`,
      `shape (${s.peaks.length} bars, loudest 9): ${s.peaks.map((value) => Math.round(value * 9)).join("")}`,
      `import: project {action:"import", source:"${ref.id}"} (the ${s.length} s preview, credit kept). Line its peak (${s.peakAt} s in) up with the moment it marks.`].join("\n");
  }
  const numbers = ref.numbers;
  if (!numbers) return [head, numbersLine(ref), ...replayLines(ref)].join("\n");
  const span = numbers.seconds < ref.duration - 0.5 ? `the first ${Math.round(numbers.seconds)} s of ${clock(ref.duration)}` : `all ${Math.round(numbers.seconds)} s`;
  const longest = numbers.longest ? `longest ${numbers.longest.seconds} s ${numbers.longest.where ? `(${numbers.longest.where})` : `from ${clock(numbers.longest.start)}`}` : "";
  const beat = numbers.onBeat ? `cuts on the beat ${numbers.onBeatCount} of ${numbers.cuts.length}${ref.bpm ? ` (${Math.round(ref.bpm)} bpm)` : ""}` : "no steady beat in its sound";
  const lent = lentCuts(numbers);
  const shown = full ? lent : lent.slice(0, 40);
  const closer = numbers.cuts.length - lent.length;
  const cuts = numbers.cuts.length
    ? `cuts (s): ${shown.map((index) => `${numbers.cuts[index]}${numbers.onBeat?.[index] ? "*" : ""}`).join(" ")}${shown.length < lent.length ? ` … (${lent.length} in all; full:true lists them)` : ""}${numbers.onBeat ? " (* on the beat)" : ""}${closer ? ` (${closer} under ${LEND_MIN_FRAMES} frames apart not listed or borrowed)` : ""}`
    : "cuts: none (one shot)";
  const fit = [beatFitLine(numbers.beatFit), numbers.flashes ? `flashes ${numbers.flashes}` : ""].filter(Boolean).join(" · ");
  const filled = numbersWithMedian(numbers, ref.bpm);
  const median = filled.median != null ? `median shot ${round(filled.median, 1)} s${medianBeatWords(filled, ref.bpm)}` : "";
  const skeleton = skeletonLine(referenceSkeleton(ref));
  return [head, `measured ${span}: ${[`${numbers.shots} shots`, `${numbers.cutsPerSecond} cuts/s`, median, longest, beat].filter(Boolean).join(" · ")}`, ...(fit ? [fit] : []), cuts,
    skeleton ?? lendLine(numbers),
    ...replayLines(ref),
    ...fingerprintLines(ref),
    ...heardLinesText(ref).split("\n").filter(Boolean),
    `borrow: edit {ops:[{op:"borrow_rhythm", ref:"${ref.id}"}]} (its skeleton's sections, each section's shot lengths in a new order seeded by the project, scaled to the scene, on the song's beats and seams; then board {snap:"rhythm"})`].join("\n");
}
