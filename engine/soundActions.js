// Sounds on visible actions: the cut's moments a viewer sees happen at one frame (kino's own moves,
// found by techniquesUsed, and the clips' measured impacts and light), a library sound offered for
// each, and place_sounds, which lands a sound's transient on its action's frame under the song there.
//
// Why: an added sound is heard as caused by something on screen when its transient lands on that
// action's frame and it sits under the bed it plays over. Studied edits put a boom where the frame
// reaches black, a burst on a whip, a tone as a cap lands, 3 of 4 within 100 ms
// (.scratch/barwave/design/sounds-on-actions.md, REFERENCES); 5 of 9 studied edits add none, so
// every sound here is an offer and zero sounds stays valid.
import { createLayer } from "./model.js";
import { uid, volumeAt } from "./animation.js";
import { bedLoudness, heardLoudness } from "./mixLevels.js";
import { mediaPlaybackRange } from "./playback.js";
import { applySongMoveOperation } from "./songMoves.js";
import { heardText, THEMED_FAMILIES } from "./sfxFeatures.js";

// Technique tag (engine/quality/techniques.js) → the kind of sound it can carry. Left out on purpose:
// dissolve, fade-black, slow-push, drift, hold, parallax, depth-blur, particles, speed-lines, grain,
// vignette, a plain cut and the other type-* entrances: nothing happens on screen at one frame.
export const ACTION_KINDS = Object.freeze({
  "whip-pan": "whip", "push-transition": "whip", "swipe-cards": "whip",
  "zoom-through": "whoosh", "mask-wipe": "whoosh", "punch-in": "whoosh", "screen-zoom": "whoosh",
  "glitch-hit": "glitch", "rgb-split": "glitch",
  flash: "flash",
  shake: "impact", "accent-hit": "impact",
  "type-kinetic": "text-hit", "type-giant": "text-hit",
  cursor: "click",
});
// The order a merge keeps (the first kind listed wins when two actions are within MERGE seconds).
const KIND_ORDER = ["impact", "flash", "glitch", "whip", "whoosh", "text-hit", "click"];
// The library words each kind searches (backend/sound-library.mjs searchSounds). The automatic
// offers pick by measured effect kind instead (engine/sfxFeatures.js EDIT_KINDS): a flash takes a
// boom, never a "zap" (a sci-fi laser on every flash read as a video game, 2026-11-22).
export const KIND_WORDS = Object.freeze({ whip: "whoosh swish", whoosh: "whoosh", glitch: "glitch", flash: "impact boom", impact: "impact boom hit", "text-hit": "hit snap", click: "click shutter" });
// Two actions this close are one moment (0.15 s: under 5 frames at 30 fps; a guess).
const MERGE = 0.15;
// A song onset or accent this close to an action means the song already hits there (60 ms: about
// 2 frames at 30 fps, inside the 100 ms the studied edits land within).
const SONG_HIT = 0.06;
// A clip's light change is a flash only when it comes up in 3 frames or less.
const LIGHT_FRAMES = 3;
export const MAX_ACTIONS = 12;

const round = (value) => Math.round(value * 100) / 100;

/**
 * The cut's visible actions: `found` is techniquesUsed's {tag: [{at, itemId?}]}, `events` the clips'
 * measured events in scene time ({kind: "impact" | "light", at, from?, layer}, as cueFactsOf gives
 * them), `cues` the document's cues. Returns {actions: [{id, at, kind, tags, layer?, songHit?}], more}.
 */
export function visibleActions(found = {}, events = [], cues = [], { fps = 30, max = MAX_ACTIONS } = {}) {
  const raw = [];
  for (const [tag, uses] of Object.entries(found ?? {})) {
    const kind = ACTION_KINDS[tag];
    if (!kind) continue;
    for (const use of uses ?? []) if (Number.isFinite(use?.at)) raw.push({ at: use.at, kind, tag, layer: use.itemId });
  }
  for (const event of events ?? []) {
    if (!Number.isFinite(event?.at)) continue;
    if (event.kind === "impact") raw.push({ at: event.at, kind: "impact", tag: "clip impact", layer: event.layer });
    else if (event.kind === "light" && Number.isFinite(event.from) && event.at - event.from <= LIGHT_FRAMES / fps + 1e-6) raw.push({ at: event.at, kind: "flash", tag: "clip light", layer: event.layer });
  }
  raw.sort((a, b) => a.at - b.at || KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind));
  const merged = [];
  for (const entry of raw) {
    const near = merged.find((item) => Math.abs(item.at - entry.at) <= MERGE + 1e-9);
    if (!near) { merged.push({ at: entry.at, kind: entry.kind, tags: [entry.tag], ...(entry.layer ? { layer: entry.layer } : {}) }); continue; }
    if (!near.tags.includes(entry.tag)) near.tags.push(entry.tag);
    if (KIND_ORDER.indexOf(entry.kind) < KIND_ORDER.indexOf(near.kind)) near.kind = entry.kind;
  }
  const hits = (cues ?? []).filter((cue) => (cue?.kind === "onset" || cue?.kind === "accent") && Number.isFinite(cue.time));
  const actions = merged.map((action, index) => ({
    id: `a${index + 1}`, at: round(action.at), kind: action.kind, tags: action.tags, ...(action.layer ? { layer: action.layer } : {}),
    ...(hits.some((cue) => Math.abs(cue.time - action.at) <= SONG_HIT + 1e-9) ? { songHit: true } : {}),
  }));
  return { actions: actions.slice(0, max), more: Math.max(0, actions.length - max), all: actions };
}

