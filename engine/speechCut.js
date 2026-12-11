// Cutting, restoring, and ripple-shifting voice layers (cut_speech and shift operations).
// Split out of engine/speech.js, which re-exports all public symbols here.
import { uid } from "./model.js";
import { volumeAt } from "./animation.js";
import { mediaPlaybackRange, hasMediaPlay } from "./playback.js";
import { MORPH_DEFAULT, MORPH_MAX, MORPH_MIN } from "./morphCut.js";
import { round } from "./numbers.js";
import { MUSIC_CUE_KINDS } from "./qualityFields.js";
import { checkSpeechLayer, checkTranscript, JOIN_FADE, JOIN_NAMES, speechBaseName, speechFail, speechWords } from "./speechRead.js";

/** Sorted, merged intervals [{start, end}]. */
function merged(list) {
  const sorted = list.filter((item) => item.end - item.start > 1e-6).sort((a, b) => a.start - b.start);
  const out = [];
  for (const item of sorted) {
    const lastItem = out.at(-1);
    if (lastItem && item.start <= lastItem.end + 1e-6) lastItem.end = Math.max(lastItem.end, item.end);
    else out.push({ ...item });
  }
  return out;
}

/** `[start, end]` without the `cuts` intervals: the parts that stay. */
function without(start, end, cuts) {
  const kept = [];
  let from = start;
  for (const cut of cuts) {
    if (cut.end <= from || cut.start >= end) continue;
    if (cut.start > from) kept.push({ start: from, end: cut.start });
    from = Math.max(from, cut.end);
  }
  if (end > from) kept.push({ start: from, end });
  return kept;
}

/** Seconds of `cuts` before scene time `time`: map(t) = t - removedBefore(t). */
function removedBefore(cuts, time) {
  let total = 0;
  for (const cut of cuts) {
    if (cut.start >= time) break;
    total += Math.min(cut.end, time) - cut.start;
  }
  return total;
}

const inIntervals = (time, intervals) => intervals.some((item) => time >= item.start - 1e-6 && time < item.end - 1e-6);
const inStretches = (time, stretches) => stretches.some((stretch) => time >= stretch.offset - 1e-6 && time < stretch.fileEnd - 1e-6);

/**
 * The pause cap: in each gap between two words left, the silence beyond `cap` seconds is cut from
 * its middle (taking what other cuts leave of the gap into account). A named pace sets `over`:
 * only pauses longer than it are shortened, to `cap`. Returns new cut intervals.
 */
function pauseCuts(words, cuts, cap, over = cap) {
  const left = words.filter((word) => !inIntervals(word.start, cuts));
  const extra = [];
  for (let position = 1; position < left.length; position += 1) {
    const kept = without(left[position - 1].end, left[position].start, cuts);
    const length = kept.reduce((sum, part) => sum + part.end - part.start, 0);
    let excess = length - cap;
    if (excess < 0.01 || length < over + 0.01) continue;
    // Skip the first cap/2 seconds of what is kept, then cut `excess` seconds.
    let skip = cap / 2;
    for (const part of kept) {
      if (excess <= 0) break;
      let start = part.start;
      if (skip > 0) {
        const used = Math.min(skip, part.end - part.start);
        skip -= used;
        start += used;
      }
      const take = Math.min(excess, part.end - start);
      if (take > 0) {
        extra.push({ start, end: start + take });
        excess -= take;
      }
    }
  }
  return extra;
}

// A short animation (an entrance, a Show) moves and keeps its length; a long one is cut like the
// time under it. A composed animation moves as a whole (blocks.mjs retime does the same).
function rippleAnimations(list, map) {
  return (list ?? []).map((animation) => {
    if (!animation || typeof animation.start !== "number") return animation;
    const length = animation.kind === "composed"
      ? Math.max(0, ...(animation.animations ?? []).map((member) => (member.start ?? 0) + (member.duration ?? 0)))
      : animation.duration ?? 0;
    const end = animation.start + length;
    if (animation.kind === "composed" || length <= 1) {
      const start = animation.kind === "out" ? map(end) - length : map(animation.start);
      return start === animation.start ? animation : { ...animation, start: round(Math.max(0, start)) };
    }
    const start = map(animation.start);
    const duration = round(Math.max(0.05, map(end) - start));
    return start === animation.start && duration === animation.duration ? animation : { ...animation, start: round(start), duration };
  });
}

