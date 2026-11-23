// Song moves: kino edits the song itself, the way hard edits do, instead of playing it plainly.
//
//   gap        the song cut for a moment right before a hit, so the hit lands out of silence
//   stutter    one short slice (1/8 or 1/16 note) of the song repeated up to a hit
//   reverse    the hit's own beat played backwards into it
//   muffle     the song low-passed before a hit, opening on the hit
//   tape_stop  from a hit, the song slows to a stop with its pitch falling, like a tape
//   echo_out   the song cut after a hit while the hit's slice echoes, each repeat quieter and darker
//
// How: every move is made of what kino already plays the same way in the dashboard and in every
// export (one mix, export.mjs soundClipMaker): the song layer split around the move
// (splitLayer.js, so each piece reads the file at the same scene times as before), short slices
// of the same file as their own audio layers (mediaReverse plays one backwards; a Speed ramp to 0
// plays one tape-style, pitch following speed: backend/sound-remap.mjs), Volume animations and
// Lowpass animations. No new file is written and nothing is cached: the timeline shows each move
// as its layers, and undo, split and delete work on them like on any layer.
//
// Why (the owner's reference edits, .scratch/anime/studies): s-n7xL8JxZE opens near silent for
// 2.5 s, high-cuts a build (43.3 to 44.9 s) and brings the picture back on the filter's return;
// FD2NdvFsTK0 cuts 4 to 6 frames of silence before a big hit so the hit lands, and stops time.
//
// Every edge a move makes gets a MOVE_FADE fade, so no join clicks.
import { createLayer } from "./model.js";
import { uid, volumeAt } from "./animation.js";
import { mediaPlaybackRange } from "./playback.js";
import { isRemapped } from "./mediaTime.js";
import { splitLayer } from "./splitLayer.js";
import { FIT_NAMES } from "./fitMusic.js";

export const SONG_MOVES = Object.freeze(["gap", "stutter", "reverse", "muffle", "tape_stop", "echo_out"]);
// Moves that lead into the hit at `at` (their window ends there); the others start at it.
const INTO = new Set(["gap", "stutter", "reverse", "muffle"]);
// A join's fade: 4 ms is under any note's attack and long enough that a cut at any sample does not click.
export const MOVE_FADE = 0.004;
// Each move's length in beats when none is given (the brief's vocabulary: a gap is half a beat to
// a beat, a stutter the last half bar, a muffle two bars of build).
export const DEFAULT_BEATS = Object.freeze({ gap: 0.5, stutter: 2, reverse: 1, muffle: 8, tape_stop: 2, echo_out: 4 });
// A slice in beats (a 1/8 note is half a beat).
export const SLICES = Object.freeze({ "1/4": 1, "1/8": 0.5, "1/16": 0.25 });
// A move's hit snaps to a song onset or accent this many frames away, else to a beat (as place_sounds does).
const SNAP_FRAMES = 3;
// Echo: each repeat is ECHO_FEEDBACK of the one before (-6 dB) and darker (its cutoff ECHO_DARKEN of
// the last, from ECHO_FIRST_HZ); repeats under ECHO_FLOOR_DB are left out (guesses from tape echoes).
const ECHO_FEEDBACK = 0.5;
const ECHO_FIRST_HZ = 8000;
const ECHO_DARKEN = 0.6;
const ECHO_FLOOR_DB = -36;
// Muffle: the cutoff it holds, how fast it closes at the window's start and opens before the hit.
export const MUFFLE_HZ = 450;
const MUFFLE_CLOSE = 0.06;
const MUFFLE_OPEN = 0.015;
// Tape stop: the last share of it fades out, where the slowed sound is only rumble.
const TAPE_FADE_SHARE = 0.25;
const MAX_SLICES = 16;
const MIN_PIECE = 1 / 60;
// The audio layers a move adds: song-<kind>-<n>.
const MOVE_ID = /^song-(stutter|reverse|tapestop|echo)-\d+/;
export const isMoveLayer = (layer) => MOVE_ID.test(String(layer?.id ?? ""));

const r3 = (value) => Math.round(value * 1000) / 1000;
const r2 = (value) => Math.round(value * 100) / 100;
const isEffect = (layer) => /^sfx-/.test(String(layer?.id ?? ""));

