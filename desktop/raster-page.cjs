// The page side of the export worker (desktop/raster-worker.cjs loads this file as its page's
// preload). The worker sends each frame here as an IPC message, {id, svg, marker, draft, width,
// height}; this file checks the SVG, puts it in the page, waits until Chromium can draw it, and
// answers {id, rendererKB} (the renderer's memory) or {id, error}.
//
// Why a message: the worker used to paint by running executeJavaScript with the whole SVG written
// into the script's source, and Chromium kept every such source. The renderer then grew by 2 to 4
// MB for each MB of SVG sent (70 MB a frame on the busiest part of a 1080x1920 final render of a
// project full of video: 583 MB to 2,693 MB over 30 frames), until the Mac ran out of memory. A
// message's text is freed once it is used.
//
// The page has no script of its own (its Content-Security-Policy refuses scripts); this preload
// runs in Electron's isolated world, which shares the page's document.
const { ipcRenderer } = require("electron");

const SVG_NAMESPACE = "http://www.w3.org/2000/svg";
const XLINK_NAMESPACE = "http://www.w3.org/1999/xlink";
const ACTIVE = new Set(["script", "foreignobject", "iframe", "object", "embed", "animate", "animatemotion", "animatetransform", "set", "audio", "video"]);
const RASTER_DATA = /^data:image\/(?:png|jpe?g|gif|webp|avif);base64,/i;
// A picture file of this export, which the worker reads from the export's folder
// (raster-worker.cjs, mediaResponse). backend/chromium-raster.mjs makes these links.
const MEDIA_LINK = /^kino-frame:\/\/media\//i;
const PICTURE_TIMEOUT = 8000;

// Only references to this SVG's own elements (url(#id)) may appear in styles.
function localReferences(value) {
  const rest = value.replace(/url\(\s*(?:"#[^"]*"|'#[^']*'|#[^)]*)\s*\)/gi, "");
  if (/@import|url\s*\(/i.test(rest)) throw new Error("External export styles are unavailable.");
}

function checkedSvg(markup) {
  if (/<!DOCTYPE|<!ENTITY/i.test(markup)) throw new Error("SVG declarations are unavailable in exports.");
  const parsed = new DOMParser().parseFromString(markup, "image/svg+xml");
  const svg = parsed.documentElement;
  if (parsed.querySelector("parsererror") || svg.localName !== "svg" || svg.namespaceURI !== SVG_NAMESPACE)
    throw new Error("Generated SVG did not parse.");
  for (const element of parsed.querySelectorAll("*")) {
    if (ACTIVE.has(element.localName.toLowerCase())) throw new Error("Active content is unavailable in export SVG.");
    for (const attribute of element.attributes) {
      const name = attribute.localName.toLowerCase();
      if (name.startsWith("on")) throw new Error("SVG event handlers are unavailable in exports.");
      if (name === "href" && attribute.value && !attribute.value.startsWith("#") &&
          !RASTER_DATA.test(attribute.value) && !MEDIA_LINK.test(attribute.value))
        throw new Error("Export images must be embedded raster data or pictures of this export.");
      localReferences(attribute.value);
    }
  }
  const styles = [...parsed.querySelectorAll("style")].map(node => node.textContent).join(" ") +
    [...parsed.querySelectorAll("[style]")].map(node => node.getAttribute("style")).join(" ");
  localReferences(styles);
  return { parsed, svg };
}

const hrefOf = element => element.getAttribute("href") || element.getAttributeNS(XLINK_NAMESPACE, "href") || "";

// Loads each picture once before the SVG goes into the page, so the capture never shows a
// picture that is still loading. Answers the loaded Image objects. A tilted drawing's flat bitmap
// (flattenTilts) is waited for once in the page instead (flatImagesLoaded).
function loadPictures(parsed) {
  const sources = new Set([...parsed.querySelectorAll("image:not([data-kino-flat]),feImage")].map(hrefOf)
    .filter(value => RASTER_DATA.test(value) || MEDIA_LINK.test(value)));
  return Promise.all([...sources].map(src => new Promise((resolve, reject) => {
    const image = new Image();
    const timeout = setTimeout(() => reject(new Error("An export image did not load in time.")), PICTURE_TIMEOUT);
    image.onload = () => { clearTimeout(timeout); resolve(image); };
    image.onerror = () => { clearTimeout(timeout); reject(new Error("An export image could not be loaded or decoded.")); };
    image.src = src;
  })));
}

// Each paint asks for its linked pictures under links of its own: kino-frame://media/<file>?paint=<id>
// (the worker answers the same file). Chromium keeps a decoded copy of each picture it draws and,
// when the same picture comes back drawn at another size, may draw it from that copy, which gives a
// little different pixels than a first drawing. So with one link for every paint, a frame's pixels
// depended on what the worker had drawn before and on when Chromium dropped those copies, and each
// of several workers draws other frames before a given one. On a 192x108 test of a JPEG shown at
// changing sizes with zoom blur, inward echoes and radial repeat blur, 3 workers gave 14 of 16
// frames up to 48 levels away from 1 worker, in 4 of 4 runs (raster-workers.test.mjs).
// A new link is a new picture to Chromium, decoded for this paint alone: the same test then gave
// 1 worker's pixels with 2, 3 and 4 workers, in 12 of 12 runs on a quiet computer (paintSvg below
// handles a busy one). Pictures still sent as data: URLs (an effect's own pictures under 16 KB, and
// feImage pictures; backend/export.mjs) keep one URL.
function paintLinks(parsed, id) {
  for (const element of parsed.querySelectorAll("image,feImage")) {
    for (const attribute of element.attributes) {
      if (attribute.localName.toLowerCase() === "href" && MEDIA_LINK.test(attribute.value))
        attribute.value = `${attribute.value.split("?")[0]}?paint=${id}`;
    }
  }
}

// Resolves once every <image> of `node` that links to a picture file has fired its load event.
function linkedImagesLoaded(node) {
  return Promise.all([...node.querySelectorAll("image")].filter(element => MEDIA_LINK.test(hrefOf(element)))
    .map(element => new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("An export image did not load in time.")), PICTURE_TIMEOUT);
      element.addEventListener("load", () => { clearTimeout(timeout); resolve(); }, { once: true });
      element.addEventListener("error", () => { clearTimeout(timeout); reject(new Error("An export image could not be loaded or decoded.")); }, { once: true });
    })));
}

