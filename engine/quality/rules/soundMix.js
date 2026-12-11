// Voice, ducking, bed, and volume-churn sound rules.
// Split out of engine/quality/rules/sound.js, which re-exports all public rules here.
import { animatesVolume, volumeAt } from "../../animation.js";
import { enabledAnimations } from "../../animationEnabled.js";
import { mediaPlaybackRange } from "../../playback.js";
import { isRemapped } from "../../mediaTime.js";
import { sec } from "../analysis.js";
import { cuesOf, sceneOf } from "../checkView.js";
import { isPump } from "../../soundActions.js";
import { levelBetween, soundLevels } from "../loudness.js";
import { FRAGMENT_WORDS, TALKING_BEFORE, breakAfter, continues, heardEdges, isFiller } from "./speech.js";
import { bedLoudness, energyMean, leveledVoice, voiceLines, VOICE_OVER_BED, VOICE_OVER_MUSIC } from "../../mixLevels.js";
import { round as round3 } from "../../numbers.js";

const said = (words) => words.map((word) => word.text.trim()).join(" ");

// The music counts as still going when its last 120 ms are within this many dB of its median.
export const STILL_GOING = 10;
// Audible: the volume where it stops.
export const AUDIBLE = 0.08;
// Faded: the volume where it stops is at most this share of the volume a moment before.
export const FADED_SHARE = 0.3;
export const FRAME = 1 / 30;
// A song or bed whose volume turns CHURN_TURNS times within CHURN_SECONDS churns.
export const CHURN_TURNS = 3;
export const CHURN_SECONDS = 10;
export const DUCK_SECONDS = 0.5;

export function medianLevel(sound) {
  if (sound.median != null) return sound.median;
  const sorted = Float32Array.from(sound.levels).sort();
  sound.median = sorted[Math.floor(sorted.length / 2)];
  return sound.median;
}

/** Active, unremapped music entries with measured loudness curves and playback ranges. */
export function measuredSongs(ctx, scene) {
  const songs = [];
  for (const entry of ctx.speech ?? []) {
    const { layer } = entry;
    if (!entry.music || !layer?.src || layer.enabled === false) continue;
    const sound = soundLevels(entry.loudness);
    const range = mediaPlaybackRange(layer, scene.duration);
    if (sound && range && !range.remapped && !isRemapped(layer)) songs.push({ entry, layer, sound, range });
  }
  return songs;
}

// ---------------------------------------------------------------- speech_fragment

// At or under this volume the tail is ducked low enough to pass as murmur.
const DUCKED = 0.25;
// A tail (FRAGMENT_WORDS, TALKING_BEFORE, continues) is defined in speech.js, so speech_cut's
// start fix walks back past one and the two rules agree.