/** The song's grid in scene seconds: {bpm, beat, beats: [{time, downbeat}], bars: [time], hits: [{time, weight, name}]}. */
export function songGrid(document) {
  const bpm = document?.rhythm?.bpm > 0 ? document.rhythm.bpm : null;
  const cues = Array.isArray(document?.cues) ? document.cues : [];
  const beats = cues.filter((cue) => cue?.kind === "beat" && Number.isFinite(cue.time)).map((cue) => ({ time: cue.time, downbeat: cue.downbeat === true })).sort((a, b) => a.time - b.time);
  const hits = cues.filter((cue) => (cue?.kind === "onset" || cue?.kind === "accent") && Number.isFinite(cue.time))
    .map((cue) => ({ time: cue.time, weight: Number.isFinite(cue.weight) ? cue.weight : null, name: cue.name ?? cue.kind })).sort((a, b) => a.time - b.time);
  return { bpm, beat: bpm ? 60 / bpm : 0.5, beats, bars: beats.filter((beat) => beat.downbeat).map((beat) => beat.time), hits };
}

const nearestOf = (list, at) => list.reduce((best, item) => (!best || Math.abs(item.time - at) < Math.abs(best.time - at) ? item : best), null);
const onBar = (grid, time) => grid.bars.some((bar) => Math.abs(bar - time) <= 0.06);

/** Where a move's hit lands: the nearest onset or accent within SNAP_FRAMES, else a beat; {at, on} (on is null off the song). */
export function snapToSong(grid, at, fps = 30) {
  const reach = SNAP_FRAMES / (fps > 0 ? fps : 30) + 1e-6;
  const hit = nearestOf(grid.hits.filter((item) => Math.abs(item.time - at) <= reach), at);
  if (hit) return { at: hit.time, on: `${hit.name}${hit.weight !== null ? ` weight ${r2(hit.weight)}` : ""}${onBar(grid, hit.time) ? ", on a bar line" : ""}` };
  const beat = nearestOf(grid.beats.filter((item) => Math.abs(item.time - at) <= reach), at);
  if (beat) return { at: beat.time, on: beat.downbeat ? "a bar line" : "a beat" };
  const near = nearestOf(grid.hits, at);
  return { at, on: null, ...(near ? { nearest: near.time } : {}) };
}

// The song pieces of `src` in the scene (not the moves' own layers and not sound effects).
const piecesOf = (scene, src) => scene.layers.filter((layer) => layer.type === "audio" && layer.src === src && !isMoveLayer(layer) && !isEffect(layer));

/** The song a move edits: `layerId` when given, else the longest-playing audio layer at `at` that is no sound effect. */
export function songLayerFor(scene, layerId, at) {
  if (layerId) {
    const named = scene.layers.find((layer) => layer.id === layerId);
    if (!named) throw new Error(`Layer ${layerId} was not found.`);
    if (named.type !== "audio" || !named.src) throw new Error(`song_move edits an audio layer's song; ${named.name ?? named.id} is a ${named.type} layer.`);
    // A piece of the same song plays at `at` when the named one does not (a move split it before).
    const playing = piecesOf(scene, named.src).find((layer) => playsAt(scene, layer, at));
    return playing ?? named;
  }
  const songs = scene.layers.filter((layer) => layer.type === "audio" && layer.src && !isMoveLayer(layer) && !isEffect(layer) && Number(layer.volume ?? 1) > 0 && playsAt(scene, layer, at));
  const best = songs.sort((a, b) => length(scene, b) - length(scene, a))[0];
  if (!best) throw new Error(`song_move: no song plays at ${r3(at)} s; give layer, the song's audio layer.`);
  return best;
}
function playsAt(scene, layer, at) {
  const range = mediaPlaybackRange(layer, scene.duration);
  return Boolean(range) && at >= range.start - 1e-6 && at <= range.end + 1e-6;
}
const length = (scene, layer) => mediaPlaybackRange(layer, scene.duration)?.duration ?? 0;
// The file second a forward song at speed 1 plays at scene time `time` (also outside its Play range).
const fileTime = (layer, time) => Math.max(0, (layer.mediaOffset ?? 0) + time - (layer.mediaStart ?? 0));

function fade(name, start, duration, from, to) {
  return { id: uid(), name, kind: "custom", easing: "linear", start: r3(start), duration: r3(Math.max(0.001, duration)), from: { volume: r3(from) }, to: { volume: r3(to) } };
}