// The level an effect sits under the bed it plays over (LU), by default. A guess (lead decision):
// the studied edits give no clean measure; the agent sets `under` per call or per sound.
export const UNDER_BED = 3;
// The level by the action's kind (lead decision 2026-11-22: at one 3 LU under, hits were barely
// heard in a hot song): a hit or flash level with the song there, air moves 2 LU under, taps and
// clicks 5 under. Any other kind (words: footstep, door) keeps UNDER_BED; an explicit under wins.
export const KIND_UNDER = Object.freeze({ impact: 0, flash: 0, whip: 2, whoosh: 2, glitch: 2, "text-hit": 5, click: 5 });
export const underFor = (kind) => KIND_UNDER[kind] ?? UNDER_BED;

// ---------------------------------------------------------------- the at:"all" pass

// An action this many frames or fewer from a song onset or accent is on that hit: its transient
// lands on the cue's exact time. Farther off, the pass leaves it unsounded and names it.
export const SYNC_FRAMES = 3;
// Swells ride whoosh and whip actions (zoom-through is a whoosh) on hits in the top quarter by weight.
const SWELL_KINDS = new Set(["whoosh", "whip"]);
const SWELL_SHARE = 0.75;
// At most one swell per this many bars (2 bars at 120 bpm when the project has no rhythm).
const SWELL_BARS = 2;

/**
 * Which visible actions (`actions`: visibleActions' all) the at:"all" pass sounds, and where each
 * transient lands. `cues` are the document's cues, `effects` the scene times of the transients of
 * the scene's sfx-* layers. An action with an effect within MERGE s is covered. With song onset or
 * accent cues, one within SYNC_FRAMES of a hit lands on the cue's time and one farther off is
 * `off` (with its nearest hit); with none, each lands on its own frame. A whoosh or whip on a hit
 * whose weight is in the top quarter of the scene's hits gets swell: true, strongest first, at most
 * one per SWELL_BARS bars of `rhythm` {bpm}. Returns {place: [{action, at, cue?, swell?}], off: [{action, nearest}], covered: [action]}.
 */
export function planSoundPass(actions = [], cues = [], { fps = 30, duration = Infinity, effects = [], rhythm = null } = {}) {
  const hits = (cues ?? []).filter((cue) => (cue?.kind === "onset" || cue?.kind === "accent") && Number.isFinite(cue.time) && cue.time >= 0 && cue.time < duration);
  const reach = SYNC_FRAMES / fps + 1e-6;
  const place = [], off = [], covered = [];
  const landed = [...effects];
  for (const action of actions) {
    if (landed.some((time) => Math.abs(time - action.at) <= MERGE + 1e-9)) { covered.push(action); continue; }
    let at = action.at, cue = null;
    if (hits.length) {
      const nearest = hits.reduce((best, item) => (Math.abs(item.time - action.at) < Math.abs(best.time - action.at) ? item : best));
      if (Math.abs(nearest.time - action.at) > reach) { off.push({ action, nearest: nearest.time }); continue; }
      cue = nearest;
      at = nearest.time;
      if (landed.some((time) => Math.abs(time - at) <= MERGE + 1e-9)) { covered.push(action); continue; }
    }
    landed.push(at);
    place.push({ action, at, ...(cue ? { cue } : {}) });
  }
  const weights = hits.map((cue) => cue.weight).filter(Number.isFinite).sort((a, b) => a - b);
  const top = weights.length ? weights[Math.floor(weights.length * SWELL_SHARE)] : Infinity;
  const apart = SWELL_BARS * (rhythm?.bpm > 0 ? 240 / rhythm.bpm : 2);
  const chosen = [];
  for (const entry of place.filter((item) => item.cue && SWELL_KINDS.has(item.action.kind) && item.cue.weight >= top && item.at >= SWELL_SECONDS)
    .sort((a, b) => b.cue.weight - a.cue.weight || a.at - b.at)) {
    if (chosen.some((time) => Math.abs(time - entry.at) < apart - 1e-6)) continue;
    chosen.push(entry.at);
    entry.swell = true;
  }
  return { place, off, covered };
}