/**
 * Silence removal by named pace:
 * a pause longer than `over` seconds shrinks to `keep`, half of it left beside each word as
 * padding. Shorter pauses stay as spoken, so the voice keeps its rhythm.
 */
export const PAUSE_PACES = Object.freeze({
  natural: { over: 0.6, keep: 0.4 },
  tight: { over: 0.35, keep: 0.25 },
  fast: { over: 0.2, keep: 0.12 },
});

const isJoin = (animation) => animation?.name === JOIN_NAMES.in || animation?.name === JOIN_NAMES.out;
const FREEZE_KEEPS = { first: ["first", "both"], last: ["last", "both"] };

/**
 * The new pieces of a voice from `stretches` [{piece, start, duration, offset}] (scene start,
 * file offset), earliest first: the first keeps the voice's ID and name, the others are
 * "<name>-2", "<name>-3" ... and reuse the old pieces' IDs in order. Each copies the animations of
 * the old piece it plays (moved by `map` when given), plus those only the pieces in `stretch.also`
 * had (restore joining pieces), and gets fresh join fades.
 */
function makePieces(pieces, stretches, map, morph = 0) {
  const head = pieces[0];
  const base = speechBaseName(head.name);
  const freeze = head.mediaFreeze;
  const used = new Set();
  const made = stretches.map((stretch, number) => {
    const reuse = pieces[number];
    const sameLayer = reuse === stretch.piece && !used.has(stretch.piece);
    if (sameLayer) used.add(stretch.piece);
    const copy = structuredClone(stretch.piece);
    copy.id = reuse ? reuse.id : uid();
    copy.name = number === 0 ? head.name : `${base}-${number + 1}`;
    copy.mediaStart = round(stretch.start);
    copy.mediaOffset = round(stretch.offset);
    copy.mediaDuration = round(stretch.duration);
    delete copy.playbackWindows;
    if (freeze !== undefined || copy.type === "video") {
      const mode = freeze ?? (copy.type === "video" ? "both" : "none");
      const first = number === 0 && FREEZE_KEEPS.first.includes(mode);
      const lastOne = number === stretches.length - 1 && FREEZE_KEEPS.last.includes(mode);
      copy.mediaFreeze = first && lastOne ? "both" : first ? "first" : lastOne ? "last" : "none";
    }
    let animations = (copy.animations ?? []).filter((animation) => !isJoin(animation));
    // A cut gives every piece the same animations; keep each one once, and a piece's own (a Duck).
    const key = ({ id, ...rest }) => JSON.stringify(rest);
    const seen = new Set(animations.map(key));
    for (const other of stretch.also ?? []) {
      for (const animation of other.animations ?? []) {
        if (isJoin(animation) || seen.has(key(animation))) continue;
        seen.add(key(animation));
        animations.push(animation);
      }
    }
    animations = map ? rippleAnimations(animations, map) : animations;
    if (!sameLayer) animations = animations.map((animation) => ({ ...structuredClone(animation), id: uid() }));
    copy.animations = animations;
    // A video piece after the first morphs in from the one before it (morphCut.js); 0 keeps the cut.
    delete copy.morphIn;
    if (copy.type === "video" && number > 0) copy.morphIn = morph;
    return copy;
  });
  // The fades at each join (in after the first piece starts, out before the last ends).
  for (const [number, piece] of made.entries()) {
    const end = piece.mediaStart + piece.mediaDuration;
    const fade = Math.min(JOIN_FADE, piece.mediaDuration / 3);
    const joins = [];
    if (number > 0) joins.push({ id: uid(), name: JOIN_NAMES.in, kind: "custom", easing: "linear", start: round(piece.mediaStart), duration: round(fade), from: { volume: 0 }, to: { volume: round(volumeAt(piece, piece.mediaStart + fade)) } });
    if (number < made.length - 1) joins.push({ id: uid(), name: JOIN_NAMES.out, kind: "custom", easing: "linear", start: round(end - fade), duration: round(fade), from: { volume: round(volumeAt(piece, end - fade)) }, to: { volume: 0 } });
    piece.animations = [...piece.animations, ...joins];
  }
  return made;
}