// A slice of the song as its own audio layer, faded in and out over MOVE_FADE.
function sliceLayer(song, { id, name, start, offset, length: seconds, volume, reverse = false, lowpass = 0 }) {
  const layer = createLayer("audio", {
    id, name, src: song.src, mediaStart: r3(start), mediaOffset: r3(offset), mediaDuration: r3(seconds), volume: r3(volume),
    ...(song.mediaSourceDuration > 0 ? { mediaSourceDuration: song.mediaSourceDuration } : {}), ...(reverse ? { mediaReverse: true } : {}),
    ...(lowpass > 0 ? { lowpass: Math.round(lowpass) } : {}),
  });
  const edge = Math.min(MOVE_FADE, seconds / 4);
  layer.animations = [fade("Move in", start, edge, 0, volume), fade("Move out", start + seconds - edge, edge, volume, 0)];
  return layer;
}

/**
 * Takes the song out between `from` and `to` (scene s), keeping its clock: the piece before ends at
 * `from` and the piece after reads on from the file second it played at `to`, each with a MOVE_FADE
 * edge. Returns {before, after} piece ids (null where the song does not play) and the song's level.
 */
function takeOut(document, sceneId, songId, from, to, newId) {
  const sceneOf = () => document.scenes.find((item) => item.id === sceneId);
  const song = sceneOf().layers.find((layer) => layer.id === songId);
  const range = mediaPlaybackRange(song, sceneOf().duration);
  const levelBefore = volumeAt(song, from - MOVE_FADE), levelAfter = volumeAt(song, to + MOVE_FADE);
  let before = null, after = null, middle = songId;
  if (from > range.start + MIN_PIECE) {
    const split = splitLayer(document, sceneId, songId, { at: from, copy: { id: newId(songId), name: song.name ?? song.id } });
    document.scenes = split.document.scenes;
    before = songId;
    middle = split.copyId;
  }
  if (to < range.end - MIN_PIECE) {
    const split = splitLayer(document, sceneId, middle, { at: to, copy: { id: newId(songId), name: song.name ?? song.id } });
    document.scenes = split.document.scenes;
    after = split.copyId;
  }
  if (!before && !after) throw new Error(`song_move: the move would take out all of ${song.name ?? song.id}.`);
  const scene = sceneOf();
  scene.layers = scene.layers.filter((layer) => layer.id !== middle);
  const find = (id) => scene.layers.find((layer) => layer.id === id);
  // The song keeps its own ID on a piece, so ops by its name or code still find it (songPieceOperations).
  if (!before && middle === songId) {
    find(after).id = songId;
    after = songId;
  }
  // The pieces are one song as fit_music's are: each links to the head (fitMusic), and the joins are
  // "Fit out" and "Fit in" fades, which duck_audio and keep_line take to their dipped level.
  const head = song.fitMusic ?? songId;
  for (const id of [before, after].filter(Boolean)) {
    if (id === head) delete find(id).fitMusic; else find(id).fitMusic = head;
  }
  if (before && levelBefore > 0) find(before).animations = [...(find(before).animations ?? []), fade(FIT_NAMES.out, from - MOVE_FADE, MOVE_FADE, levelBefore, 0)];
  if (after && levelAfter > 0) find(after).animations = [...(find(after).animations ?? []), fade(FIT_NAMES.in, to, MOVE_FADE, 0, levelAfter)];
  return { before, after, level: levelBefore > 0 ? levelBefore : levelAfter };
}

const beatsText = (beats) => (beats === 0.5 ? "half a beat" : beats === 1 ? "a beat" : beats === 2 ? "half a bar" : beats === 4 ? "a bar" : beats % 4 === 0 ? `${beats / 4} bars` : `${r2(beats)} beats`);

/**
 * One move on the scene's song. `entry` is {move, at, beats?, slice?, snap?, why?}; `grid` from
 * songGrid. Changes `document` and returns {move, at, from, to, on, song, layers, what, why?}.
 */