// A swell made from the song: the SWELL_SECONDS of the bed right after the hit, played backwards
// over the SWELL_SECONDS before it, so the song itself rises into the hit, SWELL_UNDER LU under it.
export const SWELL_SECONDS = 0.5;
export const SWELL_UNDER = 6;
// The song makes room for a hit: each bed dips PUMP_DB at an impact's or flash's transient (down
// in PUMP_ATTACK s) and comes back over PUMP_RELEASE s, a sidechain pump (guesses from dance mixes).
export const PUMP_DB = 3;
const PUMP_ATTACK = 0.02;
const PUMP_RELEASE = 0.25;
const PUMP_KINDS = new Set(["impact", "flash"]);
export const PUMP_NAMES = Object.freeze({ down: "Pump down", up: "Pump up" });
/** True for an animation a pump made (volume_churn counts a pump as one move that comes back: no turn). */
export const isPump = (animation) => animation?.name === PUMP_NAMES.down || animation?.name === PUMP_NAMES.up;
// The dips kino lays on a song or bed: duck_audio's (audioDucking.js DUCK_NAMES), the pass's pumps,
// and the peak dips of check {fix:"auto"} and of place_sounds' room (peakTrim.js PEAK_NAMES). Spelled
// out here because those modules import this one (audioDucking.test.js checks they match).
export const DIP_NAMES = Object.freeze(["Duck down", "Duck up", PUMP_NAMES.down, PUMP_NAMES.up, "Peak down", "Peak hold", "Peak up"]);
/**
 * `layer` as it plays before any duck: its dips (DIP_NAMES) left out. place_sounds measures `under`
 * against this, so a duck under an effect (one that starts before it, too) adds room on top of the
 * effect's level and never lowers the effect itself.
 */
export function undipped(layer) {
  const animations = layer.animations ?? [];
  return animations.some((animation) => DIP_NAMES.includes(animation?.name)) ? { ...layer, animations: animations.filter((animation) => !DIP_NAMES.includes(animation?.name)) } : layer;
}
const touchesVolume = (animation) => Object.hasOwn(animation?.from ?? {}, "volume") || Object.hasOwn(animation?.to ?? {}, "volume");

// One pump on `layer` at `at`: {at} when added, {at, skipped} naming what already moves its volume there.
function addPump(layer, range, at) {
  const from = Math.max(range.start, at - PUMP_ATTACK), until = at + PUMP_RELEASE;
  if (at < range.start || until > range.end) return { at, skipped: "it does not play through the pump" };
  const busy = (layer.animations ?? []).find((animation) => touchesVolume(animation) && animation.start < until - 1e-6 && animation.start + (animation.duration ?? 0) > from + 1e-6);
  if (busy) return { at, skipped: `it animates volume there (${busy.name ?? busy.kind})` };
  const level = round3(volumeAt(layer, from));
  if (!(level > 0)) return { at, skipped: "it is silent there" };
  const low = round3(level * 10 ** (-PUMP_DB / 20));
  layer.animations = [...(layer.animations ?? []),
    { id: uid(), name: PUMP_NAMES.down, kind: "custom", easing: "linear", start: round3(from), duration: Math.max(0.001, round3(at - from)), from: { volume: level }, to: { volume: low } },
    { id: uid(), name: PUMP_NAMES.up, kind: "custom", easing: "ease-out", start: round3(at), duration: PUMP_RELEASE, from: { volume: low }, to: { volume: level } }];
  return { at };
}