// Linked pictures need two more steps than data: URLs to come out the same every time.
// A data: URL picture is in the page as soon as its <image> is. A linked one (the worker answers it
// with "no-store") is in Chromium's memory cache only while something still uses it: Blink drops a
// no-store resource as soon as its last user goes (blink Resource::DidRemoveClientOrObserver). An
// <image> that finds its picture there shows it at once; one that does not loads it again and
// shows it a moment later. On a test edit's frames 300-372, painted 4 times each, 1 to 7 of the 292 frames
// came out a little different from the data: URL frames in each run: capturing the same frame again
// 20-650 ms later gave the data: URL pixels every time (the redraw came about 40 ms later).
// So the page keeps the frame's loaded pictures (until the next frame's are loaded), so that its
// <image> elements and their <use> copies find them, and waits for each linked <image> to load
// before the two animation frames below. With both, 0 of 292 frames differed (and 0 of 292 with the
// wait alone), and the frames took no longer.
let shownPictures = [];

// A tilted layer (engine/render.js, tiltedTag) is drawn as up to a few thousand triangles, each
// filled with a <use> of the layer's whole flat drawing. Chromium makes a full copy of what a <use>
// points to, so a tilted page of code (about 4,000 glyph paths, 2,048 triangles) became millions of
// elements: frames of a product trailer took over 45 s and the worker grew to 2.8 GB. So the page
// draws each such drawing once, as vector, into a bitmap at OVERSAMPLE times the most output pixels
// one of its units reaches (data-kino-flatten), and the triangles share that one picture. A picture
// drawn from an SVG file cannot load links, so a drawing with effects that links pictures of the
// export (kino-frame://) gets them from the worker as data: URLs (kino:picture, linkedPicture in
// raster-worker.cjs). It used to keep its triangles, and its effects ran once per triangle: a
// 2560x1440 still on ui-plane with a kept-color tritone (about 925 filter steps), a glow and a
// color-grade pulse took 542.6 s for a 2 s draft at 960x540, 25.5 s flat; one final frame of a
// trailer passed the 45 s limit. The last few bitmaps are kept by their SVG text (a linked picture
// by its link and its file's size and modified time), so frames where the flat drawing does not
// change (only the tilt moves) skip the drawing.
const OVERSAMPLE = 2;
const FLAT_PIXELS = 48 * 1024 * 1024;
// A draft frame (check and look frames, a few hundred pixels wide) caps the bitmap at 16 times
// its own pixels (at least 1 megapixel) and never falls back to vector. A tilt reaching far toward
// the viewer asked for a 48 megapixel bitmap on 64 px check frames of a product trailer: about 0.5 s
// to draw each time the drawing changed, and a garbage collection on every frame after.
const DRAFT_FLAT_FACTOR = 16;
const DRAFT_FLAT_MIN = 1024 * 1024;
const flatBitmaps = new Map();