function applyOne(document, sceneId, entry, grid, { layerId, fps, ids }) {
  const move = entry.move;
  if (!SONG_MOVES.includes(move)) throw new Error(`song_move move is ${SONG_MOVES.join(", ")}; got ${JSON.stringify(move)}.`);
  const scene = document.scenes.find((item) => item.id === sceneId);
  if (!Number.isFinite(entry.at) || entry.at < 0 || entry.at > scene.duration) throw new Error(`song_move at ${entry.at} is outside the scene (0 to ${scene.duration} s).`);
  const snapped = entry.snap === false ? { at: entry.at, on: null } : snapToSong(grid, entry.at, fps);
  const at = snapped.at;
  const beats = Number.isFinite(entry.beats) && entry.beats > 0 ? entry.beats : DEFAULT_BEATS[move];
  const seconds = beats * grid.beat;
  const from = INTO.has(move) ? at - seconds : at, to = INTO.has(move) ? at : at + seconds;
  const song = songLayerFor(scene, layerId, INTO.has(move) ? Math.max(0, from + MIN_PIECE) : at);
  if (isRemapped(song)) throw new Error(`song_move needs a song that plays forward at speed 1; ${song.name ?? song.id} has a speed, Speed animations or plays backwards.`);
  const range = mediaPlaybackRange(song, scene.duration);
  if (from < range.start - 1e-6) throw new Error(`song_move ${move} needs ${beatsText(beats)} (${r3(seconds)} s) of the song before ${r3(at)} s; ${song.name ?? song.id} starts at ${r3(range.start)} s.`);
  if (from + MIN_PIECE > range.end + 1e-6) throw new Error(`song_move ${move}: ${song.name ?? song.id} does not play at ${r3(from)} s (it ends at ${r3(range.end)} s, or another move is there).`);
  const label = song.name ?? song.id;
  const layers = [];
  const insertAfter = (pieceId, added) => {
    const list = document.scenes.find((item) => item.id === sceneId).layers;
    const index = list.findIndex((layer) => layer.id === pieceId);
    list.splice(index < 0 ? list.length : index + 1, 0, ...added);
    layers.push(...added.map((layer) => layer.id));
  };
  let what;
  if (move === "muffle") {
    // Lowpass animations on every piece of the song that plays in the window: close, hold, open on the hit.
    const pieces = piecesOf(scene, song.src).filter((layer) => {
      const own = mediaPlaybackRange(layer, scene.duration);
      return own && own.start < to && own.end > from;
    });
    for (const piece of pieces) {
      piece.animations = [...(piece.animations ?? []),
        { id: uid(), name: "Muffle", kind: "custom", easing: "ease-out", start: r3(from), duration: MUFFLE_CLOSE, from: { lowpass: 20000 }, to: { lowpass: MUFFLE_HZ } },
        { id: uid(), name: "Muffle open", kind: "custom", easing: "ease-in", start: r3(to - MUFFLE_OPEN), duration: MUFFLE_OPEN, from: { lowpass: MUFFLE_HZ }, to: { lowpass: 20000 } }];
      layers.push(piece.id);
    }
    what = `${label} low-passed to ${MUFFLE_HZ} Hz from ${r3(from)} s and open again at ${r3(to)} s (${beatsText(beats)})`;
  } else if (move === "gap") {
    const cut = takeOut(document, sceneId, song.id, from, to, ids.piece);
    layers.push(...[cut.before, cut.after].filter(Boolean));
    what = `${label} silent from ${r3(from)} to ${r3(to)} s (${beatsText(beats)}), back on the hit`;
  } else if (move === "stutter") {
    const slice = SLICES[entry.slice ?? "1/8"];
    if (!slice) throw new Error(`song_move slice is ${Object.keys(SLICES).join(", ")}.`);
    const each = slice * grid.beat;
    const count = Math.max(2, Math.min(MAX_SLICES, Math.round(seconds / each)));
    const start = to - count * each;
    if (start < range.start - 1e-6) throw new Error(`song_move stutter: ${count} slices of ${r3(each)} s start before ${label} does.`);
    const cut = takeOut(document, sceneId, song.id, start, to, ids.piece);
    const offset = fileTime(song, start);
    const added = Array.from({ length: count }, (_, index) => sliceLayer(song, { id: ids.move("stutter"), name: `Stutter ${index + 1} of ${count}`, start: start + index * each, offset, length: each, volume: cut.level }));
    layers.push(...[cut.before, cut.after].filter(Boolean));
    insertAfter(cut.before ?? cut.after, added);
    what = `${label}'s ${entry.slice ?? "1/8"} slice at ${r3(start)} s repeated ${count} times up to ${r3(to)} s`;
  } else if (move === "reverse") {
    // The hit's own stretch [at, at + seconds] played backwards over the window, so its attack rises into the hit.
    if (at + seconds > range.end + 1e-6) throw new Error(`song_move reverse plays the ${r3(seconds)} s after ${r3(at)} s backwards; ${label} ends at ${r3(range.end)} s.`);
    const cut = takeOut(document, sceneId, song.id, from, to, ids.piece);
    layers.push(...[cut.before, cut.after].filter(Boolean));
    insertAfter(cut.before ?? cut.after, [sliceLayer(song, { id: ids.move("reverse"), name: "Reverse", start: from, offset: fileTime(song, at), length: seconds, volume: cut.level, reverse: true })]);
    what = `the ${r3(seconds)} s of ${label} after ${r3(at)} s (${beatsText(beats)}) played backwards from ${r3(from)} s into it`;
  } else if (move === "tape_stop") {
    const cut = takeOut(document, sceneId, song.id, from, Math.min(to, range.end), ids.piece);
    const layer = sliceLayer(song, { id: ids.move("tapestop"), name: "Tape stop", start: from, offset: fileTime(song, from), length: seconds, volume: cut.level });
    const tail = seconds * TAPE_FADE_SHARE;
    layer.animations = [layer.animations[0],
      { id: uid(), name: "Tape stop", kind: "custom", easing: "linear", start: r3(from), duration: r3(seconds), from: { speed: 1 }, to: { speed: 0 } },
      fade("Tape fade", from + seconds - tail, tail, cut.level, 0)];
    layers.push(...[cut.before, cut.after].filter(Boolean));
    insertAfter(cut.before ?? cut.after, [layer]);
    what = `${label} slows from speed 1 to 0 between ${r3(from)} and ${r3(to)} s, pitch falling${cut.after ? `, back at ${r3(to)} s` : ""}`;
  } else {
    // echo_out: the hit plays its first slice, then the song is out and that slice repeats, quieter and darker.
    const delay = (SLICES[entry.slice ?? "1/8"] ?? NaN) * grid.beat;
    if (!(delay > 0)) throw new Error(`song_move slice is ${Object.keys(SLICES).join(", ")}.`);
    const cutFrom = at + delay;
    if (cutFrom > range.end - MIN_PIECE) throw new Error(`song_move echo_out: ${label} ends before its hit's slice does (${r3(range.end)} s).`);
    const cut = takeOut(document, sceneId, song.id, cutFrom, Math.min(to, range.end), ids.piece);
    const repeats = [];
    for (let index = 1; cutFrom + (index - 1) * delay < Math.min(to, scene.duration) - 1e-6; index += 1) {
      if (20 * Math.log10(ECHO_FEEDBACK ** index) < ECHO_FLOOR_DB || index > MAX_SLICES) break;
      repeats.push(sliceLayer(song, { id: ids.move("echo"), name: `Echo ${index}`, start: cutFrom + (index - 1) * delay, offset: fileTime(song, at), length: Math.min(delay, scene.duration - (cutFrom + (index - 1) * delay)),
        volume: cut.level * ECHO_FEEDBACK ** index, lowpass: ECHO_FIRST_HZ * ECHO_DARKEN ** (index - 1) }));
    }
    layers.push(...[cut.before, cut.after].filter(Boolean));
    insertAfter(cut.before ?? cut.after, repeats);
    what = `${label} cut at ${r3(cutFrom)} s; its ${entry.slice ?? "1/8"} slice from the ${r3(at)} s hit echoes ${repeats.length} times, ${r2(-20 * Math.log10(ECHO_FEEDBACK))} dB quieter and darker each${cut.after ? `, the song back at ${r3(to)} s` : ""}`;
  }
  return { move, at: r3(at), from: r3(from), to: r3(to), on: snapped.on, ...(snapped.nearest !== undefined ? { nearest: snapped.nearest } : {}), song: song.id, layers, what, ...(entry.why ? { why: entry.why } : {}) };
}