// The swell layer into the hit at `at`, made from `bed` {layer, curve}: null when the song does not
// play forward through the whole window.
function swellLayer(scene, bed, at, id) {
  const range = mediaPlaybackRange(bed.layer, scene.duration);
  if (!range || range.remapped || at - SWELL_SECONDS < range.start - 1e-6 || at + SWELL_SECONDS > range.end + 1e-6) return null;
  const before = heardLoudness(bed.curve, bed.layer, range, at - SWELL_SECONDS, at);
  const after = heardLoudness(bed.curve, bed.layer, range, at, at + SWELL_SECONDS);
  // The swell is the bed's own sound at the bed's volume: it sits SWELL_UNDER under the bed before the hit.
  const shift = Number.isFinite(before) && Number.isFinite(after) ? before - after : 0;
  const volume = Math.max(MIN_VOLUME, Math.min(MAX_VOLUME, volumeAt(bed.layer, at) * 10 ** ((shift - SWELL_UNDER) / 20)));
  return createLayer("audio", {
    id, name: id, src: bed.layer.src, mediaStart: round3(at - SWELL_SECONDS), mediaOffset: round3(range.offset + (at - range.start)),
    mediaDuration: SWELL_SECONDS, mediaReverse: true, volume: round3(volume),
    ...(bed.layer.mediaSourceDuration > 0 ? { mediaSourceDuration: bed.layer.mediaSourceDuration } : {}),
  });
}
// Volume limits for a placed sound (a guess: 0.05 is about -26 dB, 2 is +6 dB).
const MIN_VOLUME = 0.05;
const MAX_VOLUME = 2;
// With no bed to measure against: the middle of the old hand rule (volume 0.4 to 0.7, sound.md).
export const UNMEASURED_VOLUME = 0.6;
// The service measures each effect with 0.4 s of silence after it (backend/loudness-curve.mjs pad),
// so a short sound has a momentary reading. Only when that fails (no curve value) does its sample
// peak stand in, less this many dB. Set
// from the proof render (.scratch/barwave/wave/sounds-on-actions/RESULT.md): placed by peak alone, a
// pluck and a metal hit raised the song's momentary 0.0 to 0.1 LU, about 13 dB quieter than meant.
// A guess for other short sounds.
export const PEAK_OVER_MOMENTARY = 12;

/** A sound's transient: seconds into its file of its waveform's largest value (`peaks` {peaks, secondsPerPeak}), 0 without one. */
export function transientOf(peaks) {
  const values = Array.isArray(peaks?.peaks) ? peaks.peaks : [];
  const each = peaks?.secondsPerPeak > 0 ? peaks.secondsPerPeak : 0.01;
  let largest = 0;
  values.forEach((value, index) => { if (value > values[largest]) largest = index; });
  return values.length ? Math.round(largest * each * 1000) / 1000 : 0;
}

/**
 * Where and how loud one effect plays so its transient lands on `at` (scene s) `under` LU under the
 * beds there. `peaks` {peaks, secondsPerPeak} is the file's waveform (.peaks, 100 a second): the
 * transient is its largest value. `curve` {step, momentary} is its loudness (.lufs); without a value
 * the catalog `peak` (dBFS) stands in. `beds` are [{curve, layer, range}] as bedLoudness takes them.
 * Returns {mediaStart, mediaOffset, transient, volume, level: "measured" | "peak" | "unmeasured", bed, effect}.
 */
export function soundPlacement({ peaks = null, curve = null, peak = null, beds = [], at, under = UNDER_BED }) {
  const transient = transientOf(peaks);
  const start = at - transient;
  const mediaStart = start >= 0 ? round3(start) : 0;
  const mediaOffset = start >= 0 ? 0 : round3(-start);
  const momentary = Array.isArray(curve?.momentary) ? curve.momentary : [];
  // Only the windows the scene plays: a head trimmed before 0 is never heard, and a loudest window
  // there put the bed's reading before the scene (no bed: volume 0.6, 3.3 LU over the bed instead of
  // under it, in the skeptic's swell placed at 0.3 s).
  const step = curve?.step > 0 ? curve.step : 0;
  let loudest = -1;
  momentary.forEach((value, index) => { if (Number.isFinite(value) && value > -70 && index * step >= mediaOffset - step / 2 && (loudest < 0 || value > momentary[loudest])) loudest = index; });
  const effect = loudest >= 0 ? momentary[loudest] : Number.isFinite(peak) ? peak - PEAK_OVER_MOMENTARY : null;
  // The bed is measured over the 0.4 s window where the effect's own loudest momentary value falls
  // (its middle, in scene seconds), so the two numbers compared are the same moment: measured at the
  // action alone, a 2.5 s riser sat 1.4 LU under and an impact 4.6 LU under an aim of 3 (sounds-on-actions).
  // With a measured loudest window, the bed is its one momentary value there (the same 400 ms): an
  // energy mean of the values 0.2 s either side reads 0.8 s of the bed, and a riser into a drop read
  // the quiet build before it (7.9 LU under in the synthesized proof instead of 3).
  const middle = loudest >= 0 && step > 0 ? Math.max(0, at - transient + loudest * step) : at;
  const sample = Math.round(middle * 10) / 10;
  // A bed silent at that one window (a stop on the action) falls back to the 0.4 s around the action.
  const bed = (loudest >= 0 ? bedLoudness(beds ?? [], sample + 0.001, sample + 0.002) : null) ?? bedLoudness(beds ?? [], at - 0.2, at + 0.2);
  if (bed === null || effect === null) return { mediaStart, mediaOffset, transient, volume: UNMEASURED_VOLUME, level: "unmeasured", bed, effect };
  const volume = Math.max(MIN_VOLUME, Math.min(MAX_VOLUME, 10 ** ((bed - under - effect) / 20)));
  return { mediaStart, mediaOffset, transient, volume: Math.round(volume * 1000) / 1000, level: loudest >= 0 ? "measured" : "peak", bed: round1(bed), effect: round1(effect), loudestAt: round3(middle) };
}

