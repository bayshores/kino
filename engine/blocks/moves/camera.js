// Two camera accents any layer can take (impact-accent is the one that reads a measured hit; these
// are the agent's own call). In a music edit check wants each loud accent on a cue, so put a shake
// at "cue:<name>" there; a punch-in is a zoom and needs none.
// - punch-in: the frame snaps closer on a point (a digital zoom on a hit or a line), holds, then
//   eases back, cuts back or stays. Built the way editors key it: a scale jump over 2 to 4 frames
//   with a strong ease-out, the point kept still (the layer moves so the point does not), and a
//   touch of zoom blur on the snap only. It starts from the layer's place and size at that moment
//   and returns to them.
// - shake: three styles. random: fractal noise (a wiggle, as motion tools key camera shake with
//   wiggle(frequency, amount)) dying down over its length. impact: the way editors key a hit
//   (S_Shake with amplitude keyed to 0): a jolt along `direction` that swings back 3 to 5 times
//   at 8 to 14 a second and decays exponentially to rest (a decaying sine with a little noise
//   over it, so it is not mechanical), a turn that follows the jolt, and a scale kick that springs
//   back; the hit's frame is at rest and the jolt lands on the next one, so a cut on the hit does
//   not jump. handheld: slow fractal drift (0.3 to 1.5 a second) in place and turn, plus a slow
//   breath of scale, for a long stretch of a shot (fine handheld drift, not an earthquake).
//   On a layer that fills the frame it also scales the layer up a little meanwhile, so no edge
//   shows. All of them are layer moves, so the preview and render motion blur smear them.
// Both hold the keys they move (place, size, turn) for their whole length, so a layer that moves
// those keys itself during one is refused with the window to use instead (a custom animation
// replaces the value of the keys it names while it plays).
// Reduced motion: a punch-in cuts in at half the scale with no blur; no random or impact shake
// (a note says so); handheld keeps a quarter of its drift in place only, no turn or scale.
import { enabledAnimations } from "../../animationEnabled.js";
import { CURVES, boxOf, coversFrameAt, effect, motion, pointIn, round, scaledAbout } from "./kit.js";

const FRAME = 1 / 30;
const OUTS = ["back", "cut", "stay"];
const AXES = ["both", "x", "y"];
const STYLES = ["random", "impact", "handheld"];
// Each style's defaults (guesses fitted to the craft study's numbers; strength in px at 1080p).
// impact: a 36 px jolt (1.9% of the width) at 10 a second, 0.8 degrees, a 3% scale kick, 0.4 s;
// handheld: 10 px (0.5%) at 0.7 a second, 0.3 degrees, a 0.6% breath, 3 s.
const STYLE = Object.freeze({
  random: { strength: 18, frequency: 8, rotation: 0.8, decay: 0.85, length: 0.5 },
  impact: { strength: 36, frequency: 10, rotation: 0.8, decay: 0.99, length: 0.4, kick: 0.03 },
  handheld: { strength: 10, frequency: 0.7, rotation: 0.3, decay: 0, length: 3, kick: 0.006 },
});
// The slow breath of scale a handheld shake adds: one swing about every 2.5 s.
const BREATH_RATE = 0.4;
// Jumps to the end value at once (the move's own easing shapes a ramp or a wiggle).
const SNAP = Object.freeze([0, 1, 0, 1]);
const backTime = (snap) => Math.max(0.18, snap * 2.5);

/** The layer's own move of one of `keys` that plays inside [from, to] seconds, or undefined. */
function movesInside(layer, keys, from, to) {
  return enabledAnimations(layer.animations ?? []).find((animation) => animation && ["in", "out", "custom"].includes(animation.kind) && (!animation.unit || animation.unit === "layer")
    && [...Object.keys(animation.from ?? {}), ...Object.keys(animation.to ?? {})].some((key) => keys.includes(key))
    && (animation.start ?? 0) < to - 1e-6 && (animation.start ?? 0) + (animation.duration ?? 0) > from + 1e-6);
}
function refuseOwnMove(move, layer, keys, from, to) {
  const own = movesInside(layer, keys, from, to);
  if (own) throw new Error(`${move}: ${layer.id} already moves its place or size from ${round(own.start ?? 0)} to ${round((own.start ?? 0) + (own.duration ?? 0))} s, inside the ${move} (${round(from)} to ${round(to)} s); put the ${move} before or after that move, or on another layer.`);
}

