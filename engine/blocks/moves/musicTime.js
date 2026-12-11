// Footage time on the music: speed-ramp and beat-repeat. Both work on a video layer at a time the
// agent picks (a song drop, a beat, a footage impact: at takes "cue:<name>"); compose never deals them.
//
// speed-ramp: the clip runs at `before` for `over` seconds into the cue, changes to `after` on the
// cue (the change takes 2 frames, so the new speed lands on it) and, when `after` is not the clip's
// own speed, comes back to it `over` seconds later. Built on the layer's speed animation, so the
// picture, its sound and its beats all follow (engine/mediaTime.js). A slow stretch reads less of
// the file, so the footage after it runs later than before; land:"moment" moves the clip's
// mediaOffset so the file moment it showed on the cue still shows on the cue.
//
// beat-repeat: the same moment of the file (from, length) replayed on several times (at plus
// times, or count replays every `every` seconds, one beat by default). Each replay is a muted
// copy made by the move, so the restraint rule "reused" does not count it as a slip. A replay
// plays the moment the way the clip shows it at `at`: the same direction and speed.
import { createLayer } from "../../model.js";
import { speedAnimations } from "../../animation.js";
import { MAX_MEDIA_SPEED, MIN_MEDIA_SPEED, isReversed, speedAtClock } from "../../mediaTime.js";
import { effectiveMediaDuration, mediaFrameState } from "../../playback.js";
import { CURVES, hide, motion, round, show } from "./kit.js";

const FRAME = 1 / 30;
// The speed eases into `before` over at most this long, so the slow-down reads as a ramp.
const EASE_IN = 0.2;
const RAMP_CURVE = [0.45, 0, 0.55, 1];

function videoOf(ctx, id) {
  const layer = ctx.layer(id, "layer");
  if (layer.type !== "video") throw new Error(`${ctx.move} layer: ${id} is ${layer.type === "image" ? "a picture" : `a ${layer.type} layer`}; give a video layer (footage).`);
  return layer;
}

// Whether the clip plays at scene time `time`: inside its Play range, which ends where the file
// ends (its length, offset and speed; playback.js effectiveMediaDuration), not only where a stored
// mediaDuration says.
const plays = (layer, time) => mediaFrameState(layer, time).playing;