/**
 * Ripple: everything in the scene but the voice's pieces moves by `map` (old scene time -> new):
 * other layers' animations and Play, the background, assertions, cues, rhythm and the scene's
 * length. Returns what moved, for the receipt.
 */
function rippleScene(document, scene, pieces, map) {
  const movedLayers = new Set();
  for (const item of scene.layers) {
    if (pieces.includes(item)) continue;
    const before = JSON.stringify([item.animations, item.mediaStart, item.componentStart, item.playbackWindows]);
    item.animations = rippleAnimations(item.animations, map);
    if (item.type === "component" && typeof item.componentStart === "number") item.componentStart = map(item.componentStart);
    if (hasMediaPlay(item) && typeof item.mediaStart === "number") item.mediaStart = map(item.mediaStart);
    if (Array.isArray(item.playbackWindows)) item.playbackWindows = item.playbackWindows.map((window) => ({ ...window, start: map(window.start), end: map(window.end) }));
    if (before !== JSON.stringify([item.animations, item.mediaStart, item.componentStart, item.playbackWindows])) movedLayers.add(item.name);
  }
  const background = JSON.stringify(scene.backgroundAnimations ?? []);
  scene.backgroundAnimations = rippleAnimations(scene.backgroundAnimations, map);
  const backgroundMoved = background !== JSON.stringify(scene.backgroundAnimations ?? []);
  if (scene.assertions) scene.assertions = scene.assertions.map((assertion) => (typeof assertion.time === "number" ? { ...assertion, time: map(assertion.time) } : assertion));
  let cuesMoved = 0;
  if (document.cues?.length) {
    document.cues = document.cues.map((cue) => {
      const time = map(cue.time);
      if (time !== cue.time) cuesMoved += 1;
      return time === cue.time ? cue : { ...cue, time };
    }).sort((a, b) => a.time - b.time);
    if (document.rhythm) document.rhythm = { ...document.rhythm, offset: map(document.rhythm.offset) };
  }
  if (scene.rests) scene.rests = scene.rests.map((rest) => ({ ...rest, at: map(rest.at), until: map(rest.until) })).filter((rest) => rest.until > rest.at);
  const length = scene.duration;
  scene.duration = Math.max(0.1, map(scene.duration));
  if (scene.template) scene.template = { ...scene.template, length: scene.duration };
  if (scene.composition) scene.composition = { ...scene.composition, duration: scene.duration };
  const others = `${movedLayers.size} other layer${movedLayers.size === 1 ? "" : "s"}, ${backgroundMoved ? "the background, " : ""}${cuesMoved} cue${cuesMoved === 1 ? "" : "s"}`;
  return { scene: `${length}s → ${scene.duration}s`, others };
}

/**
 * shift {at, by, scene?}: a ripple insert. Everything that starts at or after `at` (layer Play
 * times, animations, cues, the rhythm, rests, assertions) moves `by` seconds and the scene grows
 * or shrinks by `by`; an animation running across `at` stretches over the new time. Beat cues stay
 * with a sound that does not move. A negative `by` takes out the seconds before `at`, refused when
 * something starts or ends inside them. Changes `document`; returns the receipt.
 */