/**
 * A sound at the volume limit that still misses its aim by more than 0.05 LU: the next louder sound
 * of its kind in `pool` ([{id, level}], the library catalog's measured level: LUFS, or its sample
 * peak less PEAK_OVER_MOMENTARY for a sound under 0.4 s), compared with `own` (the sound's own
 * catalog level, else its measured loudest moment). The first one louder by the shortfall, else the
 * loudest louder one. Returns {id, db, short} or null.
 */
export function louderSound(where, under, own, pool = []) {
  if (where.level === "unmeasured" || where.volume < MAX_VOLUME) return null;
  const short = round1(where.bed - where.effect - 20 * Math.log10(where.volume) - under);
  if (!(short > 0.05) || !Number.isFinite(own)) return null;
  const louder = pool.filter((sound) => Number.isFinite(sound?.level) && sound.level > own + 0.05).sort((a, b) => a.level - b.level);
  const pick = louder.find((sound) => sound.level - own >= short) ?? louder.at(-1);
  return pick ? { id: pick.id, db: round1(pick.level - own), short } : null;
}

/** How many LU a sound at the volume limit still sits under its aim (0 when it reaches it or is not measured). */
export function shortOf(where, under) {
  if (where.level === "unmeasured" || where.volume < MAX_VOLUME) return 0;
  const short = round1(where.bed - where.effect - 20 * Math.log10(where.volume) - under);
  return short > 0.05 ? short : 0;
}
// A sound short of its aim by more than this many LU is offered a dip of the song under it (a short
// one: DUCK_FADE s down, DUCK_FADE_UP s back), by at most DUCK_MAX_DB.
export const DUCK_AFTER = 6;
const DUCK_MAX_DB = 12, DUCK_FADE = 0.05, DUCK_FADE_UP = 0.4;
/** The song's dip under a sound `short` LU under its aim: {db, to, call}, a duck_audio call that dips the song to `to` under layer `id`. */
export function duckOffer(sceneId, song, id, short) {
  const db = Math.min(DUCK_MAX_DB, short);
  const to = Math.round(10 ** (-db / 20) * 100) / 100;
  return { db: round1(db), to, call: `edit {ops:[{op:"duck_audio", scene:"${sceneId}", layer:"${song}", under:["${id}"], to:${to}, fade:${DUCK_FADE}, fadeUp:${DUCK_FADE_UP}}]}` };
}

// Room under a new effect where the mix with it passes the master limiter's ceiling (the service
// measures the mix after place_sounds): the sounds under it dip there, by what the place is over,
// at most ROOM_DUCK_MOST dB, so the effect keeps the level it was placed at. Scaling the effect
// instead cut hits x0.39 to x0.55 in a trailer, and they were then heard 8 to 17 dB under the song.
export const ROOM_DUCK_MOST = 8;

/**
 * How a new effect fits under the limiter's `ceiling` at one place, from linear peaks over it (0.1 s
 * windows): `mix` with the effect, `rest` the mix without the new effects, `own` the effect alone.
 * The effect's share of the peak is mix - rest (not its own peak summed in phase). The rest dips by
 * `gain` so gain * rest + share fits; the effect comes down (`factor`) only for what that cannot
 * fit: when it alone passes the ceiling, or past a dip of ROOM_DUCK_MOST. Answers {gain, factor}
 * (both 1 or under, floored to 0.01), or null when there is nothing to fit (no share, or the rest
 * alone passes the ceiling: the check's "mix:" line names that).
 */
