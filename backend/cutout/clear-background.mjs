// cut_out {layer, engine:"color"}: clears the flat background of a picture cut from an app's
// screenshot (a tile, a logo, a settings row), so it no longer shows as a rectangle on another
// backdrop. The background color (the most common color of the picture's 2 px border, or one the
// agent gives) becomes transparency by color-to-alpha: each pixel gets the least opacity that
// explains it as some color over the background, and that color. Anti-aliased text edges then stay
// smooth on any backdrop. keepInside clears only the background joined to the border (within
// NEAR of its color, plus a RIM for the anti-aliased edge), so an enclosed dark detail inside a
// card stays opaque.
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { encodeRenderPng } from "../render-png.mjs";

// Bump when the same file and settings would give another picture.
export const CLEAR_FORMAT = 1;
// The border read for the background color, in pixels.
const BORDER = 2;
// keepInside: a pixel joins the outside when no channel is further than this from the background
// (40 of 255, a guess that kept a dark app's tile whole), and the outside then grows by RIM pixels
// so the anti-aliased edge around it is cleared too.
const NEAR = 40;
const RIM = 2;
// The largest picture read (a 5K screenshot is 14.7 million pixels).
const MAX_PIXELS = 40_000_000;
// The border's most common color must cover this share of its opaque pixels to count as flat.
const FLAT_SHARE = 0.5;

const hex = (rgb) => `#${rgb.map((value) => value.toString(16).padStart(2, "0")).join("")}`;

/** [r, g, b] of a "#rgb" or "#rrggbb" color. */
export function parseHex(color) {
  const digits = color.slice(1);
  const full = digits.length === 3 ? [...digits].map((digit) => digit + digit).join("") : digits;
  return [0, 2, 4].map((at) => parseInt(full.slice(at, at + 2), 16));
}

/**
 * The border's background: { color: [r, g, b], share, seeThrough }. color is the most common
 * color of the border's opaque pixels (grouped by 8 levels a channel, then the most common exact
 * color in that group, so a JPEG's noise still gives one color); share is the part of those
 * pixels in its group; seeThrough the part of the border already under half opacity.
 */
export function borderColor(data, width, height) {
  const groups = new Map();
  let opaque = 0, clear = 0, all = 0;
  const visit = (x, y) => {
    const at = (y * width + x) * 4;
    all += 1;
    if (data[at + 3] < 128) { clear += 1; return; }
    opaque += 1;
    const group = ((data[at] >> 3) << 10) | ((data[at + 1] >> 3) << 5) | (data[at + 2] >> 3);
    const exact = (data[at] << 16) | (data[at + 1] << 8) | data[at + 2];
    let entry = groups.get(group);
    if (!entry) groups.set(group, (entry = { count: 0, exact: new Map() }));
    entry.count += 1;
    entry.exact.set(exact, (entry.exact.get(exact) ?? 0) + 1);
  };
  const band = Math.min(BORDER, Math.ceil(width / 2), Math.ceil(height / 2));
  for (let y = 0; y < height; y += 1) {
    const edgeRow = y < band || y >= height - band;
    for (let x = 0; x < width; x += 1) if (edgeRow || x < band || x >= width - band) visit(x, y);
  }
  let best = null;
  for (const entry of groups.values()) if (!best || entry.count > best.count) best = entry;
  const seeThrough = all ? clear / all : 0;
  if (!best) return { color: null, share: 0, seeThrough };
  let top = 0, topCount = -1;
  for (const [exact, count] of best.exact) if (count > topCount) { top = exact; topCount = count; }
  return { color: [(top >> 16) & 255, (top >> 8) & 255, top & 255], share: best.count / opaque, seeThrough };
}

// keepInside: 1 for the pixels joined to the border whose channels are all within NEAR of the
// background (4-neighbors), grown by RIM pixels (marked 2: the rim).
function outsideMask(data, width, height, bg) {
  const total = width * height;
  const near = (index) => {
    const at = index * 4;
    return Math.abs(data[at] - bg[0]) < NEAR && Math.abs(data[at + 1] - bg[1]) < NEAR && Math.abs(data[at + 2] - bg[2]) < NEAR;
  };
  const outside = new Uint8Array(total);
  const queue = new Int32Array(total);
  let head = 0, tail = 0;
  const seed = (index) => { if (!outside[index] && near(index)) { outside[index] = 1; queue[tail++] = index; } };
  for (let x = 0; x < width; x += 1) { seed(x); seed((height - 1) * width + x); }
  for (let y = 0; y < height; y += 1) { seed(y * width); seed(y * width + width - 1); }
  while (head < tail) {
    const index = queue[head++];
    const x = index % width;
    if (x > 0) seed(index - 1);
    if (x < width - 1) seed(index + 1);
    if (index >= width) seed(index - width);
    if (index < total - width) seed(index + width);
  }
  // Grown one pixel a pass (to the 4 neighbors), RIM passes: the grown pixels are 2.
  let mask = outside;
  for (let pass = 0; pass < RIM; pass += 1) {
    const grown = mask.slice();
    for (let index = 0; index < total; index += 1) {
      if (mask[index]) continue;
      const x = index % width;
      if ((x > 0 && mask[index - 1]) || (x < width - 1 && mask[index + 1]) || (index >= width && mask[index - width]) || (index < total - width && mask[index + width])) grown[index] = 2;
    }
    mask = grown;
  }
  return mask;
}

