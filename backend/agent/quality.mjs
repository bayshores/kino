// Runs the quality checker (engine/quality/) on a kino document for the agent service, and turns
// its findings into the agent's words: layer names or codes, and fixes as edit operations.
//
// A finding here: { severity: "error" | "warn" | "info", rule, ref, at?, until?, message,
//   measured?, required?, bbox?, fix? (an op, a list of ops, or an instruction), auto?, waived? }
// `info` findings last 2 samples or less; they are counted, not listed. A waived finding keeps
// its severity but does not count (document.checkWaivers, set with the waive_check operation).
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { mainScene } from "../../engine/board.js";
import { cardNames, deckUse, madeNamesIn } from "../../engine/deck.js";
import { deckInPlay } from "../../engine/quality/rules/style.js";
import { referenceSignature } from "../../engine/quality/layoutSignature.js";
import { expandComponents } from "../../engine/linkedComponents.js";
import { RULES, runQuality } from "../../engine/quality/index.js";
import { madeTime, referenceMade } from "../../engine/quality/madeShare.js";
import { kinoTimeline } from "../../engine/quality/kinoTimeline.js";
import { markScriptMotion, scriptMotionTimes } from "../../engine/quality/scriptMotion.js";
import { askLine } from "../../engine/quality/rules/ask.js";
import { cropCounts, heldStill } from "../../engine/quality/rules/footage.js";
import { wordSubtitles } from "../../engine/footage/burned.js";
import { techniqueCounts, techniquesUsed } from "../../engine/quality/techniques.js";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { burnedSubtitlesCurrent, burnedTextCurrent } from "../footage/burned-text.mjs";
import { footageShots } from "../../engine/quality/variety.js";
import { SCREEN_NAME } from "../../engine/movePicks.js";
import { BACKGROUND_OWNER_ID } from "../../engine/sceneBackground.js";
import { refName, sec } from "./describe.mjs";
import { DRAWN_HOLD_SECONDS, isDrawnHoldWaiver, rangeRowOf, rangeRowsOf } from "./checks.mjs";
import { createFrameReuse } from "./frame-reuse.mjs";
import { sceneKey } from "./look.mjs";
import { inBackground, waitForQuiet } from "../render-activity.mjs";
import { loudestPlayed } from "../../engine/songPlay.js";
import { isMusicLayer } from "../../engine/quality/rules/sound.js";
import { fixOps, refOfItem, timingCopies } from "./quality-fixes.mjs";

export { timingCopies };

const CACHE_SIZE = 64;
// The models kept are also bounded by the bytes of their samples: a ten-minute scene with a
// caption page every 3 s has 402 items sampled 9,001 times, about 116 MB.
const CACHE_BYTES = 512 * 1024 * 1024;
// The checks one scene keeps: the quick check (an edit's receipt) and the full check of its two
// newest versions. Each edit is a new version, and an older version's model is read again only
// after an undo. Measured on a 40 s scene of 900 layers: about 20 MB of samples and 15 MB of
// objects a model, and the kept models grew by 2 an edit until the 512 MB above (about 900 MB).
export const SCENE_CHECKS = 4;
// The longest a check waits, in all, on old videos' first frame facts (one FFmpeg run each).
const FACTS_WAIT_MS = 8000;
const TEXT_WAIT_MS = 90_000;

// Bytes of a model's samples (typed arrays; a plain array counts 8 bytes a slot).
function modelBytes(model) {
  let bytes = 0;
  for (const item of model.items) for (const values of Object.values(item.samples)) bytes += values ? values.byteLength ?? values.length * 8 : 0;
  return bytes;
}

// Every string in a value, and each part of a component path ("instance/layer"): the IDs a
// drawn scene mentions, among others.
function stringsIn(value) {
  const found = new Set();
  const stack = [value];
  while (stack.length) {
    const next = stack.pop();
    if (typeof next === "string") {
      found.add(next);
      if (next.includes("/")) for (const part of next.split("/")) found.add(part);
    } else if (next && typeof next === "object") for (const child of Array.isArray(next) ? next : Object.values(next)) stack.push(child);
  }
  return found;
}

// Findings depend on the drawn scene, the project's quality fields, the short codes used in
// messages (sceneBase), whether pixels were checked, and the output frame rate (keyOf). Only
// the codes of IDs the drawn scene mentions count, so a layer added to another scene keeps
// this scene's check.
// The brand's fonts: every font of the document's brand kits (set_brand), then the families the
// brief names (briefFonts). off_brand_font holds the texts to them.
export function brandFontsOf(document, briefFonts = []) {
  const families = [...(document.brands ?? []).flatMap((brand) => (brand.fonts ?? []).map((font) => font?.family)), ...briefFonts].filter(Boolean);
  return [...new Map(families.map((family) => [String(family).toLowerCase(), family])).values()];
}

// The marker cues (set_cues): pacing_jump lets the pace change at them.
const markerCues = (document) => (document.cues ?? []).filter((cue) => cue.kind === "marker");
// The cues effect_fit reads an effect's reason from: markers (song seams, footage moments), weighted accents and onsets (fills),
// and beat numbers (only for a move that names one as its cue).
const triggerCues = (document) => (document.cues ?? []).filter((cue) => cue.kind === "marker" || cue.kind === "accent" || cue.kind === "onset" || cue.kind === "beat");
// The storyboard's shots on the scene they plan (the main scene): plain_beats judges each shot,
// and offers a plain one the moves that fit what it holds (media, text, subject, sound, why).
const boardShots = (document, scene) => (document.board?.shots?.length && mainScene(document)?.id === scene.id
  ? document.board.shots.map((shot) => ({ cue: shot.cue, dur: shot.dur, move: shot.move?.kind ? { kind: shot.move.kind, name: shot.move.name } : null,
    media: shot.media, text: shot.text, subject: shot.subject, sound: shot.sound, why: shot.why })) : null);
function sceneBase(document, scene, { fonts, codes, styleSpec = null, deck = null, briefFonts = [], length = null, asks = null }) {
  const expanded = expandComponents(document, scene.id, { fonts });
  // The brief's style spec and the deck change what the style rules say, so they are part of the key too.
  const fields = { videoType: document.videoType ?? null, rhythm: document.rhythm ?? null, assertions: scene.assertions ?? null, rests: scene.rests ?? null, sources: document.sources ?? null, style: styleSpec, deck: deck ? cardNames(deck) : null, brandFonts: brandFontsOf(document, briefFonts), length, asks, markers: markerCues(document), accents: (document.cues ?? []).filter((cue) => cue.kind === "accent"), beatCues: (document.cues ?? []).filter((cue) => cue.kind === "beat" || cue.kind === "onset").map((cue) => cue.time), clipLinks: document.clipLinks ?? null, board: boardShots(document, scene) };
  const named = stringsIn(expanded);
  const used = Object.entries(codes?.byId ?? {}).filter(([id]) => named.has(id));
  return `${sceneKey(expanded, fonts)}\n${JSON.stringify(fields)}\n${JSON.stringify(used)}`;
}
// The scene that is the video: the longest shown scene (not a component, not a variant copy).
export function videoScene(document) {
  const shown = document.scenes.filter((scene) => !scene.isComponent && !(scene.variant && scene.variant.of !== scene.id));
  return shown.reduce((longest, scene) => (!longest || scene.duration > longest.duration ? scene : longest), null);
}
const keyOf = (base, { pixels, outputFps }) => createHash("sha256").update(`${base}\n${pixels}\n${outputFps}`).digest("hex").slice(0, 40);

