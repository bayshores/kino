// music_follow: whether the picture inside the shots moves with the song (advice, never a gate).
//
// A human editor's music edit lifts the motion after the song's strong hits in one "driver" band
// (1.2 to 1.9 times the motion elsewhere, six bar edits measured 2026-11-22) and builds into the
// hit (lag -4 to -1 frames); an edit whose cuts land on hits but whose layers move on their own
// clock reads as "not syncing with the music" (lift 0.8 to 1.0, motion 3 to 4 frames late).
//
// Motion is read from the model (no render): each sampled layer's change per frame (its move in
// frame widths, its scale and turn, opacity and blur) times its share of the frame, cuts taken
// out. The footage's own content and color effects (a glow or exposure pulse) are not in the model,
// so a clip that moves by itself reads still here: look the frames to judge those.
// The song's onsets come from its measured bands (engine/audioLevels.js hits, ctx.musicBands:
// {layerId: bands}, the saved .bands of each music layer). The measure is musicDrive.js musicFollow.
import { mediaPlaybackRange, mediaSoundTime } from "../../playback.js";
import { FOLLOW_LAGS, musicFollow, withoutCuts } from "../../musicDrive.js";
import { songPlays } from "../../songPlay.js";
import { sec } from "../analysis.js";
import { sceneOf } from "../checkView.js";

const BANDS = ["low", "mid", "high"];
// The best band's lift under this reads as motion that ignores the music.
export const FOLLOW_LIFT = 1.15;
// A frame whose change is a full-frame picture swapping (about 2) or half of one is a cut.
const CUT_FLOOR = 0.5;
const MIN_SECONDS = 4;

const finite = (value) => (Number.isFinite(value) ? value : 0);

/** The picture's change at each sample of the model, from what its layers do (no render). */
export function modelMotion(model) {
  const { width, height, times } = model;
  const frameArea = Math.max(1, width * height);
  const motion = new Array(times.length).fill(0);
  for (const item of model.items) {
    if (item.isMask || item.kind === "group" || item.kind === "component") continue;
    const s = item.samples;
    for (let i = 1; i < times.length; i += 1) {
      const alpha = Math.max(s.opacity[i], s.opacity[i - 1]);
      if (!(alpha >= 0.02)) continue;
      // Its share of the frame: the box inside the frame.
      const seen = Math.max(0, Math.min(width, s.x1[i]) - Math.max(0, s.x0[i])) * Math.max(0, Math.min(height, s.y1[i]) - Math.max(0, s.y0[i]));
      const share = Math.min(1, seen / frameArea);
      if (!share) continue;
      const move = Math.hypot((s.x0[i] + s.x1[i] - s.x0[i - 1] - s.x1[i - 1]) / 2, (s.y0[i] + s.y1[i] - s.y0[i - 1] - s.y1[i - 1]) / 2) / Math.max(1, width);
      const grow = Math.abs(Math.log(Math.max(1e-3, finite(s.scale[i])) / Math.max(1e-3, finite(s.scale[i - 1]))));
      let turn = Math.abs(finite(s.turn[i]) - finite(s.turn[i - 1]));
      if (turn > Math.PI) turn = 2 * Math.PI - turn;
      const blur = Math.abs(finite(s.blur[i]) - finite(s.blur[i - 1])) / 50;
      motion[i] += share * (alpha * (move + grow + turn + blur) + Math.abs(s.opacity[i] - s.opacity[i - 1]));
    }
  }
  return motion;
}

/**
 * How the model's motion follows the scene's song: {layer, from, to, bands: {band: {lift, lag,
 * corr}}}, over the stretch the song plays, or null without a measured song of MIN_SECONDS.
 */