// ---------------------------------------------------------------- the song's pieces as one

// The ops on one layer that reach every piece of a song a move split, when they name the song
// (its ID, so its name or code): a fade or other animation, its sound and delete. duck_audio and
// keep_line already dip every piece linked to the song (fitMusic, audioDucking.js fitPieces).
// update_layer only for these properties: a timing change (mediaStart, mediaOffset, ...) set on
// every piece would stack them.
const PIECE_OPS = new Set(["update_layer", "add_animation", "delete_layer"]);
const PIECE_PROPERTIES = new Set(["volume", "lowpass", "highpass", "name", "visible", "enabled", "locked", "mediaPitch"]);

/** The other pieces of the song with ID `songId` (the layers whose fitMusic links to it), in time order. */
export function songPieces(scene, songId) {
  const song = scene?.layers?.find((layer) => layer.id === songId);
  if (!song || song.type !== "audio" || !song.src || song.fitMusic) return [];
  return scene.layers.filter((layer) => layer.id !== songId && layer.fitMusic === songId).sort((a, b) => (a.mediaStart ?? 0) - (b.mediaStart ?? 0));
}

/**
 * `operation` as the ops engine/operations.js applies: itself, then the same op on each piece of
 * the song it names (songPieces), so a fade, a volume or lowpass change, or a delete after a song
 * move reaches all of the song. Delete also takes the move's own layers (song-stutter-<n>, ...) of
 * that file. The copies get their own animation IDs.
 */