export function shiftScene(document, scene, at, by) {
  if (!(at >= 0 && at <= scene.duration)) throw new Error(`shift at ${at} s is outside the scene (0 to ${scene.duration} s).`);
  if (!Number.isFinite(by) || by === 0) throw new Error("shift needs by: seconds to insert (positive) or take out (negative), not 0.");
  const gapStart = round(at + by);
  if (gapStart < 0) throw new Error(`shift by ${by} s at ${at} s would take out time before the scene starts; the most is ${-at} s.`);
  if (by < 0) {
    const inside = (time) => typeof time === "number" && time > gapStart + 1e-6 && time < at - 1e-6;
    const blockers = [];
    for (const item of scene.layers) {
      const times = [];
      for (const animation of item.animations ?? []) if (typeof animation?.start === "number") times.push(animation.start, animation.start + (animation.duration ?? 0));
      if (hasMediaPlay(item) && typeof item.mediaStart === "number") {
        times.push(item.mediaStart);
        const range = mediaPlaybackRange(item, scene.duration);
        if (range && Number.isFinite(range.end) && range.end < scene.duration - 1e-6) times.push(range.end);
      }
      if (times.some(inside)) blockers.push(`"${item.name}"`);
    }
    const cues = (document.cues ?? []).filter((cue) => inside(cue.time)).map((cue) => `cue "${cue.name ?? cue.kind}"`);
    const all = [...blockers, ...cues];
    if (all.length) throw new Error(`shift by ${by} s would take out ${gapStart} to ${at} s, but ${all.slice(0, 5).join(", ")}${all.length > 5 ? ` and ${all.length - 5} more` : ""} start${all.length === 1 ? "s" : ""} or end${all.length === 1 ? "s" : ""} there, so they would overlap. Move or trim ${all.length === 1 ? "it" : "them"} first, or take out less.`);
  }
  const map = (time) => round(time >= at - 1e-6 ? time + by : time);
  // Beat cues belong to their sound: when a sound that stays put plays over all of them, they stay.
  const beats = (document.cues ?? []).filter((cue) => MUSIC_CUE_KINDS.includes(cue.kind));
  const staying = beats.length > 0 && scene.layers.some((item) => (item.type === "audio" || item.type === "video") && item.src && (item.mediaStart ?? 0) < at - 1e-6
    && beats.every((cue) => { const range = mediaPlaybackRange(item, scene.duration); return range && cue.time >= range.start - 1e-6 && cue.time <= range.end + 1e-6; }));
  const rhythm = document.rhythm;
  if (staying) document.cues = document.cues.filter((cue) => !beats.includes(cue));
  const across = scene.layers.filter((item) => hasMediaPlay(item) && (item.mediaStart ?? 0) < at - 1e-6 && (mediaPlaybackRange(item, scene.duration)?.end ?? 0) > at + 1e-6).map((item) => `"${item.name}"`);
  const moved = rippleScene(document, scene, [], map);
  if (staying) {
    document.cues = [...document.cues, ...beats].sort((a, b) => a.time - b.time);
    if (rhythm) document.rhythm = rhythm;
  }
  return {
    shift: `${by > 0 ? "+" : ""}${by} s from ${at} s${by < 0 ? ` (took out ${gapStart} to ${at} s)` : ""}`, scene: moved.scene, moved: moved.others,
    ...(staying ? { beats: "beat cues stayed with their sound" } : {}),
    ...(across.length ? { playing: `${across.slice(0, 4).join(", ")} play${across.length === 1 ? "s" : ""} across ${at} s and keep${across.length === 1 ? "s" : ""} playing through the shift` } : {}),
  };
}

/** The old pieces go; the new ones take the first one's place. */
function replacePieces(scene, pieces, made) {
  const at = scene.layers.indexOf(pieces[0]);
  scene.layers = scene.layers.filter((item) => !pieces.includes(item));
  scene.layers.splice(Math.min(at, scene.layers.length), 0, ...made);
}

const captionNote = (document, scene, name) => ((scene.layers.some((item) => item.role === "caption") || (document.cues ?? []).some((cue) => cue.kind === "word" || cue.kind === "line"))
  ? { captions: `captions made before this change no longer match the voice: run add_captions {speech:"${name}"} again` }
  : {});
const RIPPLE_FALSE = "ripple:false: only the voice moved; other layers, cues and the scene length kept their times";