function punchLength(input) {
  const snap = input.in ?? 0.1, hold = input.hold ?? 0.5, out = input.out ?? "back";
  return snap + hold + (out === "back" ? backTime(snap) : out === "cut" ? FRAME : 0);
}

export const punchIn = {
  name: "punch-in",
  needsAt: true,
  nested: ["layer"],
  about: "the frame snaps closer on a point in a few frames (a digital zoom), holds, then eases back, cuts back or stays; any picture, clip, text or group",
  fits: "a hit, a reaction, a line that lands; one per moment",
  tags: ["punch-in"],
  length: punchLength({}),
  lasts: "not needed: snap, hold and out",
  fields: {
    layer: { kind: "layer", required: true, about: "the layer the frame punches into (usually the full-frame clip; it must not move its own place or size meanwhile)" },
    scale: { kind: "number", low: 1.02, high: 3, about: "how much closer, times its size now (default 1.2)" },
    point: { kind: "point", about: "[x, y] in % of the layer's box that stays still (default its center; give the face or the subject)" },
    in: { kind: "number", low: 0.03, high: 1, about: "seconds of the snap (default 0.1: 3 frames)" },
    hold: { kind: "number", low: 0, high: 10, about: "seconds it holds close (default 0.5)" },
    out: { kind: "choice", values: OUTS, about: "back (eases out, default), cut (jumps back) or stay (holds close to the layer's end)" },
    blur: { kind: "number", low: 0, high: 1, about: "zoom blur on the snap (default 0.12; 0 none)" },
  },
  example: { layer: "shot-a", scale: 1.1, point: [50, 40], at: 1 },
  setup: "shot-a, a full-frame picture",
  timing: (input) => ({ length: round(punchLength(input)) }),
  // align land (the default at a cue): the snap ends on the hit.
  lands: { share: (input, { duration, reduced }) => (reduced ? 0 : Math.min(input.in ?? 0.1, duration) / duration), on: "the end of its snap" },
  build(ctx, input) {
    const layer = ctx.layer(input.layer, "layer");
    const t = ctx.start;
    const here = ctx.stateAt(layer.id, t);
    const scaleX = here.scaleX ?? layer.scaleX ?? 1, scaleY = here.scaleY ?? layer.scaleY ?? 1;
    const box = { ...boxOf(layer), x: here.x ?? layer.x, y: here.y ?? layer.y };
    const factor = ctx.reduced ? 1 + ((input.scale ?? 1.2) - 1) / 2 : input.scale ?? 1.2;
    const moved = scaledAbout(box, pointIn(box, input.point), factor);
    const rest = { x: round(box.x, 2), y: round(box.y, 2), scaleX: round(scaleX, 4), scaleY: round(scaleY, 4) };
    const close = { x: round(moved.x, 2), y: round(moved.y, 2), scaleX: round(scaleX * factor, 4), scaleY: round(scaleY * factor, 4) };
    const snap = ctx.reduced ? 0.001 : input.in ?? 0.1;
    const hold = input.hold ?? 0.5, out = input.out ?? "back";
    const back = out === "cut" ? 0.001 : backTime(snap);
    refuseOwnMove("punch-in", layer, Object.keys(rest), t, t + snap + hold + (out === "stay" ? 0 : back));
    ctx.animate(layer.id, "in", motion({ name: `Punch in x${round(factor, 2)}`, start: t, duration: snap, easing: CURVES.settle, from: rest, to: close }));
    const blur = input.blur ?? 0.12;
    if (!ctx.reduced && blur > 0)
      ctx.animate(layer.id, "blur", effect({ name: "Punch blur", effect: "zoom-blur", start: t, duration: snap, easing: CURVES.settle, from: { amount: blur }, to: { amount: 0 } }));
    let end = t + snap + hold;
    if (out !== "stay") {
      ctx.animate(layer.id, "out", motion({ name: out === "cut" ? "Punch cut back" : "Punch back", start: end, duration: back, easing: CURVES.fade, from: close, to: rest }));
      end += out === "cut" ? FRAME : back;
    }
    return { end: round(end), tags: punchIn.tags };
  },
};

