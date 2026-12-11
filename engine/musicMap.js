// A song as text an agent can direct to: its sections on the bar grid, and facts for every place an
// edit cuts, jumps or joins the song. Everything here is measured (backend/song-shape.mjs: bars,
// sections, seams, vocal spans, a chroma per bar); nothing is guessed by a model, and nothing here
// is a gate: a join off the phrase edge is a fact with the call that moves it, the agent decides.
//
//   buildMusicMap(shape, {name})   the map of one song (the .song result: sections, bars, voice, chroma, marks)
//   sectionAt(map, time)           the section playing at a song second: {kind, from, to, ...} (the Move Bank's call)
//   musicMapText(map)              the map as at most 15 lines
//   songJoins(scene, maps, ...)    the facts of every song cut, jump and join in a scene
//   joinsText(joins)               them as lines
import { volumeAt } from "./animation.js";
import { mediaPlaybackRange } from "./playback.js";
import { barIndexAt, barOf } from "./songBars.js";

const round = (value, places = 1) => Math.round(value * 10 ** places) / 10 ** places;
const clamp100 = (value) => Math.round(Math.max(0, Math.min(100, value)));
const mean = (list) => (list.length ? list.reduce((sum, value) => sum + value, 0) / list.length : 0);
const median = (list) => { const sorted = [...list].sort((a, b) => a - b); return sorted.length ? sorted[Math.floor(sorted.length / 2)] : 0; };
const percentile = (list, share) => { const sorted = [...list].sort((a, b) => a - b); return sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(share * (sorted.length - 1)))] : 0; };

const ENERGY_RANGE = 24; // dB under the loudest bar that reads as energy 0
const MIN_SECTION_BARS = 2; // a boundary closer than this to a stronger one is dropped
const ON_BAR = 0.06; // a point this close (seconds) to a beat or bar line is on it
const FADE_OK = 0.003; // a fade this long (seconds) hides a cut
const VOCAL_SHARE = 0.5;
const SOME_VOCAL_SHARE = 0.15;
const MAX_LINES = 15;

// ---------------------------------------------------------------- key