export function effectRoom({ mix, rest = 0, own = 0, ceiling }) {
  const share = mix - rest;
  if (!(share > 0) || !(rest < ceiling)) return null;
  const floor = (value) => Math.floor(100 * value) / 100;
  let factor = own > ceiling ? ceiling / own : 1;
  if (!(rest > 0)) return { gain: 1, factor: floor(Math.min(factor, ceiling / share)) };
  // The deepest dip, as a volume multiplier (0.4: 7.96 dB).
  const most = Math.ceil(100 * 10 ** (-ROOM_DUCK_MOST / 20)) / 100;
  let gain = floor((ceiling - factor * share) / rest);
  if (gain < most) {
    gain = most;
    factor = Math.min(factor, (ceiling - most * rest) / share);
  }
  return { gain: Math.min(1, gain), factor: Math.min(1, floor(factor)) };
}

/** A library sound's measured level for louderSound: its LUFS when it has one, else its peak less PEAK_OVER_MOMENTARY. */
export const catalogLevel = (sound) => (Number.isFinite(sound?.lufs) && sound.lufs > -70 ? sound.lufs : Number.isFinite(sound?.peak) ? sound.peak - PEAK_OVER_MOMENTARY : null);
const round3 = (value) => Math.round(value * 1000) / 1000;
const round1 = (value) => Math.round(value * 10) / 10;

/**
 * place_sounds, resolved by the agent service: {sceneId, sounds: [{at, kind?, action?, tags?, src,
 * name?, duration?, peaks?, curve?, peak?, under?, swell?}], beds?: [layerId], levels?: {layerId: curve}}.
 * Adds one audio layer `sfx-<kind>-<n>` per sound and reports where each transient lands. The
 * at:"all" pass adds pass {off, covered, unsounded, retime?} (said in the receipt), pump (the beds
 * dip under each impact and flash) and song (the bed a sound with swell: true takes its swell from).
 */