/** Applies cut_speech {sceneId, layerId, words?, spans?, pauses?, restore?, ripple?, transcript}. Returns the receipt. */
export function applyCutSpeech(document, operation) {
  const type = "cut_speech";
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  const layer = scene.layers.find((item) => item.id === operation.layerId);
  const pieces = checkSpeechLayer(scene, layer, type);
  const transcript = checkTranscript(operation.transcript, type);
  if (operation.ripple !== undefined && typeof operation.ripple !== "boolean") speechFail(type, "ripple must be true or false.");
  const morph = morphOf(operation.morph, pieces, type);
  if (operation.restore !== undefined) {
    if (operation.words !== undefined || operation.spans !== undefined || operation.pauses !== undefined) speechFail(type, "restore puts cut words back; send it in its own cut_speech, without words, spans or pauses.");
    return restoreSpeech(document, scene, pieces, transcript, operation.restore, operation.ripple ?? pieces[0].cutRipple !== false, morph);
  }
  if (operation.words === undefined && operation.spans === undefined && operation.pauses === undefined)
    speechFail(type, "give words (transcript indices from inspect speech:<layer>), spans [{from, to}] in scene seconds, pauses (a pace: natural, tight or fast; or the longest pause to keep, in seconds), or restore (indices to put back, or \"all\").");
  const ripple = operation.ripple !== false;
  const words = speechWords(scene, pieces, transcript);
  const head = pieces[0];
  const cuts = [];
  if (operation.words !== undefined) {
    if (!Array.isArray(operation.words) || !operation.words.length || operation.words.length > 5000) speechFail(type, "words must be a list of transcript indices (whole numbers from inspect speech:<layer>).");
    const byIndex = new Map();
    for (const word of words) byIndex.set(word.index, [...(byIndex.get(word.index) ?? []), word]);
    const missing = operation.words.filter((index) => !byIndex.has(index));
    if (missing.length) {
      const bad = missing.filter((index) => !Number.isInteger(index));
      if (bad.length) speechFail(type, `words are transcript indices (whole numbers), not ${JSON.stringify(bad[0])}.`);
      speechFail(type, `word${missing.length > 1 ? "s" : ""} ${missing.slice(0, 8).join(", ")} ${missing.length > 1 ? "do" : "does"} not play in "${head.name}" (already cut, or outside the transcript's 0\u2013${transcript.words.length - 1}); inspect speech:${head.name} lists the words that play.`);
    }
    for (const index of new Set(operation.words)) {
      for (const word of byIndex.get(index)) {
        const range = mediaPlaybackRange(word.piece, scene.duration);
        // To the quiet point before the next word in the file (or after the last word), inside this piece.
        const nextFile = transcript.words[index + 1]?.cut ?? transcript.tail ?? transcript.words[index].end;
        const end = Math.min(range.end, range.start + (nextFile - range.offset));
        cuts.push({ start: word.cut, end: Math.max(end, word.end) });
      }
    }
  }
  if (operation.spans !== undefined) {
    if (!Array.isArray(operation.spans) || !operation.spans.length || operation.spans.length > 1000) speechFail(type, "spans must be a list of {from, to} in scene seconds.");
    for (const item of operation.spans) {
      if (!item || typeof item.from !== "number" || typeof item.to !== "number" || !(item.to > item.from) || item.from < 0)
        speechFail(type, `each span is {from, to} in scene seconds with to after from, not ${JSON.stringify(item)}.`);
      cuts.push({ start: Math.max(0, item.from), end: Math.min(scene.duration, item.to) });
    }
  }
  let shortened = 0;
  if (operation.pauses !== undefined) {
    const pace = typeof operation.pauses === "string" ? PAUSE_PACES[operation.pauses] : null;
    if (typeof operation.pauses === "string" && !pace) speechFail(type, `pauses is a pace (${Object.keys(PAUSE_PACES).join(", ")}) or the longest pause to keep in seconds, not "${operation.pauses}".`);
    if (!pace && (typeof operation.pauses !== "number" || !(operation.pauses >= 0.05) || operation.pauses > 10)) speechFail(type, `pauses is a pace (${Object.keys(PAUSE_PACES).join(", ")}) or the longest pause to keep between words, in seconds (0.05 to 10), for example 0.4.`);
    const extra = pace ? pauseCuts(words, merged(cuts), pace.keep, pace.over) : pauseCuts(words, merged(cuts), operation.pauses);
    shortened = new Set(extra.map((cut) => words.findIndex((word) => word.start >= cut.end - 1e-6))).size;
    cuts.push(...extra);
  }
  const removed = merged(cuts.map((cut) => ({ start: Math.max(0, cut.start), end: Math.min(scene.duration, cut.end) })));
  const total = removed.reduce((sum, cut) => sum + cut.end - cut.start, 0);
  if (total < 0.001) speechFail(type, "nothing to cut: the words or spans given are not played, and no pause is longer than pauses.");
  const map = (time) => round(time - removedBefore(removed, time));
  const removedWords = words.filter((word) => inIntervals(word.start, removed));

  // The new pieces: what each old piece plays, without the cuts, back to back.
  const stretches = [];
  for (const piece of pieces) {
    const range = mediaPlaybackRange(piece, scene.duration);
    if (!range) continue;
    for (const part of without(range.start, range.end, removed)) {
      if (part.end - part.start < 0.005) continue;
      // The voice always closes up; ripple decides whether everything else moves with it.
      stretches.push({ piece, start: map(part.start), duration: part.end - part.start, offset: range.offset + (part.start - range.start) });
    }
  }
  stretches.sort((a, b) => a.start - b.start);
  if (!stretches.length) speechFail(type, `that would cut all of "${head.name}"; delete the layer instead.`);
  const made = makePieces(pieces, stretches, ripple ? map : null, morph);
  rememberRipple(made, ripple);
  rememberCut(made, pieces, removedWords.map((word) => word.index), [], transcript);
  // Everything else after a cut moves earlier by the seconds cut before it.
  const rippled = ripple ? rippleScene(document, scene, pieces, map) : null;
  replacePieces(scene, pieces, made);
  const shifts = removed.slice(0, 8).map((cut) => `after ${map(cut.start)}s −${round(removedBefore(removed, cut.end))}s`);
  return {
    layer: head.name,
    removed: round(total),
    ...(removedWords.length ? { words: removedWords.length } : {}),
    ...(shortened ? { pauses: shortened } : {}),
    pieces: made.length,
    ...(rippled
      ? { scene: rippled.scene, moved: `${shifts.join(", ")}${removed.length > 8 ? ` (+${removed.length - 8} more cuts)` : ""}: ${rippled.others} moved earlier` }
      : { note: RIPPLE_FALSE }),
    ...morphNote(made),
    ...captionNote(document, scene, head.name),
  };
}