// Findings about footage cut by the frame: on a layer an animation moves, frame_shot is not applied.
const FACE_CUT_RULES = new Set(["crop_no_subject", "head_cut_off", "narrow_window"]);

// The IDs a waiver can name for a finding: its layer (or component copy), and its scene.
function waiverTargets(finding, model) {
  const item = finding.itemId ? model.itemOf(finding.itemId) : null;
  const targets = new Set([model.sceneId]);
  if (finding.layerId) targets.add(finding.layerId);
  if (item?.source?.layerId && item.source.layerId !== BACKGROUND_OWNER_ID) targets.add(item.source.layerId);
  if (item?.source?.instanceId) targets.add(item.source.instanceId);
  if (item) targets.add(item.id);
  return targets;
}

// The waivers that match a finding, and whether they waive it. A finding that names several layers
// (soft_upscale's layers drawing one file) is waived when each of them is, so a waiver kept from
// before the grouping covers only its own layer; each matching waiver still counts as in use.
// jump_cut names a pair (the two pieces of one clip): a waiver on either piece waives that pair.
const EITHER_LAYER_WAIVERS = new Set(["jump_cut"]);
export function waiversFor(finding, model, waivers) {
  if (!(finding.itemIds?.length > 1)) {
    const waiver = waiverFor(finding, model, waivers);
    return { waiver, used: waiver ? [waiver] : [] };
  }
  const each = finding.itemIds.map((itemId) => waiverFor({ ...finding, itemId }, model, waivers));
  const covered = EITHER_LAYER_WAIVERS.has(finding.rule) ? each.some(Boolean) : each.every(Boolean);
  return { waiver: covered ? each.find(Boolean) : undefined, used: [...new Set(each.filter(Boolean))] };
}

function waiverFor(finding, model, waivers) {
  const targets = waiverTargets(finding, model);
  // A reference_range waiver keeps only the rows its reason names (checks.mjs rangeRowsOf).
  const row = finding.rule === "reference_range" ? rangeRowOf(finding) : null;
  // A drawn-hold waiver keeps only a hold shorter than DRAWN_HOLD_SECONDS; on frozen_footage only
  // a stop on the file's own still pose (finding.native), not a clip the edit froze.
  const held = finding.until != null && finding.at != null ? finding.until - finding.at : Infinity;
  const drawnKept = (waiver) => held < DRAWN_HOLD_SECONDS && (waiver.code !== "frozen_footage" || Boolean(finding.native));
  return waivers.find((waiver) => waiver.code === finding.rule && (waiver.target === "*" || targets.has(waiver.target))
    && (!row || rangeRowsOf(waiver.reason).includes(row)) && (!isDrawnHoldWaiver(waiver) || drawnKept(waiver)));
}

const RULE_BY_CODE = new Map(RULES.map((entry) => [entry.code, entry]));
/**
 * The waivers of a rule that ran and silenced no finding: the rule no longer fires there, so the
 * waiver is stale. Only rules of the registry are judged (not the gates such as review or
 * critique, nor the render checks); a rule that renders frames only when `pixelsRan`.
 */
export function staleWaivers(waivers, silencing, { pixelsRan }) {
  return waivers.filter((waiver) => {
    const rule = RULE_BY_CODE.get(waiver?.code);
    return rule && !rule.askOnly && (pixelsRan || !rule.pixels) && !silencing.has(waiver);
  });
}

// The scene's audio and video layers whose sound may be heard, each with its word transcript or
// why there is none. `transcriptOf(layer, {make})` reads the saved transcript, and with make
// (a full check) transcribes the file first; it throws when it cannot (no speech model).
// `loudnessOf(layer, {make})` gives the file's waveform peaks (null when unknown), so speech_cut
// can hear whether a cut is inside the voice.
// `songOf(layer)` gives a song file's saved shape ({sections}, null when not measured); a song's
// entry carries its loudest change that plays, in scene seconds, as `change` (reference_range):
// the played section with the most weight (not the intro or outro, nor one the scene starts in).
/** {layerId: bands} for the scene's music layers whose band hits are known (make: measure them), or null. */
async function songBands(scene, speech, bandsOf, make) {
  if (!bandsOf) return null;
  const heard = new Map(speech.map((entry) => [entry.layer?.id, entry]));
  const found = {};
  for (const layer of scene.layers) {
    if (!isMusicLayer(layer, scene, heard.get(layer.id))) continue;
    const bands = await bandsOf(layer, { make }).catch(() => null);
    if (bands?.hits) found[layer.id] = bands;
  }
  return Object.keys(found).length ? found : null;
}

async function heardSpeech(scene, transcriptOf, make, loudnessOf = null, levelsOf = null, songOf = null) {
  const layers = scene.layers.filter((layer) => (layer.type === "audio" || layer.type === "video") && layer.src && layer.enabled !== false
    && (Number(layer.volume ?? 1) > 0 || (layer.animations ?? []).some((animation) => animation?.to && "volume" in animation.to)));
  const list = [];
  for (const layer of layers) {
    if (!transcriptOf) continue;
    let entry;
    try {
      const transcript = await transcriptOf(layer, { make });
      // A song's lyrics are not checked; its loudness is (music_hard_stop).
      entry = transcript?.music ? { layer, transcript: null, music: true } : transcript?.words ? { layer, transcript } : { layer, transcript: null, missing: make ? "no transcript" : "not transcribed yet (check with pixels transcribes it)" };
    } catch (error) {
      entry = { layer, transcript: null, missing: `no transcript: ${String(error.message).split("\n")[0].slice(0, 160)}` };
    }
    const loudness = loudnessOf ? await loudnessOf(layer, { make }).catch(() => null) : null;
    // The file's loudness in LUFS (backend/loudness-curve.mjs) for the measured sound rules.
    const levels = levelsOf ? await levelsOf(layer, { make }).catch(() => null) : null;
    const shape = entry.music && songOf ? await songOf(layer).catch(() => null) : null;
    // Through every layer that plays the song's file (engine/songPlay.js), so a song cut into pieces has the change it plays.
    const change = shape ? loudestPlayed(scene, layer.src, shape.sections) : null;
    list.push({ ...entry, ...(loudness?.available ? { loudness } : {}), ...(levels ? { levels } : {}), ...(change ? { change } : {}) });
  }
  return list;
}

/**
 * The people found in each clip the scene shows: {people: {src: found}, stamp, why}. A full check
 * (make) finds them in a clip with no saved answer; a quick one uses saved answers only. `why`
 * says when the people checks could not run (not a Mac, macOS before 12, no helper).
 */