export function songPieceOperations(document, operation) {
  if (!PIECE_OPS.has(operation?.type) || typeof operation.layerId !== "string") return [operation];
  if (operation.type === "update_layer" && !Object.keys(operation.properties ?? {}).every((key) => PIECE_PROPERTIES.has(key))) return [operation];
  const scene = document.scenes.find((item) => item.id === operation.sceneId) ?? document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.layerId));
  const pieces = songPieces(scene, operation.layerId);
  const song = scene?.layers.find((layer) => layer.id === operation.layerId);
  const moves = operation.type === "delete_layer" && song?.type === "audio" && !song.fitMusic && !isMoveLayer(song)
    ? scene.layers.filter((layer) => isMoveLayer(layer) && layer.src === song.src) : [];
  if (!pieces.length && !moves.length) return [operation];
  return [operation, ...[...pieces, ...moves].map((piece) => {
    const copy = structuredClone(operation);
    copy.layerId = piece.id;
    delete copy.id;
    if (copy.animation) delete copy.animation.id;
    return copy;
  })];
}

/** The receipt's note after a move split a song: its pieces and how to address them. */
export function piecesNote(scene, songId) {
  const pieces = songPieces(scene, songId);
  return pieces.length ? `${songId} now plays as ${pieces.length + 1} pieces (${[songId, ...pieces.map((layer) => layer.id)].join(", ")}): an op on ${songId} (duck_audio, keep_line, volume, lowpass, a fade, delete) reaches every piece; a piece's own ID reaches that piece only` : null;
}

/** A move's receipt line. */
export function songMoveLine(entry) {
  const where = entry.on ? `on ${entry.on}` : `off the song's hits${entry.nearest !== undefined ? ` (nearest hit ${r3(entry.nearest)} s)` : ""}`;
  return `${entry.move} at ${entry.at} s (${where}): ${entry.what}${entry.why ? `; why: ${entry.why}` : ""}; layers ${entry.layers.join(", ")}`;
}

/**
 * song_move {sceneId, layerId?, moves: [{move, at, beats?, slice?, snap?, why?}], fps?}: each move
 * on the scene's song, earliest first. Returns {moves: [...], summary}.
 */
export function applySongMoves(document, operation) {
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  const list = Array.isArray(operation.moves) ? operation.moves : [];
  if (!list.length) throw new Error(`song_move needs move (${SONG_MOVES.join(", ")}) and at (the hit, seconds).`);
  const grid = songGrid(document);
  const used = new Set(document.scenes.flatMap((item) => item.layers.map((layer) => layer.id)));
  const next = (base) => { let n = 1; while (used.has(`${base}-${n}`)) n += 1; used.add(`${base}-${n}`); return `${base}-${n}`; };
  const ids = { move: (kind) => next(`song-${kind}`), piece: (songId) => next(`${String(songId).replace(/-part-\d+$/, "")}-part`) };
  const done = [...list].sort((a, b) => a.at - b.at).map((entry) => applyOne(document, scene.id, entry, grid, { layerId: operation.layerId, fps: operation.fps ?? 30, ids }));
  const after = document.scenes.find((item) => item.id === scene.id);
  const headOf = (id) => after.layers.find((layer) => layer.id === id)?.fitMusic ?? String(id).replace(/-part-\d+$/, "");
  const notes = [...new Set(done.map((entry) => headOf(entry.song)))].map((id) => piecesNote(after, id)).filter(Boolean);
  return { moves: done, summary: [...done.map(songMoveLine), ...notes].join(" · "), ...(notes.length ? { pieces: notes } : {}) };
}

// ---------------------------------------------------------------- the song pass

// The picture "cuts fast" before a hit with this many cuts in its last half bar; it is "calm" with
// at most CALM_CUTS in the two bars before (guesses from the studied edits' build-ups).
const FAST_CUTS = 2;
const CALM_CUTS = 1;
// A drop is a hit this heavy (detect_beats' weight against the song's hardest) on a bar line.
const DROP_WEIGHT = 0.6;
export const MAX_PASS_MOVES = 4;
const RUSH_KINDS = new Set(["whoosh", "whip"]);

