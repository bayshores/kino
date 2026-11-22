// Selects: a project's hero moments, ranked before the story is written (look {mode:"heroes"},
// a heroes: block in look source and the board). Editors pick the best moments first and put
// them on the song's pivots; this ranks them by measured signals only.
//
// 1. fileMoments (pure): from one clip's footage measure (analyze.mjs .footage-v2: 4 samples a
//    second and its events) and its loudness curve (.loudness-v1), up to PER_FILE candidate
//    moments, each with raw numbers: motion (flow, frame widths a second), change (frame
//    difference), impact (event confidence), loud (dB rise of the sound), light (event or
//    brightness jump), reveal (a subject's share when none was there a second before), face (the
//    largest face's share of the frame; drawn footage reads 0, so it is one signal of many) and
//    look (numbers for how unlike the rest it is).
// 2. rankHeroes (pure): every file's moments together. Each signal becomes a percentile over all
//    the moments, "unlike" is the distance from the average look, and a moment scores by its
//    weighted mean and its best signal. Picked best first, GAP seconds apart in one file and at
//    most a few a file, so one clip cannot fill the list.
// 3. createHeroCache: a file's moments are made once, kept beside it as .heroes-v1 with the
//    file's size and modified time (the key), and in memory (at most LIMIT files, oldest first).
import { randomUUID } from "node:crypto";
import { readFile, rename, rm, stat, writeFile } from "node:fs/promises";

export const HEROES_VERSION = 1;
/** Candidate moments kept a file, seconds between two of one file, and files kept in memory. */
export const PER_FILE = 8;
export const GAP = 1.5;
const LIMIT = 500;
/** The heroes a project lists, and how many the board places. */
export const HEROES_MOST = 15;
export const HEROES_PLACED = 3;

const r2 = (value) => Math.round(value * 100) / 100;
const r3 = (value) => Math.round(value * 1000) / 1000;
const area = (box) => (Array.isArray(box) && box.length >= 4 ? Math.max(0, box[2]) * Math.max(0, box[3]) : 0);
const largest = (boxes) => (Array.isArray(boxes) ? boxes.reduce((best, box) => Math.max(best, area(box)), 0) : 0);
// A sample's subject: its largest face, body or subject-mask box (share of the frame), or null
// when that sample was not read for subjects.
function subjectOf(sample) {
  const lists = [sample.faces, sample.people, sample.foreground].filter(Array.isArray);
  return lists.length ? Math.max(0, ...lists.map(largest)) : null;
}

// The signals at time t: the raw numbers, each 0 or more (null when not measured).
function signalsAt(t, samples, events, curve) {
  const near = samples.filter((sample) => Math.abs(sample.t - t) <= 0.5);
  const most = (key) => near.reduce((best, sample) => (Number.isFinite(sample[key]) ? Math.max(best ?? 0, sample[key]) : best), null);
  const eventMost = (kind, within = 0.3) => events.filter((event) => event.kind === kind && Math.abs(event.t - t) <= within)
    .reduce((best, event) => Math.max(best, Number(event.confidence) || 0), 0);
  // Brightness half a second after against half a second before.
  const lumaNear = (at) => samples.reduce((best, sample) => (Math.abs(sample.t - at) < Math.abs(best.t - at) ? sample : best), samples[0]).luma ?? 0;
  const jump = Math.abs(lumaNear(t + 0.5) - lumaNear(t - 0.5));
  // The sound's rise into t (dB every half second): this half second against the two before.
  let loud = 0;
  if (Array.isArray(curve) && curve.length > 2) {
    const index = Math.min(curve.length - 1, Math.floor(t / 0.5));
    const before = curve.slice(Math.max(0, index - 2), index);
    if (before.length && curve[index] > -40) loud = Math.max(0, curve[index] - Math.min(...before));
  }
  // A subject where none was 0.5 to 1.5 s before.
  const read = samples.filter((sample) => subjectOf(sample) !== null);
  const now = read.filter((sample) => Math.abs(sample.t - t) <= 0.5).reduce((best, sample) => Math.max(best, subjectOf(sample)), 0);
  const earlier = read.filter((sample) => sample.t >= t - 1.5 && sample.t <= t - 0.5);
  const reveal = now > 0.01 && earlier.length && earlier.every((sample) => subjectOf(sample) < 0.005) ? now : 0;
  const face = near.reduce((best, sample) => Math.max(best, largest(sample.faces)), 0);
  const at = near.reduce((best, sample) => (Math.abs(sample.t - t) < Math.abs(best.t - t) ? sample : best), near[0] ?? samples[0]);
  return {
    motion: most("motion"), change: most("change") ?? 0, impact: eventMost("impact"), loud: r2(loud),
    light: Math.max(eventMost("light", 0.5), jump), reveal: r3(reveal), face: r3(face),
    look: [r3(at?.luma ?? 0), r3(most("change") ?? 0), r3(most("motion") ?? 0), r3(face), r3(now)],
  };
}

