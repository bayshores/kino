// keep_line: one spoken line of a clip stays in the edit. The rest of that layer's sound is
// silenced, a small subtitle shows the line, and the music dips under it.
//
//   keep_line {sceneId, layerId, line? | from?, to? | sound?, text?, subtitle?, look?, name?, duckId?, duckNone?, dip?, dropout?, wait?, transcript?, levels?, beats?}
//
//   line      the words to keep, found in the clip's transcript as add_captions {speech} reads it
//   from, to  or a stretch in scene seconds (works with no transcript, for speech in another language)
//   sound     or a non-speech sound the clip readout lists ("laugh" finds laughter): the loudest match
//             of operation.events (put in by the agent service), kept at its own level, no subtitle
//   text      the subtitle's words instead of the transcript's (a fix, or a translation); shown over
//             the whole line. kino does not refuse a text that differs from what it heard in the
//             stretch: the receipt says what it heard next to what was typed (notes, heard)
//   subtitle  false: no subtitle. look: add_captions look (default "subtitle"); name: its group
//   duckId    the music layer (default: the audio layer named music or song, else the only other one);
//             duckNone: no dip. dip: the music's volume under the line. Default, with both files
//             measured (levels, put in by the agent service): the line is leveled against the music
//             in the 2 s around it (voiceLevel on the layer, read by the export) and the dip holds the
//             mix under the line at that music's level (mixLevels.js lineOverMusic); unmeasured, 0.7
//             of the music's volume (about 3 dB) and the line at -16 LUFS. The release ends on the
//             song's next beat (beats {layerId: beat analysis}, put in by the agent service).
//   dropout   true: the music leaves for the line and hits back on the next downbeat within wait
//             (default half a bar), else the next beat. Also the default
//             (no dip, no dropout) for a line the +12 dB lift cannot bring to the music: a dip would
//             dig a hole it cannot fill; the note gives the shortfall and the dip that holds the mix.
//   wait      0 to 4 s: how long the music may stay out for the downbeat (with dropout)
// The receipt's mix {line, around, under, change} (LUFS, LU) says the total under the line next to
// the 2 s around, for any dip, given or default: a fact, never a refusal.
//
// line matches leniently: case, punctuation and apostrophes ("cant" is "can't"), a repeat said more
// or fewer times ("I can't, I can't" finds "I can't, I can't, I can't"), a last word typed short,
// and the first words of a longer typed line (a note says which words were kept). A miss lists
// the lines heard in that layer.
//
// It is built from what exists: speechWords and captionWordsFromSpeech (the words), add_captions
// (the subtitle) and duck_audio (the dip). The silence is two Volume animations per line, "Line up"
// and "Line down" (and "Line mute" from the scene's start), at the layer's own volume. Another
// keep_line on the same layer keeps both lines: it reads the first from those animations.
import { uid } from "./model.js";
import { mediaPlaybackRange, mediaSoundTime } from "./playback.js";
import { applyAddCaptions } from "./captionLayers.js";
import { RAMP_MIN } from "./audioDucking.js";
import { captionWordsFromSpeech, checkSpeechLayer, speechPieces, speechWords, withoutGluedTag } from "./speech.js";
import { LINE_SURE, LOW_CONFIDENCE, SOUND_SURE, soundMoments } from "./speech.js";
import { hiddenRanges } from "./visibilityOps.js";
import { BED_VOLUME, EVEN_RAMP, GAIN_STAGE_MAX_DB, LINE_EVEN_LU, leveledVoice, lineEvening, loudnessOver, noiseUnder } from "./mixLevels.js";
import { round } from "./numbers.js";
import { applyLevelShift, attachAndRefreshReceipts, lowerKeptLine, mixLineWithMusic, signed } from "./keepLineMix.js";

export { lowerKeptLine };

// A sound kept by keep_line {sound} (not a line: never leveled) fades with "Sound up" and "Sound down",
// so a layer that keeps a line and a sound keeps both levels (the export levels only the lines).
// "Line level" ramps even the line's own loud and quiet words (mixLevels.js lineEvening).
export const LINE_NAMES = Object.freeze({ mute: "Line mute", up: "Line up", down: "Line down", soundUp: "Sound up", soundDown: "Sound down", level: "Line level" });
// The music's volume under the line, as a share of its own volume. 0.7 is about 3 dB down. It was
// 0.5 (6 dB): a director keeping lines over a song's drop reported the song sank to 0.4 and raised
// it to dip 0.8 by hand to keep the drop's energy.
// 0.7 sits between the two; a guess, so dip sets it per call.
export const DEFAULT_DIP = 0.7;
// The fade up starts this long before the first word (the breath), the fade down after the last.
const UP_PAD = 0.08;
const DOWN_PAD = 0.12;
const SHORTEST = 0.001;
const MUSIC_NAME = /music|song|track|score/i;
const isLineMark = (animation) => Object.values(LINE_NAMES).includes(animation?.name);

function fail(message) {
  throw new Error(`keep_line: ${message}`);
}

// A word as a match key: lower case, letters and digits only (apostrophes, curly or straight, go too).
const matchKey = (text) => String(text).toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");

// Tokens with an immediate repeat of the 1 to 4 tokens before it folded in: [{key, from, to}],
// from/to the indices of the first and last original token it covers.
function folded(keys) {
  const out = [];
  for (let index = 0; index < keys.length; index += 1) {
    let size = 0;
    for (let n = Math.min(4, out.length); n >= 1 && !size; n -= 1)
      if (index + n <= keys.length && out.slice(-n).every((entry, offset) => entry.key === keys[index + offset])) size = n;
    if (size) { out.at(-1).to = index + size - 1; index += size - 1; }
    else out.push({ key: keys[index], from: index, to: index });
  }
  return out;
}

/**
 * The words of `line` in `words` ([{text, start, end}], scene seconds), matched leniently:
 * {words: [{text, at, end}], note?} or null. Tried in order: the exact words; the last typed word
 * as a prefix (3+ letters) of the heard one; repeats folded on both sides; the longest run of the
 * typed line's first words (3 or more, at least half of them), with a note.
 */