async function peopleIn(scene, peopleOf, make) {
  if (!peopleOf) return { people: null, stamp: "", why: null };
  const people = {};
  let why = null;
  for (const layer of scene.layers) {
    if (layer.type !== "video" || !layer.src || layer.enabled === false || layer.src in people) continue;
    try {
      const found = await peopleOf(layer, { make });
      if (found?.unavailable) why ??= `head_cut_off and finding people for overlay_covers_subject did not run: ${found.unavailable}.`;
      people[layer.src] = found?.samples ? found : null;
    } catch (error) {
      people[layer.src] = null;
      why ??= `finding people did not run: ${String(error.message).split("\n")[0].slice(0, 160)}`;
    }
  }
  const stamp = Object.entries(people).map(([src, found]) => `${src}:${found ? found.samples.length : "none"}`).join(",");
  return { people, stamp, why };
}

// `promise`, or an AbortError as soon as `signal` (optional) is aborted.
function untilAborted(promise, signal) {
  if (!signal) return promise;
  if (signal.aborted) return Promise.reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
  return new Promise((resolve, reject) => {
    const stop = () => reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
    signal.addEventListener("abort", stop, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", stop));
  });
}

/**
 * The quality checker for one agent service. `renderFrames(scene, times, {width})` renders an
 * expanded scene (backend/export.mjs renderSceneFrames); without it the pixel rules are skipped.
 * `references(projectId)` gives the project's saved Inspire references with fingerprints, and
 * `measureRender(pairTimes, {render, seconds})` measures rendered frames the same way
 * (backend/measure/measure.mjs measureRendered): both for the reference_drift check. `rhythms(projectId)`
 * gives the saved references' lent cuts (inspire savedRhythms) for reference_closeness. `house(projectId, name)`
 * gives the other projects' house memory, the project's copies left out (backend/house-memory.mjs) for seen_before. `quietMs`: how
 * long its renders wait after the last call or render (render-activity.mjs QUIET_MS; tests shorten it).
 */

export function createQualityChecker({ mediaRoot, renderFrames, videoFacts = null, factsWaitMs = FACTS_WAIT_MS, textWaitMs = TEXT_WAIT_MS, references = null, rhythms = null, measureRender = null, house = null, cacheBytes = CACHE_BYTES, reuseFrames = true, quietMs, scriptChanges = null, listMedia = null } = {}) {
  const cache = new Map();
  // Frames rendered for earlier checks, reused where a changed scene looks the same (frame-reuse.mjs).
  const frameReuse = reuseFrames ? createFrameReuse() : null;
  // The frame rate of each scene's latest full check (check at any fps), so status and edit
  // receipts can count it while the scene is unchanged. Keyed by the scene's base; newest kept.
  const fullCheckFps = new Map();
  const baseKey = (base) => keyOf(base, { pixels: "latest full check", outputFps: "" });
  // reference_drift renders and measures the scene every half second (240 frames for a minute:
  // 30 to 70 s with footage), so a full check starts it in the background and answers without it,
  // with a note; the next check of the unchanged scene has it. Keyed like the check. One runs at a
  // time, only for a scene's latest version (an older one is dropped and runs again if checked
  // again), and each batch of its renders waits until no agent call, check, look or export has run
  // for a second (render-activity.mjs waitForQuiet): one FFmpeg job at a time.
  const drifts = new Map();
  // The full checks answered while their drift job runs {key: entry}; the few newest (16 is a guess:
  // one per scene being edited), dropped when the job is done.
  const waiting = new Map();
  const latestDrift = new Map();
  let driftQueue = Promise.resolve();
  function driftFor(key, scope, measure) {
    const hit = drifts.get(key);
    if (hit) { drifts.delete(key); drifts.set(key, hit); return hit; }
    const job = { done: false, value: null };
    latestDrift.set(scope, key);
    if (latestDrift.size > 256) latestDrift.delete(latestDrift.keys().next().value);
    job.promise = driftQueue = driftQueue.then(async () => {
      if (latestDrift.get(scope) !== key) { drifts.delete(key); return; }
      try { job.value = await inBackground(measure); } catch { job.value = null; }
    }).finally(() => { job.done = true; });
    drifts.set(key, job);
    if (drifts.size > 64) drifts.delete(drifts.keys().next().value);
    return job;
  }
  // Each picture and clip file's own size, from its library record (soft_upscale, crop_no_subject):
  // {src: {width, height, busy?, edges?, flat?} | null} (the last three: frozen_screen, screen_unreadable). Also each media file's name as the library lists it
  // {src: "target.mp4"}: spine_drift matches a beat's uses by it.
  const sizes = new Map();
  // Frame facts measured here for a record saved without them: asked once per file.
  const factsOf = new Map();
  async function mediaSizes(document, { waitText = true } = {}) {
    const found = {};
    const names = {};
    const burned = {};
    const shotsOf = {};
    const holdsOf = {};
    // What the import found wrong with each clip file's picture (engine/clipDamage.js): damaged_clip.
    const damageOf = {};
    // Text burned into each clip, read on its frames (backend/footage/burned-text.mjs): burned_text.
    const textOf = {};
    const pending = [];
    // Which video files the document plays are found clips and which are the person's (ask_unmet).
    const foundClips = new Set(), ownClips = new Set();
    // Videos measured before kino read a frame's facts (backend/media-probe.mjs videoFrameFacts):
    // all are asked at once (videoFacts runs them one at a time) and waited on factsWaitMs in all.
    // One not measured by then is judged without facts and asked again next check.
    const asked = new Map();
    const records = new Map();
    for (const scene of document.scenes) for (const layer of scene.layers) {
      if (!["image", "video", "audio"].includes(layer.type) || !layer.src || sizes.has(layer.src) || records.has(layer.src)) continue;
      const id = mediaIdFromSource(layer.src);
      let record = null;
      try { record = id && mediaRoot ? JSON.parse(await readFile(path.join(mediaRoot, `${id}.json`), "utf8")) : null; } catch { record = null; }
      records.set(layer.src, record);
      // A screen recording kino made is read for its words only (word_load counts its UI text; the burned-in rules skip its lettering).
      if (record && layer.type === "video" && videoFacts && record.hasVideo !== false && (!Object.hasOwn(record, "busy") || !burnedTextCurrent(record)) && (!record.recording || Object.hasOwn(record, "busy")) && !factsOf.has(layer.src)) {
        const facts = {};
        const textOnly = Object.hasOwn(record, "busy");
        // wordsOnly: only the words are missing (a version 3 read, or a recording): nothing waits for that read, word_load says its count is partial.
        const entry = { facts, done: false, textOnly, wordsOnly: textOnly && (Boolean(record.recording) || burnedSubtitlesCurrent(record)), stale: Boolean(record.burnedText) && !burnedSubtitlesCurrent(record) };
        entry.job = Promise.resolve().then(() => videoFacts(id, record)).then((value) => Object.assign(facts, value), () => {}).finally(() => { entry.done = true; });
        asked.set(layer.src, entry);
      }
    }
    if (asked.size) {
      let timer;
      // A quick check (status, an edit's receipt) waits only for frame facts, never for a text read:
      // 20 screen recordings read again after a reader update held status 86 s (measured 2026-11-22).
      const waited = [...asked.values()].filter((entry) => (waitText && !entry.wordsOnly) || !entry.textOnly).map((entry) => entry.job);
      if (waited.length) await Promise.race([Promise.all(waited), new Promise((done) => { timer = setTimeout(done, factsWaitMs); })]);
      clearTimeout(timer);
      // A record whose burned-in text was read by an older reader is read again once (videoFacts); its old subtitle ranges are not used
      // while that read runs, so a full check waits for it, up to textWaitMs (a file is read once, the next check finds it saved).
      const stale = [...asked.values()].filter((entry) => entry.stale).map((entry) => entry.job);
      if (stale.length && waitText) {
        await Promise.race([Promise.all(stale), new Promise((done) => { timer = setTimeout(done, textWaitMs); })]);
        clearTimeout(timer);
      }
    }
    for (const scene of document.scenes) for (const layer of scene.layers) {
      if (!["image", "video", "audio"].includes(layer.type) || !layer.src || layer.src in names) continue;
      let entry = sizes.get(layer.src);
      if (!entry) {
        let record = records.get(layer.src) ?? null;
        const measured = asked.get(layer.src)?.facts ?? factsOf.get(layer.src);
        if (measured && Object.hasOwn(measured, "busy")) factsOf.set(layer.src, measured);
        if (measured) record = { ...record, ...measured };
        const size = record?.width > 0 && record?.height > 0 ? { width: record.width, height: record.height,
          ...(Array.isArray(record.busy) ? { busy: record.busy, edges: record.edges, flat: record.flat } : {}),
          // screen_unreadable: kino recorded it (its frame in points), or its name says screen.
          ...(layer.type === "video" && record.recording ? { screen: true, ...(record.recording.frame?.[0] > 0 ? { points: record.recording.frame[0] } : {}) } : {}),
          ...(layer.type === "video" && SCREEN_NAME.test(String(record.name ?? "")) ? { named: true } : {}) } : null;
        // `found`: kino's footage finder imported it (its record says where from); the rest are the person's.
        // `marks`: logos burned into the file, found by the finder's scan (burned_in_mark).
        const marks = Array.isArray(record?.footage?.marks) ? record.footage.marks.filter((mark) => Array.isArray(mark?.box) && mark.box.length === 4) : [];
        // `shots`: the file's measured shots [{start, end}]: a source look inside the same shot counts (seenMark).
        const shots = Array.isArray(record?.shots) ? record.shots.filter((shot) => Number.isFinite(shot?.start) && Number.isFinite(shot?.end)) : [];
        // `holds`: how the file holds its pictures (shot-detection.mjs holdPattern): drawn on 3s, held poses.
        const holds = record?.holds && Number.isFinite(record.holds.frames) ? record.holds : null;
        // A quick check judges a file whose burned-in text is being read again without the old read.
        const rereading = !waitText && asked.get(layer.src)?.stale && !asked.get(layer.src).done;
        entry = { size, name: typeof record?.name === "string" ? record.name : null, found: Boolean(record?.footage), marks, shots, holds, damage: record?.damage?.errors > 0 ? record.damage : null, burnedText: record?.burnedText?.read && !rereading ? record.burnedText : null };
        // Unmeasured (failed or still running): not kept, so the next check reads the saved facts.
        // A video whose held frames are not measured yet (a look finds them) is read again next check.
        if (!measured || Object.hasOwn(measured, "busy")) { if (layer.type !== "video" || holds) sizes.set(layer.src, entry); }
        // A record with its frame facts and only the burned-in text unread is pending apart (its own key).
        else pending.push(Object.hasOwn(records.get(layer.src) ?? {}, "busy") ? `${layer.src}#text` : layer.src);
        if (sizes.size > 4096) sizes.delete(sizes.keys().next().value);
        if (factsOf.size > 4096) factsOf.delete(factsOf.keys().next().value);
      }
      const { size, name } = entry;
      if (layer.type !== "audio") found[layer.src] = size;
      names[layer.src] = name;
      if (layer.type === "video" && entry.marks?.length) burned[layer.src] = entry.marks;
      if (layer.type === "video" && entry.shots?.length) shotsOf[layer.src] = entry.shots;
      if (layer.type === "video" && entry.holds) holdsOf[layer.src] = entry.holds;
      if (layer.type === "video" && entry.damage) damageOf[layer.src] = entry.damage;
      // A read with words goes in even when it found nothing: word_load tells a clip read clean from one not read yet.
      // A recording kino made gives only its words (its lettering is its content, never a mark or a subtitle).
      if (layer.type === "video" && (entry.burnedText?.marks?.length || entry.burnedText?.subtitles?.length || Array.isArray(entry.burnedText?.words)))
        textOf[layer.src] = entry.size?.screen ? { step: entry.burnedText.step, read: entry.burnedText.read, marks: [], subtitles: [], words: entry.burnedText.words } : entry.burnedText;
      if (layer.type === "video") (entry.found ? foundClips : ownClips).add(layer.src);
    }
    // The project's imported videos no scene plays, by import name (clip_reuse: a dominant file while
    // these sit unused). Read from the library list, which the service already keeps.
    // The library is read only when one file plays over half of a scene (by its layers' play ranges,
    // a loose gate), so an ordinary check reads no list of every file.
    const idle = [];
    const dominant = document.scenes.some((scene) => {
      const seconds = new Map();
      for (const shot of footageShots(scene)) if (!shot.still) seconds.set(shot.src, (seconds.get(shot.src) ?? 0) + shot.end - shot.at);
      return scene.duration > 0 && Math.max(0, ...seconds.values()) / scene.duration > 0.5;
    });
    if (listMedia && dominant) {
      const played = new Set(document.scenes.flatMap((scene) => scene.layers.filter((layer) => layer.type === "video").map((layer) => layer.src)));
      for (const item of (await listMedia().catch(() => [])) ?? []) {
        if (!String(item?.mime ?? "").startsWith("video/") || typeof item.name !== "string" || !mediaAllowedIn(item, document.id) || item.recording || item.hasVideo === false) continue;
        if (!played.has(item.src ?? `/api/media/${item.id}`) && idle.length < 8) idle.push(item.name);
      }
    }
    // In each scene's key, so a check made before the facts came is not kept after.
    return { idle, sizes: found, names, burned, burnedText: textOf, shots: shotsOf, holds: holdsOf, damage: damageOf, pending: pending.join(","), foundTitles: [...foundClips].map((src) => names[src]).filter(Boolean), ownFootage: ownClips.size > 0 };
  }

  // A kept check, made the most recently used.
  function kept(key) {
    const hit = cache.get(key);
    if (hit) { cache.delete(key); cache.set(key, hit); }
    return hit;
  }

  // The checks running now, by key: {job, listen, stop}. The same scene asked again while its check
  // runs (the dashboard's own check after a revision and the agent's, seconds apart: both drew every
  // frame at once, measured 2026-11-23) waits for that one, unless it listens and the running one
  // does not (listen:false, the dashboard's): a check that does not listen notes clips it did not
  // hear that a listening one finds silent, so a listening check stops it and runs, and the stopped
  // one waits for it. The frames drawn before the stop are kept (renderFrameCache, check-pictures).
  // Only while a check runs; finished checks are in `cache`. A waiter whose running check fails
  // runs its own.
  const running = new Map();
  async function sceneFindings(document, scene, options) {
    const key = keyOf(options.base, { pixels: options.pixels, outputFps: options.outputFps });
    const listen = options.listen !== false;
    const other = running.get(key);
    if (other && (other.listen || !listen)) {
      try { return await untilAborted(other.job, options.signal); } catch (error) { if (options.signal?.aborted) throw error; }
    } else other?.stop();
    const stop = new AbortController();
    const entry = { listen, stopped: false, stop: () => { entry.stopped = true; stop.abort(); } };
    entry.job = judgeScene(document, scene, { ...options, signal: options.signal ? AbortSignal.any([options.signal, stop.signal]) : stop.signal });
    running.set(key, entry);
    try { return await entry.job; } catch (error) {
      // Stopped for a listening check of the same scene: its answer.
      if (entry.stopped && !options.signal?.aborted) return sceneFindings(document, scene, options);
      throw error;
    } finally { if (running.get(key) === entry) running.delete(key); }
  }

  async function judgeScene(document, scene, { fonts, codes, pixels, outputFps, signal, refs = [], seenRefs = refs, closeRefs = [], houseMoments = [], styleSpec = null, deck = null, briefFonts = [], length = null, asks = null, speech = [], musicBands = null, sceneLines = [], savedLines = [], people = null, soundSearch = false, media = { sizes: {}, names: {} }, isVideo = false, heroMoments = null, origin = null, playsOn = null, sourceLooks = null, base = sceneBase(document, scene, { fonts, codes, styleSpec, deck, briefFonts, length, asks }) }) {
    const key = keyOf(base, { pixels, outputFps });
    if (pixels && renderFrames) {
      const at = baseKey(base);
      fullCheckFps.delete(at);
      fullCheckFps.set(at, outputFps);
      if (fullCheckFps.size > 1024) fullCheckFps.delete(fullCheckFps.keys().next().value);
    }
    const hit = kept(key);
    if (hit) return hit;
    // A full check that left reference_drift to its background job: while that job still runs, the
    // same scene answers the same (the drift note stays); once it is done, the scene is judged again
    // with its drift. Measured on a 15 s edit with two references: every check took 31 s and found
    // the same, because this answer was not kept, so each check drew and read every frame again.
    const waited = waiting.get(key);
    if (waited) {
      const job = drifts.get(key);
      if (job && !job.done) return waited;
      waiting.delete(key);
    }
    const started = performance.now();
    const model = kinoTimeline(document, scene.id, { fonts });
    // A script layer draws from code: where nothing else moves, its drawn pictures say whether it
    // does (engine/quality/scriptMotion.js). Drawing that did not finish leaves it still, and this
    // answer is not kept, so the next check draws again.
    let unfinished = false;
    if (scriptChanges) {
      const wanted = scriptMotionTimes(model);
      if (wanted.times.length) {
        const changes = await scriptChanges(scene, wanted.layerIds, wanted.times, { signal }).catch(() => null);
        if (changes) markScriptMotion(model, changes); else unfinished = true;
      }
    }
    let expanded = null;
    let driftPending = false;
    // Renders the scene's frames for the pixel rules (`signal`: the check's; none for background work).
    // `solo` draws only those layers (with their groups and children) over a plain `background`:
    // the contrast rule reads which pixels a layer in front of a text covers from two such frames.
    // `noGrain` leaves the solo layers' grain effects off (soft_upscale's block step: a grain hides the blocks).
    const renderWith = (renderSignal) => async (times, { width, hide = [], solo = null, background = null, noGrain = false }) => {
      expanded ??= expandComponents(document, scene.id, { fonts });
      const hidden = new Set(hide);
      if (solo) {
        const byId = new Map(expanded.layers.map((layer) => [layer.id, layer]));
        const kept = new Set();
        for (const id of solo) for (let layer = byId.get(id); layer && !kept.has(layer.id); layer = byId.get(layer.parentId)) kept.add(layer.id);
        const inside = (layer) => { for (let at = layer; at; at = byId.get(at.parentId)) if (solo.includes(at.id)) return true; return false; };
        for (const layer of expanded.layers) if (!kept.has(layer.id) && !inside(layer)) hidden.add(layer.id);
      }
      let drawn = hidden.size ? { ...expanded, layers: expanded.layers.map((layer) => (hidden.has(layer.id) ? { ...layer, visible: false } : layer)) } : expanded;
      if (background) drawn = { ...drawn, background, backgroundEnabled: true, backgroundAnimations: [] };
      if (solo && noGrain) drawn = { ...drawn, layers: drawn.layers.map((layer) => (solo.includes(layer.id) ? { ...layer, animations: (layer.animations ?? []).filter((animation) => !(animation.kind === "effect" && animation.effect === "grain")) } : layer)) };
      const render = (scene, missing) => renderFrames(scene, missing, { mediaRoot, fonts, width, signal: renderSignal });
      return frameReuse ? (await frameReuse.framesFor(drawn, times, { width, fonts, render })).frames : render(drawn, times);
    };
    const context = {
      outputFps,
      // Messages name layers the way the agent does: by ID or short code.
      name: (item) => (item ? refOfItem(item, model, codes) : "a layer"),
      sceneName: refName(scene.id, codes),
      // The brand's fonts (off_brand_font, default_font).
      brandFonts: brandFontsOf(document, briefFonts),
      // The material the video is made from (source op): own_words compares on-screen words to it.
      sources: document.sources ?? [],
      // The saved references' fingerprints and a way to measure this scene's frames (reference_drift):
      // null while that runs in the background (driftFor).
      ...(pixels && refs.length && measureRender ? { references: refs, measureRender: async (pairs, { seconds, width }) => {
        const job = driftFor(key, `${document.id}\n${scene.id}`, () => measureRender(pairs, { seconds, render: async (times) => { await waitForQuiet({ quietMs }); return renderWith(undefined)(times, { width }); } }));
        if (job.done) return job.value;
        driftPending = true;
        return null;
      } } : {}),
      // The saved references' own brightness, text and voice facts the edit is held to (reference_range):
      // a pixel rule, so a final render sees it (reference_drift above runs in the background).
      ...(pixels && refs.length ? { rangeRefs: refs } : {}),
      // The same fingerprints for the taste rules that give way to the references' own choices
      // (engine/quality/referenceChoices.js: reading_time, type_min, safe_zone); pure data, every check.
      ...(refs.length ? { choiceRefs: refs } : {}),
      // What the agent labeled on screen in each reference (library inspire seen): reference_kinds.
      ...(seenRefs.length ? { seenRefs } : {}),
      // The saved references' lent cuts: an edit must not copy their shot lengths (reference_closeness).
      closeRefs,
      // What kino rendered in other projects, and this project's references as layouts (seen_before).
      savedRefCount: refs.length, savedRefIds: refs.map((ref) => ref.id), house: houseMoments, referenceSignatures: refs.map((ref) => referenceSignature(ref.fingerprint)).filter(Boolean),
      // Only the video's scene has an ending (ending_seen); another scene's tail stays seen_before.
      videoScene: isVideo,
      // The brief's style spec: the style rules follow it (engine/styleSpec.js).
      styleSpec,
      // The brief's length on the scene that is the video (the assertions gate holds it).
      ...(length ? { length } : {}),
      // What the person asked for (brief lines in their words, their notes): request_unmet.
      ...(asks?.length ? { asks } : {}),
      // The project's deck (engine/deck.js): deck_unused counts the cards the video uses.
      // The moves the scene holds (a move marks the layers it makes), so a set piece counts too.
      // The scene's heard sound with its word transcripts (speech_cut, speech_captions).
      speech, speechScene: scene, ...(musicBands ? { musicBands } : {}),
      // The lines the video's clips say (heard or muted), for reference_range's fix.
      clipLines: sceneLines,
      // Every saved line of the video's clips, in every check (speech_unplayed: muted clips count too).
      savedLines,
      // Whether sound search is on in Settings: no_music says the next call by it.
      soundSearch,
      // The people Apple Vision found in each clip (head_cut_off, overlay_covers_subject).
      ...(people ? { people } : {}), ...(heroMoments?.length ? { heroMoments } : {}),
      // The person's subject searched (state.origin) and where they said the video plays (the
      // brief's plays_on line): ask_unmet and shape_guess. ownFootage and foundTitles are what kino
      // recorded about the clips: the person's own, and the titles of the ones it found.
      ...(origin ? { origin } : {}), ...(playsOn ? { playsOn } : {}),
      // The source looks the agent made {layerId: {src, at}}: a mark counts only after one (narrow_window, crop_no_subject).
      ...(sourceLooks ? { sourceLooks } : {}),
      ownFootage: Boolean(media.ownFootage), foundTitles: media.foundTitles ?? [],
      // The marker cues: music or story turns where pacing_jump lets the cut rate change.
      cues: markerCues(document),
      // The cues an effect's reason comes from (effect_fit).
      triggerCues: triggerCues(document),
      // The beat and onset cues: cut_motivation counts a cut on one as on the beat.
      beatCues: (document.cues ?? []).filter((cue) => cue.kind === "beat" || cue.kind === "onset"),
      // The raw scene and each picture's file size (soft_upscale, crop_no_subject).
      scene, mediaSizes: media.sizes, mediaNames: media.names, idleMedia: media.idle ?? [],
      // Logos burned into found clips (burned_in_mark): {src: [{where, box}]}.
      burnedMarks: media.burned, burnedText: media.burnedText, mediaShots: media.shots,
      // Each clip file's held-frame pattern {src: {repeated, frames, stills}} (frozen_footage, low_fps_motion).
      mediaHolds: media.holds ?? {},
      // Each clip file's damaged picture, when its import found any (damaged_clip).
      mediaDamage: media.damage ?? {},
      // Files recorded together (sync_clips): out_of_sync holds a line to the picture of its moment.
      clipLinks: document.clipLinks ?? [],
      // The storyboard's shots (cue, dur, move kind): plain_beats judges each one.
      ...(boardShots(document, scene) ? { board: boardShots(document, scene) } : {}),
      // Moves, and the made cards a scene holds (engine/deck.js madeNamesIn: effects, cut-outs, kept lines).
      ...(deck ? { deck, movesUsed: madeNamesIn(scene) } : {}),
      ...(pixels && renderFrames ? { renderFrames: renderWith(signal) } : {}),
    };
    const result = await runQuality(model, { pixels: pixels && Boolean(renderFrames), context });
    // A rule whose renders were stopped reads as "could not run": a stopped check is neither kept
    // nor handed to a check waiting on it (sceneFindings), which then runs its own.
    if (signal?.aborted) throw signal.reason ?? new DOMException("Aborted", "AbortError");
    // Where each technique is used ({tag: [{at, itemId}]}): the counts, and the visible actions the
    // edit receipt and status count (engine/soundActions.js visibleActions) without a second pass.
    const uses = techniquesUsed(model);
    if (driftPending) {
      // Kept apart from the finished checks (a quick check never answers with it) until the drift job
      // is done: then the next check runs the scene again and reads the drift.
      const note = "reference_drift is measuring this scene against its references in the background (about a minute); the next check includes it.";
      const waitingEntry = { model, findings: result.findings, notes: [...result.notes, note], techniques: techniqueCounts(uses), uses, ms: Math.round(performance.now() - started), bytes: modelBytes(model), pending: true };
      waiting.set(key, waitingEntry);
      if (waiting.size > 16) waiting.delete(waiting.keys().next().value);
      return waitingEntry;
    }
    const entry = { model, findings: result.findings, notes: result.notes, techniques: techniqueCounts(uses), uses, ms: Math.round(performance.now() - started), bytes: modelBytes(model), scope: `${document.id}\n${scene.id}` };
    if (unfinished) return entry;
    cache.set(key, entry);
    // This scene's older checks past SCENE_CHECKS go first, newest kept.
    let same = 0;
    for (const [oldKey, kept] of [...cache].reverse()) if (kept.scope === entry.scope && ++same > SCENE_CHECKS) cache.delete(oldKey);
    let bytes = 0;
    for (const kept of cache.values()) bytes += kept.bytes;
    // The oldest go first; the model just made stays even when it alone is over the budget.
    for (const [oldKey, kept] of cache) {
      if ((cache.size <= CACHE_SIZE && bytes <= cacheBytes) || oldKey === key) break;
      cache.delete(oldKey);
      bytes -= kept.bytes;
    }
    return entry;
  }

  /**
   * Checks the document's scenes (not main component scenes, which are checked where they are
   * used), or only `sceneId`. Returns {findings, notes, ms, scenes, unchecked, techniques}, where
   * techniques counts each technique tag used (engine/quality/techniques.js), most used first.
   * `styleSpec` is the brief's style spec (or null for kino's default style). `length` is the
   * brief's length {seconds, tolerance} (or null): the video's scene is held to it.
   * Without `pixels` the rules that render frames (contrast, flashing, luma_jump, ...) do not run, except that a
   * scene whose full check is kept (check ran on it and it has not changed since) answers with
   * that check. `unchecked` lists the IDs of the scenes whose rendered rules did not run, so a
   * count can say what it leaves out; it stays empty when this checker cannot render at all.
   */
  async function check(document, { fonts, codes, sceneId = null, pixels = false, listen = true, outputFps = 30, signal, styleSpec = null, deck = null, briefFonts = [], length = null, asks = null, transcriptOf = null, loudnessOf = null, levelsOf = null, songOf = null, bandsOf = null, clipLines = null, peopleOf = null, heroesOf = null, soundSearch = false, origin = null, playsOn = null, sourceLooks = null } = {}) {
    const started = performance.now();
    const scenes = document.scenes.filter((scene) => (sceneId ? scene.id === sceneId : !scene.isComponent));
    const waivers = document.checkWaivers ?? [];
    // The waivers that silenced a finding: the rest of a rule that ran are stale.
    const silencing = new Set();
    const findings = [];
    const notes = [];
    const unchecked = [];
    // The saved references change a full check: their ids and when they were measured are part of
    // the key, so a new reference checks again.
    // A full check that may listen (not the dashboard's own, listen:false) also asks for the voice
    // facts of references saved before they were measured (one at a time, in the measuring queue);
    // until then they come back `heardPending`.
    const listed = references ? await references(document.id, { heardLater: pixels && listen, labeled: true }).catch(() => []) : [];
    // Only measured references go to the fingerprint rules; every labeled one goes to reference_kinds.
    const refs = listed.filter((ref) => ref.fingerprint !== null);
    const closeRefs = rhythms ? await rhythms(document.id).catch(() => []) : [];
    const refStamp = listed.map((ref) => `${ref.id}@${ref.measuredAt ?? ""}${ref.heard ? "+heard" : ref.heardPending ? "+pending" : ""}${(ref.seen ?? []).map((entry) => `/${entry.at}${(entry.kinds ?? []).join("")}`).join("")}`).join(",");
    // The house memory changes seen_before: which projects and revs it holds are part of the key.
    const houseMoments = house ? await house(document.id, document.name ?? null).catch(() => []) : [];
    const houseStamp = houseMoments.map((entry) => `${entry.projectId}@${entry.rev}v${entry.sigVersion ?? 1}`).join(",");
    // How many times each technique is used, over the scenes checked, and where, by scene ({sceneId: {tag: [{at, itemId}]}}).
    const techniques = {};
    const uses = {};
    // The deck is the whole video's, and a video is its longest scene: only that scene counts it.
    const deckScene = deck ? videoScene(document) : null;
    // The brief's length is the whole video's too: the video's scene is measured (its duration is
    // what a render makes; component and variant scenes are left out).
    const lengthScene = length ? videoScene(document) : null;
    const videoLength = lengthScene ? { ...length, video: lengthScene.duration } : null;
    const media = await mediaSizes(document, { waitText: pixels });
    // Stale waivers are judged only when every rule had what it measures (media sizes, transcripts, people, drift).
    let measuredAll = !media.pending;
    // The video scene's narrow crops, counted as narrow_window judges them (a stop's ask shows the line).
    let crops = null;
    let made = null;
    let ask = "";
    // What shape_guess and ask_unmet read besides the document: part of each scene's key.
    const askStamp = JSON.stringify([origin?.words ?? null, origin?.top?.[0]?.title ?? null, playsOn?.by ?? null, playsOn?.text ?? null, media.ownFootage, media.foundTitles, sourceLooks, media.idle]);
    // The story spine is the video's: only its scene is held to it (a format variant or a
    // component scene has other layers and times). The rest of the style spec counts everywhere.
    // The idea's signature ranges are the video's too (signature_missing).
    const spineScene = styleSpec?.spine?.length || styleSpec?.idea || styleSpec?.signatures?.length ? videoScene(document) : null;
    for (const scene of scenes) {
      const sceneStyle = spineScene && scene.id !== spineScene.id ? { ...styleSpec, spine: undefined, idea: undefined, signatures: undefined, ending: undefined } : styleSpec;
      const sceneDeck = scene.id === deckScene?.id ? deck : null;
      const sceneLength = scene.id === lengthScene?.id ? videoLength : null;
      // The video's scene (its longest shown scene) is the one with an ending (ending_seen).
      const isVideo = scene.id === videoScene(document)?.id;
      const sceneAsks = asks?.length && isVideo ? asks : null;
      // The transcripts change what the speech rules say, so whether each is known is in the key.
      const speech = await heardSpeech(scene, transcriptOf, pixels, loudnessOf, levelsOf, songOf);
      // Each song's band hits (music_follow): saved ones, a full check measures; whether known is in the key.
      const musicBands = await songBands(scene, speech, bandsOf, pixels);
      const speechStamp = speech.map((entry) => `${entry.layer.id}:${entry.transcript ? `${entry.transcript.model}@${entry.transcript.version}` : entry.music ? "music" : "none"}${entry.loudness ? `:peaks${entry.loudness.duration}` : ""}${entry.levels ? `:lufs${entry.levels.duration}` : ""}${entry.change ? `:change${entry.change.time}` : ""}`).join(",") + (musicBands ? `\nbands:${Object.entries(musicBands).map(([id, bands]) => `${id}@${bands.stamp ?? bands.duration}`).join(",")}` : "");
      // The lines the video's clips say, heard or muted (reference_range names them in its fix).
      // Read for every check of the video scene: a transcript saved after a full check (look source
      // {layer}) changes its lines, so the stamp below is in the cache key (a quick check hands the rules none).
      // savedLines adds lines a layer plays any 0.3 s of (speech_unplayed); knownLines are the whole ones.
      const savedLines = clipLines && isVideo ? await clipLines(document, scene, { partial: true }).catch(() => []) : [];
      const knownLines = savedLines.filter((line) => !line.partial);
      const sceneLines = pixels ? knownLines : [];
      const linesStamp = savedLines.length ? createHash("sha256").update(JSON.stringify(savedLines.map((line) => [line.layerId, line.text, line.from, line.to, line.slowed ?? false]))).digest("hex").slice(0, 12) : "";
      const { people, stamp: peopleStamp, why: peopleWhy } = await peopleIn(scene, peopleOf, pixels);
      if (peopleWhy && !notes.includes(peopleWhy)) notes.push(peopleWhy);
      // burned_subtitles' swap offers: the project's ranked moments (saved ones, no measuring), asked only when a clip shows subtitles (lines that read as words) and kept in the key.
      const swaps = isVideo && heroesOf && Object.values(media.burnedText ?? {}).some((entry) => wordSubtitles(entry).length) ? await heroesOf(document).catch(() => []) : [];
      const swapStamp = swaps.length ? `\nswaps:${createHash("sha256").update(JSON.stringify(swaps.map((hero) => [hero.src, hero.t, hero.score]))).digest("hex").slice(0, 12)}` : "";
      if (isVideo) {
        crops = cropCounts(scene, { mediaSizes: media.sizes, sourceLooks, people });
        // The stop asks' line: what the ask points to and which shot shows it, as ask_unmet judges it
        // (the video's scene, not the first scene with a video; silent for own footage, a waiver's reason).
        const waived = waivers.find((waiver) => waiver.code === "ask_unmet" && (waiver.target === "*" || waiver.target === scene.id || waiver.target === scene.name || waiver.target === refName(scene.id, codes)));
        ask = askLine(scene, origin, sourceLooks, { board: document.board?.shots ?? null, own: Boolean(media.ownFootage), waived: waived?.reason ?? null });
      }
      const base = `${sceneBase(document, scene, { fonts, codes, styleSpec: sceneStyle, deck: sceneDeck, briefFonts, length: sceneLength, asks: sceneAsks })}\n${refStamp}${closeRefs.length ? `\nlent:${closeRefs.map((ref) => `${ref.id}:${ref.cuts.length}:${ref.allCuts?.length ?? 0}:${ref.flashes ?? ""}`).join(",")}` : ""}\nhouse:${houseStamp}\nvideo:${isVideo}\n${speechStamp}\nlines:${linesStamp}\n${peopleStamp}${swapStamp}\nsearch:${soundSearch}${media.pending ? `\nunmeasured:${media.pending}` : ""}\nsubject:${askStamp}`;
      const latestFps = fullCheckFps.get(baseKey(base));
      const full = !pixels && renderFrames
        ? kept(keyOf(base, { pixels: true, outputFps })) ?? (latestFps != null ? kept(keyOf(base, { pixels: true, outputFps: latestFps })) : null) ?? null
        : null;
      if (!pixels && !full && renderFrames) unchecked.push(scene.id);
      // A rule without its input (a transcript, the people found) finds nothing: no waiver is judged stale then.
      if (speech.some((entry) => entry.missing) || peopleWhy) measuredAll = false;
      const { model, findings: found, notes: sceneNotes, techniques: used = {}, uses: sceneUses, pending } = full ?? await sceneFindings(document, scene, { fonts, codes, pixels, listen, outputFps, signal, refs, seenRefs: listed, closeRefs, houseMoments, styleSpec: sceneStyle, deck: sceneDeck, briefFonts, length: sceneLength, asks: sceneAsks, speech, musicBands, sceneLines, savedLines, people, soundSearch, media, isVideo, heroMoments: swaps, origin, playsOn, sourceLooks, base });
      if (pending) measuredAll = false;
      // How much of the video scene (or the one scene asked for) is designed: a fact, with the references' own.
      // The deck part counts the cards deck_unused counts, from this scene's own techniques and made cards.
      if (model && (isVideo || sceneId)) made = { ...madeTime(model), refs: referenceMade(listed), deck: sceneDeck ? deckUse(deckInPlay(sceneDeck, sceneStyle), used, madeNamesIn(scene)) : null };
      for (const [tag, count] of Object.entries(used)) techniques[tag] = (techniques[tag] ?? 0) + count;
      if (sceneUses) uses[scene.id] = sceneUses;
      for (const note of sceneNotes) if (!notes.includes(note)) notes.push(note);
      for (const finding of found) {
        const item = finding.itemId ? model.itemOf(finding.itemId) : null;
        const { fix, auto, call } = fixOps(finding.fix, finding, model, document, codes, fonts);
        const { waiver, used: matched } = waiversFor(finding, model, waivers);
        for (const entry of matched) silencing.add(entry);
        findings.push({
          severity: finding.severity, rule: finding.rule,
          ref: item ? refOfItem(item, model, codes) : finding.layerId ? refName(finding.layerId, codes) : refName(scene.id, codes),
          // Every layer a grouped finding names: a waive_check target list covers them all.
          ...(finding.itemIds?.length > 1 ? { refs: finding.itemIds.map((id) => model.itemOf(id)).filter(Boolean).map((entry) => refOfItem(entry, model, codes)) } : {}),
          ...(scenes.length > 1 || sceneId ? { scene: refName(scene.id, codes) } : {}),
          ...(finding.at != null ? { at: sec(finding.at) } : {}), ...(finding.until != null ? { until: sec(finding.until) } : {}),
          message: finding.message,
          ...(finding.measured != null ? { measured: finding.measured } : {}), ...(finding.required != null ? { required: finding.required } : {}),
          // deck_unused: the cards left unused, named in check's advice line.
          ...(finding.unused ? { unused: finding.unused } : {}),
          ...(finding.bbox ? { bbox: finding.bbox } : {}),
          // crop_no_subject: what a mark_subject still needs (the moments, the mark in the way, the call).
          ...(finding.markNeeds ? { markNeeds: finding.markNeeds } : {}),
          ...(fix !== undefined ? { fix } : {}), ...(call ? { call } : {}), ...(auto ? { auto: true, ...(finding.fix?.why ? { why: finding.fix.why } : {}), ...(finding.fix?.push ? { push: true } : {}) } : {}),
          ...(waiver ? { waived: waiver.reason } : {}),
          // A shot an animation moves: frame_shot would fight it, so a refused waiver answers with mark_subject.
          ...(FACE_CUT_RULES.has(finding.rule) && item?.kind === "video" && !heldStill(model, item) ? { moves: true } : {}),
          ...(finding.internal ? { internal: true } : {}),
          // plain_beats marks the warning that holds a final render (blocksFinal).
          ...(finding.final ? { final: true } : {}),
        });
      }
    }
    const sorted = Object.fromEntries(Object.entries(techniques).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])));
    // Stale waivers are judged only on a check of every scene with everything measured (pixels on,
    // or each scene's full check kept): a quick check without saved faces or words would miss findings.
    const pixelsRan = Boolean(renderFrames) && !unchecked.length;
    const stale = !sceneId && measuredAll && (pixels || pixelsRan) ? staleWaivers(waivers, silencing, { pixelsRan }) : [];
    return { findings, notes, ms: Math.round(performance.now() - started), scenes: scenes.length, unchecked, techniques: sorted, uses, stale, crops, ask, made };
  }

  return { check };
}

