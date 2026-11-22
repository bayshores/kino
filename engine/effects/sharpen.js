// Sharpen and deband: two clean-ups for upscaled or compressed footage (anime edits run both).
//
// sharpen: an unsharp mask without halos. The layer plus `amount` times its difference from a soft
// copy (a Gaussian blur of `radius` scene pixels) makes lines steeper; that alone overshoots on both
// sides of a line (a bright rim and a dark rim: the halo). So the result is held between the
// darkest and the lightest pixel near it (feMorphology erode and dilate over the same radius,
// feBlend lighten then darken): an edge gets steeper but never brighter or darker than the
// picture already is there.
//
// deband: the stair-steps a codec leaves in smooth gradients (sky, a glow, a dark wall). Flat
// areas (where the layer is within `threshold` of a wide soft copy) take that soft copy, real
// edges and texture keep their own pixels (the way deblock does, wider), and fine still noise of
// `grain` levels is added over the smoothed part so the gradient does not band again in 8 bits.
import { filterEffect } from "./svg.js";
import { clamp } from "../numbers.js";

const number = (label, value, min, max, step, unit = "", extra = {}) =>
  ({ type: "number", label, default: value, min, max, step, unit, ...extra });

export const SHARPEN_EFFECT = {
  key: "sharpen", label: "Sharpen", group: "Utility", kind: "ranged", render: renderSharpen,
  parameters: {
    // How much of the difference from the soft copy is added (0 none; 1 doubles the edge contrast).
    amount: number("Amount", 0.8, 0, 3, 0.05),
    // Scene pixels: about the width of the lines to sharpen (1 for 1080p anime line art).
    radius: number("Radius", 1.2, 0.3, 8, 0.1, "px"),
  },
};

export const DEBAND_EFFECT = {
  key: "deband", label: "Deband", group: "Utility", kind: "ranged", render: renderDeband,
  parameters: {
    // Scene pixels: wider than a band (a band in a 1080p gradient is often 6 to 20 px).
    radius: number("Radius", 10, 1, 48, 0.5, "px"),
    // The difference from the soft copy (0 to 1 of the color range) still smoothed fully; 0 turns it off.
    threshold: number("Threshold", 0.02, 0, 0.25, 0.001),
    // Still noise over the smoothed areas, in 8-bit levels (0 none).
    grain: number("Grain", 1.5, 0, 6, 0.1),
  },
};

const fmt = (value) => {
  const rounded = Number(value.toFixed(6));
  return Object.is(rounded, -0) ? "0" : String(rounded);
};

function read(definition, frame, key) {
  const field = definition.parameters[key];
  const value = frame?.parameters?.[key];
  return clamp(Number.isFinite(value) ? value : field.default, field.min, field.max);
}

// How many scene pixels one layer unit covers (as deblock.js and finish.js read it).
function sceneScale(frame) {
  const [a, b, c, d] = Array.isArray(frame.helpers?.scene?.matrix) ? frame.helpers.scene.matrix : [1, 0, 0, 1];
  const scale = Math.max(Math.hypot(a, b), Math.hypot(c, d));
  return Number.isFinite(scale) && scale > 0 ? scale : 1;
}

export function renderSharpen(frame) {
  const amount = read(SHARPEN_EFFECT, frame, "amount");
  if (amount === 0) return frame.content;
  const radius = read(SHARPEN_EFFECT, frame, "radius") / sceneScale(frame);
  // The neighborhood the result is held inside: at least one layer pixel each way.
  const reach = Math.max(1, Math.round(radius));
  return filterEffect(frame, [
    `<feGaussianBlur in="SourceGraphic" stdDeviation="${fmt(radius)}" edgeMode="duplicate" result="sharpenSoft"/>`,
    `<feComposite in="SourceGraphic" in2="sharpenSoft" operator="arithmetic" k1="0" k2="${fmt(1 + amount)}" k3="${fmt(-amount)}" k4="0" result="sharpenUnsharp"/>`,
    `<feMorphology in="SourceGraphic" operator="erode" radius="${reach}" result="sharpenLow"/>`,
    `<feMorphology in="SourceGraphic" operator="dilate" radius="${reach}" result="sharpenHigh"/>`,
    '<feBlend in="sharpenUnsharp" in2="sharpenLow" mode="lighten" result="sharpenFloor"/>',
    '<feBlend in="sharpenFloor" in2="sharpenHigh" mode="darken" result="sharpenHeld"/>',
    // Back to the layer's own shape and see-through parts.
    '<feComposite in="sharpenHeld" in2="SourceGraphic" operator="in"/>',
  ], { padding: 0 });
}

export function renderDeband(frame) {
  const threshold = read(DEBAND_EFFECT, frame, "threshold");
  if (threshold === 0) return frame.content;
  const deviation = read(DEBAND_EFFECT, frame, "radius") / sceneScale(frame);
  const grain = read(DEBAND_EFFECT, frame, "grain") / 255;
  // Alpha = 2 - (r + g + b) / (3 x threshold): 1 up to the threshold, 0 from twice it.
  const weight = -1 / (3 * threshold);
  // Gray noise around 0.5 from feTurbulence, added as grain x 2 x (noise - 0.5).
  const noise = grain > 0 ? [
    '<feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="1" seed="7" stitchTiles="stitch" result="debandNoiseColor"/>',
    '<feColorMatrix in="debandNoiseColor" type="matrix" values="0.33 0.33 0.33 0 0 0.33 0.33 0.33 0 0 0.33 0.33 0.33 0 0 0 0 0 0 1" result="debandNoise"/>',
    `<feComposite in="debandSoft" in2="debandNoise" operator="arithmetic" k1="0" k2="1" k3="${fmt(2 * grain)}" k4="${fmt(-grain)}" result="debandGrain"/>`,
  ] : [];
  return filterEffect(frame, [
    `<feGaussianBlur in="SourceGraphic" stdDeviation="${fmt(deviation)}" edgeMode="duplicate" result="debandSoft"/>`,
    ...noise,
    '<feBlend in="SourceGraphic" in2="debandSoft" mode="difference" result="debandDifference"/>',
    `<feColorMatrix in="debandDifference" type="matrix" values="0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 ${fmt(weight)} ${fmt(weight)} ${fmt(weight)} 0 2" result="debandFlat"/>`,
    `<feComposite in="${grain > 0 ? "debandGrain" : "debandSoft"}" in2="debandFlat" operator="in" result="debandSmoothed"/>`,
    '<feComposite in="debandSmoothed" in2="SourceGraphic" operator="over" result="debandMixed"/>',
    '<feComposite in="debandMixed" in2="SourceGraphic" operator="in"/>',
  ], { padding: 0 });
}