// The scene's picture cuts: where a video layer starts to play (after the first frame), and its visible actions.
function pictureCuts(scene) {
  const times = [];
  for (const layer of scene.layers) {
    if (layer.type !== "video" || layer.visible === false) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (range && range.start > 0.05) times.push(range.start);
  }
  return times.sort((a, b) => a - b);
}

// Where the picture stops: a Speed ramp of a video to (near) 0, a rewind (a reversed video), a held last frame.
function pictureStops(scene) {
  const stops = [];
  for (const layer of scene.layers) {
    if (layer.type !== "video" || layer.visible === false) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (!range) continue;
    for (const animation of layer.animations ?? []) {
      if (Number.isFinite(animation?.to?.speed) && animation.to.speed <= 0.15 && (animation.from?.speed ?? 1) > animation.to.speed)
        stops.push({ at: animation.start, length: animation.duration, why: `${layer.name ?? layer.id} slows to a stop at ${r2(animation.start + animation.duration)} s` });
    }
    if (layer.mediaReverse === true && range.start > 0.05) stops.push({ at: range.start, before: true, why: `${layer.name ?? layer.id} rewinds from ${r2(range.start)} s` });
    if ((layer.mediaFreeze === "last" || layer.mediaFreeze === "both") && Number.isFinite(range.end) && range.end < scene.duration - 0.25) stops.push({ at: range.end, why: `${layer.name ?? layer.id} freezes at ${r2(range.end)} s` });
  }
  return stops.sort((a, b) => a.at - b.at);
}

/**
 * The song pass: 1 to MAX_PASS_MOVES moves picked from the song's structure and what the picture
 * does there, each with its reason, or none. `actions` are visibleActions' all ([{at, kind}]).
 * Needs the song's tempo (document.rhythm) and its weighted hits (detect_beats). Returns
 * {moves: [{move, at, beats, slice?, why}], skipped: [why]}.
 */