// How strong a moment is within its own file, before the project ranks it (fixed scales).
const SCALES = { motion: 0.5, change: 0.12, impact: 1, loud: 12, light: 0.25, reveal: 0.25, face: 0.2 };
function strength(signals) {
  return Object.entries(SCALES).reduce((sum, [key, scale]) => sum + Math.min(1, (signals[key] ?? 0) / scale), 0);
}

/**
 * Up to PER_FILE candidate moments of one clip: [{t, motion, change, impact, loud, light, reveal,
 * face, look}], strongest first. `measured` is its footage measure (analyze.mjs), `loudness` its
 * loudness ({curve}) or null for a clip with no sound.
 */
export function fileMoments(measured, { loudness = null } = {}) {
  const samples = Array.isArray(measured?.samples) ? measured.samples.filter((sample) => Number.isFinite(sample?.t)) : [];
  if (!samples.length) return [];
  const events = Array.isArray(measured.events) ? measured.events.filter((event) => Number.isFinite(event?.t)) : [];
  const curve = Array.isArray(loudness?.curve) ? loudness.curve : null;
  const end = Number(measured.duration) || samples.at(-1).t;
  // Where to look: every event, the biggest frame differences, brightness jumps, subjects entering.
  const times = new Set(events.map((event) => event.t));
  [...samples].sort((a, b) => (b.change ?? 0) - (a.change ?? 0)).slice(0, 6).forEach((sample) => times.add(sample.t));
  samples.forEach((sample, index) => {
    const before = samples[index - 2];
    if (before && Math.abs((sample.luma ?? 0) - (before.luma ?? 0)) > 0.12) times.add(sample.t);
    const was = before ? subjectOf(before) : null;
    if (was !== null && was < 0.005 && subjectOf(sample) > 0.01) times.add(sample.t);
  });
  if (curve) curve.forEach((db, index) => { if (index > 1 && db > -40 && db - Math.min(curve[index - 1], curve[index - 2]) >= 6) times.add(index * 0.5); });
  // Not on a clip's first or last frames: a found clip starts on the cut that made it.
  const edge = Math.min(0.4, end * 0.15);
  const candidates = [...times].filter((t) => t >= edge && t <= end - edge / 2)
    .map((t) => ({ t: r2(t), ...signalsAt(t, samples, events, curve) }))
    .map((moment) => ({ moment, strength: strength(moment) }))
    .sort((a, b) => b.strength - a.strength || a.moment.t - b.moment.t);
  const kept = [];
  for (const { moment } of candidates) {
    if (kept.length >= PER_FILE) break;
    if (kept.some((other) => Math.abs(other.t - moment.t) < GAP)) continue;
    kept.push(moment);
  }
  return kept;
}

// The signals a hero can be picked for, their weight, and how a reason names each.
const SIGNALS = [
  { key: "impact", weight: 1.2, says: (m) => `impact ${r2(m.impact)}` },
  { key: "motion", weight: 1, says: (m) => `motion ${r2(m.motion)} fw/s` },
  { key: "change", weight: 0.6, says: (m) => `frame change ${r2(m.change)}` },
  { key: "loud", weight: 0.8, says: (m) => `sound +${Math.round(m.loud)} dB` },
  { key: "light", weight: 0.8, says: (m) => `light change ${r2(m.light)}` },
  { key: "reveal", weight: 0.9, says: (m) => `subject enters (${Math.round(m.reveal * 100)}% of frame)` },
  { key: "face", weight: 0.5, says: (m) => `face ${Math.round(m.face * 100)}% of frame` },
  { key: "line", weight: 0.8, says: (m) => `says "${String(m.line).slice(0, 40)}"` },
  { key: "unlike", weight: 0.8, says: () => "unlike the rest" },
];