export function findLine(words, line) {
  const wanted = String(line).split(/\s+/).map(matchKey).filter(Boolean);
  if (!wanted.length || !words.length) return null;
  const said = words.map((word) => matchKey(word.text));
  const span = (from, to) => words.slice(from, to + 1).map((word) => ({ text: word.text, at: word.start, end: word.end }));
  const same = (heard, typed, last) => heard === typed || (last && typed.length >= 3 && heard.startsWith(typed));
  const runIn = (keys, want, prefix = false) => {
    for (let index = 0; index + want.length <= keys.length; index += 1)
      if (want.every((key, offset) => same(keys[index + offset], key, prefix && offset === want.length - 1))) return index;
    return -1;
  };
  const exact = runIn(said, wanted);
  const at = exact >= 0 ? exact : runIn(said, wanted, true);
  if (at >= 0) return { words: span(at, at + wanted.length - 1) };
  const heardFold = folded(said);
  const wantedFold = folded(wanted).map((entry) => entry.key);
  const foldAt = runIn(heardFold.map((entry) => entry.key), wantedFold);
  if (foldAt >= 0) return { words: span(heardFold[foldAt].from, heardFold[foldAt + wantedFold.length - 1].to) };
  // A line typed without spaces (a language written without them, as look source prints it):
  // consecutive heard words joined.
  if (wanted.length === 1) {
    for (let from = 0; from < said.length; from += 1) {
      let joined = "";
      for (let to = from; to < said.length && joined.length < wanted[0].length; to += 1) {
        joined += said[to];
        if (to > from && joined === wanted[0]) return { words: span(from, to) };
      }
    }
  }
  for (let count = wanted.length - 1; count >= Math.max(3, Math.ceil(wanted.length / 2)); count -= 1) {
    const start = runIn(said, wanted.slice(0, count));
    if (start >= 0) {
      const found = span(start, start + count - 1);
      return { words: found, note: `kept the first ${count} of ${wanted.length} typed words, as heard: "${found.map((word) => word.text).join(" ")}"` };
    }
  }
  return null;
}