const NOTES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
// Krumhansl and Kessler's key profiles (1982): how much each pitch class belongs to a major or minor key.
const MAJOR = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR = [6.33, 2.68, 3.52, 5.38, 2.6, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

function correlation(a, b) {
  const [ma, mb] = [mean(a), mean(b)];
  let dot = 0; let na = 0; let nb = 0;
  for (let i = 0; i < a.length; i += 1) { dot += (a[i] - ma) * (b[i] - mb); na += (a[i] - ma) ** 2; nb += (b[i] - mb) ** 2; }
  return na > 0 && nb > 0 ? dot / Math.sqrt(na * nb) : 0;
}

/** The key of a 12-value chroma (C first): {tonic, minor, name, score} (name "Am", "C"), or null for no sound. */
export function keyOf(chroma) {
  if (!chroma || !chroma.some((value) => value > 0)) return null;
  let best = null;
  for (let tonic = 0; tonic < 12; tonic += 1) {
    for (const [minor, profile] of [[false, MAJOR], [true, MINOR]]) {
      const score = correlation(chroma, profile.map((_, i) => profile[(i - tonic + 12) % 12]));
      if (!best || score > best.score) best = { tonic, minor, name: `${NOTES[tonic]}${minor ? "m" : ""}`, score: round(score, 2) };
    }
  }
  return best;
}

/** Steps apart on the circle of fifths (0 to 6) of two keys, a minor key counted as its relative major (Am and C are 0). */
export function keyDistance(a, b) {
  if (!a || !b) return null;
  const major = (key) => (key.minor ? (key.tonic + 3) % 12 : key.tonic);
  const fifths = (tonic) => (tonic * 7) % 12; // C 0, G 1, D 2 ...
  const gap = Math.abs(fifths(major(a)) - fifths(major(b)));
  return Math.min(gap, 12 - gap);
}

const sumChroma = (rows) => {
  const sum = new Array(12).fill(0);
  for (const row of rows) for (let i = 0; i < 12; i += 1) sum[i] += row?.[i] ?? 0;
  return sum;
};
const cosine = (a, b) => {
  let dot = 0; let na = 0; let nb = 0;
  for (let i = 0; i < a.length; i += 1) { dot += a[i] * b[i]; na += a[i] * a[i]; nb += b[i] * b[i]; }
  return na > 0 && nb > 0 ? dot / Math.sqrt(na * nb) : null;
};

// ---------------------------------------------------------------- the map

const energyOf = (db) => clamp100(((ENERGY_RANGE + db) / ENERGY_RANGE) * 100);

function phraseGrid(starts) {
  // Phrases are 4 bars (8 for a big one). Which bar of 4 (and of 8) starts them is the phase that most
  // of the song's edges fall on (weighted by how near each was to a bar line), the first bar wins a tie.
  const score = (modulus) => Array.from({ length: modulus }, (_, phase) => starts.reduce((sum, edge) => sum + (edge.bar % modulus === phase ? edge.weight : 0), 0));
  const four = score(4);
  const p4 = four.indexOf(Math.max(...four));
  const eight = score(8).map((value, phase) => (phase % 4 === p4 ? value : -1));
  return { four: p4, eight: eight.indexOf(Math.max(...eight)) };
}

/** 8 or 4 when `bar` starts a phrase of that many bars, else 0. */
function edgeOf(grid, bar) {
  if (((bar - grid.eight) % 8 + 8) % 8 === 0) return 8;
  if (((bar - grid.four) % 4 + 4) % 4 === 0) return 4;
  return 0;
}

function vocalsIn(map, from, to) {
  if (!map.vocalsMeasured) return null;
  let covered = 0;
  for (const [a, b] of map.voice) covered += Math.max(0, Math.min(b, to) - Math.max(a, from));
  const share = covered / Math.max(0.001, to - from);
  return share >= VOCAL_SHARE ? "vocals" : share >= SOME_VOCAL_SHARE ? "some vocals" : "no vocals";
}

/**
 * The map of one song from its saved shape {seconds, sections, bars: {lines, all, out, last}, voice,
 * vocals, chroma, marks}: {name, seconds, bar, bpm, lines, energy, key, phrase, voice, vocalsMeasured,
 * chroma, sections: [{from, to, bar, bars, kind, energy, vocals, key, edge, noKick}]}, or null when the
 * song has no bar grid. Section kinds: intro, verse, build, drop, break, bridge, chorus, outro. The
 * shape's own sections (low band in or out, a build before a drop, the outro) give drop, break, build
 * and outro; the novelty peaks (marks) split the rest, named by energy and place.
 */
export function buildMusicMap(shape, { name = "the song" } = {}) {
  const lines = shape?.bars?.lines;
  if (!Array.isArray(lines) || lines.length < 4) return null;
  const bar = median(lines.slice(1).map((time, i) => time - lines[i]));
  const lastBar = Number.isInteger(shape.bars.last?.bar) ? shape.bars.last.bar : lines.length - 1;
  const total = lastBar + 1;
  const energy = (shape.bars.all ?? []).map(energyOf);
  const out = new Set(shape.bars.out ?? []);
  const voice = Array.isArray(shape.voice) ? shape.voice : [];
  const map = { name, seconds: shape.seconds ?? lines.at(-1) + bar, bar: round(bar, 3), bpm: round(240 / bar, 0), lines, energy, voice, vocalsMeasured: shape.vocals === "whisper", chroma: shape.chroma ?? null };

  // Boundaries on bar lines: the shape's sections (they name themselves) and the novelty peaks.
  const found = [{ bar: 0, kind: null, weight: 1 }];
  // An edge counts for the phrase grid by how near it was to a bar line (a drop exactly on one is the surest sign).
  const sure = (at, index) => Math.max(0.1, 1 - (2 * Math.abs(at - lines[index])) / bar);
  const edgeAt = (at, kind, weight) => { const index = Math.min(total - 1, barIndexAt(lines, at)); return { bar: index, kind, weight: weight * sure(at, index) }; };
  for (const part of shape.sections ?? []) found.push(edgeAt(part.at, part.kind, part.kind === "drop" ? 2 : 1.5));
  for (const at of shape.marks ?? []) found.push(edgeAt(at, null, 1));
  found.sort((a, b) => a.bar - b.bar || (b.kind ? 1 : 0) - (a.kind ? 1 : 0));
  const kept = [];
  for (const edge of found) {
    const last = kept.at(-1);
    if (last && edge.bar === last.bar) { if (!last.kind && edge.kind) Object.assign(last, edge); continue; }
    if (last && edge.bar - last.bar < MIN_SECTION_BARS) {
      if (edge.kind && !last.kind && last.bar > 0) kept.pop();
      else if (!edge.kind || last.kind) continue;
    }
    kept.push({ ...edge });
  }
  map.phrase = phraseGrid(kept.filter((edge) => edge.bar > 0 || edge.kind));
  const loud = percentile(energy.slice(0, total), 0.75);
  const hasDrop = kept.some((edge) => edge.kind === "drop");
  let seenLoud = false;
  map.sections = kept.map((edge, index) => {
    const end = kept[index + 1]?.bar ?? total;
    const span = energy.slice(edge.bar, end);
    const level = mean(span);
    const quiet = [...Array(end - edge.bar).keys()].filter((i) => out.has(edge.bar + i)).length / Math.max(1, end - edge.bar) >= 0.5;
    let kind = edge.kind;
    if (!kind) {
      if (index === 0) kind = "intro";
      else if (level >= loud - 6) kind = hasDrop ? "drop" : "chorus";
      else if (level < loud - 15 || quiet) kind = end >= total && seenLoud ? "outro" : "break";
      else kind = seenLoud ? "bridge" : "verse";
    }
    if (kind === "drop" || kind === "chorus") seenLoud = true;
    const from = edge.bar === 0 ? 0 : lines[edge.bar];
    const to = end >= total ? Math.min(map.seconds, shape.bars.last?.end ?? lines[total - 1] + bar) : lines[end];
    const key = map.chroma ? keyOf(sumChroma(map.chroma.slice(edge.bar, end))) : null;
    return { from: round(from, 3), to: round(to, 3), bar: edge.bar, bars: end - edge.bar, kind, energy: clamp100(level), vocals: vocalsIn(map, from, to), key: key?.name ?? null, edge: edgeOf(map.phrase, edge.bar), noKick: quiet };
  });
  map.key = map.chroma ? keyOf(sumChroma(map.chroma.slice(0, total))) : null;
  return map;
}

/** The section playing at song second `time` (before the first: the first; after the last: the last): {kind, from, to, bar, bars, energy, ...}, or null without a map. */
export function sectionAt(map, time) {
  const sections = map?.sections;
  if (!sections?.length) return null;
  let found = sections[0];
  for (const part of sections) if (part.from <= time + 1e-6) found = part;
  return found;
}

/** The map as lines (at most MAX_LINES; the smallest sections fold into one line when there are more). */
export function musicMapText(map, { limit = MAX_LINES } = {}) {
  if (!map) return "music: no steady beat, so no bar grid and no map (the song's sections are in `song sections:`)";
  const phrase = (bar) => `bar ${bar + 1}`;
  const head = `music ${map.name}: ${round(map.seconds, 1)} s, ${map.lines.length} bars of ${round(map.bar, 2)} s (${map.bpm} bpm)${map.key ? `, key ${map.key.name}` : ""}; 4-bar phrases start on ${phrase(map.phrase.four)}, 8-bar on ${phrase(map.phrase.eight)}${map.vocalsMeasured ? "" : "; vocals not measured"}; bars count from 1, e = energy 0-100`;
  const rows = map.sections.map((part) => {
    const edge = part.edge === 8 ? "an 8-bar edge" : part.edge === 4 ? "a 4-bar edge" : "off the phrase grid";
    return `  ${part.kind.padEnd(6)} ${part.from.toFixed(1)}-${part.to.toFixed(1)} s, bars ${part.bar + 1}-${part.bar + part.bars}, e${part.energy}${part.noKick ? ", no kick" : ""}${part.vocals ? `, ${part.vocals}` : ""}${part.key ? `, ${part.key}` : ""}, ${part.edge ? "starts on " : "starts "}${edge}`;
  });
  const room = Math.max(1, limit - 1);
  if (rows.length > room) rows.splice(room - 1, rows.length - room + 1, `  and ${rows.length - room + 1} more sections up to ${map.sections.at(-1).to.toFixed(1)} s`);
  return [head, ...rows].join("\n");
}

// ---------------------------------------------------------------- joins

/** Where song second `t` falls: the bar (1-based), the beat (1 to 4.9), and whether it is on a beat. */
function position(map, t) {
  const lines = map.lines;
  const index = barOf(lines, t);
  const length = (lines[index + 1] ?? lines[index] + map.bar) - lines[index];
  const beat = Math.max(0, (t - lines[index]) / length) * 4;
  const near = Math.round(beat);
  const away = Math.abs(beat - near) * (length / 4);
  const onBar = near === 0 || near === 4;
  const bar = index + (near === 4 ? 1 : 0);
  return { bar, beat: round(beat + 1, 1), on: away <= ON_BAR ? (onBar ? "the 1" : `beat ${near + 1}`) : null, startsBar: away <= ON_BAR && onBar };
}

/** The nearest phrase edge (a 4-bar edge) to song second `t`: {t, bar}. */
function nearestEdge(map, t) {
  let best = null;
  for (let bar = 0; bar < map.lines.length; bar += 1) {
    if (edgeOf(map.phrase, bar) === 0) continue;
    if (!best || Math.abs(map.lines[bar] - t) < Math.abs(best.t - t)) best = { t: round(map.lines[bar], 3), bar: bar + 1 };
  }
  return best;
}

/**
 * What one side of a join hears: `t` a song second, `side` "left" (the song up to t) or "right" (from t).
 * {t, bar, beat, on, edge, kind, energy, key, chroma, sung, nearest}: edge 8, 4 or 0 (the phrase edge it
 * is on), sung (a voice sings across t, so the cut lands inside a sung line).
 */
export function sideFacts(map, t, side) {
  const p = position(map, t);
  const near = side === "left" ? t - 0.01 : t + 0.01;
  const part = sectionAt(map, near);
  const here = barOf(map.lines, near);
  // The 2 bars heard on that side (up to t, or from t), for a steadier key than one bar's.
  const rows = side === "left" ? map.chroma?.slice(Math.max(0, here - 1), here + 1) : map.chroma?.slice(here, here + 2);
  const chroma = rows?.length ? sumChroma(rows) : null;
  const sung = map.vocalsMeasured && map.voice.some(([from, to]) => t > from + 0.3 && t < to - 0.3);
  const edge = p.startsBar ? edgeOf(map.phrase, p.bar) : 0;
  return { t: round(t, 2), bar: p.bar + 1, beat: p.beat, on: p.on, edge, kind: part?.kind ?? null, energy: map.energy[Math.min(here, map.energy.length - 1)] ?? null, key: chroma ? keyOf(chroma) : null, chroma, sung, nearest: edge ? null : nearestEdge(map, t) };
}

const where = (side) => `bar ${side.bar} ${side.on ? (side.on === "the 1" ? "on the 1" : `on ${side.on}`) : `beat ${side.beat} (mid-beat)`}`;

/** The length of the fade at a piece's start (dir 1) or end (dir -1), in seconds: 0 when it starts at full volume. */
export function fadeLength(layer, range, dir) {
  const edge = dir > 0 ? range.start : range.end - 1e-4;
  const plateau = volumeAt(layer, (range.start + range.end) / 2);
  if (!(plateau > 0)) return 0;
  const reaches = (t) => volumeAt(layer, dir > 0 ? edge + t : edge - t) >= plateau * 0.95;
  if (reaches(0)) return 0;
  for (let t = 0.002; t <= Math.min(4, range.end - range.start); t += 0.002) if (reaches(t)) return round(t, 3);
  return round(Math.min(4, range.end - range.start), 3);
}

const isEffect = (layer) => /^sfx-/.test(String(layer?.id ?? ""));
const isMove = (layer) => /^song-(stutter|reverse|tapestop|echo)-\d+/.test(String(layer?.id ?? ""));

/**
 * The song pieces of a scene, in time order: [{layer, src, start, end, from, to, fadeIn, fadeOut}]
 * (scene seconds; from and to are the song seconds it plays). Only audio layers whose src has a map in
 * `maps`; sound effects, a song move's own slices and clips with a speed or reverse are left out.
 */
export function songPieces(scene, maps) {
  const pieces = [];
  for (const layer of scene.layers ?? []) {
    if (layer.type !== "audio" || !layer.src || layer.enabled === false || isEffect(layer) || isMove(layer) || !maps[layer.src]) continue;
    if (!(Number(layer.volume ?? 1) > 0)) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (!range || range.remapped) continue;
    pieces.push({ layer, src: layer.src, start: range.start, end: range.end, from: range.offset, to: range.offset + range.duration, fadeIn: fadeLength(layer, range, 1), fadeOut: fadeLength(layer, range, -1) });
  }
  return pieces.sort((a, b) => a.start - b.start || a.end - b.end);
}

function clickOf(out, into) {
  const [a, b] = [out >= FADE_OK, into >= FADE_OK];
  const fades = `fade out ${Math.round(out * 1000)} ms, in ${Math.round(into * 1000)} ms`;
  if (a && b) return { risk: "none", text: `no click (${fades})` };
  if (a || b) return { risk: "low", text: `click risk low: only the ${a ? "left" : "right"} side fades (${fades})` };
  return { risk: "high", text: `click risk high: neither side fades (${fades})` };
}

function joinOf(map, mapB, a, b, at, kind, ref) {
  const left = sideFacts(map, a.to, "left");
  const right = sideFacts(mapB, b.from, "right");
  const flags = [];
  if (!left.edge) flags.push(`left is ${left.on ? "off the phrase" : "mid-bar"}`);
  if (!right.edge) flags.push(`right is ${right.on ? "off the phrase" : "mid-bar"}`);
  if (left.sung) flags.push("left cuts through a sung line");
  const step = left.energy != null && right.energy != null ? right.energy - left.energy : null;
  const keys = keyDistance(left.key, right.key);
  const similarity = left.chroma && right.chroma ? cosine(left.chroma, right.chroma) : null;
  const click = clickOf(a.fadeOut, b.fadeIn);
  const advice = [];
  const nameB = ref(b.layer);
  if (!right.edge && right.nearest) advice.push(`enter on the phrase edge: {"op":"update_layer","layer":"${nameB}","properties":{"mediaOffset":${right.nearest.t}}}`);
  if (!left.edge && left.nearest) advice.push(`end ${ref(a.layer)} on the phrase edge at song ${left.nearest.t} s (bar ${left.nearest.bar}): its mediaDuration ${round(a.layer.mediaDuration ?? a.end - a.start, 3)} becomes ${round((a.end - a.start) + left.nearest.t - a.to, 3)} (the join moves ${round(left.nearest.t - a.to, 2)} s; move its fade out and the next piece with it)`);
  return { at: round(at, 2), kind, gap: round(Math.max(0, b.start - a.end), 3), left, right, step, keyDistance: keys, chroma: similarity == null ? null : round(similarity, 2), click, flags, advice, layers: [ref(a.layer), ref(b.layer)] };
}

/**
 * Facts for every place the song is cut, jumped or joined in a scene: `maps` {src: map}, `ref(layer)`
 * names a layer for a call. Each join {at, kind, left, right, step, keyDistance, chroma, click, flags,
 * advice, layers} (gap: seconds of silence between the pieces, on a jump, gap or song change). Kinds: "in" (the song starts mid-song), "jump" (a piece joins one that does not play on
 * from it), "gap" (the song is out for a moment and resumes on its own clock), "song change" (another
 * song), "out" (the song is cut before its own ending). A split that plays on with no gap is no join.
 */
export function songJoins(scene, maps, { ref = (layer) => layer.name ?? layer.id } = {}) {
  const pieces = songPieces(scene, maps);
  const joins = [];
  const first = pieces[0];
  if (first && first.from > 0.3) {
    const right = sideFacts(maps[first.src], first.from, "right");
    const flags = right.edge ? [] : [`starts ${right.on ? "off the phrase" : "mid-bar"}`];
    const advice = !right.edge && right.nearest ? [`enter on the phrase edge: {"op":"update_layer","layer":"${ref(first.layer)}","properties":{"mediaOffset":${right.nearest.t}}}`] : [];
    joins.push({ at: round(first.start, 2), kind: "in", left: null, right, step: null, keyDistance: null, chroma: null, click: first.fadeIn >= FADE_OK ? { risk: "none", text: `no click (fade in ${Math.round(first.fadeIn * 1000)} ms)` } : { risk: "high", text: "click risk high: no fade in" }, flags, advice, layers: [ref(first.layer)] });
  }
  for (let i = 1; i < pieces.length; i += 1) {
    const [a, b] = [pieces[i - 1], pieces[i]];
    const gap = b.start - a.end;
    if (gap > 1) continue; // not one joined song
    const [mapA, mapB] = [maps[a.src], maps[b.src]];
    if (a.src !== b.src) { joins.push(joinOf(mapA, mapB, a, b, b.start, "song change", ref)); continue; }
    const jump = b.from - (a.from + (b.start - a.start));
    if (Math.abs(jump) > 0.05) joins.push(joinOf(mapA, mapB, a, b, b.start, "jump", ref));
    else if (gap >= 0.05) joins.push(joinOf(mapA, mapB, a, b, b.start, "gap", ref));
  }
  const last = pieces.at(-1);
  if (last) {
    const map = maps[last.src];
    const ends = map.sections.at(-1)?.to ?? map.seconds;
    if (last.to < ends - Math.max(0.5, map.bar / 2) && last.to > 0) {
      const left = sideFacts(map, last.to, "left");
      const flags = left.edge ? [] : [`ends ${left.on ? "off the phrase" : "mid-bar"}`];
      if (left.sung) flags.push("cuts through a sung line");
      joins.push({ at: round(last.end, 2), kind: "out", left, right: null, step: null, keyDistance: null, chroma: null, click: last.fadeOut >= FADE_OK ? { risk: "none", text: `no click (fade out ${Math.round(last.fadeOut * 1000)} ms)` } : { risk: "high", text: "click risk high: no fade out" }, flags, advice: !left.edge && left.nearest ? [`end ${ref(last.layer)} on the phrase edge at song ${left.nearest.t} s (bar ${left.nearest.bar}), then fade out`] : [], layers: [ref(last.layer)] });
    }
  }
  return joins;
}

/** Join lines, at most `limit` (the rest folded into one line). */
export function joinsText(joins, { limit = 6 } = {}) {
  if (!joins.length) return "";
  const side = (facts) => `${where(facts)} ${facts.edge ? `(${facts.edge}-bar edge)` : "(off the phrase edge)"}${facts.kind ? `, ${facts.kind} e${facts.energy}` : ""}${facts.key ? `, ${facts.key.name}` : ""}`;
  const lines = joins.slice(0, limit).map((join) => {
    const head = `  ${join.at.toFixed(1)} s ${join.kind}`;
    const sides = join.left && join.right ? `: left song ${join.left.t} s ${side(join.left)} | right song ${join.right.t} s ${side(join.right)}`
      : join.right ? `: from song ${join.right.t} s ${side(join.right)}` : `: to song ${join.left.t} s ${side(join.left)}`;
    const facts = [join.step != null ? `energy ${join.step > 0 ? "+" : ""}${join.step}` : null, join.keyDistance != null ? `key ${join.keyDistance} fifths apart` : null, join.chroma != null ? `chroma ${join.chroma}` : null, join.click.text, ...join.flags].filter(Boolean).join("; ");
    return `${head}${sides}; ${facts}${join.advice.length ? `\n    to move it: ${join.advice.join(" | ")}` : ""}`;
  });
  if (joins.length > limit) lines.push(`  and ${joins.length - limit} more joins`);
  return `song joins (facts, not rules):\n${lines.join("\n")}`;
}