export const speedRamp = {
  name: "speed-ramp",
  needsAt: true,
  deal: false,
  about: "a clip runs at one speed into a cue and another after it (slows into a hit and releases, or the reverse), on the clip's own speed so sound and beats follow; land:\"moment\" keeps the file moment on the cue",
  fits: "a hit on a drop, beat or impact",
  tags: ["speed-ramp"],
  length: 1.2,
  // Built around its at: the slow stretch runs over seconds before it and the new speed lands on it.
  lands: { share: 0, on: "the speed change, on its at" },
  lasts: "not needed: before, after and over set it",
  fields: {
    layer: { kind: "layer", required: true, about: "the footage (a video layer) that changes speed" },
    before: { kind: "number", low: MIN_MEDIA_SPEED, high: MAX_MEDIA_SPEED, about: "speed into the cue (default 0.35: slow motion)" },
    after: { kind: "number", low: MIN_MEDIA_SPEED, high: MAX_MEDIA_SPEED, about: "speed from the cue (default the clip's own); swap with before to speed into it and slow after" },
    over: { kind: "number", low: 0.2, high: 3, about: "seconds at before ahead of the cue, and at after behind it (default 0.6)" },
    land: { kind: "choice", values: ["speed", "moment"], about: "speed (default): the footage after a slow stretch runs later than before; moment: mediaOffset moves so the file moment the clip showed on the cue still shows on it" },
  },
  example: { layer: "clip", at: 1.5, before: 0.35, after: 1.5 },
  setup: "clip, a full-frame video playing at the cue",
  build(ctx, input) {
    const layer = videoOf(ctx, input.layer);
    const t = ctx.start;
    const over = input.over ?? 0.6;
    const from = round(t - over);
    const easeIn = round(Math.min(EASE_IN, over / 2));
    // Another speed change on this clip around the ramp (an earlier ramp): its speed there is not
    // the clip's own, so a second ramp would start from the wrong speed and fight the first.
    const clash = speedAnimations(layer).find((animation) => (animation.start ?? 0) < t + over + easeIn - 1e-6 && (animation.start ?? 0) + (animation.duration ?? 0) > from + 1e-6);
    if (clash) throw new Error(`speed-ramp: ${layer.id} already changes speed from ${round(clash.start ?? 0)} s to ${round((clash.start ?? 0) + (clash.duration ?? 0))} s (${clash.name ?? clash.id}); give an at outside it, or remove that ramp first.`);
    if (!plays(layer, from) || !plays(layer, t)) throw new Error(`speed-ramp: ${layer.id} must play from ${from} s to the cue at ${t} s (its file ends or its Play range does); give a smaller over or another at.`);
    const own = ctx.stateAt(layer.id, from).speed ?? layer.mediaSpeed ?? 1;
    // Reduced motion: never faster than the clip's own speed; slow motion stays.
    const calm = (speed) => (ctx.reduced ? Math.min(speed, own) : speed);
    const before = calm(input.before ?? 0.35);
    const after = calm(input.after ?? own);
    if (Math.abs(before - own) < 1e-6 && Math.abs(after - own) < 1e-6) {
      ctx.note(`speed-ramp on ${layer.id}: none in reduced motion (it only sped the clip up)`);
      return { start: t, end: round(t + FRAME), tags: [] };
    }
    const made = [
      ["into", motion({ name: `Ramp to ${before}x`, start: from, duration: easeIn, easing: RAMP_CURVE, from: { speed: own }, to: { speed: before } })],
      // The change on the cue takes 2 frames and ends on it: the new speed lands on the cue.
      ["hit", motion({ name: `${after}x on the cue`, start: round(t - 2 * FRAME), duration: round(2 * FRAME), easing: CURVES.accelerate, from: { speed: before }, to: { speed: after } })],
    ];
    const back = round(t + over);
    if (Math.abs(after - own) > 1e-6) made.push(["back", motion({ name: `Back to ${own}x`, start: back, duration: easeIn, easing: RAMP_CURVE, from: { speed: after }, to: { speed: own } })]);
    let ramped = { ...layer, animations: [...(layer.animations ?? []), ...made.map(([, animation]) => animation)] };
    // How far the file moment on the cue moved: the slow stretch read less of the file.
    const late = round(mediaFrameState(layer, t).sourceTime - mediaFrameState(ramped, t).sourceTime, 3);
    if (input.land === "moment" && Math.abs(late) > 1e-3) {
      if (isReversed(layer)) throw new Error(`speed-ramp land:"moment": ${layer.id} plays backwards; leave land out or give mediaOffset yourself.`);
      const offset = round((layer.mediaOffset ?? 0) + late, 3);
      if (offset < 0) throw new Error(`speed-ramp land:"moment": ${layer.id} would need to start ${round(-offset, 3)} s before its file starts; give a later at or a smaller over.`);
      ctx.set(layer.id, { mediaOffset: offset });
      ramped = { ...ramped, mediaOffset: offset };
      if (!plays(ramped, t)) throw new Error(`speed-ramp land:"moment": ${layer.id} would end before the cue at ${t} s; leave land out or give a smaller over.`);
    }
    for (const [role, animation] of made) {
      if (role === "back" && !plays(ramped, back)) continue;
      ctx.animate(layer.id, role, animation, "layer");
    }
    const returns = made.length === 3 && plays(ramped, back);
    const shown = round(mediaFrameState(ramped, t).sourceTime, 3);
    const landed = input.land === "moment" ? `file ${shown} s on the cue as before (mediaOffset ${ramped.mediaOffset ?? 0})` : `file ${shown} s on the cue, ${late} s behind the unramped clip from then on`;
    ctx.note(`speed-ramp on ${layer.id}: ${own}x, ${before}x from ${from} s, ${after}x on ${t} s${returns ? `, ${own}x again from ${back} s` : ""}; ${landed}`);
    return { start: from, end: round(returns ? back + easeIn : t + FRAME), tags: ["speed-ramp"] };
  },
};

// velocity: a speed graph over a run of hits (a "velocity edit"): keys of clip speed at beats or
// seconds after at, eased from one to the next, so a shot runs fast, slows on the hit and runs
// fast again. Built on Speed animations like speed-ramp, so the picture, its sound and its beats
// follow. Slow keys get new in-between frames (mediaInterpolation "flow"; drawn footage holds its
// drawings instead, "nearest"; flow uses Apple's frame processor
// when the Mac has it, else FFmpeg's), and blur sets mediaMotionBlur (a shutter angle, stronger
// where the clip runs faster). Both are made once per clip when an export draws it.
const VELOCITY_CURVE = [0.65, 0, 0.35, 1];
const INBETWEENS = { flow: "flow", blend: "blend", hold: "nearest" };
const DRAWN_ON = { 2: "twos", 3: "threes", 4: "fours" };

