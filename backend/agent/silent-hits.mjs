// Moves on the song's hits that play with no sound: the edit receipt's and status's sound line.
// When an edit changes the picture's moves in a scene that plays a song kino heard a beat in, and 3
// or more of its visible actions (engine/soundActions.js visibleActions) land on a song onset or
// accent with no sound effect there, the receipt says how many and gives the one call that sounds
// them all (place_sounds {at:"all"}); unless something outranks it, that call is its next.
//
// Why: agents follow the next call and little else. Whips, zoom-throughs, flashes and impacts
// cut on the song's hits played silent, and kino named them only when asked
// (library {topic:"sounds", actions:true}).
import { animationTreeEntries } from "../../engine/animationTree.js";
import { effectiveMediaDuration, mediaPlaybackRange } from "../../engine/playback.js";
import { asksNo } from "../../engine/quality/rules/request.js";

// An action this many frames from a song onset or accent lands on the song's hit.
const HIT_FRAMES = 3;
// A sound effect playing this close to an action sounds it (seconds: soundActions.js MERGE).
const NEAR = 0.15;
// The fewest silent hits that make the line (fewer may be a choice; a guess).
export const SILENT_MIN = 3;
// The fields of a clip layer that move its cuts and its measured impacts.
const CLIP_TIMING = ["src", "mediaStart", "mediaOffset", "mediaDuration", "speed", "enabled", "visible"];

const isEffect = (layer) => layer?.type === "audio" && /^sfx-/.test(String(layer.id));

/**
 * The song's onset and accent times in `scene` (seconds), when the scene plays a song: an audio
 * layer that is not a sound effect, with the document's onset or accent cues (detect_beats). [] else.
 */
export function songHits(document, scene) {
  const song = (scene?.layers ?? []).some((layer) => layer.type === "audio" && layer.src && layer.enabled !== false && !isEffect(layer));
  if (!song) return [];
  return (document?.cues ?? [])
    .filter((cue) => (cue?.kind === "onset" || cue?.kind === "accent") && Number.isFinite(cue.time) && cue.time >= 0 && cue.time <= scene.duration)
    .map((cue) => cue.time);
}

/**
 * How many `actions` ([{at}], visibleActions' all) land within 3 frames of a song hit (`hits`,
 * seconds) with no sfx-* layer in `scene` playing within 0.15 s of them. A sound with no known
 * length counts at its start only.
 */
export function silentHitCount(actions, hits, scene, { fps = 30 } = {}) {
  const near = HIT_FRAMES / (fps > 0 ? fps : 30) + 1e-6;
  const effects = (scene?.layers ?? []).filter((layer) => isEffect(layer) && layer.enabled !== false).map((layer) => {
    const range = mediaPlaybackRange(layer, scene.duration);
    return range ? { start: range.start, end: Number.isFinite(effectiveMediaDuration(layer)) ? range.end : range.start } : null;
  }).filter(Boolean);
  return (actions ?? []).filter((action) => hits.some((time) => Math.abs(time - action.at) <= near)
    && !effects.some((effect) => action.at >= effect.start - NEAR - 1e-6 && action.at <= effect.end + NEAR + 1e-6)).length;
}

// The ids of a scene's shown layers and of their animations (moves and effects are animations).
function pictureIds(scene) {
  const layers = new Map();
  const animations = new Set();
  for (const { stored } of animationTreeEntries(scene?.backgroundAnimations ?? [])) if (stored?.id) animations.add(stored.id);
  for (const layer of scene?.layers ?? []) {
    if (layer.type === "audio") continue;
    layers.set(layer.id, layer);
    for (const { stored } of animationTreeEntries(layer.animations ?? [])) if (stored?.id) animations.add(stored.id);
  }
  return { layers, animations };
}

/**
 * Whether an edit changed the picture's moves in a scene: an animation of a shown layer (a move,
 * an effect) added, changed or removed, a shown layer added or removed, or a clip's timing moved.
 * `changes` is documentChanges' {created, changed, removed}; a rename or a sound alone is no change.
 */
export function movesChanged(beforeScene, afterScene, changes = {}) {
  const now = pictureIds(afterScene);
  const was = pictureIds(beforeScene);
  if ([...(changes.created ?? []), ...(changes.changed ?? [])].some((id) => now.animations.has(id))) return true;
  if ((changes.removed ?? []).some((id) => was.animations.has(id) || was.layers.has(id))) return true;
  if ((changes.created ?? []).some((id) => now.layers.has(id) && !was.layers.has(id))) return true;
  return (changes.changed ?? []).some((id) => {
    const layer = now.layers.get(id);
    const old = was.layers.get(id);
    if (!layer) return false;
    if (!old) return true;
    return layer.type === "video" && CLIP_TIMING.some((field) => JSON.stringify(layer[field] ?? null) !== JSON.stringify(old[field] ?? null));
  });
}

/** Whether the asks (askedItems with guessed lines) say no sound effects: then no line is said. */
export const noEffectsAsked = (asks) => asksNo(asks, "sound effects");

/** The call that sounds every silent action of `scene` (its name or code), as a next call. */
export const soundsCall = (scene) => ({ tool: "edit", input: { ops: [{ op: "place_sounds", scene, at: "all" }] } });

/**
 * The receipt's sound line: "9 moves on the song's hits play silent: edit {ops:[...]}". `songMoves`
 * are the song pass's picks there (engine/songMoves.js planSongMoves), which the same call makes:
 * "... play silent, and the song pass offers a gap into 8.01 s, a stutter into 12.01 s: edit ...".
 */
export const silentLine = (count, scene, songMoves = []) => `${count} moves on the song's hits play silent${songMoves.length
  ? `, and the song pass offers ${songMoves.map((move) => `${move.move.replace("_", " ")} ${["tape_stop", "echo_out"].includes(move.move) ? "from" : "into"} ${move.at} s`).join(", ")}` : ""}: edit {ops:[{op:"place_sounds", scene:"${scene}", at:"all"}]}`;