/**
 * The seconds of the morph cut at each join of a video voice (cut_speech `morph`): a number from
 * MORPH_MIN to MORPH_MAX, false for plain cuts, or by default what its pieces had (MORPH_DEFAULT
 * the first time). Audio voices have no picture: 0.
 */
function morphOf(value, pieces, type) {
  if (pieces[0].type !== "video") {
    if (value !== undefined && value !== false) speechFail(type, `morph needs a video voice; "${pieces[0].name}" is ${pieces[0].type}.`);
    return 0;
  }
  if (value === false) return 0;
  if (value === undefined) return pieces.slice(1).find((piece) => typeof piece.morphIn === "number")?.morphIn ?? MORPH_DEFAULT;
  if (typeof value !== "number" || !(value >= MORPH_MIN && value <= MORPH_MAX)) speechFail(type, `morph is the morph cut's length in seconds (${MORPH_MIN} to ${MORPH_MAX}, for example ${MORPH_DEFAULT}) or false for plain cuts.`);
  return round(value);
}

/** The receipt's line about the morph cuts at a video voice's joins. */
function morphNote(made) {
  const joins = made.filter((piece) => piece.morphIn > 0);
  if (!joins.length) return {};
  return { morph: `${joins[0].morphIn}s morph cut at ${joins.length} join${joins.length === 1 ? "" : "s"} (render only: a join between two different shots stays a cut; the live preview shows plain cuts); morph:false for plain cuts` };
}

/**
 * The voice's first piece keeps `cutRipple: false` while its last cut was made with ripple:false,
 * so restore moves the same things back (only the voice) unless it is given ripple itself.
 */
function rememberRipple(made, ripple) {
  for (const piece of made) delete piece.cutRipple;
  if (!ripple && made.length > 1) made[0].cutRipple = false;
}

