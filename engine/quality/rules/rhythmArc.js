// rhythm_arc: the same busyness phrase after phrase (a taste warning, never a gate).
//
// The owner on a trailer: "the rhythm sync is the same for like 10 seconds ... it's kind of boring
// because the tempo is the same". A good edit varies the pattern every phrase: a hold, a stutter, a
// beat of stillness, then a release (the owner's bar edit holds 1 to 2 visual events per 2 bars for
// its first 11 s, then lets go). This counts the visual events in each 2-bar phrase of the song's
// bar grid (the project's rhythm: fit_music sets it from the song's measured beats) and flags 3 or
// more phrases in a row that are about as busy and have no hold, stop or doubling.
//
// An event is what the model shows (no render): a shot change, a move starting or landing, a text
// coming on, a drawn mark starting, a flash. Events less than 0.15 s apart are one event (a cut with
// the move that starts on it).
import { sec, isHelperLayer, isPerpetual, motions } from "../analysis.js";
import { techniquesUsed, textEntrances } from "../techniques.js";
import { shotBounds } from "./style.js";

const BEATS_PER_PHRASE = 8;
const MIN_RUN = 3;
// Phrases whose counts differ by at most this many events, or this share of the busiest, are alike.
const SAME_WITHIN = 1;
const SAME_SHARE = 0.2;
// A phrase of this many events or fewer is a hold (a release of busyness the other way).
const HOLD_MAX = 1;
// A stop: a stretch of this many beats with nothing happening, and 1.5x the phrase's usual gap.
const STOP_BEATS = 4;
const STOP_RATIO = 1.5;
// Events this close are one event.
const MERGE_SECONDS = 0.15;
// A move longer than this is a camera push or a drift, not an event.
const MOVE_MAX_SECONDS = 1.2;
const MOVE_KEYS = new Set(["x", "y", "scaleX", "scaleY", "rotation", "width", "height"]);
const TRIM_KEYS = new Set(["strokeStart", "strokeEnd"]);

/** The seconds of every visual event the model shows, merged and sorted. */
export function visualEvents(model) {
  const times = shotBounds(model).slice(1, -1);
  for (const entry of textEntrances(model)) times.push(entry.at);
  for (const flash of techniquesUsed(model).flash ?? []) times.push(flash.at);
  const byId = new Map(model.items.map((item) => [item.id, item]));
  for (const motion of motions(model)) {
    const item = byId.get(motion.itemId);
    if (!item || item.kind === "text" || item.isMask || isHelperLayer(model, item) || isPerpetual(model, item)) continue;
    const keys = new Set(motion.tweens.flatMap((tween) => tween.keys));
    if ([...keys].some((key) => TRIM_KEYS.has(key)) || (item.drawn && motion.kind === "in")) times.push(motion.start);
    else if ([...keys].some((key) => MOVE_KEYS.has(key)) && motion.duration <= MOVE_MAX_SECONDS) times.push(motion.start, motion.end);
  }
  const merged = [];
  for (const time of times.filter(Number.isFinite).sort((a, b) => a - b)) if (!merged.length || time - merged.at(-1) >= MERGE_SECONDS) merged.push(time);
  return merged;
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted.length ? sorted[Math.floor(sorted.length / 2)] : 0;
};

/** True when a phrase has a stretch of stillness: no event for 4 beats (half the phrase) and 1.5x the phrase's usual gap. */
function hasStop(events, start, end, beat) {
  const marks = [start, ...events, end];
  const gaps = marks.slice(1).map((time, index) => time - marks[index]);
  const longest = Math.max(...gaps);
  return longest >= STOP_BEATS * beat - 1e-6 && longest >= STOP_RATIO * median(gaps);
}

/**
 * The 2-bar phrases of the model on the rhythm's grid: [{start, end, count, hold, stop}], the whole
 * phrases only. [] without a rhythm.
 */
export function phrasesOf(model) {
  const { bpm, offset = 0 } = model.rhythm ?? {};
  if (!(bpm > 0)) return [];
  const beat = 60 / bpm;
  const length = BEATS_PER_PHRASE * beat;
  const events = visualEvents(model);
  const phrases = [];
  for (let start = offset + Math.ceil((0 - offset) / length - 1e-6) * length; start + length <= model.duration + 1e-3; start += length) {
    const inside = events.filter((time) => time >= start - 1e-6 && time < start + length - 1e-6);
    phrases.push({ start, end: start + length, count: inside.length, hold: inside.length <= HOLD_MAX, stop: hasStop(inside, start, start + length, beat) });
  }
  return phrases;
}

/** Stretches of 3 or more plain phrases (no hold, no stop) with about the same count: [{from, to}] phrase indexes. */
export function sameRuns(phrases) {
  const found = [];
  let from = 0;
  while (from < phrases.length) {
    if (phrases[from].hold || phrases[from].stop) { from += 1; continue; }
    let to = from;
    let low = phrases[from].count;
    let high = low;
    while (to + 1 < phrases.length && !phrases[to + 1].hold && !phrases[to + 1].stop) {
      const next = phrases[to + 1].count;
      const [newLow, newHigh] = [Math.min(low, next), Math.max(high, next)];
      if (newHigh - newLow > Math.max(SAME_WITHIN, SAME_SHARE * newHigh)) break;
      [low, high, to] = [newLow, newHigh, to + 1];
    }
    if (to - from + 1 >= MIN_RUN) found.push({ from, to });
    from = to + 1;
  }
  return found;
}

/** rhythm_arc: 3 or more 2-bar phrases in a row about as busy, with no hold, stop or doubling. */
export function rhythmArc(model, ctx) {
  if (!(model.rhythm?.bpm > 0)) {
    if (model.audio && model.duration >= 8) ctx.note("rhythm_arc did not run: the project has no rhythm (a song's bar grid). fit_music sets it from the song's beats, or set the project's rhythm {bpm, offset}.");
    return [];
  }
  const phrases = phrasesOf(model);
  return sameRuns(phrases).map(({ from, to }) => {
    const run = phrases.slice(from, to + 1);
    const counts = run.map((phrase) => phrase.count);
    const change = run[2];
    const at = sec(run[0].start);
    const until = sec(run.at(-1).end);
    return {
      rule: "rhythm_arc", severity: "warn", at, until,
      measured: `${run.length} phrases of 2 bars (${at}s to ${until}s) with ${counts.join(", ")} events`,
      required: `no 3 phrases in a row within ${SAME_WITHIN} event or ${SAME_SHARE * 100}% of each other with no hold (${HOLD_MAX} event or fewer), stop (${STOP_BEATS} beats of stillness) or doubling`,
      message: `${ctx.sceneName}: the same pace for ${run.length} phrases from ${at}s to ${until}s (${counts.join(", ")} events per 2 bars); it reads as one tempo.`,
      fix: { kind: "hint", text: `vary the 3rd phrase (${sec(change.start)}s to ${sec(change.end)}s): hold one shot for its 2 bars, stutter 3 quick cuts then stop, leave a beat of black, or double its cuts; then change again every 2 phrases.` },
    };
  });
}
