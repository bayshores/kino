// Pure loudness, chunking, word timing, loop detection, and second-listen helpers for
// backend/speech/transcribe.mjs.
import { NO_SPACE_LANGUAGES } from "../../engine/speech.js";
import { round } from "../../engine/numbers.js";

export const SAMPLE_RATE = 16_000;
const FRAME = 0.01; // seconds per loudness frame
const FRAME_SAMPLES = SAMPLE_RATE * FRAME;
// Whisper's attention times run about 0.14 s late; a start then moves to an onset from 0.15 s
// earlier to 0.1 s later. Measured on four recorded voiceovers against a forced alignment.
const DTW_SHIFT = -0.14;
const SNAP_BEFORE = 0.15;
const SNAP_AFTER = 0.1;

const plain = (text) => text.toLowerCase().replace(/[^\p{L}\p{N}']/gu, "");
const FILLER_WORDS = new Set(["um", "uh", "er", "erm", "ah", "hmm", "mm", "uhm", "umm"]);

// ---- loudness ----------------------------------------------------------------------------------

/** Loudness in dB of each 10 ms frame. */
export function energyFrames(samples) {
  const count = Math.floor(samples.length / FRAME_SAMPLES);
  const db = new Float32Array(count);
  for (let frame = 0; frame < count; frame += 1) {
    let sum = 0;
    for (let i = frame * FRAME_SAMPLES; i < (frame + 1) * FRAME_SAMPLES; i += 1) sum += samples[i] * samples[i];
    db[frame] = 10 * Math.log10(sum / FRAME_SAMPLES + 1e-10);
  }
  return db;
}

function percentile(values, share) {
  const sorted = Float32Array.from(values).sort();
  return sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(share * sorted.length))] : -100;
}

/** The level under which a frame is silence: a third of the way from the noise floor to the voice. */
export function silenceLevel(db) {
  const floor = percentile(db, 0.1);
  const voice = percentile(db, 0.9);
  return floor + Math.max(6, (voice - floor) / 3);
}

/** The runs of silent frames, as [{start, end}] in seconds, each at least `min` seconds long. */
export function silences(db, level, min = 0.1) {
  const runs = [];
  let from = null;
  for (let frame = 0; frame <= db.length; frame += 1) {
    const quiet = frame < db.length && db[frame] < level;
    if (quiet && from === null) from = frame;
    if (!quiet && from !== null) {
      if ((frame - from) * FRAME >= min - 1e-9) runs.push({ start: from * FRAME, end: frame * FRAME });
      from = null;
    }
  }
  return runs;
}

/**
 * Where the sound starts after a quieter moment, in seconds: a frame that crosses `level` after at
 * least 30 ms below it, or a rise of 9 dB within 40 ms out of a dip inside speech.
 */
export function onsets(db, level) {
  const found = [];
  let quietFor = 0;
  for (let frame = 0; frame < db.length; frame += 1) {
    if (db[frame] < level) { quietFor += 1; continue; }
    if (quietFor >= 3) found.push(frame * FRAME);
    else if (frame >= 1 && frame + 4 < db.length) {
      const dip = db[frame - 1] <= db[frame] && db[frame - 1] < (frame >= 2 ? db[frame - 2] : Infinity);
      if (dip && Math.max(db[frame + 1], db[frame + 2], db[frame + 3], db[frame + 4]) - db[frame - 1] >= 9) found.push(frame * FRAME);
    }
    quietFor = 0;
  }
  return found;
}

// ---- chunks ------------------------------------------------------------------------------------

/**
 * Splits `duration` seconds at the middles of silences of `minSilence` seconds or longer into
 * [{start, end}] chunks: each grows to about `target` seconds, and one never passes `max` when a
 * silence lets it end sooner. Chunks that are all silence are left out.
 */