/**
 * The voice's first piece keeps `cutWords`: the transcript indices cut_speech cut out, also those
 * at its ends (cut from the start or the end of the voice leaves no gap between pieces to find
 * them by). speech_cut does not count them as words the voice goes on saying. Those indices are
 * positions in one transcript, so it also keeps `heardWith`: the names whisper was told for that
 * transcript (none: the one made without names). The service reads that transcript for this
 * voice until every cut is restored (backend/speech/name-hint.mjs speechNamesFor).
 */
function rememberCut(made, pieces, added, restored, transcript) {
  const back = new Set(restored);
  const cut = [...new Set([...pieces.flatMap((piece) => piece.cutWords ?? []), ...added])].filter((index) => !back.has(index)).sort((a, b) => a - b);
  for (const piece of made) { delete piece.cutWords; delete piece.heardWith; }
  if (!cut.length) return;
  made[0].cutWords = cut;
  if (transcript.names?.length) made[0].heardWith = [...transcript.names];
}

/** What each piece plays, earliest first: {piece, start (scene), offset, fileEnd (file seconds)}. */
function pieceStretches(pieces, transcript) {
  return pieces.map((piece) => {
    const range = mediaPlaybackRange(piece, Infinity);
    if (!range) return null;
    const fileEnd = Number.isFinite(range.duration) ? range.offset + range.duration : Math.max(range.offset, transcript.duration ?? transcript.tail ?? 0);
    return { piece, start: range.start, offset: range.offset, fileEnd };
  }).filter(Boolean).sort((a, b) => a.start - b.start);
}

function cutIndicesFromStretches(stretches, transcript) {
  if (stretches.length < 2) return [];
  const from = Math.min(...stretches.map((stretch) => stretch.offset));
  const to = Math.max(...stretches.map((stretch) => stretch.fileEnd));
  return transcript.words.flatMap((word, index) => (word.start >= from - 1e-6 && word.start < to - 1e-6 && !inStretches(word.start, stretches) ? [index] : []));
}

/** The transcript indices cut_speech cut out of a voice that no piece plays now. */
export function cutWordsOf(pieces, transcript) {
  const stretches = pieceStretches(pieces, transcript);
  const cut = new Set([...pieces.flatMap((piece) => piece.cutWords ?? []), ...cutIndicesFromStretches(stretches, transcript)]);
  return new Set([...cut].filter((index) => transcript.words[index] && !inStretches(transcript.words[index].start, stretches)));
}

/**
 * The transcript indices cut out of a voice: words between the first and last file second its
 * pieces play that no piece plays (what restore:"all" puts back).
 */
export function cutSpeechIndices(pieces, transcript) {
  return cutIndicesFromStretches(pieceStretches(pieces, transcript), transcript);
}

/**
 * cut_speech {restore}: puts cut words back. restore is a list of transcript indices or "all"
 * (every gap between the pieces). An index before the first or after the last word played (cut
 * there, or trimmed off by Play) extends the voice to it. Each word comes back from the quiet point before it to the one
 * before the next word, at the join where it was cut; pieces that now play on from each other
 * become one again, and their join fades go. ripple moves everything after later by the time put
 * back (ripple false moves only the voice).
 */