// A rim pixel's nearest inside pixel (not outside, not rim) within RIM + 1 pixels, or -1.
function nearestInside(mask, width, height, x, y) {
  for (let reach = 1; reach <= RIM + 1; reach += 1)
    for (let dy = -reach; dy <= reach; dy += 1)
      for (let dx = -reach; dx <= reach; dx += 1) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) !== reach) continue;
        const nx = x + dx, ny = y + dy;
        if (nx >= 0 && ny >= 0 && nx < width && ny < height && !mask[ny * width + nx]) return ny * width + nx;
      }
  return -1;
}

/**
 * Color-to-alpha of RGBA pixels against background `bg` ([r, g, b]): a new RGBA array (straight
 * alpha) and { clear, partial }, the shares of pixels now fully and partly see-through. Per
 * channel, alpha is (p - bg) / (255 - bg) above the background and (bg - p) / bg below it; the
 * pixel's alpha is the largest, and its color bg + (p - bg) / alpha. The file's own alpha is kept
 * (multiplied). With keepInside only the outside (outsideMask) is cleared, and a rim pixel next to
 * an inside one is matted against that inside color (its share of the way from the background to
 * it, never under the color-to-alpha one), so a card's own fill in the rim stays opaque instead of
 * showing a faint band around the card.
 */
export function colorToAlpha(data, width, height, bg, { keepInside = false } = {}) {
  const total = width * height;
  const out = new Uint8ClampedArray(total * 4);
  const outside = keepInside ? outsideMask(data, width, height, bg) : null;
  let clear = 0, partial = 0;
  for (let index = 0; index < total; index += 1) {
    const at = index * 4;
    if (outside && !outside[index]) {
      out[at] = data[at]; out[at + 1] = data[at + 1]; out[at + 2] = data[at + 2]; out[at + 3] = data[at + 3];
    } else {
      let alpha = 0;
      for (let channel = 0; channel < 3; channel += 1) {
        const difference = data[at + channel] - bg[channel];
        const share = difference > 0 ? difference / (255 - bg[channel]) : difference < 0 ? -difference / bg[channel] : 0;
        if (share > alpha) alpha = share;
      }
      const inside = outside?.[index] === 2 ? nearestInside(outside, width, height, index % width, Math.floor(index / width)) : -1;
      if (inside >= 0) {
        let along = 0, length = 0;
        for (let channel = 0; channel < 3; channel += 1) {
          const toward = data[inside * 4 + channel] - bg[channel];
          along += (data[at + channel] - bg[channel]) * toward;
          length += toward * toward;
        }
        if (length > 0 && along / length > alpha) alpha = along / length;
      }
      if (alpha > 1) alpha = 1;
      for (let channel = 0; channel < 3; channel += 1)
        out[at + channel] = alpha > 1e-4 ? bg[channel] + (data[at + channel] - bg[channel]) / alpha : bg[channel];
      out[at + 3] = alpha * data[at + 3];
    }
    if (out[at + 3] === 0) clear += 1;
    else if (out[at + 3] < 255) partial += 1;
  }
  return { data: out, clear: clear / total, partial: partial / total };
}

/** The RGBA pixels of an image file (PNG, JPEG, WebP): { data, width, height }. */
export async function readImagePixels(file) {
  const image = await loadImage(file);
  const { width, height } = image;
  if (!(width > 0 && height > 0)) throw new Error("the picture has no pixels.");
  if (width * height > MAX_PIXELS) throw new Error(`the picture is ${width}x${height}, over ${MAX_PIXELS / 1e6} million pixels; crop it first.`);
  const canvas = createCanvas(width, height);
  const context = canvas.getContext("2d");
  context.drawImage(image, 0, 0);
  return { data: context.getImageData(0, 0, width, height).data, width, height };
}

/**
 * Clears the background of image `file`: { png (bytes), width, height, color ("#rrggbb"), from
 * ("border" or "given"), clear, partial }. color is "#rrggbb" or undefined (the border's). A
 * border that is not one flat color, or is already see-through, is refused with what to send.
 */
export async function clearImageBackground(file, { color, keepInside = false } = {}) {
  const { data, width, height } = await readImagePixels(file);
  let bg;
  if (color) bg = parseHex(color);
  else {
    const border = borderColor(data, width, height);
    if (border.seeThrough >= 0.5)
      throw new Error(`${Math.round(border.seeThrough * 100)}% of the picture's border is already see-through: its background is clear.`);
    if (border.share < FLAT_SHARE)
      throw new Error(`the picture's border is not one flat color (its most common color ${hex(border.color)} covers ${Math.round(border.share * 100)}% of it). Give color:"#rrggbb" for the background to clear, or use cut_out without engine for a photo's subject.`);
    bg = border.color;
  }
  const made = colorToAlpha(data, width, height, bg, { keepInside });
  const png = await encodeRenderPng(made.data, width, height);
  return { png, width, height, color: hex(bg), from: color ? "given" : "border", clear: made.clear, partial: made.partial };
}