export function sceneMusicFollow(model, scene, musicBands) {
  if (!scene || !musicBands) return null;
  // The song is every layer that plays its file (a song cut into pieces: engine/songPlay.js), the stretch it
  // plays their total; the layer named is its longest piece.
  let best = null;
  const total = new Map();
  for (const layer of scene.layers ?? []) {
    const bands = musicBands[layer.id];
    const range = bands?.hits ? mediaPlaybackRange(layer, scene.duration) : null;
    if (!range) continue;
    total.set(layer.src, (total.get(layer.src) ?? 0) + range.end - range.start);
    if (!best || range.end - range.start > best.range.end - best.range.start) best = { layer, bands, range };
  }
  if (!best || (total.get(best.layer.src) ?? 0) < MIN_SECONDS) return null;
  const { layer, bands, range } = best;
  const pieces = songPlays(scene, layer.src).filter((play) => musicBands[play.layer.id]?.hits);
  const group = pieces.length ? pieces : [{ layer, start: range.start, end: range.end }];
  const samples = model.times.map((time, index) => ({ index, time, piece: group.find((play) => time >= play.start && time <= play.end)?.layer })).filter((sample) => sample.piece);
  const motion = withoutCuts(modelMotion(model), CUT_FLOOR);
  const hits = Object.fromEntries(BANDS.filter((band) => bands.hits[band]).map((band) => [band, samples.map(({ time, piece }) => {
    // The onset nearest the sample's moment of the file.
    const at = Math.round(Math.max(0, mediaSoundTime(piece, time)) * bands.rate);
    return finite(bands.hits[band][at]);
  })]));
  const follow = musicFollow(samples.map(({ index }) => motion[index]), hits, { lags: FOLLOW_LAGS });
  if (!Object.keys(follow).length) return null;
  return { layer, from: Math.min(...group.map((play) => play.start)), to: Math.max(...group.map((play) => play.end)), bands: follow };
}

/** "low lift 1.62 lag -1 · mid 1.04 lag +2": each band's numbers. */
export const followWords = (bands) => BANDS.filter((band) => bands[band]).map((band) => `${band} lift ${bands[band].lift.toFixed(2)} lag ${bands[band].lag > 0 ? "+" : ""}${bands[band].lag}`).join(" · ");

/** music_follow: the picture ignores the song (no band lifts it 15%), or its motion trails the hits. */
export function musicIgnored(model, ctx) {
  const scene = sceneOf(model, ctx);
  const found = sceneMusicFollow(model, scene, ctx.musicBands);
  if (!found) return [];
  const [band, driver] = Object.entries(found.bands).sort((a, b) => b[1].lift - a[1].lift)[0];
  const ignores = driver.lift < FOLLOW_LIFT;
  const trails = !ignores && driver.lag > 1;
  if (!ignores && !trails) return [];
  const name = ctx.name?.(model.itemOf?.(found.layer.id)) ?? found.layer.name ?? found.layer.id;
  return [{
    rule: "music_follow", severity: "info", at: sec(found.from), until: sec(found.to),
    message: ignores
      ? `Motion ignores the music (best lift ${driver.lift.toFixed(2)}, ${band}): the layers move on their own clock while ${name} hits.`
      : `Motion trails the music by ${driver.lag} frames (${band} lift ${driver.lift.toFixed(2)}): it lands after the hits instead of building into them.`,
    measured: `${followWords(found.bands)} (motion of the layers, from the model; lift: motion in the 4 frames after a strong hit over the rest; lag: frames the motion trails the hit)`,
    required: `one band lifts the motion ${FOLLOW_LIFT}x or more and it lands on or before the hit (bar edits: lift 1.2 to 1.9, lag -4 to -1)`,
    // Not a pulse on every hit (behavior.audio on the picture): the owner called that zoom "cringe
    // as hell" on a trailer (2026-11-23); one motion repeated on every hit reads mechanical.
    fix: { kind: "hint", text: trails
      ? 'put each move on its hit at "cue:<hit>" with align:"land" (the default at a cue: its peak or cut on the hit, not its start)'
      : 'land a few designed moves on the strongest hits: a push, whip or punch at "cue:<hit>" (its peak lands on the hit: library moves), or cut on them; a pulse on every hit repeats one motion and reads mechanical' },
  }];
}