/**
 * The Speed animations of a velocity curve: keys [{time (scene s), speed}] in time order, each
 * pair eased by `curve`; a clip whose own speed differs from the first key reaches it in 2 frames
 * ending on that key. Exported for the curve tests.
 */
export function velocityAnimations(keys, own, curve) {
  const made = [];
  // A first key in the scene's first 2 frames needs no change: the first ease starts from its speed.
  if (Math.abs(keys[0].speed - own) > 1e-6 && keys[0].time >= 2 * FRAME - 1e-9)
    made.push(motion({ name: `${keys[0].speed}x on the first key`, start: round(keys[0].time - 2 * FRAME), duration: round(2 * FRAME), easing: CURVES.accelerate, from: { speed: own }, to: { speed: keys[0].speed } }));
  for (let index = 1; index < keys.length; index += 1) {
    const [from, to] = [keys[index - 1], keys[index]];
    made.push(motion({ name: `${from.speed}x to ${to.speed}x`, start: round(from.time), duration: round(to.time - from.time), easing: curve, from: { speed: from.speed }, to: { speed: to.speed } }));
  }
  return made;
}

/**
 * The latest time the last of `keys` can sit and still be inside the clip's Play range, or null when
 * that would be within 2 frames of the key before it. `rampOf(keys)` is the layer with the ramp for
 * those keys; a shorter last ease changes the clip's end a little, so it settles in a few passes.
 */
function latestLastKey(layer, keys, rampOf) {
  let time = keys.at(-1).time;
  const floor = keys.length > 1 ? keys.at(-2).time + 2 * FRAME + 1e-6 : 0;
  for (let pass = 0; pass < 8; pass += 1) {
    const ramped = rampOf([...keys.slice(0, -1), { ...keys.at(-1), time }]);
    if (plays(ramped, time)) return time;
    const playEnd = (layer.mediaStart ?? 0) + effectiveMediaDuration(ramped);
    if (!Number.isFinite(playEnd)) return null;
    time = Math.min(Math.floor(playEnd * 1e4) / 1e4, round(time - 5e-4, 4));
    if (time < floor) return null;
  }
  return null;
}