/**
 * library {topic:"rules", name:"quality"}: every rule, one line each. The whole list cuts long
 * summaries short so it fits one answer; a search (`full`) gives the matching rules in full.
 */
export function qualityRulesText(full = false) {
  const shorten = (text) => {
    if (full || text.length <= 140) return text;
    return `${text.slice(0, text.lastIndexOf(" ", 130))} …`;
  };
  const line = (entry) => `  ${entry.code}: ${shorten(entry.summary)}${entry.pixels ? " (rendered)" : ""}`;
  return [
    "Gates (errors; a final render is refused while one is not fixed or waived):",
    ...RULES.filter((entry) => entry.level === "error").map(line),
    "  av_offset: after a final render with sound, audio within 45 ms early to 125 ms late (ITU-R BT.1359)",
    "Render checks: missing_media (error), empty_text, off_canvas, past_scene_end, missing_font, missing_glyphs.",
    "Warnings (a real edit: block final until fixed or waived):",
    ...RULES.filter((entry) => entry.level === "warn").map(line),
    "Advice (info, never blocks):",
    ...RULES.filter((entry) => entry.level === "info").map(line),
    "A problem that lasts 2 samples or less is info: counted, not listed. Sizes are for 1080p and scale with the frame.",
    "library {topic:\"rules\", name:\"quality-settings\"} covers roles, videoType, assertions and waivers.",
    ...(full ? [] : ["A rule cut short (…): add search:\"<code>\" for its whole text."]),
  ].join("\n");
}