export const shake = {
  name: "shake",
  needsAt: true,
  nested: ["layer"],
  about: "a shake: random (noise that dies down), impact (a jolt along direction that springs back and settles: weight on a hit) or handheld (slow drift for a long stretch of a shot); in a music edit put a random or impact one on a cue (at \"cue:<name>\")",
  fits: "impact on a hit; handheld under a shot",
  tags: ["shake"],
  length: 0.5,
  shortest: 0.1,
  fields: {
    layer: { kind: "layer", required: true, about: "the layer that shakes (usually the full-frame clip; one that fills the frame is scaled up a little meanwhile so no edge shows; it must not move its own place or size meanwhile)" },
    style: { kind: "choice", values: STYLES, about: "random (default), impact (jolt, decaying swing, turn and scale kick; 0.4 s) or handheld (slow drift in place, turn and scale; 3 s)" },
    strength: { kind: "number", low: 1, high: 200, about: "the largest offset in px at 1080p (default 18; impact 36, handheld 10)" },
    frequency: { kind: "number", low: 0.2, high: 30, about: "shakes a second (default 8; impact 10, handheld 0.7; above 14 reads as jitter at 30 fps)" },
    rotation: { kind: "number", low: 0, high: 15, about: "the largest turn in degrees (default 0.8; handheld 0.3; 0 none)" },
    direction: { kind: "number", low: 0, high: 360, about: "impact: the hit's direction in degrees (0 right, 90 down, the default)" },
    kick: { kind: "number", low: 0, high: 0.2, about: "impact: the scale kick (default 0.03, 3%); handheld: the breath of scale (default 0.006)" },
    axis: { kind: "choice", values: AXES, about: "both (default), x (side to side) or y (up and down)" },
    decay: { kind: "number", low: 0, high: 1, about: "how much it dies down by the end (default 0.85; impact 0.99; handheld 0 keeps it even)" },
  },
  example: { layer: "shot-a", strength: 24, at: 1, dur: 0.5 },
  setup: "shot-a, a full-frame picture",
  // The jolt is its first frames: it lands where it starts.
  lands: { share: 0, on: "its jolt, at its start" },
  timing: (input) => ({ length: STYLE[input.style ?? "random"].length }),
  build(ctx, input) {
    const layer = ctx.layer(input.layer, "layer");
    const t = ctx.start;
    const style = input.style ?? "random", defaults = STYLE[style];
    if (ctx.reduced && style !== "handheld") { ctx.note("shake: none in reduced motion"); return { start: t, end: round(t + FRAME), tags: [] }; }
    if (style === "impact") return impactShake(ctx, layer, input, defaults);
    if (style === "handheld") return handheldShake(ctx, layer, input, defaults);
    const axis = input.axis ?? "both";
    const size = (input.strength ?? defaults.strength) * ctx.scale;
    const turn = input.rotation ?? defaults.rotation;
    const decay = input.decay ?? defaults.decay;
    const length = ctx.duration;
    const seed = ctx.rng.pick([5, 11, 23, 37, 61, 97]);
    const here = ctx.stateAt(layer.id, t);
    const amount = {
      ...(axis !== "y" ? { x: round(size, 1) } : {}),
      ...(axis !== "x" ? { y: round(size, 1) } : {}),
      ...(turn > 0 ? { rotation: round(turn, 2) } : {}),
    };
    const covers = coversFrameAt(ctx, layer.id, t);
    refuseOwnMove("shake", layer, [...Object.keys(amount), ...(covers ? ["scaleX", "scaleY"] : [])], t, t + length);
    // It dies down to (1 - decay) of its size by the end: e^(-rate * length) = 1 - decay.
    const dying = decay > 0 ? round(-Math.log(1 - decay * 0.999) / length, 3) : 0;
    const rest = Object.fromEntries(Object.keys(amount).map((key) => [key, round(here[key] ?? layer[key] ?? 0, 2)]));
    ctx.animate(layer.id, "shake", { ...motion({ name: "Shake", start: t, duration: length, easing: SNAP, from: rest, to: rest }),
      behavior: { wiggle: { amount, rate: input.frequency ?? 8, seed, ...(dying > 0 ? { decay: dying } : {}) } } });
    // A layer that fills the frame grows just enough to cover its edges at the largest offset and
    // turn (the wiggle never passes its amount), then eases back while the shake dies down.
    if (covers) {
      const scaleX = here.scaleX ?? layer.scaleX ?? 1, scaleY = here.scaleY ?? layer.scaleY ?? 1;
      const wide = (here.width ?? layer.width) * scaleX, tall = (here.height ?? layer.height) * scaleY;
      const turned = (turn * Math.PI / 180) * Math.max(wide, tall) / Math.min(wide, tall);
      const need = Math.max(axis !== "y" ? (2 * size) / wide : 0, axis !== "x" ? (2 * size) / tall : 0) + turned;
      const grow = round(need * 1.1, 4);
      const base = { scaleX: round(scaleX, 4), scaleY: round(scaleY, 4) };
      const peak = { scaleX: round(scaleX * (1 + grow), 4), scaleY: round(scaleY * (1 + grow), 4) };
      const up = Math.min(0.08, length * 0.2), back = decay > 0 ? 0.4 : 0.15;
      ctx.animate(layer.id, "grow", motion({ name: "Shake cover", start: t, duration: up, easing: CURVES.settle, from: base, to: peak }));
      ctx.animate(layer.id, "settle", motion({ name: "Shake cover back", start: t + length * (1 - back), duration: length * back, easing: CURVES.drift, from: peak, to: base }));
    }
    return { end: round(t + length), tags: shake.tags };
  },
};

