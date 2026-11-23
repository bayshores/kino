// A song file as the scene plays it: one audio layer, or several that cut the same file into pieces
// (a bar cut out, a loop repeated, a piece at another speed). Everything measured on the file (its
// sections, drop, outro, hits, bar lines) is in file seconds; this maps it to scene seconds through
// every layer that plays the file, so a song cut into pieces is read the way it sounds.
//
//   songPlays(scene, src)           the stretches of the file the scene plays: [{layer, start, end, from, to, full, at(t)}]
//   heardAt(plays, fileTime)        the scene seconds at which a file second is heard (none when no piece plays it)
//   mapSongSections(plays, parts)   section-like marks [{at, kind, ...}] moved to scene seconds, unplayed ones dropped
//
// Cue rule (the one fit_music uses, placeSections): a change in a stretch of the file that no piece
// plays is never heard, so it is dropped, not moved to the join. A change inside a piece's fade in
// (a piece that starts after the scene's start) is heard when the fade reaches full volume.
// A piece the scene plays backwards is left out (a reversed song has no steady place for a cue).
import { animatesSpeed } from "./animation.js";
import { isReversed } from "./mediaTime.js";
import { fadeLength } from "./musicMap.js";
import { mediaPlaybackRange, mediaSceneTime, mediaSoundTime } from "./playback.js";

const EPS = 1e-6;
const round3 = (value) => Math.round(value * 1000) / 1000;
const isEffect = (layer) => /^sfx-/.test(String(layer?.id ?? ""));
const isMove = (layer) => /^song-(stutter|reverse|tapestop|echo)-\d+/.test(String(layer?.id ?? ""));

// The answers of one revision: scene object -> {src: plays}. A scene is a new object when it changes,
// so this is computed once per revision; entries go with the scene when nothing holds it.
const cache = new WeakMap();

/**
 * The stretches of file `src` that the scene plays, in scene order: one per enabled audible audio
 * audio or video layer with that src (sound effects and a song move's own slices are left out). Each: {layer, start,
 * end (scene seconds), from, to (file seconds), full (the file second its fade in reaches full volume;
 * from for the first piece), at(fileTime) (the scene second of a file second inside from..to)}.
 */
export function songPlays(scene, src) {
  if (!scene || !src) return [];
  let bySrc = cache.get(scene);
  if (!bySrc) { bySrc = new Map(); cache.set(scene, bySrc); }
  if (bySrc.has(src)) return bySrc.get(src);
  const plays = [];
  for (const layer of scene.layers ?? []) {
    if ((layer.type !== "audio" && layer.type !== "video") || layer.src !== src || layer.enabled === false || isEffect(layer) || isMove(layer)) continue;
    if (!(Number(layer.volume ?? 1) > 0) || isReversed(layer)) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (!range) continue;
    const speed = range.remapped || animatesSpeed(layer);
    const [a, b] = speed ? [mediaSoundTime(layer, range.start), mediaSoundTime(layer, range.end)] : [range.offset, range.offset + range.duration];
    const [from, to] = [Math.min(a, b), Math.max(a, b)];
    if (!(to > from)) continue;
    const at = speed ? (time) => mediaSceneTime(layer, time) : (time) => range.start + (time - range.offset);
    const fadeIn = range.start > 1e-3 ? fadeLength(layer, range, 1) : 0;
    const full = fadeIn > 0 ? Math.min(to, from + fadeIn * ((to - from) / (range.end - range.start))) : from;
    plays.push({ layer, start: range.start, end: range.end, from, to, full, at });
  }
  plays.sort((x, y) => x.start - y.start || x.end - y.end);
  bySrc.set(src, plays);
  return plays;
}

/**
 * The scene seconds (earliest first) at which file second `time` is heard: once per piece that plays
 * it. A change in a piece's fade in is heard at full volume; `fade: false` keeps the file's own
 * second (for a beat or bar grid, which is where the sound is, not where it is loud).
 */
export function heardAt(plays, time, { fade = true } = {}) {
  const found = [];
  for (const play of plays) {
    if (!(time >= play.from - EPS && time < play.to - EPS)) continue;
    const scene = play.at(fade ? Math.max(time, play.full) : time);
    if (Number.isFinite(scene) && scene >= play.start - EPS && scene <= play.end + EPS) found.push(round3(scene));
  }
  return found.sort((x, y) => x - y);
}

/**
 * The loudest change of a song as the scene plays it, {time, kind} in scene seconds, or null: the
 * section start with the most weight that is heard (not the intro or outro, nor one the song
 * starts in), through every piece of the file.
 */
export function loudestPlayed(scene, src, sections) {
  const plays = songPlays(scene, src);
  if (!plays.length) return null;
  const top = mapSongSections(plays, (sections ?? []).filter((part) => part.kind !== "intro" && part.kind !== "outro" && Number.isFinite(part.weight)))
    .filter((part) => part.at > plays[0].start + 1e-3 && part.file > plays.reduce((least, play) => Math.min(least, play.from), Infinity) + EPS)
    .sort((a, b) => b.weight - a.weight || a.at - b.at)[0];
  return top ? { time: round3(top.at), kind: top.kind } : null;
}

/**
 * Marks of the file [{at, kind, weight?, ...}] (file seconds) as the scene plays them: [{...mark, at
 * (scene seconds), file: the file second}], earliest first. A mark no piece plays is dropped; one a
 * loop plays twice appears twice.
 */
export function mapSongSections(plays, parts) {
  const mapped = [];
  for (const part of parts ?? []) {
    if (!Number.isFinite(part?.at)) continue;
    for (const at of heardAt(plays, part.at)) mapped.push({ ...part, at, file: part.at });
  }
  return mapped.sort((x, y) => x.at - y.at);
}