export const velocity = {
  name: "velocity",
  needsAt: true,
  deal: false,
  about: "clip speed keys on beats after at, eased between: fast, slow on the hit, fast again; slow keys get in-betweens, blur adds footage motion blur",
  fits: "a velocity edit over a drop",
  tags: ["speed-ramp"],
  length: 2,
  lasts: "not needed: the keys set it",
  fields: {
    layer: { kind: "layer", required: true, about: "the footage (a video layer) whose speed follows the graph" },
    speeds: { kind: "numbers", low: MIN_MEDIA_SPEED, high: MAX_MEDIA_SPEED, min: 2, most: 16, required: true, about: "the clip's speed at each key, such as [3, 0.3, 3, 0.25, 2.5]" },
    beats: { kind: "numbers", low: 0, high: 64, min: 2, most: 16, about: "where each key sits, in beats of the song's tempo after at (0 is at), such as [0, 1, 1.5, 2, 3]; needs a tempo" },
    times: { kind: "times", min: 2, most: 16, about: "or: seconds after at for each key; with a tempo they snap to the nearest half beat (snap)" },
    snap: { kind: "choice", values: ["half", "beat", "none"], about: "with times and a tempo: snap each key to the nearest half beat (default), whole beat, or not" },
    blur: { kind: "number", low: 0, high: 360, about: "footage motion blur as a shutter angle (180 a film camera's; default none); stronger where faster, made once when the clip is exported" },
    inbetween: { kind: "choice", values: ["flow", "blend", "hold"], about: "how slow keys get pictures between file frames: flow makes new frames, blend cross-fades, hold shows each frame whole; default: hold for drawn footage (on twos or threes), else flow" },
    sound: { kind: "choice", values: ["follow", "mute"], about: "the clip's own sound follows the speed (default; pitch by mediaPitch) or is muted" },
  },
  example: { layer: "clip", at: 1, speeds: [3, 0.3, 3, 0.3], times: [0, 0.5, 1, 1.5], blur: 180 },
  setup: "clip, a full-frame video",
  // The agent service gives it the clip's held-drawing measure (ctx.holdsOf).
  readsHolds: true,
  build(ctx, input) {
    const layer = videoOf(ctx, input.layer);
    const t = ctx.start;
    if (input.beats && input.times) throw new Error("velocity: give beats or times, not both.");
    const spots = input.beats ?? input.times;
    if (!spots) throw new Error("velocity: give beats (beats after at, with the song's tempo) or times (seconds after at) for the keys.");
    if (spots.length !== input.speeds.length) throw new Error(`velocity: ${input.speeds.length} speeds need ${input.speeds.length} ${input.beats ? "beats" : "times"} (one each); ${spots.length} given.`);
    const beat = ctx.bpm ? 60 / ctx.bpm : null;
    if (input.beats && !beat) throw new Error("velocity beats: this project has no tempo (detect_beats or fit_music sets one); give times in seconds instead.");
    const grid = input.beats ? beat : input.times && beat && input.snap !== "none" ? (input.snap === "beat" ? beat : beat / 2) : null;
    const offsets = input.beats ? spots.map((count) => count * beat) : grid ? spots.map((seconds) => Math.round(seconds / grid) * grid) : spots;
    offsets.slice(1).forEach((offset, index) => {
      if (offset <= offsets[index] + 2 * FRAME - 1e-6) throw new Error(`velocity: key ${index + 2} (${round(offset)} s after at${grid && input.times ? ", snapped" : ""}) must come at least 2 frames after key ${index + 1} (${round(offsets[index])} s).`);
    });
    const own = ctx.stateAt(layer.id, t).speed ?? layer.mediaSpeed ?? 1;
    const calm = (speed) => (ctx.reduced ? Math.min(speed, own) : speed);
    const keys = offsets.map((offset, index) => ({ time: round(t + offset, 4), speed: calm(input.speeds[index]) }));
    const from = round(keys[0].time - 2 * FRAME);
    const asked = keys.at(-1).time;
    const clash = speedAnimations(layer).find((animation) => (animation.start ?? 0) < asked - 1e-6 && (animation.start ?? 0) + (animation.duration ?? 0) > from + 1e-6);
    if (clash) throw new Error(`velocity: ${layer.id} already changes speed from ${round(clash.start ?? 0)} s to ${round((clash.start ?? 0) + (clash.duration ?? 0))} s (${clash.name ?? clash.id}); give an at outside it, or remove that ramp first.`);
    const curve = ctx.ease(VELOCITY_CURVE);
    const rampOf = (list) => ({ ...layer, animations: [...(layer.animations ?? []), ...velocityAnimations(list, own, curve)] });
    if (plays(layer, keys[0].time) && !plays(rampOf(keys), asked)) {
      // The clip's last frame comes before the last key: pull the key back to it. The ramp's end moves
      // the clip's end a little, so it takes a few passes. A key more than a frame past it is refused.
      const latest = latestLastKey(layer, keys, rampOf);
      const down = (value) => Math.floor(value * 1e3 + 1e-6) / 1e3;
      const spot = (time) => (input.beats ? `${down((time - t) / beat)} beats` : `${down(time - t)} s`);
      if (latest && asked - latest <= FRAME + 1e-9) {
        keys.at(-1).time = latest;
        ctx.note(`velocity: ${layer.id} ended ${round(asked - latest, 3)} s before its last key (${spot(asked)} after at), so the last key now sits at ${spot(latest)} after at (${round(latest, 3)} s on the scene's clock), the clip's last frame`);
      } else {
        const fix = latest ? `; the latest the last key can sit is ${spot(latest)} after at (${round(latest, 3)} s on the scene's clock)` : "";
        throw new Error(`velocity: ${layer.id} must play from ${keys[0].time} s (the first key) to the last key at ${asked} s at these speeds (its file or Play range ends first)${fix}; give lower speeds, fewer keys or an earlier mediaOffset.`);
      }
    }
    const end = keys.at(-1).time;
    const made = velocityAnimations(keys, own, curve);
    const ramped = { ...layer, animations: [...(layer.animations ?? []), ...made] };
    if (!plays(layer, keys[0].time) || !plays(ramped, end)) throw new Error(`velocity: ${layer.id} must play from ${keys[0].time} s (the first key) to the last key at ${end} s at these speeds (its file or Play range ends first); give lower speeds, fewer keys or an earlier mediaOffset.`);
    made.forEach((animation, index) => ctx.animate(layer.id, `key${index}`, animation, "layer"));
    const slowest = Math.min(...keys.map((key) => key.speed));
    // Without inbetween, the clip's file decides: drawn footage (its record holds each drawing 2
    // frames or more) holds its drawings, since new frames between two drawings tear their lines
    // (measured on drawn anime: VideoToolbox in-betweens smear outlines, mouths and burned-in text);
    // other footage gets new frames.
    const holds = ctx.holdsOf(layer.src);
    const drawn = holds?.frames >= 2 ? DRAWN_ON[holds.frames] ?? `${holds.frames}s` : null;
    const inbetween = input.inbetween ?? (slowest < 1 ? (drawn ? "hold" : "flow") : null);
    const why = input.inbetween ? "" : drawn ? ` (drawn on ${drawn}: holds each drawing whole; new frames between drawings tear their lines)` : holds ? " (the file holds no drawings: new frames)" : " (no held drawings measured: new frames)";
    const sets = {};
    if (inbetween && (layer.mediaInterpolation ?? "nearest") !== INBETWEENS[inbetween]) sets.mediaInterpolation = INBETWEENS[inbetween];
    if (input.blur !== undefined && input.blur !== (layer.mediaMotionBlur ?? 0)) sets.mediaMotionBlur = input.blur;
    const sound = input.sound ?? "follow";
    if (sound === "mute" && layer.volume !== 0) sets.volume = 0;
    if (Object.keys(sets).length) ctx.set(layer.id, sets);
    const read = [mediaFrameState(ramped, keys[0].time).sourceTime, mediaFrameState(ramped, end).sourceTime].map((time) => round(time, 2));
    const snapped = grid && input.times ? `, keys snapped to ${input.snap === "beat" ? "beats" : "half beats"} of ${ctx.bpm} bpm` : input.beats ? ` (${ctx.bpm} bpm)` : "";
    const interpolation = inbetween ? `; in-betweens ${inbetween}${why}${inbetween === "flow" ? ", made once when exported" : ""}` : "";
    const blurNote = input.blur ? `; motion blur ${input.blur}° from the footage's motion, stronger where faster (made once when exported; the live preview shows the clip without it)` : "";
    ctx.note(`velocity on ${layer.id}: ${keys.map((key) => `${key.speed}x at ${key.time} s`).join(", ")}${snapped}; file ${read[0]} s to ${read[1]} s${interpolation}${blurNote}; its sound ${sound === "mute" ? "is muted (volume 0)" : `follows the speed (pitch ${layer.mediaPitch ?? "keep"})`}`);
    return { start: Math.max(0, from), end: round(end + FRAME), tags: ["speed-ramp"] };
  },
};