// The share of `values` at or under each value, 0 for a value of 0 or less (not measured or none).
function percentiles(values) {
  const sorted = values.filter((value) => value > 0).sort((a, b) => a - b);
  return values.map((value) => {
    if (!(value > 0) || !sorted.length) return 0;
    let low = 0, high = sorted.length;
    while (low < high) { const mid = (low + high) >> 1; if (sorted[mid] <= value) low = mid + 1; else high = mid; }
    // Over every moment, so a signal few moments have counts for more where it is.
    return (values.length - sorted.length + low) / values.length;
  });
}

/**
 * The project's heroes, best first: files [{src, name, moments (fileMoments), lines?: [{start,
 * text}]}] → [{src, name, t, score (0 to 100), reason, signals: {key: percentile}}], at most
 * `most`, GAP seconds apart within a file and at most `perFile` from one file (default: a fair
 * share, 2 or more). A line said (a transcript line's start) joins the moment within a second of
 * it, or becomes a moment of its own.
 */
export function rankHeroes(files, { most = HEROES_MOST, perFile = null } = {}) {
  const all = [];
  for (const file of files ?? []) {
    const moments = (file.moments ?? []).map((moment) => ({ ...moment, src: file.src, name: file.name }));
    for (const line of file.lines ?? []) {
      if (!Number.isFinite(line?.start) || !line.text) continue;
      const near = moments.find((moment) => Math.abs(moment.t - line.start) <= 1);
      if (near) near.line ??= line.text;
      else moments.push({ t: r2(line.start), line: line.text, src: file.src, name: file.name, look: null });
    }
    all.push(...moments);
  }
  if (!all.length) return [];
  // How unlike the rest: the distance of a moment's look numbers from their average, each number
  // in standard deviations over all the moments.
  const looks = all.filter((moment) => Array.isArray(moment.look));
  const size = looks[0]?.look.length ?? 0;
  const mean = Array.from({ length: size }, (_, k) => looks.reduce((sum, moment) => sum + moment.look[k], 0) / looks.length);
  const spread = mean.map((average, k) => Math.sqrt(looks.reduce((sum, moment) => sum + (moment.look[k] - average) ** 2, 0) / looks.length) || 1);
  for (const moment of all) {
    moment.unlike = Array.isArray(moment.look) && looks.length >= 3
      ? r2(Math.sqrt(moment.look.reduce((sum, value, k) => sum + ((value - mean[k]) / spread[k]) ** 2, 0))) : 0;
  }
  const ranks = Object.fromEntries(SIGNALS.map(({ key }) => [key, percentiles(all.map((moment) => (key === "line" ? (moment.line ? 1 : 0) : Number(moment[key]) || 0)))]));
  const totalWeight = SIGNALS.reduce((sum, signal) => sum + signal.weight, 0);
  const scored = all.map((moment, index) => {
    const signals = Object.fromEntries(SIGNALS.map(({ key }) => [key, r2(ranks[key][index])]));
    const mean = SIGNALS.reduce((sum, signal) => sum + signal.weight * signals[signal.key], 0) / totalWeight;
    const best = Math.max(...SIGNALS.map((signal) => (signal.weight * signals[signal.key]) / 1.2));
    // The reason names its signals in the top quarter (its best one at least), strongest first.
    const order = [...SIGNALS].filter((signal) => signals[signal.key] > 0).sort((a, b) => b.weight * signals[b.key] - a.weight * signals[a.key]);
    const top = [...order.slice(0, 1), ...order.slice(1).filter((signal) => signals[signal.key] >= 0.75)].slice(0, 3);
    const reason = top.map((signal) => `${signal.says(moment)} (top ${Math.max(1, Math.round((1 - signals[signal.key]) * 100))}%)`).join(" · ") || "no strong signal";
    return { src: moment.src, name: moment.name, t: moment.t, score: Math.round(100 * (0.5 * mean + 0.5 * best)), reason, signals };
  }).sort((a, b) => b.score - a.score || a.t - b.t);
  const fileCount = new Set(all.map((moment) => moment.src)).size;
  const cap = perFile ?? Math.max(2, Math.ceil((2 * most) / fileCount));
  const picked = [];
  for (const hero of scored) {
    if (picked.length >= most) break;
    const same = picked.filter((other) => other.src === hero.src);
    if (same.length >= cap || same.some((other) => Math.abs(other.t - hero.t) < GAP)) continue;
    picked.push(hero);
  }
  return picked;
}