/** speech_fragment: a layer that starts on the dangling end of a sentence said before it. */
export function speechFragment(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const edges = heardEdges(ctx, model);
  const findings = [];
  for (const edge of edges) {
    const { layer, transcript, range, words } = edge;
    if (!words?.length || edge.joinedIn) continue;
    const at = range.inSource;
    const firstIndex = words.findIndex((word) => word.end > at + 0.05);
    const previous = words[firstIndex - 1];
    if (firstIndex <= 0 || at - previous.end > TALKING_BEFORE) continue;
    // A clip of the same take on the same clock said the sentence before: nothing dangles in the mix.
    if (edge.carried(previous)) continue;
    // speech_cut already says it when the cut is inside the sentence's flow.
    if (at - previous.end <= 0.3 && !breakAfter(previous, words[firstIndex])) continue;
    let endIndex = firstIndex;
    while (endIndex < words.length - 1 && !breakAfter(words[endIndex], words[endIndex + 1])) endIndex += 1;
    const tail = words.slice(firstIndex, endIndex + 1);
    const last = tail.at(-1);
    if (tail.length > FRAGMENT_WORDS || last.end > range.outSource || !continues(transcript, previous, words[firstIndex])) continue;
    // Scene times of the tail, from a filler heading it ("uh, at school.").
    const head = (transcript.words ?? []).find((word) => word.start >= at - 0.05 && word.start < words[firstIndex].start && isFiller(word.text)) ?? words[firstIndex];
    const from = range.start + Math.max(0, head.start - range.offset);
    const to = range.start + (last.end - range.offset);
    const step = 1 / 30;
    let loudest = 0;
    for (let time = from; time <= to; time += step) loudest = Math.max(loudest, volumeAt(layer, time));
    if (loudest <= DUCKED) continue;
    // Under another voice as loud or louder, the tail is not heard as words.
    const masked = edges.some((other) => other !== edge && other.words?.length && other.words.some((word) => {
      const start = other.range.start + (word.start - other.range.offset);
      const end = other.range.start + (word.end - other.range.offset);
      return start < to && end > from && start >= other.range.start - 0.05 && end <= other.range.end + 0.05 && volumeAt(other.layer, (Math.max(start, from) + Math.min(end, to)) / 2) >= loudest;
    }));
    if (masked) continue;
    const next = words[endIndex + 1];
    const offset = round3(Math.min(last.end + 0.15, next ? next.start - 0.05 : Infinity));
    const shift = offset - (layer.mediaOffset ?? 0);
    const fileLength = Math.min(transcript.duration ?? Infinity, layer.mediaSourceDuration > 0 ? layer.mediaSourceDuration : Infinity);
    // A sound starts later on the same clock, so its out point stays put (no new speech_cut there);
    // a video slips in the file, since moving its start would leave a hole in the picture.
    const sound = layer.type === "audio";
    const properties = sound
      ? { mediaOffset: offset, mediaStart: round3((layer.mediaStart ?? 0) + shift), ...(layer.mediaDuration > 0 ? { mediaDuration: round3(layer.mediaDuration - shift) } : {}) }
      : { mediaOffset: offset, ...(layer.mediaDuration > 0 && offset + layer.mediaDuration > fileLength ? { mediaDuration: round3(fileLength - offset) } : {}) };
    const nothingAfter = sound && range.outSource - offset < 0.2;
    findings.push({
      rule: "speech_fragment", severity: "warn", layerId: layer.id, at: sec(from), until: sec(to),
      message: `"${layer.name}" starts on the end of a sentence said before it: "${said(tail)}" is heard with nothing before it.`,
      measured: `starts at ${sec(at)} s in the file; "${previous.text.trim()}" ends ${sec(Math.max(0, at - previous.end))} s before, then "${said(tail)}" (${sec(words[firstIndex].start)} to ${sec(last.end)} s) at volume ${round3(loudest)}`,
      required: `start after the tail, or under another voice, or at volume ${DUCKED} or lower while it plays (a caption does not fix a dangling tail)`,
      fix: nothingAfter
        ? { kind: "hint", text: `"${layer.name}" plays little more than the tail: delete it, or set its volume to ${DUCKED} or lower.` }
        : {
          kind: "layer", layerId: layer.id, properties, auto: false,
          why: `starts the sound ${sec(shift)} s further into the file, after "${last.text.trim()}"${sound ? `, ${sec(shift)} s later on the same clock (its end stays put)` : " (the picture moves too: for a picture kept in place, split the sound into an audio layer first)"}`,
        },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- mute_word

// A ramp this short or shorter is a mute or a duck (a longer one is a fade).
const RAMP_MAX = 0.5;
// The ramp leaves at most this share of the volume before it.
const HIDE_SHARE = 0.35;
// At or under this volume a ramp mutes.
const MUTED = 0.05;
// The word is hidden by the ramp when this much of it falls in the quiet.
const HIDDEN_MIN = 0.08;
// Heard: the onset or tail plays this long above the quiet level.
const HEARD_MIN = 0.03;
// Margin the fix leaves between the ramp and the word.
const MARGIN = 0.03;

const volumeKeys = (animation) => animation?.to && typeof animation.to.volume === "number" && animation.duration > 0 && animation.duration <= RAMP_MAX && animation.kind !== "hide";

/** mute_word: a mute or duck ramp on a voice that lets part of the word it hides be heard. */
export function muteWord(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  for (const edge of heardEdges(ctx, model)) {
    const { layer, range, words } = edge;
    if (!words?.length) continue;
    const timed = words.map((word) => ({ word, start: range.start + (word.start - range.offset), end: range.start + (word.end - range.offset) }))
      .filter((entry) => entry.end > range.start && entry.start < range.end);
    const ramps = (layer.animations ?? []).filter((animation) => animation && animation.enabled !== false && volumeKeys(animation));
    for (const ramp of ramps) {
      const rampEnd = ramp.start + ramp.duration;
      const before = typeof ramp.from?.volume === "number" ? ramp.from.volume : volumeAt(layer, ramp.start - 1e-3);
      const after = ramp.to.volume;
      // duck_audio's dips make room for another voice; they hide no word unless they mute.
      if (/^Duck (down|up)$/.test(ramp.name ?? "") && Math.min(before, after) > MUTED) continue;
      const down = after <= before * HIDE_SHARE && before - after >= 0.15;
      const up = before <= after * HIDE_SHARE && after - before >= 0.15;
      if (!down && !up) continue;
      const quietLevel = Math.min(before, after) + 0.02;
      const step = 1 / 60;
      if (down) {
        // The quiet stretch: from the ramp's end until the volume comes back up (or the clip ends).
        let quietEnd = rampEnd;
        while (quietEnd < range.end && volumeAt(layer, quietEnd + step / 2) <= quietLevel) quietEnd += step;
        // A fade out at the end of the clip is speech_cut's: a mute leaves the clip playing.
        if (quietEnd - rampEnd < 0.2 || range.end - rampEnd < 0.2) continue;
        // The word it hides is in the quiet, from the ramp's middle on: a word the ramp only dips
        // on its way down (the end of "Holy" before the swear) is the one before it.
        const target = timed.find((entry) => Math.min(entry.end, quietEnd) - Math.max(entry.start, ramp.start + ramp.duration / 2) >= HIDDEN_MIN);
        if (!target) continue;
        const heard = Math.min(rampEnd, target.end) - target.start;
        if (heard < HEARD_MIN) continue;
        const start = round3(target.start - MARGIN - ramp.duration);
        const previous = timed[timed.indexOf(target) - 1];
        const clear = start >= range.start && (!previous || previous.end <= start);
        findings.push({
          rule: "mute_word", severity: "warn", layerId: layer.id, at: sec(target.start), until: sec(rampEnd),
          message: `The volume ramp "${ramp.name ?? ramp.id}" on "${layer.name}" starts after "${target.word.text.trim()}" begins: its first ${sec(heard)} s is heard.`,
          measured: `"${target.word.text.trim()}" starts at ${sec(target.start)} s; the ramp runs ${sec(ramp.start)} to ${sec(rampEnd)} s (volume ${round3(before)} to ${round3(after)})`,
          required: `the ramp ends ${MARGIN} s before the word starts`,
          fix: {
            kind: "layer_animation", layerId: layer.id, animationId: ramp.id, properties: { start }, auto: clear,
            why: `moves the ramp ${sec(ramp.start - start)} s earlier, to end at ${sec(start + ramp.duration)} s${clear ? "" : `; that also lowers "${previous?.word.text.trim() ?? "the clip's start"}" before it, so it is not applied by itself`}`,
          },
        });
      } else {
        // The quiet stretch before the ramp up.
        let quietStart = ramp.start;
        while (quietStart > range.start && volumeAt(layer, quietStart - step / 2) <= quietLevel) quietStart -= step;
        if (ramp.start - quietStart < 0.2) continue;
        const target = [...timed].reverse().find((entry) => Math.min(entry.end, ramp.start + ramp.duration / 2) - Math.max(entry.start, quietStart) >= HIDDEN_MIN && entry.start < ramp.start);
        if (!target) continue;
        const heard = target.end - Math.max(ramp.start, target.start);
        if (heard < HEARD_MIN) continue;
        const start = round3(target.end + MARGIN);
        const next = timed[timed.indexOf(target) + 1];
        const clear = start + ramp.duration <= range.end && (!next || next.start >= start + ramp.duration);
        findings.push({
          rule: "mute_word", severity: "warn", layerId: layer.id, at: sec(ramp.start), until: sec(target.end),
          message: `The volume ramp "${ramp.name ?? ramp.id}" on "${layer.name}" comes back up before "${target.word.text.trim()}" ends: its last ${sec(heard)} s is heard.`,
          measured: `"${target.word.text.trim()}" ends at ${sec(target.end)} s; the ramp runs ${sec(ramp.start)} to ${sec(rampEnd)} s (volume ${round3(before)} to ${round3(after)})`,
          required: `the ramp starts ${MARGIN} s after the word ends`,
          fix: {
            kind: "layer_animation", layerId: layer.id, animationId: ramp.id, properties: { start }, auto: clear,
            why: `moves the ramp ${sec(start - ramp.start)} s later, to start at ${sec(start)} s${clear ? "" : "; that also lowers the word after it, so it is not applied by itself"}`,
          },
        });
      }
    }
  }
  return findings;
}

// ---------------------------------------------------------------- music_hard_stop

const FADE = 0.25;
// The last volume sample before a stop, in seconds (backend/volume-track.mjs samples every 1 ms).
const LAST_SAMPLE = 0.002;

// A hit at `time`: a marker cue, or a beat of the project's rhythm, within a frame.
function onHit(model, ctx, time) {
  if (cuesOf(model, ctx, "marker").some((cue) => Math.abs(cue.time - time) <= FRAME)) return true;
  const rhythm = model.rhythm;
  if (!(rhythm?.bpm > 0)) return false;
  const beat = 60 / rhythm.bpm;
  const beats = (time - (rhythm.offset ?? 0)) / beat;
  return Math.abs(beats - Math.round(beats)) * beat <= FRAME;
}

// A fade out still running where the layer stops (a shutter sound): a volume animation down to
// near silence that ends after the stop, so the sound is cut while still loud.
const runningFade = (layer, end) => (layer.animations ?? []).find((animation) => animation?.id && animation.enabled !== false && animation.kind !== "hide"
  && typeof animation.to?.volume === "number" && animation.to.volume < AUDIBLE && animation.duration > 0 && animation.start < end && animation.start + animation.duration > end + 1e-3);

const hasVolumeAnimationIn = (layer, from, to, except = null) => (layer.animations ?? []).some((animation) => animation !== except
  && animation?.to && typeof animation.to.volume === "number" && animation.start < to && animation.start + (animation.duration ?? 0) > from);

// A song fit_music cut is several pieces of one file (the head layer and the ones whose fitMusic is
// its id). Where one piece hands over to the next at `time`, the plan made that join (its own stop,
// a jump to a drop, the last bar): it is neither a song stopping nor a bed lurching. `edge` says
// which end of the other piece must sit at `time`: "starts" (the leaving piece's stop) or "ends"
// (the entering piece's start).
const fitGroup = (layer) => layer.fitMusic ?? layer.id;
function fitJoin(scene, layer, time, edge) {
  return scene.layers.some((other) => {
    if (other === layer || other.enabled === false || fitGroup(other) !== fitGroup(layer)) return false;
    const range = mediaPlaybackRange(other, scene.duration);
    return Boolean(range) && Math.abs((edge === "starts" ? range.start : range.end) - time) <= 0.1;
  });
}

/** music_hard_stop: a song that stops while loud, with no fade out. */
export function musicHardStop(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  for (const { layer, sound, range } of measuredSongs(ctx, scene)) {
    // The sound stops where the layer ends, or sooner where its file runs out.
    const end = Math.min(range.end, range.start + (sound.duration - range.offset));
    if (end <= range.start + 0.05) continue;
    const out = range.offset + (end - range.start);
    // Another piece of the same file carries on from here: a join, not a stop.
    const joined = scene.layers.some((other) => other !== layer && other.src === layer.src && other.enabled !== false && (() => {
      const next = mediaPlaybackRange(other, scene.duration);
      return next && Math.abs(next.start - end) <= 0.1 && Math.abs(next.offset - out) <= 0.1;
    })());
    if (joined || fitJoin(scene, layer, end, "starts")) continue;
    // The volume at the last sample before the stop (the export samples the volume every millisecond):
    // a short fade out that ends at the stop (the one this rule offers) must read as faded.
    const stopping = volumeAt(layer, end - LAST_SAMPLE);
    // A song fit_music already cut ends where it can: only the fade is offered.
    const fitted = layer.fitMusic || scene.layers.some((other) => other.fitMusic === layer.id);
    const refit = fitted ? "" : `fit_music {layer:"${layer.name}"} `;
    // The volume a moment before: the loudest over the stretch before the fade, or at the start of
    // a piece too short to have one (a stutter piece of 0.3 s or less).
    let earlier = volumeAt(layer, Math.max(range.start, end - 1.5));
    for (let time = Math.max(range.start, end - 1.5); time <= end - 0.3; time += FRAME) earlier = Math.max(earlier, volumeAt(layer, time));
    if (stopping < AUDIBLE || (earlier > 0 && stopping <= earlier * FADED_SHARE)) continue;
    const level = levelBetween(sound, out - 0.12, out);
    const median = medianLevel(sound);
    // The song ends quietly by itself there (its own ending or a quiet bar).
    if (level < median - STILL_GOING) continue;
    if (onHit(model, ctx, end)) continue;
    const fade = Math.min(FADE, Math.max(0.05, range.duration / 4));
    const start = round3(end - fade);
    // Another volume animation in the fade's stretch would fight it: then it is offered only.
    const crowded = hasVolumeAnimationIn(layer, start, end);
    // A fade out that runs past the stop moves earlier to finish there, unless another volume animation is in the way.
    const running = runningFade(layer, end);
    const moveTo = running && round3(Math.max(range.start, end - running.duration));
    const inWay = running && hasVolumeAnimationIn(layer, moveTo, end, running);
    findings.push({
      rule: "music_hard_stop", severity: "warn", layerId: layer.id, at: sec(end),
      // Its own sound, by name: "the music" read as the song when a short sound effect stopped.
      message: `"${layer.name}" stops dead at ${sec(end)} s while its own sound is still loud (volume ${round3(stopping)}, ${running ? `its fade out "${running.name ?? running.id}" ends ${sec(running.start + running.duration - end)} s after the stop` : "no fade out"}).`,
      measured: `the last 120 ms of "${layer.name}" are ${Math.round(median - level) > 0 ? `${Math.round(median - level)} dB below` : "at or above"} its median level; the volume is ${round3(stopping)} where it stops`,
      required: `${refit ? `${refit}first (the song's own ending lands on the end), else ` : ""}a fade out of 0.15 to 0.3 s, a stop on a hit (a marker cue or a beat of the rhythm), or waive_check a deliberate stop`,
      fix: running ? {
        kind: "layer_animation", layerId: layer.id, animationId: running.id, auto: !inWay,
        properties: { start: moveTo, ...(end - moveTo < running.duration ? { duration: round3(end - moveTo) } : {}) },
        why: `moves the fade out ${sec(running.start - moveTo)} s earlier, to end at the stop (${sec(end)} s)${inWay ? "; another volume animation is in that stretch, so it is not applied by itself" : ""}`,
      } : {
        kind: "add_layer_animation", layerId: layer.id, auto: !crowded,
        animation: { kind: "out", name: "Fade out", start, duration: round3(fade), easing: "ease-in", from: { volume: round3(stopping) }, to: { volume: 0 } },
        why: `${refit ? `${refit}ends the song on its own ending instead; this ` : ""}fades it out over ${sec(fade)} s, ${sec(start)} to ${sec(end)} s${crowded ? "; another volume animation is in that stretch, so it is not applied by itself" : ""}`,
      },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- voice_under_bed, voice_level_spread

// The measured mix rules (T4): they read each file's loudness in LUFS (entries' `levels`,
// backend/loudness-curve.mjs), saved after a full check measures it, so a quick check without it
// stays quiet. A voice with a transcript is heard leveled to VOICE_TARGET_LUFS (the export does it).
// A spoken line is heard at least this many LU over the music under it.
const OVER_BED = VOICE_OVER_BED;
// Spoken lines differ by at most this many dB, as heard.
const LINE_SPREAD = 3;

// Two words in a row of a line are heard at least this many LU over the beds under them (a line's
// end trailing off under street sound and a song: "the target is on your right.").
const WORDS_OVER_BED = 3;
// A sound under this many seconds is a sound effect, not a bed.
const BED_SECONDS = 3;

// The spoken lines of each voice with levels: [{layer, text, start, end (scene s), lufs, heard}],
// measured by mixLevels.js voiceLines (duck_audio sets its depth from the same numbers).
function spokenLines(model, ctx) {
  const lines = [];
  for (const edge of heardEdges(ctx, model)) {
    const entry = (ctx.speech ?? []).find((item) => item.layer === edge.layer);
    // A bed (a layer under BED_VOLUME, such as street sound) is no line: the export leaves it unleveled.
    if (!entry?.levels || !(edge.words?.length >= 2) || edge.range.remapped || !leveledVoice(edge.layer)) continue;
    const { layer, range } = edge;
    const words = edge.words.filter((word) => word.end > range.offset && word.start < range.outSource);
    for (const line of voiceLines(entry.levels, layer, range, words, breakAfter)) lines.push({ layer, text: said(line.words), start: line.start, end: line.end, lufs: line.lufs, heard: line.heard });
  }
  return lines;
}

// Measured sound layers (entries with levels) playing BED_SECONDS or more, but `except`:
// [{entry, curve, layer, range}]. With voices: false, leveled voices with words are left out too.
function measuredBeds(ctx, scene, { except = null, voices = true } = {}) {
  const beds = [];
  for (const entry of ctx.speech ?? []) {
    const { layer } = entry;
    if (!entry.levels || !layer || layer === except || layer.enabled === false) continue;
    if (!voices && !entry.music && entry.transcript?.words?.length && leveledVoice(layer)) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (range && !range.remapped && range.end - range.start >= BED_SECONDS) beds.push({ entry, curve: entry.levels, layer, range });
  }
  return beds;
}

const lu = (value) => Math.round(value * 10) / 10;
const names = (beds) => beds.map((bed) => bed.layer.name ?? bed.layer.id).join(", ");

/**
 * voice_under_bed: a spoken line less than 6 LU over the beds under it (music, street sound, any
 * other sound of 3 s or more), or two words in a row of it less than 3 LU over them.
 */
export function voiceUnderBed(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  for (const line of spokenLines(model, ctx)) {
    const beds = measuredBeds(ctx, scene, { except: line.layer }).filter((bed) => bed.range.start < line.end && bed.range.end > line.start);
    const bed = bedLoudness(beds, line.start, line.end);
    if (bed === null) continue;
    const over = line.lufs - bed;
    // The beds heard from `from` to `to`, loudest first.
    const heard = (from, to) => beds.map((item) => ({ ...item, lufs: bedLoudness([item], from, to) })).filter((item) => item.lufs !== null).sort((a, b) => b.lufs - a.lufs);
    if (over < OVER_BED) {
      const under = heard(line.start, line.end);
      findings.push({
        rule: "voice_under_bed", severity: "warn", layerId: line.layer.id, at: sec(line.start), until: sec(line.end),
        message: `"${line.text.slice(0, 60)}" (${line.layer.name}) is only ${lu(over)} LU over ${names(under)} under it: the words are hard to follow.`,
        measured: `voice ${lu(line.lufs)} LUFS, beds ${lu(bed)} LUFS as heard (${line.layer.name} leveled, volumes and ducks applied)`,
        required: `the voice ${OVER_BED} LU or more over the beds: duck_audio them under the voice without to (it dips ${VOICE_OVER_MUSIC} LU under the measured voice)`,
      });
      continue;
    }
    // The quietest two words in a row, against the beds under just them.
    let worst = null;
    for (let index = 0; index + 1 < (line.heard?.length ?? 0); index += 1) {
      const pair = line.heard.slice(index, index + 2);
      const voice = energyMean(pair.map((word) => word.lufs).filter((value) => value !== null));
      const under = bedLoudness(beds, pair[0].start, pair[1].end);
      if (voice === null || under === null) continue;
      if (!worst || voice - under < worst.over) worst = { pair, voice, under, over: voice - under };
    }
    if (!worst || worst.over >= WORDS_OVER_BED) continue;
    const { pair } = worst;
    const from = pair[0].start, to = pair[1].end;
    const words = pair.map((word) => word.text.trim()).join(" ");
    const covering = names(heard(from, to));
    findings.push({
      rule: "voice_under_bed", severity: "warn", layerId: line.layer.id, at: sec(from), until: sec(to),
      message: `"${words}" in "${line.text.slice(0, 50)}" (${line.layer.name}) is buried: only ${lu(worst.over)} LU over ${covering} under it.`,
      measured: `those words ${lu(worst.voice)} LUFS, beds ${lu(worst.under)} LUFS as heard; the whole line ${lu(over)} LU over them`,
      required: `every 2 words in a row ${WORDS_OVER_BED} LU or more over the beds`,
      fix: { kind: "hint", text: `Lift "${words}": a volume ramp on ${line.layer.name} up ${lu(WORDS_OVER_BED - worst.over)} dB from ${sec(Math.max(0, from - 0.1))} to ${sec(to)} s, or dip ${covering} under those words.` },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- bed_jump

// The beds together (music, street sound: not voices, not sound effects) rise at most this many LU
// at a cut or a sudden volume step: the level in the JUMP_ATTACK s after it against the JUMP_WINDOW s
// before. A fade in of 0.2 s or more (smooth) stays under it in that first step; a 0.06 s one does not.
const JUMP_LU = 8;
const JUMP_WINDOW = 0.3;
const JUMP_ATTACK = 0.1;

/** bed_jump: the beds together rise more than 8 LU across a bed's in point or a sudden volume step (the first 0.1 s after against the 0.3 s before). */
export function bedJump(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const beds = measuredBeds(ctx, scene, { voices: false });
  if (!beds.length) return [];
  // Where a bed starts after the video's start, or a volume animation shorter than the window starts.
  const times = [];
  for (const bed of beds) {
    // A piece of a fit_music song entered where the piece before it ends: the song's own join.
    if (bed.range.start > 0.05 && !fitJoin(scene, bed.layer, bed.range.start, "ends")) times.push(bed.range.start);
    for (const animation of enabledAnimations(bed.layer.animations ?? [])) {
      if (animatesVolume({ ...bed.layer, animations: [animation] }) && animation.duration < JUMP_WINDOW && animation.start > bed.range.start + 0.05) times.push(animation.start);
    }
  }
  times.sort((a, b) => a - b);
  const findings = [];
  let last = -Infinity;
  for (const time of times) {
    if (time - last < JUMP_WINDOW) continue;
    const before = bedLoudness(beds, time - JUMP_WINDOW, time);
    const after = bedLoudness(beds, time, time + JUMP_ATTACK);
    if (before === null || after === null || after - before <= JUMP_LU) continue;
    last = time;
    const playing = (from, to) => beds.filter((bed) => bedLoudness([bed], from, to) !== null);
    const outgoing = playing(time - JUMP_WINDOW, time);
    const incoming = playing(time, time + JUMP_WINDOW).filter((bed) => Math.abs(bed.range.start - time) < 0.05 || !outgoing.includes(bed));
    const rising = incoming.length ? incoming : playing(time, time + JUMP_WINDOW);
    findings.push({
      rule: "bed_jump", severity: "warn", layerId: rising[0]?.layer.id, at: sec(time),
      message: `The beds jump ${lu(after - before)} LU at ${sec(time)} s (${names(outgoing)} to ${names(rising)}): the sound lurches at the cut.`,
      measured: `beds ${lu(before)} LUFS in the ${JUMP_WINDOW} s before, ${lu(after)} LUFS in the ${JUMP_ATTACK} s after (volumes and fades applied)`,
      required: `the beds rise at most ${JUMP_LU} LU across a cut (in the first ${JUMP_ATTACK} s)`,
      fix: { kind: "hint", text: `Start ${names(rising)} 0.5 s or more before the cut with a fade in of 0.5 s or more (a J-cut), or lower its volume to match ${names(outgoing)}.` },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- volume_churn helpers

const CHURN_DB = 1.5;
const SILENT = 0.02;
const CHURN_STEP = 0.05;
const dbOf = (volume) => 20 * Math.log10(Math.max(1e-4, volume));
// A duck under a sound effect is no churn: a dip that leaves a level and is back within DUCK_BACK_DB
// of it in DUCK_SECONDS or less, while a sound effect (an audio layer heard under BED_SECONDS) plays over
// the dip, is read at that level.
const DUCK_BACK_DB = 0.5;

// The samples with each duck under an effect (`effects`: [{start, end}] scene s) held at its level.
function withoutDucks(samples, effects) {
  if (!effects.length) return samples;
  const out = samples.map((sample) => ({ ...sample }));
  for (let i = 1; i < out.length; i += 1) {
    const before = out[i - 1];
    const level = dbOf(before.volume) - DUCK_BACK_DB;
    if (!(dbOf(out[i].volume) < level)) continue;
    let back = i;
    while (back < out.length && dbOf(out[back].volume) < level && out[back].time - before.time <= DUCK_SECONDS + 1e-6) back += 1;
    if (back >= out.length || out[back].time - before.time > DUCK_SECONDS + 1e-6 || dbOf(out[back].volume) > dbOf(before.volume) + DUCK_BACK_DB) continue;
    if (!effects.some((span) => span.start < out[back].time && span.end > before.time)) continue;
    for (let k = i; k < back; k += 1) out[k].volume = before.volume;
    i = back;
  }
  return out;
}

/**
 * The turns of `layer`'s volume from `start` to `end` scene s: [{time, volume}], fades from and to
 * silence left out, and the ducks under `effects` ([{start, end}] scene s) read at their level.
 */
export function volumeTurns(layer, start, end, effects = []) {
  const sampled = [];
  for (let time = start; time < end - 1e-6; time += CHURN_STEP) sampled.push({ time, volume: volumeAt(layer, time) });
  sampled.push({ time: end, volume: volumeAt(layer, Math.max(start, end - 0.001)) });
  const samples = withoutDucks(sampled, effects);
  const turns = [];
  let extreme = samples[0];
  let direction = 0;
  for (const sample of samples) {
    const change = dbOf(sample.volume) - dbOf(extreme.volume);
    if (direction === 0) {
      if (Math.abs(change) >= CHURN_DB) { direction = Math.sign(change); extreme = sample; }
    } else if (direction * change > 0) extreme = sample;
    else if (-direction * change >= CHURN_DB) { turns.push(extreme); direction = -direction; extreme = sample; }
  }
  if (turns.length && samples[0].volume <= SILENT) turns.shift();
  if (turns.length && samples.at(-1).volume <= SILENT && direction < 0) turns.pop();
  return turns;
}

/** The most turns of `layer`'s volume within CHURN_SECONDS when they reach CHURN_TURNS ([{time, volume}]), else null. */
export function churnRun(layer, scene) {
  const range = mediaPlaybackRange(layer, scene.duration);
  if (!range || range.end - range.start < BED_SECONDS) return null;
  // A pump (place_sounds at:"all": 3 dB down at a hit, back in 0.25 s) is one move that comes back
  // to its level, so it makes no turn: the bed is read without its pumps.
  const steady = (layer.animations ?? []).some(isPump) ? { ...layer, animations: layer.animations.filter((animation) => !isPump(animation)) } : layer;
  // The sound effects over it: other audio layers heard under BED_SECONDS (a duck under one is no turn).
  const effects = [];
  for (const other of scene.layers) {
    if (other === layer || other.id === layer.id || !other.src || other.type !== "audio" || other.enabled === false || !(Number(other.volume ?? 1) > 0)) continue;
    const span = mediaPlaybackRange(other, scene.duration);
    if (span && span.end - span.start < BED_SECONDS) effects.push(span);
  }
  const turns = volumeTurns(steady, range.start, range.end, effects);
  let worst = null;
  for (let i = 0, j = 0; i < turns.length; i += 1) {
    while (j + 1 < turns.length && turns[j + 1].time - turns[i].time <= CHURN_SECONDS) j += 1;
    if (j - i + 1 >= CHURN_TURNS && (!worst || j - i > worst.length - 1)) worst = turns.slice(i, j + 1);
  }
  return worst;
}

/** voice_level_spread: spoken lines that differ by more than 3 dB as heard. */
export function voiceLevelSpread(model, ctx) {
  if (!sceneOf(model, ctx)) return [];
  const lines = spokenLines(model, ctx);
  if (lines.length < 2) return [];
  const loud = lines.reduce((a, b) => (b.lufs > a.lufs ? b : a));
  const quiet = lines.reduce((a, b) => (b.lufs < a.lufs ? b : a));
  const spread = loud.lufs - quiet.lufs;
  if (spread <= LINE_SPREAD) return [];
  return [{
    rule: "voice_level_spread", severity: "warn", layerId: quiet.layer.id, at: sec(quiet.start), until: sec(quiet.end),
    message: `Spoken lines are ${lu(spread)} dB apart: "${quiet.text.slice(0, 40)}" (${quiet.layer.name}) is quieter than "${loud.text.slice(0, 40)}" (${loud.layer.name}).`,
    measured: `${lines.length} lines from ${lu(quiet.lufs)} to ${lu(loud.lufs)} LUFS as heard (leveled at export, volumes and ducks applied)`,
    required: `lines within ${LINE_SPREAD} dB: give the quiet line's layer the same volume as the others, or split a line recorded at two levels into two layers`,
  }];
}