// The layer's size now and the extra scale that keeps a frame-filling layer covered at an offset
// of `offset.x` and `offset.y` px and a turn of `turn` degrees (0 when the layer does not fill the frame).
function coverOf(ctx, layer, here, offset, turn) {
  const scaleX = here.scaleX ?? layer.scaleX ?? 1, scaleY = here.scaleY ?? layer.scaleY ?? 1;
  if (!coversFrameAt(ctx, layer.id, ctx.start)) return { scaleX, scaleY, grow: 0, covers: false };
  const wide = (here.width ?? layer.width) * scaleX, tall = (here.height ?? layer.height) * scaleY;
  const turned = (turn * Math.PI / 180) * Math.max(wide, tall) / Math.min(wide, tall);
  const need = Math.max((2 * offset.x) / wide, (2 * offset.y) / tall) + turned;
  return { scaleX, scaleY, grow: need * 1.1, covers: true };
}
const scaled = ({ scaleX, scaleY }, factor) => ({ scaleX: round(scaleX * factor, 4), scaleY: round(scaleY * factor, 4) });

// impact: a sine (phase 0, so the hit's frame is at rest) of `frequency` along the direction,
// decaying to (1 - decay) of its size by the end, with noise at a third of its size over it; the
// turn swings with it. The scale kicks up over one frame and eases back over the whole length.
function impactShake(ctx, layer, input, defaults) {
  const t = ctx.start, length = ctx.duration;
  const axis = input.axis ?? "both";
  const size = (input.strength ?? defaults.strength) * ctx.scale;
  const turn = input.rotation ?? defaults.rotation;
  const rate = input.frequency ?? defaults.frequency;
  const decay = Math.min(0.999, input.decay ?? defaults.decay);
  const kick = input.kick ?? defaults.kick;
  const angle = ((input.direction ?? 90) * Math.PI) / 180;
  const jolt = { x: axis === "y" ? 0 : Math.cos(angle) * size, y: axis === "x" ? 0 : Math.sin(angle) * size };
  const keys = ["x", "y"].filter((key) => Math.abs(jolt[key]) >= 0.05);
  const here = ctx.stateAt(layer.id, t);
  // The sine's first crest is about 0.8 of the jolt (it has decayed by then) and the noise comes in
  // over 1/rate s as the swing dies, so the jolt itself bounds each axis's offset.
  const cover = coverOf(ctx, layer, here, { x: Math.abs(jolt.x), y: Math.abs(jolt.y) }, turn);
  refuseOwnMove("shake", layer, [...keys, ...(turn > 0 ? ["rotation"] : []), ...(cover.covers || kick > 0 ? ["scaleX", "scaleY"] : [])], t, t + length);
  // e^(-rate * length) = 1 - decay: the swing is that share of its size at the end.
  const dying = round(-Math.log(1 - decay) / length, 3);
  // The turn leans with the jolt's side (a hit to the right turns clockwise).
  const lean = jolt.x < 0 ? -1 : 1;
  const swing = { ...Object.fromEntries(keys.map((key) => [key, round(jolt[key], 1)])), ...(turn > 0 ? { rotation: round(lean * turn, 2) } : {}) };
  const noise = Object.fromEntries(Object.entries(swing).map(([key, value]) => [key, round(Math.abs(value) / 3, 2)]));
  const rest = Object.fromEntries(Object.keys(swing).map((key) => [key, round(here[key] ?? layer[key] ?? 0, 2)]));
  const seed = ctx.rng.pick([5, 11, 23, 37, 61, 97]);
  // A whole number of half swings, so the sine is at 0 at the end and nothing is held after it.
  // The noise runs at half the swing's rate: its faster octaves stay near 15 a second, not jitter.
  const halves = Math.max(1, Math.round(2 * rate * length));
  ctx.animate(layer.id, "shake", { ...motion({ name: "Impact shake", start: t, duration: length, easing: SNAP, from: rest, to: rest }),
    behavior: { oscillate: { amount: swing, period: round((2 * length) / halves, 4), phase: 0, wave: "sine", decay: dying },
      wiggle: { amount: noise, rate: round(rate / 2, 2), seed, decay: dying } } });
  // Up over one frame after the hit's frame (kick plus cover), then back over the rest.
  const top = 1 + kick + cover.grow;
  if (top > 1.0001) {
    const base = scaled(cover, 1), peak = scaled(cover, top);
    ctx.animate(layer.id, "kick", motion({ name: "Impact kick", start: t, duration: FRAME, easing: CURVES.settle, from: base, to: peak }));
    ctx.animate(layer.id, "kick-back", motion({ name: "Impact kick back", start: t + FRAME, duration: length - FRAME, easing: CURVES.fade, from: peak, to: base }));
  }
  return { end: round(t + length), tags: shake.tags };
}