/** One line a hero: "1 F43.31 4.2 s · 82 · impact 0.9 (top 3%) · …". */
export function heroLine(hero, index) {
  return `${index + 1} ${hero.name} ${hero.t.toFixed(1)} s · ${hero.score} · ${hero.reason}`;
}

/**
 * Where the top `count` heroes are in the edit: plays [{src, from, to (file seconds the layer
 * plays), at (file seconds → scene seconds)}] → [{hero, at (scene seconds) or null}].
 */
export function heroPlaces(heroes, plays, count = HEROES_PLACED) {
  return heroes.slice(0, count).map((hero) => {
    const play = plays.find((item) => item.src === hero.src && hero.t >= item.from - 0.05 && hero.t <= item.to + 0.05);
    return { hero, at: play ? r2(play.at(hero.t)) : null };
  });
}

/**
 * The board's fact (advice, never a gate): "heroes in the edit: 1 F43.31 4.2 s at 12.3 s · 2 …
 * not in the edit · …", then what to do with the ones left out. `pivots` names the song's hook,
 * turn and payoff when the board knows them.
 */
export function heroPlacesLine(places, { pivots = "the hook, the turn and the payoff" } = {}) {
  if (!places.length) return null;
  const parts = places.map(({ hero, at }, index) => `${index + 1} ${hero.name} ${hero.t.toFixed(1)} s ${at === null ? "not in the edit" : `at ${at.toFixed(1)} s`}`);
  const missing = places.filter((place) => place.at === null).length;
  // TODO(music map): name the song section of each place with engine/musicMap.js sectionAt(map, t)
  // once that branch is merged, and the pivots from its section kinds.
  const advice = missing ? ` Put the top ${places.length} on ${pivots} (look {mode:"heroes"} shows them).` : "";
  return `heroes in the edit: ${parts.join(" · ")}.${advice}`;
}

/**
 * A file's moments, made once: `moments(file, make)` answers the kept moments for the file's
 * size and modified time (memory, then the .heroes-v1 file beside it), else make() (null: not
 * made, nothing kept) and keeps its answer. `read` true reads kept answers only.
 */
export function createHeroCache({ limit = LIMIT } = {}) {
  const memory = new Map();
  const remember = (key, value) => {
    memory.delete(key);
    memory.set(key, value);
    while (memory.size > limit) memory.delete(memory.keys().next().value);
    return value;
  };
  async function moments(file, make = null) {
    let info;
    try { info = await stat(file); } catch { return null; }
    const key = `${file}|${info.size}|${info.mtimeMs}`;
    if (memory.has(key)) return remember(key, memory.get(key));
    const sidecar = `${file}.heroes-v${HEROES_VERSION}`;
    try {
      const saved = JSON.parse(await readFile(sidecar, "utf8"));
      if (saved?.version === HEROES_VERSION && saved.size === info.size && saved.mtimeMs === info.mtimeMs && Array.isArray(saved.moments)) return remember(key, saved.moments);
    } catch { /* Missing or old: made again. */ }
    if (!make) return null;
    const made = await make();
    if (!Array.isArray(made)) return null;
    const temporary = `${sidecar}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify({ version: HEROES_VERSION, size: info.size, mtimeMs: info.mtimeMs, moments: made }), { mode: 0o600, flag: "wx" });
      await rename(temporary, sidecar);
    } catch { /* Still an answer when the folder cannot be written. */ }
    finally { await rm(temporary, { force: true }).catch(() => {}); }
    return remember(key, made);
  }
  return { moments, get size() { return memory.size; } };
}