function referencedIds(markup) {
  const ids = new Set();
  for (const match of markup.matchAll(/url\(\s*["']?#([^"')\s]+)/g)) ids.add(match[1]);
  for (const match of markup.matchAll(/href="#([^"]+)"/g)) ids.add(match[1]);
  return ids;
}

// `svgText` is the flat drawing, `drawnText` (when given) gives the text to draw: the same drawing
// with its linked pictures put in.
async function flatBitmap(svgText, width, height, drawnText = async () => svgText) {
  const key = `${width}x${height}\0${svgText}`;
  if (flatBitmaps.has(key)) {
    const picture = flatBitmaps.get(key);
    flatBitmaps.delete(key);
    flatBitmaps.set(key, picture);
    return picture;
  }
  const text = await drawnText();
  if (text === null) return null;
  const link = URL.createObjectURL(new Blob([text], { type: "image/svg+xml" }));
  try {
    const image = new Image();
    image.src = link;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    canvas.getContext("2d").drawImage(image, 0, 0, width, height);
    // toDataURL, not toBlob: Chromium encodes a toBlob in the page's idle time, and this hidden
    // page got none for about 7 s a frame.
    const picture = canvas.toDataURL("image/png");
    flatBitmaps.set(key, picture);
    while (flatBitmaps.size > 3) flatBitmaps.delete(flatBitmaps.keys().next().value);
    return picture;
  } finally {
    URL.revokeObjectURL(link);
  }
}

// The flat bitmap of a drawing that links pictures (`links`, each with this paint's ?paint=): kept
// by each link without it and its file's size and modified time, and drawn with the pictures put
// in as data: URLs. Null when the worker has no such picture: the drawing then keeps its
// triangles, and the picture's own load says what is wrong.
async function linkedFlatBitmap(svgText, pixels, links) {
  // A link as the SVG text writes it (a folder name may hold & and '; XMLSerializer escapes them).
  const plain = link => link.split("?")[0].replace(/&(amp|quot|lt|gt|apos);/g, (_, name) => ({ amp: "&", quot: '"', lt: "<", gt: ">", apos: "'" })[name]);
  const ask = (link, data = false) => ipcRenderer.invoke("kino:picture", { link: plain(link), data }).catch(() => null);
  const stamps = await Promise.all(links.map(link => ask(link)));
  if (stamps.some(answer => typeof answer?.stamp !== "string")) return null;
  let key = svgText;
  links.forEach((link, index) => { key = key.replaceAll(link, () => `${link.split("?")[0]}?stamp=${stamps[index].stamp}`); });
  return flatBitmap(key, ...pixels, async () => {
    const pictures = await Promise.all(links.map(link => ask(link, true)));
    if (pictures.some((answer, index) => typeof answer?.data !== "string" || answer.stamp !== stamps[index].stamp)) return null;
    let text = svgText;
    links.forEach((link, index) => {
      text = text.replaceAll(link, () => pictures[index].data);
      sinceCollect += pictures[index].data.length;
    });
    return text;
  });
}

async function flattenTilts(parsed, draft = false) {
  const root = parsed.documentElement;
  const limit = draft ? Math.min(FLAT_PIXELS, Math.max(DRAFT_FLAT_MIN, DRAFT_FLAT_FACTOR * Number(root.getAttribute("width")) * Number(root.getAttribute("height")) || 0)) : FLAT_PIXELS;
  const serializer = new XMLSerializer();
  // Inner ones first, so an outer drawing holds the inner one's picture.
  for (const source of [...parsed.querySelectorAll("[data-kino-flatten]")].reverse()) {
    // Already in output pixels: render.js counts the export's size in (its rasterScale).
    const reach = Number(source.getAttribute("data-kino-flatten"));
    const [x, y, width, height] = (source.getAttribute("data-kino-box") || "").split(" ").map(Number);
    source.removeAttribute("data-kino-flatten");
    source.removeAttribute("data-kino-box");
    if (!(reach > 0) || ![x, y, width, height].every(Number.isFinite) || !(width > 0) || !(height > 0)) continue;
    // Up to the next quarter step, so frames where only the tilt moves share one bitmap.
    let scale = Math.ceil(reach * OVERSAMPLE * 4) / 4;
    if (width * height * scale * scale > limit) scale = Math.sqrt(limit / (width * height));
    // Never fewer pixels than the output shows (a draft accepts it): then the vector way is kept.
    if (scale < reach && !draft) continue;
    const content = serializer.serializeToString(source.firstElementChild ?? source);
    // The definitions it uses (gradients, clips, masks, filters), and the ones those use.
    const wanted = [...referencedIds(content)], seen = new Set(), defs = [];
    while (wanted.length) {
      const id = wanted.pop();
      if (seen.has(id)) continue;
      seen.add(id);
      const element = parsed.getElementById(id);
      if (!element || source.contains(element)) continue;
      const markup = serializer.serializeToString(element);
      defs.push(markup);
      wanted.push(...referencedIds(markup));
    }
    const pixels = [Math.max(1, Math.ceil(width * scale)), Math.max(1, Math.ceil(height * scale))];
    const svgText = `<svg xmlns="${SVG_NAMESPACE}" xmlns:xlink="${XLINK_NAMESPACE}" width="${pixels[0]}" height="${pixels[1]}" viewBox="${x} ${y} ${width} ${height}" preserveAspectRatio="none"><defs>${defs.join("")}</defs>${content}</svg>`;
    // Its linked pictures (checkedSvg lets no other kind of link in), each by its link of this paint.
    // Without effects (filters) the triangles draw a linked picture cheaply, and a picture that
    // changes every frame (a video's) would cost a flat bitmap every frame: those keep the triangles.
    const links = [...new Set(svgText.match(/kino-frame:\/\/media\/[^"]*/gi) ?? [])];
    if (links.length && !/\bfilter(?:="|:\s*)url\(/.test(svgText)) continue;
    const link = await (links.length ? linkedFlatBitmap(svgText, pixels, links) : flatBitmap(svgText, ...pixels));
    if (!link) continue;
    // Its pixels (the canvas, the PNG text, the decoded picture) count toward the next collection.
    sinceCollect += pixels[0] * pixels[1] * 4;
    const image = parsed.createElementNS(SVG_NAMESPACE, "image");
    for (const [name, value] of [["x", x], ["y", y], ["width", width], ["height", height], ["preserveAspectRatio", "none"], ["href", link], ["data-kino-flat", ""]]) image.setAttribute(name, String(value));
    source.replaceChildren(image);
  }
}

// Resolves once every flattened tilt picture of `node` has loaded.
function flatImagesLoaded(node) {
  return Promise.all([...node.querySelectorAll("image[data-kino-flat]")]
    .map(element => new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("A tilted layer's picture did not load in time.")), PICTURE_TIMEOUT);
      element.addEventListener("load", () => { clearTimeout(timeout); resolve(); }, { once: true });
      element.addEventListener("error", () => { clearTimeout(timeout); reject(new Error("A tilted layer's picture could not be loaded.")); }, { once: true });
    })));
}

// The text of the frames already drawn stays in the renderer until Chromium collects garbage, and
// pictures, not text, are what usually make it do that. 400 frames of 2 MB SVG with no pictures
// grew the renderer to 249 MB before its first collection (frame 55) and to 1,159 MB before its
// second (frame 332). So the page collects garbage itself (desktop/raster-worker.cjs turns on
// V8's gc function) after every COLLECT_AFTER of SVG text, just before it parses the next frame:
// the same 400 frames then stayed between 27 and 92 MB.
// The pictures of earlier paints (each paint loads its own, paintLinks) also stay until a
// collection frees the Image objects that hold them, and an Image is too small for V8 to hurry.
// One 900x600 picture painted 400 times grew the renderer's highest point every 100 paints
// (67, 88, 109, 122 MB), so their pixels (width x height x 4 bytes) count toward COLLECT_AFTER too.
const COLLECT_AFTER = 32 * 1024 * 1024;
let sinceCollect = 0;

// A new frame stays hidden until its pictures and fonts are ready, and shows in the same step as
// the marker. Before, the frame was in view while its <image> elements waited for their load
// events, and a busy computer sometimes drew it then. The finished frame then came out a little
// differently than when there was no early drawing (most likely it was drawn from the pictures that
// early drawing decoded; paintLinks says why that can differ):
// - forcing an early frame (EARLY_FRAME below) gave the first SVG of the JPEG test in
//   backend/raster-workers.test.mjs other pixels in 6 of 6 paints, and its usual pixels in 6 of 6
//   paints once the frame was hidden until ready;
// - 4 copies of that test at once (3 workers, 30 runs each) had runs with a differing frame in 7 of
//   120 runs (8 frames, up to 17 levels of 255) before, and in 0 of 120 after.
// A hidden frame is still laid out, so its fonts load; an early frame now draws an empty page (all
// but an element that sets visibility: visible itself, as a part of a color emoji may).
// For tests only: KINO_RASTER_TEST_EARLY_FRAME=1 waits two animation frames while the pictures
// load, so the early drawing happens every time.
const EARLY_FRAME = process.env.KINO_RASTER_TEST_EARLY_FRAME === "1";

// ---- 3D LUTs in one shader pass ------------------------------------------------------------------
// A 3D LUT effect is drawn in SVG as a lattice of about 925 filter steps (engine/effects/colorGrading.js
// latticeSteps): each a full pass over the layer on the graphics card. A 1080p final of a footage edit
// with two LUT looks spent about 0.5 s a frame there. The page reads each LUT back out of its lattice
// (the same table the lattice interpolates) and draws the layer through it in one WebGL2 pass: the
// layer's own drawing is shown alone first (isolateChain), the worker captures it and sends its
// pixels back (kino:lut-pass, kino:lut-pixels), and a canvas with the result takes the layer's place
// under the effects above it. LUT effects back to back on one layer go through one pass, one table
// after the other. Preview and Resvg still draw the lattice; without WebGL2, or for a drawing this
// does not recognize (a lattice of another shape, a layer inside <defs> or used by a <use>), the page
// keeps the lattice. KINO_RASTER_LUT=lattice keeps it always (tests compare the two).
const LUT_SHADER = process.env.KINO_RASTER_LUT !== "lattice";
// The most LUT layers a frame draws this way (each costs one more capture); the rest keep the lattice.
const MAX_LUT_CHAINS = 4;
// The most LUTs one pass applies (the shader's samplers).
const MAX_CHAIN_LUTS = 4;
const STRAIGHT_VALUES = "1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 0 1";
const NOT_DRAWN = new Set(["defs", "clippath", "mask", "filter", "lineargradient", "radialgradient", "pattern", "symbol", "marker", "style", "title", "desc", "metadata"]);

const numbers = text => String(text ?? "").trim().split(/[\s,]+/).map(Number);

// The LUT a lattice filter draws, or null when `filter` is not one: { sizeR, grid, values (RGBA
// floats, red fastest, then green, then blue), scale, offset (the input domain, per channel),
// strength }.
function latticeLut(filter) {
  const steps = filter.children;
  const total = steps.length;
  // 3g² + 3g + 5 steps for a grid of g (latticeSteps plus the mix and the alpha).
  const grid = Math.round((-3 + Math.sqrt(9 - 12 * (5 - total))) / 6);
  if (!(grid >= 2) || 3 * grid * grid + 3 * grid + 5 !== total) return null;
  const is = (element, name, attributes) => element?.localName === name &&
    Object.entries(attributes).every(([key, value]) => element.getAttribute(key) === value);
  if (!is(steps[0], "feColorMatrix", { in: "SourceGraphic", result: "source" }) || steps[0].getAttribute("values").trim().replace(/\s+/g, " ") !== STRAIGHT_VALUES) return null;
  const scale = [], offset = [];
  for (let channel = 0; channel < 3; channel += 1) {
    const step = steps[1 + channel];
    if (!is(step, "feColorMatrix", { in: "source", result: "rgb"[channel] })) return null;
    const values = numbers(step.getAttribute("values"));
    if (values.length !== 20 || values.some(value => !Number.isFinite(value))) return null;
    scale.push(values[channel]);
    offset.push(values[4]);
  }
  const mix = steps[total - 2], alpha = steps[total - 1];
  if (!is(mix, "feComposite", { in: "lut", in2: "source", operator: "arithmetic", result: "mixed" }) ||
      !is(alpha, "feComposite", { in: "mixed", in2: "SourceAlpha", operator: "in" })) return null;
  const strength = Number(mix.getAttribute("k2"));
  if (!(strength >= 0 && strength <= 1) || Number(mix.getAttribute("k1")) !== 0 || Number(mix.getAttribute("k4")) !== 0) return null;
  let sizeR = 0, values = null, at = 4 + 2 * grid;
  for (let blue = 0; blue < grid; blue += 1) {
    for (let green = 0; green < grid; green += 1) {
      const table = steps[at];
      if (!is(table, "feComponentTransfer", { in: "r", result: "t" }) || !is(steps[at + 1], "feComposite", { in: "t", in2: `g${green}` })) return null;
      const columns = [...table.children].map(func => numbers(func.getAttribute("tableValues")));
      if (columns.length !== 3 || [...table.children].some((func, index) => func.localName !== `feFunc${"RGB"[index]}` || func.getAttribute("type") !== "table")) return null;
      if (!values) {
        sizeR = columns[0].length;
        if (sizeR < 2 || sizeR > 256) return null;
        values = new Float32Array(sizeR * grid * grid * 4);
      }
      if (columns.some(column => column.length !== sizeR || column.some(value => !Number.isFinite(value)))) return null;
      for (let red = 0; red < sizeR; red += 1) {
        const index = ((blue * grid + green) * sizeR + red) * 4;
        values[index] = columns[0][red];
        values[index + 1] = columns[1][red];
        values[index + 2] = columns[2][red];
        values[index + 3] = 1;
      }
      at += green === 0 ? 2 : 3;
    }
    at += blue === 0 ? 1 : 2;
  }
  return at === total - 2 ? { sizeR, grid, values, scale, offset, strength } : null;
}

const filterIdOf = group => /^url\(\s*["']?#([^"')]+)["']?\s*\)$/.exec(group.getAttribute("filter") ?? "")?.[1] ?? null;

// The LUT layers of a frame that one pass can draw: [{ groups (outer to inner), luts, regions }].
// A chain is a <g filter> whose LUT filter's layer is another such <g> with nothing else, and so on;
// it must be drawn in place (only <g> and <a> above it), hold no other LUT, and not be used by <use>.
function lutChains(svg) {
  const luts = new Map();
  const lutOf = group => {
    const id = filterIdOf(group);
    if (!id) return null;
    if (!luts.has(id)) {
      const filter = svg.ownerDocument.getElementById(id);
      luts.set(id, filter?.localName === "filter" && svg.contains(filter) ? latticeLut(filter) : null);
    }
    return luts.get(id);
  };
  const regionOf = group => {
    const filter = svg.ownerDocument.getElementById(filterIdOf(group));
    if (filter.getAttribute("filterUnits") !== "userSpaceOnUse") return null;
    const region = ["x", "y", "width", "height"].map(name => Number(filter.getAttribute(name)));
    return region.every(Number.isFinite) ? region : null;
  };
  const uses = [...svg.querySelectorAll("use")].map(use => svg.ownerDocument.getElementById((use.getAttribute("href") ?? use.getAttributeNS(XLINK_NAMESPACE, "href") ?? "").replace(/^#/, "")));
  const chains = [];
  for (const outer of svg.querySelectorAll("g[filter]")) {
    if (chains.length >= MAX_LUT_CHAINS) break;
    if (!lutOf(outer) || outer.attributes.length !== 1) continue;
    // Not the inside of a chain found already.
    if (chains.some(chain => chain.groups.includes(outer))) continue;
    let placed = true;
    for (let node = outer.parentElement; node !== svg; node = node.parentElement)
      if (!node || !["g", "a"].includes(node.localName)) { placed = false; break; }
    if (!placed) continue;
    const groups = [outer];
    while (groups.length < MAX_CHAIN_LUTS) {
      const last = groups[groups.length - 1];
      const inner = last.children.length === 1 ? last.firstElementChild : null;
      if (!inner || inner.localName !== "g" || inner.attributes.length !== 1 || !lutOf(inner)) break;
      groups.push(inner);
    }
    const innermost = groups[groups.length - 1];
    if ([...innermost.querySelectorAll("g[filter]")].some(lutOf)) continue;
    if (uses.some(target => target && (target === outer || target.contains(outer) || outer.contains(target)))) continue;
    const regions = groups.map(regionOf);
    if (regions.some(region => !region)) continue;
    chains.push({ groups, luts: groups.map(lutOf).reverse(), regions });
  }
  return chains;
}

// Shows the chain's layer alone, as its first LUT filter receives it: everything beside it and the
// layers above it hidden, the effects of the groups above it off (they apply to the result later),
// and each LUT filter replaced by a clip to its region. Answers a function that puts all back.
function isolateChain(svg, chain, index) {
  const changes = [];
  const change = (element, name, value) => {
    changes.push([element, name, element.getAttribute(name)]);
    if (value === null) element.removeAttribute(name);
    else element.setAttribute(name, value);
  };
  for (let node = chain.groups[0]; node !== svg; node = node.parentElement) {
    const parent = node.parentElement;
    for (const sibling of parent.children)
      if (sibling !== node && !NOT_DRAWN.has(sibling.localName.toLowerCase())) change(sibling, "style", `${sibling.getAttribute("style") ?? ""};display:none`);
    if (parent !== svg) {
      for (const name of ["filter", "mask", "clip-path", "opacity"]) if (parent.hasAttribute(name)) change(parent, name, null);
      if (parent.hasAttribute("style")) change(parent, "style", `${parent.getAttribute("style")};filter:none;mask:none;clip-path:none;opacity:1`);
    }
  }
  const clips = chain.groups.map((group, step) => {
    const clip = svg.ownerDocument.createElementNS(SVG_NAMESPACE, "clipPath");
    clip.setAttribute("id", `kino-lut-clip-${index}-${step}`);
    clip.setAttribute("clipPathUnits", "userSpaceOnUse");
    const rect = svg.ownerDocument.createElementNS(SVG_NAMESPACE, "rect");
    const [x, y, width, height] = chain.regions[step];
    for (const [name, value] of [["x", x], ["y", y], ["width", width], ["height", height]]) rect.setAttribute(name, String(value));
    clip.append(rect);
    svg.append(clip);
    change(group, "filter", null);
    change(group, "clip-path", `url(#kino-lut-clip-${index}-${step})`);
    return clip;
  });
  return () => {
    for (const [element, name, value] of changes.reverse()) {
      if (value === null) element.removeAttribute(name);
      else element.setAttribute(name, value);
    }
    for (const clip of clips) clip.remove();
  };
}

const LUT_VERTEX = `#version 300 es
void main() { vec2 corner = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0); gl_Position = vec4(corner, 0.0, 1.0); }`;
// Each LUT does what its lattice does: straight color, mapped to the LUT's domain, looked up with
// trilinear interpolation, mixed with the layer by strength (the mix composite) and multiplied by
// the layer's alpha (operator="in"), in premultiplied color as Chromium's filters keep it.
const LUT_FRAGMENT = `#version 300 es
precision highp float;
precision highp sampler3D;
uniform sampler2D source;
uniform sampler3D table0, table1, table2, table3;
uniform int count;
uniform int height;
uniform vec3 scale[4], offset[4], cells[4];
uniform float strength[4];
out vec4 color;
vec4 grade(vec4 pixel, sampler3D table, int index) {
  float alpha = pixel.a;
  vec3 straight = alpha > 0.0 ? clamp(pixel.rgb / alpha, 0.0, 1.0) : vec3(0.0);
  vec3 at = clamp(straight * scale[index] + offset[index], 0.0, 1.0);
  vec3 looked = texture(table, (at * (cells[index] - 1.0) + 0.5) / cells[index]).rgb;
  float s = strength[index];
  vec3 mixed = clamp(s * looked + (1.0 - s) * straight * alpha, 0.0, 1.0);
  float mixedAlpha = min(1.0, s + (1.0 - s) * alpha);
  return vec4(mixed * alpha, mixedAlpha * alpha);
}
void main() {
  vec4 pixel = texelFetch(source, ivec2(int(gl_FragCoord.x), height - 1 - int(gl_FragCoord.y)), 0);
  if (count > 0) pixel = grade(pixel, table0, 0);
  if (count > 1) pixel = grade(pixel, table1, 1);
  if (count > 2) pixel = grade(pixel, table2, 2);
  if (count > 3) pixel = grade(pixel, table3, 3);
  color = pixel;
}`;

let lutGl = null;
// The WebGL2 context, program and tables, made once; null when WebGL2 is not there.
function lutContext() {
  if (lutGl === false) return null;
  if (lutGl && !lutGl.gl.isContextLost()) return lutGl;
  const canvas = document.createElement("canvas");
  const gl = canvas.getContext("webgl2", { alpha: true, premultipliedAlpha: true, antialias: false, depth: false, stencil: false, preserveDrawingBuffer: true });
  if (!gl) { lutGl = false; return null; }
  const shader = (type, text) => {
    const made = gl.createShader(type);
    gl.shaderSource(made, text);
    gl.compileShader(made);
    return gl.getShaderParameter(made, gl.COMPILE_STATUS) ? made : null;
  };
  const vertex = shader(gl.VERTEX_SHADER, LUT_VERTEX), fragment = shader(gl.FRAGMENT_SHADER, LUT_FRAGMENT);
  const program = gl.createProgram();
  if (vertex && fragment) { gl.attachShader(program, vertex); gl.attachShader(program, fragment); gl.linkProgram(program); }
  if (!vertex || !fragment || !gl.getProgramParameter(program, gl.LINK_STATUS)) { lutGl = false; return null; }
  lutGl = { gl, canvas, program, source: gl.createTexture(), tables: new Map(), outputs: [] };
  return lutGl;
}

// The 3D texture of a LUT, kept by its values for the next frames (the 8 used last).
function lutTexture(context, lut) {
  const { gl, tables } = context;
  const key = `${lut.sizeR}x${lut.grid}:${lut.values.join(",")}`;
  let texture = tables.get(key);
  if (texture) { tables.delete(key); tables.set(key, texture); return texture; }
  texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_3D, texture);
  gl.texImage3D(gl.TEXTURE_3D, 0, gl.RGBA16F, lut.sizeR, lut.grid, lut.grid, 0, gl.RGBA, gl.FLOAT, lut.values);
  for (const [name, value] of [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_R, gl.CLAMP_TO_EDGE]])
    gl.texParameteri(gl.TEXTURE_3D, name, value);
  tables.set(key, texture);
  while (tables.size > 8) { const oldest = tables.keys().next().value; gl.deleteTexture(tables.get(oldest)); tables.delete(oldest); }
  return texture;
}

// Draws `pixels` (the chain's layer, premultiplied RGBA rows from the top) through the chain's LUTs
// into the canvas kept for chain `index`, and answers that canvas.
function gradeChain(context, chain, pixels, width, height, index) {
  const { gl, canvas, program, source } = context;
  canvas.width = width;
  canvas.height = height;
  gl.viewport(0, 0, width, height);
  gl.useProgram(program);
  gl.activeTexture(gl.TEXTURE0);
  gl.bindTexture(gl.TEXTURE_2D, source);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
  for (const name of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, name, gl.NEAREST);
  gl.uniform1i(gl.getUniformLocation(program, "source"), 0);
  const scale = [], offset = [], cells = [], strength = [];
  for (let step = 0; step < MAX_CHAIN_LUTS; step += 1) {
    const lut = chain.luts[step] ?? chain.luts[0];
    gl.activeTexture(gl.TEXTURE1 + step);
    gl.bindTexture(gl.TEXTURE_3D, lutTexture(context, lut));
    gl.uniform1i(gl.getUniformLocation(program, `table${step}`), 1 + step);
    scale.push(...lut.scale); offset.push(...lut.offset); cells.push(lut.sizeR, lut.grid, lut.grid); strength.push(lut.strength);
  }
  gl.uniform3fv(gl.getUniformLocation(program, "scale"), scale);
  gl.uniform3fv(gl.getUniformLocation(program, "offset"), offset);
  gl.uniform3fv(gl.getUniformLocation(program, "cells"), cells);
  gl.uniform1fv(gl.getUniformLocation(program, "strength"), strength);
  gl.uniform1i(gl.getUniformLocation(program, "count"), chain.luts.length);
  gl.uniform1i(gl.getUniformLocation(program, "height"), height);
  gl.clearColor(0, 0, 0, 0);
  gl.clear(gl.COLOR_BUFFER_BIT);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
  // A 2D canvas of its own for each chain of the frame (the WebGL canvas draws them one by one).
  const output = context.outputs[index] ??= document.createElementNS("http://www.w3.org/1999/xhtml", "canvas");
  output.width = width;
  output.height = height;
  output.style.cssText = `display:block;width:${width}px;height:${height}px`;
  const drawing = output.getContext("2d");
  drawing.clearRect(0, 0, width, height);
  drawing.drawImage(canvas, 0, 0);
  return output;
}

// Puts `canvas` (frame pixels) in place of the chain's outer group: a <foreignObject> whose
// transform undoes the groups above it, so its pixels land on the frame's own pixels.
function placeChain(chain, canvas, width, height) {
  const outer = chain.groups[0];
  const matrix = outer.parentElement.getScreenCTM().inverse();
  const holder = outer.ownerDocument.createElementNS(SVG_NAMESPACE, "foreignObject");
  for (const [name, value] of [["x", 0], ["y", 0], ["width", width], ["height", height]]) holder.setAttribute(name, String(value));
  holder.setAttribute("transform", `matrix(${[matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f].join(" ")})`);
  holder.append(canvas);
  outer.replaceWith(holder);
}

// The worker's answers to kino:lut-pass: the pixels it captured, by request id and pass.
const passWaits = new Map();
ipcRenderer.on("kino:lut-pixels", (_event, reply) => {
  const wait = passWaits.get(`${reply?.id}:${reply?.pass}`);
  if (!wait) return;
  passWaits.delete(`${reply.id}:${reply.pass}`);
  if (reply.error || !(reply.pixels instanceof Uint8Array)) wait.reject(new Error(String(reply.error || "The worker sent no pixels for a LUT layer.")));
  else wait.resolve(reply.pixels);
});
const capturedPixels = (id, pass, marker) => new Promise((resolve, reject) => {
  passWaits.set(`${id}:${pass}`, { resolve, reject });
  ipcRenderer.send("kino:lut-pass", { id, pass, marker });
});
const nextFrames = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));

// Draws each LUT chain of the shown frame in one pass. `passMarkers`: the grey each pass shows.
async function gradeChains(svg, id, width, height, passMarkers) {
  const context = LUT_SHADER && Array.isArray(passMarkers) ? lutContext() : null;
  if (!context) return;
  const chains = lutChains(svg).slice(0, passMarkers.length);
  const row = document.getElementById("kino-frame");
  for (const [index, chain] of chains.entries()) {
    const marker = passMarkers[index];
    if (!Number.isInteger(marker) || marker < 0 || marker > 255) throw new Error("A LUT pass marker must be a byte.");
    const restore = isolateChain(svg, chain, index);
    row.style.backgroundColor = `rgb(${marker},${marker},${marker})`;
    document.getElementById("root").style.visibility = "";
    await nextFrames();
    let pixels;
    try { pixels = await capturedPixels(id, index, marker); }
    finally { restore(); }
    if (pixels.length !== width * height * 4) throw new Error("The worker sent a LUT layer of another size.");
    sinceCollect += pixels.length;
    placeChain(chain, gradeChain(context, chain, pixels, width, height, index), width, height);
  }
}

async function paintSvg(markup, marker, id, draft = false, width, height, passMarkers) {
  if (typeof markup !== "string") throw new Error("The frame SVG must be text.");
  sinceCollect += markup.length;
  if (sinceCollect > COLLECT_AFTER && typeof gc === "function") {
    sinceCollect = 0;
    gc(); // eslint-disable-line no-undef
  }
  if (!Number.isInteger(marker) || marker < 0 || marker > 255) throw new Error("The frame marker must be a byte.");
  if (!Number.isSafeInteger(id) || id < 1) throw new Error("The frame request number must be a whole number.");
  if (!Number.isSafeInteger(width) || !Number.isSafeInteger(height) || width < 1 || height < 1) throw new Error("The frame size must be whole pixels.");
  const { parsed, svg } = checkedSvg(markup);
  paintLinks(parsed, id);
  // Tilted drawings first: the pictures they hold are drawn into their flat bitmaps, not the page.
  await flattenTilts(parsed, draft === true);
  const pictures = await loadPictures(parsed);
  for (const picture of pictures) sinceCollect += picture.naturalWidth * picture.naturalHeight * 4;
  const node = document.importNode(svg, true);
  const loaded = Promise.all([linkedImagesLoaded(node), flatImagesLoaded(node)]);
  const root = document.getElementById("root");
  root.style.visibility = "hidden";
  root.style.position = "";
  // The frame takes the top of the window, which is taller than the frame (raster-worker.cjs
  // GPU_TILE_ROWS), and the marker row comes right under it.
  document.documentElement.style.setProperty("--kino-width", `${width}px`);
  document.documentElement.style.setProperty("--kino-height", `${height}px`);
  root.replaceChildren(node);
  shownPictures = pictures;
  if (EARLY_FRAME) await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  await loaded;
  await document.fonts.ready;
  await gradeChains(node, id, width, height, passMarkers);
  root.style.visibility = "";
  // The grey row under the picture tells the worker's capture which request it shows.
  document.getElementById("kino-frame").style.backgroundColor = `rgb(${marker},${marker},${marker})`;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
}

// A batch of frames of one size (raster-worker.cjs batchLayout): each frame in a box of its own at
// its cell, drawn as paintSvg draws one frame, and all shown in one step with the marker. Each frame
// sits in a shadow root of its own, so the IDs its effects, masks and gradients name stay its own
// (frames of one scene share them). A tilted layer is drawn flat first, as paintSvg does
// (flattenTilts), one frame after the other, so frames where only the tilt moves share one bitmap.
// A batch holds no LUT drawn in its own pass (backend/export.mjs sends those one by one).
async function paintBatch(markups, marker, id, width, height, cells, gridWidth, gridHeight, draft = false) {
  if (!Array.isArray(markups) || !Array.isArray(cells) || markups.length !== cells.length || markups.some(markup => typeof markup !== "string"))
    throw new Error("A batch needs one cell for each frame SVG.");
  sinceCollect += markups.reduce((sum, markup) => sum + markup.length, 0);
  if (sinceCollect > COLLECT_AFTER && typeof gc === "function") {
    sinceCollect = 0;
    gc(); // eslint-disable-line no-undef
  }
  if (!Number.isInteger(marker) || marker < 0 || marker > 255) throw new Error("The frame marker must be a byte.");
  if (!Number.isSafeInteger(id) || id < 1) throw new Error("The frame request number must be a whole number.");
  if (![width, height, gridWidth, gridHeight].every(value => Number.isSafeInteger(value) && value >= 1)) throw new Error("The frame size must be whole pixels.");
  const parsedFrames = [];
  for (const [index, markup] of markups.entries()) {
    const { parsed, svg } = checkedSvg(markup);
    if (LUT_SHADER && lutChains(svg).length) throw new Error("A batch frame cannot hold a LUT layer.");
    // Each frame's pictures under links of its own, as each paint's (paintLinks).
    paintLinks(parsed, `${id}-${index}`);
    await flattenTilts(parsed, draft === true);
    parsedFrames.push(svg);
  }
  const pictures = (await Promise.all(parsedFrames.map(svg => loadPictures(svg.ownerDocument)))).flat();
  for (const picture of pictures) sinceCollect += picture.naturalWidth * picture.naturalHeight * 4;
  const nodes = parsedFrames.map(svg => document.importNode(svg, true));
  const loaded = Promise.all(nodes.flatMap(node => [linkedImagesLoaded(node), flatImagesLoaded(node)]));
  const hosts = nodes.map((node, index) => {
    const host = document.createElement("div");
    // A compositing layer of its own (will-change): drawn in the page's own layer, a frame's pixels
    // changed with where it sat (the edges of pictures up to 113 levels of 255 apart, 17 of 48 frames
    // at 384 px); in a layer of its own, they are the same wherever it sits in the grid.
    host.style.cssText = `position:absolute;left:${cells[index].x}px;top:${cells[index].y}px;width:${width}px;height:${height}px;overflow:hidden;margin:0;padding:0;will-change:transform`;
    // As #root>svg in the page's style (raster-worker.cjs fixedHtml).
    node.style.display = "block";
    node.style.width = "100%";
    node.style.height = "100%";
    host.attachShadow({ mode: "open" }).append(node);
    return host;
  });
  const root = document.getElementById("root");
  root.style.visibility = "hidden";
  root.style.position = "relative";
  document.documentElement.style.setProperty("--kino-width", `${gridWidth}px`);
  document.documentElement.style.setProperty("--kino-height", `${gridHeight}px`);
  root.replaceChildren(...hosts);
  shownPictures = pictures;
  await loaded;
  await document.fonts.ready;
  root.style.visibility = "";
  document.getElementById("kino-frame").style.backgroundColor = `rgb(${marker},${marker},${marker})`;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
}

ipcRenderer.on("kino:paint", async (_event, frame) => {
  const id = frame?.id;
  try {
    if (Array.isArray(frame?.svgs)) await paintBatch(frame.svgs, frame.marker, id, frame.width, frame.height, frame.cells, frame.gridWidth, frame.gridHeight, frame.draft);
    else await paintSvg(frame?.svg, frame?.marker, id, frame?.draft, frame?.width, frame?.height, frame?.passMarkers);
    // The renderer's private memory footprint in KB (on a Mac, what Activity Monitor shows).
    const memory = await process.getProcessMemoryInfo();
    ipcRenderer.send("kino:painted", { id, rendererKB: Math.round(memory.private) });
  } catch (error) {
    ipcRenderer.send("kino:painted", { id, error: String(error?.message || "Chromium could not paint the export frame.").slice(0, 500) });
  }
});