// handheld: a slow wiggle of place and turn (fractal noise, so it never repeats like a sine) at
// full size from one drift in until one drift before the end, and a breath of scale over the
// whole length, so the layer is its own size again at the end. A frame-filling layer grows over
// the first drift (while the wiggle comes in) and shrinks back over the last.
function handheldShake(ctx, layer, input, defaults) {
  const t = ctx.start, length = ctx.duration;
  const axis = input.axis ?? "both";
  const calm = ctx.reduced;
  const size = (input.strength ?? defaults.strength) * ctx.scale * (calm ? 0.25 : 1);
  const turn = calm ? 0 : input.rotation ?? defaults.rotation;
  const rate = input.frequency ?? defaults.frequency;
  const breath = calm ? 0 : input.kick ?? defaults.kick;
  if (calm) ctx.note("shake handheld: a quarter of its drift in reduced motion, no turn or scale");
  const here = ctx.stateAt(layer.id, t);
  const amount = {
    ...(axis !== "y" ? { x: round(size, 1) } : {}),
    ...(axis !== "x" ? { y: round(size, 1) } : {}),
    ...(turn > 0 ? { rotation: round(turn, 2) } : {}),
  };
  const cover = coverOf(ctx, layer, here, { x: axis !== "y" ? size : 0, y: axis !== "x" ? size : 0 }, turn);
  refuseOwnMove("shake", layer, [...Object.keys(amount), ...(cover.covers || breath > 0 ? ["scaleX", "scaleY"] : [])], t, t + length);
  const rest = Object.fromEntries(Object.keys(amount).map((key) => [key, round(here[key] ?? layer[key] ?? 0, 2)]));
  const seed = ctx.rng.pick([5, 11, 23, 37, 61, 97]);
  ctx.animate(layer.id, "shake", { ...motion({ name: "Handheld drift", start: t, duration: length, easing: SNAP, from: rest, to: rest }),
    behavior: { wiggle: { amount, rate, seed } } });
  // The breath runs the whole length in whole swings plus a half, so it rises from 0 at the start
  // and falls back to 0 from above at the end (never under the cover there); each part below takes
  // its phase from the shake's start, so the swing carries on across them.
  const period = length / (Math.max(0, Math.round(length * BREATH_RATE - 0.5)) + 0.5);
  const base = scaled(cover, 1), peak = scaled(cover, 1 + cover.grow + breath);
  const part = (key, name, start, duration, easing, from, to) => ctx.animate(layer.id, key, { ...motion({ name, start, duration, easing, from, to }),
    ...(breath > 0 ? { behavior: { oscillate: { amount: { scaleX: round(base.scaleX * breath, 4), scaleY: round(base.scaleY * breath, 4) }, period: round(period, 4), phase: round(((start - t) / period) % 1, 4), wave: "sine" } } } : {}) });
  if (cover.covers) {
    const edge = Math.min(1 / rate, length / 2), middle = length - 2 * edge;
    part("grow", "Handheld cover", t, edge, CURVES.drift, base, peak);
    if (middle > 0.001) part("hold", "Handheld breath", t + edge, middle, SNAP, peak, peak);
    part("settle", "Handheld cover back", t + length - edge, edge, CURVES.drift, peak, base);
  } else if (breath > 0) part("breath", "Handheld breath", t, length, SNAP, base, base);
  return { end: round(t + length), tags: shake.tags };
}