export const beatRepeat = {
  name: "beat-repeat",
  needsAt: true,
  deal: false,
  about: "one moment of a clip replayed on several beats or cues (a stutter), each replay a muted copy that can grow a step or flip",
  fits: "a moment worth seeing again on the beat",
  tags: ["beat-cut"],
  length: 1.5,
  // A stutter is cuts: each replay starts on its time.
  lands: { share: 0, on: "each replay's cut" },
  lasts: "not needed: the times and length set it",
  fields: {
    layer: { kind: "layer", required: true, about: "the footage (a video layer) whose moment is replayed" },
    from: { kind: "number", low: 0, high: 36000, about: "file second the moment starts (default the second the clip shows at at)" },
    length: { kind: "number", low: 0.05, high: 2, about: "seconds of the moment each replay shows (default 0.3; never past the next replay)" },
    times: { kind: "times", most: 16, about: "more replays: scene seconds after at (at is the first)" },
    count: { kind: "number", low: 2, high: 16, whole: true, about: "or: this many replays, every `every` seconds from at" },
    every: { kind: "number", low: 0.1, high: 4, about: "with count: seconds between replays (default one beat of the song's tempo)" },
    scaleStep: { kind: "number", low: 0, high: 0.3, knob: true, about: "each replay this much bigger than the one before (0.05 is 5%; default 0; none in reduced motion)" },
    flip: { kind: "choice", values: ["none", "alternate"], knob: true, about: "alternate mirrors every other replay (default none; none in reduced motion)" },
  },
  example: { layer: "clip", at: 1, count: 4, every: 0.5, length: 0.3, scaleStep: 0.05 },
  setup: "clip, a full-frame video",
  build(ctx, input) {
    const layer = videoOf(ctx, input.layer);
    const first = ctx.start;
    if (input.times && input.count) throw new Error("beat-repeat: give times or count, not both.");
    let times;
    if (input.count) {
      const every = input.every ?? (ctx.bpm ? 60 / ctx.bpm : null);
      if (!every) throw new Error("beat-repeat count: give every (seconds between replays); this project has no tempo (detect_beats or fit_music sets one).");
      times = Array.from({ length: input.count }, (_, index) => round(first + index * every, 3));
    } else times = [first, ...(input.times ?? [])];
    if (times.length < 2) throw new Error("beat-repeat: give times (more replays after at) or count; one replay is a plain cut.");
    times.slice(1).forEach((time, index) => {
      if (time <= times[index] + 0.05) throw new Error(`beat-repeat times: ${time} s must come after ${times[index]} s.`);
    });
    // Every replay shows for at least a frame before the scene ends.
    if (times.at(-1) > ctx.sceneDuration - FRAME + 1e-6) throw new Error(`beat-repeat: the last replay at ${times.at(-1)} s leaves no frame before the scene's end (${ctx.sceneDuration} s).`);
    // The moment as the clip shows it at `at`: its file second (speed animations and a reversed
    // clip included) and its speed there; each replay plays it the same way.
    const state = mediaFrameState(layer, first);
    if (input.from === undefined && !state.playing) throw new Error(`beat-repeat: ${layer.id} does not play at ${first} s; give from (the file second of the moment).`);
    const fileSecond = input.from ?? round(state.sourceTime, 3);
    const speed = round(Math.min(MAX_MEDIA_SPEED, Math.max(MIN_MEDIA_SPEED, speedAtClock(layer, first))), 4);
    const backwards = isReversed(layer);
    const length = input.length ?? 0.3;
    const read = length * speed;
    if (!backwards && layer.mediaSourceDuration > 0 && fileSecond + read > layer.mediaSourceDuration + 1e-6)
      throw new Error(`beat-repeat: the moment ${fileSecond} s + ${length} s runs past the file's end (${layer.mediaSourceDuration} s); give an earlier from or a shorter length.`);
    if (backwards && fileSecond - read < -1e-6)
      throw new Error(`beat-repeat: the moment ${fileSecond} s back ${length} s runs past the file's start (the clip plays backwards); give a later from or a shorter length.`);
    const { id, name, animations, subjectBoxes, move, recipe, ...media } = layer;
    const sx = layer.scaleX ?? 1, sy = layer.scaleY ?? 1;
    times.forEach((time, index) => {
      const shows = round(Math.min(length, (times[index + 1] ?? Infinity) - time, ctx.sceneDuration - time), 3);
      // Reduced motion: the replays are cuts only, no growth and no mirroring.
      const grow = ctx.reduced ? 1 : 1 + index * (input.scaleStep ?? 0);
      const mirror = !ctx.reduced && input.flip === "alternate" && index % 2 === 1 ? -1 : 1;
      // A backwards clip reads its stretch from the end, so the stretch ends on the moment.
      const offset = backwards ? round(Math.max(0, fileSecond - shows * speed), 3) : fileSecond;
      const copy = ctx.add(`r${index + 1}`, createLayer("video", {
        ...media, mediaStart: time, mediaOffset: offset, mediaDuration: shows, mediaSpeed: speed, volume: 0,
        scaleX: round(sx * grow * mirror, 4), scaleY: round(sy * grow, 4),
      }), { above: layer.id });
      if (time > 0) ctx.animate(copy, "show", show(time));
      ctx.animate(copy, "hide", hide(round(time + shows, 3)));
    });
    const calm = ctx.reduced && (input.scaleStep || input.flip === "alternate") ? "; reduced motion: no growth or mirroring" : "";
    ctx.note(`beat-repeat on ${layer.id}: file ${fileSecond} s for ${length} s${backwards ? " backwards" : ""} at ${speed}x, at ${times.join(", ")} s (muted copies)${calm}`);
    return { start: first, end: round(times.at(-1) + Math.min(length, ctx.sceneDuration - times.at(-1)), 3), tags: ["beat-cut"] };
  },
};