export function chunks(duration, quiet, { minSilence = 0.2, target = 5, max = 15 } = {}) {
  const cuts = quiet.filter((run) => run.end - run.start >= minSilence && run.start > 0 && run.end < duration)
    .map((run) => ({ at: (run.start + run.end) / 2, length: run.end - run.start }));
  const parts = [];
  let start = 0;
  // A leading silence is skipped: the first chunk starts 0.1 s before the first sound.
  const lead = quiet.find((run) => run.start === 0);
  if (lead) start = Math.max(0, lead.end - 0.1);
  while (start < duration - 0.05) {
    const ahead = cuts.filter((cut) => cut.at > start + 0.5);
    let next = ahead.find((cut) => cut.at - start >= target && cut.at - start <= max);
    if (!next) {
      const within = ahead.filter((cut) => cut.at - start <= max);
      next = within.length && duration - start > max ? within.reduce((a, b) => (b.length > a.length ? b : a)) : null;
    }
    const end = next ? next.at : duration;
    parts.push({ start, end });
    start = end;
  }
  return parts.filter((part) => !quiet.some((run) => run.start <= part.start + 0.02 && run.end >= part.end - 0.02));
}

/** The words without fillers and with each word or 2-3-word run said twice in a row said once. */
export function withoutSlips(texts) {
  let list = texts.map(plain).filter((word) => word && !FILLER_WORDS.has(word));
  for (let changed = true; changed;) {
    changed = false;
    for (let size = 3; size >= 1 && !changed; size -= 1) {
      for (let i = 0; i + 2 * size <= list.length; i += 1) {
        if (list.slice(i, i + size).join(" ") === list.slice(i + size, i + 2 * size).join(" ")) {
          list = [...list.slice(0, i), ...list.slice(i + size)];
          changed = true;
          break;
        }
      }
    }
  }
  return list.join(" ");
}

/**
 * The coarse words, with each fine chunk's words used instead where the fine chunk heard the same
 * words plus slips the coarse pass left out (a repeat, an "um").
 */
export function mergePasses(coarse, fine, fineParts) {
  let words = coarse;
  for (const [index, part] of fineParts.entries()) {
    const extra = fine[index];
    const inside = (word) => word.at >= part.start && word.at < part.end;
    const mine = words.filter(inside);
    if (extra.length <= mine.length || withoutSlips(extra.map((word) => word.text)) !== withoutSlips(mine.map((word) => word.text))) continue;
    const first = words.findIndex(inside);
    words = first < 0 ? [...words.filter((word) => word.at < part.start), ...extra, ...words.filter((word) => word.at >= part.end)]
      : [...words.slice(0, first), ...extra, ...words.slice(first + mine.length)];
  }
  return words;
}

// ---- word times --------------------------------------------------------------------------------

/**
 * Final word times in seconds from whisper's: each start moves to the nearest onset from
 * SNAP_BEFORE earlier to SNAP_AFTER later (never before the previous word), a start inside
 * silence moves to where the sound comes back, and each end is where the sound stops before the
 * next word starts.
 */
export function snapWords(words, { db, level, quiet, duration }) {
  const starts = onsets(db, level);
  const silentAt = (time) => { const frame = Math.floor(time / FRAME); return frame < db.length && db[frame] < level; };
  const out = [];
  let floor = 0;
  for (const word of words) {
    let start = Math.max(floor, word.at + (word.dtw ? DTW_SHIFT : 0));
    const near = starts.filter((time) => time >= Math.max(floor, start - SNAP_BEFORE) && time <= start + SNAP_AFTER);
    if (near.length) start = near.reduce((best, time) => (Math.abs(time - start) < Math.abs(best - start) ? time : best));
    else if (silentAt(start)) {
      const run = quiet.find((item) => item.start <= start + 1e-9 && item.end > start);
      if (run && run.end - start <= 1) start = run.end;
    }
    start = Math.min(duration, Math.max(floor, start));
    out.push({ text: word.text, start, p: word.p });
    floor = start + 0.05;
  }
  for (let i = 0; i < out.length; i += 1) {
    const next = i + 1 < out.length ? out[i + 1].start : duration;
    const stop = quiet.find((run) => run.start > out[i].start + 0.05 && run.start < next);
    out[i].end = Math.min(next, stop ? stop.start : next);
    if (out[i].end - out[i].start < 0.05) out[i].end = Math.min(next, out[i].start + 0.05);
  }
  return out;
}