export function applyPlaceSounds(document, operation) {
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  const sounds = Array.isArray(operation.sounds) ? operation.sounds : [];
  if (!sounds.length && !operation.pass) throw new Error('place_sounds needs at: action ids from library {topic:"sounds", actions:true}, or seconds.');
  const byId = new Map(scene.layers.map((layer) => [layer.id, layer]));
  const bedLayers = (operation.beds ?? []).map((id) => byId.get(id)).filter(Boolean);
  // Each bed is read before any duck (undipped): a dip under an effect never lowers the effect.
  const beds = bedLayers.map((layer) => ({ layer: undipped(layer), curve: operation.levels?.[layer.id], range: mediaPlaybackRange(layer, scene.duration) }))
    .filter((bed) => bed.curve && bed.range);
  const used = new Set(document.scenes.flatMap((item) => item.layers.map((layer) => layer.id)));
  const nextId = (kind) => {
    let n = 1;
    while (used.has(`sfx-${kind}-${n}`)) n += 1;
    used.add(`sfx-${kind}-${n}`);
    return `sfx-${kind}-${n}`;
  };
  const placed = [];
  for (const sound of sounds) {
    if (!Number.isFinite(sound?.at) || sound.at < 0 || sound.at >= scene.duration) throw new Error(`place_sounds at ${sound?.at} is outside the scene (0 to ${scene.duration} s).`);
    if (typeof sound.src !== "string" || !sound.src) throw new Error("place_sounds needs a sound file for each time.");
    const kind = String(sound.kind ?? "hit").replace(/[^a-z0-9-]/gi, "").toLowerCase() || "hit";
    const fallback = underFor(kind);
    const under = Number.isFinite(sound.under) ? sound.under : Number.isFinite(operation.under) ? operation.under : fallback;
    const where = soundPlacement({ peaks: sound.peaks, curve: sound.curve, peak: sound.peak, beds, at: sound.at, under });
    const id = nextId(kind);
    const playLength = Number.isFinite(sound.duration) && sound.duration > 0 ? round3(sound.duration - where.mediaOffset) : null;
    scene.layers.push(createLayer("audio", {
      id, name: id, src: sound.src, mediaStart: where.mediaStart, mediaOffset: where.mediaOffset, volume: where.volume,
      ...(Number.isFinite(sound.duration) && sound.duration > 0 ? { mediaSourceDuration: sound.duration } : {}),
      ...(playLength > 0 ? { mediaDuration: Math.min(playLength, round3(scene.duration - where.mediaStart)) } : {}),
    }));
    // At the volume limit and still under its aim: the next louder sound of its kind, as one edit call.
    const louder = louderSound(where, under, Number.isFinite(sound.level) ? sound.level : where.effect, sound.pool);
    const short = shortOf(where, under);
    const duckLayer = operation.song ?? bedLayers[0]?.id;
    const duck = short > DUCK_AFTER && duckLayer ? duckOffer(scene.id, duckLayer, id, short) : null;
    const call = louder ? `edit {ops:[{op:"delete_layer", layer:"${id}"}, {op:"place_sounds", scene:"${scene.id}", at:[{at:${sound.action ? `"${sound.action}"` : sound.at}, sound:"sfx:${louder.id}"${under !== fallback ? `, under:${under}` : ""}}]}]}` : null;
    // A game, sci-fi or cartoon sound nobody asked for: advice with the next call (never a refusal).
    const calmer = sound.pool?.find((other) => !THEMED_FAMILIES.includes(other.family));
    const themed = THEMED_FAMILIES.includes(sound.heard?.family) && !sound.themeAsked
      ? { family: sound.heard.family, call: calmer ? `edit {ops:[{op:"delete_layer", layer:"${id}"}, {op:"place_sounds", scene:"${scene.id}", at:[{at:${sound.action ? `"${sound.action}"` : sound.at}, sound:"sfx:${calmer.id}"${under !== fallback ? `, under:${under}` : ""}}]}]}` : null } : null;
    placed.push({ layer: id, at: sound.at, kind, ...(sound.action ? { action: sound.action } : {}), ...(sound.tags ? { tags: sound.tags } : {}), ...(sound.swell ? { swell: true } : {}), file: sound.name ?? sound.src, under, ...where, ...(short ? { short } : {}), ...(duck ? { duck } : {}), ...(louder ? { louder: { ...louder, call } } : {}),
      ...(sound.heard ? { heard: heardText(sound.heard) } : {}), ...(themed ? { themed } : {}) });
  }
  // The at:"all" pass: a swell from the song into each strong hit, then the beds' pumps (a swell
  // is measured against the bed before the pumps change it).
  const song = operation.song ? byId.get(operation.song) : null;
  const swells = [], noSwell = [];
  for (const entry of placed.filter((item) => item.swell)) {
    const layer = song ? swellLayer(scene, { layer: song, curve: operation.levels?.[song.id] }, entry.at, nextId("swell")) : null;
    if (!layer) { noSwell.push(entry.at); continue; }
    scene.layers.push(layer);
    swells.push({ layer: layer.id, into: entry.at, from: song.id, mediaOffset: layer.mediaOffset, volume: layer.volume });
  }
  const pumps = [];
  if (operation.pump) {
    for (const entry of placed.filter((item) => PUMP_KINDS.has(item.kind))) {
      for (const layer of bedLayers) {
        const range = mediaPlaybackRange(layer, scene.duration);
        if (range) pumps.push({ layer: layer.id, ...addPump(layer, range, entry.at) });
      }
    }
  }
  // The scene's sound effects after this (layers named sfx-*), so the receipt says how many it now has.
  const effects = scene.layers.filter((layer) => layer.type === "audio" && /^sfx-/.test(layer.id)).length;
  const louder = placed.filter((entry) => entry.louder).map((entry) => ({ layer: entry.layer, sound: `sfx:${entry.louder.id}`, db: entry.louder.db, call: entry.louder.call }));
  const total = `${effects} ${effects === 1 ? "effect" : "effects"} in ${round(scene.duration)} s`;
  const pass = operation.pass ? passLines(operation.pass, placed, { pumps, swells, noSwell, song }) : [];
  // Past MAX_LINES placed sounds the receipt counts the rest (the answer stays small).
  const lines = placed.slice(0, MAX_LINES).map(placedLine);
  if (placed.length > MAX_LINES) lines.push(`${placed.length - MAX_LINES} more placed (${placed.slice(MAX_LINES).map((entry) => entry.layer).join(", ")})`);
  // The song pass (songMoves.js) last: it splits the song, so nothing above reads the scene after it.
  // It says nothing without a rhythm and weighted hits, and only names what it moved otherwise.
  const songMoves = operation.songMoves && operation.pass
    ? applySongMoveOperation(document, { sceneId: scene.id, move: "auto", layerId: operation.song ?? null, actions: operation.songMoves.actions ?? [], fps: operation.songMoves.fps ?? 30 }) : null;
  const moved = songMoves?.moves?.length ? [songMoves.summary] : [];
  return {
    placed: placed.length, summary: [...lines, ...pass, ...moved, total].join(" · "), ...(louder.length ? { louder: louder.slice(0, MAX_LINES) } : {}),
    ...(moved.length ? { songMoves: songMoves.moves } : {}),
    ...(operation.pass ? { off: (operation.pass.off ?? []).slice(0, MAX_LINES), pumps: pumps.filter((pump) => !pump.skipped).length, swells: swells.slice(0, MAX_LINES), ...(operation.pass.retime ? { retime: operation.pass.retime } : {}) } : {}),
  };
}

