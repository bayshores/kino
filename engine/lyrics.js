// The words a song sings (or a voice says) as lines, and add_captions {replace:"placeholders"}:
// those lines put on the text layers that hold a stand-in ("lyric line 1"), in the style and the
// time those layers already have. The words come from the transcript the agent service puts in
// (whisper, kept beside the file), so nothing is typed by hand and nothing is transcribed twice.
import { layoutText } from "./textLayout.js";
import { placeholdersIn } from "./placeholderText.js";
import { captionWordsFromSpeech, checkSpeechLayer, checkTranscript, speechWords } from "./speech.js";
import { round } from "./numbers.js";

const MAX_LINE_WORDS = 8;
const MAX_LINE_CHARACTERS = 44;
const PAUSE = 0.7; // seconds of silence that end a line
const SMALLEST = 0.45; // a line is never set under this share of the layer's own size
const TEXT_ENDS = /[.?!]["')\]]*$/;

const fail = (message) => { throw new Error(`add_captions: ${message}`); };

// A line as it is put on screen: no closing period or comma (a lyric line is not a sentence).
// Whisper sometimes glues two sentences ("late.'Cause"): a space goes back after the full stop.
const tidy = (text) => text.replace(/([a-z][.?!])(?=['"“‘]?[A-Z])/g, "$1 ").replace(/\s+/g, " ").trim().replace(/[.,;:]+$/, "");

/**
 * Words ({text, start, end} in scene seconds) as lines, earliest first: a line ends at a sentence
 * end, a pause of 0.7 s, or at 8 words or 44 characters. {text, start, end}.
 */
export function sungLines(words) {
  const lines = [];
  let line = null;
  const close = () => { if (line) lines.push({ text: tidy(line.words.join(" ")), start: line.start, end: line.end }); line = null; };
  for (const word of words) {
    const joined = line ? `${line.words.join(" ")} ${word.text}` : word.text;
    if (line && (word.start - line.end > PAUSE || line.words.length >= MAX_LINE_WORDS || joined.length > MAX_LINE_CHARACTERS)) close();
    line ??= { words: [], start: word.start, end: word.end };
    line.words.push(word.text);
    line.end = Math.max(line.end, word.end);
    if (TEXT_ENDS.test(word.text)) close();
  }
  close();
  return lines.filter((entry) => entry.text);
}

// The seconds a text layer is on screen: from its Show to its Hide (the scene's ends when it has none).
function windowOf(layer, scene) {
  const shows = (layer.animations ?? []).filter((item) => item.kind === "show").map((item) => item.start);
  const hides = (layer.animations ?? []).filter((item) => item.kind === "hide").map((item) => item.start);
  return { start: shows.length ? Math.min(...shows) : 0, end: hides.length ? Math.max(...hides) : scene.duration };
}

// `text` set on `layer`, the size taken down (never under SMALLEST of its own) until it fits the box.
function fitted(layer, text, fonts) {
  let size = layer.fontSize;
  for (;;) {
    const natural = layoutText({ ...layer, text, fontSize: size }, fonts);
    if (natural.naturalHeight <= layer.height + 1 || size <= layer.fontSize * SMALLEST + 0.01) return { size, fits: natural.naturalHeight <= layer.height + 1 };
    size = Math.max(layer.fontSize * SMALLEST, Math.floor(size * 0.92));
  }
}

/**
 * add_captions {sceneId, speechId, replace:"placeholders", from?, to?}: each text layer in the scene
 * that holds a stand-in gets the lines sung or said by the sound layer `speechId` between `from`
 * and `to` (scene seconds; by default the stretch the stand-ins are on screen). A layer takes the
 * lines that start while it is shown (the line sung at that moment when none starts), the box and
 * style it had, and a size that fits. Returns the report.
 */
export function applyPlaceholderLyrics(document, operation, { fonts } = {}) {
  const scene = document.scenes.find((item) => item.id === operation.sceneId);
  if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
  if (operation.replace !== "placeholders") fail('replace must be "placeholders".');
  if (operation.speechId === undefined) fail("replace needs the sound that has the words: song (its layer) or speech.");
  for (const key of ["text", "words", "layerId", "file"]) if (operation[key] !== undefined) fail(`replace takes the words from the sound's transcript; leave out ${key}.`);
  const texts = scene.layers.filter((layer) => layer.type === "text" && layer.enabled !== false);
  const standIns = placeholdersIn(texts.map((layer) => ({ id: layer.id, text: layer.text })));
  if (!standIns.length) fail("no text layer in this scene holds a stand-in (lyric line 1, caption 2, lorem ipsum, your title); drop replace to add the words as new caption layers.");
  const layers = standIns.map((entry) => texts.find((layer) => layer.id === entry.id)).map((layer) => ({ layer, ...windowOf(layer, scene) }))
    .sort((a, b) => a.start - b.start || a.end - b.end);
  const pieces = checkSpeechLayer(scene, scene.layers.find((item) => item.id === operation.speechId), "add_captions");
  const heard = captionWordsFromSpeech(speechWords(scene, pieces, checkTranscript(operation.transcript, "add_captions")), {});
  const from = operation.from ?? Math.min(...layers.map((entry) => entry.start));
  const to = operation.to ?? Math.max(...layers.map((entry) => entry.end));
  for (const [key, value] of [["from", from], ["to", to]]) if (typeof value !== "number" || !Number.isFinite(value) || value < 0) fail(`${key} must be a number of seconds, 0 or more.`);
  const lines = sungLines(heard.words.filter((word) => word.start >= from - 1e-6 && word.start < to - 1e-6));
  if (!lines.length) fail(`"${pieces[0].name}" has no sung or spoken words between ${round(from)} s and ${round(to)} s of this scene.`);
  const overlap = (entry, line) => Math.max(0, Math.min(entry.end, line.end) - Math.max(entry.start, line.start));
  const replaced = [];
  const unfilled = [];
  let used = -1;
  for (const entry of layers) {
    const after = lines.map((line, index) => ({ line, index })).filter(({ index }) => index > used);
    // The lines that start while the layer is shown; else the one sung over it (most seconds), else the next one.
    let chosen = after.filter(({ line }) => line.start >= entry.start - 1e-6 && line.start < entry.end - 1e-6);
    if (!chosen.length && after.length) {
      const best = [...after].sort((a, b) => overlap(entry, b.line) - overlap(entry, a.line) || Math.abs(a.line.start - entry.start) - Math.abs(b.line.start - entry.start))[0];
      chosen = overlap(entry, best.line) > 0 ? [best] : [];
    }
    // Lines are added while they still fit at the smallest size.
    const take = [];
    for (const item of chosen) {
      const text = [...take, item].map(({ line }) => line.text).join("\n");
      if (take.length && !fitted(entry.layer, text, fonts).fits) break;
      take.push(item);
    }
    if (!take.length) { unfilled.push(entry.layer.id); continue; }
    used = take.at(-1).index;
    const text = take.map(({ line }) => line.text).join("\n");
    const before = entry.layer.text;
    const { size } = fitted(entry.layer, text, fonts);
    entry.layer.text = text;
    if (size !== entry.layer.fontSize) entry.layer.fontSize = size;
    replaced.push({ layer: entry.layer.id, was: before, text, sung: `${round(take[0].line.start)}-${round(take.at(-1).line.end)} s` });
  }
  return {
    replaced: replaced.length,
    layers: replaced,
    ...(unfilled.length ? { unfilled: `${unfilled.length} stand-in${unfilled.length === 1 ? "" : "s"} found no line (${unfilled.join(", ")}): widen from and to, or delete the layer` } : {}),
    source: pieces[0].name,
    from: round(from),
    to: round(to),
    lines: lines.length,
    ...(heard.left ? { leftOut: `${heard.left} filler or unclear` } : {}),
  };
}