/**
 * Sound of 0.25 s or more, clearly above the silence level, that no word covers becomes an entry
 * {text: "(unclear)", unclear: true}, so it can be cut like a word.
 */
export function withUnclear(words, { db, level, quiet, duration }) {
  const loud = [];
  let from = 0;
  for (const run of [...quiet, { start: duration, end: duration }]) {
    if (run.start - from >= 0.25) loud.push({ start: from, end: run.start });
    from = run.end;
  }
  const extra = loud.filter((part) => !words.some((word) => word.start < part.end && word.end > part.start))
    .filter((part) => {
      let peak = -Infinity;
      for (let frame = Math.floor(part.start / FRAME); frame < Math.min(db.length, Math.ceil(part.end / FRAME)); frame += 1) peak = Math.max(peak, db[frame]);
      return peak >= level + 6;
    })
    .map((part) => ({ text: "(unclear)", start: part.start, end: part.end, p: 0, unclear: true }));
  return [...words, ...extra].sort((a, b) => a.start - b.start);
}

/**
 * Adds each word's `cut`: the quietest 10 ms frame in the 0.12 s before its start. The list's
 * `tail` is the same point after the last word (within 0.3 s).
 */
export function withCuts(words, { db, duration }) {
  const quietest = (from, to) => {
    let best = to;
    let low = Infinity;
    for (let frame = Math.max(0, Math.floor(from / FRAME)); frame <= Math.min(db.length - 1, Math.floor(to / FRAME)); frame += 1) {
      if (db[frame] < low) { low = db[frame]; best = frame * FRAME + FRAME / 2; }
    }
    return Math.min(Math.max(best, from), to);
  };
  const out = words.map((word, index) => {
    let from = Math.max(index ? words[index - 1].end : 0, word.start - 0.12);
    if (word.start - from < 0.05) from = Math.max(index ? words[index - 1].start + 0.02 : 0, word.start - 0.05);
    return { ...word, cut: quietest(Math.max(0, from), word.start) };
  });
  const last = words.at(-1);
  out.tail = last ? quietest(last.end, Math.min(duration, last.end + 0.3)) : duration;
  return out;
}

// ---- loops -------------------------------------------------------------------------------------

const LOOP_RUN = 4;
const LOOP_LONG = 7;
const LOOP_SURE = 0.7;
const LOOP_STEP = 0.15;
const PHRASE = 3;
const PHRASE_RUN = 3;
const PHRASE_LONGEST = 12;

/**
 * Marks whisper hallucination loops as unclear sound ({text: "(unclear)", unclear: true, heard}).
 * Positions never change, so a cut voice's word indices still name the same words.
 */
export function markLoops(words) {
  const out = words.slice();
  const key = (word) => (word?.unclear ? "" : plain(String(word?.text ?? "")));
  const unitAt = (at, size) => words.slice(at, at + size).map(key);
  for (let at = 0; at < words.length;) {
    let best = null;
    for (let size = 1; size <= PHRASE_LONGEST; size += 1) {
      const unit = unitAt(at, size);
      if (unit.length < size || unit.some((text) => !text) || (size === 2 && unit[0] === unit[1])) continue;
      let count = 1;
      while (unitAt(at + count * size, size).join(" ") === unit.join(" ")) count += 1;
      if (count >= (size >= PHRASE ? PHRASE_RUN : LOOP_RUN) && (!best || count * size > best.length)) best = { count, length: count * size, phrase: size >= PHRASE };
    }
    if (!best) { at += 1; continue; }
    const run = words.slice(at, at + best.length);
    const mean = run.reduce((sum, word) => sum + (word.p ?? 1), 0) / run.length;
    const steps = run.slice(1).map((word, index) => word.start - run[index].start).sort((a, b) => a - b);
    const step = steps[Math.floor(steps.length / 2)];
    if (best.phrase || best.count >= LOOP_LONG || mean < LOOP_SURE || step < LOOP_STEP) {
      for (let index = at; index < at + best.length; index += 1) out[index] = { ...words[index], text: "(unclear)", unclear: true, heard: words[index].text };
    }
    at += best.length;
  }
  return out;
}