const MAX_LINES = 12;
const listed = (items, line) => `${items.slice(0, MAX_LINES).map(line).join(", ")}${items.length > MAX_LINES ? ` and ${items.length - MAX_LINES} more` : ""}`;

// The pass's lines after the placed sounds: what it left unsounded and why, the pumps and the swells.
function passLines(pass, placed, { pumps, swells, noSwell, song }) {
  const lines = [];
  const synced = placed.filter((entry) => entry.action).length;
  lines.push(`sounded ${synced} of ${synced + (pass.off?.length ?? 0) + (pass.covered?.length ?? 0) + (pass.unsounded?.length ?? 0)} visible actions${pass.synced ? `, ${pass.synced} on a song hit` : ""}`);
  if (pass.off?.length) lines.push(`off the song: ${listed(pass.off, (entry) => `${entry.action} ${entry.at.toFixed(2)} s (nearest hit ${entry.nearest.toFixed(2)} s)`)}${pass.retime ? `; to move their cuts onto the song: ${pass.retime}` : ""}`);
  if (pass.covered?.length) lines.push(`already sounded: ${listed(pass.covered, (entry) => `${entry.action} (${entry.layer})`)}`);
  if (pass.unsounded?.length) lines.push(`no sound left: ${listed(pass.unsounded, (entry) => `${entry.action} ${entry.kind} (${entry.none ? "no edit-grade sound of its kind here" : "each offered file plays twice or is next door"})`)}`);
  const made = pumps.filter((pump) => !pump.skipped), skipped = pumps.filter((pump) => pump.skipped);
  if (made.length) lines.push(`pump: ${[...new Set(made.map((pump) => pump.layer))].join(", ")} dips ${PUMP_DB} dB at ${listed(made, (pump) => `${round3(pump.at)}`)} s, back in ${PUMP_RELEASE} s`);
  if (skipped.length) lines.push(`no pump: ${listed(skipped, (pump) => `${pump.layer} at ${round3(pump.at)} s (${pump.skipped})`)}`);
  if (swells.length) lines.push(`swell: ${listed(swells, (swell) => `${swell.layer} into ${round3(swell.into)} s (${swell.from} from ${swell.mediaOffset} s backwards, volume ${swell.volume}, ${SWELL_UNDER} LU under)`)}`);
  if (noSwell.length) lines.push(`no swell at ${listed(noSwell, (at) => `${round3(at)}`)} s (${song ? "the song does not play forward through it" : "no song bed"})`);
  return lines;
}

const tagsOf = (entry) => (entry.action ? ` (${entry.action}${entry.tags?.length ? ` ${entry.tags.join("+")}` : ""}, transient at ${entry.at})` : ` (transient at ${entry.at})`);
function placedLine(entry) {
  const level = entry.level === "unmeasured" ? `volume ${entry.volume} (${entry.bed === null ? "no song measured there" : "the sound's loudness was not measured"})`
    : `volume ${entry.volume}, ${round1(entry.bed - entry.effect - 20 * Math.log10(entry.volume))} LU under the song (${entry.bed} LUFS)${entry.level === "peak" ? ", level from peak" : ""}`;
  const louder = entry.louder ? `; at the volume limit, ${entry.louder.short} LU short of the aim: sfx:${entry.louder.id} measures ${entry.louder.db} dB louder: ${entry.louder.call}`
    : entry.short ? `; at the volume limit, ${entry.short} LU short of the aim, and no louder sound of its kind` : "";
  const duck = entry.duck ? `${entry.louder ? "; or" : "; to be heard,"} dip the song ${entry.duck.db} dB under it: ${entry.duck.call}` : "";
  const heard = entry.heard ? `; heard ${entry.heard}` : "";
  const themed = entry.themed ? `; sound: this is a ${entry.themed.family} sound and the brief and song do not call for one${entry.themed.call ? `: a calmer one: ${entry.themed.call}` : ""}` : "";
  return `${entry.layer} at ${round3(entry.mediaStart)}${entry.mediaOffset ? ` (head trimmed ${entry.mediaOffset} s)` : ""}${tagsOf(entry)}, ${level}${heard}${themed}${louder}${duck}`;
}