// The lines heard in `words` (split at a sentence end or a 0.6 s pause), for a miss: at most 4.
function heardLines(words) {
  const lines = [];
  let current = [];
  for (const [index, word] of words.entries()) {
    current.push(word);
    const next = words[index + 1];
    if (!next || /[.!?…]["')\]]*$/.test(word.text) || next.start - word.end >= 0.6) { lines.push(current); current = []; }
  }
  const shown = lines.slice(0, 4).map((line) => `"${line.map((word) => word.text).join(" ").replaceAll('"', "'")}" ${round(line[0].start, 1)}-${round(line.at(-1).end, 1)} s`);
  return `${shown.join(" · ")}${lines.length > 4 ? ` +${lines.length - 4} more` : ""}`;
}

// The stretches (scene seconds) an earlier keep_line left audible on the layer, from its animations:
// [{start, end, sound?}], sound: true for a kept sound (keep_line {sound}), played at its own level.
export function keptRanges(layer) {
  const ups = [LINE_NAMES.up, LINE_NAMES.soundUp], downs = [LINE_NAMES.down, LINE_NAMES.soundDown];
  const marks = (layer.animations ?? []).filter((animation) => ups.includes(animation.name) || downs.includes(animation.name)).sort((a, b) => a.start - b.start);
  const ranges = [];
  let open = null;
  for (const mark of marks) {
    if (ups.includes(mark.name)) open = { at: mark.start + mark.duration, sound: mark.name === LINE_NAMES.soundUp };
    else { ranges.push({ start: open?.at ?? 0, end: mark.start, ...(open ? (open.sound ? { sound: true } : {}) : mark.name === LINE_NAMES.soundDown ? { sound: true } : {}) }); open = null; }
  }
  if (open !== null) ranges.push({ start: open.at, end: Infinity, ...(open.sound ? { sound: true } : {}) });
  return ranges;
}

// Stretches closer than the fades join; a join of a line and a sound is a line (leveled).
function merged(ranges) {
  const out = [];
  for (const range of [...ranges].sort((a, b) => a.start - b.start)) {
    const last = out.at(-1);
    if (last && range.start - last.end < UP_PAD + DOWN_PAD + 0.05) {
      last.end = Math.max(last.end, range.end);
      if (!range.sound) delete last.sound;
    } else out.push({ ...range });
  }
  return out;
}

// Volume animations that play only `ranges` of the layer, at `volume`.
function silenceAround(ranges, volume, sceneDuration) {
  const added = [];
  const ramp = (name, start, end, from, to) => added.push({ id: uid(), name, kind: "custom", easing: "smooth", start: round(start), duration: Math.max(SHORTEST, round(end - start)), from: { volume: from }, to: { volume: to } });
  if (!ranges.length) ramp(LINE_NAMES.mute, 0, SHORTEST, volume, 0);
  for (const [index, range] of ranges.entries()) {
    const upStart = Math.max(0, range.start - UP_PAD);
    if (index === 0 && upStart > 0.002) ramp(LINE_NAMES.mute, 0, SHORTEST, volume, 0);
    if (upStart > 0.002) ramp(range.sound ? LINE_NAMES.soundUp : LINE_NAMES.up, upStart, range.start, 0, volume);
    if (Number.isFinite(range.end) && range.end + DOWN_PAD < sceneDuration - 0.002) ramp(range.sound ? LINE_NAMES.soundDown : LINE_NAMES.down, range.end, range.end + DOWN_PAD, volume, 0);
  }
  return added;
}

// Two frames at 30 fps: the gap a subtitle page leaves before the next one (captionPaging gapFrames).
const CAPTION_GAP = 2 / 30;

// The stretches [{start, end}] a layer shows in, with the eye and Show/Hide of it and every group over it.
function shownStretches(chain, duration) {
  if (chain.some((item) => item.visible === false)) return [];
  const hidden = chain.flatMap((item) => hiddenRanges(item.animations ?? [], duration)).sort((a, b) => a.start - b.start);
  const shown = [];
  let at = 0;
  for (const range of hidden) {
    if (range.start > at) shown.push({ start: at, end: range.start });
    at = Math.max(at, range.end);
  }
  if (at < duration) shown.push({ start: at, end: duration });
  return shown;
}

// The caption groups (top-level layers holding role "caption" texts) in the scene, for a kept line at
// [start, end]: [{name, group (a top-level group, which add_captions name replaces), starts (when its
// texts come on), over (its texts shown over the line: [{name, text}]), own (all of it comes on during the
// line: that line's subtitle, typed or made)}].
function captionGroups(scene, start, end) {
  const byId = new Map(scene.layers.map((item) => [item.id, item]));
  const groups = new Map();
  for (const text of scene.layers.filter((item) => item.type === "text" && item.role === "caption")) {
    const chain = [];
    for (let at = text; at && !chain.includes(at); at = at.parentId ? byId.get(at.parentId) : null) chain.push(at);
    const root = chain.at(-1);
    const group = groups.get(root.id) ?? { name: root.name, group: root.type === "group" && !root.parentId, starts: [], over: [] };
    groups.set(root.id, group);
    const shown = shownStretches(chain, scene.duration);
    group.starts.push(...shown.map((item) => item.start));
    if (shown.some((item) => item.start < end - 0.01 && item.end > start + 0.01))
      group.over.push({ name: text.name, text: String(text.text ?? "").replace(/\s+/g, " ").trim() });
  }
  return [...groups.values()].map((group) => ({ ...group, own: group.starts.length > 0 && group.starts.every((time) => time >= start - 0.05 && time <= end) }));
}

// The words of a text, lowercase letters and digits only: ["ill", "kill", "you"].
const wordsOf = (text) => String(text).toLowerCase().split(/\s+/).map((item) => item.replace(/[^\p{L}\p{N}]/gu, "")).filter(Boolean);

// The subtitles shown over the kept line whose words `said` are heard there: a group that all comes on
// during the line (that line's own subtitle, typed or made), or one whose texts over the line share at
// least half of the words heard (a caption track of this voice). Captions of other words (a credit,
// another voice's track) are not this line's subtitle. Each with the call that changes it: name replaces
// the line's own group; a page of a longer track gets update_layer on its text, so the rest stays.
function subtitlesOver(groups, said) {
  const heard = new Set(said.flatMap((item) => wordsOf(item.text)));
  return groups.filter((group) => group.over.length).filter((group) => {
    if (group.own) return true;
    const shared = new Set(group.over.flatMap((item) => wordsOf(item.text)).filter((item) => heard.has(item)));
    return heard.size > 0 && shared.size >= Math.ceil(heard.size / 2);
  }).map((group) => ({
    name: group.name,
    text: group.over.map((item) => item.text).join(" "),
    change: group.own && group.group ? `text:"<the words said>" with name:"${group.name}" replaces it`
      : `update_layer {layer:"${group.over[0].name}", properties:{text:"<the words said>"}} changes its words${group.own ? "" : `, the rest of ${group.name} stays`}`,
  }));
}

// The music layer to dip, or null with the reason.
function musicOf(scene, layer, operation) {
  if (operation.duckNone) return { reason: "duck is none" };
  if (operation.duckId !== undefined) {
    const found = scene.layers.find((item) => item.id === operation.duckId);
    if (!found) fail(`duck: layer ${operation.duckId} was not found in this scene.`);
    if (found.type !== "audio" && found.type !== "video") fail(`duck: "${found.name}" has no sound.`);
    if (found.id === layer.id) fail("duck: the music is another layer than the one with the line.");
    return { layer: found };
  }
  const sound = scene.layers.filter((item) => item.type === "audio" && item.id !== layer.id && item.src);
  const found = sound.find((item) => MUSIC_NAME.test(item.name)) ?? (sound.length === 1 ? sound[0] : null);
  return found ? { layer: found } : { reason: "no music layer found (name one in duck)" };
}

// The music is measured this long before and after the line (seconds): the 2 s the design names
//, the stretch a listener compares the line with.
const AROUND = 2;
// A release shorter than this sounds like a jump, so the next beat must be at least this far after
// the line (seconds; a guess). The old release was 0.8 s (audioDucking DUCK_FADES.up).
// 0.3 s, audioDucking RAMP_MIN: a 0.14 s release read as a 17.4 LU bed_jump.
const MIN_RELEASE = RAMP_MIN;
// With dropout the music comes back in this long, ending on the downbeat (a near cut without a click; a guess).
const HIT_IN = 0.03;
// Without beats, a section cue this close after the line (seconds) is where the music comes back (a guess:
// half a bar at 120 BPM, the default wait with beats).
const SECTION_REACH = 1;
// The loudness of a sound change is read over this long on each side (seconds): one momentary window.
const RISE_WINDOW = 0.4;
// The lowest bed (dB under the music's own level) between lines that share a music-out dip: a guess
// for where a bed is still heard (volume 0.01, the level kino counts as heard).
const BED_LOWEST = -40;

// The stretches kept by keep_line on every layer of the scene but the song: [{start, end, layer}].
function sceneLines(scene, song) {
  return scene.layers.filter((item) => !song.includes(item) && (item.animations ?? []).some(isLineMark))
    .flatMap((item) => keptRanges(item).filter((range) => Number.isFinite(range.end)).map((range) => ({ start: range.start, end: range.end, layer: item })));
}

// Words closer than this (seconds) are one run of speech: a word this soon after the layer stops goes on the line.
const RUN_GAP = 0.3;

/**
 * When the kept stretch ends where its piece stops playing and the transcript's words run on past
 * that (file seconds): {stops, words, wordEnd, longer, until} (scene seconds; `longer` the extra
 * seconds the piece plays to keep the last word, with the line's fade down), else null. A word that
 * began before the kept stretch spans all of it (a transcript that reads a long stretch as one piece
 * does not place where this line ends), and a word after the stop with no word ending near the stop
 * starts the next line: neither is named.
 */
function lineCutOff(plays, start, end, words) {
  if (!Array.isArray(words) || !words.length) return null;
  const entry = plays.find(({ play }) => play.start < end - 0.001 && end >= play.end - 0.05);
  if (!entry || entry.play.remapped) return null;
  const fileEnd = entry.play.offset + entry.play.duration;
  const fileStart = entry.play.offset + Math.max(0, start - entry.play.start);
  const sorted = words.filter((word) => Number.isFinite(word.start) && Number.isFinite(word.end)).sort((a, b) => a.start - b.start);
  const run = [];
  let reach = fileEnd;
  for (const word of sorted) {
    if (word.end <= fileEnd + 0.02) continue;
    if (word.start > reach + RUN_GAP) break;
    run.push(word);
    reach = Math.max(reach, word.end);
  }
  if (!run.length || run[0].start < fileStart - 0.02) return null;
  const spokenToStop = sorted.some((word) => word.start >= fileStart - 0.02 && word.end <= fileEnd + 0.02 && word.end >= fileEnd - RUN_GAP);
  if (run[0].start >= fileEnd && !spokenToStop) return null;
  const wordEnd = round(entry.play.end + (reach - fileEnd));
  return { layer: entry.piece.name, stops: round(entry.play.end), words: run.map((word) => String(word.text).trim()).join(" "), wordEnd, longer: round(reach - fileEnd + DOWN_PAD), until: round(wordEnd + DOWN_PAD) };
}

// keep_line {sound}: the classifier's events in the clip (operation.events, file seconds, put in by
// the agent service from soundEvents at SOUND_LISTED), as the layer plays them: [{label, sure, db,
// start, end}] in scene seconds, under 0.1 s played left out.
function playedSounds(scene, layer, events) {
  const played = [];
  for (const piece of checkSpeechLayer(scene, layer, "keep_line")) {
    const range = mediaPlaybackRange(piece, scene.duration);
    if (!range) continue;
    const fileEnd = range.offset + range.duration;
    for (const event of events) {
      const from = Math.max(event.start, range.offset), to = Math.min(event.end, fileEnd);
      if (to - from >= 0.1) played.push({ ...event, start: round(range.start + from - range.offset), end: round(range.start + to - range.offset) });
    }
  }
  return played;
}

// "laugh" finds laughter and belly_laugh, "walking" person_walking: the whole label or the start of one of its words.
const soundMatches = (label, key) => matchKey(label) === key || String(label).split(/[_\s]+/).some((word) => matchKey(word).startsWith(key));
const soundName = (event) => `${String(event.label).replaceAll("_", " ")} ${round(event.start, 1)}-${round(event.end, 1)} s`;

/** The sound keep_line {sound} keeps: the loudest match ({label, sure, db, start, end, note?}). */
function keptSound(scene, layer, operation) {
  const key = typeof operation.sound === "string" ? matchKey(operation.sound) : "";
  if (!key) fail('sound is a sound the clip readout lists, for example "laughter".');
  if (!Array.isArray(operation.events)) fail(`${layer.name}'s sounds are not measured here (${operation.eventsWhy ?? "no sound classifier on this computer"}); give from and to.`);
  const played = playedSounds(scene, layer, operation.events);
  // Sure events first (SOUND_SURE); else any the classifier listed, and the note says how sure.
  const sure = played.filter((event) => event.sure >= SOUND_SURE);
  const found = sure.filter((event) => soundMatches(event.label, key));
  const matches = found.length ? found : played.filter((event) => soundMatches(event.label, key));
  if (!matches.length) {
    // As the readout names them (soundMoments): several names of one moment take one place.
    const heard = soundMoments(sure.length ? sure : played);
    fail(`no "${operation.sound}" heard where ${layer.name} plays. ${heard.length ? `Heard there: ${heard.slice(0, 4).map((moment) => `${moment.name} ${round(moment.start, 1)}-${round(moment.end, 1)} s`).join(", ")}${heard.length > 4 ? ", …" : ""}. Give one of those, or from and to.` : "No sound was classified there; give from and to."}`);
  }
  const [best, ...others] = [...matches].sort((a, b) => b.db - a.db);
  const notes = [];
  if (!found.length) notes.push(`the classifier was ${best.sure} sure of ${best.label} (under ${SOUND_SURE}): listen before you keep it`);
  if (others.length) notes.push(`also heard ${others.slice(0, 2).map(soundName).join(", ")}; from/to keeps that one`);
  return { label: best.label, sure: best.sure, db: best.db, start: best.start, end: best.end, ...(notes.length ? { note: notes.join("; ") } : {}) };
}

/**
 * keep_line evens the line's own loud and quiet words toward its median word (mixLevels.js
 * lineEvening, measured on the clip's curve): "Line level" Volume ramps of EVEN_RAMP s on the owner
 * piece, and a leveled line's voiceLevel moves by the shift so the line as a whole stays where it was
 * set. Returns {median, spread, places: [[start, end, dB]] (scene s)} or null (fewer than 3 measured words).
 * A clip played as a bed (volume under BED_VOLUME: the export does not level it) is evened only when
 * `forced` (even:true): its words are measured and `bed` gives how many places it would even.
 */
function evenLine(scene, owner, said, start, end, curve, forced) {
  const { piece, play, volume } = owner;
  const inPiece = said.filter((word) => word.start >= play.start - 0.001 && word.end <= play.end + 0.001 && word.end > word.start);
  if (!curve || inPiece.length < 3) return null;
  const shift = inPiece[0].start - mediaSoundTime(piece, inPiece[0].start);
  const evening = lineEvening(curve, inPiece.map((word) => ({ start: mediaSoundTime(piece, word.start), end: mediaSoundTime(piece, word.end) })));
  if (!evening) return null;
  if (!forced && !leveledVoice({ volume })) return { median: evening.median, spread: evening.spread, places: [], bed: evening.places.length };
  const ranges = keptRanges(piece);
  const opens = ranges.some((range) => Math.abs(range.start - start) < 0.002);
  const closes = ranges.some((range) => Math.abs(range.end - end) < 0.002) && end + DOWN_PAD < scene.duration - 0.002;
  const ramp = (from, to, a, b) => piece.animations.push({ id: uid(), name: LINE_NAMES.level, kind: "custom", easing: "smooth", start: round(from), duration: Math.max(SHORTEST, round(to - from)), from: { volume: a }, to: { volume: b } });
  const places = [];
  for (const place of evening.places) {
    const [from, to] = [round(place.start + shift), round(place.end + shift)];
    const level = round(volume * 10 ** (place.db / 20), 3);
    // A word at the line's start rises from silence to its own level in the Line up's time (the ramp starts just after it, so it wins).
    if (opens && from - EVEN_RAMP / 2 <= start + 0.001) ramp(Math.max(0, start - UP_PAD) + 0.001, start, 0, level);
    else ramp(from - EVEN_RAMP / 2, from + EVEN_RAMP / 2, volume, level);
    if (closes && to + EVEN_RAMP / 2 >= end - 0.001) ramp(end + 0.001, end + DOWN_PAD, level, 0);
    else if (to + EVEN_RAMP / 2 < end - 0.001 || !closes) ramp(to - EVEN_RAMP / 2, to + EVEN_RAMP / 2, level, volume);
    places.push([from, to, place.db]);
  }
  // The export levels the line from its raw curve: the target moves by the shift so the line's loudness stays.
  // A gain stage (voiceLift) may sit over 0 LUFS before a volume under 1, and grows by a raised target.
  const lifted = Number.isFinite(piece.voiceLift);
  if (places.length && Number.isFinite(piece.voiceLevel)) piece.voiceLevel = round(Math.max(-60, Math.min(lifted ? GAIN_STAGE_MAX_DB : 0, piece.voiceLevel - evening.shift)), 1);
  if (places.length && lifted && evening.shift < 0) piece.voiceLift = round(Math.min(60, piece.voiceLift - evening.shift), 1);
  return { median: evening.median, spread: evening.spread, places, shift: evening.shift };
}

const MIX_CONFIG = {
  around: AROUND,
  bedLowest: BED_LOWEST,
  defaultDip: DEFAULT_DIP,
  downPad: DOWN_PAD,
  hitIn: HIT_IN,
  minRelease: MIN_RELEASE,
  riseWindow: RISE_WINDOW,
  sectionReach: SECTION_REACH,
  shortest: SHORTEST,
  sceneLines,
};

function validateKeepLineOp(scene, operation) {
  const layer = scene.layers.find((item) => item.id === operation.layerId);
  if (!layer) fail(`layer ${operation.layerId} was not found.`);
  if ((layer.type !== "audio" && layer.type !== "video") || !layer.src) fail(`"${layer.name}" is a ${layer.type} layer; give the audio or video layer that plays the clip.`);
  const timed = operation.from !== undefined || operation.to !== undefined;
  const bySound = operation.sound !== undefined;
  if (bySound && (operation.line !== undefined || timed)) fail("give one of sound (a sound the clip readout lists), line, or from and to.");
  if (operation.line !== undefined && timed) fail("give line (words said in the clip) or from and to (scene seconds), not both.");
  if (operation.line === undefined && !timed && !bySound) fail("give line (words said in the clip) or from and to (scene seconds).");
  if (operation.line !== undefined && (typeof operation.line !== "string" || !operation.line.trim())) fail("line is the words to keep, as said.");
  if (operation.level !== undefined && (typeof operation.level !== "number" || !(Math.abs(operation.level) <= 24))) fail("level is dB to add to this line's level, a number from -24 to 24 (level:3 is 3 dB louder).");
  if (operation.text !== undefined && (typeof operation.text !== "string" || !operation.text.trim())) fail("text is the subtitle's words, a string.");
  if (operation.dip !== undefined && (typeof operation.dip !== "number" || !(operation.dip >= 0 && operation.dip <= 1))) fail("dip is the music's volume under the line, a number from 0 to 1.");
  if (operation.dropout !== undefined && typeof operation.dropout !== "boolean") fail("dropout is true (the music leaves for the line and comes back on the next downbeat) or false.");
  if (operation.wait !== undefined && (typeof operation.wait !== "number" || !(operation.wait >= 0 && operation.wait <= 4))) fail("wait is how many seconds the music may stay out for the next downbeat, 0 to 4 (default half a bar; past it the music hits back on the next beat).");
  if (operation.lift !== undefined && typeof operation.lift !== "boolean" && operation.lift !== "gain") fail("lift is true (the song stays untouched and the line is lifted over it), \"gain\" (the same, past the lift cap by a gain stage on this line, the limiter after it) or false.");
  if (operation.even !== undefined && typeof operation.even !== "boolean") fail("even is true (the line's loud and quiet words come toward its median word) or false (kept as said).");
  // A voice cut into pieces (cut_speech) is one sound: the line may play on any piece, and every piece is silenced around it.
  const plays = speechPieces(scene, layer).map((piece) => ({ piece, play: mediaPlaybackRange(piece, scene.duration) })).filter((entry) => entry.play);
  if (!plays.length) fail(`"${layer.name}" does not play inside this scene.`);
  const range = { start: Math.min(...plays.map((entry) => entry.play.start)), end: Math.max(...plays.map((entry) => entry.play.end)) };
  return { layer, bySound, plays, range };
}

function resolveKeepLineSpan(scene, layer, operation, bySound, plays, range) {
  // The words the scene plays, as captions read them (none when the clip was not transcribed or has none).
  // A sound tag glued to a word ("see.(laughs)") is left out, as clipLines shows the line.
  const spoken = operation.transcript?.words?.length ? speechWords(scene, checkSpeechLayer(scene, layer, "keep_line"), operation.transcript) : [];
  // Each word keeps the transcript's probability (p), for the unsure-words note below.
  const heard = spoken.length
    ? captionWordsFromSpeech(spoken.map((word) => ({ ...word, text: withoutGluedTag(word.text) || word.text }))).words
      .map((word) => ({ ...word, p: spoken.find((item) => Math.abs(item.start - word.start) < 1e-6)?.p ?? 1 })) : [];
  let start;
  let end;
  let said;
  let lineNote = null;
  let sound = null;
  if (bySound) {
    sound = keptSound(scene, layer, operation);
    ({ start, end } = sound);
    said = [];
    if (sound.note) lineNote = sound.note;
  } else if (operation.line !== undefined) {
    if (!heard.length) fail(`"${layer.name}" has no words heard to find "${operation.line}" in; give from and to (scene seconds) and text instead.`);
    const match = findLine(heard, operation.line);
    if (!match) fail(`"${operation.line}" is not said in ${layer.name} in this scene. Heard there: ${heardLines(heard)}. Give one of those, or from and to (scene seconds) and text.`);
    const found = match.words;
    if (match.note) lineNote = match.note;
    start = found[0].at;
    end = found.at(-1).end;
    said = found.map((item) => ({ text: item.text, start: item.at, end: item.end, p: heard.find((word) => word.start === item.at)?.p ?? 1 }));
  } else {
    for (const key of ["from", "to"]) if (typeof operation[key] !== "number" || !Number.isFinite(operation[key])) fail(`${key} is seconds on the scene's clock, a number.`);
    start = Math.max(operation.from, range.start);
    end = Math.min(operation.to, range.end);
    if (!(end - start >= 0.1)) fail(`from ${operation.from} to ${operation.to} is under 0.1 s of what "${layer.name}" plays (${round(range.start)} to ${round(range.end)} s).`);
    said = heard.filter((item) => item.start >= start - 0.01 && item.start < end);
  }
  start = round(start);
  end = round(end);
  // The line runs on past where the layer stops playing (its Hide, duration or trim): the words cut off,
  // the last word's end and how much longer the layer plays to keep the whole line.
  const cutSaid = bySound ? null : lineCutOff(plays, start, end, operation.transcript?.words);
  return { start, end, said, lineNote, sound, cutSaid };
}

function applyKeepLineSubtitle(document, scene, operation, { start, end, said, sound, nextLine, notes, fonts }) {
  // What kino heard in the kept stretch, said next to the typed subtitle when they differ (one line, no refusal):
  // a typed text over audio heard as other words is how a wrong line gets kept.
  const heardText = said.map((item) => item.text).join(" ").trim();
  const differs = operation.text !== undefined && heardText && matchKey(heardText) !== matchKey(operation.text);
  if (differs) notes.push(`kino heard "${heardText.length > 80 ? `${heardText.slice(0, 80)}...` : heardText}" in that stretch; the subtitle shows your text "${operation.text.length > 80 ? `${operation.text.slice(0, 80)}...` : operation.text}"`);
  let subtitle = null;
  let standing = null;
  const name = operation.name ?? `line-at-${round(start, 1)}s`;
  // A subtitle already shown over the line (made by hand, or by an earlier keep_line with text) stays
  // when no words are given: the transcript's words would replace words someone chose.
  const titled = operation.subtitle !== false && !(sound && operation.text === undefined);
  const groups = titled ? captionGroups(scene, start, end) : [];
  const shownOver = subtitlesOver(groups, said);
  const asIs = operation.text === undefined && operation.name === undefined ? shownOver[0] : null;
  if (asIs) {
    standing = asIs;
    const quote = asIs.text.length > 60 ? `${asIs.text.slice(0, 60)}...` : asIs.text;
    notes.push(`the subtitle ${asIs.name} ("${quote}") already shows over this line, so it stays and no new one is made; ${asIs.change}`);
  } else if (titled) {
    const look = operation.look ?? "subtitle";
    const others = shownOver.filter((item) => item.name !== name);
    if (others.length) notes.push(`the subtitle ${others[0].name} ("${others[0].text.slice(0, 60)}") also shows over this line; ${others[0].change} instead`);
    // Captions of other words (another voice's track) on screen at the same time: named, left as they are.
    const track = groups.find((group) => group.over.length && group.group && group.name !== name && !shownOver.some((item) => item.name === group.name));
    if (track) notes.push(`the caption group ${track.name} ("${track.over.map((item) => item.text).join(" ").slice(0, 60)}", other words than heard here) also show over this line; subtitle:false keeps them alone`);
    // The next line or another subtitle that comes on after this line: this subtitle is down 2 frames before it.
    const nextOn = Math.min(nextLine, ...groups.filter((group) => group.name !== name).flatMap((group) => group.starts).filter((time) => time > end + 0.001));
    if (operation.text !== undefined) {
      // A page stays up long enough to read (20 characters a second, 5/6 s at least), past the line when it is short.
      const readEnd = Math.min(scene.duration, round(Math.max(end, start + Math.max(operation.text.length / 20, 5 / 6) + 0.02)));
      const into = readEnd > nextOn - CAPTION_GAP + 0.001 ? `, into what comes on at ${round(nextOn)} s (the next line or subtitle)` : "";
      if (readEnd > end) notes.push(`the subtitle stays up to ${readEnd} s so it can be read${into}`);
      subtitle = applyAddCaptions(document, { type: "add_captions", sceneId: scene.id, text: operation.text, format: "text", start, end: readEnd, look, name }, { fonts });
    } else if (said.length) {
      // The pages stay inside the kept stretch: past its end only through the line's fade down, and
      // not into the next kept line or subtitle; a page too short to read starts earlier instead (captionPaging pageWords).
      const until = round(Math.min(scene.duration, Math.max(end, Math.min(end + DOWN_PAD, nextOn - CAPTION_GAP))));
      subtitle = applyAddCaptions(document, { type: "add_captions", sceneId: scene.id, words: said, look, name }, { fonts, span: { start, end: until } });
      // Few or unsure words (the clip readout's own bar for a line: LINE_SURE, LOW_CONFIDENCE): the words used and how sure.
      const mean = said.reduce((sum, item) => sum + (item.p ?? 1), 0) / said.length;
      if (said.length < 2 || mean < LINE_SURE || said.some((item) => (item.p ?? 1) < LOW_CONFIDENCE)) {
        const shown = said.slice(0, 6).map((item) => `${item.text} p ${round(item.p ?? 1, 2)}`).join(", ");
        notes.push(`the subtitle shows ${said.length === 1 ? "the 1 word" : `the ${said.length} words`} the transcript heard there (${shown}${said.length > 6 ? ", ..." : ""}; a clip line needs 2 or more words at mean p ${LINE_SURE}); if the clip says other words, text:"<the words said>" puts them on the subtitle`);
      }
    } else {
      notes.push("no words were heard in that stretch, so there is no subtitle: give text (what is said) to add one");
    }
  }
  return { subtitle, standing, heardText, differs };
}

function buildKeepLineReceipt({ scene, layer, operation, owner, kept, levelsBefore, start, end, volume, ranges, said, sound, cutSaid, subtitle, standing, heardText, differs, music, mixResult, mix, levelSaid, even, notes }) {
  const { duck, gainSaid, waysSaid, bedSaid, dropSaid, chainSaid } = mixResult;
  // This line's level before and after the call, and any other line whose level moved with it.
  const pieceIds = new Set(kept.map((entry) => entry.piece.id));
  const levelNow = (item) => (Number.isFinite(item.voiceLevel) ? item.voiceLevel : null);
  const voiceLevelSaid = { before: levelsBefore.get(owner.piece.id) ?? null, after: levelNow(owner.piece) };
  const othersMoved = scene.layers.filter((item) => !pieceIds.has(item.id) && levelsBefore.has(item.id) && levelsBefore.get(item.id) !== levelNow(item));
  if (othersMoved.length) voiceLevelSaid.others = Object.fromEntries(othersMoved.map((item) => [item.name, [levelsBefore.get(item.id), levelNow(item)]]));
  // The clip's own sound under the words (its quietest tenth over the line, the readings mixLevels noiseUnder
  // takes): a found clip's score or room is inside the line's measured level, and its share says how much.
  const ownCurve = !sound ? operation.levels?.[owner.piece.id] : null;
  const ownSpan = [{ start: mediaSoundTime(owner.piece, start), end: mediaSoundTime(owner.piece, end) }];
  const ownLine = ownCurve ? loudnessOver(ownCurve, ownSpan) : null;
  const ownFloor = ownCurve ? noiseUnder(ownCurve, ownSpan) : null;
  const clipSound = Number.isFinite(ownLine) && Number.isFinite(ownFloor)
    ? { line: round(ownLine, 1), floor: ownFloor, under: round(ownLine - ownFloor, 1), share: Math.round(100 * 10 ** ((ownFloor - ownLine) / 10)) } : null;
  const text = operation.text ?? (said.length ? said.map((item) => item.text).join(" ") : null);
  const fileFrom = round(mediaSoundTime(owner.piece, Math.max(start, owner.play.start)));
  const fileTo = round(mediaSoundTime(owner.piece, Math.min(end, owner.play.end)));
  return {
    layer: layer.name,
    line: text,
    scene: [start, end],
    file: [fileFrom, fileTo],
    volume,
    ...(differs ? { heard: heardText } : {}),
    ...(sound ? { sound: { label: sound.label, sure: sound.sure, db: sound.db } } : {}),
    kept: ranges.length,
    subtitle: subtitle ? { name: subtitle.name, pages: subtitle.pages, look: subtitle.look ?? operation.look ?? "subtitle", at: [subtitle.first, subtitle.last] }
      : standing ? { name: standing.name, kept: true } : (operation.subtitle === false ? "off" : "none"),
    duck: duck ? { layer: duck.layer, to: duck.to, summary: duck.summary } : "none",
    ...(mix ? { mix } : {}),
    ...(gainSaid ? { gain: gainSaid } : {}),
    ...(levelSaid ? { level: levelSaid } : {}),
    ...(voiceLevelSaid.before !== null || voiceLevelSaid.after !== null || voiceLevelSaid.others ? { voiceLevel: voiceLevelSaid } : {}),
    ...(clipSound ? { clipSound } : {}),
    ...(cutSaid ? { cut: { ...cutSaid, note: `the line runs on past where ${cutSaid.layer} stops at ${cutSaid.stops} s: "${cutSaid.words.slice(0, 60)}" ends at ${cutSaid.wordEnd} s; ${cutSaid.layer} playing ${cutSaid.longer} s longer (to ${cutSaid.until} s, its Hide, duration or trim moved there) keeps the whole line` } } : {}),
    ...(waysSaid ?? {}),
    ...(bedSaid ? { bed: bedSaid } : {}),
    ...(chainSaid ? { dips: chainSaid } : {}),
    ...(dropSaid ? { drop: dropSaid } : {}),
    ...(even ? { even: { median: even.median, spread: even.spread, places: even.places } } : {}),
    summary: `kept ${sound ? `${sound.label.replaceAll("_", " ")} (${sound.db} dB) ` : text ? `"${text.length > 60 ? `${text.slice(0, 60)}...` : text}" ` : ""}of ${layer.name} at ${start}-${end} s (file ${fileFrom}-${fileTo} s), the rest of its sound silenced; ${subtitle ? `subtitle ${subtitle.name}` : standing ? `subtitle ${standing.name} kept as it was` : "no subtitle"}; ${duck ? duck.summary : "no music dip"}${mix ? `; mix under the ${sound ? "sound" : "line"} ${mix.under} vs ${mix.around} LUFS in the 2 s around (${signed(mix.change)} LU)` : ""}`,
    ...(notes.length ? { notes } : {}),
  };
}

/** Applies keep_line to `document` (changed in place). Returns the receipt. */
export function applyKeepLine(document, operation, { fonts, reports } = {}) {
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  // Every layer's level before this call, so the receipt says this line's level before and after and
  // names any other line whose level moved.
  const levelsBefore = new Map(scene.layers.map((item) => [item.id, Number.isFinite(item.voiceLevel) ? item.voiceLevel : null]));
  const { layer, bySound, plays, range } = validateKeepLineOp(scene, operation);
  const { start, end, said, lineNote, sound, cutSaid } = resolveKeepLineSpan(scene, layer, operation, bySound, plays, range);

  // When the next kept line in the scene starts (before this one joins a close one): its subtitle's limit.
  const nextLine = Math.min(Infinity, ...scene.layers.flatMap((item) => ((item.animations ?? []).some(isLineMark) ? keptRanges(item) : []))
    .map((item) => item.start).filter((time) => time > end + 0.001));
  // The sound: only the kept stretches (an earlier keep_line's too) at the layer's own volume.
  // Each piece keeps the part of the line it plays; a piece that plays none is silent.
  const kept = plays.map(({ piece, play }) => {
    const from = Math.max(start, play.start);
    const to = Math.min(end, play.end);
    const volume = piece.volume > 0 ? piece.volume : 1;
    const ranges = merged([...keptRanges(piece), ...(to - from > SHORTEST ? [{ start: from, end: to, ...(sound ? { sound: true } : {}) }] : [])]);
    piece.volume = volume;
    // An earlier line's "Line level" ramps stay; this line's are made again below.
    const earlierLevel = (animation) => animation.name === LINE_NAMES.level && (animation.start + animation.duration < start - UP_PAD - 0.01 || animation.start > end + DOWN_PAD + 0.01);
    piece.animations = [...(piece.animations ?? []).filter((animation) => !isLineMark(animation) || earlierLevel(animation)), ...silenceAround(ranges, volume, scene.duration)];
    return { piece, play, ranges, volume };
  });
  const owner = kept.find((entry) => entry.play.start <= start + 0.001 && start < entry.play.end) ?? kept.find((entry) => entry.ranges.length) ?? kept[0];
  const { volume, ranges } = owner;

  const notes = lineNote ? [lineNote] : [];
  const { subtitle, standing, heardText, differs } = applyKeepLineSubtitle(document, scene, operation, { start, end, said, sound, nextLine, notes, fonts });

  // The music dips under the kept stretches only (the words of the other speech are silent now).
  const music = musicOf(scene, layer, operation);
  const lifting = operation.lift === true || operation.lift === "gain";
  // A given dip or dropout is kept as given; lift:true beside it is set aside, and a note says so.
  if (lifting && (operation.dip !== undefined || operation.dropout === true)) notes.push(`lift:${JSON.stringify(operation.lift)} is set aside: the ${operation.dropout === true ? "dropout" : "dip"} given takes the music down under the line`);
  // A gain stage an earlier keep_line set on these pieces goes when it was this line's (lift:"gain"
  // sets it again below); another kept line on the layer keeps it, so that line stays where it was set.
  const otherLine = kept.some((entry) => entry.ranges.some((item) => !item.sound && (item.end < start - 0.01 || item.start > end + 0.01)));
  if (!otherLine) for (const entry of kept) {
    delete entry.piece.voiceLift;
    // A level over 0 LUFS (before a volume under 1) is reached only through a gain stage.
    if (entry.piece.voiceLevel > 0) entry.piece.voiceLevel = 0;
  }

  let mixResult = { duck: null, mix: null, gainSaid: null, waysSaid: null, bedSaid: null, dropSaid: null, chainSaid: null, chainLink: null, returnLink: null, levelsLink: null };
  if (music.layer) {
    mixResult = mixLineWithMusic({ document, scene, operation, owner, kept, start, end, volume, sound, music, notes, config: MIX_CONFIG });
  } else {
    for (const entry of kept) delete entry.piece.voiceLevel;
    notes.push(`the music does not dip: ${music.reason}`);
  }
  const { mix, levelSaid } = applyLevelShift({ scene, operation, owner, kept, start, end, volume, sound, otherLine, music, mix: mixResult.mix, notes });

  // The line's own loud and quiet words, evened toward its median word (on unless even:false; a kept sound keeps its own level).
  const even = !sound && operation.even !== false ? evenLine(scene, owner, said, start, end, operation.levels?.[owner.piece.id], operation.even === true) : null;
  if (even?.bed) notes.push(`not evened: ${layer.name} plays at volume ${owner.volume}, under ${BED_VOLUME}, ${Number.isFinite(owner.piece.voiceLevel) ? `a bed; the export levels the line to its voiceLevel ${owner.piece.voiceLevel}` : "a bed the export does not level"}; its words spread ${even.spread} LU (measured) and ${even.bed} ${even.bed === 1 ? "place is" : "places are"} over ${LINE_EVEN_LU} LU off its median word; even:true evens them`);
  if (even?.places.length) {
    const shown = even.places.slice(0, 3).map(([from, to, delta]) => `${round(from, 2)}-${round(to, 2)} s ${delta > 0 ? "+" : ""}${delta} dB`).join(", ");
    notes.push(`evened ${even.places.length} ${even.places.length === 1 ? "place" : "places"} toward the line's median word (${even.median} LUFS; its words spread ${even.spread} LU, measured; a word over ${LINE_EVEN_LU} LU off it comes back to ${LINE_EVEN_LU}, a guess): ${shown}${even.places.length > 3 ? `, +${even.places.length - 3} more` : ""}; even:false keeps them as said`);
  }
  // The song's factor under this line as it plays (rewritten when a later line in the edit moves it).
  const songLink = music.layer ? { sceneId: scene.id, musicId: music.layer.id, layerId: owner.piece.id, start, end, asked: operation.dip } : null;
  const receipt = buildKeepLineReceipt({
    scene, layer, operation, owner, kept, levelsBefore, start, end, volume, ranges,
    said, sound, cutSaid, subtitle, standing, heardText, differs, music, mixResult, mix, levelSaid, even, notes,
  });
  attachAndRefreshReceipts(document, reports, receipt, {
    returnLink: mixResult.returnLink, levelsLink: mixResult.levelsLink, chainLink: mixResult.chainLink, songLink,
  }, sceneLines);
  return receipt;
}