function restoreSpeech(document, scene, pieces, transcript, restore, ripple, morph = 0) {
  const type = "cut_speech";
  const head = pieces[0];
  const stretches = pieceStretches(pieces, transcript);
  if (!stretches.length) speechFail(type, `"${head.name}" plays nothing in this scene.`);
  const played = merged(stretches.map((stretch) => ({ start: stretch.offset, end: stretch.fileEnd })));
  const wanted = [];
  let restoredWords = [];
  if (restore === "all") {
    restoredWords = cutIndicesFromStretches(stretches, transcript);
    for (let i = 1; i < played.length; i += 1) wanted.push({ start: played[i - 1].end, end: played[i].start });
    if (!wanted.length) speechFail(type, `nothing to restore: "${head.name}" is one piece with no cut in it.`);
  } else {
    if (!Array.isArray(restore) || !restore.length || restore.length > 5000) speechFail(type, 'restore is a list of transcript indices to put back (cut words; inspect speech:<layer> lists them) or "all".');
    const bad = restore.find((index) => !Number.isInteger(index) || index < 0 || index >= transcript.words.length);
    if (bad !== undefined) speechFail(type, `restore takes transcript indices (whole numbers 0\u2013${transcript.words.length - 1}), not ${JSON.stringify(bad)}.`);
    const playing = restore.filter((index) => inIntervals(transcript.words[index].start, played));
    if (playing.length) speechFail(type, `word${playing.length > 1 ? "s" : ""} ${playing.slice(0, 8).join(", ")} already play${playing.length > 1 ? "" : "s"} in "${head.name}"; restore only words that do not play (inspect speech:${head.name} lists the cut ones).`);
    restoredWords = [...new Set(restore)].sort((a, b) => a - b);
    for (const index of restoredWords) {
      const word = transcript.words[index];
      const next = transcript.words[index + 1]?.cut ?? transcript.tail ?? word.end;
      wanted.push({ start: word.cut ?? word.start, end: Math.max(next, word.end) });
    }
  }
  // Only the file seconds no piece plays yet.
  const parts = merged(wanted).flatMap((item) => without(item.start, item.end, played)).filter((part) => part.end - part.start >= 0.005);
  if (!parts.length) speechFail(type, "nothing to restore: those words already play.");
  // Each part goes in where the file reaches it: after the piece that plays the file just before it.
  const additions = parts.map((part) => {
    const before = stretches.filter((stretch) => stretch.fileEnd <= part.start + 1e-6).sort((a, b) => b.fileEnd - a.fileEnd)[0];
    const point = before ? before.start + (before.fileEnd - before.offset) : stretches[0].start;
    return { piece: before?.piece ?? head, point: round(point), offset: part.start, duration: part.end - part.start };
  });
  const map = (time) => round(time + additions.filter((item) => item.point <= time + 1e-6).reduce((sum, item) => sum + item.duration, 0));
  const all = [
    ...stretches.map((stretch) => ({ piece: stretch.piece, start: map(stretch.start), offset: stretch.offset, duration: stretch.fileEnd - stretch.offset })),
    ...additions.map((item) => ({
      piece: item.piece, offset: item.offset, duration: item.duration,
      start: item.point + additions.filter((other) => other.point < item.point - 1e-6 || (Math.abs(other.point - item.point) <= 1e-6 && other.offset < item.offset)).reduce((sum, other) => sum + other.duration, 0),
    })),
  ].sort((a, b) => a.start - b.start || a.offset - b.offset);
  // Stretches that play on from each other (in the file and on the scene) are one piece.
  const joined = [];
  for (const stretch of all) {
    const last = joined.at(-1);
    if (last && Math.abs(last.offset + last.duration - stretch.offset) < 2e-3 && Math.abs(last.start + last.duration - stretch.start) < 2e-3) {
      last.duration = stretch.offset + stretch.duration - last.offset;
      if (stretch.piece !== last.piece) last.also = [...(last.also ?? []), stretch.piece];
    } else joined.push({ ...stretch });
  }
  const made = makePieces(pieces, joined, ripple ? map : null, morph);
  rememberRipple(made, pieces[0].cutRipple !== false);
  rememberCut(made, pieces, [], restoredWords, transcript);
  const rippled = ripple ? rippleScene(document, scene, pieces, map) : null;
  replacePieces(scene, pieces, made);
  const total = additions.reduce((sum, item) => sum + item.duration, 0);
  const shifts = additions.slice(0, 8).map((item) => `after ${item.point}s +${round(item.duration)}s`);
  return {
    layer: head.name,
    restored: round(total),
    words: restoredWords.length,
    pieces: made.length,
    ...(rippled
      ? { scene: rippled.scene, moved: `${shifts.join(", ")}${additions.length > 8 ? ` (+${additions.length - 8} more)` : ""}: ${rippled.others} moved later` }
      : { note: RIPPLE_FALSE }),
    ...morphNote(made),
    ...captionNote(document, scene, head.name),
  };
}