export function planSongMoves(document, scene, { layerId = null, actions = [], fps = 30 } = {}) {
  const grid = songGrid(document);
  const skipped = [];
  if (!grid.bpm || !grid.hits.some((hit) => hit.weight !== null)) return { moves: [], skipped: ["no tempo or weighted hits (detect_beats)"] };
  let song;
  try { song = songLayerFor(scene, layerId, 0); } catch {
    try { song = songLayerFor(scene, layerId, scene.duration / 2); } catch { return { moves: [], skipped: ["no song layer"] }; }
  }
  if (isRemapped(song)) return { moves: [], skipped: [`${song.name ?? song.id} plays at a speed or backwards`] };
  const pieces = piecesOf(scene, song.src).map((layer) => mediaPlaybackRange(layer, scene.duration)).filter(Boolean);
  const start = Math.min(...pieces.map((range) => range.start)), end = Math.max(...pieces.map((range) => range.end));
  const { beat } = grid, bar = beat * 4;
  const cuts = pictureCuts(scene);
  const reach = SNAP_FRAMES / fps + 1e-6;
  const cutsIn = (from, to) => cuts.filter((time) => time >= from - 1e-6 && time < to - reach).length;
  const moves = [];
  // What a move made before already holds (so a second pass adds nothing there): its layers' Play,
  // the song's own gaps between its pieces, and a muffle's span.
  const held = scene.layers.filter(isMoveLayer).map((layer) => mediaPlaybackRange(layer, scene.duration)).filter(Boolean).map((range) => ({ from: range.start, to: range.end }));
  const sorted = [...pieces].sort((a, b) => a.start - b.start);
  sorted.slice(1).forEach((range, index) => { if (range.start - sorted[index].end > 0.01) held.push({ from: sorted[index].end, to: range.start }); });
  for (const layer of piecesOf(scene, song.src)) {
    const close = (layer.animations ?? []).find((animation) => animation.name === "Muffle"), open = (layer.animations ?? []).find((animation) => animation.name === "Muffle open");
    if (close && open) held.push({ from: close.start, to: open.start + open.duration });
  }
  const overlaps = (list, from, to) => list.some((item) => to > item.from + 1e-6 && from < item.to - 1e-6);
  const add = (entry, from, to) => {
    if (overlaps(held, from, to)) { skipped.push(`${entry.move} at ${r2(entry.at)} s: a move is already there`); return; }
    if (moves.length < MAX_PASS_MOVES && !overlaps(moves, from, to)) moves.push({ ...entry, from, to });
  };
  // Drops: hits this heavy on a bar line, two bars into the song and a beat before its end, heaviest first, 4 bars apart.
  const drops = grid.hits.filter((hit) => hit.weight >= DROP_WEIGHT && onBar(grid, hit.time) && hit.time >= start + 2 * bar - 1e-6 && hit.time <= end - beat)
    .sort((a, b) => b.weight - a.weight || a.time - b.time)
    .filter((hit, index, list) => list.slice(0, index).every((other) => Math.abs(other.time - hit.time) >= 4 * bar - 1e-6)).slice(0, 2);
  if (!drops.length) skipped.push(`no hit of weight ${DROP_WEIGHT} or more on a bar line`);
  drops.forEach((drop, index) => {
    const name = `${index === 0 ? "the main drop" : "a drop"} (${drop.name} weight ${r2(drop.weight)}, on a bar line)`;
    const rush = actions.find((action) => RUSH_KINDS.has(action.kind) && Math.abs(action.at - drop.time) <= reach);
    const cutOn = cuts.some((time) => Math.abs(time - drop.time) <= reach) || actions.some((action) => Math.abs(action.at - drop.time) <= reach);
    const fast = cutsIn(drop.time - beat * 2, drop.time);
    const calm = cutsIn(drop.time - bar * 2, drop.time);
    if (fast >= FAST_CUTS) add({ move: "stutter", at: drop.time, beats: 2, slice: "1/8", why: `the picture cuts ${fast} times in the half bar before ${name}` }, drop.time - beat * 2, drop.time);
    else if (calm <= CALM_CUTS && drop.time - bar * 2 >= start) add({ move: "muffle", at: drop.time, beats: 8, why: `the picture holds through the 2 bars before ${name} (${calm} cut${calm === 1 ? "" : "s"}), so the song opens with it` }, drop.time - bar * 2, drop.time);
    else if (rush && drop.time + beat <= end) add({ move: "reverse", at: drop.time, beats: 1, why: `a ${rush.kind} rushes into ${name}` }, drop.time - beat, drop.time);
    else add({ move: "gap", at: drop.time, beats: 0.5, why: `${name}${cutOn ? " lands on a cut" : ""}: half a beat of silence before it` }, drop.time - beat / 2, drop.time);
  });
  // A visible stop: the song stops with the picture.
  const stop = pictureStops(scene).find((item) => item.at >= start + beat && item.at <= end - beat);
  if (stop) {
    const beats = stop.length ? Math.max(1, Math.round((stop.length / beat) * 2) / 2) : 2;
    const at = stop.before ? stop.at - beats * beat : stop.at;
    if (at >= start) add({ move: "tape_stop", at, beats, snap: false, why: stop.why }, at, at + beats * beat);
  }
  // The song cut on a hit while the picture runs on: its echo rings out.
  const last = Math.max(...piecesOf(scene, song.src).map((layer) => mediaPlaybackRange(layer, scene.duration)?.end ?? 0));
  if (last < scene.duration - 0.5) {
    const hit = [...grid.hits].reverse().find((item) => item.time + beat / 2 <= last - 2 * MIN_PIECE && item.time >= last - beat * 2);
    if (hit) add({ move: "echo_out", at: hit.time, beats: Math.min(4, Math.floor(((scene.duration - hit.time) / beat) * 2) / 2), why: `the song stops at ${r2(last)} s on ${hit.name} and the picture runs on to ${r2(scene.duration)} s` }, hit.time, scene.duration);
  }
  return { moves: moves.sort((a, b) => a.at - b.at).map(({ from: _from, to: _to, ...entry }) => entry), skipped };
}

/**
 * The song_move operation: {sceneId, layerId?, moves: [...]} applies those moves; {move:"auto"}
 * (or moves "auto") runs the song pass first, with `actions` (visibleActions' all) when the agent
 * service found them. Returns {moves, summary, skipped?}; a pass that finds no reason moves nothing.
 */
export function applySongMoveOperation(document, operation) {
  if (operation.move !== "auto" && operation.moves !== "auto") return applySongMoves(document, operation);
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  const plan = planSongMoves(document, scene, { layerId: operation.layerId ?? null, actions: operation.actions ?? [], fps: operation.fps ?? 30 });
  if (!plan.moves.length) return { moves: [], summary: `song moves: none (${plan.skipped.join("; ") || "no reason in the song or the picture"})`, skipped: plan.skipped };
  const done = applySongMoves(document, { ...operation, moves: plan.moves });
  return { ...done, summary: `song moves: ${done.summary}` };
}