// ---- second listen -----------------------------------------------------------------------------

const UNSURE_P = 0.5;
const SENTENCE_GAP = 0.7;
const REHEAR_MARGIN = 0.15;
const REHEAR_SHORTEST = 0.5;
const REHEAR_LONGEST = 12;
const LONG_FILE = 8;
const KEEP_SHARE = 0.75;
const SAME_SHARE = 0.4;

/** The sentences of a long file worth hearing again alone: [{start, end, from, to}]. */
export function unsureSentences(words, duration) {
  if (duration < LONG_FILE) return [];
  const sentences = [];
  let current = [];
  for (const [i, word] of words.entries()) {
    if (current.length && word.start - words[i - 1].end >= SENTENCE_GAP) { sentences.push(current); current = []; }
    current.push(word);
    if (!word.unclear && /[.?!]["'”]?$/.test(word.text)) { sentences.push(current); current = []; }
  }
  if (current.length) sentences.push(current);
  return sentences.flatMap((sentence) => {
    const heard = sentence.filter((word) => !word.unclear);
    if (!heard.length || (!sentence.some((word) => word.unclear) && !heard.some((word) => word.p < UNSURE_P))) return [];
    const before = words[words.indexOf(sentence[0]) - 1];
    const after = words[words.indexOf(sentence.at(-1)) + 1];
    const start = Math.max(0, before?.end ?? 0, sentence[0].start - REHEAR_MARGIN);
    const end = Math.min(duration, after?.start ?? duration, sentence.at(-1).end + REHEAR_MARGIN);
    return end - start > REHEAR_LONGEST || end - start < REHEAR_SHORTEST ? [] : [{ start, end, from: heard[0].index, to: heard.at(-1).index }];
  });
}

/** Puts each sentence's surer second reading in place of the first in `heard`. */
export function betterReadings(heard, sentences, readings) {
  const mean = (list) => (list.length ? list.reduce((sum, word) => sum + word.p, 0) / list.length : 0);
  const textOf = (list) => list.map((word) => word.text).join(" ");
  const shared = (first, second) => {
    const left = second.map((word) => plain(word.text));
    return first.filter((word) => { const at = left.indexOf(plain(word.text)); if (at >= 0) left.splice(at, 1); return at >= 0; }).length;
  };
  let words = heard;
  const reheard = [];
  for (let i = sentences.length - 1; i >= 0; i -= 1) {
    const sentence = sentences[i];
    const first = heard.slice(sentence.from, sentence.to + 1);
    const second = (readings[i] ?? []).filter((word) => word.at >= sentence.start - 0.05 && word.at < sentence.end);
    const looped = (list) => markLoops(list).filter((word) => word.unclear).length;
    const like = looped(first) * 2 >= first.length && first.length > 0 ? second.length > 0 && !looped(second)
      : second.length >= Math.ceil(first.length * KEEP_SHARE) && shared(first, second) >= Math.ceil(first.length * SAME_SHARE);
    const better = like && mean(second) > mean(first);
    if (better) words = [...words.slice(0, sentence.from), ...second, ...words.slice(sentence.to + 1)];
    reheard.unshift({ start: round(sentence.start, 2), end: round(sentence.end, 2), first: textOf(first), second: textOf(second),
      p: [round(mean(first), 2), round(mean(second), 2)], kept: better ? "second" : "first" });
  }
  return { heard: words, reheard };
}

/**
 * In languages written without spaces, each whisper segment is a phrase whose words can contain
 * breaths or beats; extend its end to whisper's own end when it stays before the next phrase.
 */
export function saidToEnd(snapped, heard, language, duration) {
  if (!NO_SPACE_LANGUAGES.has(language)) return snapped;
  return snapped.map((word, index) => {
    const next = snapped[index + 1]?.start ?? duration;
    const said = Number(heard[index]?.end);
    return Number.isFinite(said) && said > word.end ? { ...word, end: Math.min(next, duration, said) } : word;
  });
}
